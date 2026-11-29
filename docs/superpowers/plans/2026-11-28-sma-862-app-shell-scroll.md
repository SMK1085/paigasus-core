# SMA-862 App Shell Scroll Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make `AppShell` exactly the window height, so that only `main` and the sidebar scroll, each one by itself, with a deterministic scroll reset, restore and focus rule on navigation.

**Architecture:** CSS-only layout change in `app-shell.tsx`. A new plain hook module `src/shell/main-scroll.ts` owns the navigation behaviour of `main` (reset, hash exception, back/forward restore, focus). The browser proof runs in the package's own Playwright fixture, which gets a Tailwind build and a route group whose layout mounts `AppShell` once, as the consoles do.

**Tech Stack:** React 19.3, Next.js 16.4.6 (app router), Tailwind 4, vitest + jsdom 31, Playwright 1.65, Moon.

**Spec:** `docs/superpowers/specs/2026-11-28-sma-862-app-shell-scroll-design.md`

## Global Constraints

- Every new source file opens with `// SPDX-License-Identifier: Apache-2.0` (`/* … */` in CSS, `#` in YAML).
- A `.tsx` component carries `'use client'`; a `.ts` helper never does (`tests/structure/source-shape.test.ts`). Relative imports have no `.js` suffix (same test).
- Do not change `sidebar.ts`. Add new sidebar wrapper classes with `cn` in `app-shell.tsx`.
- `main` keeps `tabIndex={-1}`. No new tab stop (GATE 1 decision 2).
- Do not write the literal of `SOURCE_PROBE` anywhere new (see the comment at `app-shell.tsx:17-28`).
- Conventional commits with scope `ts`, for example `fix(ts): …`. End every commit with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Commands: put `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"` first. Run from the worktree root. The `pnpm -C ts …` commands select `ts/` themselves.
- Do not install host software. Do not use `--no-verify`.

## Review Focus

1. **A hash-only `popstate` followed by a normal navigation.** A stale traversal flag would make the normal navigation restore instead of reset. Task 2 test "a stale traversal mark does not leak".
2. **A scroll event that arrives after the URL changed.** The browser clamps `scrollTop` when the new content is shorter, and the event stores a value under the new URL. The final value must still be the reset or the restored value. Task 2 test "restore wins over a clamp event" and Task 3 row S9.
3. **Focus that a sidebar link holds during a navigation.** The focus rule must not take it. Task 2 test "does not move focus from a sidebar link".
4. **A narrow viewport with the overlay open and a long nav.** The overlay must scroll by itself and stay below the header. Task 3 row S6.
5. **The existing fixture specs (E1–E6) after the Tailwind build is added.** The CSS must load only under the new routes, so E1–E6 behave as before. Task 3 step "run the whole e2e suite".

---

### Task 1: Fixed-height layout and the full-height sidebar border

**Files:**
- Modify: `ts/packages/paigasus-app-shell/src/shell/app-shell.tsx:109-147`
- Modify (only if the border method needs it): `ts/packages/paigasus-app-shell/src/nav/primary-nav.tsx:69`
- Test: `ts/packages/paigasus-app-shell/tests/shell/app-shell.test.tsx`
- Check: `ts/packages/paigasus-app-shell/tests/shell/sidebar.test.tsx:64`

**Interfaces:**
- Produces: `main` element with `id={MAIN_ID}` (unchanged), which Task 2 takes a ref to.

- [ ] **Step 1: Write the failing test** `describe('AppShell layout (SMA-862)')` in `app-shell.test.tsx`, with `render(inShell(<Shell />))`:
  - the outer wrapper (`screen.getByRole('banner').parentElement`) has the classes `h-dvh flex flex-col overflow-hidden print:h-auto print:overflow-visible`, and NOT `min-h-dvh`;
  - the row (`screen.getByRole('main').parentElement`) has `relative flex flex-1 min-h-0 print:overflow-visible`;
  - the sidebar wrapper (`screen.getByRole('navigation', { name: 'Primary' }).parentElement`) has `overflow-y-auto overflow-x-hidden overscroll-y-contain`;
  - `main` has `min-w-0 flex-1 overflow-y-auto overscroll-y-contain print:overflow-visible` and `tabindex="-1"`.
  Use `toHaveClass(...)` with each class as an argument.
