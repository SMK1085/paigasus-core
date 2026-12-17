// SPDX-License-Identifier: Apache-2.0
//
// SMA-954 J3 (spec § 6.10): the deployed consoles refuse a request that carries the agent marker,
// through the real Traefik ingress. An agent must not sign in, and must not use a human session.
//
// The five step titles are pinned by ci/kind/journeys-report.mjs (EXPECTED_STEPS), as for J1 and J2.
//
// The requests come from the page with `fetch`, not from Playwright's Node-side request API: the
// host names resolve only inside Chromium (see playwright.config.ts). A same-origin `fetch` may set
// the marker header, and it sends the `__Host-` session cookie when `credentials` is `include`.
// Steps 2 and 3 use `omit`: an unmarked login that carries a live session would end that session
// (see J1), and steps 4 and 5 need it. The unmarked control in step 3 runs in a NEW context, so it
// shows the login redirect to the IdP with no session cookie; that Keycloak page is never reused
// (SMA-652).
//
// The marker name comes from the pure core module of @paigasus/auth, not from a copy of the
// string. The package exports no pure subpath, and its `server` entry imports `server-only`,
// which throws outside a Next build, so the spec imports the module file itself.
import { expect, test, type Page } from '@playwright/test';
import { AGENT_EGRESS_HEADER } from '../../../../../packages/paigasus-auth/src/core/agent-egress';
import { CONSOLE_HOST, IDP_HOST, loginAt } from '../support/login';

type Answer = { readonly status: number; readonly type: string; readonly body: string; readonly cacheControl: string | null };

/** A same-origin GET that does not follow a redirect. `marked` adds the agent marker. */
async function get(page: Page, path: string, opts: { readonly marked: boolean; readonly session: boolean }): Promise<Answer> {
  return page.evaluate(
    async ({ path: p, header, marked, session }) => {
      const res = await fetch(p, {
        method: 'GET',
        headers: marked ? { [header]: '1' } : {},
        credentials: session ? 'include' : 'omit',
        redirect: 'manual',
        cache: 'no-store',
      });
      return { status: res.status, type: res.type, body: await res.text(), cacheControl: res.headers.get('cache-control') };
    },
    { path, header: AGENT_EGRESS_HEADER, marked: opts.marked, session: opts.session },
  );
}

/** A well-formed approval token (`v1.<43>.<43>`), so only the marker can explain a 403. */
const APPROVAL_PATH = `/gateway/approvals/v1.${'A'.repeat(43)}.${'A'.repeat(43)}`;

test('J3: a request with the agent marker is refused by both consoles through the ingress (SMA-954)', async ({ browser, page }) => {
  await test.step('log in at /iam/orgs', async () => {
    await loginAt(page, '/iam/orgs');
    expect(new URL(page.url()).hostname).toBe(CONSOLE_HOST);
  });

  await test.step('a marked /gateway/auth/login is 403 with an empty body and no-store', async () => {
    const answer = await get(page, '/gateway/auth/login', { marked: true, session: false });
    expect(answer.status).toBe(403);
    expect(answer.body).toBe('');
    expect(answer.cacheControl ?? '').toContain('no-store');
  });

  await test.step('the same login without the marker is the login redirect', async () => {
    // Control: the unmarked request is not refused, so the 403 above comes from the marker.
    const answer = await get(page, '/gateway/auth/login', { marked: false, session: false });
    expect(answer.type).toBe('opaqueredirect');
    // The redirect target: a fresh context with no cookie ends at the IdP form.
    const context = await browser.newContext({ ignoreHTTPSErrors: true });
    try {
      const fresh = await context.newPage();
      await fresh.goto(`https://${CONSOLE_HOST}/gateway/auth/login`);
      await expect(fresh).toHaveURL((url) => url.hostname === IDP_HOST);
    } finally {
      await context.close();
    }
  });

  await test.step('a marked approval page with a session is 403', async () => {
    const answer = await get(page, APPROVAL_PATH, { marked: true, session: true });
    expect(answer.status).toBe(403);
    expect(answer.body).toBe('');
    expect(answer.cacheControl ?? '').toContain('no-store');
  });

  await test.step('a marked IAM console page with a session is 403', async () => {
    const answer = await get(page, '/iam/orgs', { marked: true, session: true });
    expect(answer.status).toBe(403);
    expect(answer.body).toBe('');
    expect(answer.cacheControl ?? '').toContain('no-store');
  });
});
