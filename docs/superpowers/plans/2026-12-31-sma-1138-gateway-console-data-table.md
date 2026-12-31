# The gateway-console tables on the DataTable layer, and the end of the old table tools (SMA-1138) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Move the 7 tables of `ts/apps/gateway-console` to `DataTable`, remove the old table tools, and add a lint rule that keeps the `Table` primitives out of `ts/apps/**`.

**Architecture:** Each table gets a `'use client'` file with one module-level `defineDataTable` constant. The client parents of today stay the owners of the state. They pass callbacks and plain values through `context`. The five model and people tables use the complete mode. The two service-account tables use the server mode.

**Tech Stack:** TypeScript, React 19, Next.js 16 App Router, `@paigasus/ui/data-table`, vitest with jsdom, Playwright, ESLint flat config, Moon.

**Spec:** `docs/superpowers/specs/2026-12-31-sma-1138-gateway-console-data-table-design.md`. "Section N" below means section N of its "Design" part.

**Short names:** `$W` = `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-1138-gateway-data-table`, `GW` = `ts/apps/gateway-console`, `C` = `GW/app/_components`, `P` = `GW/app/(console)`, `T` = `GW/tests/unit`, `AG` = `ts/apps/agents-console`, `IAM` = `ts/apps/iam-console`, `UI` = `ts/packages/paigasus-ui`, `CFG` = `ts/packages/paigasus-next-config`. Quote a path with `(console)` in the shell.

## Global Constraints

- Work only in `$W`. No new dependency. `ts/pnpm-lock.yaml` and each `package.json` do not change.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- React and Next code is functional style. A definition file is a `'use client'` module with one runtime export. It imports no Server Action. From a `server-only` module it takes only a clause-level `import type { … }`.
- The API of `UI/src/data-table/` does not change. The runtime exports of its `index.ts` stay `DataTable` and `defineDataTable`. The only edits of the layer are those of Task 7. **If a table needs a change of the layer, stop and report BLOCKED.**
- Do not weaken or delete a test to make it pass. The only exceptions are the tests that the spec names and that a task below names. If a different test fails, find the cause.
- Each cell keeps its content, its elements and its class names, unless a step says something else. Each test id stays.
- Relative imports have no file extension.
- An optional callback in a context type has the form `readonly controls: ((row: KeyRow) => ReactNode) | undefined`, because the workspace sets `exactOptionalPropertyTypes`.
- README, runbook and code comments are in ASD-STE100: short sentences, active voice, simple tenses, no idiom.
- Commits: conventional, with a workspace scope. Body lines have at most 100 characters. Each message ends with a `Co-Authored-By:` line that names the model that did the work. No `--no-verify`, no amend, no push, no `git stash`. Do not restore a file with `git checkout --`.
- Install no host software. Do not read a `.env*` file. Do not run the e2e suite of `AG`: it writes to one fixed temporary folder that a different session can use.
- Before any `moon` or `pnpm` command: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- **One unit test file:** `cd $W/<project dir> && pnpm exec vitest run tests/unit/<file>`. For `UI` and `CFG` the path starts at `tests/`. `pnpm --filter <pkg> test` runs nothing and exits 0. Do not use it.
- **The full check of a task**, from `$W`: `moon run <project>:typecheck <project>:test ts:lint ts:fmt`, with the project ids `gateway-console-ts`, `agents-console-ts`, `paigasus-ui-ts` and `paigasus-next-config-ts`. Expected: exit 0. If `ts:fmt` fails, run `pnpm -C ts exec prettier --write <files relative to ts/>` and check again.
- **The e2e tier** (`moon run gateway-console-ts:test-e2e`) needs Docker. It runs only in Tasks 6 and 10. One spec runs with `cd $W/ts/apps/gateway-console && pnpm exec playwright test tests/e2e/<file>`, after `moon run gateway-console-ts:build` from `$W`.
- **Before each commit:** read `git status --short` and stage the files of the task by name. Do not use `git add -A`. The spec file can show as modified. It belongs to the coordinator, so do not stage it. A `moon` run can delete a generated file below `ts/packages/paigasus-proto/src/generated/`. Run the Moon task again and do not commit the deletion.
- A negative control is an edit that you make one time to see a test fail. Put the line back by hand. Do not commit it. Write the failure text in the task report.

## Review Focus

1. **More than 50 rows.** The layer cuts a complete table into pages of 50 when no `pageSize` is set. A person with 60 models expects all 60 rows, and a sort must not move an open record off the page. Tests in Tasks 1, 2 and 4.
2. **A person groups the models while a grants panel is open.** The focus must stay on the group control, and "Close" must put the focus on "Grants". Tests in Task 2.
3. **A cut people list.** A sort, a filter or a group of a partial list gives a wrong answer, so no control shows. All loaded rows still show. Test in Task 4.
4. **A service account with no id, while no account is selected.** `null === null` must not mark the row as selected. The row has no "Select" link. Test in Task 5.
5. **A control during a write.** "Revoke" of a person and of an API key stays disabled while an action runs, so a second click starts nothing. A stale context value in a cell would break this. Tests in Tasks 4 and 5.

## File Structure

```
C/model-table-text.ts             new: the shared text helpers of the model tables, no directive
C/model-key-table.tsx             new: modelKeyTable
C/model-table.tsx                 new: modelTable
C/granted-model-table.tsx         new: grantedModelTable
C/available-model-table.tsx       new: availableModelTable
C/people-holder-table.tsx         new: peopleHolderTable
C/service-account-table.tsx       new: serviceAccountTable
C/api-key-table.tsx               new: apiKeyTable, and the private RevokeKeyButton
C/model-sections.tsx              the four sections, on DataTable
C/{grant-panel,model-panel}.tsx   the two focus repairs
C/{people-model-access-section,service-account-section,service-account-panel}.tsx   render DataTable
P/models/copy.ts, P/people-model-access/view.ts                                     lose `noMatch`
GW/tests/e2e/tables.spec.ts, T/client-action-imports.test.ts                        new guards
UI/src/data-table/sortable-head.tsx                 moved from UI/src/components/sortable-table-head.tsx
UI/tests/data-table/sortable-head.test.tsx          new
CFG/src/eslint.mjs                                  the rule no-table-primitive-import
CFG/tests/no-table-primitive-import.test.ts         new
```

Tasks 2 and 3 need Task 1. Tasks 4 and 5 are independent. Tasks 7 and 8 need Tasks 1 to 5, because the removal and the rule fail while a gateway file uses the old parts. Task 9 is independent.

---

### Task 1: The vendor keys table, which proves the layer

