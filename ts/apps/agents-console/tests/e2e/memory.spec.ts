// SPDX-License-Identifier: Apache-2.0
//
// The memory editor of an inbox in a real browser (SMA-799 PR 3, Task 10). The Node tests prove the decisions of the
// reducer (tests/unit/memory-model.test.ts). This file proves what only a browser shows: the bytes of a textarea,
// the focus, a dialog, the timer of 20 seconds, `beforeunload`, and what a real request carries.
//
// The fake host keeps the files with the rules of the real host (fake-memory.ts). `ops.memory.files()` is what the host
// STORED. `hostCalls` is what the host GOT, with the bearer of the session.
//
// Texts of the page are written out here and not imported from the app. A change of a text then fails a test on purpose.
import type { Locator, Page } from '@playwright/test';
import { expect, test } from './support/harness';
import { AGENTS_DESCRIPTOR } from './support/world';
import { hostCalls, INBOX_A_PATH, MEMORY_TAB_PATH, memoryDeletes, memoryPuts, signInAt, versionOf } from './support/ops-page';
import { MEMORY_SECRET } from './support/ops-world';

const TODO = '/notes/todo.md';
const PROFILE = '/profile.md';
const SAVED = 'The file is saved.';

const textarea = (page: Page): Locator => page.getByTestId('memory-textarea');
const status = (page: Page): Locator => page.getByTestId('memory-status');
const problem = (page: Page): Locator => page.getByTestId('memory-problem');
const openButton = (page: Page, path: string): Locator => page.getByTestId('memory-open').filter({ hasText: path });

async function openFile(page: Page, path: string): Promise<void> {
  await openButton(page, path).click();
  await expect(page.getByTestId('memory-editor')).toHaveAttribute('data-phase', 'idle');
}

/**
 * The key that moves the caret to the end of the text in the browser under test. The browser tells its
 * own platform: the test runner and the browser can run on different systems.
 */
async function endOfTextKey(page: Page): Promise<string> {
  const mac = await page.evaluate(() => /^Mac|iPhone|iPad/.test(navigator.platform));
  return mac ? 'Meta+ArrowDown' : 'Control+End';
}

async function confirmDelete(page: Page): Promise<void> {
  await page.getByRole('alertdialog').getByRole('button', { name: 'Delete the file' }).click();
}

const toasts = (page: Page): Locator => page.getByTestId('toast-region');

/** Puts the caret at the end of the text field and types there, as a user does. */
async function typeAtEnd(page: Page, field: Locator, text: string): Promise<void> {
  await field.evaluate((element) => {
    const input = element as HTMLTextAreaElement;
    input.focus();
    input.setSelectionRange(input.value.length, input.value.length);
  });
  await page.keyboard.type(text);
}

test('the owner creates, edits and deletes a file, each call with the bearer of the session', async ({ page, harness }) => {
  const ops = harness.useWorld();
  const { accessToken } = await signInAt(page, harness, MEMORY_TAB_PATH);
  const bearer = `Bearer ${accessToken}`;

  await page.getByTestId('memory-new').click();
  await page.getByTestId('memory-path-input').fill('/plans/week.md');
  await textarea(page).fill('first plan\n');
  await page.getByTestId('memory-save').click();
  await expect(status(page)).toContainText(SAVED);
  await expect(page.getByTestId('memory-file')).toHaveCount(3);
  expect(memoryPuts(harness)).toMatchObject([{ path: '/plans/week.md', content: 'first plan\n', expected: { case: 'mustNotExist', value: true }, authorization: bearer }]);

  const created = versionOf(ops, '/plans/week.md');
  await textarea(page).fill('second plan\n');
  await page.getByTestId('memory-save').click();
  await expect.poll(() => memoryPuts(harness).length).toBe(2);
  expect(memoryPuts(harness)[1]).toMatchObject({ path: '/plans/week.md', content: 'second plan\n', expected: { case: 'version', value: created }, authorization: bearer });
  await expect(status(page)).toContainText(SAVED);
  expect(ops.memory.files().find((file) => file.path === '/plans/week.md')?.content).toBe('second plan\n');

  const latest = versionOf(ops, '/plans/week.md');
  await page.getByTestId('memory-delete').click();
  await confirmDelete(page);
  await expect(toasts(page)).toContainText('The file is deleted.');
  expect(memoryDeletes(harness)).toEqual([{ path: '/plans/week.md', version: latest, authorization: bearer }]);
  expect(ops.memory.files().map((file) => file.path)).toEqual([TODO, PROFILE]);
  await expect(page.getByTestId('memory-file')).toHaveCount(2);
});

