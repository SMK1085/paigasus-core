# One set of UI patterns for the three consoles

- **Date:** 2026-12-29
- **Linear:** SMA-1107 (sub-issues SMA-1108 to SMA-1114)
- **Base:** `main` at `01914bd4`
- **Status:** Written for the coordinator. The decisions in section 3 are the coordinator's, not the user's.
- **Touches:** `ts/packages/paigasus-ui`, `ts/packages/paigasus-app-shell`, one function in
  `ts/packages/paigasus-console-core`, the three console apps. No proto, Rust or RPC change.

Path short forms: `UI/` = `ts/packages/paigasus-ui/src/`, `SHELL/` = `ts/packages/paigasus-app-shell/src/`,
`IAM/`, `GW/`, `AG/` = `ts/apps/{iam,gateway,agents}-console/`.

## Why

The consoles now have one navigation rule and one page frame (SMA-1093). The parts inside the frame
still differ. The code shows these differences:

- There is no button component. Two class strings exist, and neither has a focus style. Destructive
  buttons use three different styles.
- A destructive action asks in four ways: a dialog, two inline two-step patterns and
  `window.confirm`. Some actions do not say that they worked.
- Six date formats are visible. Two of them are raw ISO text.
- The error views, the organization switcher and the tool grant panel are copied between apps, and
  some copies differ. No app has its own 404 page.
- Most pages have the same browser tab title.
- The model and vendor key lists are not tables. No table can sort or filter in the browser.
- The IAM create form loses the typed values when IAM refuses them.

## Goals

- Each pattern has one component or one function, and the three apps use it.
- A user sees the same confirm step, date format, success message and error view in each console.
- Each route has its own tab title. A missing page shows a Paigasus 404 view with a way back.

## Non-goals

- No new RPC, no server-side sort, no change to a Rust service or a proto file.
- No `loading.tsx` and no navigation progress indicator.
- No new page and no change to the navigation rules of SMA-1093.
- No visual redesign. The tokens stay the same.
- SMA-1108 (docs) and SMA-1109 (breadcrumb prefetch, breadcrumb bidi, `aria-current`) are separate
  pull requests that are already in work. This design only depends on them.

## Anti-goals

- No page with two `h1` elements.
- No status change from 403 or 404 to 200. No Suspense boundary above a page under `(console)`.
- No call for each item of a list. No prefetch of an expensive page.
- No secret in a toast: no token, no key, no invite link.
- No sort control on a list that shows only a part of the data.
- No client component that imports a Server Action where a structure test forbids it (SMA-976).

## Constraints from the code

| Constraint | Source |
|---|---|
| `@paigasus/ui` imports React only. No `next/*`, no other `@paigasus/*` package, type imports included | `ts/packages/paigasus-next-config/src/eslint.mjs`, `UI/../tests/no-next-imports.test.ts` |
| `@paigasus/app-shell` may import only `@paigasus/ui`, `@paigasus/auth/client`, `@paigasus/discovery/types` and `/client` | rule `paigasus/boundaries/app-shell` |
| In app-shell, each `.tsx` has `'use client'` and no `.ts` has it | `tests/structure/source-shape.test.ts` |
| `@paigasus/console-core` is server-only and has no React component | its `index.ts` and its boundary rule |
| A function cannot cross from a server component to a client component, a Server Action excepted | React |
| A page returns a resolved tree, so `PageError` and `SectionError` are awaited | `error-tail.tsx` in each app |

## 3. The decisions and their alternatives

The coordinator made each decision. "Refined" marks a detail that this design adds.

### 3.1 Feedback after an action

| Option | For | Against |
|---|---|---|
| Inline status only | No new part. Tests use it today | The text goes away with the dialog or the row |
| Toast for all results | One place | An error is far from its field, and it goes away |
| **Toast when the form goes away, inline otherwise** | The text survives, and an error stays at its cause | Two places, so a rule is necessary |

**Choice:** the third option, with an own component and no dependency.

**Refined:** a success result that holds a link, a token or a list of partial failures stays inline.
Examples are "Select it" after a service account create, a new API key, an invite link and a
partial role save. A toast goes away, and the user needs these.

