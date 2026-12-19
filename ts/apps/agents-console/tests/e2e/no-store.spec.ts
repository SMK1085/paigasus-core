// SPDX-License-Identifier: Apache-2.0
//
// `Cache-Control: no-store` on each dynamic response of the zone (SMA-799 Task 12): an allow, the login
// redirect, the 403, the 404, a Server Action POST and an RSC navigation. proxy.ts sets the header, and
// Next can replace it on a dynamic page, so this test reads it on the REAL responses of a real browser.
// The probes keep the header of their own route, and a static file keeps its immutable cache.
import type { Response } from '@playwright/test';
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import { EVENT_PATH, ORG_APPROVALS_PATH, ORG_PATH } from './support/ops-page';

const NO_STORE = 'no-store';

/**
 * The header holds the directive `no-store`. Next REPLACES the value of the proxy on some responses: for a
 * Server Action it writes `no-cache, no-store, max-age=0, must-revalidate`, which is stricter. So the test
 * reads the directive list, not the exact text.
 */
function expectNoStore(value: string | undefined, what: string): void {
  const directives = (value ?? '').split(',').map((part) => part.trim().toLowerCase());
  expect(directives, what).toContain(NO_STORE);
}

test('each dynamic response has Cache-Control: no-store, and the probes and static files keep their own', async ({ page, harness }) => {
  // A login redirect: no cookie yet. maxRedirects 0 stops at the first hop.
  const redirect = await page.request.get(harness.url('/agents/overview'), { maxRedirects: 0 });
  expect([302, 303, 307]).toContain(redirect.status());
  expectNoStore(redirect.headers()['cache-control'], 'the login redirect');

  const responses: Response[] = [];
  page.on('response', (response) => responses.push(response));
  await signIn(page, harness, ORG_PATH);

  // The allow response of a page, and the HTML of the document.
  const allow = await page.goto(harness.url(EVENT_PATH));
  expect(allow?.status()).toBe(200);
  expectNoStore(allow?.headers()['cache-control'], 'the allow response of a page');

  // A Server Action POST: the replay. Its request carries the `next-action` header.
  const action = page.waitForResponse((response) => response.request().method() === 'POST' && response.request().headers()['next-action'] !== undefined);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  const actionResponse = await action;
  expect(actionResponse.status()).toBe(200);
  expectNoStore(actionResponse.headers()['cache-control'], 'the Server Action POST');
  await expect(page.getByTestId('replay-progress')).toBeVisible();

  // The 403 (an unknown agent) and the 404 (a path that is no UUID).
  const forbidden = await page.goto(harness.url(`${ORG_PATH}/agents/0190a1f0-0000-7000-8000-00000000ffff`));
  expect(forbidden?.status()).toBe(403);
  expectNoStore(forbidden?.headers()['cache-control'], 'the 403');
  const missing = await page.goto(harness.url(`${ORG_PATH}/inboxes/not-a-uuid`));
  expect(missing?.status()).toBe(404);
  expectNoStore(missing?.headers()['cache-control'], 'the 404');

  // An RSC navigation: a click on a link of the zone. Its Flight response has the header.
  await page.goto(harness.url(ORG_PATH));
  const flightStart = responses.length;
  await page.getByRole('link', { name: 'Pending approvals' }).click();
  await expect(page.getByTestId('approvals-page')).toBeVisible();
  expect(new URL(page.url()).pathname).toBe(ORG_APPROVALS_PATH);
  const flights = responses.slice(flightStart).filter((response) => response.request().method() === 'GET' && response.request().headers()['rsc'] === '1');
  expect(flights.length, 'the click made no RSC request').toBeGreaterThan(0);
  for (const flight of flights) expectNoStore(flight.headers()['cache-control'], flight.url());

  // The probes keep their own header, and a static file keeps the immutable cache.
  for (const probe of ['/agents/healthz', '/agents/readyz']) {
    const response = await page.request.get(harness.url(probe));
    expect(response.status()).toBe(200);
    // The route sets `no-store` itself (app/healthz/route.ts). The proxy leaves the probes alone, so the value is the route's own.
    expect(response.headers()['cache-control'], probe).toBe(NO_STORE);
  }
  const asset = responses.find((response) => new URL(response.url()).pathname.startsWith('/agents/_next/static/') && (response.headers()['content-type'] ?? '').includes('javascript'));
  expect(asset).toBeDefined();
  expect(asset?.headers()['cache-control']).toContain('immutable');
});