**Files:**
- Create: `C/model-table-text.ts`, `C/model-key-table.tsx`
- Modify: `C/model-sections.tsx`
- Test: `T/model-sections.test.tsx`

**Interfaces:**
- Consumes: `KeyRow`, `ModelRowView`, `ProviderName`, `PROVIDER_LABEL`, `priceText` of `P/models/view`; `MODELS_COPY` of `P/models/copy`.
- Produces: `model-table-text.ts` with `count(value: number): string`, `plural(value: number, word: string): string`, `providerText(provider: ProviderName | null): string`, `statusText(active: boolean): string`, `priceLine(prices: ModelRowView['prices']): string`. They move from `model-sections.tsx` with no change.
- Produces: `modelKeyTable`, a `defineDataTable<KeyRow, ModelKeyContext>`, and `export type ModelKeyContext = { readonly showUsedBy: boolean; readonly controls: ((row: KeyRow) => ReactNode) | undefined }`.
- `KeysSection` keeps its props, so `block.tsx` and `KeyPanel` do not change.

- [ ] **Step 1: Write the new tests in `model-sections.test.tsx`,** in a new `describe('the vendor keys table')`. `KEY` is the row of the file.
  - `it('has the name of its card')`: `getByRole('table', { name: 'Vendor keys' })` exists.
  - `it('gives a detail row only to a key with a base URL or with controls')`: two keys, one with `baseUrl: 'https://vendor.example.com'`, no `controls`. The `model-key-row` elements are two `TBODY`. The first has 2 `tr`, the second has 1. The base URL element has the class `break-all`.
  - `it('spans the detail area over the visible columns')`: one key with a base URL. The `colSpan` of the detail `td` is 5 with `showUsedBy` and 4 with `showUsedBy={false}`, and the column "Used by" is absent in the second case.
  - `it('sorts by the number of models, not by the text')`: keys with 10, 2 and 1 entries in `usedBy`. One click on "Used by" gives the order 1, 2, 10. The column "Key" has no button.
  - `it('groups the keys by provider and by status')`: two providers. `getByLabelText('Group keys by')` has the options "No grouping", "Provider" and "Status". After a choice of "Provider", a group button "Provider: Anthropic (n)" exists for the right number n.
  - `it('shows more than 50 keys on one page')`: 60 keys. 60 `model-key-row` elements, and `queryByRole('navigation')` is `null`.
- [ ] **Step 2: Run the file.** Expected: the new tests FAIL. The old tests pass.
- [ ] **Step 3: Write `model-table-text.ts` and `model-key-table.tsx`.** `rowId` is `row.id`. `columnVisible` is `(id, { showUsedBy }) => id !== 'usedBy' || showUsedBy`. `recordProps` gives `data-testid: 'model-key-row'`. Each column has the `cellProps` class `wrap-anywhere`.

| Column id | Header | Accessor value | Options |
|---|---|---|---|
| `name` | `MODELS_COPY.columnName` | `row.name` | sort, filter, `rowHeader` |
| `provider` | `columnProvider` | `providerText(row.provider)` | sort, filter, group |
| `hint` | `columnKey` | `''` or `` `ends in ${row.hint}` `` | none |
| `status` | `columnStatus` | `statusText(row.active)` | sort, group |
| `usedBy` | `columnUsedBy` | `row.usedBy.length` | sort; the cell prints `plural(n, 'model')` |

  `detail` calls `context.controls?.(row)` one time. It returns `null` if the base URL is `null` and the controls are `undefined` or `null`. If not, it returns the `<div className="flex flex-col gap-1">` of today.
- [ ] **Step 4: Render it in `KeysSection`.** For no rows, the `Empty` paragraph stays. For one row or more:

```tsx
<DataTable
  table={modelKeyTable}
  rows={rows}
  label={MODELS_COPY.keysTitle}
  context={{ showUsedBy, controls }}
  mode={{ kind: 'complete', truncated: false, pageSize: rows.length, filterLabel: MODELS_COPY.filterKeys, groupLabel: 'Group keys by' }}
/>
```

- [ ] **Step 5: Run `model-sections.test.tsx`, `key-panel.test.tsx` and `confirm-dialog-refusal.test.tsx`.** Expected: PASS. "a key test after a sort › stays on the row of its key" passes with no change. **STOP RULE:** if `detail` that returns `null`, `recordProps` or `columnVisible` with `detail` does not work, stop and report BLOCKED with the failed assertion. Do not change the layer and do not work around it.
- [ ] **Step 6: Full check of `gateway-console-ts`. Then commit** the four files: `refactor(ts): move the vendor keys table to the data table layer`.

---

### Task 2: The models table and the focus of the grants panel

**Files:**
- Create: `C/model-table.tsx`
- Modify: `C/model-sections.tsx`, `C/model-panel.tsx` (the "Grants" button and `GrantPanel`, lines 198-231), `C/grant-panel.tsx` (props, header comment "THE FOCUS", and the effect after `landing`)
- Test: `T/model-sections.test.tsx`, `T/grant-panel.test.tsx`; the new required prop in `T/confirm-dialog-refusal.test.tsx:201,239` and `T/form-refusal.test.tsx:180,208`

**Interfaces:**
- Consumes: the helpers of `C/model-table-text` (Task 1).
- Produces: `modelTable`, a `defineDataTable<ModelRowView, ModelTableContext>`, and `ModelTableContext = { readonly controls: ((row: ModelRowView) => ReactNode) | undefined }`.
- Produces: a required prop of `GrantPanel`: `readonly takeFocus: () => boolean`. It returns true one time after a click that opens the panel, and false after that.

- [ ] **Step 1: Write the table tests in `model-sections.test.tsx`.**
  - `it('sorts the models by API')`: `apiSupport` with two different values and one `null`. The row with `null` is last after one click and after two clicks on `MODELS_COPY.columnApi`.
  - `it('groups the models by provider, API, key and status')`: the options of "Group models by" are "No grouping" and the four headers. With "Provider", a model with `provider: null` is in the group "Provider: None (1)".
  - `it('shows more than 50 models on one page')`: `models(60)` gives 60 `model-row` elements and no navigation.
  - `it('has the name of its card')`: the table name is "Models".
  - In "filters, and says when nothing matches", add after the first `type`: the text `1 of 11 match` is present.