### 3.2 Confirm step

| Option | For | Against |
|---|---|---|
| Inline two-step button | No overlay | Moves the layout, and the focus rules are written by hand |
| `window.confirm` | No code | No style, no detail text, blocks the page |
| **`ConfirmDialog`** | One look, focus trap and Escape from Radix | A dialog hides the page behind it |

**Choice:** `ConfirmDialog` for each destructive action.

**Refined:** it uses Radix `AlertDialog` (in the installed `radix-ui` package), because a click
outside must not close it. It stays open until the answer arrives. Two dialogs that are forms and
not only a question keep their own `Dialog`: replay (`replay-button.tsx`) and bind
(`bind-inbox.tsx`).

### 3.3 Dates

| Option | For | Against |
|---|---|---|
| Browser zone and locale | Known to the user | Server and browser text differ, so hydration fails |
| ISO text | Exact | Hard to read |
| **`29 Dec 2026, 15:24 UTC`** | One text on server and browser, and the zone is visible | The user converts the zone |

**Choice:** the third option, in `<time>`.

**Refined:**
- The month names come from a table in the code, not from `Intl`. ICU versions give "Sep" or "Sept".
- A date inside a sentence that a copy function builds is plain text in the same format. Examples
  are the approval sentences, the timer lines and "Last saved by …".
- The title of `<time>` holds the exact ISO time, because audit and dead letter pages need seconds.
- A text that repeats an **input value** stays ISO: the parked filters and the scope sentence of
  the bulk replay. The user must be able to compare it with the input.
- A schedule with its own zone shows UTC first and its own time in parentheses:
  `29 Dec 2026, 08:00 UTC (29 Dec 2026, 09:00 Europe/Berlin)`. The own zone is a feature of the
  timer view, and the decision does not mention it. See "Open questions".

### 3.4 Pending state

| Option | For | Against |
|---|---|---|
| `loading.tsx` | Fast first paint | Next sends status 200 before `forbidden()`. The 403 is lost |
| Progress bar for navigation | Visible on slow pages | Needs a spike, and no proof exists |
| **Pending submit buttons** | Safe, local | A slow navigation has no sign |

**Choice:** the third option. `useFormStatus` works only below `<form action>`. A form with
`onSubmit` passes `pending` as a prop.

### 3.5 Sort and filter

| Option | For | Against |
|---|---|---|
| Sort each list in the browser | Easy | A sort of one server page gives a wrong picture |
| Sort in the services | Correct | New RPC fields in Rust |
| **Only lists that load completely** | Correct with no RPC change | Long paged lists get nothing |

**Choice:** the third option. Section 9 lists the tables.

### 3.6 Home of the shared error views

| Option | For | Against |
|---|---|---|
| `@paigasus/ui` | All apps use it | No `next/navigation`, no zone, no sign-in link |
| A new package `@paigasus/console-ui` | May import the SDK and console-core | New package, new Moon project, new boundary rule, for about 100 lines |
| Relax the app-shell boundary | One home for all | The rule keeps the SDK out of the browser bundle |
| **`@paigasus/app-shell`, with thin adapters in the apps** | The rule stays. All markup is in one place | Each app keeps some short files |

**Choice:** the last option.

**Refined:** `paigasus/boundaries/app-shell` forbids `@paigasus/sdk` and `@paigasus/console-core`,
type imports included. So the views take plain props. The code that reads a `PaigasusError` or a
request header stays in each app. The three `error-copy.ts` files stay too, because their words differ
on purpose.

## 4. Buttons (`@paigasus/ui`)

`UI/components/button.tsx`, no directive:

```ts
export type ButtonVariant = 'primary' | 'secondary' | 'danger';
export type ButtonProps = ComponentPropsWithRef<'button'> & {
  /** Default 'secondary'. */
  readonly variant?: ButtonVariant;
  /** The action runs: the button is disabled, has aria-busy and shows a spinner. */
  readonly pending?: boolean;
};
export function Button(props: ButtonProps): ReactElement;
```

`UI/components/submit-button.tsx`, `'use client'`:

