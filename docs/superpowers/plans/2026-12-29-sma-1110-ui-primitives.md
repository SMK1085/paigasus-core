# Shared UI primitives (SMA-1110) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the button, confirm dialog, date, toast and table parts that the three consoles need,
with no change to an app file.

**Architecture:** All parts are hand-written React components in `@paigasus/ui`. They know no
router, no zone and no service. Each old export stays, so the apps build as before.

**Tech Stack:** React 19, TypeScript, Tailwind v4, `radix-ui` (installed), vitest with Testing
Library, user-event and axe.

**Spec:** `docs/superpowers/specs/2026-12-29-sma-1107-console-ui-patterns-design.md`, sections 3 to
10. The spec holds the full prop types. Copy the names from it exactly.

## Global Constraints

- Write only the key SMA-1110 in commit messages and in the pull request. Do not write the key of
  the parent issue.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Commit messages: `feat(ts): …`, each line 100 characters or less, with the attribution trailer of
  your session.
- Only files under `ts/packages/paigasus-ui/` change. No file under `ts/apps/` changes.
- No `next/*` import, no `@paigasus/*` import, no new dependency, no shadcn CLI, no new token.
- `src/index.ts` has no `'use client'`. A component with no state, hook or handler has none.
- Do not copy the literal value of the source probe in `components/table.tsx`.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- No `--no-verify`, no amend followed by reset, no host software.
- Only Task 8 edits `src/index.ts`, `README.md`. The other tasks import from the file under test.

## Parallel task map

| Wave | Tasks | Reason |
|---|---|---|
| 1 | 1 Button, 2 dates, 3 toast, 4 table tools | No shared file |
| 2 | 5 confirm dialog, 6 state views and page header, 7 approval view | 5, 6 and 7 use Task 1. 7 also uses Task 2 |
| 3 | 8 exports, README, full check | Needs all |

Tasks of one wave can run at the same time, each in its own worktree or with separate commits.

## Review Focus

1. A date with an offset that moves it to another day, and a host in another time zone. Task 2.
2. A toast from a component that unmounts in the same commit. Task 3.
3. A double click on the confirm button, and Escape while the action runs. Task 5.
4. A `null` value in a descending sort, and a filter that hides every row. Task 4.
5. `SubmitButton` outside a `<form action>`: it must not throw, and the prop must work. Task 1.

---

### Task 1: `Button` and `SubmitButton`

**Files:**
- Create: `src/components/button.tsx`, `src/components/submit-button.tsx`
- Test: `tests/button.test.tsx`, `tests/submit-button.test.tsx`

(All paths in this plan are relative to `ts/packages/paigasus-ui/`.)

**Interfaces:**
- Produces: `Button`, `ButtonProps`, `ButtonVariant`, `SubmitButton`, `SubmitButtonProps` (spec
  section 4).
- `Button` passes `ref` and every other prop to the `<button>`, because Radix `asChild` needs them.
- `disabled` in the DOM is `disabled || pending`. With `pending`, `aria-busy` is `true`. Without it,
  the attribute is absent.

- [ ] **Step 1: Write the failing tests**

