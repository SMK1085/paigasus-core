// SPDX-License-Identifier: Apache-2.0
//
// An administrator never receives a private text (spec § 3, § 5.2). The fake host strips each private
// field BY ACCESS, as the real host does, from records that hold a SECRET in every private field
// (tests/e2e/support/ops-world.ts). The test walks every new page as an admin, with client navigations
// and document loads, replays the event, and scans EVERY response: HTML documents, Flight payloads,
// the result of each Server Action, and static files. No response may hold a secret, in the raw form or
// in an escaped or encoded form (support/leak.ts).
//
// The control is the SAME walk as the owner. The scan must find each secret in an HTML document and in a
// Flight payload, and a planted word in the result of an action. A scan that searches nothing passes the
// admin test, so the control carries the proof that the scan can fail.
import type { Page } from '@playwright/test';
import { expectNothingSkipped, holding, holdingBy, holdingInlineFlight } from './support/leak';
import { signIn, waitForHydration } from './support/login';
import { QUIESCE_TIMEOUT_MS, scanned, startResponseScan, type Seen } from '@paigasus/console-core/testing/playwright';
import { expect, test, type Harness } from './support/harness';
import { AGENTS_PATH, EVENT_PATH, FAILED_TIMERS_PATH, INBOX_A_PATH, INBOXES_PATH, MEMORY_TAB_PATH, openFromMenu, ORG_APPROVALS_PATH, ORG_PATH, TIMERS_TAB_PATH } from './support/ops-page';
import { INBOX_A_AGENT_NAME, MEMORY_SECRET, SECRETS, type OpsOptions } from './support/ops-world';
import { ORG_NAME } from './support/world';

const isHtml = (response: Seen): boolean => response.contentType.startsWith('text/html');
const isFlight = (response: Seen): boolean => response.contentType.startsWith('text/x-component') && !response.action;
const isAction = (response: Seen): boolean => response.action && response.method === 'POST';

/** The word that a test plants as the status of the newest run. The progress action returns it. */
const PLANTED_STATUS = 'plantedstatusword';

/**
 * Walks each new page and replays the event. Returns every response. The client navigations come first,
 * then the document loads of the same pages, so each page is in the scan as HTML and as Flight.
 */