- [ ] **Step 2: Run it and see it fail.** `pnpm -C ts exec vitest run --root packages/paigasus-app-shell tests/shell/app-shell.test.tsx` → FAIL on `h-dvh`.
- [ ] **Step 3: Implement the classes** from the spec "Layout" section. `print:h-auto` also goes on the row and `main` where the spec says so.
- [ ] **Step 4: The border.** The border must run the full height of the wrapper with a short nav, and the full scrolled height with a long nav. Your choice of method (for example `flex-col` on the wrapper through `cn`, and `flex-1` or `min-h-full` on the nav). jsdom cannot prove it; Task 3 row S5 does. Add no unit assertion on the method.
- [ ] **Step 5: Run the package tests.** `export PATH=…; moon run paigasus-app-shell-ts:test` → PASS. If `sidebar.test.tsx:64` fails because the new classes reach its element, change that assertion to `toHaveClass('hidden')` and keep its intent. Record that change in the commit body.
- [ ] **Step 6: Commit** `fix(ts): make the app shell exactly the window height (SMA-862)`.

### Task 2: The navigation behaviour of `main`

**Files:**
- Create: `ts/packages/paigasus-app-shell/src/shell/main-scroll.ts`
- Modify: `ts/packages/paigasus-app-shell/src/shell/app-shell.tsx` (a ref on `main`, one hook call)
- Modify: `ts/packages/paigasus-app-shell/README.md` ("The shell layout", one paragraph)
- Test: `ts/packages/paigasus-app-shell/tests/shell/main-scroll.test.tsx`

**Interfaces:**
- Consumes: `usePathname` from `next/navigation` (the test double is `tests/support/next-navigation-double`, `setPathname(path)`).
- Produces: `export function useMainScroll(main: RefObject<HTMLElement | null>): void` in `main-scroll.ts`. Not exported from `src/index.ts`.

Behaviour (the spec "The scroll reset" section and GATE 1 decision 1):
- `key()` is `window.location.pathname + window.location.search`.
- One `scroll` listener on `main` stores `{ top, left }` under `key()` in a `Map` held in a `useRef`.
- One `popstate` listener on `window` stores `key()` in `traversalTo` (a ref).
- A `useLayoutEffect` with `[pathname]` does nothing on the first render. On a later run, in this order:
  1. If `traversalTo === key()`: restore the stored offset, or `{0, 0}`.
  2. Else, if `window.location.hash` is not empty and `document.getElementById(decodeURIComponent(hash.slice(1)))` is not null: do nothing.
  3. Else: `scrollTop = 0`, `scrollLeft = 0`.
  4. Set `traversalTo` to null, always.
  5. If `document.activeElement` is `document.body` or null: `main.focus({ preventScroll: true })`.

- [ ] **Step 1: Write the failing tests** in `main-scroll.test.tsx`. Render a small `AppShell` as in `app-shell.test.tsx` (copy its `vi.mock` lines, `inShell`, a `BRAND` and a one-entry `NAV`). Set the URL with `history.pushState(null, '', path)` and the hook input with `setPathname(path)`, then `rerender`. jsdom does not fire `scroll` when `scrollTop` is set, so a test that needs a stored offset sets `scrollTop`/`scrollLeft` and dispatches `new Event('scroll')` on `main`. Tests:
  - `resets main on a pathname change`: offsets 500/40 on `/a`, go to `/b` → `scrollTop` 0 and `scrollLeft` 0.
  - `does not reset on the first render or on a re-render with the same pathname`: set 500, `rerender` with `/a` → 500.
  - `keeps the offset when the hash names an element`: render an element `id="x"` as a child, go to `/b#x` → 500 stays.
  - `resets when the hash names no element`: go to `/b#nothing` → 0.
  - `restores the stored offset on back`: 500 on `/a` (with the scroll event), go to `/b` (→ 0), `history.back`-equivalent: `history.pushState(null, '', '/a')`, `window.dispatchEvent(new PopStateEvent('popstate'))`, `setPathname('/a')`, `rerender` → 500.
  - `resets on a normal navigation back to a stored URL`: the same, but with no `popstate` → 0.
  - `a stale traversal mark does not leak`: on `/a`, push `/a#h` and dispatch `popstate` (no pathname change, no rerender of the hook input), then go to `/b` → 0.
  - `restore wins over a clamp event`: 500 on `/a`, go to `/b`, dispatch `scroll` on `main` with `scrollTop` 120 (a clamp under the new URL), then traverse back to `/a` → 500.
  - `moves focus to main when focus is on body`: `document.body.focus()`, go to `/b` → `main` has focus.
  - `does not move focus from a sidebar link`: focus the `Users` link, go to `/b` → the link keeps focus.
