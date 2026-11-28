// SPDX-License-Identifier: Apache-2.0
//
// SMA-862: the scroll layout of the shell, measured in a real browser. The fixture routes under
// app/scroll and app/scroll-long-nav import Tailwind and mount AppShell once in a layout, as the
// consoles do. A jsdom test cannot measure any of this: jsdom does no layout.
import { createRequire } from 'node:module';
import { expect, test, type Page } from '@playwright/test';
import { loadHydrated, origin } from './support/recorder.js';

const require = createRequire(import.meta.url);
// Copy of TAGS in tests/axe.ts. That file imports axe-core for jsdom, so this spec cannot import it.
const AXE_TAGS = ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'];

test.use({ viewport: { width: 1280, height: 720 } });

type Marked = { __softNav?: number };

async function markSoftNav(page: Page): Promise<void> {
  await page.evaluate(() => {
    (window as unknown as Marked).__softNav = 1;
  });
}

async function expectSoftNav(page: Page): Promise<void> {
  expect(await page.evaluate(() => (window as unknown as Marked).__softNav)).toBe(1);
}

const mainTop = (page: Page): Promise<number> => page.evaluate(() => document.getElementById('main')?.scrollTop ?? -1);
const setMainTop = (page: Page, value: number): Promise<void> =>
  page.evaluate((top) => {
    const main = document.getElementById('main');
    if (main !== null) main.scrollTop = top;
  }, value);
const frame = (page: Page): Promise<void> => page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => resolve())));

const wrapperTop = (page: Page): Promise<number> => page.evaluate(() => document.querySelector('nav[aria-label="Primary"]')?.parentElement?.scrollTop ?? -1);

async function wheelOverMain(page: Page, delta = 10_000): Promise<void> {
  const box = await page.locator('main#main').boundingBox();
  if (box === null) throw new Error('main has no box');
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.wheel(0, delta);
  await expect.poll(() => mainTop(page)).toBeGreaterThan(0);
}

test('S1 (goal 1): the window does not scroll and the document is the window height', async ({ page }) => {
  await loadHydrated(page, '/iam/scroll/a');
  await wheelOverMain(page);
  const metrics = await page.evaluate(() => ({ scrollY: window.scrollY, scrollHeight: document.documentElement.scrollHeight, innerHeight: window.innerHeight }));
  expect(metrics.scrollY).toBe(0);
  expect(metrics.scrollHeight).toBe(metrics.innerHeight);
});

test('S2 (goal 2): the header stays at the top', async ({ page }) => {
  await loadHydrated(page, '/iam/scroll/a');
  const header = page.locator('header');
  const before = await header.boundingBox();
  await wheelOverMain(page);
  const after = await header.boundingBox();
  expect(before).not.toBeNull();
  expect(after).toEqual(before);
  expect(after?.y).toBe(0);
});

test('S3 (goal 3): main scrolls', async ({ page }) => {
  await loadHydrated(page, '/iam/scroll/a');
  await wheelOverMain(page);
  expect(await mainTop(page)).toBeGreaterThan(0);
});

test('S4 (goal 4): a long sidebar scrolls by itself', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 400 });
  await loadHydrated(page, '/iam/scroll-long-nav');
  const nav = await page.locator('nav[aria-label="Primary"]').boundingBox();
  if (nav === null) throw new Error('nav has no box');
  await page.mouse.move(nav.x + nav.width / 2, nav.y + 40);
  await page.mouse.wheel(0, 500);
  await expect.poll(() => wrapperTop(page)).toBeGreaterThan(0);
  expect(await mainTop(page)).toBe(0);
});

test('S5 (border): the nav fills its wrapper', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 400 });
  await loadHydrated(page, '/iam/scroll-long-nav');
  const long = await page.evaluate(() => {
    const nav = document.querySelector<HTMLElement>('nav[aria-label="Primary"]');
    const parent = nav?.parentElement;
    return { nav: nav?.offsetHeight ?? -1, scrollHeight: parent?.scrollHeight ?? -2 };
  });
  expect(long.nav).toBe(long.scrollHeight);
  await loadHydrated(page, '/iam/scroll/a');
  const short = await page.evaluate(() => {
    const nav = document.querySelector<HTMLElement>('nav[aria-label="Primary"]');
    const parent = nav?.parentElement;
    return { nav: nav?.offsetHeight ?? -1, clientHeight: parent?.clientHeight ?? -2 };
  });
  expect(short.nav).toBe(short.clientHeight);
});

test('S6 (goal 5): the narrow overlay sits under the header and scrolls', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 700 });
  await loadHydrated(page, '/iam/scroll-long-nav');
  await page.getByRole('button', { name: 'Navigation' }).click();
  const nav = page.locator('nav[aria-label="Primary"]');
  const wrapper = nav.locator('..');
  await expect(wrapper).toBeVisible();
  const header = await page.locator('header').boundingBox();
  const wrapperBox = await wrapper.boundingBox();
  const main = await page.locator('main#main').boundingBox();
  if (header === null || wrapperBox === null || main === null) throw new Error('missing box');
  expect(wrapperBox.y).toBe(header.y + header.height);
  expect(wrapperBox.x).toBeLessThanOrEqual(main.x);
  expect(wrapperBox.y).toBeLessThanOrEqual(main.y);
  expect(wrapperBox.y + wrapperBox.height).toBeGreaterThanOrEqual(main.y + main.height);
  await page.mouse.move(wrapperBox.x + 20, wrapperBox.y + 60);
  await page.mouse.wheel(0, 400);
  await expect.poll(() => wrapperTop(page)).toBeGreaterThan(0);
});

type Pressed = { __topAtPress?: number };

