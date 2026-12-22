// SPDX-License-Identifier: Apache-2.0
//
// The scan of @paigasus/console-core/testing/playwright must wait for every request that started while it
// records. A response whose headers come later than QUIESCE_MS must still be in `seen`. Without this
// wait, the leak scan of token-leak.spec.ts can pass without a late response.
//
// Order of the routes: Playwright runs the handler that was registered LAST first. The delay route is
// registered BEFORE the scan. The scan route sees the request first and falls back to the delay route.
import type { Page } from '@playwright/test';
import { QUIESCE_MS, startResponseScan } from '@paigasus/console-core/testing/playwright';
import { expect, test, type Harness } from './support/harness';

const LATE_PATH = '/agents/late-probe';
const LATE_DELAY_MS = 1_500;
const SHORT_LIMIT_MS = 1_000;

/** Starts a same-origin `fetch` in the page and returns at once. The page route decides the answer. */
async function startFetch(page: Page, harness: Harness): Promise<void> {
  await page.evaluate((url) => {
    void fetch(url).catch(() => undefined);
  }, harness.url(LATE_PATH));
}

test('the scan waits for a response whose headers come later than the quiet time', async ({ page, harness }) => {
  expect(LATE_DELAY_MS).toBeGreaterThan(QUIESCE_MS * 2);
  await page.route(harness.url(LATE_PATH), async (route) => {
    await new Promise((resolve) => setTimeout(resolve, LATE_DELAY_MS));
    await route.fulfill({ status: 200, contentType: 'text/plain', body: 'late-body' });
  });
  await page.goto(harness.url('/agents/'));
  const scan = await startResponseScan(page, (url) => url.origin === harness.origin);

  await startFetch(page, harness);
  const { seen, quiesced } = await scan.finish();

  expect(quiesced).toBe(true);
  const late = seen.filter((response) => new URL(response.url).pathname === LATE_PATH);
  expect(late).toHaveLength(1);
  expect(late[0]?.body).toBe('late-body');
});

test('the scan reports quiesced false when a request has no answer at the limit', async ({ page, harness }) => {
  let release: () => void = () => undefined;
  const released = new Promise<void>((resolve) => {
    release = resolve;
  });
  await page.route(harness.url(LATE_PATH), async (route) => {
    await released;
    await route.fulfill({ status: 200, contentType: 'text/plain', body: 'never-scanned' }).catch(() => undefined);
  });
  await page.goto(harness.url('/agents/'));
  const scan = await startResponseScan(page, (url) => url.origin === harness.origin, { quiesceTimeoutMs: SHORT_LIMIT_MS });

  await startFetch(page, harness);
  const started = Date.now();
  const { seen, quiesced } = await scan.finish();
  const elapsed = Date.now() - started;
  release();

  expect(quiesced).toBe(false);
  expect(seen.filter((response) => new URL(response.url).pathname === LATE_PATH)).toEqual([]);
  // The limit holds: finish() does not wait for the open request.
  expect(elapsed).toBeLessThan(SHORT_LIMIT_MS + 2_000);
});
