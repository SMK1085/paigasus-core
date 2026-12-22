// SPDX-License-Identifier: Apache-2.0
//
// The middleware factory — AC 4: no authorization logic runs here, structurally, not by
// convention. Design doc § 10: `createAuthMiddleware({ publicPaths, loginPath })`.
//
// WHY THIS IS ITS OWN PACKAGE ENTRY POINT. Next's middleware runs in the edge runtime, which has
// no dynamic `process.env` (see @paigasus/next-config's src/runtime.ts) and no Redis client. If
// this file could import a store, a resolver, or `openid-client`, a future edit could make it
// start VALIDATING the cookie instead of merely checking its presence — and a middleware that can
// authorize is exactly the shape of CVE-2025-29927 (a middleware auth-bypass). Being its own entry
// point with its own import graph makes that class of edit impossible to land here by accident:
// there is no import path from this file to anything that knows what a session record, a grant,
// or a token look like. `tests/middleware.test.ts` asserts the transitive import graph directly,
// rather than trusting this comment to stay true.
//
// PRESENCE, NEVER VALIDITY. A forged or expired `__Host-pgs_sid` cookie passes THIS check and is
// rejected downstream, by the store lookup inside `getSession()` / `requireSession()`
// (src/next/get-session.ts). That is the control, not a limitation: the alternative — letting
// middleware decide who is authenticated — is the bug class this file exists to avoid.
import { NextResponse } from 'next/server';
import type { NextRequest } from 'next/server';
import { isAgentEgress } from './core/agent-egress';
import { RETURN_TO_COOKIE, RETURN_TO_COOKIE_MAX_LENGTH, RETURN_TO_TTL_SECONDS, SESSION_COOKIE } from './http/cookies';
import { AUTH_ROUTE_SUFFIXES } from './http/route-table';

export interface AuthMiddlewareOptions {
  /**
   * BasePath-RELATIVE pathnames that never require a session cookie, matched exactly against
   * `req.nextUrl.pathname`. Next removes the zone's basePath from that value before the proxy sees
   * it (measured, SMA-511 spec § 13 row 1: under `basePath: '/iam'` a request for `/iam/auth/login`
   * has `nextUrl.pathname === '/auth/login'`). So list `/auth/login`, never `/iam/auth/login`: a
   * prefixed entry never matches, and the login route then redirects to itself.
   *
   * MUST include every route `createAuthRoutes` serves — `/auth/login`, `/auth/callback`,
   * `/auth/logout`, `/auth/logout/callback` — or a signed-out visitor redirected to `loginPath` is
   * redirected right back to itself: `loginPath` has no cookie either, and this file has no way to
   * recognise it is already the login route without being told so explicitly.
   *
   * Use `authRoutePaths()` below to build this list instead of hand-copying it — a hand-copied list
   * drifts from `createAuthRoutes`'s own route table with no error anywhere: an app that forgets the
   * callback path here still builds and deploys, and the failure is a silent infinite redirect loop
   * (I5, final fix wave) rather than a build-time or lint-time signal.
   */
  publicPaths: readonly string[];
  /**
   * Where a signed-out visitor is sent, basePath-RELATIVE: usually `/auth/login`. The redirect
   * keeps the zone's basePath, so the browser lands on `/iam/auth/login`.
   */
  loginPath: string;
  /**
   * basePath-RELATIVE path prefixes, for example `/invite/`. A request under one of them is the ONLY kind that
   * gets the return-target cookie and the bare login URL: a visitor with no session cookie, and a GET with a
   * (maybe stale) session cookie. Every other page keeps the `returnTo` query. Use it for a page that holds a bearer
   * token in its path and calls `requireSession(runtime, { returnToInCookie: true })`: a stale session
   * cookie passes this proxy, `requireSession` redirects from a server component, and a server
   * component cannot write a cookie. So the proxy writes it first.    */
  returnToCookiePaths?: readonly string[];
}

/**
 * The four basePath-RELATIVE pathnames `createAuthRoutes` dispatches on, for use as
 * `AuthMiddlewareOptions.publicPaths` — I5, final fix wave.
 *
 * THE FAILURE THIS CLOSES. `publicPaths` used to be the caller's own hand-copied list, with nothing
 * binding it to `http/routes.ts`'s actual route table. Omit one path there — the callback path is
 * the easy one to miss — and `/auth/login` clears the session cookie, the IdP's redirect back to
 * `/auth/callback` arrives with no cookie, middleware (seeing a non-public path with no cookie)
 * bounces it BACK to `/auth/login`, which clears the cookie again and redirects again: the user
 * loops forever, with no error anywhere.
 *
 * BASEPATH-RELATIVE SINCE SMA-511 (spec § 7.1). The middleware compares `req.nextUrl.pathname`,
 * which Next gives without the basePath, so this list carries no basePath and takes no argument.
 * The core route table (`http/routes.ts`) is still keyed by the FULL path; `createAuthRouteHandler`
 * puts the basePath back for a route handler.
 *
 * Derived from `route-table.ts`'s shared `AUTH_ROUTE_SUFFIXES` tuple (SMA-626 § 3) — the same table
 * `http/routes.ts` builds its `Record<AuthRouteSuffix, …>` dispatch from. That module imports
 * nothing, so importing it here adds no new edge into this entry point's module graph, and AC 4's
 * import-graph guarantee is unchanged (see the file header and `tests/middleware.test.ts`).
 */