```tsx
// button.test.tsx
it('is a secondary button of type "button" by default', () => {
  render(<Button>Edit</Button>);
  const button = screen.getByRole('button', { name: 'Edit' });
  expect(button).toHaveAttribute('type', 'button');
  expect(button).toHaveClass('border-input', 'self-start', 'focus-visible:ring-1');
  expect(button).not.toHaveAttribute('aria-busy');
});
it.each([['primary', 'bg-primary'], ['danger', 'bg-destructive']] as const)('has the %s style', (variant, expected) => {
  render(<Button variant={variant}>Go</Button>);
  expect(screen.getByRole('button')).toHaveClass(expected);
});
it('keeps its name and is disabled and busy while pending', () => {
  render(<Button pending>Save</Button>);
  const button = screen.getByRole('button', { name: 'Save' });
  expect(button).toBeDisabled();
  expect(button).toHaveAttribute('aria-busy', 'true');
});
it('forwards the ref and works as the child of a dialog trigger', async () => {
  const ref = createRef<HTMLButtonElement>();
  render(<Dialog><DialogTrigger asChild><Button ref={ref}>Open</Button></DialogTrigger><DialogContent aria-describedby={undefined}><DialogTitle>T</DialogTitle></DialogContent></Dialog>);
  expect(ref.current?.tagName).toBe('BUTTON');
  await userEvent.click(screen.getByRole('button', { name: 'Open' }));
  expect(screen.getByRole('dialog', { name: 'T' })).toBeInTheDocument();
});

// submit-button.test.tsx
it('is busy while the action of its form runs', async () => {
  let finish = (): void => undefined;
  const action = (): Promise<void> => new Promise((resolve) => { finish = resolve; });
  render(<form action={action}><SubmitButton>Save</SubmitButton></form>);
  await userEvent.click(screen.getByRole('button', { name: 'Save' }));
  expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled();
  await act(async () => { finish(); });
  expect(screen.getByRole('button', { name: 'Save' })).toBeEnabled();
});
it('uses the pending prop outside a form', () => {
  render(<SubmitButton pending>Save</SubmitButton>);
  expect(screen.getByRole('button')).toHaveAttribute('aria-busy', 'true');
});
```

Add one axe check that renders the three variants and a pending button.

- [ ] **Step 2: Run them.** `pnpm -C ts/packages/paigasus-ui exec vitest run tests/button.test.tsx tests/submit-button.test.tsx`. Expected: FAIL, the modules do not exist.
- [ ] **Step 3: Implement.** `useFormStatus` comes from `react-dom`, which is a peer dependency.
- [ ] **Step 4: Run the tests again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): add Button and SubmitButton to the UI package (SMA-1110)`

---

### Task 2: Date text and `<DateTime>`

**Files:**
- Create: `src/lib/date-time.ts`, `src/components/date-time.tsx`
- Test: `tests/date-time.test.tsx`

**Interfaces:** `DateInput`, `formatDateTime`, `formatDate`, `DateTime`, `DateTimeProps` (spec
section 6). Use a month table and the `getUTC…` methods. Do not use `Intl` or `toLocale…`.

- [ ] **Step 1: Write the failing tests**

```tsx
it.each([
  ['2026-12-29T15:24:59.999Z', '29 Dec 2026, 15:24 UTC'],
  ['2026-09-05T00:07:00Z', '5 Sep 2026, 00:07 UTC'],
  ['2026-12-29T00:30:00+02:00', '28 Dec 2026, 22:30 UTC'],
  ['2026-12-17', '17 Dec 2026, 00:00 UTC'],
])('formats %s', (value, expected) => {
  expect(formatDateTime(value)).toBe(expected);
  expect(formatDateTime(new Date(value))).toBe(expected);
  expect(formatDateTime(Date.parse(value))).toBe(expected);
});
it('formats a date only', () => {
  expect(formatDate('2026-12-17')).toBe('17 Dec 2026');
  expect(formatDate('2026-12-17T23:59:59Z')).toBe('17 Dec 2026');
});
it.each(['', 'soon', '2026-12-29T15:24:00', '2026-13-01', Number.NaN, 8.7e15])('gives null for %s', (value) => {
  expect(formatDateTime(value)).toBeNull();
  expect(formatDate(value)).toBeNull();
});
it('renders a time element with the exact time', () => {
  render(<DateTime value="2026-12-29T15:24:59Z" />);
  const time = screen.getByText('29 Dec 2026, 15:24 UTC');
  expect(time.tagName).toBe('TIME');
  expect(time).toHaveAttribute('datetime', '2026-12-29T15:24:59Z');
  expect(time).toHaveAttribute('title', '2026-12-29T15:24:59Z');
});
it('renders the date part with dateOnly', () => {
  render(<DateTime value="2026-12-29T15:24:59Z" dateOnly />);
  expect(screen.getByText('29 Dec 2026')).toHaveAttribute('datetime', '2026-12-29');
});
it('renders the fallback, and no time element, for null and for a bad value', () => {
  const { container } = render(<><DateTime value={null} /><DateTime value="soon" fallback="Unknown" /></>);
  expect(container.querySelector('time')).toBeNull();
  expect(container).toHaveTextContent('—Unknown');
});
```

- [ ] **Step 2: Run.** `pnpm -C ts/packages/paigasus-ui exec vitest run tests/date-time.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.** Accept a text only if it is an ISO date, or an ISO date and time with `Z` or an offset. `Date.parse` alone reads a text with no zone as local time.
- [ ] **Step 4: Run twice,** plain and with `TZ=America/New_York` in front. Expected: PASS, PASS.
- [ ] **Step 5: Commit.** `feat(ts): add one date format to the UI package (SMA-1110)`