- [ ] **Step 2: Run them and see them fail.** `pnpm -C ts exec vitest run --root packages/paigasus-app-shell tests/shell/main-scroll.test.tsx` → FAIL (no reset).
- [ ] **Step 3: Implement `useMainScroll`** in `main-scroll.ts` (a plain module, no `'use client'`, like `sidebar.ts`). Add the listeners in a `useEffect` with cleanup. Call it in `AppShell` with `const mainRef = useRef<HTMLElement>(null)` on `main`.
- [ ] **Step 4: Run the package tests.** `moon run paigasus-app-shell-ts:test` → PASS, the axe tests included.
- [ ] **Step 5: README.** Add one paragraph to "The shell layout": `main#main` is the scroll container, not the window; `window.scrollTo`, a `scroll` listener on `window` and `sticky` relative to the window have no effect; a pathname change resets `main` (also for `scroll={false}`) unless the hash names an element; Back and Forward restore the offset until the next full page load; focus moves to `main` only when no element has it.
- [ ] **Step 6: Commit** `fix(ts): reset, restore and focus main on navigation (SMA-862)`.

### Task 3: The browser proof in the package fixture

**Files:**
- Create: `ts/packages/paigasus-app-shell/tests/e2e/fixture/postcss.config.mjs` (copy of `ts/apps/iam-console/postcss.config.mjs`)
- Create: `ts/packages/paigasus-app-shell/tests/e2e/fixture/app/scroll/scroll.css` — `@import 'tailwindcss'`, `@import '@paigasus/ui/styles.css'`, `@source` lines for `../../../../../src` (this package) and `../../../../../../paigasus-ui/src`. Check both relative paths.
- Create: `ts/packages/paigasus-app-shell/tests/e2e/fixture/app/scroll/layout.tsx` — imports `./scroll.css`, renders `AppShell` ONCE around `children`, with a short nav (`/iam/scroll/a`, `/iam/scroll/b`).
- Create: `…/fixture/app/scroll/a/page.tsx` and `…/scroll/b/page.tsx` — each about 3000 px of content (for example 60 paragraphs) and a link to the other page with `ZoneLink`. Page A also has a link to `/iam/scroll/b#target`, and page B has an element `id="target"` at about 1500 px.
- Create: `…/fixture/app/scroll-long-nav/layout.tsx` and `…/scroll-long-nav/page.tsx` — the same CSS import, `AppShell` with about 40 nav entries in the `iam` zone.
- Create: `ts/packages/paigasus-app-shell/tests/e2e/scroll.spec.ts`
- Modify: `ts/packages/paigasus-app-shell/package.json` (devDependencies `tailwindcss` and `@tailwindcss/postcss`, both `catalog:`), `ts/pnpm-lock.yaml` (`pnpm -C ts install`).
- No change to `ts/packages/paigasus-app-shell/moon.yml`: `test-e2e.inputs` already holds `'/ts/packages/paigasus-ui/src/**/*'` (the tokens CSS) and `'tests/e2e/fixture/**/*'` (the new fixture files).

**Interfaces:**
- Consumes: Task 1 classes, Task 2 behaviour. `loadHydrated(page, path)` and `origin()` from `tests/e2e/support/recorder.ts`.

The CSS is imported only in the two new layouts, so the existing pages (E1–E6) get no Tailwind.