// The sort and the filter run in the browser. The list has more than 10 files, so it has the filter.
test('the file list sorts by path and by size, and the filter reads the path only', async ({ page, harness }) => {
  const logs = Array.from({ length: 10 }, (_, index) => `/logs/${String(index + 1).padStart(2, '0')}.md`);
  harness.useWorld({
    ops: {
      memory: [['/a.md', 'x'.repeat(10)], ['/b.md', 'x'.repeat(9)], ...logs.map((path): [string, string] => [path, 'x'])],
    },
  });
  await signInAt(page, harness, MEMORY_TAB_PATH);
  const paths = page.getByTestId('memory-file').locator('td:first-child');
  const table = page.getByRole('table', { name: 'Memory files of the inbox' });
  await expect(paths).toHaveText(['/a.md', '/b.md', ...logs]);

  // The sizes are numbers: 9 bytes is before 10 bytes.
  await table.getByRole('button', { name: 'Size' }).click();
  await expect(paths).toHaveText([...logs, '/b.md', '/a.md']);
  await table.getByRole('button', { name: 'Size' }).click();
  await expect(paths).toHaveText(['/a.md', '/b.md', ...logs]);

  await table.getByRole('button', { name: 'Path' }).click();
  await table.getByRole('button', { name: 'Path' }).click();
  await expect(paths).toHaveText([...logs].reverse().concat('/b.md', '/a.md'));

  const filter = page.getByLabel('Filter files');
  await filter.fill('LOGS/1');
  await expect(paths).toHaveText(['/logs/10.md']);
  await expect(page.getByText('1 of 12 match')).toBeVisible();
  // "bytes" is in the size column only.
  await filter.fill('bytes');
  await expect(page.getByText('Nothing matches this filter.')).toBeVisible();
  await expect(page.getByTestId('memory-files')).toHaveCount(0);
});

test('an edit changes only the edited bytes, and a file with CR line ends has no text field', async ({ page, harness }) => {
  const original = '\n\nfirst\n\n  é \u{1F600}\n\n';
  const ops = harness.useWorld({
    ops: {
      memory: [
        ['/exact.md', original],
        ['/crlf.md', 'one\r\ntwo\r\n'],
      ],
    },
  });
  await signInAt(page, harness, MEMORY_TAB_PATH);

  await openFile(page, '/exact.md');
  await expect(textarea(page)).toHaveValue(original);
  await typeAtEnd(page, textarea(page), '!');
  await page.getByTestId('memory-save').click();
  await expect(status(page)).toContainText(SAVED);
  expect(ops.memory.files().find((file) => file.path === '/exact.md')?.content).toBe(`${original}!`);
  expect(memoryPuts(harness).map((put) => put.content)).toEqual([`${original}!`]);

  await openFile(page, '/crlf.md');
  await expect(textarea(page)).toHaveCount(0);
  await expect(page.getByTestId('memory-view-only')).toHaveText('This file contains CR line ends. The editor would change them, so it only shows the file.');
  await expect(page.getByTestId('memory-pre')).toHaveText(/one\s+two/);
  await expect(page.getByTestId('memory-save')).toHaveCount(0);
  // The owner can still delete it.
  await expect(page.getByTestId('memory-delete')).toBeVisible();
  expect(memoryPuts(harness)).toHaveLength(1);
});