- [ ] **Step 2: Write the focus tests in `grant-panel.test.tsx`,** in a new `describe('the open panel in a table that changes')`. Render `ModelPanel` with `ROW` and a second row (`id: 'm2'`, `name: 'gpt-main'`, `provider: 'openai'`). Open the panel of `claude-main` and wait for the focus on the list.
  - `it('stays mounted after a sort')`: a click on the header "Name". The panel is present, `load` has 1 call, and a typed or selected value in the panel stays.
  - `it('leaves the focus on the group control, and "Close" goes to the "Grants" button in the document')`: `selectOptions(getByLabelText('Group models by'), 'Provider')`. Wait for the second call of `load` and for the list. The focus is on the group control. A click on "Close" puts the focus on the button `GRANTS`, and that button `isConnected`.
  - `it('comes back after its group closes and opens')`: with the grouping, click the group button of Anthropic two times. The panel is present again, and the focus is on the group button. "Close" puts the focus on `GRANTS`.
  - `it('takes the focus in StrictMode after the click')`: the panel in `<StrictMode>`. The focus is on the list after the load. The StrictMode test at line 409 checks only the loads.
- [ ] **Step 3: Run both files.** Expected: the table tests of Step 1 and the two group tests FAIL. The sort test can pass today. It protects behaviour that must stay.
- [ ] **Step 4: Write `model-table.tsx`** and render it in `ModelsSection` as in Task 1, with `label={MODELS_COPY.modelsTitle}`, `filterLabel: MODELS_COPY.filterModels`, `groupLabel: 'Group models by'` and `pageSize: rows.length`. `rowId` is `row.id`. `recordProps` gives `data-testid: 'model-row'`. Each cell has `wrap-anywhere`.

| Column id | Accessor value | Options |
|---|---|---|
| `name` | `row.name` | sort, filter, `rowHeader` |
| `provider` | `providerText(row.provider)` | sort, filter, group |
| `vendorModel` | `row.vendorModel` | sort, filter |
| `api` | `''` or `API_SUPPORT_LABEL[row.apiSupport]` | sort, group |
| `key` | `row.keyName` | sort, group |
| `status` | `row.notUsable ?? statusText(row.active)` | sort, group |

  `detail` always returns the price and limit line of today, then `context.controls?.(row)`.
- [ ] **Step 5: Repair 1, the focus on a mount.** `ModelPanel` holds `const grantsOpenedRef = useRef(false)`. The click handler of "Grants" sets it to `grantsFor !== row.id`. `takeFocus` reads the ref, sets it to `false` and returns the value that it read. The effect in `GrantPanel` becomes: `if (takeFocus()) requestFocus(landing)`. The first run of a StrictMode mount makes the request, and the request stays in the ref of `useFocusRequest`. "Try again" and the other focus requests do not change. A plain boolean prop is not correct: it stays true for each later mount.
- [ ] **Step 6: Repair 2, the button of "Close".** The "Grants" button gets `ref={grantsFor === row.id ? grantsButtonRef : undefined}`, and the click handler no longer writes `grantsButtonRef`. React attaches the ref again after a new mount, so it always holds the button in the document. `onClose` does not change.
- [ ] **Step 7: Change the header comment "THE FOCUS" of `grant-panel.tsx`.** It says: the panel takes the focus only on the mount that follows the click on "Grants". A change of the grouping mounts the panel again, and it then loads its list again and leaves the focus where it is. Pass `takeFocus={() => true}` in the four direct renders of `GrantPanel` in the other two test files.
- [ ] **Step 8: Run the four test files and `model-panel.test.tsx`.** Expected: PASS, with no other change of a test.
- [ ] **Step 9: Two negative controls.** (a) Make `takeFocus` return `true` always. The group test FAILS on the focus of the group control. (b) Put the write of `event.currentTarget` back and remove the `ref`. The group test FAILS on "Close". Put both back by hand.
- [ ] **Step 10: Full check of `gateway-console-ts`. Then commit:** `refactor(ts): move the models table to the data table layer`.

---

### Task 3: The granted and available tables

**Files:**
- Create: `C/granted-model-table.tsx`, `C/available-model-table.tsx`
- Modify: `C/model-sections.tsx`, `P/models/copy.ts:140`
- Test: `T/model-sections.test.tsx`; check `GW/tests/integration/models-load.test.ts:678-682`

**Interfaces:**
- Consumes: the helpers of Task 1.
- Produces: `grantedModelTable` (`GrantedRow`) and `availableModelTable` (`AvailableRow`), both with no context. `model-sections.tsx` imports only `DataTable`, and no part of the root of `@paigasus/ui`.

- [ ] **Step 1: Write the tests.**
  - `it('has one tr for each granted and each available model')`: two rows for each section. The `granted-row` and `available-row` elements are `TR`, and each table has one `tbody` with rows.
  - `it('groups an unknown status as "Not known"')`: one row with `statusKnown: false` and one usable row. With "Group granted models by" = "Status", the groups "Status: Not known (1)" and "Status: Usable (1)" exist, and no text "Status: None" exists. A sort by status puts the unknown row last in both directions.
  - `it('groups the available models by provider and owner')`: the options are "No grouping", "Provider" and the owner header.
  - `it('has a name for each table')`: "Granted models" and "Available models".
- [ ] **Step 2: Run the file.** Expected: the new tests FAIL.
- [ ] **Step 3: Write the two definitions.** Each cell has `wrap-anywhere`. `name` is a `rowHeader`. `rowProps` gives the test id.
  - Granted: `rowId` is `row.modelId`. `name`, `provider` and `owner` (`row.ownerLabel`) have sort and filter. `provider` and `owner` have group. `status` has sort and group, the accessor value `row.statusKnown ? (row.notUsable ?? MODELS_COPY.usable) : null`, and `groupValue` gives that value or `'Not known'`. The cell of an unknown status stays empty.
  - Available: `rowId` is `row.name`. `name`, `provider` and `owner` have sort and filter. `provider` and `owner` have group.
- [ ] **Step 4: Render them** with `pageSize: rows.length`, the filter labels `MODELS_COPY.filterGranted` and `filterAvailable`, and the group labels "Group granted models by" and "Group available models by". The labels are the constants "Granted models" and "Available models": the card titles have the node kind in them, and the section does not know the title.
- [ ] **Step 5: Clean `model-sections.tsx`.** Remove `SectionTable`, `Record`, `NameCell`, `Cell` and the unused imports. `Empty` stays. The header comment says: each section is a `DataTable`, a key and a model have a `<tbody>` with a detail area, and a sort keeps the state of the controls. It names no old tool. Delete `noMatch` from `MODELS_COPY`.
- [ ] **Step 6: Run `model-sections.test.tsx`, `key-panel.test.tsx`, `model-panel.test.tsx` and `tests/integration/models-load.test.ts`.** Expected: PASS. If the integration test fails on the count of a test id or on a `<button` outside a `<th>`, find the element that causes it. Keep the intent: a read-only viewer gets no control.
- [ ] **Step 7: Prove the end of the old parts.** `grep -nE "from '@paigasus/ui'|noMatch" ts/apps/gateway-console/app/_components/model-sections.tsx "ts/apps/gateway-console/app/(console)/models/copy.ts"`. Expected: no output.
- [ ] **Step 8: Full check. Then commit:** `refactor(ts): move the granted and available tables to the data table layer`.