---

### Task 3: Toast

**Files:**
- Create: `src/components/toast.tsx`
- Test: `tests/toast.test.tsx`

**Interfaces:** `ToastProvider`, `ToastProviderProps`, `useToast`, `useToastAction` (spec section 7).

- `useToast()` returns a function with a stable identity.
- `useToastAction` returns the result of the action unchanged. A rejection passes through, with no
  toast.
- The class of the region must put it above `z-50`, the layer of the dialogs.

- [ ] **Step 1: Write the failing tests.** Use fake timers for the time cases, with `userEvent.setup({ advanceTimers: vi.advanceTimersByTime })`.

```tsx
function Send({ text }: { readonly text: string }): ReactElement {
  const toast = useToast();
  return <button type="button" onClick={() => { toast(text); }}>send {text}</button>;
}
it('has an empty live region before the first toast', () => {
  render(<ToastProvider>page</ToastProvider>);
  const region = screen.getByTestId('toast-region');
  expect(region).toHaveAttribute('aria-live', 'polite');
  expect(region).not.toHaveAttribute('role', 'status');
  expect(region).toBeEmptyDOMElement();
});
it('throws without a provider', () => {
  vi.spyOn(console, 'error').mockImplementation(() => undefined);
  expect(() => render(<Send text="a" />)).toThrow(/ToastProvider/);
});
it('shows a toast and removes it after 8 seconds', async () => {
  // click "send a"; then:
  expect(screen.getByTestId('toast-region')).toHaveTextContent('a');
  act(() => { vi.advanceTimersByTime(7_999); });
  expect(screen.getByTestId('toast-region')).toHaveTextContent('a');
  act(() => { vi.advanceTimersByTime(1); });
  expect(screen.getByTestId('toast-region')).toBeEmptyDOMElement();
});
it('shows three toasts at most and drops the oldest', async () => {
  // send a, b, c, d
  expect(screen.getByText('b')).toBeInTheDocument();
  expect(screen.queryByText('a')).toBeNull();
});
```

Also write these cases, each as its own test:
- The pointer on a toast stops its time. After the pointer leaves, the toast goes away.
- "Dismiss" removes only its toast, and `document.activeElement` was not moved by the toast itself.
- The same text two times gives two toasts.
- `useToastAction` with `useActionState`: the action resolves, and the parent removes the form in
  the same update. The toast shows. This is Review Focus 2.
- `messageOf` returns `null`: no toast, and the state has the result.
- With an open `Dialog`, the region has no ancestor with `aria-hidden="true"` and no such attribute.
- An axe check with one toast.

