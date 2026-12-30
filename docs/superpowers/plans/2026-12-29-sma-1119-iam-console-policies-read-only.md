# IAM console policies pages, read-only (SMA-1119) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Root sees each custom and each system policy, and reads its text safely.

**Architecture:** Two read-only server pages, `/iam/policies` and `/iam/policies/detail?id=…`. Both use the gate and
the bounded read of SMA-1117. The id is in the query, because IAM puts no limit on its characters.

**Tech Stack:** Next 16 (App Router), React 19, TypeScript, `@paigasus/ui`, `@paigasus/app-shell`, vitest, Playwright.

**Spec:** `docs/superpowers/specs/2026-12-29-iam-console-access-pages-design.md`, section 3 without "Create and edit",
"Known hazards" and "Confirm"; the point "Text from other people" of section 9.

**Depends on:** SMA-1117 in `main`. Do not start before. This plan uses exactly these parts of it:

| Part of SMA-1117 | Use here |
|---|---|
| Menu group "Access" and the field `accessAllowed` in `lib/nav.ts` | The entry "Policies" uses the same answer. The layout does not change |
| `accessGate`, `readPolicies`, `PolicyDoc` in `app/(console)/_access/load.ts` | The gate and the read of both pages |
| `AccessDegraded` in `app/(console)/_access/degraded.tsx` | The degraded view |
| `isKnownRole` in `app/(console)/roles/role-catalog.ts` | The link to the role page and the badge "Not known to this console" |
| `WORLD_POLICIES`, the default handler `authz.listPolicies`, `tests/support/axe.ts` | The tests |
| The row list R1 to R29 in `tests/unit/e2e-rows.test.ts` | This plan has R32 and R33 |

**Runs beside:** SMA-1118. Shared risk: `tests/unit/e2e-rows.test.ts` and `README.md`. SMA-1118 has R30 and R31. The row
list has no gap, so the second of the two to merge corrects the length. If SMA-1118 is not in `main` at Task 4, use
R30 and R31 here, and SMA-1118 takes the next two numbers.

## Global Constraints