---

### Task 4: The people table

**Files:**
- Create: `C/people-holder-table.tsx`
- Modify: `C/people-model-access-section.tsx`, `P/people-model-access/view.ts:52`
- Test: `T/people-model-access-block.test.tsx`

**Interfaces:**
- Consumes: `HolderRowView`, `PEOPLE_COPY` of `P/people-model-access/view`.
- Produces: `peopleHolderTable`, a `defineDataTable<HolderRowView, PeopleHolderContext>`, and `PeopleHolderContext = { readonly canRevoke: boolean; readonly busy: boolean; readonly onRevoke: (row: HolderRowView, button: HTMLButtonElement) => void }`.

- [ ] **Step 1: Change the locators of the combobox.** At lines 164, 221, 225, 242 and 262, `screen.getByRole('combobox')` becomes `within(screen.getByTestId('people-grant-form')).getByRole('combobox')`. Run the file. Expected: PASS before any code changes. Line 151 stays.
- [ ] **Step 2: Write the tests.** `holders(n)`, `ok(patch)` and `block(view)` are the helpers of the file.
  - `it('groups and sorts by membership, and says "Not known" for a cut member list')`: holders with `member` `true`, `false` and `null`. "Group people by" has "No grouping" and "Membership". The groups are "Membership: Member (1)", "Membership: Not a member (1)" and "Membership: Not known (1)". A sort by "Membership" puts `null` last in both directions.
  - `it('has no sort, no filter and no group control for a cut list')`: this is the test at line 211 with a new name. It keeps its assertions and adds `queryByLabelText('Group people by')` is `null`. With 60 holders and `grantsTruncated: true`, 60 `people-holder-row` elements show and no navigation is present.
  - `it('disables each Revoke while a revoke runs')`: two holders and a revoke action that does not end. After the confirm step, both "Revoke {prn}" buttons are disabled. The open dialog hides the page from the accessibility tree, so find them with `{ hidden: true }`.
  - `it('has the name of its card')`: `getByRole('table', { name: 'Model access for people' })`.
- [ ] **Step 3: Run the file.** Expected: the new tests FAIL.
- [ ] **Step 4: Write `people-holder-table.tsx`.** `rowId` is `row.grantId`. `rowProps` gives `data-testid: 'people-holder-row'` and `data-principal`.
  - `person`: the accessor `row.principalPrn`, `PEOPLE_COPY.columnPerson`, sort, filter, `rowHeader`, and the `cellProps` class `font-mono text-xs font-normal wrap-anywhere`.
  - `membership`: the header "Membership", sort and group. The accessor gives `null`, "Member" or "Not a member" (`PEOPLE_COPY.notMember`). `groupValue` gives "Not known" for `null`. The cell shows only the badge `people-not-member` of today.
  - `revoke`: `col.display`, `PEOPLE_COPY.revoke`, `headerHidden`. The cell renders a private component `RevokeCell` with `useHydrated`, the condition `canRevoke && hydrated`, `disabled={busy}`, the `aria-label` and the call `onRevoke(row, event.currentTarget)` of today.
- [ ] **Step 5: Render it in `PeopleModelAccessSection`.** It replaces the block from `view.holders.length === 0` to the end of the table. Use `label={PEOPLE_COPY.title}`, `context={{ canRevoke: view.flags.canRevoke, busy, onRevoke: ask }}`, `empty={{ title: PEOPLE_COPY.noHolders }}` and `mode={{ kind: 'complete', truncated: view.flags.grantsTruncated, pageSize: view.holders.length, filterLabel: PEOPLE_COPY.filter, groupLabel: 'Group people by' }}`. Do not import `LIST_ROW_CAP`: `load.ts` imports `server-only`, and this section is a client module. The dialog, the notes, the refs and `GrantForm` do not change. Remove `HolderRow` and the unused imports. The header comment on sort and filter also names the grouping.
- [ ] **Step 6: Delete `noMatch` from `PEOPLE_COPY`.** Run `people-model-access-block.test.tsx`. Expected: PASS.
- [ ] **Step 7: Full check. Then commit:** `refactor(ts): move the people table to the data table layer`.

---

### Task 5: The service accounts and the API keys

**Files:**
- Create: `C/service-account-table.tsx`, `C/api-key-table.tsx`
- Modify: `C/service-account-section.tsx`, `C/service-account-panel.tsx`
- Test: `T/service-account-section.test.tsx`, `T/service-account-panel-tools.test.tsx`

**Interfaces:**
- Consumes: `ServiceAccountRowView`, `ApiKeyRowView`, `KEY_STATUS_LABEL`, `SECTION_TITLE` of `P/service-accounts/view`; `linkHref` and `offsetPagerHrefs` of `GW/lib/paging`; the type `Ask` of `service-account-panel.tsx`.
- Produces: `serviceAccountTable` with `ServiceAccountContext = { readonly selectedId: string | null; readonly selectHref: (id: string) => string }`.
- Produces: `apiKeyTable` with `ApiKeyContext = { readonly showTools: boolean; readonly toolsHref: (id: string) => string; readonly saPrn: string; readonly disabled: boolean; readonly onRevoke: ((ask: Ask, opener: HTMLButtonElement) => void) | undefined }`.
- `RevokeKeyButton` moves into `api-key-table.tsx` as a private component. `api-key-table.tsx` takes `Ask` with `import type`, so there is no import cycle at runtime.

- [ ] **Step 1: Write the tests in `service-account-section.test.tsx`** with its helpers `view()`, `selected()` and `section()`.
  - `it('shows the pager below the table, and not in the footer of the card')`: a page with `nextOffset: 50`. The navigation "Service account pages" has a "Next" link with `saOffset=50`. The element `nav.parentElement?.parentElement` contains the table "Service accounts" and does not contain the heading "Service accounts" of the card. (In a card footer, that element is the card, which contains the heading.) With no other page, the navigation is absent.
  - `it('says "No more rows." after the end of the service accounts')` with `rows: []`, `saOffset: 50`, `page: { offset: 50, nextOffset: null }`: the text, the "Previous" link, and no text "No service accounts yet".
  - `it('says "No more rows." after the end of the API keys')`: the same for `keys.page.offset: 50` and the navigation "API key pages".
  - `it('does not select an account that has no id')`: `sa: null` and a row with `id: null`. The `sa-row` has `data-selected="false"` and no link.
  - `it('has the name and the prefix as row headers')`: in the table "Service accounts" a row header contains the account name. In the table "API keys" a row header contains the key prefix.
  - `it('gives no Revoke to a viewer, and none to a key that is not active')`: `controls.revoke: false` with an active key, then `controls.revoke: true` with a revoked key. No "Revoke" button in both cases.
