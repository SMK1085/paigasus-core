# Console adoption of the UI patterns (SMA-1112, SMA-1113, SMA-1114) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Each console uses the shared buttons, confirm dialog, dates, toast, table tools and tab
titles.

**Architecture:** Three independent parts, one for each app, one pull request each. A part changes
only its app directory. An implementer reads "Common rules" and one part.

**Tech Stack:** React 19, Next 16 (App Router), TypeScript, `@paigasus/ui`, `@paigasus/app-shell`,
vitest, Playwright, Moon.

**Spec:** `docs/superpowers/specs/2026-12-29-sma-1107-console-ui-patterns-design.md`.

**Depends on:** SMA-1110 and SMA-1111 in `main`.

| Part | Issue | Owns |
|---|---|---|
| A | SMA-1112 | `ts/apps/iam-console/**` |
| B | SMA-1113 | `ts/apps/gateway-console/**` |
| C | SMA-1114 | `ts/apps/agents-console/**` |

No part edits `ts/packages/**`, `ci/**` or another app. If a primitive misses a feature, stop and
report it. That change is its own pull request. The gateway e2e task takes the IAM app as an input, so
CI of part A also runs gateway e2e.

## Common rules

**Global constraints**
- Write only the key of your issue in commit messages and in the pull request.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`. Commit messages are
  `feat(ts): …`, each line 100 characters or less, with the attribution trailer of your session.
- UI text is in Simplified Technical English.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- No `loading.tsx`, no Suspense boundary, no `generateMetadata`, no new service call.
- No Server Action navigates. No client module imports an action where a structure test forbids it.
- Do not edit the adapters of SMA-1111 (`page-error`, `section-error`, `error-tail`,
  `error-reference`, `form-error`, `error.tsx`, `forbidden.tsx`, `not-found.tsx`).
- No `--no-verify`, no amend followed by reset, no host software.

**How to use each part**

1. **Buttons.** Replace each `<button>` that has a class of `PRIMARY_BUTTON_CLASS`,
   `SECONDARY_BUTTON_CLASS` or `rounded border …` with `Button` or `SubmitButton`. Keep the variant,
   the name, the test id and the `disabled` rule. Below `<form action>` use `SubmitButton`. With
   `onSubmit`, pass `pending`. A panel with one busy state disables all its buttons, and only the
   pressed one gets `pending`. Dialog triggers use `asChild`.
2. **Confirm.** Follow spec section 5. The list or panel holds `{ open, row }` and one
   `ConfirmDialog`. It stays open until the answer. A refusal shows in `error`. A success closes it,
   shows the toast and refreshes as before. An unknown result (a rejected promise) shows in `error`.
3. **Toast or inline.** Toast: the form, dialog or row goes away after the success. Inline: the form
   stays, or the result has a link, a token or a list of failures. Errors are always inline.
4. **Toast call.** Call `toast` where the promise resolves, or use `useToastAction`. Never in an
   effect, and never with a secret.
5. **Dates.** Use `<DateTime>` in cells and lists, `formatDateTime` or `formatDate` in a sentence.
   Loaders pass the ISO text or milliseconds, and no formatted text.
6. **Tables.** Only the tables that the part names get `useTableView`.
7. **Unit tests** that render a component with a toast wrap it in `ToastProvider`.

**The confirm test pattern**, for each destructive action of the part:

```tsx
await user.click(screen.getByRole('button', { name: OPEN_NAME }));
expect(action).not.toHaveBeenCalled();
const dialog = screen.getByRole('alertdialog');
expect(dialog).toHaveTextContent(OBJECT_NAME);
await user.click(within(dialog).getByRole('button', { name: CONFIRM_NAME }));
expect(action).toHaveBeenCalledTimes(1);
// success:
await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
expect(screen.getByTestId('toast-region')).toHaveTextContent(TOAST);
// refusal, in its own test:
expect(await within(dialog).findByRole('alert')).toBeInTheDocument();
expect(screen.getByTestId('toast-region')).toBeEmptyDOMElement();
```

**The title test**, `tests/unit/titles.test.ts` in each app. `TITLES` is the table of the part, with
the page path below `app/` as the key:

```ts
const APP_DIR = fileURLToPath(new URL('../../app', import.meta.url));
const pages = readdirSync(APP_DIR, { recursive: true, encoding: 'utf8' }).filter((file) => path.basename(file) === 'page.tsx').sort();
it('lists each page', () => {
  expect(pages).toEqual([...Object.keys(TITLES), '(public)/page.tsx'].sort());
});
it.each(Object.entries(TITLES))('%s has the title %s', (file, title) => {
  const source = readFileSync(path.join(APP_DIR, file), 'utf8');
  expect(source).toMatch(/export const metadata: Metadata = \{/);
  expect(source).toContain(`title: '${title}'`);
  expect(source).not.toContain('generateMetadata');
});
it('has a template in the root layout', () => {
  expect(rootMetadata.title).toEqual({ default: APP_NAME, template: `%s · ${APP_NAME}` });
});
```

`(public)/page.tsx` keeps the default title.

**Final task of each part**
- [ ] `git grep -nE "PRIMARY_BUTTON_CLASS|SECONDARY_BUTTON_CLASS|window\.confirm" -- ts/apps/<app>` gives no line.
- [ ] Run vitest, `tsc --noEmit`, `TSESTREE_SINGLE_RUN=false … eslint .` and `prettier --check` for the
  app. Expected: PASS.
- [ ] Run the full e2e suite of the app. Expected: PASS. Report a real failure with its output.
- [ ] Search `ts/apps/iam-console/tests/cluster` for each text of your app that you changed. If a
  cluster spec of the IAM directory needs a change for part B or C, report it. Part A owns the file.
- [ ] Update the README of the app where it names an old pattern.

---

## Part A: IAM console (SMA-1112)

All paths are relative to `ts/apps/iam-console/`.

**Review Focus**
1. IAM refuses a create: the typed slug and name are still there. Task A2.
2. An archive changes the lifecycle view, and the control unmounts while its dialog is open. Task A2.
3. A removed member or a cancelled invite: the row goes away, and the focus must not go to the body.
   Task A3.
4. The bulk replay sentence must keep the exact ISO bounds. Task A4.

Order: A1 first. A2, A3 and A4 touch different files and can run in parallel. A5 is the final task.

### Task A1: Titles, dates and plain buttons of the read pages

**Files:**
- Modify: `app/layout.tsx`, each `page.tsx` of the table, `app/(console)/dead-letters/dead-letter-table.tsx`,
  `app/(invite)/invite/[token]/{invite-view,accept-form,log-out-form}.tsx`
- Test: `tests/unit/titles.test.ts` (new), `tests/unit/{invite-page,accept-form,dead-letters-page}.test.*`

| Page (below `app/`) | Title |
|---|---|
| `(console)/orgs/page.tsx` | Organizations |
| `(console)/users/page.tsx` | Users |
| `(console)/audit/page.tsx` | Audit |
| `(console)/dead-letters/page.tsx` | Dead letters |
| `(console)/orgs/[org]/page.tsx` | Organization |
| `(console)/orgs/[org]/{general,members,teams}/page.tsx` | General · Organization, Members · Organization, Teams · Organization |
| `…/teams/[team]/page.tsx` | Team |
| `…/teams/[team]/{general,members,projects,tools}/page.tsx` | General · Team, Members · Team, Projects · Team, Tools · Team |
| `…/projects/[project]/page.tsx` | Project |
| `…/projects/[project]/{general,members,tools}/page.tsx` | General · Project, Members · Project, Tools · Project |
| `(invite)/invite/[token]/page.tsx` | Invite (exists) |

- [ ] **Step 1: Failing tests.** The title test with `APP_NAME = 'Paigasus IAM'`. A dead letter row
  and an audit row show `<time dateTime="2026-09-19T00:00:00Z" …>19 Sep 2026, 00:00 UTC</time>`.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement.** `lib/time.ts` stays, because the filters use it. The parked filter
  inputs keep ISO. The "Search" control of the users page and the filter submit of dead letters become
  `Button type="submit" variant="secondary"`. They are GET forms, so they get no `pending`. The direct
  `ErrorState` calls of `audit/page.tsx` and `dead-letters/page.tsx` get the level of their place: 1 for a
  full page, 3 in a card. `invite-view.tsx` keeps one `h1`.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): tab titles and shared dates in the IAM console (SMA-1112)`

### Task A2: Create, rename, archive and restore

**Files:**
- Modify: `app/_components/{create-form,create-dialog,rename-form,lifecycle-button,manage-controls}.tsx`,
  `app/(console)/orgs/create-organization-dialog.tsx` and each caller of `CreateDialog`
- Test: `tests/unit/{create-dialog,create-organization-dialog,rename-form,lifecycle-button,manage-controls,manage-section}.test.tsx`,
  `tests/e2e/lifecycle.spec.ts`

**Interfaces:**
- `CreateDialogProps` gets `readonly createdMessage: string`: "Organization created.", "Team
  created.", "Project created.". The "Created." status element goes away.
- `CreateForm` holds slug and name in state and sets `readOnly={pending}`, as `rename-form.tsx`.
- `ArchiveButton` keeps its props. The title is `Archive ${name}?`, the description is the present
  `archiveConfirmation(name)` without its first sentence, the confirm label is "Archive".

- [ ] **Step 1: Failing tests**

```tsx
it('keeps the typed values when IAM refuses them', async () => {
  // CreateForm with an action that answers { ok: false, error: errorWith('conflict') }
  await user.type(screen.getByLabelText('Slug'), 'acme');
  await user.type(screen.getByLabelText('Name'), 'Acme');
  await user.click(screen.getByRole('button', { name: 'Create' }));
  expect(await screen.findByRole('alert')).toBeInTheDocument();
  expect(screen.getByLabelText('Slug')).toHaveValue('acme');
  expect(screen.getByLabelText('Name')).toHaveValue('Acme');
});
it('starts empty when the dialog opens again after a success', async () => {
  // create, wait for the close, open again:
  expect(screen.getByLabelText('Slug')).toHaveValue('');
});
```

  Add the confirm pattern for archive (toast "Archived.") and the toast "Organization created.".
  A restore has no confirm step and shows the toast "Restored.". A rename keeps the inline "Renamed.",
  because its form stays.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement.** `ManageControls` calls the toast in its wrapped action, because it stays
  mounted. A failure of a control that is no longer mounted still shows in the result region.
- [ ] **Step 4: Run again.** Expected: PASS. Change `lifecycle.spec.ts` to the `alertdialog`.
- [ ] **Step 5: Commit.** `feat(ts): confirm dialog and kept values in the IAM forms (SMA-1112)`

### Task A3: Members and invites

**Files:**
- Modify: `app/_components/{membership-form,user-picker}.tsx`; in `app/(console)/orgs/_members/`:
  `add-member-dialog`, `edit-roles-dialog`, `invite-dialog`, `invited-section`, `link-dialog`,
  `member-row-actions`, `members-view`, `role-save-failures` (`.tsx`), `invites.ts`
- Test: `tests/unit/{add-member-dialog,invite-dialog,invited-section,link-dialog,member-row-actions,members-view,members-invites}.test.*`,
  `tests/e2e/{members,invites}.spec.ts`

| Action | Step | Success |
|---|---|---|
| Add a member | form dialog | toast "Member added." |
| Edit roles, all saved | form dialog | toast "Roles saved." |
| Edit roles, some failed | form dialog | stays open with the list of failures |
| Remove a member | `ConfirmDialog`, "Remove" | toast "Member removed." |
| Cancel an invite | `ConfirmDialog`, "Cancel invite", cancel label "Keep invite" | toast "Invite cancelled." |
| Make a new link | `ConfirmDialog`, `tone="primary"` | the link view, no toast |
| Invite with a link | form dialog | the link view, no toast |

- [ ] **Step 1: Failing tests.** The confirm pattern for remove and cancel. After a success,
  `document.activeElement` is the heading of the section. No toast contains the link:

```tsx
expect(screen.getByTestId('toast-region')).not.toHaveTextContent('/invite/');
```

  In `members-invites.test.ts`: `linkText` gives "Made 30 Dec 2026", and "—" for an expired row. The
  invited table sorts by email and by expiry with `aria-sort`. It has no sort button when the list is cut.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement.** `inviteDateText` goes away. `linkText` no longer takes `now`. Delete the
  two local copies of the destructive class and the two local dialogs. The members table gets no sort.
- [ ] **Step 4: Run again,** with the two e2e specs. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): shared dialogs and messages for IAM members and invites (SMA-1112)`

### Task A4: Dead letters

**Files:**
- Modify: `app/(console)/dead-letters/{dead-letters-frame,bulk-replay-form}.tsx`
- Test: `tests/unit/{dead-letters-frame,bulk-replay-form}.test.tsx`, `tests/e2e/dead-letters.spec.ts`

- Discard uses one `ConfirmDialog` in `DeadLettersFrame`, with the text of `discardConfirmation(id)`.
  Toast: "Event discarded.".
- A single replay has no confirm step. Toast: the present success text.
- A bulk replay uses `ConfirmDialog` with `tone="primary"`. The scope sentence keeps the ISO bounds.
  The result has counts and the form stays, so it stays in `dead-letters-result`.
- Errors of a replay stay in the result region. The generation rule of the runner does not change.

- [ ] **Step 1: Failing tests.** The confirm pattern for discard. For the bulk replay, the dialog has
  the text `2026-09-19T00:00:00.000Z`, and the result region has the counts.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again,** with the e2e spec. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): shared confirm dialog for IAM dead letters (SMA-1112)`