test('text typed while a save runs stays after the answer, and the next save sends it', async ({ page, harness }) => {
  const ops = harness.useWorld();
  await signInAt(page, harness, MEMORY_TAB_PATH);
  await openFile(page, PROFILE);

  const gate = ops.hold('memory');
  await textarea(page).fill('A');
  await page.getByTestId('memory-save').click();
  await gate.arrived;
  await expect(page.getByTestId('memory-editor')).toHaveAttribute('data-phase', 'saving');
  // The design: the button that the user pressed keeps the focus while the save runs. The user then clicks into the text
  // and types with the keyboard only. The answer must not take the focus from the text.
  await expect(page.getByTestId('memory-save')).toBeFocused();
  await textarea(page).click();
  await page.keyboard.press(await endOfTextKey(page));
  await expect(textarea(page)).toBeFocused();
  await page.keyboard.type('BC');
  gate.release();

  await expect(status(page)).toContainText(SAVED);
  await expect(textarea(page)).toBeFocused();
  await page.keyboard.type('D');
  await expect(textarea(page)).toHaveValue('ABCD');
  expect(ops.memory.files().find((file) => file.path === PROFILE)?.content).toBe('A');
  // The typed text is a new change: the next save sends it, with the version of the first save.
  const afterFirst = versionOf(ops, PROFILE);
  await page.getByTestId('memory-save').click();
  await expect.poll(() => memoryPuts(harness).length).toBe(2);
  expect(memoryPuts(harness)[1]).toMatchObject({ content: 'ABCD', expected: { case: 'version', value: afterFirst } });
});

test('text typed during a delete stays in the text field: the focus and the next keys never go to the path field', async ({ page, harness }) => {
  const ops = harness.useWorld();
  await signInAt(page, harness, MEMORY_TAB_PATH);
  await openFile(page, PROFILE);

  const gate = ops.hold('memory');
  await page.clock.install();
  await page.getByTestId('memory-delete').click();
  await confirmDelete(page);
  await gate.arrived;
  await expect(page.getByTestId('memory-editor')).toHaveAttribute('data-phase', 'deleting');
  // The dialog stays open while the delete runs. After 20 s the page says that the result is not known.
  await page.clock.fastForward(21_000);
  await expect(page.getByTestId('memory-delete-refused')).toContainText('The result is not known.');
  await page.getByRole('alertdialog').getByRole('button', { name: 'Cancel' }).click();
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
  // The user clicks into the text and types with the keyboard only. The answer must not move the focus.
  await textarea(page).click();
  await page.keyboard.press(await endOfTextKey(page));
  await expect(textarea(page)).toBeFocused();
  await page.keyboard.type('kept');
  gate.release();

  // The file is deleted. The text that the user typed is kept as a new file with the old path.
  await expect(status(page)).toContainText('The file is deleted. Your text that you typed after that is not saved. It is a new file now.');
  await expect(page.getByTestId('memory-editor')).toHaveAttribute('data-kind', 'new');
  await expect(textarea(page)).toHaveValue('The customer prefers email.\nkept');
  await expect(textarea(page)).toBeFocused();
  await page.keyboard.type('+more');
  await expect(textarea(page)).toHaveValue('The customer prefers email.\nkept+more');
  await expect(page.getByTestId('memory-path-input')).toHaveValue(PROFILE);
  expect(ops.memory.files().map((file) => file.path)).toEqual([TODO]);
});

