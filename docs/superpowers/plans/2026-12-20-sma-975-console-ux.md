# SMA-975 Console UX Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Keep the selected organization across the three consoles, make the breadcrumb compact, and give cards a visible background.

**Architecture:** `@paigasus/ui` gets a `card` colour token. `@paigasus/app-shell` gets a `ConsolePage` frame, a cookie parser and a `useOrgSelection` hook. The three console apps consume them; each server layout reads the cookie and passes it down.

**Tech Stack:** Next 16 (App Router), React 19, Tailwind v4, vitest, Playwright, Moon.

**Spec:** `docs/superpowers/specs/2026-12-20-sma-975-console-ux-design.md`

## Global Constraints

- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- In `packages/*/src`: extensionless relative imports. In app-shell, a `.tsx` file has `'use client'` and a `.ts` file never has it (`tests/structure/source-shape.test.ts`).
- Cookie: name `__Host-pgs_org`, lower-case UUID, `Path=/; Secure; SameSite=Lax; Max-Age=31536000`.
- Light card `oklch(0.985 0.001 286.4)`; dark card `oklch(0.21 0.006 285.9)`.
- Breadcrumb: `text-xs`, not muted. 12px above and below (`pt-3`, `gap-3`).
- Never write a Tailwind source-probe literal in a file under `ts/`.
- Commits: `feat(ts): … (SMA-975)`. Run commands from the worktree root with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.

## Review Focus

1. Cookie with a value that is not a UUID → it is ignored, nothing throws (Task 3).
2. Cookie for an organization of another user, or an archived one → "none selected", start-page links (Task 3).
3. Client navigation from `/orgs/A` to `/users` with no page load → the header still shows A (Task 3).
4. Upper-case organization in the URL → the cookie and the links hold lower case (Task 3).
5. A console with a custom base path in the zone map → the link uses that base path (Task 4).

---

### Task 1: The card colour

**Files:**
- Modify: `ts/packages/paigasus-ui/src/styles/tokens.css`, `ts/packages/paigasus-ui/src/components/card.tsx`, `ts/packages/paigasus-ui/src/components/settings-list.tsx`
- Modify: `ts/apps/iam-console/app/(console)/dead-letters/bulk-replay-form.tsx:92`, `ts/apps/gateway-console/app/_components/token-panel.tsx:75`
- Test: `ts/packages/paigasus-ui/tests/card.test.tsx`, `ts/packages/paigasus-ui/tests/settings-list.test.tsx`, create `ts/packages/paigasus-ui/tests/tokens.test.ts`

**Interfaces:**
- Produces: Tailwind classes `bg-card`, `text-card-foreground`.

- [ ] **Step 1: Write the failing tests.** In `card.test.tsx` and `settings-list.test.tsx`: the root has class `bg-card` and does not have `bg-background`. In `tokens.test.ts` (read `tokens.css` as text):

```ts
it('defines the card surface once per theme block', () => {
  const values = [...css.matchAll(/--pgs-card: ([^;]+);/g)].map((m) => m[1]);
  // light, system dark, explicit dark
  expect(values).toEqual(['oklch(0.985 0.001 286.4)', 'oklch(0.21 0.006 285.9)', 'oklch(0.21 0.006 285.9)']);
  expect(css).toContain('--color-card: var(--pgs-card);');
  expect(css).toContain('--color-card-foreground: var(--pgs-card-foreground);');
});
```

