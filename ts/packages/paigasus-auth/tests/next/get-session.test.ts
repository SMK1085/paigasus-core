// SPDX-License-Identifier: Apache-2.0
//
// design doc § 10.1's stale-cookie recovery: getSession() never redirects, requireSession() does.
// `next/headers` and `next/navigation` are mocked — this suite runs in plain Node, with no Next
// request context to read cookies from or to redirect within.
import { beforeEach, describe, expect, it, vi } from 'vitest';

const { cookiesMock, headersMock, redirectMock } = vi.hoisted(() => ({
  cookiesMock: vi.fn(),
  headersMock: vi.fn(),
  // Mirrors Next's own redirect(): it never returns, it throws a sentinel the framework's
  // rendering pipeline catches. Asserting on the thrown message is how these tests observe both
  // WHETHER redirect() was called and with WHAT url, from a single `rejects.toThrow` assertion.
  redirectMock: vi.fn((url: string) => {
    throw new Error(`NEXT_REDIRECT:${url}`);
  }),
}));

vi.mock('next/headers', () => ({ cookies: cookiesMock, headers: headersMock }));
vi.mock('next/navigation', () => ({ redirect: redirectMock }));

import { getSession, requireSession } from '../../src/next/get-session.js';
import { MemorySessionStore } from '../../src/adapters/memory-store.js';
import { noopLogger } from '../../src/adapters/noop-logger.js';
import { RefreshRejected, SessionStoreUnavailable } from '../../src/core/errors.js';
import type { SessionRecord } from '../../src/core/session.js';
import { SESSION_COOKIE } from '../../src/http/cookies.js';
import type { AuthEventFields, AuthEventName, AuthLogger } from '../../src/ports/logger.js';
import { sidTag } from '../../src/ports/logger.js';
import type { SessionStore } from '../../src/ports/session-store.js';
import type { AuthRuntime } from '../../src/runtime.js';

/** A store whose `get` always rejects with `SessionStoreUnavailable` — a Redis blip. */
function unavailableStore(): SessionStore {
  return {
    get: () => Promise.reject(new SessionStoreUnavailable('session store unavailable (redis://<redacted>)')),
    set: () => Promise.resolve(false),
    delete: () => Promise.resolve(),
    tryAcquireLock: () => Promise.resolve(false),
    releaseLock: () => Promise.resolve(),
    putTransaction: () => Promise.resolve(),
    takeTransaction: () => Promise.resolve(null),
    close: () => Promise.resolve(),
  };
}

/** Records every event emitted, so a test can assert a store outage is logged, not silent. */
function recordingLogger(): { logger: AuthLogger; events: Array<[AuthEventName, AuthEventFields]> } {
  const events: Array<[AuthEventName, AuthEventFields]> = [];
  return { logger: { event: (name, fields) => void events.push([name, { ...fields }]) }, events };
}

/** A cookie jar shaped like Next's `ReadonlyRequestCookies` — only the `.get` method is used. */
function cookieJar(sid?: string): { get(name: string): { name: string; value: string } | undefined } {
  return {
    get: (name: string) => (name === SESSION_COOKIE && sid !== undefined ? { name, value: sid } : undefined),
  };
}

/** SMA-704. Wraps a real store and appends each `tryAcquireLock` call to `order`. */
function lockOrderStore(inner: SessionStore, order: string[]): SessionStore {
  return {
    get: (sid) => inner.get(sid),
    set: (sid, rec, ttlMs, expectedRev) => inner.set(sid, rec, ttlMs, expectedRev),
    delete: (sid) => inner.delete(sid),
    tryAcquireLock: (sid, token, ttlMs) => {
      order.push('tryAcquireLock');
      return inner.tryAcquireLock(sid, token, ttlMs);
    },
    releaseLock: (sid, token) => inner.releaseLock(sid, token),
    putTransaction: (txnId, tx, ttlMs) => inner.putTransaction(txnId, tx, ttlMs),
    takeTransaction: (txnId) => inner.takeTransaction(txnId),
    close: () => inner.close(),
  };
}