- Write only the key SMA-1119 in commit messages and in the pull request. Do not write the key of the parent issue.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`. Commit messages are `feat(ts): …`, each line
  100 characters or less, with the attribution trailer of your session.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- UI text is in Simplified Technical English. Copy the quoted texts exactly.
- No `loading.tsx`, no Suspense boundary, no `generateMetadata`, no Server Action, no write call.
- No button for create, edit or delete, also not a disabled one. No text says that this page can change a policy. The
  sentence about an old IAM version comes with the forms, in a later issue.
- A policy text and a description are untrusted. They are text children. No `dangerouslySetInnerHTML`.
- One call of `ListPolicies` for one page of 200 rows, and no other call of the page.
- No `--no-verify`, no amend followed by reset, no host software.

## Review Focus

1. A bidi control character in a policy text or in a description must be visible. Task 2.
2. An id with `/`, `?`, `%`, a space or a non-ASCII letter: the link opens the correct policy. Tasks 2 and 3.
3. A custom policy whose id is the key of a role gets no role link. Task 3.
4. A user who is not Root gets HTTP 403 on both pages. Task 4.

(All paths are relative to `ts/apps/iam-console/`.)

---

### Task 1: The menu entry

**Files:**
- Modify: `lib/nav.ts`
- Test: `tests/unit/nav.test.ts`

**Interfaces:**
- Consumes: `accessAllowed` of `buildNavEntries` (SMA-1117).
- Produces: the entry `{ label: 'Policies', href: '/iam/policies', group: 'Access' }`, directly after "Roles", with the
  same state.

- [ ] **Step 1: Write the failing test.** In the test of SMA-1117 with the four entries, add
  `['Policies', '/iam/policies', 'Access']` after Roles. In its second test, make the three assertions for
  "Policies" too.
- [ ] **Step 2: Run it.** `pnpm -C ts/apps/iam-console exec vitest run tests/unit/nav.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.** One `if (input.accessAllowed)` block adds both entries.
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): add the Policies entry to the IAM console menu (SMA-1119)`

---

### Task 2: The policies list and the safe text

**Files:**
- Create: `app/(console)/policies/page.tsx`, `app/(console)/policies/model.ts`,
  `app/(console)/policies/policies-table.tsx`, `app/(console)/policies/marked-text.tsx`
- Test: `tests/unit/policies-model.test.ts`, `tests/unit/policies-pages.test.tsx`

**Interfaces:**
- Consumes: Task 1; `accessGate`, `readPolicies`, `PolicyDoc`, `AccessDegraded`, `isKnownRole` (SMA-1117);
  `useTableView`, `SortableTableHead`, `TableFilter`.
- Produces:

```ts
// model.ts, client-safe (`import type` for PolicyDoc)
export type PolicyRow = { readonly id: string; readonly kind: string; readonly description: string; readonly known: boolean };
/** Custom and system policies, each by id. `known` is true for a custom policy. */
export function splitPolicies(policies: readonly PolicyDoc[]): { readonly custom: readonly PolicyRow[]; readonly system: readonly PolicyRow[] };
export function kindLabel(kind: string): string; // 'static' → 'Static', 'template' → 'Template', other → as it is
export function policyHref(id: string): string; // `/iam/policies/detail?id=${encodeURIComponent(id)}`
export type TextPart = { readonly text: string; readonly mark: string | null };
/** Each hidden character is its own part, with a mark such as "U+202E". */
export function markHidden(text: string): readonly TextPart[];
// marked-text.tsx, no directive
export function MarkedText(props: { readonly text: string }): ReactElement; // <bdi dir="ltr">, each mark is a <mark>
// policies-table.tsx, 'use client'
export function PoliciesTable(props: { readonly rows: readonly PolicyRow[]; readonly filterLabel: string }): ReactElement;
```

- A system policy is known when `isKnownRole(id)` is true or the id is `forbid-archived-writes`.
- Hidden characters: U+0000 to U+0008, U+000B, U+000C, U+000E to U+001F, U+007F to U+009F, U+061C, U+200B to U+200F,
  U+2028 to U+202E, U+2060 to U+2069, U+FEFF, and a CR that has no LF after it.

- [ ] **Step 1: Write the failing tests**

```ts
// policies-model.test.ts
it('marks characters that hide text, and keeps the others', () => {
  expect(markHidden('a\u202Eb')).toEqual([{ text: 'a', mark: null }, { text: '\u202E', mark: 'U+202E' }, { text: 'b', mark: null }]);
  expect(markHidden('permit(\r\n\tprincipal);')).toEqual([{ text: 'permit(\r\n\tprincipal);', mark: null }]);
  expect(markHidden('a\rb').map((part) => part.mark)).toEqual([null, 'U+000D', null]);
  expect(markHidden('\uFEFF').map((part) => part.mark)).toEqual(['U+FEFF']);
  expect(markHidden('')).toEqual([]);
});
it('makes a link that keeps each id', () => {
  for (const id of ['a/b', 'a?b=c&d', '100%', 'ä b', '#x']) {
    expect(new URL(policyHref(id), 'https://console.example').searchParams.get('id')).toBe(id);
  }
});
it('splits, sorts and marks an unknown system policy', () => {
  const doc = (id: string, system: boolean): PolicyDoc => ({ id, kind: 'static', source: 'x', description: '', system });
  const { custom, system } = splitPolicies([doc('z', false), doc('org_admin', true), doc('a', false), doc('forbid-archived-writes', true), doc('gone', true)]);
  expect(custom.map((row) => row.id)).toEqual(['a', 'z']);
  expect(system.map((row) => [row.id, row.known])).toEqual([['forbid-archived-writes', true], ['gone', false], ['org_admin', true]]);
});
```

  Page tests, with the mocks of `tests/unit/roles-pages.test.tsx`:

  | Case | Expected |
  |---|---|
  | Both kinds | `h1` "Policies". Region "Custom policies" with "These policies change access on the whole platform." Region "System policies" with "Paigasus maintains these policies. You cannot change them." Columns Id, Kind, Description |
  | Always | "Tool policies control the tools of agents and models. They are separate." No button outside the table heads |
  | No custom policy | `EmptyState` "No custom policies" |
  | Unknown system policy | Badge "Not known to this console" |
  | More than 1000 rows | "The list shows the first 1000 policies." |
  | No capability, degraded IAM, denial | 404, `policies-degraded`, `forbidden()`. The first two make no call |

- [ ] **Step 2: Run them.** Expected: fail.
- [ ] **Step 3: Implement.** `metadata.title` is `'Policies'`. The id is a `ZoneLink` with `prefetch={false}`. An empty
  description shows `—`. Id and description use `MarkedText`. The visible text of a mark is its code, for example
  `U+202E`, and the character itself is not in the document.
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): list the custom and the system policies (SMA-1119)`

---

### Task 3: The policy page

**Files:**
- Create: `app/(console)/policies/detail/page.tsx`
- Modify: `app/(console)/roles/[role]/page.tsx`
- Test: `tests/unit/policies-pages.test.tsx`, `tests/unit/roles-pages.test.tsx`

**Interfaces:**
- Consumes: `MarkedText`, `kindLabel`, `policyHref` (Task 2), the helpers of SMA-1117.
- Produces: the route `/iam/policies/detail?id=<id>`, with the regions "Details" and "Policy text". A later issue adds
  "Edit" and "Delete" to the `actions` of its `PageHeader`.