async function walk(page: Page, harness: Harness, options: OpsOptions): Promise<readonly Seen[]> {
  harness.useWorld({ ops: { pendingReads: 1, ...options } });
  const scan = await startResponseScan(page, (url) => url.origin === harness.origin);
  await signIn(page, harness, ORG_PATH);
  // Client navigations: org -> inbox -> replay -> runs -> approvals -> event.
  await page.getByTestId('attention-table').getByRole('link', { name: INBOX_A_AGENT_NAME }).click();
  await expect(page.getByTestId('event-table')).toBeVisible();
  // The event page while the event is still DEAD (it holds the Replay button and the private fields), by a client
  // navigation and by a document load. After the replay the page has no button, so a prop of the button needs this.
  await page.getByTestId('event-table').getByRole('link').first().click();
  await expect(page.getByTestId('event-page')).toBeVisible();
  await expect(page.getByTestId('event-replay')).toBeVisible();
  await page.goto(harness.url(EVENT_PATH));
  await waitForHydration(page);
  await expect(page.getByTestId('event-replay')).toBeVisible();
  await page.getByRole('link', { name: 'Back to the inbox' }).click();
  await expect(page.getByTestId('event-table')).toBeVisible();
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  await expect(page.getByTestId('replay-progress')).toHaveAttribute('data-kind', 'done', { timeout: 30_000 });
  await page.getByTestId('tab-runs').click();
  await expect(page.getByTestId('inbox-tab-content')).toHaveAttribute('data-tab', 'runs');
  await page.getByTestId('tab-approvals').click();
  await expect(page.getByTestId('inbox-tab-content')).toHaveAttribute('data-tab', 'approvals');
  await expect(page.getByTestId('pending-approval')).toHaveCount(1);
  // The Timers tab by a click, then its failed filter. The note and the failure text are private to the owner.
  await page.getByTestId('tab-timers').click();
  await expect(page.getByTestId('inbox-tab-content')).toHaveAttribute('data-tab', 'timers');
  await expect(page.getByTestId('timer-row')).toHaveCount(2);
  await page.getByTestId('timers-failed').click();
  await expect(page.getByTestId('timer-row')).toHaveCount(1);
  await expect(page.getByTestId('timer-row')).toHaveAttribute('data-status', 'failed');
  // The Memory tab by a click. An owner opens the file: the content comes in the result of an action, nowhere else.
  await page.getByTestId('tab-memory').click();
  await expect(page.getByTestId('inbox-tab-content')).toHaveAttribute('data-tab', 'memory');
  await expect(page.getByTestId('memory-file')).toHaveCount(2);
  if (options.role === 'admin') {
    // Paths and sizes only: no button of any kind.
    await expect(page.getByTestId('memory-files')).toContainText('/notes/todo.md');
    await expect(page.getByTestId('memory-open')).toHaveCount(0);
    await expect(page.getByTestId('memory-new')).toHaveCount(0);
    await expect(page.getByTestId('memory-delete')).toHaveCount(0);
  } else {
    await page.getByTestId('memory-open').first().click();
    await expect(page.getByTestId('memory-textarea')).toHaveValue(/Check the open tickets/);
  }
  // The approvals page of the organization by a client navigation too, for its Flight payload.
  await page.getByRole('link', { name: ORG_NAME }).first().click();
  // The side menu is on each page. Without this wait, the next click can replace the navigation.
  await expect(page.getByTestId('org-page')).toBeVisible();
  await openFromMenu(page, 'Inboxes');
  // The organization page has an attention table too, so the locator names the Inboxes page.
  await expect(page.getByTestId('inbox-list').getByTestId('attention-table')).toBeVisible();
  await openFromMenu(page, 'Approvals');
  await expect(page.getByTestId('approvals-page')).toBeVisible();
  // Document loads: each page as HTML.
  for (const path of [
    ORG_PATH,
    AGENTS_PATH,
    INBOXES_PATH,
    `${INBOX_A_PATH}?tab=events&status=done`,
    `${INBOX_A_PATH}?tab=runs`,
    `${INBOX_A_PATH}?tab=approvals`,
    TIMERS_TAB_PATH,
    FAILED_TIMERS_PATH,
    MEMORY_TAB_PATH,
    EVENT_PATH,
    ORG_APPROVALS_PATH,
  ]) {
    await page.goto(harness.url(path));
    await waitForHydration(page);
  }
  // The event page by a client navigation too, for its Flight payload.
  await page.goto(harness.url(`${INBOX_A_PATH}?tab=events&status=done`));
  await waitForHydration(page);
  await page.getByTestId('event-table').getByRole('link').first().click();
  await expect(page.getByTestId('event-page')).toBeVisible();

  const { seen, quiesced } = await scan.finish();
  expect(quiesced, `the response stream did not go quiet within ${String(QUIESCE_TIMEOUT_MS)} ms, so the scan can miss responses`).toBe(true);
  // No response is skipped without a sign: every body that HTTP allows was read, and there is no prefetch.
  const { redirects, scanned: scannedCount } = expectNothingSkipped(seen);
  expect(seen.filter((response) => isHtml(response) && scanned(response)).length).toBeGreaterThan(5);
  expect(seen.filter((response) => isFlight(response) && scanned(response)).length).toBeGreaterThan(3);
  expect(seen.filter((response) => isAction(response) && response.buffered && scanned(response)).length, 'the scan holds no Server Action result').toBeGreaterThan(0);
  expect(seen.some((response) => new URL(response.url).pathname.startsWith('/agents/_next/static/') && scanned(response))).toBe(true);
  console.log(`admin-privacy scan: ${String(seen.length)} responses, ${String(scannedCount)} scanned, ${String(redirects)} redirects`);
  return seen;
}