### Task A5: Final task of part A

- [ ] Do the "Final task of each part". Also search the cluster specs for "Created.", "Archive" and
  "Confirm".
- [ ] **Commit.** `docs(ts): describe the UI patterns of the IAM console (SMA-1112)`

---

## Part B: Gateway console (SMA-1113)

All paths are relative to `ts/apps/gateway-console/`.

**Review Focus**
1. A delete is refused because models use the key: the dialog must name these models. Task B2.
2. A test result of a vendor key must stay on its row after a sort. Task B2.
3. A one-time token must never be in a toast, and a dialog must never hide it. Task B4.
4. The list of people is cut at 1000: no sort and no filter then. Task B3.

Order: B1, then B2. B3 and B4 can run in parallel with B2 after B1. B5 is the final task.

### Task B1: Titles, dates and the sections of the Models page

**Files:**
- Modify: `app/layout.tsx`, each `page.tsx` of the table, `app/_components/model-sections.tsx`,
  `app/(console)/models/block.tsx`, `app/(console)/models/copy.ts` (new texts)
- Test: `tests/unit/titles.test.ts` (new), `tests/unit/model-sections.test.tsx`

| Page (below `app/`) | Title |
|---|---|
| `(console)/overview/page.tsx` | Home |
| `(console)/orgs/[org]/page.tsx` | Organization |
| `(console)/orgs/[org]/keys/page.tsx` | API keys |
| `(console)/orgs/[org]/models/page.tsx` | Models · Organization |
| `(console)/orgs/[org]/playground/page.tsx` | Playground |
| `(console)/orgs/[org]/decision-trace/page.tsx` | Decision trace |
| `(console)/orgs/[org]/teams/[team]/page.tsx`, `…/models/page.tsx` | Team, Models · Team |
| `(console)/orgs/[org]/projects/[project]/page.tsx`, `…/models/page.tsx` | Project, Models · Project |
| `(approval)/approvals/[token]/page.tsx` | Approval request (exists) |

