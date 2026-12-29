// SPDX-License-Identifier: Apache-2.0
//
// R7 — an addition beyond spec § 10.4 (Task 5 Step 8). Task 3 built (console)/forbidden.tsx and
// nothing else proves it renders with a REAL HTTP 403 in this zone; next.config.ts's
// experimental.authInterrupts is EXPERIMENTAL, so without this row a Next upgrade that changes the
// flag would silently render the view with status 200 and nothing here would catch it.
import { Code } from '@connectrpc/connect';
import { denial } from '@paigasus/console-core/testing';
import { forbiddenViewCorrelation } from './support/correlation';
import { signIn } from './support/login';
import { ORG_ID } from './support/world';
import { expect, test } from './support/harness';

/** An organization that the fake IAM of this test does not know. */
const UNKNOWN_ORG_ID = '0190a100-0000-7000-8000-0000000000e9';

test('R7: a denied GetOrganization is a real HTTP 403, with the forbidden view inside the console shell', async ({ page, harness }) => {
  await signIn(page, harness, '/gateway/overview');
  harness.useWorld({
    overrides: {
      'tenancy.getOrganization': () => {
        throw denial({ code: Code.PermissionDenied, reason: 'forbidden' });
      },
    },
  });
  const before = harness.iam.callsTo('tenancy.getOrganization').length;

  const response = await page.goto(harness.url(`/gateway/orgs/${ORG_ID}`));

  expect(response?.status()).toBe(403);
  await expect(page.getByTestId('forbidden-view')).toBeVisible();
  // No title check: MEASURED on Next 16.5.3 (SMA-1111), the `metadata` of forbidden.tsx does not
  // reach the document title when a page throws. The root title stays.
  await expect(page.locator('h1')).toHaveCount(1);
  // The boundary is per-segment: it renders INSIDE (console)/layout.tsx, so the shell survives.
  await expect(page.getByRole('navigation', { name: 'Primary' })).toBeVisible();

  const denied = harness.iam.callsTo('tenancy.getOrganization').slice(before);
  expect(denied.length).toBeGreaterThan(0);
  // The paigasus-correlation-id header as it ARRIVED at the fake: the id proxy.ts minted.
  const correlationId = denied.at(-1)?.correlationId ?? '';
  expect(correlationId).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/);

  if (forbiddenViewCorrelation() === 'header') {
    // The view shows exactly the id IAM adopted for the denied call.
    await expect(page.getByTestId('correlation-id')).toHaveText(correlationId);
  } else {
    // The fallback: no id in the view.
    await expect(page.getByTestId('correlation-id')).toHaveCount(0);
  }
});

test('R40: the API keys page is a real HTTP 403 for a denied organization (SMA-1095)', async ({ page, harness }) => {
  await signIn(page, harness, '/gateway/overview');
  harness.useWorld({
    overrides: {
      'tenancy.getOrganization': () => {
        throw denial({ code: Code.PermissionDenied, reason: 'forbidden' });
      },
    },
  });

  const response = await page.goto(harness.url(`/gateway/orgs/${ORG_ID}/keys`));

  expect(response?.status()).toBe(403);
  await expect(page.getByTestId('forbidden-view')).toBeVisible();
});

test('R41: the API keys page is a real HTTP 404 for an unknown organization (SMA-1095)', async ({ page, harness }) => {
  await signIn(page, harness, '/gateway/overview');
  harness.useWorld({
    overrides: {
      'tenancy.getOrganization': () => {
        throw denial({ code: Code.NotFound, reason: 'not-found' });
      },
    },
  });

  const response = await page.goto(harness.url(`/gateway/orgs/${UNKNOWN_ORG_ID}/keys`));

  expect(response?.status()).toBe(404);
});

test('R44: a 404 page shows the not-found view inside the console shell (SMA-1111)', async ({ page, harness }) => {
  await signIn(page, harness, '/gateway/overview');
  harness.useWorld({
    overrides: {
      'tenancy.getOrganization': () => {
        throw denial({ code: Code.NotFound, reason: 'not-found' });
      },
    },
  });

  const response = await page.goto(harness.url(`/gateway/orgs/${UNKNOWN_ORG_ID}/keys`));

  expect(response?.status()).toBe(404);
  await expect(page.getByTestId('not-found-view')).toBeVisible();
  // No title check, for the same measured reason as in R7.
  await expect(page.locator('h1')).toHaveCount(1);
  await expect(page.getByRole('navigation', { name: 'Primary' })).toBeVisible();
});

test('R45: an unknown URL is a real HTTP 404, with the root not-found view (SMA-1111)', async ({ page, harness }) => {
  await signIn(page, harness, '/gateway/overview');

  const response = await page.goto(harness.url('/gateway/no-such-page'));

  expect(response?.status()).toBe(404);
  await expect(page.getByTestId('root-not-found')).toBeVisible();
  await expect(page).toHaveTitle(/^Page not found/);
  await expect(page.locator('h1')).toHaveCount(1);
});