- [ ] **Step 2: Run.** `pnpm -C ts/packages/paigasus-ui exec vitest run tests/toast.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.** Clear each timer when the provider unmounts.
- [ ] **Step 4: Run again.** Expected: PASS, with no `act` warning.
- [ ] **Step 5: Commit.** `feat(ts): add a toast with its own live region (SMA-1110)`

---

### Task 4: Table sort and filter

**Files:**
- Create: `src/components/sortable-table-head.tsx`, `src/components/table-filter.tsx`, `src/lib/use-table-view.ts`
- Test: `tests/table-tools.test.tsx`

**Interfaces:** `SortDirection`, `SortableTableHead(Props)`, `FILTER_MIN_ROWS`, `TableFilter(Props)`,
`SortValue`, `TableViewOptions`, `TableView`, `useTableView` (spec section 8).

- `SortableTableHead` renders `TableHead` with a `<button>`. The name of the button is `label`.
  `aria-sort` is present only when `direction` is not null.
- `TableFilter` renders a labelled `<input type="search">`. With a value, an `aria-live="polite"`
  text says `3 of 12 shown`.

- [ ] **Step 1: Write the failing tests**

```tsx
type Row = { readonly id: string; readonly name: string; readonly size: number | null };
const ROWS: readonly Row[] = [
  { id: '1', name: 'key 10', size: 5 },
  { id: '2', name: 'Key 9', size: null },
  { id: '3', name: 'älter', size: 1 },
];
const OPTIONS = { columns: { name: (r: Row) => r.name, size: (r: Row) => r.size }, filterText: (r: Row) => r.name };
const ids = (view: { readonly rows: readonly Row[] }): string => view.rows.map((r) => r.id).join();