**The four tables.** `KeysSection`, `ModelsSection`, `GrantedSection` and `AvailableSection` keep their
names and props. The file gets `'use client'`, because it uses `useTableView`.

| Section | Columns (sortable: s) | Filter text |
|---|---|---|
| Keys | Name (s), Provider (s), Key ("ends in …"), Status (s), Used by (s, only with `showUsedBy`) | name, provider |
| Models | Name (s), Provider (s), Vendor model (s), API, Key (s), Status (s) | name, provider, vendor model |
| Granted | Name (s), Provider (s), Owner (s), Status (s) | name, provider, owner |
| Available | Name (s), Provider (s), Owner (s) | name, provider, owner |

- One record is one `<TableBody data-testid="model-row">` (or the present test id). Its first
  `<TableRow>` has the facts. The name cell is `<th scope="row">`.
- A second `<TableRow>` with one `colSpan` cell holds the price and limit line of a model, the base
  URL of a key, and `controls(row)`. Without any of these, there is no second row.
- The key of the `<TableBody>` is the present key, so a sort keeps the state of the controls.
- The empty text of a section does not change. With no filter match, the text is "Nothing matches
  this filter.".

- [ ] **Step 1: Failing tests**

```tsx
it('is a table with one body for each model, and sorts by name', async () => {
  render(<ModelsSection rows={[modelRow({ id: 'b', name: 'beta' }), modelRow({ id: 'a', name: 'alpha' })]} />);
  expect(screen.getByRole('table')).toBeInTheDocument();
  const names = (): (string | null)[] => screen.getAllByRole('rowheader').map((cell) => cell.textContent);
  expect(names()).toEqual(['beta', 'alpha']);
  await user.click(screen.getByRole('button', { name: 'Name' }));
  expect(names()).toEqual(['alpha', 'beta']);
  expect(screen.getByRole('columnheader', { name: 'Name' })).toHaveAttribute('aria-sort', 'ascending');
});
it('keeps the state of the controls of a row after a sort', async () => {
  // controls renders an uncontrolled <input aria-label={row.name} />; type in "beta", sort:
  expect(screen.getByLabelText('beta')).toHaveValue('typed');
});
it('shows the filter only for a long list', () => {
  // 10 rows: no searchbox. 11 rows: getByRole('searchbox', { name: 'Filter models' })
});
```

  Also: the title test with `APP_NAME = 'Paigasus AI Gateway'`, and an axe check of each table if the
  app has an axe helper. The "off" and "degraded" states of `block.tsx` are directly below the `h1`,
  so they keep level 2.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement.** Do not change `load.ts` or `view.ts`.
