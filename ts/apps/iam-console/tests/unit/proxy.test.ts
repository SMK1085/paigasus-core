// SPDX-License-Identifier: Apache-2.0
//
// proxy.ts under the real basePath (spec § 7.5, § 13 #1). A NextRequest built with
// `nextConfig: { basePath: '/iam' }` strips the basePath from nextUrl.pathname exactly as Next does.
import { readFileSync } from 'node:fs';
import { unstable_doesMiddlewareMatch } from 'next/experimental/testing/server';
import { NextRequest } from 'next/server';
import ts from 'typescript';
import { describe, expect, it, vi } from 'vitest';
import { SESSION_COOKIE } from '@paigasus/auth/server';
import { CORRELATION_HEADER, REQUEST_PATH_HEADER } from '@paigasus/console-core';
import { config, proxy } from '../../proxy';

// Next's server installs globalThis.AsyncLocalStorage before any other module
// (next/dist/server/node-environment-baseline.js); vitest does not. Loading
// next/experimental/testing/server patches `console`, and without the global every later console
// call in this file throws "AsyncLocalStorage accessed in runtime where it is not available"
// (MEASURED, Next 16.3.4 under vitest 5.0.0). vi.hoisted runs before the imports above.
vi.hoisted(() => {
  const scope = globalThis as { AsyncLocalStorage?: unknown };
  scope.AsyncLocalStorage ??= process.getBuiltinModule('node:async_hooks').AsyncLocalStorage;
});

const ORIGIN = 'https://console.example.test';
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

/** The basePath next.config.ts compiles in. unstable_doesMiddlewareMatch prefixes each matcher with it, as Next does. */
const NEXT_CONFIG = { basePath: '/iam' };

/**
 * Every module specifier a source file imports, sorted and without duplicates. TypeScript's own
 * pre-processor reads them: static, type-only, side-effect, re-export, dynamic and require forms,
 * and never an import inside a comment.
 */
function importsOf(relative: string): string[] {
  const source = readFileSync(new URL(relative, import.meta.url), 'utf8');
  return [...new Set(ts.preProcessFile(source, true, true).importedFiles.map((file) => file.fileName))].sort();
}

function request(path: string, init: { cookie?: boolean; method?: string; headers?: Record<string, string> } = {}): NextRequest {
  const headers = new Headers(init.headers);
  if (init.cookie === true) headers.set('cookie', `${SESSION_COOKIE}=opaque-session-id`);
  return new NextRequest(`${ORIGIN}${path}`, { method: init.method ?? 'GET', headers, nextConfig: { basePath: '/iam' } });
}

/** NextResponse.next({ request: { headers } }) carries each overridden request header as x-middleware-request-<name>. */
function forwarded(res: Response, name: string): string | null {
  return res.headers.get(`x-middleware-request-${name}`);
}

