# Error views, 404 pages and shared components (SMA-1111) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give the three consoles one set of error views, a 404 page each, and one copy of the
organization switcher and the tool grant panel.

**Architecture:** `@paigasus/app-shell` gets the markup, with plain props. Each app keeps short
adapters that read a `PaigasusError` or a request header. `AppShell` mounts the toast provider.

**Tech Stack:** React 19, Next 16 (App Router, `authInterrupts`), TypeScript, Tailwind v4, vitest,
Playwright, Moon.

**Spec:** `docs/superpowers/specs/2026-12-29-sma-1107-console-ui-patterns-design.md`, sections 3.6, 7,
11 and 12. The spec holds the full prop types. Copy the names from it exactly.

**Depends on:** SMA-1109 and SMA-1110 in `main`.

## Global Constraints

- Write only the key SMA-1111 in commit messages and in the pull request.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Commit messages: `feat(ts): …` or `refactor(ts): …`, each line 100 characters or less, with the
  attribution trailer of your session.
- `@paigasus/app-shell` must not import `@paigasus/sdk` or `@paigasus/console-core`, also not as a
  type. Do not relax the rule `paigasus/boundaries/app-shell`.
- In app-shell, each `.tsx` starts with `'use client'` after the SPDX line. No `.ts` has it.
  Relative imports have no extension.
- `PageError` calls `forbidden()` and `notFound()` before it renders. The status stays 403 or 404.
- No `loading.tsx` and no Suspense boundary. Each adapter returns a resolved tree.
- Each page has one `h1`. The test ids and the user texts of the present views do not change.
- Do not edit `app/layout.tsx`. The adoption issues own it.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- No `--no-verify`, no amend followed by reset, no host software.

## Parallel task map

| Wave | Tasks |
|---|---|
| 1 | 1 views, 2 switcher and toast, 3 tool grant panel: different files of app-shell |
| 2 | 4 exports |
| 3 | 5 IAM, 6 gateway, 7 agents: one app each |
| 4 | 8 full check |

## Review Focus

1. A 403 or 404 page that answers 200. Tasks 5 to 7, the e2e status rows.
2. `app/not-found.tsx` has no `ZoneProvider` above it: a zone hook there throws. Task 1.
3. A sign-in link of the wrong zone: it now comes from the zone context. Task 1.
4. The result of a tool grant save must survive the refresh of the page. Task 3.
5. A Server Action imported by a client module where a structure test forbids it. Tasks 5 and 6.

---

### Task 1: The views in app-shell

**Files** (relative to `ts/packages/paigasus-app-shell/`):
- Create: `src/errors/error-reference.tsx`, `src/errors/error-views.tsx`, `src/errors/root-views.tsx`
- Test: `tests/errors/error-views.test.tsx`

**Interfaces:**
- Consumes: `ErrorState`, `EmptyState` with `headingLevel` 1 to 3 (SMA-1110).
- Produces: `CorrelationReference`, `SignInAgain`, `PageErrorView`, `SectionErrorView`,
  `FormErrorView`, `ForbiddenView`, `NotFoundView`, `ConsoleErrorView`, `RootErrorView`,
  `RootNotFoundView` and their prop types (spec section 11).

The markup is the present markup of the gateway files (`GW/app/_components/{page-error,section-error,
form-error,error-reference}.tsx`, `app/(console)/{forbidden,error}.tsx`, `app/error.tsx`). Two things
change: the heading level, and the sign-in path `${basePath}/auth/login`. `newTab` comes from the
agents copy.

- [ ] **Step 1: Write the failing tests.** Use `inZone` of `tests/support/providers.tsx`.