- [ ] **Step 4: Run again,** with `tests/e2e/models.spec.ts` and `playground-models.spec.ts`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): model and vendor key tables in the gateway console (SMA-1113)`

### Task B2: Vendor keys, models and grants

**Files:**
- Modify: `app/_components/{key-panel,key-form,model-panel,model-form,grant-panel,panel-action}.tsx`,
  `app/(console)/models/copy.ts`
- Test: `tests/unit/{key-panel,model-panel,grant-panel}.test.tsx`, `tests/e2e/{models,playground-models}.spec.ts`

| Action | Step | Success |
|---|---|---|
| Add or replace a key, add or edit a model | form above the list | toast, the present text |
| Enable or disable | none | inline, the row stays |
| Delete a key or a model, remove a grant | `ConfirmDialog` | toast, the present text |
| Save a grant | the panel stays | inline |

- The panel holds one `ConfirmDialog`. The description is the present question text.
- The dialog `error` is `<ResultMessage result={…} />`, so "used by models …" and "changed
  elsewhere" show there. The result region keeps the messages of enable and disable.
- After a delete, `onCloseAutoFocus` uses the present focus target (the result region).
- "Test" keeps `aria-disabled` and its own focus rule.

- [ ] **Step 1: Failing tests.** The confirm pattern for the three deletes. One refusal with
  `metadata.models = 'a,b'`: the dialog has the text "a, b". One key test result that stays on its
  row after a sort.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again,** with the e2e specs. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): shared confirm dialog for gateway models and keys (SMA-1113)`