it('keeps the server order until the first sort', () => {
  const { result } = renderHook(() => useTableView(ROWS, OPTIONS));
  expect(ids(result.current)).toBe('1,2,3');
  expect(result.current.sortProps('name').direction).toBeNull();
});
it('sorts text with numbers and no case, and turns on the second click', () => {
  const { result } = renderHook(() => useTableView(ROWS, OPTIONS));
  act(() => { result.current.sortProps('name').onSort(); });
  expect(ids(result.current)).toBe('3,2,1');
  expect(result.current.sortProps('name').direction).toBe('ascending');
  act(() => { result.current.sortProps('name').onSort(); });
  expect(ids(result.current)).toBe('1,2,3');
});
it('keeps null last in both directions', () => {
  const { result } = renderHook(() => useTableView(ROWS, OPTIONS));
  act(() => { result.current.sortProps('size').onSort(); });
  expect(ids(result.current)).toBe('3,1,2');
  act(() => { result.current.sortProps('size').onSort(); });
  expect(ids(result.current)).toBe('1,3,2');
});
it('filters with no case and ignores outer white space', () => {
  const { result } = renderHook(() => useTableView(ROWS, OPTIONS));
  act(() => { result.current.setFilter('  KEY '); });
  expect(ids(result.current)).toBe('1,2');
});
```

Also write:
- New `rows` from the server keep the sort and the filter. Equal values keep the server order.
- The input array is not changed (freeze it).
- `SortableTableHead` in a full table: role `columnheader` with `aria-sort="descending"`, and the
  keyboard (Tab, Enter) calls `onSort`.
- `TableFilter`: null with `total={10}` and an empty value. Present with `total={11}`. Present with
  `total={10}` and a value, so a user can clear it. The count text shows only with a value.
- An axe check of a table with a filter and a sorted column.

- [ ] **Step 2: Run.** `pnpm -C ts/packages/paigasus-ui exec vitest run tests/table-tools.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): add sort headers and a filter for complete tables (SMA-1110)`

---

### Task 5: `ConfirmDialog`

**Files:**
- Create: `src/components/confirm-dialog.tsx`
- Test: `tests/confirm-dialog.test.tsx`

**Interfaces:**
- Consumes: `Button` (Task 1).
- Produces: `ConfirmDialog`, `ConfirmDialogProps` (spec section 5).

Use `AlertDialog` from `radix-ui`. Use the overlay and content classes of `dialog.tsx`, with the
same `duration-200` on both. The confirm button is a `Button`, not `AlertDialog.Action`: that part
closes the dialog on each click.

- [ ] **Step 1: Write the failing tests**

```tsx
function Harness(props: Partial<ConfirmDialogProps>): ReactElement {
  const [open, setOpen] = useState(false);
  return (
    <ConfirmDialog open={open} onOpenChange={setOpen} trigger={<Button>Delete</Button>} title="Delete key prod?" description="Models that use it stop." confirmLabel="Delete key" onConfirm={() => undefined} {...props} />
  );
}
it('opens with the focus on Cancel and has a name and a description', async () => {
  render(<Harness />);
  await userEvent.click(screen.getByRole('button', { name: 'Delete' }));
  const dialog = screen.getByRole('alertdialog', { name: 'Delete key prod?' });
  expect(dialog).toHaveAccessibleDescription('Models that use it stop.');
  expect(screen.getByRole('button', { name: 'Cancel' })).toHaveFocus();
  expect(screen.getByRole('button', { name: 'Delete key' })).toHaveClass('bg-destructive');
});
it('calls onConfirm and stays open', async () => {
  const onConfirm = vi.fn();
  render(<Harness onConfirm={onConfirm} />);
  await userEvent.click(screen.getByRole('button', { name: 'Delete' }));
  await userEvent.click(screen.getByRole('button', { name: 'Delete key' }));
  expect(onConfirm).toHaveBeenCalledTimes(1);
  expect(screen.getByRole('alertdialog')).toBeInTheDocument();
});
it('cannot close while pending', async () => {
  const onOpenChange = vi.fn();
  render(<Harness open pending onOpenChange={onOpenChange} trigger={undefined} />);
  await userEvent.keyboard('{Escape}');
  expect(onOpenChange).not.toHaveBeenCalled();
  expect(screen.getByRole('button', { name: 'Cancel' })).toBeDisabled();
  expect(screen.getByRole('button', { name: 'Delete key' })).toHaveAttribute('aria-busy', 'true');
});
```

With `exactOptionalPropertyTypes`, write the case with no trigger as its own render and not with
`undefined`. Also write:
- Escape and Cancel close it and return the focus to the trigger.
- `error` shows inside the dialog, and the confirm button is enabled again.
- `tone="primary"` has no `bg-destructive`.
- A controlled dialog with no trigger calls `onCloseAutoFocus`, and the handler can move the focus.
- An axe check with the dialog open.

- [ ] **Step 2: Run.** `pnpm -C ts/packages/paigasus-ui exec vitest run tests/confirm-dialog.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): add ConfirmDialog for destructive actions (SMA-1110)`

---

### Task 6: Heading levels and the page title

**Files:**
- Modify: `src/components/error-state.tsx`, `src/components/empty-state.tsx`, `src/components/page-header.tsx`
- Test: `tests/error-state.test.tsx`, `tests/empty-state.test.tsx`, `tests/page-header.test.tsx`

**Interfaces:**
- Consumes: `Button` (Task 1), for the retry button, with `variant="primary"`. Keep it centred.
- Produces: `ErrorStateProps.headingLevel?: 1 | 2 | 3`, `EmptyStateProps.headingLevel?: 1 | 2 | 3`.
  The default is 2 in both. The visible size does not change with the level.

- [ ] **Step 1: Write the failing tests**

```tsx
it.each([1, 2, 3] as const)('renders a heading of level %i', (level) => {
  render(<ErrorState title="Could not load" headingLevel={level} />);
  expect(screen.getByRole('heading', { level, name: 'Could not load' })).toBeInTheDocument();
});
it('has level 2 by default', () => {
  render(<ErrorState title="Could not load" />);
  expect(screen.getByRole('heading', { level: 2 })).toBeInTheDocument();
});
// empty-state.test.tsx: the same first test for EmptyState.
// page-header.test.tsx:
it('takes the direction of the title from its text', () => {
  render(<PageHeader title="שלום" />);
  expect(screen.getByRole('heading', { level: 1 })).toHaveAttribute('dir', 'auto');
});
```

- [ ] **Step 2: Run the three files.** Expected: FAIL for the new cases only.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): add heading levels and a title direction to the page parts (SMA-1110)`

---

### Task 7: The approval view

**Files:**
- Modify: `src/approval/approval-details.tsx`, `src/approval/state.ts`, `src/approval/decision-form.tsx`
- Test: `tests/approval-details.test.tsx`, `tests/approval-state.test.ts`, `tests/decision-form.test.tsx`

**Interfaces:**
- Consumes: `Button`, `DateTime`, `formatDateTime`.
- `APPROVAL_COPY.approvedAt` and `deniedAt` keep their signature `(decidedAt: string) => string`.
  `storedDecisionText` passes the formatted text. When `formatDateTime` gives null, it uses
  `approvedNoTime` or `deniedNoTime`.