- [ ] **Step 1: Build the fixture routes and the CSS.** Then build once: `pnpm -C ts/packages/paigasus-app-shell exec playwright test --list` is not enough; run `moon run paigasus-app-shell-ts:test-e2e` and confirm the build succeeds and E1–E6 still pass.
- [ ] **Step 2: Write `scroll.spec.ts`** with a 1280×720 viewport unless a row says otherwise. Every row uses `loadHydrated`. A navigating row sets `window.__softNav = 1` before the click and asserts `await page.evaluate(() => window.__softNav) === 1` after it. Rows:
  - `S1 (goal 1)`: on `/iam/scroll/a`, `page.mouse.move` over `main`, `page.mouse.wheel(0, 10_000)`. Then `window.scrollY === 0` and `document.documentElement.scrollHeight === window.innerHeight`.
  - `S2 (goal 2)`: the header `boundingBox()` before and after the wheel are equal, and its `y` is 0.
  - `S3 (goal 3)`: `main.scrollTop > 0` after the wheel.
  - `S4 (goal 4)`: on `/iam/scroll-long-nav` at 1280×400, a wheel over the sidebar changes the sidebar wrapper `scrollTop` and leaves `main.scrollTop` at 0.
  - `S5 (border)`: on `/iam/scroll-long-nav`, the `nav` `offsetHeight` equals its parent `scrollHeight`. On `/iam/scroll/a` (short nav), it equals its parent `clientHeight`.
  - `S6 (goal 5)`: at 390×700 on `/iam/scroll-long-nav`, click "Navigation". The wrapper `boundingBox().y` equals the header bottom, and its box covers the `main` box on the left edge. A wheel over the overlay changes the wrapper `scrollTop`.
  - `S7 (goal 6, small offset)`: measure the header height `h`. Set `main.scrollTop = Math.max(1, Math.floor(h / 2))` and dispatch nothing else. Click the link to page B. `main.scrollTop === 0`.
  - `S8 (goal 6, large offset)`: the same with `main.scrollTop = 1200`.
  - `S9 (back restore)`: on A, set `main.scrollTop = 900` and wait one frame (`requestAnimationFrame`) so the scroll event stores it. Click to B (0). `page.goBack()`; wait for the URL. `main.scrollTop === 900`, and the soft-navigation marker is still there.
  - `S10 (hash on another page)`: on A, click the `#target` link. `main.scrollTop > 0`, and the `#target` element top is within `main`'s box.
  - `S11 (keyboard)`: Tab to the skip link, press Enter, press ArrowDown three times. `main.scrollTop > 0`.
  - `S12 (axe)`: run axe on `/iam/scroll/a` with the repo tags (`tests/axe.ts` `TAGS`); no violations. If the package has no browser axe helper, use `@axe-core/playwright` only when it is already a dependency; otherwise inject `axe-core` with `page.addScriptTag({ path: require.resolve('axe-core') })` and call `axe.run` with `runOnly` set to the same tags.
- [ ] **Step 3: Run the suite.** `moon run paigasus-app-shell-ts:test-e2e` → all rows pass, E1–E6 included.
- [ ] **Step 4: Prove S7 and S9 bite.** Comment out the reset (step 3 of the effect) in `main-scroll.ts`, run S7 only (`pnpm -C ts/packages/paigasus-app-shell exec playwright test -g S7`) → FAIL. Restore the line. Do the same for the restore (step 1) with S9. Restore the file with an edit, not `git checkout`. Record both results in the commit body.
- [ ] **Step 5: Check the Tailwind sentinel gate.** `moon run iam-console-ts:test`. The task builds iam-console first (`deps: ~:build`), then runs `node ci/tailwind-source/run.mjs --app ts/apps/iam-console`. A direct run of the guard on a clean checkout fails, because no `.next` exists, and a bare run exits 2 (see `ci/tailwind-source/README.md`). It must still pass; it reads the iam-console build only.
- [ ] **Step 6: Commit** `test(ts): prove the app shell scroll layout in a browser (SMA-862)`.

### Task 4: Full verification

- [ ] **Step 1:** `moon run paigasus-app-shell-ts:typecheck paigasus-app-shell-ts:lint iam-console-ts:build gateway-console-ts:build` → PASS.
- [ ] **Step 2:** `moon run ts:fmt` (the Prettier gate) → PASS. Fix with Prettier if not.
- [ ] **Step 3:** `moon ci :build :test :lint :fmt :typecheck --base origin/main --include-relations` → PASS. Report each failing target with the Step 1 query from the root `CLAUDE.md`.
