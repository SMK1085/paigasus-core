# SMA-862: the app shell scrolls the whole page

Linear: SMA-862. Related: SMA-783 (the console shell design pass). Size: a small change.

## Intent

In both consoles, the whole document scrolls. The header and the left sidebar move up with the
page content. The header and the sidebar must stay in place. Only the sidebar and `main` scroll,
and each one scrolls by itself.

## Cause

`AppShell` (`ts/packages/paigasus-app-shell/src/shell/app-shell.tsx`) uses `min-h-dvh` on its
outer wrapper. The shell then grows taller than the window, and the browser scrolls the document.

## Goals (the acceptance criteria of SMA-862)

1. The shell is exactly the window height. The window itself does not scroll.
2. The header stays at the top.
3. `main` scrolls by itself when its content is taller than the space.
4. The sidebar scrolls by itself when its nav is taller than the space.
5. The narrow-screen sidebar overlay still opens below the header and covers `main`.
6. A navigation between pages starts `main` at the top.

## Non-goals

- No change to the sidebar open and close rules in `sidebar.ts`, to the nav content, or to
  `PublicShell`.
- The sidebar keeps its scroll offset across navigations. AppShell stays mounted, so no code is
  necessary for this. (Decision of the coordinator.)
- The mobile URL bar does not retract any more, because the document does not scroll. `h-dvh`
  then stays at the small viewport height. This is accepted.

## Anti-goals

- The window must not scroll. A fix with `position: sticky` on the header and the sidebar does
  not meet goal 1.
- No fixed header height in the CSS. The header uses `flex-wrap`, so its height can change.

## Approaches

| Approach | Trade-off | Decision |
|---|---|---|
| A. Fixed-height shell, inner scroll on `main` and the sidebar, and an explicit reset of `main` on a pathname change | One small effect. It is deterministic and has a test. | **Picked** (Sven approved it on 2026-11-28) |
| B. The same CSS as A, with no explicit reset. It uses the Next.js navigation scroll only. | Next.js 16.4.6 (`layout-router.js:161-173`) scrolls only when the top edge of the new segment is out of view. When `main` is scrolled down by less than the header height, the top edge is still in view, and the new page keeps the offset. Goal 6 then fails. | Rejected |
| C. Keep the window scroll. Make the header and the sidebar `sticky`. | The window still scrolls (goal 1 fails). A sticky sidebar needs a known header height, but the header wraps. | Rejected |

## Design

### Layout (`app-shell.tsx`)

- The outer wrapper: `min-h-dvh` → `h-dvh`. It keeps `flex flex-col` and gets `overflow-hidden`.
  Without `overflow-hidden`, horizontal overflow in the header (for example at 320 px) gives the
  document a horizontal scrollbar. With classic scrollbars, the visible height is then less than
  `100dvh`, and the window scrolls vertically again.
- The header: no change. It is the first flex item and keeps its content height.
- The row under the header (`relative flex flex-1`): add `min-h-0`. Without it, the row grows to
  the height of its content (`min-height: auto`), and the inner scroll does not occur.
- The sidebar wrapper: add `overflow-y-auto overflow-x-hidden overscroll-y-contain`. Add the
  classes with `cn` in `app-shell.tsx`, not in `sidebarClasses`, because `sidebar.ts` is not in
  scope. The narrow overlay classes in `sidebarClasses` (`max-md:absolute max-md:inset-y-0 …`)
  are relative to the row. The row now has a fixed height, so the overlay covers exactly the space
  below the header, and it scrolls by itself.
- `main`: add `overflow-y-auto overscroll-y-contain`. `overflow-x` then computes to `auto`, so
  wide content scrolls `main` sideways. That is accepted.
- `overscroll-y-contain` stops a scroll past the end from chaining to the root. On iOS Safari the
  chain makes the whole shell bounce, the header included.