- "Expires at" renders `<DateTime value={approval.expiresAt} fallback={APPROVAL_COPY.expiresUnknown} />`.
- Approve is `variant="primary"`, Deny is `variant="secondary"`. Both are type submit, keep
  `name="decision"`, and are disabled while the action runs. Only the pressed button has `pending`.

- [ ] **Step 1: Write the failing tests**

```tsx
// approval-state.test.ts: `row` is the fixture of this file
expect(storedDecisionText({ ...row, decision: 'approve', decidedAt: '2026-12-18T10:00:00Z' })).toBe('This request was approved at 18 Dec 2026, 10:00 UTC.');
expect(storedDecisionText({ ...row, decision: 'deny', decidedAt: 'soon' })).toBe(APPROVAL_COPY.deniedNoTime);
// approval-details.test.tsx
expect(screen.getByTestId('approval-expires')).toHaveTextContent('18 Dec 2026, 10:00 UTC');
// decision-form.test.tsx: press Approve with an action that does not resolve
expect(screen.getByRole('button', { name: 'Approve' })).toHaveAttribute('aria-busy', 'true');
expect(screen.getByRole('button', { name: 'Deny' })).toBeDisabled();
expect(screen.getByRole('button', { name: 'Deny' })).not.toHaveAttribute('aria-busy');
```

- [ ] **Step 2: Run the three files.** Expected: FAIL for the new cases.
- [ ] **Step 3: Implement.** `phaseOf` still reads the raw ISO text. Change the present raw ISO
  expectations of these tests to the new format, and no other expectation.
- [ ] **Step 4: Run again,** with `tests/approval-structure.test.ts`. Expected: PASS. Check that the
  submitted form still has `decision=approve`: the test of the form data exists already.
- [ ] **Step 5: Commit.** `feat(ts): use the shared dates and buttons in the approval view (SMA-1110)`

---

### Task 8: Exports, README and the full check

**Files:**
- Modify: `src/index.ts`, `README.md`
- Test: `tests/exports.test.ts` (new)

- [ ] **Step 1: Write the failing test**

```ts
import * as ui from '../src/index';
it.each(['Button', 'SubmitButton', 'ConfirmDialog', 'formatDateTime', 'formatDate', 'DateTime', 'ToastProvider', 'useToast', 'useToastAction', 'SortableTableHead', 'TableFilter', 'FILTER_MIN_ROWS', 'useTableView', 'PRIMARY_BUTTON_CLASS', 'SECONDARY_BUTTON_CLASS'])('exports %s', (name) => {
  expect(ui).toHaveProperty(name);
});
```

- [ ] **Step 2: Run it.** Expected: FAIL for each new name, PASS for the two classes.
- [ ] **Step 3: Export** each component, function and type of the spec sections 4 to 8.
- [ ] **Step 4: README.** Add one section for each part: when to use it, and the rule of spec section
  5, 7 or 8 that a caller can break. Say that the two class strings are old and will go away.
- [ ] **Step 5: Full check**

```bash
pnpm -C ts/packages/paigasus-ui exec vitest run
pnpm -C ts/packages/paigasus-ui exec tsc --noEmit
TSESTREE_SINGLE_RUN=false pnpm -C ts/packages/paigasus-ui exec eslint .
pnpm -C ts exec prettier --check packages/paigasus-ui
for app in iam gateway agents; do pnpm -C ts/apps/$app-console exec tsc --noEmit && pnpm -C ts/apps/$app-console exec vitest run; done
git grep -nE "20[0-9]{2}-[0-9]{2}-[0-9]{2}T" -- 'ts/apps/*/tests/e2e/approval*' 'ts/apps/gateway-console/tests'
```

Expected: all green. An app test that shows a raw approval time is the one allowed reason to edit an
app **test** file. Name it in the pull request.
- [ ] **Step 6: Commit.** `feat(ts): export the shared UI primitives (SMA-1110)`