/** Every method but `ensureDiscovered` throws: getSession never needs to call the OIDC client or
 * the resolver in this suite (the test records are never near their skew window), so a call here
 * is a defect. `ensureDiscovered` resolves, so a test that overrides `refresh` keeps its path
 * (SMA-704). */
function unusedOidc(): AuthRuntime['oidc'] {
  const fail = () => Promise.reject(new Error('unexpectedly called'));
  return {
    ensureDiscovered: () => Promise.resolve(),
    buildAuthorizationUrl: fail,
    authorizationCodeGrant: fail,
    refresh: fail,
    revoke: fail,
    buildEndSessionUrl: fail,
    discoveryStatus: () => 'discovered',
  };
}

function baseRuntime(store: SessionStore): AuthRuntime {
  return {
    store,
    resolver: { resolve: () => Promise.reject(new Error('unexpectedly called')) },
    logger: noopLogger,
    oidc: unusedOidc(),
    publicOrigin: 'https://app.example.com',
    redirectUri: 'https://app.example.com/iam/auth/callback',
    postLogoutRedirectUri: 'https://app.example.com/iam/',
    clientId: 'paigasus-console',
    cookieDomainless: true,
    skewMs: 30_000,
    lockTtlMs: 10_000,
    lockWaitMs: 3_000,
    ttlMs: 28_800_000,
    absoluteTtlMs: 86_400_000,
    zone: 'iam',
    basePath: '/iam',
  };
}

function liveRecord(): SessionRecord {
  const now = Date.now();
  return {
    version: 2,
    rev: 0,
    accessToken: 'AT-live',
    accessExpiresAt: now + 999_000,
    absoluteExpiresAt: now + 999_000,
    idToken: 'IDT-live',
    idTokenClaims: { iss: 'https://idp.example.com', sub: 'u1' },
    principal: { principalPrn: null, issuer: 'https://idp.example.com', subject: 'u1', memberships: [], roleGrants: [], grantsAvailable: false },
  };
}

beforeEach(() => {
  cookiesMock.mockReset();
  headersMock.mockReset();
  headersMock.mockResolvedValue(new Headers());
  redirectMock.mockClear();
});