- [ ] **Step 2: Run** `pnpm -C ts/packages/paigasus-ui exec vitest run`. Expected: the new assertions fail.
- [ ] **Step 3: Implement.** Add the two `@theme` lines. Add `--pgs-card` and `--pgs-card-foreground` to all three blocks; the foreground equals `--pgs-foreground` of the same block. `Card`: `bg-background text-foreground` → `bg-card text-card-foreground`. Add `bg-card` to the `SettingsList` `<ul>`, the bulk replay `<section>` and the token panel `<div>`.
- [ ] **Step 4: Run** the command of step 2. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): give cards their own surface colour (SMA-975)`.

### Task 2: The compact breadcrumb and `ConsolePage`

**Files:**
- Create: `ts/packages/paigasus-app-shell/src/shell/console-page.tsx`
- Modify: `ts/packages/paigasus-app-shell/src/shell/breadcrumbs.tsx`, `ts/packages/paigasus-app-shell/src/index.ts`, `ts/packages/paigasus-app-shell/README.md`
- Modify: every file that `git grep -l "<Breadcrumbs" -- ts/apps` lists outside `tests/`
- Test: create `ts/packages/paigasus-app-shell/tests/shell/console-page.test.tsx`; modify `tests/shell/breadcrumbs.test.tsx`, `tests/structure/public-surface.test.tsx`

**Interfaces:**
- Produces:

```ts
export type ConsolePageProps = {
  readonly crumbs: readonly Crumb[];
  /** Replaces the default gap-8 between the sections, for example "gap-6". */
  readonly className?: string;
  readonly 'data-testid'?: string;
  readonly children: ReactNode;
};
export function ConsolePage(props: ConsolePageProps): ReactElement;
```

- [ ] **Step 1: Write the failing tests.** Breadcrumbs: the `<ol>` has `text-xs`, and neither it nor the current crumb has `text-muted-foreground` (the separator keeps it). ConsolePage: the outer element has `gap-3 px-6 pt-3 pb-6` and the test id; its first child is the `Breadcrumb` navigation; its second child holds the children with `gap-8`; with `className="gap-6"` that element has `gap-6` and not `gap-8`. Add `'ConsolePage'` to the list in `public-surface.test.tsx`.
- [ ] **Step 2: Run** `pnpm -C ts/packages/paigasus-app-shell exec vitest run`. Expected: FAIL.
- [ ] **Step 3: Implement** the component with `cn` from `@paigasus/ui`, change `text-sm` to `text-xs` in Breadcrumbs, and export `ConsolePage` with its props type.
- [ ] **Step 4: Migrate each page.** `<div className="flex flex-col gap-N p-N" data-testid=X><Breadcrumbs items={I} />…</div>` becomes `<ConsolePage crumbs={I} className="gap-N" data-testid=X>…</ConsolePage>`. Leave out `className` for `gap-8`. Afterwards `git grep "<Breadcrumbs" -- 'ts/apps/**/app/**'` prints nothing. Pages with no breadcrumb do not change.
- [ ] **Step 5: Run** the vitest suites of app-shell and the three apps (`pnpm -C ts/apps/<app> exec vitest run`) and `moon run iam-console-ts:typecheck gateway-console-ts:typecheck agents-console-ts:typecheck`. Expected: PASS. A page test that searches the element tree for `Breadcrumbs` must now read the `crumbs` prop of `ConsolePage`; keep what it asserts.
- [ ] **Step 6: Commit** `feat(ts): make the console breadcrumb compact (SMA-975)`.

### Task 3: The organization memory in app-shell

**Files:**
- Create: `ts/packages/paigasus-app-shell/src/shell/org-cookie.ts`, `ts/packages/paigasus-app-shell/src/shell/use-org-selection.tsx` (a hook; `.tsx` because it needs `'use client'`)
- Modify: `ts/packages/paigasus-app-shell/src/nav/rows.ts` (`NavEntry`), `src/index.ts`, `README.md`, `tests/support/next-navigation-double.ts` (add `useParams` and `setParams`)
- Test: create `tests/shell/org-cookie.test.ts`, `tests/shell/use-org-selection.test.tsx`; modify `tests/structure/public-surface.test.tsx`

**Interfaces:**
- Produces:

```ts
// org-cookie.ts, callable on the server
export const ORG_COOKIE = '__Host-pgs_org';
export function parseOrgCookie(value: string | undefined): string | null; // lower-case UUID or null
export function serializeOrgCookie(orgId: string): string;                 // the document.cookie string

// rows.ts, new optional field of NavEntry
/** Console switcher only: the full path that an organization id is added to, e.g. "/gateway/orgs". */
readonly orgsPath?: string;

// use-org-selection.tsx
export function useOrgSelection(input: {
  readonly orgIds: readonly string[];
  readonly remembered: string | null;
  readonly consoles: readonly NavEntry[];
}): { readonly currentId: string | null; readonly consoles: readonly NavEntry[] };
```

- [ ] **Step 1: Write the failing tests.** `A` and `B` are lower-case UUIDs; `orgIds: [A, B]`; the zone is `iam`; the consoles are IAM (`/iam/orgs`, `orgsPath: '/iam/orgs'`) and AI Gateway (`/gateway/`, `orgsPath: '/gateway/orgs'`).

| Test | Input | Expected |
|---|---|---|
| parse | `A`, upper-case `A`, `undefined`, `''`, `'x; Path=/'` | `A`, `A`, null, null, null |
| serialize | `A` | `` `__Host-pgs_org=${A}; Path=/; Secure; SameSite=Lax; Max-Age=31536000` `` |
| URL wins | params `{org: B}`, remembered `A` | currentId `B`, gateway href `/gateway/orgs/B`, cookie written with `B` |
| upper case | params `{org: B.toUpperCase()}` | currentId `B`, cookie written with lower-case `B` |
| memory | params `{}`, remembered `A` | currentId `A`, gateway href `/gateway/orgs/A`, no cookie write |
| own entry | the memory case | IAM href stays `/iam/orgs` |
| not in the list | params `{}`, remembered = another UUID | currentId null, hrefs unchanged |
| unknown URL organization | params `{org: other}`, remembered `A` | currentId null, hrefs unchanged, no cookie write |
| empty list | `orgIds: []`, remembered `A` | currentId null, no cookie write |
| client navigation | render with `{org: B}`, then rerender with `{}` and remembered still `A` | currentId `B` |
| no `orgsPath` | a console entry without it | href unchanged |

Spy on writes with `vi.spyOn(document, 'cookie', 'set')`: jsdom on http drops a `Secure` cookie.

- [ ] **Step 2: Run** `pnpm -C ts/packages/paigasus-app-shell exec vitest run`. Expected: FAIL.
- [ ] **Step 3: Implement.** Keep the last organization in `useState(remembered)` and update it during render when the URL organization is in the list and differs (a layout keeps its state across client navigations). Write the cookie in `useEffect` on a change of the URL organization. `currentId` = the URL organization if the URL has one and it is in the list, null if the URL has one and it is not, else the stored one if it is in the list. Export `ORG_COOKIE`, `parseOrgCookie` and `useOrgSelection` from `index.ts`; add them to the public-surface list.
- [ ] **Step 4: Run** the command of step 2. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): remember the last organization in the app shell (SMA-975)`.