export function authRoutePaths(): readonly string[] {
  return [...AUTH_ROUTE_SUFFIXES];
}

/**
 * Refuses a basePath-PREFIXED `loginPath` or `publicPaths` entry, loudly (review, defect 2).
 *
 * THE SILENT CONTRACT CHANGE THIS CLOSES. Both options became basePath-RELATIVE in SMA-511 and both
 * are plain `string`, so a caller still passing the old full-path form (`'/iam/auth/login'`) type
 * checks and reproduces the exact redirect loop this file exists to prevent: `publicPaths` never
 * matches the `/auth/login` Next actually hands the proxy, and a clone of `nextUrl` re-adds the
 * prefix to `loginPath`, so the browser is sent to `/iam/iam/auth/login`. A 500 on every request is
 * a bad day; an infinite redirect with no error anywhere is a worse one.
 *
 * It runs PER REQUEST, not in `createAuthMiddleware`, because the zone's basePath is not known
 * until Next hands one over on `req.nextUrl` — the factory has nothing to compare against.
 *
 * A root-mounted zone (`basePath === ''`) is skipped: there every path "starts with" the basePath,
 * the relative and full forms are the same string, and there is nothing to get wrong.
 */
function assertBasePathRelative(basePath: string, option: string, paths: readonly string[]): void {
  if (basePath === '') return;
  for (const path of paths) {
    if (path !== basePath && !path.startsWith(`${basePath}/`)) continue;
    const relative = path.slice(basePath.length);
    throw new Error(
      `createAuthMiddleware: ${option} must be basePath-RELATIVE, but "${path}" carries this zone's basePath "${basePath}". ` +
        `Next removes the basePath from req.nextUrl.pathname before the proxy sees it, so a prefixed entry never matches and the login route redirects to itself. ` +
        `Write "${relative === '' ? '/' : relative}" instead, or build the list with authRoutePaths().`,
    );
  }
}

/**
 * Writes the return-target cookie. `ResponseCookies` URL-encodes the value, and `/auth/login` decodes it
 * once. A value too long for a cookie is not written; the caller then has no cookie, and `/auth/login`
 * uses the zone root.
 */
function setReturnToCookie(res: NextResponse, returnTo: string): void {
  if (encodeURIComponent(returnTo).length > RETURN_TO_COOKIE_MAX_LENGTH) return;
  res.cookies.set({ name: RETURN_TO_COOKIE, value: returnTo, httpOnly: true, secure: true, sameSite: 'lax', path: '/', maxAge: RETURN_TO_TTL_SECONDS });
}

/** Build this zone's middleware (Next 16: the zone's `proxy.ts`). */
export function createAuthMiddleware(options: AuthMiddlewareOptions): (req: NextRequest) => NextResponse {
  const publicPaths = new Set(options.publicPaths);
  const returnToCookiePaths = options.returnToCookiePaths ?? [];
  const onCookiePath = (pathname: string): boolean => returnToCookiePaths.some((prefix) => pathname.startsWith(prefix));

  return function authMiddleware(req: NextRequest): NextResponse {
    // basePath-RELATIVE: Next removes the zone's basePath from `nextUrl.pathname` (see publicPaths).
    // SMA-954: first check, before any path rule. A marked request is refused on every path.
    if (isAgentEgress(req.headers)) return new NextResponse(null, { status: 403, headers: { 'cache-control': 'no-store' } });

    const { pathname, basePath, search } = req.nextUrl;

    assertBasePathRelative(basePath, 'loginPath', [options.loginPath]);
    assertBasePathRelative(basePath, 'publicPaths', options.publicPaths);
    assertBasePathRelative(basePath, 'returnToCookiePaths', returnToCookiePaths);

    if (publicPaths.has(pathname)) {
      return NextResponse.next();
    }

    // PRESENCE ONLY (AC 4) — see the file header. Never call anything that would tell this cookie
    // apart from a forged one.
    if (req.cookies.has(SESSION_COOKIE)) {
      const next = NextResponse.next();
      // GET only. A cookie on a Server Action response makes Next re-render the page, and the action then loses its result.
      if (req.method === 'GET' && onCookiePath(pathname)) setReturnToCookie(next, `${basePath}${pathname}${search}`);
      return next;
    }

    // A clone of nextUrl keeps Next's basePath configuration, so a basePath-relative loginPath
    // redirects to `/iam/auth/login` exactly once (measured, spec § 13 row 1). `returnTo` is a FULL
    // path: the callback sends it back as a raw Location from a route handler, and Next does not
    // prefix that.
    const loginUrl = req.nextUrl.clone();
    loginUrl.pathname = options.loginPath;
    loginUrl.search = '';
    loginUrl.hash = '';
    const returnTo = `${basePath}${pathname}${search}`;
    // A page that holds a bearer token in its path keeps the target in a short cookie, not in the query
    // (SMA-974 sweep). EVERY OTHER page keeps the query: the cookie is ONE slot per browser, shared by every
    // tab and every zone on the origin, so it must serve only the few pages that need it. A target too long
    // for a cookie stays in the query, as before.
    if (!onCookiePath(pathname) || encodeURIComponent(returnTo).length > RETURN_TO_COOKIE_MAX_LENGTH) {
      loginUrl.searchParams.set('returnTo', returnTo);
      return NextResponse.redirect(loginUrl);
    }
    const redirect = NextResponse.redirect(loginUrl);
    setReturnToCookie(redirect, returnTo);
    return redirect;
  };
}