// Records main's offset when the next press arrives. Playwright scrolls an out-of-view target into
// view before it clicks, so an in-page link at the top of page A would move main to 0 first
// (measured, SMA-862). The rows click the sidebar link, which is outside main, and this probe
// proves that main still held its offset at the press.
async function armPressProbe(page: Page): Promise<void> {
  await page.evaluate(() => {
    document.addEventListener(
      'pointerdown',
      () => {
        (window as unknown as Pressed).__topAtPress = document.getElementById('main')?.scrollTop ?? -1;
      },
      { capture: true, once: true },
    );
  });
}

const topAtPress = (page: Page): Promise<number | undefined> => page.evaluate(() => (window as unknown as Pressed).__topAtPress);

async function clickSidebarPageB(page: Page): Promise<void> {
  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Page B', exact: true }).click();
}

async function navigateAfterScrolling(page: Page, offsetFor: (headerHeight: number) => number): Promise<void> {
  await loadHydrated(page, '/iam/scroll/a');
  const header = await page.locator('header').boundingBox();
  const offset = offsetFor(header?.height ?? 0);
  await setMainTop(page, offset);
  await frame(page);
  expect(await mainTop(page)).toBe(offset);
  await armPressProbe(page);
  await markSoftNav(page);
  await clickSidebarPageB(page);
  expect(await topAtPress(page)).toBe(offset);
  await page.waitForURL(`${origin()}/iam/scroll/b`);
  await expect(page.getByRole('heading', { name: 'Page B' })).toBeVisible();
  await expectSoftNav(page);
  expect(await mainTop(page)).toBe(0);
}

test('S7 (goal 6, small offset): a new page starts at the top', async ({ page }) => {
  await navigateAfterScrolling(page, (h) => Math.max(1, Math.floor(h / 2)));
});

// S8 does not prove the hook. With the reset of the hook removed, S8 still passes: Next's own
// scroll handler calls scrollIntoView() on the new page segment, because its top is out of view
// (measured, SMA-862: main went from 1200 to 0 in that call). S7 is the row that proves the reset.
test('S8 (goal 6, large offset): a new page starts at the top', async ({ page }) => {
  await navigateAfterScrolling(page, () => 1200);
});

test('S9 (back restore): Back restores the offset of the earlier page', async ({ page }) => {
  // The sidebar click and the press probe: see armPressProbe. With the in-page link, main is at 0
  // at the press, so the stored offset is 0 and a restore to 0 is correct.
  await loadHydrated(page, '/iam/scroll/a');
  await setMainTop(page, 900);
  await frame(page);
  expect(await mainTop(page)).toBe(900);
  await armPressProbe(page);
  await markSoftNav(page);
  await clickSidebarPageB(page);
  expect(await topAtPress(page)).toBe(900);
  await page.waitForURL(`${origin()}/iam/scroll/b`);
  await expect(page.getByRole('heading', { name: 'Page B' })).toBeVisible();
  expect(await mainTop(page)).toBe(0);
  await page.goBack();
  await page.waitForURL(`${origin()}/iam/scroll/a`);
  await expect(page.getByRole('heading', { name: 'Page A' })).toBeVisible();
  await expect.poll(() => mainTop(page)).toBe(900);
  await expectSoftNav(page);
});

test('S10 (hash on another page): a hash link keeps the target in view', async ({ page }) => {
  await loadHydrated(page, '/iam/scroll/a');
  await markSoftNav(page);
  await page.getByRole('link', { name: 'Go to the target on page B' }).click();
  await page.waitForURL(`${origin()}/iam/scroll/b#target`);
  await expectSoftNav(page);
  await expect.poll(() => mainTop(page)).toBeGreaterThan(0);
  const target = await page.locator('#target').boundingBox();
  const main = await page.locator('main#main').boundingBox();
  if (target === null || main === null) throw new Error('missing box');
  expect(target.y).toBeGreaterThanOrEqual(main.y);
  expect(target.y).toBeLessThan(main.y + main.height);
});

test('S11 (keyboard): the skip link lets the arrow keys scroll main', async ({ page }) => {
  await loadHydrated(page, '/iam/scroll/a');
  await page.keyboard.press('Tab');
  await expect(page.getByRole('link', { name: 'Skip to content' })).toBeFocused();
  await page.keyboard.press('Enter');
  for (let i = 0; i < 3; i += 1) await page.keyboard.press('ArrowDown');
  await expect.poll(() => mainTop(page)).toBeGreaterThan(0);
});

test('S13 (keyboard after load): a scroll key scrolls main with no click, and Tab starts at the skip link', async ({ page }) => {
  await loadHydrated(page, '/iam/scroll/a');
  await page.keyboard.press('PageDown');
  await expect.poll(() => mainTop(page)).toBeGreaterThan(0);
  await loadHydrated(page, '/iam/scroll/a');
  await page.keyboard.press('Tab');
  await expect(page.getByRole('link', { name: 'Skip to content' })).toBeFocused();
});

test('S12 (axe): the scroll page has no violations', async ({ page }) => {
  await loadHydrated(page, '/iam/scroll/a');
  await page.addScriptTag({ path: require.resolve('axe-core') });
  const violations = await page.evaluate(async (tags) => {
    const axe = (window as unknown as { axe: { run: (context: Document, options: object) => Promise<{ violations: { id: string; help: string; nodes: { html: string }[] }[] }> } }).axe;
    const results = await axe.run(document, { runOnly: { type: 'tag', values: tags } });
    return results.violations.map((v) => ({ id: v.id, help: v.help, nodes: v.nodes.map((n) => n.html) }));
  }, AXE_TAGS);
  expect(violations).toEqual([]);
});
