// SPDX-License-Identifier: Apache-2.0
//
// The zone's proxy (Next 16's name for middleware; spec § 3.3, § 7.5). Two jobs, and no more:
//
// 1. COOKIE PRESENCE ONLY (ADR-0017 decision 7). It imports @paigasus/auth/middleware, never
//    /server and never the sdk (paigasus/boundaries/app-middleware). A forged or expired cookie
//    passes here and is rejected by requireSession() in the (console) layout.
// 2. A per-request correlation id (spec § 6.2), minted into the REQUEST headers so that
//    @paigasus/console-core's iam-clients.ts can send it to IAM and forbidden.tsx can read it
//    with headers(). For the invite page (SMA-974) it also carries the token in a request header,
//    and keeps the token out of the logged request path, the Referer and a cache.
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

// The accept page (SMA-974 spec § 9.3, plan D7) holds the invite token in its URL path. basePath-relative, as
// the public paths are. INLINED for the same reason as the two names above: lib/invite.ts is server-only and
// reaches @paigasus/auth/server. tests/unit/proxy.test.ts binds both literals to lib/invite.ts.
const INVITE_PREFIX = '/invite/';
const INVITE_TOKEN_HEADER = 'x-paigasus-invite-token';

const authMiddleware = createAuthMiddleware({
  // '/readyz' (SMA-705 D9): the kubelet's readiness probe sends no session cookie. Without this
  // entry the proxy redirects the probe to the login route, and the probe never reaches /readyz.
  publicPaths: [...authRoutePaths(), '/', '/healthz', '/readyz'],
  loginPath: '/auth/login',
  // The accept page holds the invite token in its path. The proxy keeps the path in the return-target cookie,
  // also for a stale session cookie, so the login URL never holds the token (SMA-974 sweep).
  returnToCookiePaths: [INVITE_PREFIX],
});

/**
 * The page must not leak its path in a Referer header or sit in a cache. Next sets its own Cache-Control on a
 * dynamic page, so the proxy sets both headers, on the login redirect and on the pass-through response (the
 * pattern of the gateway console's approval page).
 */
function guardInviteHeaders(req: NextRequest, res: NextResponse): NextResponse {
  if (req.nextUrl.pathname.startsWith(INVITE_PREFIX)) {
    res.headers.set('Referrer-Policy', 'no-referrer');
    res.headers.set('Cache-Control', 'no-store');
  }
  return res;
}

export function proxy(req: NextRequest): NextResponse {
  const decision = authMiddleware(req);
  // A decision is final unless it continues (SMA-954). A login redirect and the 403 for a marked
  // request both lack x-middleware-next.
  if (!decision.headers.has('x-middleware-next')) return guardInviteHeaders(req, decision);
  const headers = new Headers(req.headers);
  // ALWAYS a fresh id: a value the browser sent is overwritten, so the id in IAM's logs is one this
  // server chose.
  headers.set(CORRELATION_HEADER, crypto.randomUUID());
  // The invite token header has ONE writer: this proxy. A value that the browser sent is deleted on every path,
  // so the accept action can trust the header (plan D7).
  headers.delete(INVITE_TOKEN_HEADER);
  const { basePath, pathname } = req.nextUrl;
  if (pathname.startsWith(INVITE_PREFIX)) {
    // callIam logs this header, so it names the page and never the token (spec § 10).
    headers.set(REQUEST_PATH_HEADER, `${basePath}${INVITE_PREFIX.slice(0, -1)}`);
    const token = pathname.slice(INVITE_PREFIX.length).split('/')[0] ?? '';
    if (token !== '') headers.set(INVITE_TOKEN_HEADER, token);
  } else {
    headers.set(REQUEST_PATH_HEADER, `${basePath}${pathname}`);
  }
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
  return guardInviteHeaders(req, proceed);
}

/*
 * Without a matcher the proxy runs for every CSS and JS file too, and a visitor with no cookie gets
 * a login redirect for each one (spec § 7.5). MEASURED (spec § 13 #4): this pattern, written
 * WITHOUT the /iam prefix, skips the static assets under the basePath.
 */
export const config = {
  matcher: ['/((?!_next/static|_next/image|favicon.ico).*)'],
};