// NOTE ON MEMORY_SECRET. The two admin walks below scan for MEMORY_SECRET, but they CANNOT find it: an administrator has no
// Open button, and a file list holds paths and sizes, never a content. So those scans prove only that the list and the tab
// carry no content. They are NOT proof for the content of a file. The proof for the content is the test of the owner who
// becomes an administrator on a leaky host (below): it is the only test in which a content reaches the console as an admin.
test('an administrator gets no private text in any page, payload or action result', async ({ page, harness }) => {
  const seen = await walk(page, harness, { role: 'admin' });

  const leaks = [...Object.values(SECRETS), MEMORY_SECRET].flatMap((needle) => holding(seen, needle).map((response) => `${needle}: ${response.method} ${response.url}`));
  expect(leaks).toEqual([]);

  // The admin pages say why. The event page still holds its public facts.
  await expect(page.getByTestId('event-subject')).toHaveText('Only the owner can see this');
  await expect(page.getByTestId('event-body')).toHaveText('Only the owner can see this');
  await expect(page.getByTestId('event-last-error')).toHaveText('Only the owner can see this');
  expect(harness.agents.operatorCalls.filter((call) => call.method === 'ReplayInboxEvent')).toHaveLength(1);
});

// The real host never sends a private field to an administrator. If one did, the console must still not pass it
// on: lib/operator-view.ts strips by access with its own rule. This test proves that second layer ALONE.
test('a leaky host that sends private fields to an administrator: the console still sends none of them to the browser', async ({ page, harness }) => {
  const seen = await walk(page, harness, { role: 'admin', leaky: true });
  const leaks = [...Object.values(SECRETS), MEMORY_SECRET].flatMap((needle) => holding(seen, needle).map((response) => `${needle}: ${response.method} ${response.url}`));
  expect(leaks).toEqual([]);
  // The fake did send the fields: the host calls ran, and the admin page still says why it shows nothing.
  expect(harness.agents.operatorCalls.some((call) => call.method === 'GetInboxEvent')).toBe(true);
  await expect(page.getByTestId('event-subject')).toHaveText('Only the owner can see this');
});

test('the same walk as the owner finds each secret: in HTML, in Flight, and a word in an action result (control)', async ({ page, harness }) => {
  const seen = await walk(page, harness, { role: 'owner', runStatus: PLANTED_STATUS });

  for (const [name, needle] of Object.entries(SECRETS)) {
    const found = holdingBy(seen, needle);
    expect(
      found.some((entry) => isHtml(entry.response)),
      `${name}: not found in an HTML document`,
    ).toBe(true);
    // The inline Flight of an HTML document: Next escapes only `& < >` there and keeps an accent raw. Without the
    // form of Next this scan misses it (leak-scan.test.ts pins the form with the real function of Next).
    expect(holdingInlineFlight(seen, needle).length, `${name}: not found in the inline Flight of an HTML document`).toBeGreaterThan(0);
    // The tool name, the prompt and the arguments show on the approvals pages only. They come by Flight too.
    expect(
      found.some((entry) => isFlight(entry.response)),
      `${name}: not found in a Flight payload`,
    ).toBe(true);
  }
  // The text of a subject has `<`, `&` and a quote. HTML writes them in another way, so the raw text is NOT in
  // the document, and the scan finds the ESCAPED form. This is the proof that the variants work.
  const subject = holdingBy(seen, SECRETS.subject).filter((entry) => isHtml(entry.response));
  expect(subject.length).toBeGreaterThan(0);
  expect(subject.some((entry) => entry.variant !== SECRETS.subject)).toBe(true);
  // The progress action returns the status word of the newest run: a text in the result of an action.
  expect(holding(seen, PLANTED_STATUS).some(isAction), 'the planted word is not in an action result').toBe(true);
  // The content of a memory file is in the result of the action that opened it, and in no page and no payload.
  const memory = holdingBy(seen, MEMORY_SECRET);
  expect(
    memory.some((entry) => isAction(entry.response)),
    'the memory text is not in an action result',
  ).toBe(true);
  expect(memory.filter((entry) => !isAction(entry.response)).map((entry) => entry.response.url)).toEqual([]);
});