describe('proxy', () => {
  it.each(['/iam', '/iam/healthz', '/iam/readyz', '/iam/auth/login', '/iam/auth/callback', '/iam/auth/logout', '/iam/auth/logout/callback'])('lets %s through with no cookie', (path) => {
    const res = proxy(request(path));
    expect(res.headers.get('location')).toBeNull();
  });

  it('sends a visitor with no cookie to login ONCE under the basePath, and keeps the basePath in the returnTo query', () => {
    const res = proxy(request('/iam/orgs?offset=50'));
    const location = new URL(res.headers.get('location') ?? '', ORIGIN);
    expect(location.pathname).toBe('/iam/auth/login');
    expect(location.searchParams.get('returnTo')).toBe('/iam/orgs?offset=50');
    expect(res.cookies.get('__Host-pgs_rt')).toBeUndefined();
  });

  it('lets a request with the session cookie through, and checks presence only', () => {
    const res = proxy(request('/iam/orgs', { cookie: true }));
    expect(res.headers.get('location')).toBeNull();
  });

  it('mints a fresh UUID correlation id into the REQUEST headers, overwriting one the browser sent', () => {
    const first = proxy(request('/iam/orgs', { cookie: true, headers: { 'paigasus-correlation-id': 'chosen-by-the-browser' } }));
    const second = proxy(request('/iam/orgs', { cookie: true }));
    const a = forwarded(first, 'paigasus-correlation-id');
    const b = forwarded(second, 'paigasus-correlation-id');
    expect(a).toMatch(UUID_RE);
    expect(b).toMatch(UUID_RE);
    expect(a).not.toBe(b);
  });

  it('records the public path, with the basePath and without the query', () => {
    const res = proxy(request('/iam/orgs/abc?offset=50', { cookie: true }));
    expect(forwarded(res, 'x-paigasus-request-path')).toBe('/iam/orgs/abc');
  });

  // The proxy's allowed imports, as a strict-equality list. `server-only` is a no-op in the proxy
  // layer, and paigasus/boundaries/app-middleware is a DENY list of direct specifiers. So one new
  // import (for example @paigasus/console-core, which reaches @paigasus/auth/server through its
  // logger) would enter the proxy bundle with no lint error. Here it fails.
  //
  // SMA-512: the two header names used to come from ./lib/correlation-header, which moved into
  // @paigasus/console-core. That package's one entry re-exports the logger too, so importing it
  // here would be exactly the widening this test exists to catch — proxy.ts inlines the two
  // constants instead (paigasus/boundaries/app-middleware bans @paigasus/console-core here).
  it('imports only the allowed modules in proxy.ts', () => {
    expect(importsOf('../../proxy.ts')).toEqual(['@paigasus/auth/middleware', 'next/server']);
  });

  // This assertion exists because proxy.ts cannot import @paigasus/console-core (the row above,
  // and the DENIED boundary row for it). Without it, the two header names would be stated in two
  // places with nothing binding them: a rename in
  // ts/packages/paigasus-console-core/src/correlation-header.ts would silently stop the proxy's
  // headers from being read anywhere downstream. It reads the names FROM the package — the source
  // of truth — and checks them against the exact literals proxy.ts sets and the `forwarded(...)`
  // assertions above already use ('paigasus-correlation-id', 'x-paigasus-request-path'). Combined
  // with those functional tests (which fail if proxy.ts's own inlined literal ever drifts), the two
  // sides stay bound even though neither can import the other.
  it("binds the package's header names to the literals proxy.ts inlines", () => {
    expect(CORRELATION_HEADER).toBe('paigasus-correlation-id');
    expect(REQUEST_PATH_HEADER).toBe('x-paigasus-request-path');
  });
});

// Next's own matcher evaluation (next/experimental/testing/server), run against the exported
// config under the real basePath. MEASURED: a matcher written WITH the /iam prefix matches no page
// here (Next prefixes the basePath again), so the "runs" cases fail; a matcher that drops one of
// the three exclusions fails the matching "skips" case.
describe('config.matcher (spec § 7.5, § 13 #4)', () => {
  it('is written WITHOUT the basePath', () => {
    expect(config.matcher).toEqual(['/((?!_next/static|_next/image|favicon.ico).*)']);
  });

  it.each(['/iam/', '/iam/orgs', '/iam/orgs?offset=50', '/iam/healthz', '/iam/readyz', '/iam/auth/login'])('runs the proxy for the page %s', (url) => {
    expect(unstable_doesMiddlewareMatch({ config, url, nextConfig: NEXT_CONFIG })).toBe(true);
  });

  it.each(['/iam/_next/static/chunks/main.js', '/iam/_next/image?url=%2Flogo.png&w=64&q=75', '/iam/favicon.ico'])('skips the static asset %s', (url) => {
    expect(unstable_doesMiddlewareMatch({ config, url, nextConfig: NEXT_CONFIG })).toBe(false);
  });
});

describe('the agent marker (SMA-954)', () => {
  it.each(['/auth/login', '/auth/callback', '/orgs'])('answers a marked request for %s with 403 and no continue header', (path) => {
    const res = proxy(request(`/iam${path}`, { cookie: true, headers: { 'paigasus-agent-egress': '1' } }));
    expect(res.status).toBe(403);
    expect(res.headers.has('x-middleware-next')).toBe(false);
  });

  it('answers a marked POST with a next-action header and a cookie with 403', () => {
    const res = proxy(request('/iam/orgs', { cookie: true, method: 'POST', headers: { 'paigasus-agent-egress': '', 'next-action': 'x' } }));
    expect(res.status).toBe(403);
    expect(res.headers.has('x-middleware-next')).toBe(false);
  });

  it('an unmarked request with a cookie still continues', () => {
    const res = proxy(request('/iam/orgs', { cookie: true }));
    expect(res.headers.get('x-middleware-next')).toBe('1');
  });
});