```tsx
it.each(['iam', 'gateway'])('links to the sign-in of the zone %s and keeps the path', (zone) => {
  render(inZone(<SignInAgain returnTo={`/${zone}/orgs/a?b=1`} />, { zone }));
  expect(screen.getByRole('link', { name: 'Sign in again' })).toHaveAttribute('href', `/${zone}/auth/login?returnTo=${encodeURIComponent(`/${zone}/orgs/a?b=1`)}`);
});
it('shows a page error with one h1 and its tail', () => {
  render(inZone(<PageErrorView presentation="degraded" title="Not available" body="Try later." tail={<CorrelationReference id="c-1" />} />));
  expect(screen.getAllByRole('heading')).toHaveLength(1);
  expect(screen.getByRole('heading', { level: 1, name: 'Not available' })).toBeInTheDocument();
  expect(screen.getByTestId('page-error')).toHaveAttribute('data-presentation', 'degraded');
  expect(screen.getByTestId('correlation-id')).toHaveTextContent('c-1');
});
it('shows a section error at level 3', () => {
  render(inZone(<SectionErrorView presentation="forbidden" title="Access denied" body="Ask an administrator." />));
  expect(screen.getByRole('heading', { level: 3 })).toBeInTheDocument();
});
it('shows a form error as an alert, with the reference', () => {
  render(inZone(<FormErrorView presentation="conflict" message="The slug is in use." detail="a, b" correlationId="c-2" />));
  expect(screen.getByRole('alert')).toHaveTextContent('The slug is in use.a, bReference: c-2');
});
it('shows a sign-in link and no reference for relogin', () => {
  render(inZone(<FormErrorView presentation="relogin" message="Sign in." correlationId="c-3" />));
  expect(screen.getByRole('link', { name: 'Sign in again' })).toBeInTheDocument();
  expect(screen.queryByTestId('correlation-id')).toBeNull();
});
it('shows the 404 view with a way back', () => {
  render(inZone(<NotFoundView back={{ href: '/iam/orgs', label: 'Back to your organizations' }} />));
  expect(screen.getByRole('heading', { level: 1, name: 'Page not found' })).toBeInTheDocument();
  expect(screen.getByTestId('not-found-view')).toHaveTextContent('The page does not exist, or you cannot see it.');
});
it('renders the root views with no provider', () => {
  render(<RootNotFoundView homeHref="/iam/" />);
  expect(screen.getByRole('main')).toHaveAttribute('data-testid', 'root-not-found');
  expect(screen.getByRole('link', { name: 'Go to the start page' })).toHaveAttribute('href', '/iam/');
});
```

Also write: `tone="empty"` renders the `EmptyState` markup. `CorrelationReference` with null renders
nothing. `ForbiddenView` with a null id has no reference. `ConsoleErrorView` and `RootErrorView` call
`retry` and show the digest. `newTab` sets `target="_blank"` and `rel="noopener"`. One axe check for
each view.

- [ ] **Step 2: Run.** `pnpm -C ts/packages/paigasus-app-shell exec vitest run tests/errors`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again,** with `tests/structure/source-shape.test.ts`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): add the shared error and not-found views (SMA-1111)`

---

### Task 2: The switcher shell and the toast provider

**Files** (relative to `ts/packages/paigasus-app-shell/`):
- Create: `src/shell/org-switcher-shell.tsx`
- Modify: `src/shell/app-shell.tsx` (wrap the returned tree in `ToastProvider`)
- Test: `tests/shell/org-switcher-shell.test.tsx`, `tests/shell/app-shell.test.tsx`

**Interfaces:**
- Consumes: `ToastProvider`, `useToast` (SMA-1110).
- Produces: `OrgSwitcherShell`, `OrgSwitcherShellProps`, `OrgSwitcherOrg`. It is
  `GW/app/_components/org-switcher.tsx` with its props `brand, nav, consoles, orgs, rememberedOrg,
  children`.

- [ ] **Step 1: Write the failing tests.** Move the cases of
  `GW/tests/unit/org-switcher.test.tsx` to the new test file. Add:

```tsx
function Leaves(): ReactElement {
  const toast = useToast();
  const [gone, setGone] = useState(false);
  return gone ? <p>next page</p> : <button type="button" onClick={() => { toast('Key deleted.'); setGone(true); }}>go</button>;
}
it('keeps a toast when the page that sent it goes away', async () => {
  render(inShell(<AppShell brand={BRAND} nav={[]}><Leaves /></AppShell>));
  await userEvent.click(screen.getByRole('button', { name: 'go' }));
  expect(screen.getByText('next page')).toBeInTheDocument();
  expect(screen.getByTestId('toast-region')).toHaveTextContent('Key deleted.');
});
```

- [ ] **Step 2: Run both files.** Expected: FAIL.
- [ ] **Step 3: Implement.** Do not touch `SOURCE_PROBE` or its comment.
- [ ] **Step 4: Run again,** and `tests/axe.test.tsx`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): mount the toast in the shell and share the org switcher (SMA-1111)`