// The real host sends no content to an administrator. If a host did, the view of the console must still take it out,
// with its own rule, from the access. The owner has the Open button on a page that rendered before the role changed.
test('a leaky host answers an owner who became an administrator: the opened file shows nothing and no response holds its text', async ({ page, harness }) => {
  const ops = harness.useWorld({ ops: { role: 'owner', leaky: true } });
  const scan = await startResponseScan(page, (url) => url.origin === harness.origin);
  await signIn(page, harness, ORG_PATH);
  await page.goto(harness.url(MEMORY_TAB_PATH));
  await waitForHydration(page);
  await expect(page.getByTestId('memory-open').first()).toBeEnabled();
  ops.setRole('admin');
  await page.getByTestId('memory-open').filter({ hasText: '/notes/todo.md' }).click();
  await expect(page.getByTestId('memory-problem')).toHaveAttribute('data-problem', 'forbidden');
  await expect(page.getByTestId('memory-textarea')).toHaveCount(0);
  expect(harness.agents.operatorCalls.some((call) => call.method === 'GetMemoryFile')).toBe(true);
  // Control: the leaky host DID send the text, so an empty scan is not an empty world.
  expect(ops.memoryReplies.some((reply) => reply.path === '/notes/todo.md' && reply.content.includes(MEMORY_SECRET))).toBe(true);
  const { seen, quiesced } = await scan.finish();
  expect(quiesced).toBe(true);
  // Nothing was skipped, and the answer of the action was buffered and read. Before the role change no action ran, so this
  // answer is the one of GetMemoryFile. An unbuffered answer would leave this list empty.
  expectNothingSkipped(seen);
  expect(seen.filter((response) => isAction(response) && response.buffered && scanned(response)).length, 'the answer of the open action was not scanned').toBeGreaterThan(0);
  expect(holding(seen, MEMORY_SECRET).map((response) => `${response.method} ${response.url}`)).toEqual([]);
  expect(await page.content()).not.toContain('Check the open tickets');
});

test('after a replay an administrator reads that a call waits for the owner, and has no link to the approvals and no private text', async ({ page, harness }) => {
  harness.useWorld({ ops: { role: 'admin', pendingReads: 1 } });
  const scan = await startResponseScan(page, (url) => url.origin === harness.origin);
  await signIn(page, harness, EVENT_PATH);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  await expect(page.getByTestId('replay-progress')).toHaveAttribute('data-kind', 'done', { timeout: 30_000 });

  await expect(page.getByTestId('replay-approvals')).toHaveText('1 call waits for the owner.');
  await expect(page.getByTestId('replay-approvals-link')).toHaveCount(0);
  await expect(page.getByTestId('replay-progress').getByRole('link', { name: /approvals/i })).toHaveCount(0);
  await expect(page.getByTestId('replay-progress')).not.toContainText('your approval');

  const { seen, quiesced } = await scan.finish();
  expect(quiesced).toBe(true);
  expectNothingSkipped(seen);
  const actions = seen.filter((response) => isAction(response) && response.buffered && scanned(response));
  // The replay and at least two asks of the poller.
  expect(actions.length).toBeGreaterThanOrEqual(3);
  // The whole stream, not only the actions: the pages and the payloads that the admin got on the way.
  const leaks = Object.values(SECRETS).flatMap((needle) => holding(seen, needle).map((response) => `${needle}: ${response.method} ${response.url}`));
  expect(leaks).toEqual([]);
});