test('a delete with a lost answer: the list confirms it and one toast says so', async ({ page, harness }) => {
  const ops = harness.useWorld();
  await signInAt(page, harness, MEMORY_TAB_PATH);
  await openFile(page, PROFILE);

  // The host gets the delete and does it. The browser loses the answer.
  let lose = true;
  await page.route('**/*', async (route) => {
    if (!lose || route.request().headers()['next-action'] === undefined) return route.fallback();
    lose = false;
    await route.fetch();
    await route.abort();
  });
  await page.getByTestId('memory-delete').click();
  await confirmDelete(page);
  await expect(page.getByTestId('memory-delete-refused')).toContainText('The result is not known.');
  await page.getByRole('alertdialog').getByRole('button', { name: 'Cancel' }).click();
  await expect(page.getByTestId('toast-region')).toHaveText('');

  await page.getByTestId('memory-load').click();
  await expect(page.getByTestId('memory-editor')).toHaveCount(0);
  await expect(page.getByTestId('toast-region').getByText('The file is deleted.')).toHaveCount(1);
  expect(ops.memory.files().map((file) => file.path)).toEqual([TODO]);
});

test('a late delete answer after the user opened another file: the toast names the deleted file', async ({ page, harness }) => {
  const ops = harness.useWorld();
  await page.clock.install();
  await signInAt(page, harness, MEMORY_TAB_PATH);
  await openFile(page, PROFILE);

  const gate = ops.hold('memory');
  await page.getByTestId('memory-delete').click();
  await confirmDelete(page);
  await gate.arrived;
  await page.clock.fastForward(21_000);
  await expect(page.getByTestId('memory-delete-refused')).toContainText('The result is not known.');
  await page.getByRole('alertdialog').getByRole('button', { name: 'Cancel' }).click();
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
  await openButton(page, TODO).click();
  await expect(page.getByTestId('memory-editor')).toHaveAttribute('data-phase', 'loading');
  gate.release();

  // U+2068 and U+2069 isolate the path.
  await expect(page.getByTestId('toast-region')).toContainText(`The file \u2068${PROFILE}\u2069 is deleted.`);
  await expect(textarea(page)).toBeVisible();
  expect(ops.memory.files().map((file) => file.path)).toEqual([TODO]);
});

test('a write with no answer after 20 seconds says that the result is not known, and the late answer still counts', async ({ page, harness }) => {
  const ops = harness.useWorld();
  await page.clock.install();
  // Count the timers of 20 s. This script runs after the install, so it wraps the fake setTimeout.
  await page.addInitScript(() => {
    const w = window as unknown as { __guardTimers: number; setTimeout: (...args: unknown[]) => unknown };
    w.__guardTimers = 0;
    (w as unknown as { __guardSetAt: number }).__guardSetAt = 0;
    const original = w.setTimeout.bind(window);
    w.setTimeout = (callback: unknown, ms?: unknown, ...rest: unknown[]) => {
      if (ms === 20_000) {
        w.__guardTimers += 1;
        (w as unknown as { __guardSetAt: number }).__guardSetAt = Date.now();
      }
      return original(callback, ms, ...rest);
    };
  });
  await signInAt(page, harness, MEMORY_TAB_PATH);
  await openFile(page, PROFILE);

  const gate = ops.hold('memory');
  await textarea(page).fill('slow text');
  await page.getByTestId('memory-save').click();
  await gate.arrived;
  await expect(page.getByTestId('memory-editor')).toHaveAttribute('data-phase', 'saving');
  // The timer is set by an effect after the render. The fake clock runs with real time until it is paused, so
  // wait until the page has set the 20 s timer, then pause the clock a little later and compute what is left.
  await page.waitForFunction(() => (window as unknown as { __guardTimers?: number }).__guardTimers === 1);
  const now = await page.evaluate(() => Date.now());
  await page.clock.pauseAt(new Date(now + 100));
  const elapsed = await page.evaluate(() => Date.now() - (window as unknown as { __guardSetAt: number }).__guardSetAt);
  const left = 20_000 - elapsed;
  expect(left).toBeGreaterThan(1_000);
  // One millisecond short of 20 s: a timer of 5 s or 19 s would have fired. The notice is not there.
  await page.clock.fastForward(left - 1);
  await expect(problem(page)).toHaveCount(0);
  // The last millisecond fires the timer, and only a timer of exactly 20 s fires here.
  await page.clock.fastForward(1);
  await expect(problem(page)).toHaveCount(1);

  await expect(problem(page)).toHaveAttribute('data-problem', 'unknown-result');
  await expect(problem(page)).toHaveText('The result is not known. Load the file to see its state.');
  await expect(textarea(page)).toHaveValue('slow text');
  // No second write while the first has no answer.
  await page.getByTestId('memory-save').click({ force: true });
  expect(hostCalls(harness, 'PutMemoryFile')).toHaveLength(1);

  gate.release();
  await expect(status(page)).toContainText(SAVED);
  await expect(problem(page)).toHaveCount(0);
  await expect(textarea(page)).toHaveValue('slow text');
  expect(hostCalls(harness, 'PutMemoryFile')).toHaveLength(1);
  expect(ops.memory.files().find((file) => file.path === PROFILE)?.content).toBe('slow text');
});