- Print: add `print:h-auto print:overflow-visible` on the outer wrapper, the row and `main`.
  Without it, a printed page shows only the visible part of `main` (the audit log, dead letters).

### The sidebar border

The `border-r` is on the `nav` in `primary-nav.tsx:69`, not on the wrapper. When the nav is taller
than the wrapper and the wrapper scrolls, the border must run the full height of the scrolled
content. When the nav is shorter than the wrapper, the border must run the full height of the
wrapper. The builder selects the method (for example, a column wrapper with a growing nav).

### The scroll reset (goal 6)

- `AppShell` keeps a ref to `main`. A `useLayoutEffect` that depends on `usePathname()` runs when
  the pathname changes. It does not run a reset on the first render, so the browser's own scroll
  to a fragment on a full page load stays.
- Use `useLayoutEffect`, not `useEffect`. An app-router navigation commits in a transition, so a
  passive effect can run after paint, and the page can show one frame at the old offset. The
  Next.js scroll handler is a layout effect in a child, so it still runs first.
- **The reset.** It sets `main.scrollTop = 0` and `main.scrollLeft = 0`.
- **The hash exception.** Next.js sets a hash fragment for every target URL with a hash, also when
  the pathname changes, and scrolls the target into view before the AppShell effect runs. So, if
  `window.location.hash` names an element in the document, the effect does not reset. Otherwise
  it resets. That also gives `#top` the correct result: Next.js resolves `#top` to
  `document.body`, which is not inside `main`.
- **Focus.** If `document.activeElement` is `document.body` or null after the change, the effect
  calls `main.focus({ preventScroll: true })`. This happens when React removes a focused link
  inside `main`. Without it, the arrow keys and the space bar do nothing until the user clicks or
  tabs. The effect does not take focus from an element that has it, for example a sidebar link.
- **Back and forward.** The effect restores the stored offset instead of the reset. See
  "Decisions made at GATE 1", item 1.
- **Query-only and hash-only changes.** The AppShell effect does not run, because the pathname
  does not change. The Next.js handler still applies: for a search-param change, Next.js makes a
  new page segment and scrolls `main` to it when the top of that segment is out of view. A
  hash-only change scrolls to its target.
- **`scroll={false}`.** The AppShell effect cannot see this option and resets anyway. Today no
  caller uses it: `ZoneLink` does not expose `scroll` (`zone-link.tsx:12-13`), and no app code
  calls `router.push`. Record this in the package README.

### README (`ts/packages/paigasus-app-shell/README.md`, "The shell layout")

Add one paragraph: `main#main` is the scroll container, not the window. `window.scrollTo`, a
`scroll` listener on `window`, and `sticky` relative to the window have no effect. A pathname
change resets `main`, also for `scroll={false}`. Today no code in `ts/` uses these (grep).

## Decisions made at GATE 1 (Sven, 2026-11-28)

1. **Back and forward: restore the offset.** Today the window scrolls. The app router does not
   set `history.scrollRestoration`, and Next.js skips its own scroll on a history traversal
   (`render-tree.js:302`). So the browser most probably restores the document offset on Back
   today. This is from the source code; nobody measured it in a browser. Without more code, the
   document has no offset to restore after the change, and the reset sets `main` to 0 on Back.
   Sven chose to restore:
   - A `popstate` listener marks the next pathname change as a traversal.
   - A `scroll` listener on `main` stores the offset (`scrollTop` and `scrollLeft`) for the
     current URL (pathname plus search) in an in-memory map.
   - On a traversal, the effect restores the stored offset for the new URL, or 0 when there is
     none, instead of the reset. A pathname change that is not a traversal resets as described.
   - A reload or another full page load clears the map. That is accepted.
   - The restore runs after the new content is in the DOM (the layout effect), so the stored
     offset can be reached. If the new content is shorter, the browser clamps the offset.