- [ ] **Step 1: Write the failing tests**

  | Case | Expected |
  |---|---|
  | `?id=disable-identity-link-writes` | `h1` is the id. Badge "Custom". Kind "Static". The text in a `<pre>` with `tabindex="0"`, `role="region"`, the name "Text of the policy" and `dir="ltr"` |
  | `?id=org_admin` | Badge "System". The link "Role: Org admin" to `/iam/roles/org_admin` |
  | `?id=forbid-archived-writes` | Badge "System". No role link |
  | A custom policy with the id `org_admin` | Badge "Custom". No role link |
  | A text with `<script>` and U+202E | The text shows `<script>` as text, and one `mark` "U+202E". No `script` element |
  | No `id`, an empty `id`, two `id` values | `notFound()`, and no IAM call |
  | An unknown id | `notFound()` |
  | An unknown id in a cut list | `h1` "Policy" and "IAM has more than 1000 policies. This page cannot find the policy." No 404, because the policy can exist |
  | The role page | "A custom policy can permit or forbid more. See Policies." The word "Policies" links to `/iam/policies` |

- [ ] **Step 2: Run them.** Expected: fail.
- [ ] **Step 3: Implement.** `metadata.title` is `'Policy'`. Crumbs: `Policies` with a link, then the id. The page shows no
  date and no author, because IAM sends none.
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): show the text of one policy (SMA-1119)`

---

### Task 4: The e2e rows, the documents and the full check

**Files:**
- Create: `tests/e2e/policies.spec.ts`
- Modify: `tests/unit/e2e-rows.test.ts`, `tests/unit/policies-pages.test.tsx`, `tests/unit/titles.test.ts`, `README.md`

**Interfaces:**
- Consumes: `WORLD_POLICIES`, `ALL_ACTIONS`, `expectNoAxeViolations`.
- Produces: the rows R32 and R33.

- [ ] **Step 1: Merge `main`** (`chore(repo): merge main`). Read the last row number in `e2e-rows.test.ts`.
- [ ] **Step 2: Write the rows**

```ts
test('R32: Root opens a custom policy from the menu and reads its text (SMA-1119)', async ({ page, harness }) => {
  await signIn(page, harness);
  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Policies', exact: true }).click();
  await page.waitForURL((url) => url.pathname === '/iam/policies');
  await page.getByRole('region', { name: 'Custom policies' }).getByRole('link', { name: 'disable-identity-link-writes' }).click();
  await page.waitForURL((url) => url.pathname === '/iam/policies/detail');
  await expect(page.locator('h1')).toHaveText('disable-identity-link-writes');
  await expect(page.getByRole('region', { name: 'Text of the policy' })).toContainText('forbid(');
});

test('R33: the policies pages answer 403 to a user who is not Root, and 404 for an unknown id or no capability (SMA-1119)', async ({ page, harness }) => {
  await signIn(page, harness);
  expect((await page.goto(harness.url('/iam/policies/detail?id=nobody')))?.status()).toBe(404);
  harness.useWorld({
    allow: ALL_ACTIONS.filter((action) => action !== 'ListPolicies'),
    overrides: { 'authz.listPolicies': () => { throw denial(); } },
  });
  for (const path of ['/iam/policies', '/iam/policies/detail?id=org_admin']) {
    expect((await page.goto(harness.url(path)))?.status()).toBe(403);
    await expect(page.getByTestId('forbidden-view')).toBeVisible();
  }
  await expect(page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Policies', exact: true })).toHaveCount(0);
  harness.useWorld({ descriptor: { service: 'iam', version: '0.0.0-e2e', capabilities: ['iam.audit'] } });
  expect((await page.goto(harness.url('/iam/policies')))?.status()).toBe(404);
});
```

- [ ] **Step 3: Registry, titles, axe, README.** Correct the length, the comment and the `describe` text of
  `e2e-rows.test.ts`. Add `'(console)/policies/page.tsx': 'Policies'` and `'(console)/policies/detail/page.tsx': 'Policy'`
  to `titles.test.ts`. Add one axe case for each page. In the README, correct the last row number, and add both paths to
  "Screens": "Root only. Read-only. Needs `iam.authz.cedar`."
- [ ] **Step 4: Run the full check**

```bash
pnpm -C ts/apps/iam-console exec vitest run
pnpm -C ts/apps/iam-console exec tsc --noEmit
TSESTREE_SINGLE_RUN=false pnpm -C ts/apps/iam-console exec eslint .
pnpm -C ts exec prettier --check $(git diff --name-only origin/main --relative=ts -- ts)
```

  For the e2e tier use `moon run iam-console-ts:test-e2e`. On the development Mac it can need a temporary Playwright
  configuration. Do not commit that file. If the tier does not run, write so in the pull request; CI gives the
  verdict.
- [ ] **Step 5: Commit.** `feat(ts): add the e2e rows of the policies pages (SMA-1119)`
