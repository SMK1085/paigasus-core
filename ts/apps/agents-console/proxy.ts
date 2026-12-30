// SPDX-License-Identifier: Apache-2.0
//
// The proxy of this zone (Next 16's name for middleware). It has three jobs:
//
// 1. COOKIE PRESENCE ONLY (ADR-0017 decision 7). It imports @paigasus/auth/middleware, never /server
//    and never the sdk (paigasus/boundaries/app-middleware). A forged or expired cookie passes here,
//    and requireSession() in the (console) layout rejects it.
// 2. A correlation id for each request. The proxy puts it into the REQUEST headers, so
//    @paigasus/console-core can send it to IAM and log it, and forbidden.tsx can show it.
// 3. `Cache-Control: no-store` on each response that it makes, except the two probes and the call route.
//    A page depends on the session and can show the text of an agent, so no cache may keep it.
//
// Public paths are RELATIVE to the basePath: Next strips the basePath from req.nextUrl.pathname
// before the proxy sees it.
import { NextResponse, type NextRequest } from 'next/server';
import { authRoutePaths, createAuthMiddleware } from '@paigasus/auth/middleware';

// The two header names are INLINED, not imported from @paigasus/console-core. The entry of that
// package also reaches @paigasus/auth/server and @paigasus/discovery/server, which hold tokens, and
// `server-only` does nothing in a proxy. tests/unit/proxy.test.ts compares the two names with
// ts/packages/paigasus-console-core/src/correlation-header.ts.
const CORRELATION_HEADER = 'paigasus-correlation-id';
const REQUEST_PATH_HEADER = 'x-paigasus-request-path';

// The route of the call page (SMA-1069). It is public here because it answers its own 401: a `fetch` cannot
// use a login redirect. It checks the Origin and the session before it calls the gateway.
const AGENT_RUN_PATH = '/api/agent-run';

const authMiddleware = createAuthMiddleware({
  // '/healthz' and '/readyz': the probes of the kubelet send no session cookie. Without these two
  // entries the proxy redirects a probe to the login route.
  publicPaths: [...authRoutePaths(), '/', '/healthz', '/readyz', AGENT_RUN_PATH],
  loginPath: '/auth/login',
});

// The two probes keep the header of their own route handler. Every other response is dynamic: it
// depends on the session, and it can hold the text of an agent. The paths are relative to the basePath.
const PROBE_PATHS: ReadonlySet<string> = new Set(['/healthz', '/readyz']);

export function proxy(req: NextRequest): NextResponse {
  const response = decide(req);
  // `no-store` on each response of the proxy: an allow, a login redirect, the 403 and an action POST.
  // The browser tests read the header on the real response too, because Next can replace it.
  if (!PROBE_PATHS.has(req.nextUrl.pathname) && !isAgentRun(req, response)) response.headers.set('cache-control', 'no-store');
  return response;
}

/**
 * A POST that goes on to the call route. Its stream needs `no-cache, no-transform`, and the route sets
 * `no-store` itself on each other answer. A refusal of the proxy and a GET do not get to that handler.
 */
function isAgentRun(req: NextRequest, response: NextResponse): boolean {
  return req.nextUrl.pathname === AGENT_RUN_PATH && req.method === 'POST' && response.headers.has('x-middleware-next');
}

function decide(req: NextRequest): NextResponse {
  const decision = authMiddleware(req);
  // A decision is final unless it continues (SMA-954). A login redirect, and the 403 for a request
  // with the agent marker, have no x-middleware-next header.
  if (!decision.headers.has('x-middleware-next')) return decision;
  const headers = new Headers(req.headers);
  // ALWAYS a new id. It overwrites a value from the browser, so this server chooses the id that
  // goes into the logs of IAM.
  headers.set(CORRELATION_HEADER, crypto.randomUUID());
  headers.set(REQUEST_PATH_HEADER, `${req.nextUrl.basePath}${req.nextUrl.pathname}`);
  const proceed = NextResponse.next({ request: { headers } });
  // The middleware sets nothing on its allow response today. A later version of @paigasus/auth can
  // add a RESPONSE header, so the proxy copies every header. `proceed` wins on a name that it already
  // has: its own x-middleware-* keys describe the request overrides of THIS response.
  for (const [name, value] of decision.headers) {
    if (!proceed.headers.has(name)) proceed.headers.set(name, value);
  }
  // Cookies need their own loop: they use `set-cookie`, and the loop above keeps only one of them.
  for (const cookie of decision.cookies.getAll()) proceed.cookies.set(cookie);
  return proceed;
}

/*
 * Without a matcher the proxy runs for every CSS and JS file too, and a visitor with no cookie gets a
 * login redirect for each one. The pattern has no /agents prefix: Next adds the basePath.
 */
export const config = {
  matcher: ['/((?!_next/static|_next/image|favicon.ico).*)'],
};