describe('getSession', () => {
  it.each(['1', ''])('returns null for a marked request (value %j) with a valid session cookie, and reads no session', async (value) => {
    const store = new MemorySessionStore();
    await store.set('sid-live', liveRecord(), 60_000, null);
    const getSpy = vi.spyOn(store, 'get');
    cookiesMock.mockResolvedValue(cookieJar('sid-live'));
    headersMock.mockResolvedValue(new Headers({ 'paigasus-agent-egress': value }));

    await expect(getSession(baseRuntime(store))).resolves.toBeNull();
    expect(getSpy).not.toHaveBeenCalled();
  });

  it('returns null when no cookie is present, and never redirects', async () => {
    cookiesMock.mockResolvedValue(cookieJar());
    const runtime = baseRuntime(new MemorySessionStore());

    await expect(getSession(runtime)).resolves.toBeNull();
    expect(redirectMock).not.toHaveBeenCalled();
  });

  it('returns null when the cookie names a deleted record', async () => {
    // A fresh, empty store: the cookie names a sid nothing was ever written under — the same
    // shape as a record that WAS written and has since been deleted (absolute expiry, a logout
    // in another tab, a version bump). resolveSession treats both identically.
    cookiesMock.mockResolvedValue(cookieJar('ghost-sid'));
    const runtime = baseRuntime(new MemorySessionStore());

    await expect(getSession(runtime)).resolves.toBeNull();
    expect(redirectMock).not.toHaveBeenCalled();
  });

  it('returns null, not a throw, when the store is unavailable', async () => {
    cookiesMock.mockResolvedValue(cookieJar('some-sid'));
    const runtime = baseRuntime(unavailableStore());

    await expect(getSession(runtime)).resolves.toBeNull();
    expect(redirectMock).not.toHaveBeenCalled();
  });

  // I4 (final fix wave): before this, an IdP outage during refresh surfaced here as ONLY
  // `store.unavailable` with `stage: 'get_session'` — the SAME event a genuine Redis outage
  // produces, so an operator investigating a mass sign-out during an IdP incident chased a
  // perfectly healthy store. This file's catch is generic by design (§ 10.1: any resolveSession
  // failure degrades to signed-out, never a 500) — but a refresh failure now ALSO carries
  // `session.refresh_failed`, emitted where it actually happens (core/single-flight.ts, tested
  // directly there), which is the signal that was missing and is what makes the two causes
  // distinguishable at all.
  //
  // SMA-626 § 2.4 (task 7) then narrowed this catch's OWN classification: the generic
  // `Error` this fixture rejects with is not a `SessionStoreUnavailable`, so it now logs
  // `session.resolve_failed` here, never `store.unavailable` — the whole point being that an
  // IdP outage must never raise the store-outage signal against a perfectly healthy store.
  it('logs session.refresh_failed AND session.resolve_failed, NEVER store.unavailable, when the IdP refresh call fails', async () => {
    cookiesMock.mockResolvedValue(cookieJar('sid-needs-refresh'));
    const store = new MemorySessionStore();
    await store.set('sid-needs-refresh', { ...liveRecord(), accessExpiresAt: Date.now() - 1, refreshToken: 'RT' }, 999_000, null);
    const { logger, events } = recordingLogger();
    const runtime = {
      ...baseRuntime(store),
      logger,
      oidc: { ...unusedOidc(), refresh: () => Promise.reject(new Error('token endpoint returned 503')) },
    };

    await expect(getSession(runtime)).resolves.toBeNull();

    expect(events).toContainEqual(['session.refresh_failed', { sid: sidTag('sid-needs-refresh'), reason: 'transient', degraded: false }]);
    expect(events).toContainEqual(['session.resolve_failed', { sid: sidTag('sid-needs-refresh'), stage: 'get_session' }]);
    expect(events.some(([name]) => name === 'store.unavailable')).toBe(false);
  });

  // SMA-681 D6. getSession must hand resolveSession the runtime's real `revoke`: on an ID-token
  // mismatch nothing else revokes the refresh tokens. A no-op `revoke` there reds this test.
  it('revokes through runtime.oidc and returns null when a refreshed ID token names another subject', async () => {
    cookiesMock.mockResolvedValue(cookieJar('sid-mismatch'));
    const store = new MemorySessionStore();
    await store.set('sid-mismatch', { ...liveRecord(), accessExpiresAt: Date.now() - 1, refreshToken: 'RT-old' }, 999_000, null);
    const revoked: string[] = [];
    const runtime = {
      ...baseRuntime(store),
      oidc: {
        ...unusedOidc(),
        refresh: () =>
          Promise.resolve({ accessToken: 'AT2', refreshToken: 'RT-new', expiresIn: 300, rotatedIdToken: { token: 'IDT-other', claims: { iss: 'https://idp.example.com', sub: 'someone-else' } } }),
        revoke: (token: string) => {
          revoked.push(token);
          return Promise.resolve();
        },
      },
    };

    await expect(getSession(runtime)).resolves.toBeNull();

    expect(revoked).toEqual(['RT-new', 'RT-old']);
    expect(await store.get('sid-mismatch')).toBeNull();
  });

  // SMA-704 test 9. The guard on the PRODUCTION line in resolveDepsFor: getSession must wire
  // `prepareRefresh` to runtime.oidc.ensureDiscovered, and resolveSession must await it before the
  // lock. `ensureDiscovered` resolves after a macrotask, so a missing `await` fails too.
  it('SMA-704 test 9: runtime.oidc.ensureDiscovered resolves before the first tryAcquireLock', async () => {
    cookiesMock.mockResolvedValue(cookieJar('sid-cold'));
    const inner = new MemorySessionStore();
    await inner.set('sid-cold', { ...liveRecord(), accessExpiresAt: Date.now() - 1, refreshToken: 'RT' }, 999_000, null);
    const order: string[] = [];
    const runtime = {
      ...baseRuntime(lockOrderStore(inner, order)),
      oidc: {
        ...unusedOidc(),
        ensureDiscovered: async (): Promise<void> => {
          await new Promise((r) => setTimeout(r, 20));
          order.push('ensureDiscovered:resolved');
        },
        refresh: () => {
          order.push('refresh');
          return Promise.resolve({ accessToken: 'AT2', refreshToken: 'RT2', expiresIn: 300 });
        },
      },
    };

    await expect(getSession(runtime)).resolves.toMatchObject({ accessToken: 'AT2' });

    expect(order).toEqual(['ensureDiscovered:resolved', 'tryAcquireLock', 'refresh']);
  });
});