- [ ] **Step 2: Check the tools test.** `service-account-panel-tools.test.tsx` "tools column" already proves that the column is absent when no row has tools. Keep it.
- [ ] **Step 3: Run both files.** Expected: the tests on the pager place, the end states and the row headers FAIL. The other new tests can pass today.
- [ ] **Step 4: Write `service-account-table.tsx`.** `rowId` is `row.prn`. `rowProps` gives `data-testid: 'sa-row'` and `data-selected: String(row.id !== null && row.id === selectedId)`. The columns are the accessor `name` ("Name", `rowHeader`), the accessors `created` ("Created") and `active` ("Status") with the cells of `ServiceAccountRow`, and `col.display` `select` ("Select", `headerHidden`) with the `ZoneLink` of today and `href={context.selectHref(id)}`. No column has sort, filter or group.
- [ ] **Step 5: Write `api-key-table.tsx`.** `rowId` is `row.id`. `rowProps` gives `data-testid: 'api-key-row'` and `data-status`. `columnVisible` hides `tools` if `showTools` is false. The columns are `prefix` ("Prefix", `rowHeader`, with the `<code>` and the `api-key-scope` note), `status`, `created`, `expires`, `lastUsed`, and the two `col.display` columns `tools` ("Tools") and `revoke` ("Revoke") with `headerHidden`. The cells are those of `KeysList`. The revoke cell shows the button only if `context.onRevoke` is not `undefined` and `row.status === 'active'`, and it passes `context.disabled`.
- [ ] **Step 6: Render them.**
  - Service accounts: `label={SECTION_TITLE}`, `selectedId: view.sa`, `selectHref: (id) => linkHref(path, { saOffset: view.saOffset, sa: id })`, `empty={{ title: 'No service accounts yet' }}`. The pager is `pages.previousHref === null && pages.nextHref === null ? null : { label: 'Service account pages', prefetch: false, ...pages }`. The `SectionCard` gets no `footer`. Remove `ServiceAccountRow` and the table part of `ServiceAccountList`.
  - API keys: `label="API keys"`, `toolsHref: (id) => linkHref(path, { saOffset, sa, keyOffset: keys.page.offset, tools: id })`, `onRevoke: revoke ? onRevoke : undefined`, `empty={{ title: 'No API keys yet' }}`, and the pager with the label "API key pages" in the same form. The comment "The ONLY link that sets `tools`" moves to `toolsHref`. The heading, the `hidden` and `error` states and `KeyToolsSection` stay. Correct the header comment of the panel ("the keys list with its pager").
- [ ] **Step 7: Run both files, `service-accounts-block.test.tsx` and `tool-grant-panel.test.tsx`.** Expected: PASS. "disables every other submit in the section while an issue is pending" passes with no change. It proves that `disabled` reaches the Revoke cell.
- [ ] **Step 8: Negative control.** Pass `disabled: false` in the context. Expected: that test FAILS. Put the value back by hand.
- [ ] **Step 9: Full check. Then commit:** `refactor(ts): move the service account and API key tables to the data table layer`.

---

### Task 6: The guards of the gateway console and its documents

**Files:**
- Create: `GW/tests/e2e/tables.spec.ts`, `T/client-action-imports.test.ts`
- Modify: `GW/tests/e2e/support/world.ts`, `T/e2e-rows.test.ts`, `GW/README.md` (line 46 section, lines 145 and 149), `docs/ops/RUNBOOK-containers.md:571-572`

**Interfaces:**
- Consumes: the 7 table names of Tasks 1 to 5; `signIn` and `waitForHydration` of `./support/login`; `expect` and `test` of `./support/harness`; `ORG_ID`, `TEAM_ID`, `SEEDED_SA_ID` of `./support/world`.
- Produces: the e2e row R46; `WorldOptions.seedTableRows?: boolean`.

- [ ] **Step 1: Port the import guard.** Copy `IAM/tests/unit/client-action-imports.test.ts` to `T/`. The comment names no issue of a different console as the reason, and the alias test uses a file that `GW` has: `@/lib/paging` → `lib/paging.ts`. Keep the two tests on the sources and all tests of `describe('the checker can fail')`. Run the file. Expected: PASS. **STOP RULE:** if a source test names an existing file, report it. Do not add an exception.
- [ ] **Step 2: Negative controls of the guard.** (a) In `C/model-key-table.tsx`, add `import { loadGrantPanelAction } from '../(console)/models/actions'` and use it. The first test FAILS. (b) Add a value import of `LIST_ROW_CAP` from `../(console)/people-model-access/load`. The second test FAILS. Put both back by hand.
- [ ] **Step 3: Add R46 to `ROWS` and to the header comment of `e2e-rows.test.ts`:** "SMA-1138 adds R46 (the data tables hydrate, tables.spec.ts, single-zone).". Run it. Expected: "R46 has exactly one test" FAILS.
- [ ] **Step 4: Add `seedTableRows` to `WorldOptions`.** Its comment: "true: each complete table of the console has two rows (R46). The people, vendor key, model and team grant rows." The default is off, so no other row changes. With the option, the world starts with:
  - two `gateway_user` grants at `ORG_PRN`, one for `PRINCIPAL_PRN` and one for a second user PRN constant. `grants` starts with them. `listMemberships` does not change, so the second person shows "Not a member".
  - two vendor keys at the organization (one `ModelProvider.OPENAI`, one `ModelProvider.ANTHROPIC`), one model for each key, and `grants` of both models to `TEAM_PRN` in the seed of `modelWorldHandlers`. The secrets are plain test texts in the form of `GATEWAY_OPENAI_KEY`.
- [ ] **Step 5: Write `tables.spec.ts`** in the form of `AG/tests/e2e/tables.spec.ts`: the helper `clientErrors(page)`, and one test with the title `R46: each data table of the console hydrates with no error (SMA-1138)`. The world is `{ seedTableRows: true, seedServiceAccount: true, seedApiKey: true }`. After `signIn`, start `clientErrors`, and for each entry: `page.goto`, status 200, `waitForHydration`, then the checks of its tables.