// SMA-974 spec § 9.3, plan D7. The accept page holds the invite token in its URL path. The proxy keeps the token
// out of the Referer and out of a cache, writes the request path WITHOUT the token (callIam logs that header),
// and is the ONLY writer of the token header that the accept action reads. A forged header is dropped on every path.
describe('the invite path (SMA-974)', () => {
  const TOKEN = 'Ab-_'.repeat(10) + 'xyz';
  const INVITE = `/iam/invite/${TOKEN}`;

  it('sets_no_referrer_and_no_store_on_an_invite_path_and_its_login_redirect', () => {
    const redirect = proxy(request(INVITE));
    expect(redirect.headers.get('location')).not.toBeNull();
    expect(redirect.headers.get('referrer-policy')).toBe('no-referrer');
    expect(redirect.headers.get('cache-control')).toBe('no-store');

    const passed = proxy(request(INVITE, { cookie: true }));
    expect(passed.headers.get('x-middleware-next')).toBe('1');
    expect(passed.headers.get('referrer-policy')).toBe('no-referrer');
    expect(passed.headers.get('cache-control')).toBe('no-store');

    // Another page keeps the headers that Next chooses.
    const other = proxy(request('/iam/orgs', { cookie: true }));
    expect(other.headers.get('referrer-policy')).toBeNull();
    expect(other.headers.get('cache-control')).toBeNull();
  });

  it('writes_the_request_path_without_the_token', () => {
    const res = proxy(request(INVITE, { cookie: true }));
    expect(forwarded(res, 'x-paigasus-request-path')).toBe('/iam/invite');
    expect(JSON.stringify([...res.headers])).not.toContain(`x-paigasus-request-path","/iam/invite/`);
  });

  // SMA-974 sweep: the token stays out of the login URL. A visitor with no cookie gets the return-target cookie on the
  // login redirect. A visitor with a stale cookie passes the proxy, and the page redirects from a server component,
  // which cannot write a cookie, so the proxy writes it on the pass-through response.
  it('keeps_the_invite_token_out_of_the_login_url_and_in_the_returnto_cookie', () => {
    const redirect = proxy(request(INVITE));
    expect(redirect.headers.get('location')).toBe(`${ORIGIN}/iam/auth/login`);
    expect(redirect.headers.get('location')).not.toContain(TOKEN);
    expect(redirect.cookies.get('__Host-pgs_rt')?.value).toBe(INVITE);

    expect(proxy(request(INVITE, { cookie: true })).cookies.get('__Host-pgs_rt')?.value).toBe(INVITE);
    expect(proxy(request('/iam/orgs', { cookie: true })).cookies.get('__Host-pgs_rt')).toBeUndefined();
  });

  it('sets_the_invite_token_header_from_the_path_and_drops_a_forged_one', () => {
    const forged = { 'x-paigasus-invite-token': 'B'.repeat(43) };
    const invite = proxy(request(INVITE, { cookie: true, headers: forged }));
    expect(forwarded(invite, 'x-paigasus-invite-token')).toBe(TOKEN);

    // On every other path the header the browser sent is removed from the request that the app sees.
    for (const path of ['/iam/orgs', '/iam/invite', '/iam/healthz', '/iam/auth/callback']) {
      const res = proxy(request(path, { cookie: true, headers: forged }));
      expect(res.headers.get('x-middleware-next'), path).toBe('1');
      expect(forwarded(res, 'x-paigasus-invite-token'), path).toBeNull();
      expect((res.headers.get('x-middleware-override-headers') ?? '').split(','), path).not.toContain('x-paigasus-invite-token');
    }
  });

  // proxy.ts cannot import lib/invite.ts (server-only, and it reaches @paigasus/auth/server). So the two
  // literals are bound here, as the correlation header names are above.
  it('binds the literals that proxy.ts inlines to lib/invite.ts', async () => {
    const { INVITE_PATH, INVITE_TOKEN_HEADER } = await import('../../lib/invite');
    expect(INVITE_TOKEN_HEADER).toBe('x-paigasus-invite-token');
    expect(INVITE_PATH).toBe('/invite');
  });
});
