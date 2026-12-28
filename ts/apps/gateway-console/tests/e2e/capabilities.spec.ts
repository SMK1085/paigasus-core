// SPDX-License-Identifier: Apache-2.0
//
// AC 4 (spec § 6.6, plan D17). PAIGASUS_DISCOVERY_*_MS are 1/2/3 ms in the harness, so each page
// load probes the fake gateway's GET /v1/service-info again, and a test changes its answer between
// two loads. This also proves the capability gate reads a LIVE state, not one cached at login time.
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import { ORG_ID, ORG_NAME } from './support/world';

test('R4: the gateway reported degraded, so the Home nav entry is disabled with a reason (AC 4)', async ({ page, harness }) => {
  await signIn(page, harness, '/gateway/overview');
  harness.useWorld({ gatewayDescriptor: { status: 503 } });

  await page.reload();

  await expect(page.getByTestId('gateway-state')).toHaveAttribute('data-state', 'degraded');
  await expect(page.getByTestId('gateway-reason')).toBeVisible();

  const nav = page.getByRole('navigation', { name: 'Primary' });
  const entry = nav.getByRole('link', { name: 'Home', exact: true });
  await expect(entry).toHaveAttribute('aria-disabled', 'true');
  const reasonId = await entry.getAttribute('aria-describedby');
  expect(reasonId).toBeTruthy();
  await expect(page.locator(`[id="${String(reasonId)}"]`)).toHaveText(/\S/);
});

test('R4b: available but the streaming capability is off, so data-streaming is false while data-state stays available (AC 4)', async ({ page, harness }) => {
  await signIn(page, harness, '/gateway/overview');
  // Available (a 200 from the probe), but the descriptor no longer lists gateway.chat.stream.
  harness.useWorld({ gatewayDescriptor: { service: 'gateway', version: '0.0.0-e2e', capabilities: [] } });

  await page.reload();

  await expect(page.getByTestId('gateway-state')).toHaveAttribute('data-state', 'available');
  await expect(page.getByTestId('gateway-streaming')).toHaveAttribute('data-streaming', 'false');
  const nav = page.getByRole('navigation', { name: 'Primary' });
  await expect(nav.getByRole('link', { name: 'Home', exact: true })).not.toHaveAttribute('aria-disabled', 'true');
});

test('R29: the playground composer is disabled with a notice when the gateway does not advertise gateway.chat.stream (SMA-635 § 7.2)', async ({ page, harness }) => {
  harness.useWorld({ gatewayDescriptor: { service: 'gateway', version: '0.0.0-e2e', capabilities: [] } });
  await signIn(page, harness, `/gateway/orgs/${ORG_ID}/playground`);
  await expect(page.getByTestId('composer-notice')).toHaveText('Streaming is off on this gateway.');
  await expect(page.getByLabel('Model')).toBeDisabled();
  await expect(page.getByLabel('Message')).toBeDisabled();
  await expect(page.getByRole('button', { name: 'Send' })).toBeDisabled();
});

test('R42: from the organization page, each organization entry of the side menu opens its page (SMA-1095)', async ({ page, harness }) => {
  const orgPath = `/gateway/orgs/${ORG_ID}`;
  await signIn(page, harness, orgPath);
  const nav = page.getByRole('navigation', { name: 'Primary' });
  const entries = [
    { label: 'Models', path: `${orgPath}/models`, heading: 'Models' },
    { label: 'API keys', path: `${orgPath}/keys`, heading: 'API keys' },
    { label: 'Playground', path: `${orgPath}/playground`, heading: 'Playground' },
    { label: 'Decision trace', path: `${orgPath}/decision-trace`, heading: 'Decision trace' },
    // Last: the sign-in already opened this page, so only a click from another page proves the entry.
    { label: 'Overview', path: orgPath, heading: ORG_NAME },
  ];
  for (const entry of entries) {
    await nav.getByRole('link', { name: entry.label, exact: true }).click();
    await page.waitForURL((url) => url.pathname === entry.path);
    await expect(page.getByRole('heading', { level: 1, name: entry.heading, exact: true })).toBeVisible();
  }
});