---

### Task 3: The tool grant panel

**Files:**
- Create: `ts/packages/paigasus-app-shell/src/tool-grants/copy.ts`, `…/src/tool-grants/tool-grant-panel.tsx`
- Create: `ts/packages/paigasus-console-core/src/tool-grant-refresh.ts`; export it from `src/index.ts`
- Test: `ts/packages/paigasus-app-shell/tests/tool-grants/tool-grant-panel.test.tsx`,
  `ts/packages/paigasus-console-core/tests/unit/tool-grant-refresh.test.ts`

**Interfaces:**
- Consumes: `Button`, `SubmitButton`, `ConfirmDialog`, `formatDate` (SMA-1110), `FormErrorView` (Task 1).
- Produces: `ToolGrantPanel<E>`, `ToolGrantPanelProps<E>`, `ToolGrantPanelView`,
  `ToolGrantPanelActions<E>`, `ToolGrantFormAction<E>`, `ToolGrantResult<E>`, `TOOLS_COPY`,
  `ToolGrantNoun = 'team' | 'project' | 'key'`; in console-core `refreshesAfterToolGrant(result: ActionResult): boolean`.
- `ToolGrantPanelView` has these fields of `ToolGrantOk`, with equal types written out: `subject`,
  `restricted`, `revision`, `names`, `parentEffective`, `setByLabel`, `setAtLevel`, `updatedAt`,
  `canManage`, `enforcement`.

Start from `GW/app/_components/tool-grant-panel.tsx` and its `copy.ts`. Keep the header comment about
the React 19 traps. These rules stay:
- The save form uses `onSubmit`. Each dispatch runs in `startTransition`.
- The editor is keyed by revision and `canManage`. The panel is keyed by the caller.
- Nothing submits before hydration. An edit dismisses the old result.

These points change:
- "Inherit all" opens a `ConfirmDialog` with `data-testid="tool-grant-inherit"`. The title is
  `TOOLS_COPY.inheritAll`, the description is `inheritConfirm(noun)`, the confirm label is a new
  `TOOLS_COPY.inheritConfirmLabel` with the text "Remove grant". The `confirm` entry goes away.
- The dialog stays open while the action runs. A refusal shows inside it. After a success it closes,
  and the panel shows the inline status, because the panel stays.
- A rejected promise renders `<FormErrorView presentation="generic" message={TOOLS_COPY.unreached}
  correlationId={null} />`. The panel then builds no `PaigasusError`. Every other error goes to `renderError`.
- The caller gives `formatDate(view.updatedAt)` to `setBy`, so the line ends in "on 17 Dec 2026.".

- [ ] **Step 1: Write the failing tests.** Move the cases of the two app tests
  (`IAM/tests/unit/tool-grant-panel.test.tsx`, `GW/tests/unit/tool-grant-panel.test.tsx`) into one
  file, with `renderError={(error: string) => <p role="alert">{error}</p>}`. Add or change:

```tsx
it('asks in a dialog before it removes the grant, and keeps a refusal there', async () => {
  const inherit = vi.fn(async () => ({ ok: false as const, error: 'refused' }));
  // render a restricted view with canManage: true, noun: 'team'
  await user.click(screen.getByRole('button', { name: 'Inherit all' }));
  expect(inherit).not.toHaveBeenCalled();
  const dialog = screen.getByRole('alertdialog');
  expect(dialog).toHaveTextContent(TOOLS_COPY.inheritConfirm('team'));
  await user.click(within(dialog).getByRole('button', { name: 'Remove grant' }));
  expect(await within(dialog).findByRole('alert')).toHaveTextContent('refused');
});
it('sends the subject and the revision with inherit', () => {
  // after the confirm:
  expect(Object.fromEntries(inherit.mock.calls[0][1])).toEqual({ subjectKind: 'node', subject: PRN, expectedRevision: '7' });
});
it('writes the date in the shared format', () => {
  expect(screen.getByText('Last saved by Ada Admin, a team admin, on 17 Dec 2026.')).toBeInTheDocument();
});
```

- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run again,** and `tsc --noEmit` and eslint in both packages. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): add one tool grant panel for the consoles (SMA-1111)`

---

### Task 4: Exports of app-shell

**Files** (relative to `ts/packages/paigasus-app-shell/`):
- Modify: `src/index.ts`, `README.md`
- Test: `tests/structure/public-surface.test.tsx`

- [ ] **Step 1: Change the strict list.** Add these runtime names in sorted order:
  `ConsoleErrorView`, `CorrelationReference`, `ForbiddenView`, `FormErrorView`, `NotFoundView`,
  `OrgSwitcherShell`, `PageErrorView`, `RootErrorView`, `RootNotFoundView`, `SectionErrorView`,
  `SignInAgain`, `TOOLS_COPY`, `ToolGrantPanel`.
- [ ] **Step 2: Run the test.** Expected: FAIL.
- [ ] **Step 3: Export** the names and their types. Add a README section: which view is for a page, a
  section or a form, and why the apps keep adapters. Add that `AppShell` mounts the toast.
- [ ] **Step 4: Run** the full package: vitest, `tsc --noEmit`, eslint, prettier. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): export the shared console views (SMA-1111)`

---

### Tasks 5, 6 and 7: Adopt in one app each

Task 5 is the IAM console, Task 6 the gateway console, Task 7 the agents console. The steps are the
same. The table gives the differences.

| | Task 5: IAM | Task 6: gateway | Task 7: agents |
|---|---|---|---|
| Directory | `ts/apps/iam-console` | `ts/apps/gateway-console` | `ts/apps/agents-console` |
| Back link | `/iam/orgs`, "Back to your organizations" | `/gateway/overview`, "Back to the gateway overview" | `/agents/overview`, "Back to the overview" |
| Start page | `/iam/` | `/gateway/` | `/agents/` |
| Name in the root 404 title | Paigasus IAM | Paigasus AI Gateway | Paigasus Agents |
| `form-error.tsx` | adapter, prop `message` | adapter, props `message`, `detail` | none |
| Tool grant files | `app/(console)/orgs/_tools/` | `app/_components/tool-grant-panel.tsx`, `app/(console)/tool-grants/` | none |

**Files in each app:**
- Create: `app/not-found.tsx`, `app/(console)/not-found.tsx`
- Modify: `app/error.tsx`, `app/(console)/error.tsx`, `app/(console)/forbidden.tsx`,
  `app/(console)/layout.tsx` (import of the switcher only),
  `app/_components/{page-error,section-error,error-tail,error-reference}.tsx`, `form-error.tsx`
- Delete: `app/_components/org-switcher.tsx`, `tests/unit/org-switcher.test.tsx`
- Test: `tests/unit/error-views.test.tsx`, `tests/unit/error-boundaries.test.tsx` (where it exists),
  `tests/e2e/forbidden.spec.ts`
- IAM and gateway also: modify the panel wrapper and `actions.ts`. Delete `copy.ts` and `revalidation.ts`.
  Modify `tests/unit/tool-grant*.test.*`, `tests/e2e/{tool-grants,key-tool-grants}.spec.ts`
- Gateway also: delete `tests/unit/tool-grants-copy-parity.test.ts`. In `moon.yml`, delete the two
  inputs under `/ts/apps/iam-console/app/(console)/orgs/_tools/` and their comment
- A new e2e row needs an entry in `tests/unit/e2e-rows.test.ts` (IAM, gateway)

**Interfaces that stay for the pages:** `PageError({ error })`, `SectionError({ error, headingLevel? })`,
`errorTail(error)`, `FormError({ error, message?, detail? })` with the present types. No `page.tsx`
changes. `SectionError` takes `headingLevel?: 2 | 3` in all apps, with the default 3.

`error-reference.tsx` becomes one line, so its importers do not change here:

```ts
export { CorrelationReference, SignInAgain } from '@paigasus/app-shell';
```

The panel wrapper is a client file. It has no Server Action import:

```tsx
export function ToolGrantPanel({ view, noun, actions }: { readonly view: ToolGrantOk; readonly noun: ToolGrantNoun; readonly actions: ToolGrantPanelActions<PaigasusError> }): ReactElement {
  return <SharedToolGrantPanel view={view} noun={noun} actions={actions} renderError={(error) => <FormError error={error} />} />;
}
```