### Task B3: People with model access

**Files:**
- Modify: `app/_components/people-model-access-section.tsx`
- Test: `tests/unit/people-model-access-block.test.tsx`, `tests/e2e/playground-people-model-access.spec.ts`

- Revoke uses `ConfirmDialog`. Toast: the present success text. Sort by name, filter "Filter people".
- With `flags.grantsTruncated`, the table has no sort button and no filter.
- The grant form is `<form action>`. Check that a refusal keeps the selected person, and add a test.

- [ ] **Step 1: Failing tests** for these points.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again,** with the e2e spec. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): shared table and dialog for people with model access (SMA-1113)`

### Task B4: Service accounts, API keys and the other forms

**Files:**
- Modify: `app/_components/{service-account-section,service-account-panel,service-account-frame,token-panel,playground,decision-trace-form}.tsx`,
  `app/(console)/service-accounts/{keys,load,view}.ts`
- Delete: `app/_components/confirm-button.tsx`, `tests/unit/confirm-button.test.tsx`. Do this in B5, when B2 and B3 are complete
- Test: `tests/unit/{service-account-section,service-accounts-block,service-account-panel-tools,token-panel,keys}.test.*`,
  `tests/e2e/{service-accounts,api-key-token}.spec.ts`

- Archive and revoke use `ConfirmDialog`. Toasts: the present success texts.
- Create a service account: the result has the link "Select it", so it stays inline. The create dialog
  keeps its present close rule.
- Issue a key: the token panel stays inline. Archive and revoke are not possible in a way that hides
  the token panel. The present rule for this stays.
- `formatDate(ms)` of `keys.ts` goes away. The loader passes milliseconds or null, and the cells render
  `<DateTime dateOnly value={…} />`. `keys.test.ts` loses the case of `formatDate`.
- The two tables get no sort and no filter, because the service pages them.

- [ ] **Step 1: Failing tests.** The confirm pattern for archive and revoke. A key row shows
  `18 Sep 2026`. After an issue, `toast-region` is empty and the token shows.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again,** with the e2e specs and the two token leak specs. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): shared dialogs and dates for gateway API keys (SMA-1113)`

