// SPDX-License-Identifier: Apache-2.0
//
// The zone's proxy (Next 16's name for middleware; spec § 3.3, § 7.5). Two jobs, and no more:
//
// 1. COOKIE PRESENCE ONLY (ADR-0017 decision 7). It imports @paigasus/auth/middleware, never
//    /server and never the sdk (paigasus/boundaries/app-middleware). A forged or expired cookie
//    passes here and is rejected by requireSession() in the (console) layout.
// 2. A per-request correlation id (spec § 6.2), minted into the REQUEST headers so that
//    @paigasus/console-core's iam-clients.ts can send it to IAM and forbidden.tsx can read it
//    with headers().
//
// Public paths are basePath-RELATIVE: Next strips the basePath from req.nextUrl.pathname before
// the proxy sees it (spec § 13 #1).
import { NextResponse, type NextRequest } from 'next/server';
import { authRoutePaths, createAuthMiddleware } from '@paigasus/auth/middleware';

// The two header names, INLINED rather than imported from @paigasus/console-core (SMA-512). The
// package's one entry re-exports the logger too, which reaches @paigasus/auth/server and
// @paigasus/discovery/server — exactly the token-bearing surface
// paigasus/boundaries/app-middleware bans from this file, `server-only` being a no-op here. The
// values must still match ts/packages/paigasus-console-core/src/correlation-header.ts:
// @paigasus/console-core's own correlation.ts reads the same two names from the request this
// proxy sets.
const CORRELATION_HEADER = 'paigasus-correlation-id';
const REQUEST_PATH_HEADER = 'x-paigasus-request-path';

// The approval page's URL path holds a bearer token (SMA-795 D6). basePath-relative, as the
// public paths are. The page must not leak the path in a Referer header or sit in a cache. Next
// sets its own Cache-Control on a dynamic page, so the proxy sets both headers here, on the login
// redirect and on the pass-through response.
const APPROVAL_PREFIX = '/approvals/';

const authMiddleware = createAuthMiddleware({
  // '/api/chat' (SMA-635): the playground route answers its own 401 JSON. An exact match, so it
  // opens no other path. '/api/decision-trace' and '/api/model-credential-test' do the same.
  // '/readyz' (SMA-705 D9): the kubelet's readiness probe sends no session
  // cookie. Without this entry the proxy redirects the probe to the login route.
  publicPaths: [...authRoutePaths(), '/', '/healthz', '/readyz', '/api/chat', '/api/decision-trace', '/api/model-credential-test'],
  loginPath: '/auth/login',
  // The approval page holds a bearer token in its path. The proxy keeps the path in the return-target cookie,
  // also for a stale session cookie, so the login URL never holds the token (SMA-974 sweep).
  returnToCookiePaths: [APPROVAL_PREFIX],
});

function guardApprovalHeaders(req: NextRequest, res: NextResponse): NextResponse {
  if (req.nextUrl.pathname.startsWith(APPROVAL_PREFIX)) {
    res.headers.set('Referrer-Policy', 'no-referrer');
    res.headers.set('Cache-Control', 'no-store');
  }
  return res;
}

export function proxy(req: NextRequest): NextResponse {
  const decision = authMiddleware(req);
  // A decision is final unless it continues (SMA-954). A login redirect and the 403 for a marked
  // request both lack x-middleware-next. A continue decision carries it, and gets the two request
  // headers set below.
  if (!decision.headers.has('x-middleware-next')) return guardApprovalHeaders(req, decision);
  const headers = new Headers(req.headers);
  // ALWAYS a fresh id: a value the browser sent is overwritten, so the id in IAM's logs is one this
  // server chose.
  headers.set(CORRELATION_HEADER, crypto.randomUUID());
  headers.set(REQUEST_PATH_HEADER, `${req.nextUrl.basePath}${req.nextUrl.pathname}`);
  const proceed = NextResponse.next({ request: { headers } });
  // The auth middleware's allow response sets nothing today, but discarding it would drop a
  // RESPONSE header a later version of @paigasus/auth adds, with no error anywhere. So carry it
  // over. `proceed` wins on a name it already holds: its own x-middleware-* keys describe THIS
  // response's request overrides, and the decision's copies describe none.
  for (const [name, value] of decision.headers) {
    if (!proceed.headers.has(name)) proceed.headers.set(name, value);
  }
  // Cookies need their own pass: they travel in `set-cookie`, and the loop above would keep only
  // the last of several. The middleware sets none today (it has no store and no session), so this
  // is here for the same reason as the loop — to carry, not to discard.
  for (const cookie of decision.cookies.getAll()) proceed.cookies.set(cookie);
  return guardApprovalHeaders(req, proceed);
}

/*
 * Without a matcher the proxy runs for every CSS and JS file too, and a visitor with no cookie gets
 * a login redirect for each one (spec § 7.5). MEASURED (spec § 13 #4): this pattern, written
 * WITHOUT the /gateway prefix, skips the static assets under the basePath.
 */
export const config = {
  matcher: ['/((?!_next/static|_next/image|favicon.ico).*)'],
};