### Task 4: Wire the three consoles

**Files (for each of `iam-console`, `gateway-console`, `agents-console`):**
- Modify: `ts/apps/<app>/app/(console)/layout.tsx`, `app/_components/org-switcher.tsx`, `lib/nav.ts`
- Test: `tests/unit/org-switcher.test.tsx`, `tests/unit/nav.test.ts`, `tests/unit/agents-zone-absent.test.ts` where present
- Modify: `ts/apps/iam-console/tests/unit/switcher-orgs.test.ts`
- Modify: `ts/apps/gateway-console/tests/e2e/two-zone-session.spec.ts`, `two-zone-runtime.spec.ts`

**Interfaces:**
- Consumes: Task 3.
- Produces: `OrgSwitcherShell` gets the prop `rememberedOrg: string | null`.

- [ ] **Step 1: Write the failing unit tests.**
  - `nav.test.ts`: each entry of `buildConsoleEntries` has `orgsPath` equal to `<its base path>/orgs`, also with the custom base paths that the tests already use (`/ai`, `/models`, `/identity`).
  - `org-switcher.test.tsx`: with `params {}` and `rememberedOrg={ACME}` the text contains `Organization: Acme`; with `rememberedOrg={null}` it contains `Organization: none selected`.
  - `switcher-orgs.test.ts`: the layout source matches `/rememberedOrg=\{parseOrgCookie\(/`. Add the same source assertion for the other two layouts, in a new `tests/unit/layout-org-cookie.test.ts` in each app.
- [ ] **Step 2: Run** `pnpm -C ts/apps/<app> exec vitest run` for each app. Expected: FAIL.
- [ ] **Step 3: Implement.** Layout: `rememberedOrg={parseOrgCookie((await cookies()).get(ORG_COOKIE)?.value)}`. Shell: take `currentId` and `consoles` from `useOrgSelection`, delete `currentOrgId` and its test (Task 3 covers it), and correct the header comment that says that nothing stores the selection. Nav: add `orgsPath`.
- [ ] **Step 4: Run** the command of step 2 and the three typechecks. Expected: PASS.
- [ ] **Step 5: Change the two e2e tests.** Both open `/gateway/orgs/<ORG_ID>` before the switch, so IAM now opens at `/iam/orgs/<ORG_ID>`. In `two-zone-session.spec.ts`, expect that path in `waitForURL` and as the one document request. Also expect the IAM header button `Organization: <name>`, then open `/iam/orgs` and expect the same button. This proves the cookie in a real browser. In `two-zone-runtime.spec.ts`, expect the same path, and an element of the organization page in place of the "Your organizations" region. If the fake IAM does not list `ORG_ID` in the scopes of the user, add it there.
- [ ] **Step 6: Run** `moon run gateway-console-ts:test-e2e iam-console-ts:test-e2e agents-console-ts:test-e2e`. Expected: PASS. The cluster tests under `iam-console/tests/cluster` need no change: no cross-zone click there follows a visit to an organization. Confirm this with `git grep -n "Switch console" -- ts/apps/iam-console/tests/cluster`.
- [ ] **Step 7: Commit** `feat(ts): keep the organization when the user switches consoles (SMA-975)`.

### Task 5: Check the result

- [ ] **Step 1: Look at it.** Take Playwright screenshots of `/iam/orgs` and one organization page from the e2e harness, in dark and light mode. Check: the cards differ from the page in both modes, the breadcrumb is 12px with about 12px above and below, and its text is not muted.
- [ ] **Step 2: Run** `moon run ts:fmt ts:lint`. Expected: PASS.
- [ ] **Step 3: Run** the full gate command between the `ci-targets` markers in the root `CLAUDE.md`. Read a local failure against the bash notes in that file before you call it a finding.
- [ ] **Step 4:** Report. Push and open the PR only after Sven agrees.
