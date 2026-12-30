// SPDX-License-Identifier: Apache-2.0
//
// Before React hydrates, the buttons of the operator pages do nothing: a click before hydration is a plain
// document request, not a Server Action. So Replay, Approve and Deny are DISABLED until hydration, and
// enabled after it. The test holds the scripts of the page, so the server HTML is all that the browser has.
import type { Page } from '@playwright/test';
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import { AGENTS_PATH, APPROVALS_TAB_PATH, EVENT_PATH } from './support/ops-page';

/** Holds every script of the zone until `release()`. */
async function holdScripts(page: Page): Promise<() => void> {
  let release: () => void = () => undefined;
  const released = new Promise<void>((resolve) => {
    release = resolve;
  });
  await page.route('**/agents/_next/static/**/*.js', async (route) => {
    await released;
    await route.continue().catch(() => undefined);
  });
  return release;
}

test('Replay is disabled before hydration and enabled after it', async ({ page, harness }) => {
  harness.useWorld();
  await signIn(page, harness, '/agents/overview');
  const release = await holdScripts(page);
  await page.goto(harness.url(EVENT_PATH), { waitUntil: 'domcontentloaded' });

  await expect(page.getByTestId('replay-button')).toBeDisabled();
  await expect(page.locator('html')).not.toHaveAttribute('data-hydrated', 'true');
  release();
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await expect(page.locator('html')).toHaveAttribute('data-hydrated', 'true');
});

test('Approve and Deny are disabled before hydration and enabled after it', async ({ page, harness }) => {
  harness.useWorld({ ops: { existingApproval: true } });
  await signIn(page, harness, '/agents/overview');
  const release = await holdScripts(page);
  await page.goto(harness.url(APPROVALS_TAB_PATH), { waitUntil: 'domcontentloaded' });

  await expect(page.getByRole('button', { name: 'Approve' })).toBeDisabled();
  await expect(page.getByRole('button', { name: 'Deny' })).toBeDisabled();
  release();
  await expect(page.getByRole('button', { name: 'Approve' })).toBeEnabled();
  await expect(page.getByRole('button', { name: 'Deny' })).toBeEnabled();
});

// The server HTML has no field for the credential, so a browser cannot put a stored value into it (SMA-1045).
test('the credential field does not exist before hydration', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');
  const release = await holdScripts(page);
  await page.goto(harness.url(`${AGENTS_PATH}/external/new`), { waitUntil: 'domcontentloaded' });

  await expect(page.getByLabel('URL')).toBeVisible();
  await expect(page.locator('html')).not.toHaveAttribute('data-hydrated', 'true');
  await expect(page.locator('input[type="password"]')).toHaveCount(0);
  release();
  await expect(page.locator('input[type="password"]')).toHaveCount(1);
});