```ts
/** Each page, with the name, the row test id and the group label of each table. A server table has no group label. */
const PAGES = [
  { path: `/gateway/orgs/${ORG_ID}`, tables: [['Model access for people', 'people-holder-row', 'Group people by']] },
  {
    path: `/gateway/orgs/${ORG_ID}/models`,
    tables: [
      ['Vendor keys', 'model-key-row', 'Group keys by'],
      ['Models', 'model-row', 'Group models by'],
      ['Available models', 'available-row', 'Group available models by'],
    ],
  },
  { path: `/gateway/orgs/${ORG_ID}/teams/${TEAM_ID}/models`, tables: [['Granted models', 'granted-row', 'Group granted models by']] },
  {
    path: `/gateway/orgs/${ORG_ID}/keys?sa=${SEEDED_SA_ID}`,
    tables: [
      ['Service accounts', 'sa-row', null],
      ['API keys', 'api-key-row', null],
    ],
  },
] as const;
```

  For each table: `getByRole('table', { name, exact: true })` is visible. With a group label: 2 rows of the test id in the table, and `getByLabel(label, { exact: true })` is visible. With `null`: 1 row. At the end, `expect(errors).toEqual([])`. The messages of the assertions name the path and the table.
- [ ] **Step 6: Build and run the spec** (see "The e2e tier"). Expected: PASS. **STOP RULE:** if a page logs an error that this work did not cause, stop and report its text. Do not filter the message.
- [ ] **Step 7: Two negative controls.** Give the column `status` of `modelKeyTable`, and then `status` of `apiKeyTable`, the cell `() => (typeof window === 'undefined' ? 'server' : 'browser')`. Build and run each time. Expected: FAIL at the check of `errors`, with a hydration error. Put both back by hand. Then delete `$W/ts/apps/gateway-console/.next`, because a restore from the Moon cache keeps the files of the control builds. Build again.
- [ ] **Step 8: Change `GW/README.md`.**
  - In "Rules that the code depends on", add: "A table is a `DataTable` of `@paigasus/ui/data-table`. Its columns are in a `'use client'` definition file, `app/_components/<name>-table.tsx`. The client parent holds the state and passes callbacks in `context`. A detail area mounts again when the grouping or the filter changes, so it holds no state that must stay. `GrantPanel` is the accepted exception: it loads its list again. A table shows its own pager, so the card has no footer for it."
  - In the `single-zone` entry (line 145), add: "`tables.spec.ts` opens each page with a table and makes sure that the 7 tables hydrate with no error, in row R46 (SMA-1138)."
  - In the row list (line 149), add R46 in the form of the last entry.
- [ ] **Step 9: Change the runbook.** The sentences "The IAM console has a test with the same name. It reads the sources only, not the built chunks. The gateway console has no such test." become: "The IAM console and the gateway console each have a test with the same name. These two tests read the sources only, not the built chunks." Wrap the lines as the paragraph does.
- [ ] **Step 10: Run the full tier:** `moon run gateway-console-ts:test-e2e`. Expected: PASS with no change of another spec. If Docker does not run, report that this check did not run.
- [ ] **Step 11: Full check. Then two commits:** `test(ts): guard the data tables and the client imports of the gateway console`, and `docs(ts): describe the data tables of the gateway console` for the README and the runbook.

---

### Task 7: The end of the old table tools

**Files:**
- Delete: `UI/src/lib/use-table-view.ts`, `UI/src/components/table-filter.tsx`, `UI/tests/table-tools.test.tsx`
- Move: `UI/src/components/sortable-table-head.tsx` → `UI/src/data-table/sortable-head.tsx`
- Create: `UI/tests/data-table/sortable-head.test.tsx`
- Modify: `UI/src/index.ts:38-40`, `UI/src/data-table/{header.tsx,toolbar.tsx,sort.ts}`, `UI/tests/exports.test.ts`, `UI/tests/data-table/sort-filter.test.tsx`, `UI/README.md`

**Interfaces:**
- Consumes: Tasks 1 to 5. No file in `ts/apps/**` uses an old tool.
- Produces: the root of `@paigasus/ui` has no `SortableTableHead`, `TableFilter`, `FILTER_MIN_ROWS` or `useTableView`, and none of their types.

**The mapping of the old tests.** The layer tests are in `UI/tests/data-table/`. SF = `sort-filter.test.tsx`.

| Test in `table-tools.test.tsx` | Cover |
|---|---|
| keeps the server order until the first sort | SF "the first render keeps the input order" |
| sorts text with numbers and no case, and turns on the second click | SF "the first click sorts ascending, the second descending and the third ascending again"; `sort.test.ts` "ignores case and follows the direction" and "compares the numbers in a text and two numbers by their value" |
| starts ascending on a click on another column | **New test N1.** SF "a Shift click does the same…" starts only from an ascending column |
| keeps null last in both directions | SF "a number column also sorts ascending on the first click, and null is last in both directions" |
| filters with no case and ignores outer white space | SF "matches text of two columns with a trimmed, case-free input" |
| keeps the sort and the filter for new rows, and keeps the server order of equal values | SF "stay when new rows arrive" and "equal values keep the input order in both directions" |
| does not change the input array | **New test N2** |
| has aria-sort only with a direction; calls onSort from the keyboard | Both move to `sortable-head.test.tsx` |
| is null while the table is short and the value is empty; is present for a long table, with no count text | SF "the input is absent with 10 rows and present with 11" and "the live region shows the count, and is empty for an empty input" |
| is present for a short table with a value, and shows the count politely | SF "the input stays after the rows go down to 5" and "the live region shows the count…". The layer starts with an empty value, so a short table that starts with a value cannot occur |
| reports the typed value | SF "matches text of two columns with a trimmed, case-free input" |
| stays, with the focus, after it was shown and the table becomes short | **New test N3.** SF "the input stays after the rows go down to 5" does not check the focus |
| has no axe violations with a filter and a sorted column | SF "the sort and the filter together › has no axe violations" |
| keeps the filter visible when no row matches | SF "no match shows "Nothing matches this filter." at heading level 3 and keeps the input" |

- [ ] **Step 1: Add the three tests to `sort-filter.test.tsx`.**
  - N1 `it('a click on another column starts ascending, also after a descending sort')`: two clicks on "Name", one click on "Team". `sorted()` is `[['Team', 'ascending']]`.
  - N2 `it('a sort and a filter do not change the input array')`: render `Object.freeze([...PEOPLE])`, sort by "Name", type a filter. No error occurs, and the array still equals `PEOPLE`.
  - N3 `it('the input keeps the focus when the rows become few and the filter becomes empty')`: 12 rows, type `a`, render again with 5 rows, clear the input. The input is the same element, it has the focus, and its value is `''`.

  Run the file. Expected: PASS. These tests describe behaviour that the layer has. If one fails, stop and report it.