The gateway wrapper keeps the prop `keyPrefix`, and passes `noun="key"` and
`` heading={`Tools of key ${keyPrefix}`} ``.

- [ ] **Step 1: Write the failing unit tests** in `tests/unit/error-views.test.tsx`:

```tsx
it('shows a page error as the h1 of the page', async () => {
  const html = render(await PageError({ error: errorWith('degraded') }));
  expect(html.match(/<h1/g)).toHaveLength(1);
});
it('shows a section error below the heading of its card', async () => {
  const html = render(await SectionError({ error: errorWith('degraded') }));
  expect(html).toContain('<h3');
  expect(html).not.toMatch(/<h[12]/);
});
it('has a 404 view with the way back of this console', () => {
  const html = render(<ConsoleNotFound />);
  expect(html).toContain('data-testid="not-found-view"');
  expect(html).toContain('Page not found');
});
it('sets the titles of the 403 and the 404 views', () => {
  expect(forbiddenMetadata).toEqual({ title: 'Access denied' });
  expect(notFoundMetadata).toEqual({ title: 'Page not found' });
  expect(rootNotFoundMetadata).toEqual({ title: { absolute: 'Page not found · Paigasus IAM' } }); // the app name
});
```

The present cases of this file stay. They pin the digest of `forbidden()` and `notFound()`, the
correlation id, the sign-in link and the copy.

- [ ] **Step 2: Run.** `pnpm -C <directory> exec vitest run tests/unit/error-views.test.tsx`. Expected: FAIL.
- [ ] **Step 3: Implement.** `global-error.tsx` and `error-copy.ts` do not change. `not-found.tsx`
  is a server component, because it exports `metadata`.
- [ ] **Step 4: Tool grants (IAM and gateway).** Import `TOOLS_COPY` and the noun type from
  `@paigasus/app-shell`, and `refreshesAfterToolGrant` from `@paigasus/console-core`. The e2e specs
  must not import app-shell, because Playwright then loads React and Next. Write the text:
  `'Last saved by You, an organization admin, on 17 Dec 2026.'`. Change the confirm steps to
  `page.getByRole('alertdialog')` and "Remove grant".
- [ ] **Step 5: e2e.** Next to the present 404 status row, add one row: open a page that answers 404
  while signed in, then

```ts
expect(response?.status()).toBe(404);
await expect(page.getByTestId('not-found-view')).toBeVisible();
await expect(page).toHaveTitle(/^Page not found/);
await expect(page.locator('h1')).toHaveCount(1);
```

  Add the same row for an unknown URL, with `root-not-found`. The present 403 row gets
  `await expect(page).toHaveTitle(/^Access denied/)`. Do not weaken a present status assertion.
- [ ] **Step 6: Run** vitest, `tsc --noEmit`, eslint and prettier for the app, then a build and the
  changed e2e specs. Expected: PASS. If a `forbidden.tsx` title does not show, stop and report it: the
  spec read this from the Next source and did not run it.
- [ ] **Step 7: Commit.** `refactor(ts): use the shared error views in the IAM console (SMA-1111)`
  (or "gateway console", "agents console").

---

### Task 8: Full check

- [ ] **Step 1: Search for remains.** Each command must give no line:

```bash
git grep -n "org-switcher'" -- ts/apps
git grep -nE "_tools/(copy|revalidation)|tool-grants/(copy|revalidation)" -- ts ci docs/ops
git grep -n "SAME CODE\|A COPY of" -- 'ts/apps/*/app/_components'
```

  The last one can show the IAM `confirm-button.tsx`. It has no importer after Task 5, so delete it.
- [ ] **Step 2: READMEs.** Correct the text about copies and about `error-copy.ts` in the three app
  READMEs. Search the cluster specs for each changed text: `git grep -n "Inherit all\|Last saved by" -- ts/apps/iam-console/tests/cluster`.
- [ ] **Step 3: Gates.** Run `moon run` for `:build :test :typecheck :lint :fmt` of the three apps,
  app-shell, ui and console-core, and `repo:input-liveness` and `repo:affected-smoke`. The gateway
  `moon.yml` changed, so the last two matter. If `error_details_pb.ts` is deleted, restore it with
  `git checkout -- <file>`.
- [ ] **Step 4: Commit** the rest. `docs(ts): describe the shared console views (SMA-1111)`