2. **axe `scrollable-region-focusable`: keep `tabIndex={-1}`.** The rule (tag `wcag2a`, which is
   in this repo's axe tags) passes a scroll container only when it is in the tab order or holds
   tabbable content. `tabIndex={-1}` does not count. So a `main` that overflows and has no link
   or button is a serious violation. Example: `/gateway/overview` for a user with no scopes, on a
   short window. Sven accepted this rare case. `main` gets no new tab stop.

## Tests

### Package unit tests (jsdom, `paigasus-app-shell-ts:test`)

jsdom has no layout, but it stores `scrollTop` and `scrollLeft` as plain values.

- The class contract: the outer wrapper, the row, the sidebar wrapper and `main`.
- The reset: set `main.scrollTop` and `scrollLeft` to 500, change the mocked pathname, re-render,
  and read 0. A re-render with the same pathname does not reset.
- The hash exception: `history.pushState` to `/b#x` with an element `id="x"` keeps the offset.
  A hash that names no element resets.
- Focus: with focus on `body`, a pathname change focuses `main`. With focus on a sidebar link, it
  does not move.
- Back and forward: scroll `main` on `/a`, change to `/b` (reset to 0), then dispatch `popstate`
  and change back to `/a`. The stored offset returns. A new forward navigation to `/a` with no
  `popstate` resets to 0.
- `tests/shell/sidebar.test.tsx:64` asserts that `className` is exactly `'hidden'`. Change it if
  the new classes reach that element.

### Browser test (the package fixture, `paigasus-app-shell-ts:test-e2e`)

Changed from the first draft (gateway-console). The gateway nav has one entry, so goal 4 and the
border cannot be shown there. That task also runs a `two-zone` project that needs Redis and an
uncached Rust build. The package fixture needs no Docker and no auth stack.

- Give the fixture a Tailwind build: a `postcss.config.mjs`, and a CSS file with
  `@import 'tailwindcss'` and `@source` on the package `src`. Add `tailwindcss` and
  `@tailwindcss/postcss` (`catalog:`) to the package devDependencies, and add the new files to the
  `test-e2e` inputs. The builder must confirm that `ci/tailwind-source/run.mjs` (sentinel C) is
  not affected: it reads the iam-console build only.
- Add a tall page with a link to a second tall page, and a variant of the nav with about 40
  entries.
- Every row waits for hydration. A row that navigates sets a `window` marker before the click and
  asserts that it is still there after the click. This proves a soft navigation.
- Goal 1: a `page.mouse.wheel` over `main` past its end. `window.scrollY` stays 0, and
  `document.documentElement.scrollHeight` equals `innerHeight`.
- Goal 2: the header bounding box does not change after the wheel.
- Goal 3: `main.scrollTop` is more than 0 after the wheel.
- Goal 4: with the long nav, a wheel over the sidebar changes the sidebar wrapper `scrollTop` and
  does not change `main.scrollTop`.
- The border: with the long nav, the `nav` `offsetHeight` equals the wrapper `scrollHeight`. With
  a short nav, it equals the wrapper `clientHeight`.
- Goal 5: on a narrow viewport, the open overlay top equals the header bottom, and the overlay
  covers `main`.
- Goal 6, small offset: measure the header height. Scroll `main` by a value from 1 px to less than
  the header height. Navigate to a page that is taller than `main`. `main.scrollTop` is 0. With the
  effect deleted, this row must fail. The builder runs that check once and records the result.
- Goal 6, large offset: the same with an offset of more than the header height.
- Keyboard: after the skip link, ArrowDown scrolls `main`.
- Back: scroll `main` on the first tall page, navigate to the second page, then `page.goBack()`.
  The window marker is still there, and `main.scrollTop` equals the offset from before.
- axe in the browser on the tall page, which has links. The rare case in "Decisions made at
  GATE 1", item 2, is not tested.

## Left to the builder

- The method for the full-height sidebar border.
- How the fixture switches between the short nav and the long nav.