test('a run changes the file while the owner edits it: the conflict, both texts, then Keep my text saves with the newer version', async ({ page, harness }) => {
  const ops = harness.useWorld();
  await signInAt(page, harness, MEMORY_TAB_PATH);
  await openFile(page, PROFILE);
  const loaded = versionOf(ops, PROFILE);
  await textarea(page).fill('my text\n');

  ops.runEdit(PROFILE, 'the text of the run\n');
  const newer = versionOf(ops, PROFILE);
  await page.getByTestId('memory-save').click();
  await expect(problem(page)).toHaveAttribute('data-problem', 'conflict');
  await expect(problem(page)).toHaveText('The file changed after you opened it. Your text is not saved.');
  expect(memoryPuts(harness)).toMatchObject([{ expected: { case: 'version', value: loaded } }]);
  // No second write goes out until the user has loaded the file and chosen.
  await page.getByTestId('memory-save').click({ force: true });
  expect(memoryPuts(harness)).toHaveLength(1);

  await page.getByTestId('memory-load').click();
  await expect(page.getByTestId('memory-compare-text')).toHaveText('the text of the run');
  await expect(textarea(page)).toHaveValue('my text\n');
  await page.getByTestId('memory-keep').click();
  await expect(page.getByTestId('memory-compare')).toHaveCount(0);
  await expect(textarea(page)).toHaveValue('my text\n');
  expect(memoryPuts(harness)).toHaveLength(1);

  await page.getByTestId('memory-save').click();
  await expect(status(page)).toContainText(SAVED);
  expect(memoryPuts(harness)).toHaveLength(2);
  expect(memoryPuts(harness)[1]).toMatchObject({ content: 'my text\n', expected: { case: 'version', value: newer } });
  expect(ops.memory.files().find((file) => file.path === PROFILE)?.content).toBe('my text\n');
});

test('a delete asks first: Cancel writes nothing, Delete the file sends the loaded version, and a changed file is a conflict', async ({ page, harness }) => {
  const ops = harness.useWorld();
  await signInAt(page, harness, MEMORY_TAB_PATH);
  await openFile(page, TODO);
  const loaded = versionOf(ops, TODO);

  await page.getByTestId('memory-delete').click();
  await expect(page.getByTestId('memory-delete-file')).toContainText(TODO);
  await page.getByRole('alertdialog').getByRole('button', { name: 'Cancel' }).click();
  await expect(page.getByTestId('memory-delete-text')).toHaveCount(0);
  await expect(page.getByTestId('memory-delete')).toBeFocused();
  expect(hostCalls(harness, 'DeleteMemoryFile')).toHaveLength(0);

  // A run writes the file. The confirm still sends the version that the page loaded, so the host refuses it.
  ops.runEdit(TODO, 'written by a run\n');
  await page.getByTestId('memory-delete').click();
  await confirmDelete(page);
  await expect(problem(page)).toHaveAttribute('data-op', 'delete');
  await expect(problem(page)).toHaveText('The file changed or does not exist any more. The file was not deleted by this action.');
  expect(memoryDeletes(harness).map((call) => call.version)).toEqual([loaded]);
  expect(ops.memory.files().map((file) => file.path)).toContain(TODO);
});