describe('requireSession', () => {
  it("calls next/navigation's redirect() with the basePath-RELATIVE login path and a returnTo that keeps the basePath", async () => {
    cookiesMock.mockResolvedValue(cookieJar());
    const runtime = baseRuntime(new MemorySessionStore());

    await expect(requireSession(runtime, { returnTo: '/iam/dashboard' })).rejects.toThrow('NEXT_REDIRECT:/auth/login?returnTo=%2Fiam%2Fdashboard');
    expect(redirectMock).toHaveBeenCalledWith('/auth/login?returnTo=%2Fiam%2Fdashboard');
  });

  // SMA-511 spec § 13 row 1: Next's redirect() adds the basePath itself, with no duplicate check, so
  // `redirect('/iam/auth/login')` lands on `/iam/iam/auth/login`.
  it('never passes the basePath to redirect()', async () => {
    cookiesMock.mockResolvedValue(cookieJar());

    await expect(requireSession(baseRuntime(new MemorySessionStore()))).rejects.toThrow();

    const [target] = redirectMock.mock.lastCall ?? [];
    expect(target).toBe('/auth/login?returnTo=%2Fiam%2F');
  });

  // SMA-974 sweep: a path with a bearer token must stay out of the login URL. The proxy keeps the path in a
  // cookie, and the redirect then names the bare login path.
  it('redirects to the bare login path when the returnTo travels in a cookie', async () => {
    cookiesMock.mockResolvedValue(cookieJar());
    const runtime = baseRuntime(new MemorySessionStore());

    await expect(requireSession(runtime, { returnTo: '/iam/invite/SECRET-TOKEN', returnToInCookie: true })).rejects.toThrow('NEXT_REDIRECT:/auth/login');
    expect(redirectMock).toHaveBeenCalledWith('/auth/login');
    expect(JSON.stringify(redirectMock.mock.calls)).not.toContain('SECRET-TOKEN');
  });

  it('falls back to the zone root when returnTo is not a valid same-origin path', async () => {
    cookiesMock.mockResolvedValue(cookieJar());
    const runtime = baseRuntime(new MemorySessionStore());

    await expect(requireSession(runtime, { returnTo: 'https://evil.example.com' })).rejects.toThrow('NEXT_REDIRECT:/auth/login?returnTo=%2Fiam%2F');
  });

  it('falls back to "/" on a root-mounted zone', async () => {
    cookiesMock.mockResolvedValue(cookieJar());
    const runtime = { ...baseRuntime(new MemorySessionStore()), basePath: '' };

    await expect(requireSession(runtime)).rejects.toThrow('NEXT_REDIRECT:/auth/login?returnTo=%2F');
  });

  it('returns the record when a session exists, without redirecting', async () => {
    const store = new MemorySessionStore();
    const record = liveRecord();
    await store.set('sid-live', record, 999_000, null);
    cookiesMock.mockResolvedValue(cookieJar('sid-live'));
    const runtime = baseRuntime(store);

    await expect(requireSession(runtime)).resolves.toMatchObject({ accessToken: 'AT-live' });
    expect(redirectMock).not.toHaveBeenCalled();
  });
});

