// SPDX-License-Identifier: Apache-2.0
//
// A broken network under the actions of the operator pages. A Server Action call that the browser loses
// must not give the error page of the console: the user needs a text that tells what is known. For a
// replay and a decision, the answer may be lost AFTER the host acted, so the text must say that the
// result is not known, and not that nothing happened.
//
// The loss is made in the browser: `route.fetch()` sends the request on, so the HOST ACTS, and then
// `route.abort()` drops the answer. That is the real case: the write happened, and the page never knew.
import type { Page, Route } from '@playwright/test';
import { signIn, waitForHydration } from './support/login';
import { expect, test } from './support/harness';
import { APPROVALS_TAB_PATH, decisions, EVENT_PATH, MEMORY_TAB_PATH, memoryPuts, replayFlags } from './support/ops-page';

const isAction = (route: Route): boolean => route.request().method() === 'POST' && route.request().headers()['next-action'] !== undefined;

/**
 * Loses the answer of the Server Action calls for which `lose(n)` is true, `n` counting from 1. The call
 * reaches the host first.
 */
async function loseAnswers(page: Page, lose: (n: number) => boolean): Promise<{ readonly count: () => number }> {
  let n = 0;
  await page.route('**/agents/**', async (route) => {
    if (!isAction(route)) {
      await route.fallback();
      return;
    }
    n += 1;
    if (!lose(n)) {
      await route.fallback();
      return;
    }
    await route.fetch();
    await route.abort('connectionreset');
  });
  return { count: () => n };
}

const noErrorPage = async (page: Page): Promise<void> => {
  await expect(page.getByTestId('console-error')).toHaveCount(0);
  await expect(page.getByTestId('root-error')).toHaveCount(0);
};

test('four lost progress answers in a row give the failure text and not the error page', async ({ page, harness }) => {
  const ops = harness.useWorld({ ops: { pendingReads: 1_000 } });
  await page.clock.install();
  await signIn(page, harness, EVENT_PATH);
  // The first action is the replay. Every later action is an ask of the poller. The poller tries a lost ask
  // again after 3, 6 and 12 seconds, so only a loss of all four asks gives the failure text.
  await loseAnswers(page, (n) => n >= 2);

  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  await expect(page.getByTestId('replay-progress')).toBeVisible();
  await expect
    .poll(
      async () => {
        await page.clock.fastForward(3_000);
        return await page.getByTestId('replay-progress').getAttribute('data-kind');
      },
      { timeout: 15_000, intervals: [100] },
    )
    .toBe('failure');
  await expect(page.getByTestId('replay-progress-text')).toHaveText('The progress is not available. Reload to see the state.');
  await expect(page.getByTestId('replay-progress').getByRole('link', { name: 'Reload' })).toBeVisible();
  await noErrorPage(page);
  expect(ops.calls('GetInboxEvent').length).toBeGreaterThan(0);
});

test('one lost progress answer does not end the progress: the next ask goes on', async ({ page, harness }) => {
  const ops = harness.useWorld({ ops: { pendingReads: 1_000 } });
  await page.clock.install();
  await signIn(page, harness, EVENT_PATH);
  // The first action is the replay. The second is the first ask of the poller.
  await loseAnswers(page, (n) => n === 2);

  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  await expect(page.getByTestId('replay-progress')).toBeVisible();
  // The lost ask, then the retry after 3 seconds, then the asks of every 3 seconds.
  await expect
    .poll(
      async () => {
        await page.clock.fastForward(3_000);
        return ops.calls('GetInboxEvent').length;
      },
      { timeout: 15_000, intervals: [100] },
    )
    .toBeGreaterThanOrEqual(4);
  await expect(page.getByTestId('replay-progress')).toHaveAttribute('data-kind', 'pending');
  await noErrorPage(page);
});