test('the focus follows the user: open, new file, save, close and delete', async ({ page, harness }) => {
  harness.useWorld();
  await signInAt(page, harness, MEMORY_TAB_PATH);

  await openFile(page, PROFILE);
  await expect(textarea(page)).toBeFocused();
  await page.getByTestId('memory-close').click();
  await expect(page.getByTestId('memory-new')).toBeFocused();

  await page.getByTestId('memory-new').click();
  await expect(page.getByTestId('memory-path-input')).toBeFocused();
  await page.getByTestId('memory-path-input').fill('/focus.md');
  await textarea(page).fill('text');
  await page.getByTestId('memory-save').click();
  await expect(status(page)).toContainText(SAVED);
  // The button that the user pressed keeps the focus while the save runs and after it.
  await expect(page.getByTestId('memory-save')).toBeFocused();

  await page.getByTestId('memory-delete').click();
  await confirmDelete(page);
  await expect(toasts(page)).toContainText('The file is deleted.');
  await expect(page.locator('#memory-list')).toBeFocused();
});

test('an archived agent: a file can be read, with no Save, no Delete and no New file', async ({ page, harness }) => {
  const ops = harness.useWorld({ ops: { archived: true } });
  await signInAt(page, harness, MEMORY_TAB_PATH);
  await expect(page.getByTestId('memory-archived')).toHaveText('This agent is archived. You cannot change its memory.');
  await expect(page.getByTestId('memory-new')).toHaveCount(0);

  await openFile(page, TODO);
  await expect(page.getByTestId('memory-pre')).toContainText('Check the open tickets.');
  await expect(page.getByTestId('memory-locked')).toBeVisible();
  await expect(textarea(page)).toHaveCount(0);
  await expect(page.getByTestId('memory-save')).toHaveCount(0);
  await expect(page.getByTestId('memory-delete')).toHaveCount(0);
  // The locked editor takes the focus to its title, so a keyboard user lands in it.
  await expect(page.locator('#memory-editor-title')).toBeFocused();
  expect(hostCalls(harness, 'GetMemoryFile')).toHaveLength(1);
  expect(hostCalls(harness, 'PutMemoryFile')).toHaveLength(0);
  expect(hostCalls(harness, 'DeleteMemoryFile')).toHaveLength(0);
  expect(ops.memory.files()).toHaveLength(2);
});

test('an active run shows its warning in the list, the editor and the delete dialog', async ({ page, harness }) => {
  harness.useWorld({ ops: { runActive: true } });
  await signInAt(page, harness, MEMORY_TAB_PATH);
  await expect(page.getByTestId('memory-run-active')).toBeVisible();
  await openFile(page, TODO);
  await expect(page.getByTestId('memory-run-warning')).toBeVisible();
  await page.getByTestId('memory-delete').click();
  await expect(page.getByTestId('memory-delete-run-warning')).toBeVisible();
});

test("an administrator of a person's inbox sees paths and sizes, and no button and no content", async ({ page, harness }) => {
  harness.useWorld({ ops: { role: 'admin' } });
  await signInAt(page, harness, MEMORY_TAB_PATH);
  await expect(page.getByTestId('memory-owner-only')).toHaveText('Only the owner can read or change a file.');
  await expect(page.getByTestId('memory-file')).toHaveCount(2);
  await expect(page.getByTestId('memory-files')).toContainText(TODO);
  await expect(page.getByTestId('memory-files')).toContainText(`${String(Buffer.byteLength(`Check the open tickets. ${MEMORY_SECRET}\n`))} bytes`);
  await expect(page.getByTestId('memory-open')).toHaveCount(0);
  await expect(page.getByTestId('memory-new')).toHaveCount(0);
  await expect(page.getByRole('button', { name: /delete|save|open/i })).toHaveCount(0);
  expect(hostCalls(harness, 'GetMemoryFile')).toHaveLength(0);
  expect(await page.content()).not.toContain('Check the open tickets');
});

