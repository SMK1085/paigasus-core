// SPDX-License-Identifier: Apache-2.0
//
// Collects every response that a page receives, for the leak scans of the console e2e suites
// (ADR-0017): the token-leak and admin-privacy specs of agents-console, and the token-leak and API key
// specs of gateway-console. The subpath `@paigasus/console-core/testing/playwright` exports it. It is
// not in `./testing`, because only a Playwright test can use it. The Playwright import is a type
// import, so this package needs `@playwright/test` only to type-check.
//
// It buffers every streaming response (a same-origin RSC GET, and a Server Action POST) through
// `page.route`, so the scan does not depend on Playwright keeping a streamed body: a streamed answer
// can arrive with `bodySize: -1`, and `response.body()` then rejects or hangs under load.
// `page.route` fetches those responses, reads their text in this process, and fulfils each request
// with the same bytes. The POST branch holds the Server Action results, so they are in the scan.
//
// The scan never uses `networkidle`. `finish()` waits, with a bounded poll, until every request that
// started while it recorded has a response or has failed, and the stream was quiet for QUIESCE_MS. A page
// that never goes quiet, or a request that never answers, fails the test and does not hang.
// tests/e2e/response-scan.spec.ts of agents-console proves that wait in a real browser.
import type { Page, Request, Response } from '@playwright/test';
import { errorNameOf } from './unread';

/** The scan counts as quiet after this long with no request, response or failure. */
export const QUIESCE_MS = 500;
/** The limit of that wait. */
export const QUIESCE_TIMEOUT_MS = 10_000;
/** The poll step of that wait. */
const POLL_MS = 50;

export type Seen = {
  readonly url: string;
  readonly method: string;
  readonly status: number;
  /** `request.resourceType()`: the kind of request, for the residue line. */
  readonly resourceType: string;
  /** `error.name` of a failed body read, else null. Never the message. */
  readonly errorName: string | null;
  readonly contentType: string;
  /** A POST with Next's `next-action` header: a Server Action call. */
  readonly action: boolean;
  /**
   * Whether HTTP permits this response to carry a body at all. Only HEAD, 204, 205 and 304 are
   * truly bodyless. A 3xx MAY carry one, so it is no longer classified away — see `redirect`.
   */
  readonly expectsBody: boolean;
  /** A 3xx whose body Playwright's Response.body() contract refuses. Exempt POSITIVELY, like prefetchRsc. */
  readonly redirect: boolean;
  /** true only after the body was read. */
  readonly bodyRead: boolean;
  /** true when the body came from the route interceptor, not from `response.body()`. */
  readonly buffered: boolean;
  /** The one class that a test may leave unread, when the interceptor could not buffer it. */
  readonly prefetchRsc: boolean;
  readonly body: string;
  /** The headers and the body: what the leak scan searches. */
  readonly text: string;
};

export type ResponseScan = {
  /**
   * Wait, with the same limit as `finish()`, until the stream is quiet and every body so far was
   * read. The listeners stay attached. Call it before a `page.goto` that follows a client navigation
   * or an action: Chromium drops the bodies of the old document when the new one starts, and a
   * response that is not read yet then fails with "No resource with given identifier found".
   * It returns false when the limit expired first.
   */
  settle(): Promise<boolean>;
  /**
   * Wait, with a limit, until every tracked request has a response or has failed and the stream
   * was quiet. Detach the listeners and return every response seen. `quiesced` is false when the
   * limit expired first (a request is still open, or the stream never went quiet). The scan may then
   * be missing late responses and the caller must not trust it.
   */
  finish(): Promise<{ readonly seen: readonly Seen[]; readonly quiesced: boolean }>;
};

/**
 * The one class of response whose body a test may leave unread, matched POSITIVELY on the request:
 * `Next-Router-Prefetch: 1` together with the `_rsc=` query that the router adds. The token-leak.spec.ts
 * of iam-console holds the measurement.
 */
async function isPrefetchRsc(response: Response): Promise<boolean> {
  const request = response.request();
  const headers = await request.allHeaders();
  return headers['next-router-prefetch'] === '1' && new URL(request.url()).searchParams.has('_rsc');
}

/** A Server Action call: a POST that carries Next's own action header. */
function isServerAction(request: Request): boolean {
  return request.method() === 'POST' && request.headers()['next-action'] !== undefined;
}

/** An RSC payload fetch: the GET the App Router makes for a client navigation or a prefetch. */
function isRscGet(request: Request): boolean {
  return request.method() === 'GET' && new URL(request.url()).searchParams.has('_rsc');
}

/**
 * A static file of the build: its name holds a hash of its content, so a second GET gives the same bytes. It
 * is the same for each person, so it also cannot hold a token of the test that the first answer did not hold.
 */
function isStaticFile(request: Request, status: number): boolean {
  return request.method() === 'GET' && status === 200 && new URL(request.url()).pathname.includes('/_next/static/');
}

/**
 * Chromium drops the body of a static file now and then, and `response.body()` then fails. This reads the
 * file again from the server. `null` when that fails too: the response stays unread, and the residue
 * assertion of the test reports it. The log line has a reason only for this class of files: the message of
 * an error for another response could hold private text.
 */
async function readAgain(page: Page, url: string, reason: unknown): Promise<string | null> {
  const message = reason instanceof Error ? (reason.message.split('\n')[0] ?? '').slice(0, 160) : 'unknown';
  console.log(`leak scan: read ${new URL(url).pathname} again: ${message}`);
  try {
    const answer = await page.request.get(url, { maxRedirects: 0 });
    return answer.status() === 200 ? (await answer.body()).toString('utf8') : null;
  } catch {
    return null;
  }
}

