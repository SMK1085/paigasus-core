// SPDX-License-Identifier: Apache-2.0
//
// SMA-954 J3 (spec § 6.10): the deployed consoles refuse a request that carries the agent marker,
// through the real Traefik ingress. An agent must not sign in, and must not use a human session.
//
// The five step titles are pinned by ci/kind/journeys-report.mjs (EXPECTED_STEPS), as for J1 and J2.
//
// Every marked request is a TOP-LEVEL NAVIGATION that carries the header. `handleLogin` answers
// an empty 403 to every request whose `Sec-Fetch-Mode` is not `navigate` (a page `fetch` sends
// `cors`), so a `fetch` could not tell the marker from that guard: an unmarked `fetch` got 403
// too. A navigation sends `navigate`, so only the marker can explain a 403 here. Each marked
// navigation has an unmarked control that does not get 403. Playwright's Node-side request API is
// not usable: the host names resolve only inside Chromium (see playwright.config.ts).
//
// `extraHTTPHeaders` and `setExtraHTTPHeaders` add the header to every request of the context or
// page. A marked navigation ends at the 403, so no marked request reaches the IdP. Every new
// context is closed, and no Keycloak page is reused (SMA-652).
//
// The marker name comes from the pure core module of @paigasus/auth, not from a copy of the
// string. The package exports no pure subpath, and its `server` entry imports `server-only`,
// which throws outside a Next build, so the spec imports the module file itself.
import { expect, test } from '@playwright/test';
import { AGENT_EGRESS_HEADER } from '../../../../../packages/paigasus-auth/src/core/agent-egress';
import { CONSOLE_HOST, IDP_HOST, loginAt } from '../support/login';

/** A well-formed approval token (`v1.<43>.<43>`), so only the marker can explain a 403. */
const APPROVAL_PATH = `/gateway/approvals/v1.${'A'.repeat(43)}.${'A'.repeat(43)}`;
const LOGIN_URL = `https://${CONSOLE_HOST}/gateway/auth/login`;

test('J3: a request with the agent marker is refused by both consoles through the ingress (SMA-954)', async ({ browser, page }) => {
  await test.step('log in at /iam/orgs', async () => {
    await loginAt(page, '/iam/orgs');
    expect(new URL(page.url()).hostname).toBe(CONSOLE_HOST);
  });

  await test.step('a marked /gateway/auth/login is 403 with an empty body and no-store', async () => {
    const context = await browser.newContext({ ignoreHTTPSErrors: true, extraHTTPHeaders: { [AGENT_EGRESS_HEADER]: '1' } });
    try {
      const marked = await context.newPage();
      const response = await marked.goto(LOGIN_URL);
      expect(response).not.toBeNull();
      expect(response?.status()).toBe(403);
      expect(await response?.text()).toBe('');
      expect(response?.headers()['cache-control'] ?? '').toContain('no-store');
    } finally {
      await context.close();
    }
  });

  await test.step('the same login without the marker is the login redirect', async () => {
    // Control: the same navigation with no marker ends at the IdP form, so the 403 comes from the marker.
    const context = await browser.newContext({ ignoreHTTPSErrors: true });
    try {
      const fresh = await context.newPage();
      await fresh.goto(LOGIN_URL);
      await expect(fresh).toHaveURL((url) => url.hostname === IDP_HOST);
    } finally {
      await context.close();
    }
  });

  await test.step('a marked approval page with a session is 403', async () => {
    await page.setExtraHTTPHeaders({ [AGENT_EGRESS_HEADER]: '1' });
    try {
      const response = await page.goto(APPROVAL_PATH);
      expect(response?.status()).toBe(403);
      expect(await response?.text()).toBe('');
    } finally {
      await page.setExtraHTTPHeaders({});
    }
  });

  await test.step('a marked IAM console page with a session is 403', async () => {
    await page.setExtraHTTPHeaders({ [AGENT_EGRESS_HEADER]: '1' });
    try {
      const response = await page.goto('/iam/orgs');
      expect(response?.status()).toBe(403);
      expect(await response?.text()).toBe('');
    } finally {
      await page.setExtraHTTPHeaders({});
    }
    // Control: the same session, no marker. The page loads, so the 403 above came from the marker.
    const control = await page.goto('/iam/orgs');
    expect(control?.status()).toBe(200);
    expect(new URL(page.url()).hostname).toBe(CONSOLE_HOST);
    expect(new URL(page.url()).pathname).toBe('/iam/orgs');
  });
});
