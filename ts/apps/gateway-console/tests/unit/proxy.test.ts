// SPDX-License-Identifier: Apache-2.0
//
// proxy.ts under the real basePath (spec § 7.5, § 13 #1). A NextRequest built with
// `nextConfig: { basePath: '/gateway' }` strips the basePath from nextUrl.pathname exactly as Next does.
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
const NEXT_CONFIG = { basePath: '/gateway' };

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
  return new NextRequest(`${ORIGIN}${path}`, { method: init.method ?? 'GET', headers, nextConfig: { basePath: '/gateway' } });
}

/** NextResponse.next({ request: { headers } }) carries each overridden request header as x-middleware-request-<name>. */
function forwarded(res: Response, name: string): string | null {
  return res.headers.get(`x-middleware-request-${name}`);
}

describe('proxy', () => {
  it.each([
    '/gateway',
    '/gateway/healthz',
    '/gateway/readyz',
    '/gateway/auth/login',
    '/gateway/auth/callback',
    '/gateway/auth/logout',
    '/gateway/auth/logout/callback',
    '/gateway/api/chat',
    '/gateway/api/decision-trace',
    '/gateway/api/model-credential-test',
  ])('lets %s through with no cookie', (path) => {
    const res = proxy(request(path));
    expect(res.headers.get('location')).toBeNull();
  });

  // publicPaths is an EXACT-match set (@paigasus/auth middleware.ts), so opening /api/chat opens
  // no other path.
  it('still sends a visitor with no cookie on /gateway/api/chat/x to login', () => {
    const res = proxy(request('/gateway/api/chat/x'));
    expect(new URL(res.headers.get('location') ?? '', ORIGIN).pathname).toBe('/gateway/auth/login');
  });

  it('sends a visitor with no cookie to login ONCE under the basePath, and keeps the basePath in the returnTo query', () => {
    const res = proxy(request('/gateway/overview?offset=50'));
    const location = new URL(res.headers.get('location') ?? '', ORIGIN);
    expect(location.pathname).toBe('/gateway/auth/login');
    expect(location.searchParams.get('returnTo')).toBe('/gateway/overview?offset=50');
    expect(res.cookies.get('__Host-pgs_rt')).toBeUndefined();
  });

  it('lets a request with the session cookie through, and checks presence only', () => {
    const res = proxy(request('/gateway/overview', { cookie: true }));
    expect(res.headers.get('location')).toBeNull();
  });

  it('mints a fresh UUID correlation id into the REQUEST headers, overwriting one the browser sent', () => {
    const first = proxy(request('/gateway/overview', { cookie: true, headers: { 'paigasus-correlation-id': 'attacker-supplied' } }));
    const second = proxy(request('/gateway/overview', { cookie: true }));
    const a = forwarded(first, 'paigasus-correlation-id');
    const b = forwarded(second, 'paigasus-correlation-id');
    expect(a).toMatch(UUID_RE);
    expect(b).toMatch(UUID_RE);
    expect(a).not.toBe(b);
    expect(a).not.toBe('attacker-supplied');
  });

  it('records the public path, with the basePath and without the query', () => {
    const res = proxy(request('/gateway/overview?offset=50', { cookie: true }));
    expect(forwarded(res, 'x-paigasus-request-path')).toBe('/gateway/overview');
  });

  // SMA-795 D6: the approval path holds a bearer token, so the page must not leak it in a Referer
  // header or sit in a cache. Next sets its own Cache-Control on a dynamic page, so the proxy sets both.
  describe('the approval route (SMA-795)', () => {
    const T = `v1.${'A'.repeat(43)}.${'B'.repeat(43)}`;

    it('redirects a cookieless approval link to the bare login URL and keeps the full path in the returnTo cookie', () => {
      const res = proxy(request(`/gateway/approvals/${T}`));
      expect(res.headers.get('location')).toBe(`${ORIGIN}/gateway/auth/login`);
      expect(res.headers.get('location')).not.toContain(T);
      expect(res.cookies.get('__Host-pgs_rt')?.value).toBe(`/gateway/approvals/${T}`);
      expect(res.headers.get('referrer-policy')).toBe('no-referrer');
      expect(res.headers.get('cache-control')).toContain('no-store');
    });

    // A stale session cookie passes the proxy. The page then redirects from a server component, which cannot
    // write a cookie, so the proxy writes the return-target cookie on the pass-through response.
    it('writes the returnTo cookie on a pass-through approval request, and on no other page', () => {
      expect(proxy(request(`/gateway/approvals/${T}`, { cookie: true })).cookies.get('__Host-pgs_rt')?.value).toBe(`/gateway/approvals/${T}`);
      expect(proxy(request('/gateway/overview', { cookie: true })).cookies.get('__Host-pgs_rt')).toBeUndefined();
    });

    it('marks an approval page response no-referrer and no-store', () => {
      const res = proxy(request(`/gateway/approvals/${T}`, { cookie: true }));
      expect(res.headers.get('location')).toBeNull();
      expect(res.headers.get('referrer-policy')).toBe('no-referrer');
      expect(res.headers.get('cache-control')).toContain('no-store');
    });

    // MEASURED on the built server (SMA-795 follow-up): an upper-case or percent-encoded form of the
    // prefix never reaches the approval page. With a session cookie, `/gateway/Approvals/<token>` and
    // `/gateway/%61pprovals/<token>` answer 404, and Next routes by the literal segment. So the
    // prefix check stays an exact, case-sensitive match. This row fails if a form starts to match.
    it.each(['/gateway/Approvals/', '/gateway/%61pprovals/', '/gateway/approvals%2F'])('does not treat %s as the approval route', (prefix) => {
      const res = proxy(request(`${prefix}${T}`, { cookie: true }));
      expect(res.headers.get('referrer-policy')).toBeNull();
    });

    it('adds neither header to another path', () => {
      const res = proxy(request('/gateway/overview', { cookie: true }));
      expect(res.headers.get('referrer-policy')).toBeNull();
      expect(res.headers.get('cache-control')).toBeNull();
    });
  });

  // The proxy's allowed imports, as a strict-equality list. `server-only` is a no-op in the proxy
  // layer, and paigasus/boundaries/app-middleware is a DENY list of direct specifiers. So one new
  // import (for example @paigasus/console-core, which reaches @paigasus/auth/server through its
  // logger) would enter the proxy bundle with no lint error. Here it fails.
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
// config under the real basePath. MEASURED: a matcher written WITH the /gateway prefix matches no
// page here (Next prefixes the basePath again), so the "runs" cases fail; a matcher that drops one
// of the three exclusions fails the matching "skips" case.
describe('config.matcher (spec § 7.5, § 13 #4)', () => {
  it('is written WITHOUT the basePath', () => {
    expect(config.matcher).toEqual(['/((?!_next/static|_next/image|favicon.ico).*)']);
  });

  it.each(['/gateway/', '/gateway/overview', '/gateway/overview?offset=50', '/gateway/healthz', '/gateway/readyz', '/gateway/auth/login'])('runs the proxy for the page %s', (url) => {
    expect(unstable_doesMiddlewareMatch({ config, url, nextConfig: NEXT_CONFIG })).toBe(true);
  });

  it.each(['/gateway/_next/static/chunks/main.js', '/gateway/_next/image?url=%2Flogo.png&w=64&q=75', '/gateway/favicon.ico'])('skips the static asset %s', (url) => {
    expect(unstable_doesMiddlewareMatch({ config, url, nextConfig: NEXT_CONFIG })).toBe(false);
  });
});

describe('the agent marker (SMA-954)', () => {
  it.each(['/auth/login', '/auth/callback', `/approvals/v1.${'A'.repeat(43)}.${'A'.repeat(43)}`])('answers a marked request for %s with 403 and no continue header', (path) => {
    const res = proxy(request(`/gateway${path}`, { cookie: true, headers: { 'paigasus-agent-egress': '1' } }));
    expect(res.status).toBe(403);
    expect(res.headers.has('x-middleware-next')).toBe(false);
  });

  it('answers a marked POST with a next-action header and a cookie with 403', () => {
    const res = proxy(request(`/gateway/approvals/v1.${'A'.repeat(43)}.${'A'.repeat(43)}`, { cookie: true, method: 'POST', headers: { 'paigasus-agent-egress': '', 'next-action': 'x' } }));
    expect(res.status).toBe(403);
    expect(res.headers.has('x-middleware-next')).toBe(false);
  });

  it('an unmarked request with a cookie still continues', () => {
    const res = proxy(request(`/gateway/approvals/v1.${'A'.repeat(43)}.${'A'.repeat(43)}`, { cookie: true }));
    expect(res.headers.get('x-middleware-next')).toBe('1');
  });
});