// ---------------------------------------------------------------------------------------------
// SMA-626 § 2.4. This catch used to log `store.unavailable` for EVERY failure, so an identity-
// provider outage raised the store-outage rate while Redis was perfectly healthy and an operator
// went and inspected the wrong system. `store.unavailable` now means the store, and nothing else.
// ---------------------------------------------------------------------------------------------
describe('getSession failure attribution (SMA-626 § 2.4)', () => {
  it('logs store.unavailable ONLY for a SessionStoreUnavailable', async () => {
    cookiesMock.mockResolvedValue(cookieJar('some-sid'));
    const { logger, events } = recordingLogger();

    await getSession({ ...baseRuntime(unavailableStore()), logger });

    expect(events).toEqual([['store.unavailable', { sid: sidTag('some-sid'), stage: 'get_session' }]]);
  });

  it('logs store.unavailable for a SessionStoreUnavailable from a second module copy (SMA-653 D8)', async () => {
    vi.resetModules();
    const foreign = await import('../../src/core/errors.js');
    expect(foreign.SessionStoreUnavailable).not.toBe(SessionStoreUnavailable);
    cookiesMock.mockResolvedValue(cookieJar('some-sid'));
    const { logger, events } = recordingLogger();
    const store: SessionStore = { ...unavailableStore(), get: () => Promise.reject(new foreign.SessionStoreUnavailable('down')) };

    await expect(getSession({ ...baseRuntime(store), logger })).resolves.toBeNull();

    expect(events).toEqual([['store.unavailable', { sid: sidTag('some-sid'), stage: 'get_session' }]]);
  });

  it('logs session.resolve_failed, NOT store.unavailable, when the IdP definitively rejects', async () => {
    cookiesMock.mockResolvedValue(cookieJar('sid-needs-refresh'));
    const store = new MemorySessionStore();
    await store.set('sid-needs-refresh', { ...liveRecord(), accessExpiresAt: Date.now() - 1, refreshToken: 'RT' }, 999_000, null);
    const { logger, events } = recordingLogger();

    await expect(
      getSession({
        ...baseRuntime(store),
        logger,
        oidc: { ...unusedOidc(), refresh: () => Promise.reject(new RefreshRejected('invalid_grant')) },
      }),
    ).resolves.toBeNull();

    expect(events).toContainEqual(['session.resolve_failed', { sid: sidTag('sid-needs-refresh'), stage: 'get_session' }]);
    expect(events.some(([name]) => name === 'store.unavailable')).toBe(false);
  });

  // SMA-657. The end-to-end half of the fix, and the only unit-level place it is observable.
  // A LIVE access token inside the skew window is required: before the fix `resolveSession`
  // degrades and getSession returns a session with refreshState 'failed'; after it, the call
  // throws and getSession returns null. With a hard-expired token the row passes either way.
  it('returns null when the IdP rejects with a RefreshRejected from a SECOND module copy', async () => {
    vi.resetModules();
    const foreign = await import('../../src/core/errors.js');
    expect(foreign.RefreshRejected).not.toBe(RefreshRejected);
    cookiesMock.mockResolvedValue(cookieJar('sid-needs-refresh'));
    const store = new MemorySessionStore();
    // baseRuntime's skewMs is 30_000, so +15_000 is inside the window and still live.
    await store.set('sid-needs-refresh', { ...liveRecord(), accessExpiresAt: Date.now() + 15_000, refreshToken: 'RT' }, 999_000, null);
    const { logger, events } = recordingLogger();

    await expect(
      getSession({
        ...baseRuntime(store),
        logger,
        oidc: { ...unusedOidc(), refresh: () => Promise.reject(new foreign.RefreshRejected('invalid_grant')) },
      }),
    ).resolves.toBeNull();

    expect(events).toContainEqual(['session.refresh_failed', { sid: sidTag('sid-needs-refresh'), reason: 'rejected', degraded: false }]);
    expect(await store.get('sid-needs-refresh')).toBeNull();
  });

  // The SessionStore port is exported publicly and an injected store, a decorator, or a future
  // adapter may fail with any error class. This outcome is DELIBERATE and documented in
  // ports/session-store.ts, not an accident — the test exists so the decision is visible rather
  // than surviving only because every current fixture happens to throw the right class.
  it('a store failing with some OTHER error class logs session.resolve_failed', async () => {
    cookiesMock.mockResolvedValue(cookieJar('some-sid'));
    const store = new MemorySessionStore();
    store.get = () => Promise.reject(new Error('a decorator blew up'));
    const { logger, events } = recordingLogger();

    await expect(getSession({ ...baseRuntime(store), logger })).resolves.toBeNull();

    expect(events).toEqual([['session.resolve_failed', { sid: sidTag('some-sid'), stage: 'get_session' }]]);
  });
});