```ts
export type SubmitButtonProps = Omit<ButtonProps, 'type'>;
/** Default variant 'primary'. pending = the prop, or useFormStatus().pending. */
export function SubmitButton(props: SubmitButtonProps): ReactElement;
```

- `Button` has `type="button"` as its default. A missing type is a submit in HTML.
- The name of the button does not change while it is pending. The spinner is `aria-hidden` and
  stops with `motion-reduce`.
- All variants have a hover style and `focus-visible:ring-1 focus-visible:ring-ring`. They keep
  `self-start`, `px-3 py-1.5 text-sm font-medium rounded-pgs` and `disabled:opacity-50`. They also
  have `aria-disabled:opacity-50`.
- `pending` sets the native `disabled`, as today. A caller that moves the focus after an action
  keeps its own focus code.
- `DialogTrigger` and `DialogClose` use `asChild` with a `Button`.
- Use `danger` only for the button that does the destructive action, in the `ConfirmDialog`. The
  button that opens the dialog is `secondary`.
- `PRIMARY_BUTTON_CLASS` and `SECONDARY_BUTTON_CLASS` stay until the cleanup.

Text buttons that look like a link and icon buttons do not change.

## 5. `ConfirmDialog` (`@paigasus/ui`)

`UI/components/confirm-dialog.tsx`, `'use client'`:

```ts
export type ConfirmDialogProps = {
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  /** One element, for example a Button. Omit it when a parent opens the dialog for a row. */
  readonly trigger?: ReactElement;
  readonly title: ReactNode;
  /** Says what happens, and names the object. */
  readonly description: ReactNode;
  /** More content below the description, for example a warning. */
  readonly children?: ReactNode;
  readonly confirmLabel: string;
  readonly cancelLabel?: string; // 'Cancel'
  readonly tone?: 'danger' | 'primary'; // 'danger'
  readonly pending?: boolean;
  /** A refusal of the action. The caller renders the alert. */
  readonly error?: ReactNode;
  readonly onConfirm: () => void;
  readonly onCloseAutoFocus?: (event: Event) => void;
  readonly 'data-testid'?: string;
};
export function ConfirmDialog(props: ConfirmDialogProps): ReactElement;
```

Rules:

1. The first focus is on Cancel. Escape and Cancel close the dialog. A click outside does not.
2. While `pending` is true, both buttons are disabled, and Escape does not close the dialog.
3. `onConfirm` does not close the dialog. The caller closes it after a success and calls the toast.
   After a refusal the dialog stays open and shows `error`. The caller clears `error` when it opens
   the dialog again.
4. A list has **one** `ConfirmDialog`, in the parent of the rows, with the row in state. A dialog
   inside a row unmounts when the row goes away. The caller keeps the row in state while the dialog
   closes, so the text does not change during the animation.
5. If the row goes away, `onCloseAutoFocus` moves the focus to the heading of the section.
6. Each trigger in a list has an accessible name with the object, for example "Delete key prod".

## 6. Dates (`@paigasus/ui`)

`UI/lib/date-time.ts`, no directive. `UI/components/date-time.tsx`, no directive.

```ts
/** An ISO text with a zone, an ISO date, a Date, or epoch milliseconds. */
export type DateInput = string | number | Date;
export function formatDateTime(value: DateInput): string | null; // '29 Dec 2026, 15:24 UTC'
export function formatDate(value: DateInput): string | null;     // '29 Dec 2026'

export type DateTimeProps = {
  readonly value: DateInput | null;
  readonly dateOnly?: boolean;
  /** Shown for null and for a value that is not a time. Default '—'. */
  readonly fallback?: ReactNode;
  readonly className?: string;
};
export function DateTime(props: DateTimeProps): ReactElement;
```

Exact rules:

| Rule | Example |
|---|---|
| Day with no leading zero, three-letter English month, four-digit year | `5 Sep 2026` |
| 24-hour time with two digits each, then ` UTC` | `5 Sep 2026, 00:07 UTC` |
| Always UTC. An offset is converted | `2026-12-29T00:30:00+02:00` → `28 Dec 2026, 22:30 UTC` |
| Seconds are cut, not rounded | `15:24:59` → `15:24` |
| `''`, a wrong text, a date and time with no zone, a year outside 0 to 9999 | `null` |
| An ISO date `2026-12-17` is midnight UTC | `17 Dec 2026` |