test('beforeunload protects a draft, and not a file that is saved or unchanged', async ({ page, harness }) => {
  harness.useWorld();
  await signInAt(page, harness, MEMORY_TAB_PATH);
  await openFile(page, PROFILE);
  const prevented = (): Promise<boolean> =>
    page.evaluate(() => {
      const event = new Event('beforeunload', { cancelable: true });
      window.dispatchEvent(event);
      return event.defaultPrevented;
    });

  expect(await prevented()).toBe(false);
  await typeAtEnd(page, textarea(page), 'x');
  expect(await prevented()).toBe(true);

  // The real browser asks too: a close that runs `beforeunload` raises its dialog. The user stays.
  const kinds: string[] = [];
  page.on('dialog', (dialog) => {
    kinds.push(dialog.type());
    void dialog.dismiss();
  });
  await page.close({ runBeforeUnload: true });
  await expect.poll(() => kinds).toEqual(['beforeunload']);
  expect(page.isClosed()).toBe(false);

  await page.keyboard.press('Backspace');
  await expect(textarea(page)).toHaveValue('The customer prefers email.\n');
  expect(await prevented()).toBe(false);
  await typeAtEnd(page, textarea(page), 'y');
  await page.getByTestId('memory-save').click();
  await expect(status(page)).toContainText(SAVED);
  expect(await prevented()).toBe(false);
});

test('opening another file, a new file or closing asks first while text is not saved, and never without it', async ({ page, harness }) => {
  harness.useWorld();
  await signInAt(page, harness, MEMORY_TAB_PATH);
  // The browser shows no dialog of its own.
  const native: string[] = [];
  page.on('dialog', (dialog) => {
    native.push(dialog.type());
    void dialog.dismiss();
  });
  const question = page.getByRole('alertdialog', { name: 'Leave without saving?' });

  // No draft: no question.
  await openFile(page, TODO);
  await openFile(page, PROFILE);
  await expect(question).toHaveCount(0);

  await typeAtEnd(page, textarea(page), ' draft');
  for (const control of [openButton(page, TODO), page.getByTestId('memory-new'), page.getByTestId('memory-close')]) {
    await control.click();
    await expect(question).toContainText('Your text is not saved. Do you want to leave it?');
    await question.getByRole('button', { name: 'Keep editing' }).click();
    await expect(question).toHaveCount(0);
    // The focus goes back to the control that asked.
    await expect(control).toBeFocused();
  }
  await expect(textarea(page)).toHaveValue('The customer prefers email.\n draft');
  expect(hostCalls(harness, 'GetMemoryFile')).toHaveLength(2);

  await openButton(page, TODO).click();
  await question.getByRole('button', { name: 'Discard text' }).click();
  await expect(textarea(page)).toHaveValue(/Check the open tickets\./);
  await expect(textarea(page)).toBeFocused();
  expect(native).toEqual([]);
});

test('a section error on a new render keeps the open draft', async ({ page, harness }) => {
  const ops = harness.useWorld();
  await signInAt(page, harness, MEMORY_TAB_PATH);
  await openFile(page, PROFILE);
  await typeAtEnd(page, textarea(page), 'draft that must stay');

  ops.memoryListFails = true;
  const renders = hostCalls(harness, 'ListMemoryFiles').length;
  // A click on the tab of this page is a new server render, with the same panel.
  await page.getByTestId('tab-memory').click();
  await expect(page.getByTestId('section-error')).toBeVisible();
  expect(hostCalls(harness, 'ListMemoryFiles').length).toBeGreaterThan(renders);
  await expect(textarea(page)).toHaveValue('The customer prefers email.\ndraft that must stay');

  // The host comes back: the next render shows the list, and the draft is still there.
  ops.memoryListFails = false;
  await page.getByTestId('tab-memory').click();
  await expect(page.getByTestId('section-error')).toHaveCount(0);
  await expect(page.getByTestId('memory-file')).toHaveCount(2);
  await expect(textarea(page)).toHaveValue('The customer prefers email.\ndraft that must stay');
});