async function capture(page: Page, response: Response, buffered: ReadonlyMap<Request, string>): Promise<Seen> {
  const request = response.request();
  const headers = await response.allHeaders();
  const requestHeaders = await request.allHeaders();
  const status = response.status();
  // HTTP-correct, not status-class shorthand. Only these four cases genuinely carry no body.
  const expectsBody = request.method() !== 'HEAD' && status !== 204 && status !== 205 && status !== 304;
  const redirect = status >= 300 && status < 400;
  const prefetchRsc = await isPrefetchRsc(response);
  const fromRoute = buffered.get(request);
  let body = fromRoute ?? '';
  let bodyRead = fromRoute !== undefined;
  let errorName: string | null = null;
  if (!bodyRead && expectsBody && !prefetchRsc) {
    try {
      body = (await response.body()).toString('utf8');
      bodyRead = true;
    } catch (error) {
      // The read failed. bodyRead stays false, so no vacuity guard counts this response as
      // scanned AND the residue assertion reports it, with the name of this error.
      errorName = errorNameOf(error);
      const again = isStaticFile(request, status) ? await readAgain(page, response.url(), error) : null;
      if (again !== null) {
        body = again;
        bodyRead = true;
        errorName = null;
      }
    }
  }
  return {
    url: response.url(),
    method: request.method(),
    status,
    resourceType: request.resourceType(),
    errorName,
    contentType: headers['content-type'] ?? '',
    action: requestHeaders['next-action'] !== undefined,
    expectsBody,
    redirect,
    bodyRead,
    buffered: fromRoute !== undefined,
    prefetchRsc,
    body,
    text: `${JSON.stringify(headers)}\n${body}`,
  };
}

/** true when the body was read and is not empty, so the leak scan searched it. */
export function scanned(response: Seen): boolean {
  return response.bodyRead && response.body.length > 0;
}

/**
 * Start buffering and recording. `matches` scopes what `page.route` inspects, beyond origin — for
 * example an action pathname prefix, together with the `_rsc` query every RSC GET carries. Only a
 * Server Action POST or an RSC GET is actually intercepted; anything else `matches` catches falls
 * through untouched, so the interception cannot change how the page loads.
 */
export async function startResponseScan(
  page: Page,
  matches: (url: URL) => boolean,
  /** `quiesceTimeoutMs` shortens the limit of finish(). A test of the limit uses it to stay fast. */
  options: { readonly quiesceTimeoutMs?: number } = {},
): Promise<ResponseScan> {
  const quiesceTimeoutMs = options.quiesceTimeoutMs ?? QUIESCE_TIMEOUT_MS;
  // The buffered bodies, keyed by the Request the response carries — the SAME object the route
  // handler saw, so no url or timing match is needed.
  const buffered = new Map<Request, string>();
  await page.route(matches, async (route) => {
    const request = route.request();
    if (!isServerAction(request) && !isRscGet(request)) {
      await route.fallback();
      return;
    }
    try {
      // maxRedirects: 0 — the browser must see a redirect as a redirect.
      const answer = await route.fetch({ maxRedirects: 0 });
      const text = await answer.text();
      buffered.set(request, text);
      const headers = { ...answer.headers() };
      delete headers['content-encoding'];
      delete headers['content-length'];
      await route.fulfill({ status: answer.status(), headers, body: text });
    } catch {
      // The router cancelled the request, or the page closed. Put it back on the ordinary path
      // rather than failing the handler: capture() then records it unread, and the residue
      // assertion reports it unless it is the measured prefetch class.
      await route.fallback().catch(() => undefined);
    }
  });

  const pending: Promise<Seen>[] = [];
  // Every request that started while the scan records and has neither a response nor a failure yet.
  // A redirect makes a new Request object. The response of the first one still arrives and ends it.
  const open = new Set<Request>();
  let lastActivity = Date.now();
  // NAMED, so the listeners can be detached before the drain in finish(). An anonymous listener
  // cannot be, and a response arriving after Promise.all consumed the array would be silently
  // unscanned.
  const onRequest = (request: Request): void => {
    open.add(request);
    lastActivity = Date.now();
  };
  const onResponse = (response: Response): void => {
    pending.push(capture(page, response, buffered));
    open.delete(response.request());
    lastActivity = Date.now();
  };
  // A request that never gets a response event (an aborted prefetch, for example) ends here.
  const onRequestFailed = (request: Request): void => {
    open.delete(request);
    lastActivity = Date.now();
  };
  page.on('request', onRequest);
  page.on('response', onResponse);
  page.on('requestfailed', onRequestFailed);

  // The scan is quiet when no tracked request is open AND no event came for QUIESCE_MS. The limit stops a
  // page that never goes quiet, and a request that never answers.
  const waitForQuiet = async (): Promise<boolean> => {
    // The quiet time starts here at the earliest: an action just before the call can still start a request.
    lastActivity = Date.now();
    const deadline = Date.now() + quiesceTimeoutMs;
    const isQuiet = (): boolean => open.size === 0 && Date.now() - lastActivity >= QUIESCE_MS;
    while (!isQuiet() && Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, POLL_MS));
    }
    return isQuiet();
  };

  return {
    async settle() {
      const quiesced = await waitForQuiet();
      // After a timeout a body read can hang, so do not wait for the reads then.
      if (quiesced) await Promise.all(pending);
      return quiesced;
    },
    async finish() {
      // Wait BEFORE detaching the listeners, so a late payload is scanned and not dropped.
      const quiesced = await waitForQuiet();
      // Detach FIRST, then drain: after these lines the array cannot grow, so one Promise.all is total.
      page.off('request', onRequest);
      page.off('response', onResponse);
      page.off('requestfailed', onRequestFailed);
      const seen = await Promise.all(pending);
      return { seen, quiesced };
    },
  };
}