### Task B5: Final task of part B

- [ ] Delete `confirm-button.tsx` and its test. Then do the "Final task of each part".
- [ ] **Commit.** `refactor(ts): remove the old confirm button of the gateway console (SMA-1113)`

---

## Part C: Agents console (SMA-1114)

All paths are relative to `ts/apps/agents-console/`.

**Review Focus**
1. An agent name with a right-to-left override character: it must not change the text around it, in a
   crumb, an `h1`, a cell and a dialog title. Task C1.
2. A draft that is not saved, and the user opens another file: "Keep editing" must keep the text and
   the focus. Task C3.
3. A timer whose zone the runtime does not know. Task C2.
4. A create that succeeds and then navigates: the toast must show on the next page. Task C4.

Order: C1 first, because the other tasks use its files. Then C2, C3 and C4 can run in parallel. C5 is the final task.

### Task C1: Titles, dates and bidi

**Files:**
- Modify: `app/layout.tsx`, each `page.tsx` of the table, `lib/time.ts`, `lib/crumbs.ts`,
  `lib/operator-view.ts` (only what the new `timeOf` type needs),
  `app/_components/{agent-table,agent-definition,inbox-table,event-table,run-table,pending-approvals,bind-inbox-view}.tsx`
- Test: `tests/unit/titles.test.ts` (new), `tests/unit/{time,crumbs,agent-definition,bind-inbox}.test.*`