test('no path and no content is in a URL, a referrer, the history, the storage or a query; the control finds the path in a request body', async ({ page, harness }) => {
  const needle = 'zzneedle';
  const path = `/${needle}/notes.md`;
  const ops = harness.useWorld();
  const requests: import('@playwright/test').Request[] = [];
  const pages: string[] = [];
  page.on('request', (request) => {
    if (request.url().startsWith(harness.origin)) requests.push(request);
  });
  const { accessToken } = await signInAt(page, harness, MEMORY_TAB_PATH);
  const historyBefore = await page.evaluate(() => window.history.length);
  const mark = (): void => {
    pages.push(page.url());
  };

  await page.getByTestId('memory-new').click();
  await page.getByTestId('memory-path-input').fill(path);
  await textarea(page).fill(`${needle}-content`);
  await page.getByTestId('memory-save').click();
  await expect(status(page)).toContainText(SAVED);
  mark();
  await textarea(page).fill(`${needle}-content again`);
  await page.getByTestId('memory-save').click();
  await expect.poll(() => memoryPuts(harness).length).toBe(2);
  await expect(status(page)).toContainText(SAVED);
  mark();
  await page.getByTestId('memory-close').click();
  await openFile(page, path);
  mark();
  await page.getByTestId('memory-delete').click();
  await confirmDelete(page);
  await expect(toasts(page)).toContainText('The file is deleted.');
  mark();
  expect(ops.memory.files().some((file) => file.path === path)).toBe(false);

  const headers = await Promise.all(requests.map((request) => request.allHeaders()));
  const urls = requests.map((request) => request.url());
  const referers = headers.map((entry) => entry['referer'] ?? '');
  const forms = [needle, encodeURIComponent(path), encodeURIComponent(needle)];
  const holds = (text: string): boolean => forms.some((form) => text.includes(form));
  expect(urls.filter(holds)).toEqual([]);
  expect(referers.filter(holds)).toEqual([]);
  expect(pages.filter(holds)).toEqual([]);
  expect(requests.filter((request) => new URL(request.url()).search !== '' && holds(new URL(request.url()).search))).toEqual([]);
  const stored = await page.evaluate(() => ({
    local: JSON.stringify({ ...window.localStorage }),
    session: JSON.stringify({ ...window.sessionStorage }),
    state: JSON.stringify(window.history.state),
    length: window.history.length,
  }));
  expect(holds(stored.local)).toBe(false);
  expect(holds(stored.session)).toBe(false);
  expect(holds(stored.state)).toBe(false);
  // No open, save or delete made a history entry.
  expect(stored.length).toBe(historyBefore);
  // The control: the path DID travel, in the body of an action. A search that cannot find it proves nothing.
  const bodies = requests.filter((request) => request.method() === 'POST').map((request) => request.postData() ?? '');
  expect(bodies.filter((body) => body.includes(path)).length).toBeGreaterThanOrEqual(4);
  expect(memoryPuts(harness)[0]?.authorization).toBe(`Bearer ${accessToken}`);
});

test('the Memory tab is absent for a host without agents.memory, and ?tab=memory shows Events', async ({ page, harness }) => {
  harness.useWorld();
  await signInAt(page, harness, INBOX_A_PATH);
  await expect(page.getByTestId('tab-memory')).toBeVisible();
  harness.agentsHttp.setServiceInfo({ ...AGENTS_DESCRIPTOR, capabilities: AGENTS_DESCRIPTOR.capabilities.filter((capability) => capability !== 'agents.memory') });
  await page.goto(harness.url(MEMORY_TAB_PATH));
  await expect(page.getByTestId('tab-events')).toBeVisible();
  await expect(page.getByTestId('tab-memory')).toHaveCount(0);
  await expect(page.getByTestId('inbox-tab-content')).toHaveAttribute('data-tab', 'events');
  expect(hostCalls(harness, 'ListMemoryFiles')).toHaveLength(0);
});