`<DateTime>` renders `<time dateTime={iso} title={iso}>`. `iso` is `toISOString()` without `.000`.
With `dateOnly`, `iso` is the date part.

## 7. Toast (`@paigasus/ui`, mounted by `@paigasus/app-shell`)

`UI/components/toast.tsx`, `'use client'`:

```ts
export type ToastProviderProps = { readonly children: ReactNode };
export function ToastProvider(props: ToastProviderProps): ReactElement;
/** Throws when there is no ToastProvider. */
export function useToast(): (message: string) => void;
/** Wraps an action of useActionState. Shows messageOf(result) when it is not null. */
export function useToastAction<S>(
  action: (previous: S, form: FormData) => Promise<S>,
  messageOf: (result: S) => string | null,
): (previous: S, form: FormData) => Promise<S>;
```

**Where it mounts.** `AppShell` renders `ToastProvider` around the whole shell (SMA-1111). The shell
belongs to the `(console)` layout, so it stays mounted through `router.push`, `router.refresh` and
a revalidation. The public, invite and approval pages have no provider and use no toast.

**How a server action result reaches it.** The client code that calls the action also calls the
toast, when the promise resolves. `useToastAction` does this for `useActionState`. Do not call the
toast in an effect that reads the state. The revalidation of a successful action can remove the
component in the same commit, and the effect then never runs.

**Redirect.** A Server Action of the consoles never redirects (`actions-structure.test.ts`). The
client shows the toast and then calls `router.push`. A hard navigation (another zone, sign-in, sign-out)
loses the toast, so do not show one before it.

**Behaviour.**
- The region is always in the DOM, at the bottom right, above dialogs. It has `aria-live="polite"`
  and `data-testid="toast-region"`. It has no `role="status"`: many e2e tests look for that role.
- `aria-live` also keeps the region out of the `aria-hidden` of an open Radix dialog.
- A toast goes away after 8 seconds. The time stops while the pointer or the focus is on it.
- A "Dismiss" button closes it. At most three toasts are visible, and the oldest goes away first.
- A toast never takes the focus. It has one plain sentence, and no link.

## 8. Table tools (`@paigasus/ui`)

`UI/components/sortable-table-head.tsx`, `UI/components/table-filter.tsx` and
`UI/lib/use-table-view.ts`, each `'use client'`:

```ts
export type SortDirection = 'ascending' | 'descending';
export type SortableTableHeadProps = Omit<ComponentPropsWithoutRef<'th'>, 'children' | 'aria-sort'> & {
  readonly label: string;
  /** null when another column sorts the table. */
  readonly direction: SortDirection | null;
  readonly onSort: () => void;
};
export function SortableTableHead(props: SortableTableHeadProps): ReactElement;

export const FILTER_MIN_ROWS = 10;
export type TableFilterProps = {
  /** For example 'Filter models'. */
  readonly label: string;
  readonly value: string;
  readonly onValueChange: (value: string) => void;
  readonly shown: number;
  readonly total: number;
};
/** null while total <= FILTER_MIN_ROWS and the value is empty. */
export function TableFilter(props: TableFilterProps): ReactElement | null;

export type SortValue = string | number | null;
export type TableViewOptions<T, K extends string> = {
  readonly columns: Readonly<Record<K, (row: T) => SortValue>>;
  readonly filterText?: (row: T) => string;
};
export type TableView<T, K extends string> = {
  readonly rows: readonly T[];
  readonly sortProps: (column: K) => Pick<SortableTableHeadProps, 'direction' | 'onSort'>;
  readonly filter: string;
  readonly setFilter: (value: string) => void;
};
export function useTableView<T, K extends string>(rows: readonly T[], options: TableViewOptions<T, K>): TableView<T, K>;
```

- The first render keeps the order of the server. The first click sorts ascending, the next click
  descending. A click on another column starts ascending.