- [ ] **Step 2: Move the header.** Use `git mv`. The file keeps its code. `'use client';` stays the first line after the SPDX line, and the import becomes `'../components/table'`. `header.tsx` imports it from `./sortable-head`. Move its two tests with their `Fixture` to `sortable-head.test.tsx`.
- [ ] **Step 3: Change `exports.test.ts` first.** Remove the four names from the list, and add `it.each(['SortableTableHead', 'TableFilter', 'FILTER_MIN_ROWS', 'useTableView'])('does not export %s', …)` with `expect(ui).not.toHaveProperty(name)`. Run it. Expected: the four new cases FAIL. Then remove lines 38 to 40 of `index.ts`. Expected: PASS.
- [ ] **Step 4: Remove the tools.** `const FILTER_MIN_ROWS = 10` with its comment goes to `toolbar.tsx`, with no export. Delete the three files. In `toolbar.tsx`, remove "It has the rules of `TableFilter`, which has a different count text." In `sort.ts`, the last sentence of the comment about `useTableView` goes away.
- [ ] **Step 5: Change `UI/README.md`.** Remove the table row at line 69 and the section "Sort and filter" (lines 126 to 140). The title at line 60 becomes "Buttons, dialogs, dates and toasts (SMA-1110)". The note at lines 263-264 becomes "An empty text sorts last in both directions, like `null` and `undefined`." The note at line 294 becomes "The filter input shows when the table has more than 10 rows and a visible column has `filter: true`." If a link to the old title exists, correct it.
- [ ] **Step 6: Prove the removal.** `grep -rnE 'SortableTableHead|TableFilter|useTableView|FILTER_MIN_ROWS' ts --include='*.ts' --include='*.tsx' --include='*.mjs' --include='*.md' --exclude-dir=node_modules --exclude-dir=.next`. Expected: only `sortable-head.tsx`, `header.tsx`, `toolbar.tsx`, `sortable-head.test.tsx` and `exports.test.ts`.
- [ ] **Step 7: Full check of `paigasus-ui-ts`, and `moon run gateway-console-ts:typecheck iam-console-ts:typecheck agents-console-ts:typecheck paigasus-app-shell-ts:typecheck`. Then commit:** `refactor(ts): remove the old table tools of paigasus-ui`.

---

### Task 8: The lint rule on the `Table` primitives

**Files:**
- Create: `CFG/tests/no-table-primitive-import.test.ts`
- Modify: `CFG/src/eslint.mjs`, `CFG/tests/boundaries.test.ts:362-368,404-409`, `CFG/moon.yml`, `ts/eslint.config.js` (the comment above `...libraryRules`), `ci/affected-graph/run.sh:493-507`

**Interfaces:**
- Consumes: Tasks 1 to 5. No file in `ts/apps/**` imports a primitive.
- Produces: `export const noTablePrimitiveImport` (a rule module) and `export const TABLE_PRIMITIVES` (a readonly list of the six names); the rule id `paigasus/no-table-primitive-import`; the `libraryRules` block `paigasus/library/no-table-primitive-import`.

- [ ] **Step 1: Write `no-table-primitive-import.test.ts`** in the layout of `no-table-library-import.test.ts`. The message ids are `tablePrimitive` (with the data `name`) and `wholeRoot`.

| Valid | Invalid |
|---|---|
| `import { Button, Pager } from '@paigasus/ui';` | `import { Table } from '@paigasus/ui';`, and one case for each other name |
| `import { DataTable } from '@paigasus/ui/data-table';` | `import { Button, TableRow as Row } from '@paigasus/ui';` (one error, `TableRow`) |
| `import { Table } from './table';` | `import type { TableCell } from '@paigasus/ui';` |
| `import { Button as Table } from '@paigasus/ui';` | `import { type TableHead } from '@paigasus/ui';` |
| `export const Table = 1;` | `import { Table, TableBody } from '@paigasus/ui';` (two errors) |
| `export { Button } from '@paigasus/ui';` | `export { TableHeader as Header } from '@paigasus/ui';` |
| `type B = import('@paigasus/ui').ButtonProps;` | `import * as ui from '@paigasus/ui';` and `export * from '@paigasus/ui';` (`wholeRoot`) |
| `type U = typeof import('@paigasus/ui');` | `type T = import('@paigasus/ui').Table;` and `type T = typeof import('@paigasus/ui').Table;` |
| `const { ToastProvider } = await import('@paigasus/ui');` (a known limit) | |

  Add two more tests:
  - `it('the rule has each exported component of table.tsx')`: read `UI/src/components/table.tsx` as text, collect the names of `^export function (\w+)`, and compare the sorted list with the sorted `TABLE_PRIMITIVES`. It has 6 names. The test does not import the file, because `CFG` has no React.
  - the scope through `libraryRules`: `apps/gateway-console/app/x.tsx` and `apps/agents-console/tests/unit/x.test.tsx` give the rule id one time. `packages/paigasus-app-shell/src/x.tsx` and `packages/paigasus-ui/src/index.ts` give no message.