| Page (below `app/(console)/`) | Title |
|---|---|
| `overview/page.tsx` | Home |
| `orgs/[org]/page.tsx` | Organization |
| `orgs/[org]/agents/page.tsx`, `agents/new/page.tsx`, `agents/[agent]/page.tsx` | Agents, Create agent, Agent |
| `orgs/[org]/inboxes/page.tsx`, `inboxes/[inbox]/page.tsx` | Inboxes, Inbox |
| `orgs/[org]/inboxes/[inbox]/events/[event]/page.tsx` | Event |
| `orgs/[org]/approvals/page.tsx` | Approvals |

**Interfaces:**
- `timeOf(value)` returns `string | null`, the ISO text of whole seconds. The visible text comes from
  `<DateTime>`. The component `Time` of `event-table.tsx` keeps its name and renders `<DateTime>`.
- `lib/crumbs.ts` produces `agentLabel(name: string): string`. It removes the bidi control characters
  and puts the name between U+2068 and U+2069, with the code that `inboxLabel` has now. `inboxLabel`
  uses it. Read the change of SMA-1109 first: if `Breadcrumbs` isolates each label, `agentLabel` only
  removes the control characters.

| Place | Change |
|---|---|
| `agents/[agent]/page.tsx`: crumb, `PageHeader` title | `agentLabel(name)` |
| `inboxes/[inbox]/page.tsx`: `PageHeader` title | `agentLabel(name)` |
| `agent-table.tsx` name cell, `agent-definition.tsx` name, `bind-inbox-view.tsx` dialog title | `<Untrusted>` |

- [ ] **Step 1: Failing tests**

```ts
it('removes bidi controls and isolates an agent name', () => {
  expect(agentLabel('a\u202Eb')).toBe('\u2068ab\u2069');
});
it('gives the ISO text of whole seconds', () => {
  expect(timeOf({ seconds: 1_700_000_000n })).toBe('2023-11-14T22:13:20Z');
});
```

  Also: the title test with `APP_NAME = 'Paigasus Agents'`. `agent-definition.test.tsx` expects
  `14 Nov 2023, 22:13 UTC`. An agent with an override character in its name renders in a `<bdi>` or
  an isolated text at each place of the table.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement.** Correct the e2e locators that match an exact `h1` name.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): titles, dates and isolated names in the agents console (SMA-1114)`

### Task C2: Timers

**Files:**
- Modify: `lib/operator-view.ts`, `lib/time.ts` (`zonedTimeOf` only), `app/_components/{timer-panel,timer-cancel,timer-rows,timer-copy}.*`
- Test: `tests/unit/{operator-view,timer-model,timer-panel,time}.test.*`, `tests/e2e/timers.spec.ts`

- `ZonedTime.text` is `22 Dec 2026, 08:00 UTC` for `utc` and `utc-fallback`. For `own` it is
  `22 Dec 2026, 08:00 UTC (22 Dec 2026, 09:00 Europe/Berlin)`. Build the second half from numeric
  `Intl` parts and the same month table form, so no ICU month name shows.
- The time lines stay plain strings. The server makes them.
- Cancel uses `ConfirmDialog`: confirm label `TIMER_COPY.cancelConfirm`, cancel label "Keep the timer". Toast: the
  present success text. Pause and resume stay inline, because the row stays.
- A `not-active` or `not-found` answer closes the dialog, and the present notice shows in the panel.

- [ ] **Step 1: Failing tests**

```ts
expect(zonedTimeOf({ seconds: 1_797_926_400n }, 'Europe/Berlin')?.text).toBe('22 Dec 2026, 08:00 UTC (22 Dec 2026, 09:00 Europe/Berlin)');
expect(zonedTimeOf({ seconds: 1_797_926_400n }, 'Not/AZone')).toEqual({ iso: '2026-12-22T08:00:00Z', text: '22 Dec 2026, 08:00 UTC', zone: 'utc-fallback' });
```

  Add a zone that moves the time to the next day, and the confirm pattern for cancel.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again,** with `timers.spec.ts`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): shared time format and dialog for timers (SMA-1114)`