- Text compares with one `Intl.Collator('en', { numeric: true, sensitivity: 'base' })`. A date
  column sorts by its ISO text or its number, never by the visible text. `null` is last in both
  directions. Equal rows keep the server order.
- The filter is a case-insensitive "contains" on `filterText`. White space at the ends is ignored.
- The filter does not change the URL. It is lost on a reload.
- When nothing matches, the caller shows `EmptyState` with "Nothing matches this filter." and keeps
  the filter visible.

## 9. Which tables qualify

| Table | Sort | Filter | Reason |
|---|---|---|---|
| GW vendor keys, models, granted models, available models | yes | yes | The loader reads the full list |
| GW people with model access | yes, unless `grantsTruncated` | same | Loads at most 1000 grants and says when it cuts |
| IAM invited people | yes, unless cut at 1000 | no | The members filter of the page already filters it |
| AG memory files | yes | yes | One answer holds all files |
| IAM organizations, teams, projects, users, audit, dead letters | no | no new one | The server pages them |
| IAM members | no | no new one | The URL filter works on the server, and the page shows a slice |
| GW service accounts, API keys | no | no | The server pages them |
| AG agents, inboxes, events, runs, timers, approvals | no | no | The server pages them |
| AG "Needs attention" | no | no | It shows only the first page of the list |

The gateway model lists become tables in SMA-1113. A record is one `<TableBody>` with one or two
rows: the facts, and below them the controls of the record over the full width. The test id of the
record (`model-row`, `model-key-row`) moves to that `<TableBody>`, so the e2e locators work.

## 10. Headings and bidi (`@paigasus/ui`)

- `ErrorState` and `EmptyState` take `headingLevel?: 1 | 2 | 3`. The default stays 2.
- A view that is the whole page uses 1. A view inside a card uses 3. `PageError` always replaces the
  full page, so the page has one `h1`. The callers were checked: each one returns it early.
- The `h1` of `PageHeader` gets `dir="auto"`. A name in a right-to-left script then does not change
  the order of the text around it.
- `ApprovalDetails`, `storedDecisionText` and `DecisionForm` use the new date text and `Button`.

## 11. Error views and shared components (`@paigasus/app-shell`)

New files in `SHELL/errors/`. Each `.tsx` has `'use client'`.

```ts
// error-reference.tsx
export function CorrelationReference(props: { readonly id: string | null }): ReactElement | null;
export type SignInAgainProps = { readonly returnTo: string | null; readonly newTab?: boolean };
export function SignInAgain(props: SignInAgainProps): ReactElement; // `${basePath}/auth/login`

// error-views.tsx
export type ErrorViewProps = {
  readonly presentation: string;
  readonly title: string;
  readonly body: string;
  /** 'empty' for a state that is not a fault. Default 'error'. */
  readonly tone?: 'error' | 'empty';
  /** The reference or the sign-in link. */
  readonly tail?: ReactNode;
};
export function PageErrorView(props: ErrorViewProps): ReactElement;    // h1, test id page-error
export type SectionErrorViewProps = ErrorViewProps & { readonly headingLevel?: 2 | 3 }; // default 3
export function SectionErrorView(props: SectionErrorViewProps): ReactElement; // test id section-error
export type FormErrorViewProps = {
  readonly presentation: string;
  readonly message: string;
  readonly detail?: string | undefined;
  readonly correlationId: string | null;
};
/** role="alert". 'relogin' shows SignInAgain with the current path. Test id form-error. */
export function FormErrorView(props: FormErrorViewProps): ReactElement;
export type BackLink = { readonly href: string; readonly label: string };
export type ForbiddenViewProps = { readonly title: string; readonly body: string; readonly correlationId: string | null; readonly back: BackLink };
export function ForbiddenView(props: ForbiddenViewProps): ReactElement; // h1, test id forbidden-view
export function NotFoundView(props: { readonly back: BackLink }): ReactElement; // h1, test id not-found-view
export type ConsoleErrorViewProps = { readonly title: string; readonly body: string; readonly digest?: string | undefined; readonly retry: () => void };
export function ConsoleErrorView(props: ConsoleErrorViewProps): ReactElement; // h1, test id console-error

// root-views.tsx: no ZoneProvider is above these. Plain <a>, no hook of the zone.
export type RootErrorViewProps = ConsoleErrorViewProps & { readonly homeHref: string };
export function RootErrorView(props: RootErrorViewProps): ReactElement; // <main>, test id root-error
export function RootNotFoundView(props: { readonly homeHref: string }): ReactElement; // <main>, test id root-not-found
```