test('a lost replay answer says that the result is not known, with a Reload link, and not the error page', async ({ page, harness }) => {
  harness.useWorld();
  await signIn(page, harness, EVENT_PATH);
  await loseAnswers(page, (n) => n === 1);

  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();

  // The host did replay the event: the user must not read that nothing happened.
  await expect.poll(() => replayFlags(harness)).toEqual([false]);
  const failure = page.getByTestId('replay-failure');
  await expect(failure).toContainText('The result is not known. Reload to see the state.');
  await expect(failure.getByRole('link', { name: 'Reload' })).toBeVisible();
  await noErrorPage(page);
  // After the Reload the page shows the true state: the event is not dead any more.
  await failure.getByRole('link', { name: 'Reload' }).click();
  // The failure text of the old page is gone. This check alone does not prove that the page loaded again.
  await expect(page.getByTestId('replay-failure')).toHaveCount(0);
  await expect(page.getByTestId('event-status')).toHaveText('Pending');
});

test('a lost decision answer says that the result is not known, with a Reload link, and not the error page', async ({ page, harness }) => {
  harness.useWorld({ ops: { existingApproval: true } });
  await signIn(page, harness, '/agents/overview');
  await page.goto(harness.url(APPROVALS_TAB_PATH));
  await loseAnswers(page, (n) => n === 1);

  const approve = page.getByRole('button', { name: 'Approve' });
  await expect(approve).toBeEnabled();
  await approve.click();

  await expect.poll(() => decisions(harness).length).toBe(1);
  const failure = page.getByTestId('approval-failure');
  await expect(failure).toContainText('The result is not known. Reload to see the state.');
  await expect(failure.getByRole('link', { name: 'Reload' })).toBeVisible();
  await noErrorPage(page);
  // After the Reload the page shows the true state: the approval is decided and no longer open.
  await failure.getByRole('link', { name: 'Reload' }).click();
  // The failure text of the old page is gone. This check alone does not prove that the page loaded again.
  await expect(page.getByTestId('approval-failure')).toHaveCount(0);
  await expect(page.getByTestId('pending-approval')).toHaveCount(0);
  expect(decisions(harness)).toHaveLength(1);
});

test('a lost memory save answer says that the result is not known, and Load the file then says that the text is saved', async ({ page, harness }) => {
  const ops = harness.useWorld();
  await signIn(page, harness, '/agents/overview');
  await page.goto(harness.url(MEMORY_TAB_PATH));
  await waitForHydration(page);
  // The first action opens the file. The second is the save, and its answer is lost AFTER the host stored the text.
  await loseAnswers(page, (n) => n === 2);
  await page.getByTestId('memory-open').filter({ hasText: '/profile.md' }).click();
  await page.getByTestId('memory-textarea').fill('saved but unknown\n');
  await page.getByTestId('memory-save').click();

  await expect(page.getByTestId('memory-problem')).toHaveAttribute('data-problem', 'unknown-result');
  await expect(page.getByTestId('memory-problem')).toHaveText('The result is not known. Load the file to see its state.');
  expect(memoryPuts(harness)).toHaveLength(1);
  await noErrorPage(page);
  await expect(page.getByTestId('memory-textarea')).toHaveValue('saved but unknown\n');
  // No second write while the result is not known.
  await page.getByTestId('memory-save').click({ force: true });
  expect(memoryPuts(harness)).toHaveLength(1);

  await page.getByTestId('memory-load').click();
  await expect(page.getByTestId('memory-status')).toContainText('Your text is saved.');
  await expect(page.getByTestId('memory-problem')).toHaveCount(0);
  // A late extra put would show now, not before the answer.
  expect(memoryPuts(harness)).toHaveLength(1);
  expect(ops.memory.files().find((file) => file.path === '/profile.md')?.content).toBe('saved but unknown\n');
});

test('after a request that never reached the host, a second replay in place works', async ({ page, harness }) => {
  harness.useWorld();
  await signIn(page, harness, EVENT_PATH);
  // The first replay is lost BEFORE the host: abort without `fetch`. The user cannot know that.
  let n = 0;
  await page.route('**/agents/**', async (route) => {
    if (!isAction(route)) {
      await route.fallback();
      return;
    }
    n += 1;
    if (n === 1) await route.abort('connectionreset');
    else await route.fallback();
  });

  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  await expect(page.getByTestId('replay-failure')).toContainText('The result is not known. Reload to see the state.');
  expect(replayFlags(harness)).toEqual([]);

  // No Reload: the button of the same page works again.
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  await expect(page.getByTestId('replay-progress')).toBeVisible();
  expect(replayFlags(harness)).toEqual([false]);
  await noErrorPage(page);
});