- [ ] **Step 2: Add a probe through the real config to `boundaries.test.ts`,** in the form of the table library probe at line 413: `import { Table } from '@paigasus/ui';` in `apps/gateway-console/app/probe.mjs` gives the rule id one time. Run both files. Expected: FAIL.
- [ ] **Step 3: Write the rule.** It handles `ImportDeclaration`, `ExportNamedDeclaration`, `ExportAllDeclaration` and `TSImportType`, for the exact source `@paigasus/ui`. For an import it checks the imported name, and for a re-export the source name, not the local name. A name can be an identifier or a string literal. For `TSImportType` it checks the first name of the qualifier, and no qualifier is valid. The message is: "Do not import '{{name}}' of @paigasus/ui here. Use DataTable of @paigasus/ui/data-table for a table (SMA-1138)." The `wholeRoot` message is: "Do not import or export the whole root of @paigasus/ui here. It holds the Table primitives. Name each import, and use DataTable of @paigasus/ui/data-table for a table (SMA-1138)." The comment of the rule names the three known limits: `require()`, a dynamic `import()`, and a raw `<table>`.
- [ ] **Step 4: Register it** in `paigasusPlugin`, and add the block to `libraryRules` with `files: ['apps/**/*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}']` and no `ignores`. Correct the comment of `libraryRules`, the header comment of the file and the comment in `ts/eslint.config.js`: they say that each block is for one library and ignores one directory.
- [ ] **Step 5: Run the two files.** Expected: the two tests "carries every libraryRules entry in its EXPORTED array" FAIL, because `ignores: undefined` matches no property. **Write this failure text in the report.** If they pass, report that the statement of the spec is wrong, and do not change them. If they fail, both compare `{ files: entry.files, ...(entry.ignores === undefined ? {} : { ignores: entry.ignores }) }`. Run again. Expected: PASS.
- [ ] **Step 6: Add the input to `CFG/moon.yml`** (`test`): `- '/ts/packages/paigasus-ui/src/components/table.tsx'`, with a comment: the test of the primitive names reads this file, and without the input an edit of the file gives a cached pass.
- [ ] **Step 7: Change `ci/affected-graph/run.sh`.** The set of the case `ui-components->console` (line 507) gets `paigasus-next-config-ts:test`. The set of `ui->console` does not change. The comment above the case says that the two sets match. It gets: "SMA-1138: this set also has paigasus-next-config-ts:test, because that test reads table.tsx."
- [ ] **Step 8: Run the gate with the system bash,** from `$W`: `/bin/bash ci/affected-graph/run.sh --negative-control && /bin/bash ci/affected-graph/run.sh`. Expected: exit 0. Homebrew bash 5 can hang in this gate. If a different case fails only because of the new input, derive the set with the command in the comment of the case, and report it.
- [ ] **Step 9: Negative control of the goal.** Add `import { Table } from '@paigasus/ui';` with a use to `C/model-sections.tsx`. `moon run ts:lint` FAILS with the rule id. Put the file back by hand.
- [ ] **Step 10: Full check of `paigasus-next-config-ts`. Then commit:** `feat(ts): refuse the Table primitives of paigasus-ui in the apps`.

---

### Task 9: The required `pager` prop in the agents console

**Files:**
- Modify: `AG/app/_components/{agent-table,external-agent-table,attention-table,event-table,inbox-table,run-table}.tsx`
- Test: `AG/tests/unit/console-tables.test.tsx`, `AG/tests/unit/agent-definition.test.tsx`

**Interfaces:**
- Produces: `readonly pager: PagerProps | null` on the six components, with no default. Each production call already passes it.

- [ ] **Step 1: Make the prop required** in the six files. Remove `= null` and the `?`.
- [ ] **Step 2: Run `moon run agents-console-ts:typecheck`.** Expected: FAIL, and each error is in one of the two test files. If a file in `AG/app` fails, stop and report it.
- [ ] **Step 3: Change the tests.** Each call that fails gets `pager={null}` or `pager: null`. In `console-tables.test.tsx`, the shared objects `NAMES` and `PROPS` get `pager: null`, which covers the calls of `AttentionTable` and `EventTable`. Delete the two tests "has no pager by default" (lines 67 and 219): the default goes away. No other assertion changes.
- [ ] **Step 4: Full check of `agents-console-ts`. Then commit:** `refactor(ts): require the pager prop of the agents-console tables`. Do not run `agents-console-ts:test-e2e`. Nothing that a user sees changes.

---

### Task 10: The final verification

**Files:** none. If a check needs a correction, make a new commit with the scope of the changed file.

- [ ] **Step 1: The goal.** From `$W`:

```bash
grep -rnE '\b(TableHeader|TableBody|TableRow|TableHead|TableCell)\b' ts/apps --include='*.ts' --include='*.tsx' --exclude-dir=node_modules --exclude-dir=.next
grep -rnE 'useTableView|TableFilter' . --include='*.ts' --include='*.tsx' --include='*.mjs' --include='*.md' --exclude-dir=node_modules --exclude-dir=.next --exclude-dir=docs
```

  Expected: no output from the first. The second gives only the names in `UI/tests/exports.test.ts`.
- [ ] **Step 2: The scope.** `git diff --name-only origin/main...HEAD`. Expected: only paths below `ts/apps/gateway-console/`, `ts/apps/agents-console/`, `ts/packages/paigasus-ui/`, `ts/packages/paigasus-next-config/`, `docs/`, and the files `ts/eslint.config.js` and `ci/affected-graph/run.sh`.
- [ ] **Step 3: The targets of the spec.** `moon run gateway-console-ts:build gateway-console-ts:typecheck gateway-console-ts:test agents-console-ts:typecheck agents-console-ts:test paigasus-ui-ts:typecheck paigasus-ui-ts:test paigasus-next-config-ts:typecheck paigasus-next-config-ts:test ts:lint ts:fmt`. Expected: exit 0.
- [ ] **Step 4: The browser tier.** `moon run gateway-console-ts:test-e2e`. Expected: exit 0, with R1 to R46. If Docker does not run, report that this check did not run. Do not start or install anything.
- [ ] **Step 5: The other consumers.** `moon run iam-console-ts:typecheck iam-console-ts:test paigasus-app-shell-ts:typecheck paigasus-app-shell-ts:test`. Expected: exit 0. An edit of `UI` selects them in CI.
- [ ] **Step 6: The gates for the affected targets.** Run the command between the `ci-targets` markers of the root `CLAUDE.md`, but without `:test-e2e`: its affected set holds the e2e suite of `AG`, which must not run here. No single local bash runs each gate. If a gate fails, read "This development Mac only" in the root `CLAUDE.md`, run that gate again with the bash that it needs, and use that result. `repo:affected-smoke` runs with `/bin/bash ci/affected-graph/run.sh`. Report each target that failed, each target that did not run, and that the e2e suites of `AG`, `IAM` and the app shell are left to CI.
- [ ] **Step 7: The report.** It lists the result of each step, the failure texts of the negative controls, and each check that did not run.

---

## Differences from the spec

1. **`pageSize` of the people table is `view.holders.length`, not `LIST_ROW_CAP`.** `LIST_ROW_CAP` is in `load.ts`, which imports `server-only`. The section is a client module and cannot import the value. The result is the same: all loaded rows are on one page.
2. **The cut flag is `view.flags.grantsTruncated`.** Section 2 writes `view.grantsTruncated`.
3. **The name of the people table is "Model access for people".** Section 6 gives "People with model access", and also says that the words of the card title win. "Granted models" and "Available models" stay, because their card titles change with the node kind.
4. **The runbook sentence is about the client import test, not about hydration.** Section 7 describes it as a hydration sentence. The plan corrects the sentence that is in the file.
5. **`GrantPanel` gets a required prop `takeFocus`.** Section 3 does not name a mechanism. Four direct renders in two other test files pass it.
6. **`RevokeKeyButton` moves into `api-key-table.tsx`.** If it stayed in the panel, the panel and the table would import each other.
7. **Three new tests in the layer.** The mapping in Task 7 found three behaviours of the old tools with no layer test.