The words of the 404 view: title "Page not found". Text "The page does not exist, or you cannot see
it." The second half is necessary: some pages answer 404 to hide that an object exists.

**What stays in each app:** `page-error.tsx`, `section-error.tsx`, `error-tail.tsx` and
`form-error.tsx` as short adapters, `error-copy.ts`, and `global-error.tsx`. The last one runs when
the root layout failed. It must not depend on a shared package.

**404 files in each app:**
- `app/(console)/not-found.tsx` renders `NotFoundView` inside the shell, for `notFound()` in a page.
- `app/not-found.tsx` renders `RootNotFoundView`, for an unknown URL. Next can prerender it, so it
  reads no configuration and no request header.
- The status stays 404. An unknown URL with no session still goes to the sign-in page first.

**Organization switcher.** `SHELL/shell/org-switcher-shell.tsx` exports `OrgSwitcherShell`,
`OrgSwitcherShellProps` and `OrgSwitcherOrg`. It is the gateway version, which passes `orgId`. This
changes nothing in IAM, because no IAM menu entry has `orgSuffix`. `orgSwitcherItems` stays internal.

**Tool grant panel.** `SHELL/tool-grants/copy.ts` (`TOOLS_COPY`, `ToolGrantNoun`) and
`SHELL/tool-grants/tool-grant-panel.tsx`:

```ts
export type ToolGrantResult<E> = { readonly ok: true } | { readonly ok: false; readonly error: E };
export type ToolGrantFormAction<E> = (previous: ToolGrantResult<E> | null, form: FormData) => Promise<ToolGrantResult<E> | null>;
export type ToolGrantPanelActions<E> = { readonly save: ToolGrantFormAction<E>; readonly inherit: ToolGrantFormAction<E> };
export type ToolGrantPanelProps<E> = {
  readonly view: ToolGrantPanelView;
  readonly noun: ToolGrantNoun;
  /** An h3 above the panel, for example 'Tools of key pk_12'. */
  readonly heading?: string;
  /** The name of the subject for the confirm dialog, when the page shows no panel heading. */
  readonly subjectName?: string;
  readonly actions: ToolGrantPanelActions<E>;
  readonly renderError: (error: E) => ReactNode;
};
export function ToolGrantPanel<E>(props: ToolGrantPanelProps<E>): ReactElement;
```

`ToolGrantPanelView` is a structural copy of the fields that the panel reads from `ToolGrantOk`. The
compiler checks the two at the call in each app. Each app keeps a client wrapper that passes
`renderError`, because a server page cannot pass that function. `refreshesAfterToolGrant` moves to
`@paigasus/console-core`. The parity test and its two Moon inputs go away.

## 12. Tab titles

- The root layout of each app: `title: { default: 'Paigasus IAM', template: '%s · Paigasus IAM' }`.
  The names of the other apps are "Paigasus AI Gateway" and "Paigasus Agents".
- Each page: `export const metadata: Metadata = { title: 'Members · Organization' };`.
- Titles are static. There is no `generateMetadata`. A title with an object name needs a call, and
  its effect on the 403 and 404 status is not measured.
- `forbidden.tsx` exports the title "Access denied" and `(console)/not-found.tsx` "Page not found".
  These titles do not reach the tab. See section 12.1.
- `app/not-found.tsx` is on the level of the root layout. A template does not apply to its own level,
  so this file uses `title: { absolute: 'Page not found · Paigasus IAM' }`.
- The exact titles are in the adoption plan.

### 12.1 Records from the build (SMA-1111)