### Task C3: Memory

**Files:**
- Modify: `app/_components/{memory-panel,memory-delete,memory-editor,memory-conflict,memory-files,memory-copy}.*`
- Test: `tests/unit/{memory-panel,memory-files}.test.tsx`, `tests/e2e/{memory,focus}.spec.ts`

- `mayLeave()` goes away. A new function `leave(next: () => void)` runs `next` at once when there is no
  draft. With a draft, it keeps `next` in state and opens a `ConfirmDialog`: title "Leave without
  saving?", description `MEMORY_COPY.confirmDiscard`, confirm label "Discard text", cancel label "Keep
  editing". The three callers (new file, open file, close) use it.
- After "Keep editing", the focus goes back to the control that asked. After "Discard text", the
  present focus effect of the panel decides.
- The `beforeunload` guard stays. It is the only browser dialog that is left.
- Delete uses `ConfirmDialog` with `MemoryDeleteText` as `children`. The test ids `memory-delete-cancel`
  and `memory-delete-confirm` go away. Toast: the present success text. Save stays inline.
- The files table gets sort by path and the filter "Filter files". The text button of a file stays.

- [ ] **Step 1: Failing tests**

```tsx
it('asks before it leaves a draft, and keeps the text', async () => {
  const confirm = vi.spyOn(window, 'confirm');
  // open a file, type "x", click another file
  const dialog = screen.getByRole('alertdialog', { name: 'Leave without saving?' });
  await user.click(within(dialog).getByRole('button', { name: 'Keep editing' }));
  expect(screen.getByRole('textbox', { name: TEXT_LABEL })).toHaveValue('old textx');
  expect(confirm).not.toHaveBeenCalled();
});
it('opens the other file after "Discard text"', async () => { /* the reader is called with the second path */ });
it('does not ask without a draft', async () => { /* no alertdialog, the reader is called at once */ });
```

  Add the confirm pattern for delete.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: e2e.** In `memory.spec.ts`, the row about "opening another file, a new file or closing"
  uses the `alertdialog`. Its `page.on('dialog')` list must stay empty. The `beforeunload` row does not
  change. Run both specs. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): confirm dialog for memory drafts and deletes (SMA-1114)`

### Task C4: Create, bind, replay and approvals

**Files:**
- Modify: `app/_components/{create-agent-form,create-agent-view,bind-inbox,bind-inbox-view,replay-button,replay-model}.tsx`,
  `app/(console)/orgs/[org]/agents/page.tsx` (its button classes)
- Test: `tests/unit/{create-agent-form,bind-inbox,replay-model}.test.tsx`,
  `tests/e2e/{agent-setup,replay-dialogs,replay-approve,pending-submit}.spec.ts`

- Create an agent: show the toast "Agent created.", then call `router.push` as now.
- Bind and replay keep their own `Dialog` and their inline messages. Only the buttons and the dates
  change.
- `replay-dialogs.spec.ts:122` expects `/received \d{1,2} [A-Z][a-z]{2} \d{4}, \d{2}:\d{2} UTC/`.

- [ ] **Step 1: Failing tests.** After a create, `router.push` was called one time and `toast-region` has
  "Agent created.". A refused create keeps all values and shows no toast.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again,** with the e2e specs. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): shared buttons and messages in the agent forms (SMA-1114)`

### Task C5: Final task of part C

- [ ] Do the "Final task of each part".
- [ ] **Commit.** `docs(ts): describe the UI patterns of the agents console (SMA-1114)`
