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

const authMiddleware = createAuthMiddleware({
  // '/readyz' (SMA-705 D9): the kubelet's readiness probe sends no session cookie. Without this
  // entry the proxy redirects the probe to the login route, and the probe never reaches /readyz.
  publicPaths: [...authRoutePaths(), '/', '/healthz', '/readyz'],
  loginPath: '/auth/login',
});

export function proxy(req: NextRequest): NextResponse {
  const decision = authMiddleware(req);
  // A redirect to login is final. Anything else continues, with the two request headers set.
  // A decision is final unless it continues (SMA-954). A login redirect and the 403 for a marked
  // request both lack x-middleware-next.
  if (!decision.headers.has('x-middleware-next')) return decision;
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
  return proceed;
}

/*
 * Without a matcher the proxy runs for every CSS and JS file too, and a visitor with no cookie gets
 * a login redirect for each one (spec § 7.5). MEASURED (spec § 13 #4): this pattern, written
 * WITHOUT the /iam prefix, skips the static assets under the basePath.
 */
export const config = {
  matcher: ['/((?!_next/static|_next/image|favicon.ico).*)'],
};