**Titles of the in-shell 403 and 404 views.** Measured with Next 16.5.3 on the built apps, in each
of the three consoles. A page body calls `forbidden()` or `notFound()`. The status is 403 or 404 and
the view shows. The `metadata` of `(console)/forbidden.tsx` and of `(console)/not-found.tsx` has no
effect: the tab keeps the title of the root layout. The title of `app/not-found.tsx` does work.
In Next 16.5.3, `dist/lib/metadata/metadata.js` resolves the metadata of an error file only when the
metadata resolution itself throws, or for the error route.

The two `metadata` exports stay in the code. They have no effect now and do no harm. No test asserts
these two titles. Not measured: the tab title of a 403 or 404 answer of a page that has its own
`metadata`. That title can show, so the issue that adds page titles must measure it.

**A version conflict in the tool grant confirm.** A refusal with a version conflict refreshes the
page. The confirm dialog then closes, the refusal shows in the panel, and the focus goes to it. This
is an exception to rule 3 of section 5. An open dialog would let the user confirm again against data
that the user did not see.

## 13. Ownership, order and pull requests

| Issue | Owns |
|---|---|
| SMA-1108 | Docs only |
| SMA-1109 | `SHELL/shell/breadcrumbs.tsx`, `SHELL/nav/*` |
| SMA-1110 | `ts/packages/paigasus-ui/**` |
| SMA-1111 | `ts/packages/paigasus-app-shell/**`; `tool-grants` in console-core; in each app the error files, `not-found`, `org-switcher`, `(console)/layout.tsx`, the tool grant files and their tests |
| SMA-1112 | `ts/apps/iam-console/**` after SMA-1111 |
| SMA-1113 | `ts/apps/gateway-console/**` after SMA-1111 |
| SMA-1114 | `ts/apps/agents-console/**` after SMA-1111 |

Order: SMA-1108 at any time. SMA-1109, then SMA-1110, then SMA-1111. Then SMA-1112, SMA-1113 and
SMA-1114 in parallel. Then the cleanup.

- The three adoption pull requests share no file. None of them edits `ts/packages/**`. A missing
  feature of a primitive goes into its own small pull request on `paigasus-ui`.
- SMA-1110 and SMA-1111 change no behaviour that an adoption must undo. Each merge leaves all three
  apps complete.
- Visible changes of SMA-1110 alone: the approval dates and buttons, and the `h1` direction.

**Cleanup pull request** (no Linear issue yet), after the three adoptions. It removes:
- `PRIMARY_BUTTON_CLASS`, `SECONDARY_BUTTON_CLASS`, `UI/lib/button-class.ts` and its test.
- `IAM/app/_components/confirm-button.tsx`, if SMA-1111 left it, and any other file with no importer.
- The re-export files `_components/error-reference.tsx` in the three apps. The importers change to
  `@paigasus/app-shell`.

A `git grep` for each name proves that no importer is left.

## 14. Tests

- **`paigasus-ui`:** a unit test and an axe check for each component. The date tests have fixed
  expected texts and run also with `TZ=America/New_York`.
- **`app-shell`:** a unit test for each view, `public-surface.test.tsx`, and one test that a toast
  survives when the component that sent it unmounts.
- **Apps:** the present unit tests, changed where the text or the role changes. A new
  `tests/unit/titles.test.ts` in each app fails when a page has no title.
- **e2e:** the 403 and 404 status rows stay unchanged. Each app gets a row for the 404 view with
  `toHaveTitle`. A row that clicked "Confirm …" now works in the `alertdialog`.
- **Cluster specs** (`IAM/tests/cluster`) run only in `chart.yml`. Search them for each changed text.

## 15. Left to the builder

- Classes for spacing, the spinner shape and the sort icon, with the present tokens.
- The internal split of files, if the public names and paths stay.
- The exact words of a toast that no plan lists: one sentence, past tense, with the object kind.

## Open questions for the user

1. Must a timer with its own zone also show that zone, or only UTC? This design shows both.
2. Are static tab titles sufficient, or must a title have the name of the object? A name needs a
   measurement of the 403 and 404 status first.
3. Must the cleanup pull request have its own Linear issue?
