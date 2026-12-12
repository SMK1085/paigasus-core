# IAM Console Node Pages and Members Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Change the org, team and project pages of the IAM console into short overviews with General, Members and Teams/Projects sub-pages. Add a Members page that shows the name, the email and the role badges of each principal, with "Add a member" (with a role), "Change role" and "Remove".

**Architecture:** One shared members module (`app/(console)/orgs/_members/`) serves the three levels. It has a client-safe role table, pure merge/filter/sort/page functions, a bounded loader (ListMemberships and ListRoleGrants per principal kind, then BatchGetUsers in chunks of 200), and three two-step commands. The three level folders get a node resolver each and four or three thin route pages. `@paigasus/ui` gets `Badge` and `SettingsList`. `IAM_ACTIONS` gets `ListMemberships` and `ListRoleGrants`.

**Tech Stack:** Next.js 16 App Router (server components, Server Actions), React 19, TypeScript, zod 4, `@paigasus/sdk` Connect clients, vitest 5 (node and jsdom), Playwright 1.63, Moon 2.6.6, pnpm 12.

**Spec:** `docs/superpowers/specs/2026-12-12-iam-console-node-pages-members-design.md`, section 7 (the console) and the PR-2 part of section 8 (approved 2026-12-12). Linear: SMA-931. Section 6 (BatchGetUsers) is done: PR 618, released as paigasus-iam 0.6.0.

## Global Constraints

- Branch: `feature/sma-931-iam-console-node-pages`. This PR closes SMA-931, so "SMA-931" may appear in commits and in the PR.
- Every new source file starts with `// SPDX-License-Identifier: Apache-2.0` (`#` for YAML and shell).
- Conventional commits with a workspace scope: `feat(ts): …`, `test(ts): …`, `docs(ts): …`, `refactor(ts): …`.
- A commit body line is at most 100 characters. No body line starts with `#NNN` (commitlint `footer-leading-blank`).
- End every commit message with the trailer `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Never use `--no-verify`, `git commit --amend` or `git reset`. Do not install host software (no `brew`).
- No file with a base name that is a Windows reserved device name (`PRN`, `CON`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`), in any case. For example, never `prn.ts`.
- No new directory named `build/` anywhere (the root `.gitignore` ignores it).
- No new npm dependency. Icons in the overview rows are inline SVG or text glyphs that the app passes in.
- New `@paigasus/ui` components are written by hand. The shadcn CLI is not usable (`ts/packages/paigasus-ui/README.md`). The existing `@source` line in `ts/apps/iam-console/app/globals.css` already covers `ts/packages/paigasus-ui/src`.
- Start every shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- `pnpm --filter <pkg> test` is a silent no-op. For the red/green loop, run vitest directly in the package directory (`cd ts/apps/iam-console && pnpm exec vitest run <file>`). At the end of each task, run the Moon targets that the task names.
- Moon targets: `paigasus-ui-ts:test`, `paigasus-ui-ts:typecheck`, `paigasus-console-core-ts:test`, `paigasus-console-core-ts:typecheck`, `iam-console-ts:test` (it runs `next build` first), `iam-console-ts:typecheck`, `iam-console-ts:test-e2e`, `ts:lint`, `ts:fmt`. Green vitest and `ts:lint` do not prove `tsc`: run the `typecheck` target too.
- `ts:fmt` is a whole-tree Prettier gate. Before each commit, run `cd ts && pnpm exec prettier --write <changed files>`.
- React 19 resets a form before every action. An input whose value must survive a refused action is controlled (`useState`). A Server Action result must render in an element that stays mounted when `revalidatePath` re-renders the page (memory note `next-action-result-lost-on-remount`).
- Server Actions follow `tests/unit/actions-structure.test.ts`: `iamClientsForAction()`, a zod parse, no `mayI`, no navigation helper, and `revalidatePath(TENANCY_PATH, 'layout')`. Commands take their IAM clients as ports and take no `mayI`.
- `mayI` is cosmetic and fails open. It hides a control. It never refuses an action.
- Copy in the console is plain, short English in ASD-STE100 style. The spec fixes some copy. Use it exactly as written in this plan.
- The role keys of a level: `organization` → `org_admin`/`org_member`, `team` → `team_admin`/`team_member`, `project` → `project_admin`/`project_member`. A form never carries a raw role key. It carries `admin` or `member`, and the server maps it with the node level.
- Bounds: 50 rows a page (`PAGE_SIZE`). Each list call reads pages of 200, at most 5 pages, then a probe for row 1001 (cap 1000 rows a call). BatchGetUsers takes at most 200 PRNs a call.

## Decisions taken in this plan

- **D1. One shared members module** at `ts/apps/iam-console/app/(console)/orgs/_members/`. The `_` prefix keeps it out of routing. The level is a parameter (spec 9 prefers one module).
- **D2. The bounded reader is a copy.** `lib/bounded-read.ts` copies `readBounded` and its three constants from `ts/apps/gateway-console/app/(console)/people-model-access/load.ts:19-48`. A move to `@paigasus/console-core` would change the gateway console in this PR. The file comment names the other copy. Nothing gates a divergence.
- **D3. The commands read the grants again from IAM.** "Change role" and "Remove" do not trust grant ids from the form. They call `ListRoleGrants{principal_prn, scope_prn}` for the canonical PRNs, as `revokeModelAccess` in the gateway console does. So a grant given after the page loaded is revoked too (anti-goal 1). The form carries `membershipId` for the detach, because IAM checks `DetachMembership` on the stored node.
- **D4. Canonical PRNs before any IAM call.** The commands rebuild the node PRN with `parseTenancyPrn` and `organizationPrn`/`teamPrn`/`projectPrn`, and the principal PRN with `parsePrincipalPrn` and `principalPrn`. A value that does not parse is `invalid-input`, with no IAM call.
- **D5. Remove with no grant API.** If `ListRoleGrants` answers with the presentation `disabled` (no `iam.authz.cedar`), "Remove" only detaches. Any other failure of that read stops the command before any write.
- **D6. Console-made errors carry a rule.** The last-admin refusal and the "added, but no role" result are `PaigasusError` values with `metadata.consoleRule` set to `last-admin` or `role-not-given`. The dialogs show the spec copy for these, and `FormError` still shows the correlation reference of the IAM error.
- **D7. The actions revalidate after every run of a command,** success or failure, because a failed second step leaves a write behind (spec 7.4-7.6: "the next load shows what is left").
- **D8. A row's sort key** is: kind (users first), then the UTF-8 byte order of the lower-case display name, then the UTF-8 byte order of the PRN. A row with no user summary uses its PRN as its name. The search matches the shown name and the email.
- **D9. Overview counts.** Members: the number of merged rows from steps 1-3 of the loader (no BatchGetUsers), "1000+ members" when a cap was hit. Children: the first page of the list, "50+ teams" when the page is full. A failed read shows no count.
- **D10. Every node page renders `NodeHeader`** (name, `StatusBadge`, slug). So e2e row R16 still finds `node-status` on the General page.
- **D11. The Add member form stays `AttachMembershipForm`**, with an optional role menu. Its `aria-label` stays `Add member`, so the user-picker unit tests and the cluster spec keep their locators. The dialog title and the trigger button say "Add a member".
- **D12. The new e2e scenario is row R21.** `tests/unit/e2e-rows.test.ts` gets 21 rows.

## Review Focus

1. **A grant-only principal.** The creator of an org has `org_admin` and no membership. The Members page shows the row with the name and the badge. "Remove" revokes the grant and makes no `DetachMembership` call. Tests: Task 3 `a_grant_only_principal_is_a_row_with_no_membership`; Task 5 `remove_of_a_grant_only_principal_revokes_and_does_not_detach`.
2. **The only admin is a service account, or two principals are admins.** The admin count counts distinct principals of both kinds. With one user admin and one service-account admin, the user row can be removed. Tests: Task 3 `admin_count_counts_distinct_principals_of_both_kinds`; Task 5 `remove_is_refused_for_the_only_admin_and_allowed_when_a_service_account_is_also_admin`.
3. **A form PRN in upper case.** IAM answers `ListRoleGrants` with canonical (lower-case) PRNs. "Remove" and "Change role" must still find and revoke the grants. Test: Task 5 `remove_finds_the_grants_when_the_form_prn_is_upper_case`.
4. **No grant API, or a failed grant read.** With `disabled`, "Remove" only detaches. With any other failure, it writes nothing. Tests: Task 5 `remove_with_the_grant_api_disabled_only_detaches`, `remove_writes_nothing_when_the_grant_read_fails`.
5. **The membership exists already, or the role grant fails.** `DUPLICATE_MEMBERSHIP` from AttachMembership goes on to GrantRole. A failed GrantRole after a new membership gives the `role-not-given` error with IAM's correlation id. Tests: Task 5 `add_member_goes_on_when_the_membership_exists`, `add_member_reports_role_not_given_with_the_correlation_id`; Task 7 `add_dialog_shows_the_role_not_given_sentence_and_the_reference`.

---

## File Structure

| File | Responsibility |
|---|---|
| `ts/packages/paigasus-ui/src/components/badge.tsx`, `settings-list.tsx`, `src/index.ts` | `Badge`, `SettingsList`, `SettingsListItem` |
| `ts/packages/paigasus-console-core/src/authorize.ts` | `IAM_ACTIONS` gets `ListMemberships`, `ListRoleGrants` |
| `ts/apps/iam-console/lib/bounded-read.ts` | `readBounded` and its constants (D2) |
| `ts/apps/iam-console/app/(console)/orgs/_members/roles.ts` | Client-safe: levels, role keys, labels, copy |
| `ts/apps/iam-console/app/(console)/orgs/_members/model.ts` | Pure: merge, filter, sort, page, admin count, row affordances |
| `ts/apps/iam-console/app/(console)/orgs/_members/load.ts` | `loadMemberRows`, `loadMembersPage` |
| `ts/apps/iam-console/app/(console)/orgs/_members/commands.ts` | `addMember`, `changeRole`, `removeMember`, the forms, the last-admin check |
| `ts/apps/iam-console/app/(console)/orgs/_members/members-view.tsx` | Server component: toolbar, table, notices, pager |
| `ts/apps/iam-console/app/(console)/orgs/_members/add-member-dialog.tsx`, `member-row-actions.tsx` | Client dialogs |
| `ts/apps/iam-console/app/(console)/orgs/actions.ts` | `addMemberAction`, `changeRoleAction`, `removeMemberAction` (attach/detach actions removed) |
| `ts/apps/iam-console/app/(console)/orgs/node-ref.ts`, `node-header.tsx`, `overview-rows.tsx` | `NodeResult`, `NodeHeader`, the overview list per level |
| `ts/apps/iam-console/app/(console)/orgs/[org]/{page,load}.tsx/ts`, `general/page.tsx`, `members/page.tsx`, `teams/page.tsx` | Org routes |
| `…/teams/[team]/{page,load}`, `general/`, `members/`, `projects/page.tsx` | Team routes |
| `…/projects/[project]/{page,load}`, `general/`, `members/` | Project routes |
| `ts/apps/iam-console/app/_components/membership-form.tsx` | `AttachMembershipForm` with a role menu; `DetachMembershipButton` removed |
| Deleted: `app/(console)/orgs/members.ts`, `app/(console)/orgs/members-section.tsx` | Replaced by `_members/` |
| `ts/apps/iam-console/tests/e2e/support/world.ts`, `tests/e2e/members.spec.ts`, `lifecycle.spec.ts`, `token-leak.spec.ts`, `tests/unit/e2e-rows.test.ts` | E2E |
| `ts/apps/iam-console/tests/cluster/phase-a/user-search.spec.ts` | The kind spec moves to the Members page |
| `ts/apps/iam-console/CHANGELOG.md` | The Unreleased entry |

---

### Task 1: `Badge` and `SettingsList` in `@paigasus/ui`

**Files:**
- Create: `ts/packages/paigasus-ui/src/components/badge.tsx`, `ts/packages/paigasus-ui/src/components/settings-list.tsx`
- Modify: `ts/packages/paigasus-ui/src/index.ts` (two export lines)
- Test: `ts/packages/paigasus-ui/tests/badge.test.tsx`, `ts/packages/paigasus-ui/tests/settings-list.test.tsx`

**Interfaces:**
- Produces:
  ```ts
  export type BadgeTone = 'neutral' | 'warning' | 'muted';
  export interface BadgeProps { children: ReactNode; tone?: BadgeTone /* default 'neutral' */; className?: string; title?: string }
  export function Badge(props: BadgeProps): ReactElement; // <span data-slot="badge" data-tone={tone}>
  export interface SettingsListProps { label: string; children: ReactNode }       // <ul aria-label={label}>
  export interface SettingsListItemProps { href: string; title: string; description: string; icon?: ReactNode; meta?: ReactNode }
  export function SettingsList(props: SettingsListProps): ReactElement;
  export function SettingsListItem(props: SettingsListItemProps): ReactElement; // <li> holding ONE Link (useLinkComponent) over the whole row
  ```
- Both files carry `'use client'` (as `empty-state.tsx`). `SettingsListItem` renders the link through `useLinkComponent()` from `../nav/link`, never a Next import (`tests/no-next-imports.test.ts`). The icon gets `aria-hidden="true"`. The ">" chevron is an inline SVG with `aria-hidden="true"`.

- [ ] **Step 1: Write the failing tests.** In `badge.test.tsx`: `renders its text`, `sets data-tone, neutral by default` (`expect(el).toHaveAttribute('data-tone', 'neutral')`, then `'warning'`), `has no axe violations`. In `settings-list.test.tsx`: `renders a list with the label` (`getByRole('list', { name: 'Organization settings' })`), `each item is one link named by its title and description` (`getByRole('link', { name: /Members.*Manage members and roles/ })` has `href="/iam/orgs/x/members"`), `renders meta text on the right` (`getByText('3 members')`), `uses the provided Link component` (wrap in `LinkProvider` with a stub that adds `data-stub`), `has no axe violations`.
- [ ] **Step 2: Run them and see them fail.**
  Run: `cd ts/packages/paigasus-ui && pnpm exec vitest run tests/badge.test.tsx tests/settings-list.test.tsx`
  Expected: FAIL, the modules do not exist.
- [ ] **Step 3: Implement both components and add the exports** to `src/index.ts`: `export { Badge, type BadgeProps, type BadgeTone } from './components/badge';` and `export { SettingsList, SettingsListItem, type SettingsListProps, type SettingsListItemProps } from './components/settings-list';`. Use the existing tokens (`border-border`, `text-muted-foreground`, `rounded-pgs`). The `warning` tone uses an amber text and border. Exact classes are the builder's choice (spec 9).
- [ ] **Step 4: Run the package gates.**
  Run: `moon run paigasus-ui-ts:test paigasus-ui-ts:typecheck`
  Expected: PASS.
- [ ] **Step 5: Commit.**
  ```bash
  git add ts/packages/paigasus-ui/src ts/packages/paigasus-ui/tests
  git commit -m "feat(ts): add Badge and SettingsList to @paigasus/ui" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
  ```

---

### Task 2: `ListMemberships` and `ListRoleGrants` in `IAM_ACTIONS`

**Files:**
- Modify: `ts/packages/paigasus-console-core/src/authorize.ts:28-78` (the doc comment and the array)
- Modify: `ts/packages/paigasus-console-core/tests/unit/action-names.test.ts:28-60`
- Modify: `ts/apps/iam-console/tests/e2e/support/world.ts:54` (`ALL_ACTIONS`)

**Interfaces:**
- Produces: `IamAction` includes `'ListMemberships'` and `'ListRoleGrants'`. Later tasks call `mayI('ListMemberships', nodePrn)`.

- [ ] **Step 1: Change the test first.** In `action-names.test.ts`, the last case becomes `holds the gateway-settings names and the members names, and not InvokeModel`: it expects `ListMemberships` and `ListRoleGrants` in `IAM_ACTIONS`, and `InvokeModel` not. Update the comment at lines 28-30.
- [ ] **Step 2: Run it and see it fail.**
  Run: `cd ts/packages/paigasus-console-core && pnpm exec vitest run tests/unit/action-names.test.ts`
  Expected: FAIL on the two missing names.
- [ ] **Step 3: Add the two names** after `'DetachMembership'`, with the comment `// SMA-931: the node overview asks ListMemberships to show the Members row.` Rewrite the doc paragraph at `authorize.ts:34-36`: ListRoleGrants is now present; SMA-931 reverses the old record "no page shows a control that depends on it"; InvokeModel stays absent. Add both names to `ALL_ACTIONS` in `world.ts`.
- [ ] **Step 4: Run the gates.**
  Run: `moon run paigasus-console-core-ts:test paigasus-console-core-ts:typecheck` and `cd ts/apps/iam-console && pnpm exec vitest run tests/unit/world-actions.test.ts`
  Expected: PASS. `paigasus-console-core-ts:test-e2e` needs Docker. Run it in Task 11.
- [ ] **Step 5: Commit** `feat(ts): let mayI ask ListMemberships and ListRoleGrants` with the trailer.

---

### Task 3: The members model (pure functions and the role table)

**Files:**
- Create: `ts/apps/iam-console/app/(console)/orgs/_members/roles.ts` (client-safe: no `server-only`, imports only types)
- Create: `ts/apps/iam-console/app/(console)/orgs/_members/model.ts` (`import 'server-only'`)
- Test: `ts/apps/iam-console/tests/unit/members-roles.test.ts`, `ts/apps/iam-console/tests/unit/members-model.test.ts`

**Interfaces:**
- Produces (`roles.ts`):
  ```ts
  export type NodeLevel = 'organization' | 'team' | 'project';
  export type LevelRole = 'admin' | 'member';
  export const LEVEL_ROLE_KEYS: Readonly<Record<NodeLevel, Readonly<Record<LevelRole, string>>>>;
  export const AGENT_HOST_ROLE = 'agent_host';
  export function roleLabel(roleKey: string): string;            // unknown key -> the key itself
  export function userStatusLabel(status: string): string | null; // 'active' -> null, 'disabled' -> 'Disabled', other -> the raw status
  export const CONSOLE_RULE_KEY = 'consoleRule';
  export type ConsoleRule = 'last-admin' | 'role-not-given';
  export function consoleRuleOf(error: PaigasusError): ConsoleRule | null;
  export const MEMBERS_COPY: { …see below… };
  ```
  `roleLabel` table: `platform_admin` "Platform admin", `org_admin` "Org admin", `org_member` "Org member", `team_admin` "Team admin", `team_member` "Team member", `project_admin` "Project admin", `project_member` "Project member", `gateway_user` "Gateway user", `agent_admin` "Agent admin", `agent_host` "Agent host", `mcp_user` "MCP user", `tool_policy_reader` "Tool policy reader", `agent_event_writer` "Agent event writer".
  `MEMBERS_COPY` (exact strings, `<level>` = the level noun "organization", "team" or "project"):
  - `noRole: 'No role'`, `serviceAccount: 'Service account'`, `unknownUser: 'Unknown user'`
  - `noMembers: 'No members'`, `noMatch: 'No member matches'`
  - `truncated: 'This list shows the first 1000 members.'`
  - `rolesUnavailable: 'Roles are not available'`
  - `namesUnavailable: 'Names are not available. The list shows principal PRNs.'`
  - `roleNotGiven: 'The member was added, but the role was not given.'`
  - `lastAdmin(level)`: `This is the only admin of this ${level}. Make another member admin first.`
  - `ownRow(level)`: `You will lose your access to this ${level}.`
  - `removeConfirm(name, nodeName, level)`: `Remove ${name} from ${nodeName}? This removes the membership and the roles at this ${level}. Roles on teams or projects below stay.`
- Produces (`model.ts`):
  ```ts
  export type MemberKind = 'user' | 'service-account';
  export type MemberGrant = { readonly id: string; readonly roleKey: string };
  export type UserInfo = { readonly kind: 'found'; readonly user: UserRow } | { readonly kind: 'unknown' } | { readonly kind: 'unavailable' };
  export type MemberRow = { readonly principalPrn: string; readonly kind: MemberKind; readonly membershipId: string | null; readonly grants: readonly MemberGrant[]; readonly user: UserInfo | null /* null for a service account */ };
  export type MergeInput = { readonly memberships: Readonly<Record<MemberKind, readonly { id: string; principalPrn: string }[]>>; readonly grants: Readonly<Record<MemberKind, readonly { id: string; principalPrn: string; roleKey: string }[]>> | null };
  export function mergeMembers(input: MergeInput): MemberRow[];  // user rows start as { kind: 'unavailable' }
  export function withUsers(rows: readonly MemberRow[], found: ReadonlyMap<string, UserRow>, lookedUp: ReadonlySet<string>): MemberRow[]; // in lookedUp and found -> found; in lookedUp, not found -> unknown; else unavailable
  export function displayName(row: MemberRow): string;          // the user's displayName, else the PRN
  export type RoleFilter = { readonly kind: 'all' } | { readonly kind: 'none' } | { readonly kind: 'role'; readonly roleKey: string };
  export function parseRoleFilter(raw: string | readonly string[] | undefined): { ok: true; filter: RoleFilter } | { ok: false; error: PaigasusError };
  export function filterMembers(rows: readonly MemberRow[], q: string, role: RoleFilter): MemberRow[];
  export function sortMembers(rows: readonly MemberRow[]): MemberRow[]; // D8
  export function roleChoices(rows: readonly MemberRow[]): string[];    // distinct role keys, sorted
  export function adminCount(rows: readonly MemberRow[], level: NodeLevel): number; // distinct principals with the level admin key
  export type RowContext = { readonly level: NodeLevel; readonly rolesKnown: boolean; readonly grantApi: boolean; readonly canGrant: boolean; readonly canRevoke: boolean; readonly canDetach: boolean; readonly isPlatformAdmin: boolean; readonly callerPrn: string | null; readonly adminCount: number };
  export type RowAffordances = { readonly changeRole: boolean; readonly toMemberBlocked: boolean; readonly remove: boolean; readonly removeBlocked: boolean; readonly ownRow: boolean };
  export function rowAffordances(row: MemberRow, ctx: RowContext): RowAffordances;
  export function memberCountLabel(count: number, truncated: boolean): string; // "1 member", "3 members", "1000+ members"
  ```
  Rules for `rowAffordances`:
  - `changeRole` = `rolesKnown && canGrant && canRevoke`.
  - `remove` = `(rolesKnown || !grantApi) && (row.grants.length === 0 || canRevoke) && (row.membershipId === null || canDetach) && !(has AGENT_HOST_ROLE && !isPlatformAdmin)`. (D5: with no grant API there are no role controls, but Remove still detaches.)
  - `removeBlocked` and `toMemberBlocked` = the row holds the level admin key and `adminCount === 1`. The item shows disabled with `MEMBERS_COPY.lastAdmin(level)`.
  - `ownRow` = `callerPrn !== null && callerPrn === row.principalPrn`.
  `parseRoleFilter`: absent or `''` or `'all'` → all; `'none'` → none; a value matching `/^[a-z][a-z0-9_]{0,63}$/` → role; any other value → an `invalid-input` error built like `searchTextTooLong` in `lib/paging.ts` (message `The role filter is not valid.`).
  `filterMembers`: `q` is trimmed and lower-cased; a row matches when `displayName(row)` or the email contains it. `none` keeps rows with no grant. `role` keeps rows with a grant of that key.

- [ ] **Step 1: Write the failing tests.** `members-roles.test.ts`: `labels every starter role and returns an unknown key as it is`, `the level keys are the six admin and member keys`, `consoleRuleOf reads metadata.consoleRule and ignores other values`, `the copy is exact` (assert `lastAdmin('team')`, `ownRow('project')` and `removeConfirm('Ann', 'Acme', 'organization')` to the strings above). `members-model.test.ts`:
  - `a_grant_only_principal_is_a_row_with_no_membership` (one `org_admin` grant, no membership → one row, `membershipId === null`, one grant)
  - `a_principal_with_a_membership_and_two_grants_is_one_row`
  - `the_kind_comes_from_the_list_that_returned_the_principal`
  - `with_no_grant_data_rows_have_no_grants` (`grants: null`)
  - `withUsers_marks_found_unknown_and_unavailable_rows`
  - `sorts_users_before_service_accounts_then_by_lower_case_name_then_prn` (include `"émile"` vs `"zoe"`: UTF-8 order puts `zoe` first)
  - `a_row_with_no_summary_sorts_and_searches_by_its_prn`
  - `search_matches_name_or_email_without_case`
  - `the_none_filter_keeps_rows_with_no_grant`, `a_role_filter_keeps_rows_with_that_key`
  - `parseRoleFilter_refuses_a_value_outside_the_pattern`
  - `admin_count_counts_distinct_principals_of_both_kinds`
  - `the_only_admin_cannot_be_removed_or_made_member`
  - `remove_on_an_agent_host_row_is_only_for_a_platform_admin`
  - `with_the_grant_api_disabled_remove_stays_and_change_role_goes`
  - `own_row_is_marked`
  - `memberCountLabel_says_1000_plus_when_truncated`
- [ ] **Step 2: Run them and see them fail.**
  Run: `cd ts/apps/iam-console && pnpm exec vitest run tests/unit/members-roles.test.ts tests/unit/members-model.test.ts`
  Expected: FAIL, the modules do not exist.
- [ ] **Step 3: Implement `roles.ts` and `model.ts`.** The byte order uses `TextEncoder` and a byte-by-byte compare (no `Buffer`).
- [ ] **Step 4: Run the tests again.** Same command. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): add the members model of the IAM console` with the trailer.

---

### Task 4: The bounded reader and the members loader

**Files:**
- Create: `ts/apps/iam-console/lib/bounded-read.ts` (D2)
- Create: `ts/apps/iam-console/app/(console)/orgs/_members/load.ts`
- Test: `ts/apps/iam-console/tests/integration/members-load.test.ts` (fake IAM, as `tests/integration/org-page.test.ts`)

**Interfaces:**
- Consumes: Task 3 (`mergeMembers`, `withUsers`, `filterMembers`, `sortMembers`, `roleChoices`, `adminCount`, `rowAffordances`, `RoleFilter`, `NodeLevel`).
- Produces (`lib/bounded-read.ts`): `LIST_PAGE_SIZE = 200`, `LIST_MAX_PAGES = 5`, `LIST_ROW_CAP = 1000`, `readBounded<T>(read: (limit: number, offset: bigint) => Promise<IamResult<readonly T[]>>): Promise<IamResult<{ rows: readonly T[]; truncated: boolean }>>`.
- Produces (`load.ts`):
  ```ts
  export const BATCH_GET_MAX = 200;
  export type MembersNode = { readonly level: NodeLevel; readonly prn: string; readonly name: string; readonly path: string /* e.g. /iam/orgs/<id> */ };
  export type MemberRowsDeps = { readonly tenancy: Pick<IamClients['tenancy'], 'listMemberships'>; readonly authz: Pick<IamClients['authz'], 'listRoleGrants'>; readonly iam: ServiceState };
  export type MemberRows = { readonly rows: readonly MemberRow[]; readonly truncated: boolean; readonly rolesKnown: boolean; readonly grantApi: boolean };
  export async function loadMemberRows(deps: MemberRowsDeps, nodePrn: string): Promise<IamResult<MemberRows>>; // steps 1-3
  export type MembersPageDeps = MemberRowsDeps & { readonly users: Pick<IamClients['users'], 'batchGetUsers'>; readonly mayI: MayI; readonly callerPrn: string | null };
  export type MembersQuery = { readonly q: string; readonly role: RoleFilter; readonly offset: number };
  export type MembersPageView = {
    readonly node: MembersNode;
    readonly rows: readonly (MemberRow & { readonly actions: RowAffordances })[];
    readonly offset: number; readonly nextOffset: number | null; readonly total: number /* all merged rows */;
    readonly roleChoices: readonly string[];
    readonly notices: { readonly truncated: boolean; readonly rolesUnavailable: boolean; readonly namesUnavailable: boolean };
    readonly add: { readonly allowed: boolean; readonly withRole: boolean };
    readonly canSearchAll: boolean;
    readonly level: NodeLevel;
    readonly query: MembersQuery;
  };
  export async function loadMembersPage(deps: MembersPageDeps, node: MembersNode, query: MembersQuery): Promise<IamResult<MembersPageView>>;
  ```
  Algorithm (spec 7.3):
  1. `readBounded` of `listMemberships({ filter: { case: 'nodePrn', value }, principalKind: USER | SERVICE_ACCOUNT, limit, offset })`, two calls in parallel. A failure is the result (the page error).
  2. When `cedarCapabilityOf(deps.iam)` is false: no grant call, `grantApi = false`, `rolesKnown = false`. Else `readBounded` of `listRoleGrants({ scopePrn: node, principalKind, limit, offset })` for both kinds. Any failure: `rolesKnown = false`, `grantApi = true`, no error.
  3. `mergeMembers`.
  4. (page only) the user rows' PRNs in chunks of `BATCH_GET_MAX`, `users.batchGetUsers({ scopePrn: node, principalPrns })`, chunks in parallel. A failed chunk leaves its rows `unavailable` and sets `namesUnavailable`.
  5. (page only) `filterMembers`, `sortMembers`, then the page slice of `PAGE_SIZE` at `offset`; `nextOffset` is `offset + PAGE_SIZE` when more filtered rows follow, else null.
  `mayI` questions, in parallel with step 1: `AttachMembership`, `DetachMembership`, `GrantRole`, `RevokeRole` at the node, and `SearchUsers` at `ROOT_PRN` (`canSearchAll`, also the platform-admin signal of spec 7.6). `add.allowed = canAttach`; `add.withRole = grantApi && rolesKnown && canGrant`. `isPlatformAdmin = canSearchAll`.

- [ ] **Step 1: Write the failing integration tests** (each scripts the fake IAM and asserts the calls with `callsSince`):
  - `reads_both_kinds_of_memberships_and_grants_with_the_node_scope` (asserts `principalKind` 1 and 2 on both RPCs, `scopePrn` = the node)
  - `merges_a_grant_only_user_and_names_it_from_batch_get`
  - `sends_batch_get_in_chunks_of_200` (450 user members → three calls of 200, 200, 50)
  - `does_not_send_service_account_prns_to_batch_get`
  - `marks_a_user_with_no_summary_as_unknown`
  - `with_no_cedar_capability_it_makes_no_grant_call` (asserts zero `authz.listRoleGrants`)
  - `a_failed_grant_read_gives_rows_with_no_roles_and_a_notice`
  - `a_failed_batch_get_gives_prn_rows_and_a_notice`
  - `a_failed_membership_read_is_the_result_error`
  - `sets_truncated_after_five_full_pages_and_a_probe_hit`
  - `filters_sorts_and_pages_50_rows` (120 rows, offset 50 → 50 rows, `nextOffset` 100)
  The fake IAM dispatches `users.batchGetUsers` by method name. `ServiceState` fixtures: copy `IAM` from `ts/apps/gateway-console/tests/integration/project-settings-load.test.ts:21`.
- [ ] **Step 2: Run them and see them fail.**
  Run: `cd ts/apps/iam-console && pnpm exec vitest run tests/integration/members-load.test.ts`
  Expected: FAIL, the module does not exist.
- [ ] **Step 3: Implement `lib/bounded-read.ts` and `_members/load.ts`.** All IAM calls go through `callIam`.
- [ ] **Step 4: Run the tests again.** Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): load the members of a node with roles and names` with the trailer.

---

### Task 5: The three member commands

**Files:**
- Create: `ts/apps/iam-console/app/(console)/orgs/_members/commands.ts`
- Test: `ts/apps/iam-console/tests/integration/members-commands.test.ts`

**Interfaces:**
- Consumes: `attachMembership`, `detachMembership` from `app/(console)/orgs/commands.ts`; `readBounded`; `LEVEL_ROLE_KEYS`, `MEMBERS_COPY`, `CONSOLE_RULE_KEY`.
- Produces:
  ```ts
  export const addMemberForm = z.object({ principalPrn: prnField, nodePrn: prnField, role: z.enum(['admin', 'member']).nullable() });
  export const changeRoleForm = z.object({ principalPrn: prnField, nodePrn: prnField, role: z.enum(['admin', 'member']) });
  export const removeMemberForm = z.object({ principalPrn: prnField, nodePrn: prnField, membershipId: z.string().trim().max(64).nullable() /* '' -> null */ });
  export type AddMemberInput = z.infer<typeof addMemberForm>; // and ChangeRoleInput, RemoveMemberInput
  type Authz = IamClients['authz'];
  export async function addMember(deps: { tenancy: Pick<IamClients['tenancy'], 'attachMembership'>; authz: Pick<Authz, 'grantRole'> }, input: AddMemberInput): Promise<ActionResult>;
  export async function changeRole(deps: { authz: Pick<Authz, 'grantRole' | 'listRoleGrants' | 'revokeRole'> }, input: ChangeRoleInput): Promise<ActionResult>;
  export async function removeMember(deps: { tenancy: Pick<IamClients['tenancy'], 'detachMembership'>; authz: Pick<Authz, 'listRoleGrants' | 'revokeRole'> }, input: RemoveMemberInput): Promise<ActionResult>;
  export function lastAdminError(level: NodeLevel): PaigasusError; // presentation 'conflict', message MEMBERS_COPY.lastAdmin(level), metadata { consoleRule: 'last-admin' }, transport { kind: 'http', status: 409 }
  ```
  Each command first applies D4 (canonical node PRN and principal PRN, level from the node kind). Then:
  - **addMember:** `attachMembership`. A failure with reason `ErrorReason.DUPLICATE_MEMBERSHIP` goes on; any other failure is the result. With `role === null`, stop with `{ ok: true }`. Else `grantRole({ principalPrn, roleKey: LEVEL_ROLE_KEYS[level][role], scopePrn: node })`. A failure returns that IAM error with `metadata` extended by `{ consoleRule: 'role-not-given' }`. Keep its correlation id.
  - **changeRole:** read the principal's grants at the node (`readBounded` of `listRoleGrants({ principalPrn, scopePrn: node })`). Keep only rows whose `scopePrn` and `principalPrn` equal the canonical values. If `role === 'member'` and the principal holds the admin key, run the last-admin check. Then `grantRole` for the new key. Then `revokeRole` for every kept grant whose key is the OTHER level key. A `not-found` from a revoke counts as success.
  - **removeMember:** read the grants as in changeRole. A failure with the presentation `disabled` means no grants (D5). Any other failure is the result, with no write. If the principal holds the admin key, run the last-admin check. Then `revokeRole` for every kept grant, in order; stop at the first failure (`not-found` counts as success). Then `detachMembership({ id })` when `membershipId` is not null; `not-found` counts as success.
  - **The last-admin check:** `readBounded` of `listRoleGrants({ scopePrn: node, roleKey: adminKey })` (any kind). If it fails, return the failure. If the set of distinct `principalPrn` values is exactly the target, return `lastAdminError(level)` and write nothing.

- [ ] **Step 1: Write the failing integration tests** (fake IAM; assert the request bodies and the order with `iam.calls`):
  - `add_member_attaches_then_grants_the_member_key_of_the_level` (team node → `team_member`)
  - `add_member_with_admin_grants_the_admin_key`
  - `add_member_with_no_role_only_attaches`
  - `add_member_goes_on_when_the_membership_exists`
  - `add_member_reports_role_not_given_with_the_correlation_id` (GrantRole throws `denial({ correlationId: 'corr-grant' })` → `consoleRuleOf(error) === 'role-not-given'`, `error.correlationId === 'corr-grant'`)
  - `add_member_stops_at_missing_org_membership` (no GrantRole call)
  - `add_member_form_refuses_a_raw_role_key` (`role: 'agent_host'` fails the parse)
  - `change_role_grants_first_then_revokes_the_other_level_key_only` (the row also holds `agent_admin`; it is not revoked)
  - `change_role_to_member_is_refused_for_the_only_admin` (no GrantRole call)
  - `change_role_reports_a_failed_revoke_after_the_grant`
  - `remove_revokes_every_grant_at_the_node_then_detaches` (includes `agent_host` and `gateway_user`)
  - `remove_of_a_grant_only_principal_revokes_and_does_not_detach`
  - `remove_is_refused_for_the_only_admin_and_allowed_when_a_service_account_is_also_admin`
  - `remove_finds_the_grants_when_the_form_prn_is_upper_case`
  - `remove_with_the_grant_api_disabled_only_detaches` (ListRoleGrants throws `denial({ code: Code.Unimplemented, reason: 'capability_disabled' })`, the shape IAM sends per `ts/packages/paigasus-sdk/src/errors/transport-status.ts:21`; first assert that `callIam` maps it to the presentation `disabled`)
  - `remove_writes_nothing_when_the_grant_read_fails`
  - `remove_stops_at_the_first_failed_revoke_and_does_not_detach`
  - `a_node_prn_that_does_not_parse_reaches_iam_not_at_all`
- [ ] **Step 2: Run them and see them fail.**
  Run: `cd ts/apps/iam-console && pnpm exec vitest run tests/integration/members-commands.test.ts`
  Expected: FAIL, the module does not exist.
- [ ] **Step 3: Implement `_members/commands.ts`.**
- [ ] **Step 4: Run the tests again.** Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): add the add, change-role and remove member commands` with the trailer.

---

### Task 6: The Server Actions

**Files:**
- Modify: `ts/apps/iam-console/app/(console)/orgs/actions.ts` (add three actions; remove `attachMembershipAction` and `detachMembershipAction` in Task 9, when their last caller goes)
- Modify: `ts/apps/iam-console/tests/unit/actions-structure.test.ts:24-30` (`EXPECTED`)
- Modify: `ts/apps/iam-console/tests/unit/actions-revalidate.test.ts`

**Interfaces:**
- Produces: `addMemberAction`, `changeRoleAction`, `removeMemberAction`, each `(previous: ActionState, form: FormData) => Promise<ActionState>`. Form field names: `principalPrn`, `nodePrn`, `role`, `membershipId`.
  Each action: `iamClientsForAction()`; `formFields(form, [...])`; the zod parse (`invalidFormInput()` on failure, no revalidate); the command; then `revalidatePath(TENANCY_PATH, 'layout')` whatever the result (D7); return the result.

- [ ] **Step 1: Update the tests first.** `EXPECTED['(console)/orgs/actions.ts']` gets the three names. In `actions-revalidate.test.ts`, add `authz` and `users` mocks next to `tenancy` and three cases: `the member actions revalidate the tenancy layout on success`, `… also after a failed second step` (GrantRole fails), `… not after a refused form`.
- [ ] **Step 2: Run them and see them fail.**
  Run: `cd ts/apps/iam-console && pnpm exec vitest run tests/unit/actions-structure.test.ts tests/unit/actions-revalidate.test.ts`
  Expected: FAIL on the missing exports.
- [ ] **Step 3: Implement the three actions.**
- [ ] **Step 4: Run the tests again.** Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): add the member Server Actions` with the trailer.

---

### Task 7: The members UI (dialogs, row menu, view)

**Files:**
- Modify: `ts/apps/iam-console/app/_components/membership-form.tsx` (role menu on `AttachMembershipForm`)
- Create: `ts/apps/iam-console/app/(console)/orgs/_members/add-member-dialog.tsx` (`'use client'`)
- Create: `ts/apps/iam-console/app/(console)/orgs/_members/member-row-actions.tsx` (`'use client'`)
- Create: `ts/apps/iam-console/app/(console)/orgs/_members/members-view.tsx` (server component)
- Test: `ts/apps/iam-console/tests/unit/add-member-dialog.test.tsx`, `tests/unit/member-row-actions.test.tsx`, `tests/unit/members-view.test.tsx` (all `// @vitest-environment jsdom`)

**Interfaces:**
- Consumes: Tasks 1, 3, 4, 6.
- Produces:
  ```ts
  // membership-form.tsx: two new optional props on AttachMembershipForm
  readonly roleChoice?: { readonly level: NodeLevel } | null;  // null/absent: no role menu (spec 7.4, last bullet)
  readonly onAdded?: () => void;                               // called once per { ok: true } result
  export function AddMemberDialog(props: { nodePrn: string; level: NodeLevel; withRole: boolean; canSearchAll: boolean; action: FormAction; search: UserPickerProps['search']; lookup: UserPickerProps['lookup'] }): ReactElement;
  export function MemberRowActions(props: { row: MemberRowView; node: { prn: string; name: string; level: NodeLevel }; changeRole: FormAction; remove: FormAction }): ReactElement;
  export function MembersView(props: { view: MembersPageView }): ReactElement;
  ```
  `MemberRowView` is the row type of `MembersPageView['rows']` (Task 4). Export it from `load.ts` as `export type MemberRowView = MembersPageView['rows'][number];`.
  UI rules:
  - The role menu is a native `<select name="role">` labelled "Role", options "Member" (`member`, the default) and "Admin" (`admin`). Its value is controlled (`useState`).
  - `AddMemberDialog`: a trigger button "Add a member"; `DialogTitle` "Add a member"; the dialog is controlled (`open` state) and closes on `onAdded`. The dialog renders at a fixed place in `MembersView`, so its result stays mounted through a revalidation.
  - The form error: for `consoleRule === 'role-not-given'`, `FormError` gets `message={MEMBERS_COPY.roleNotGiven}`; for `last-admin`, `message={error.message}`. Other errors use the default copy.
  - `MemberRowActions`: a `DropdownMenu` with the trigger `aria-label` `Actions for <name>`. Items: "Change role" (when `actions.changeRole`) and "Remove" (when `actions.remove`). A blocked item has `disabled` and shows `MEMBERS_COPY.lastAdmin(level)` as its description text. The two dialogs render as siblings of the `DropdownMenu`, not inside its content, and the row-level open state picks one. The component is keyed by `principalPrn` in the table.
  - "Change role" dialog: the Admin/Member select, preselected to the other role; the Member option is `disabled` when `toMemberBlocked`. The own-row warning `MEMBERS_COPY.ownRow(level)` shows when `actions.ownRow`.
  - "Remove" dialog: `MEMBERS_COPY.removeConfirm(name, nodeName, level)`, then a list of the role badges that it revokes (`roleLabel` of each grant), the own-row warning when it applies, and a destructive "Remove" submit. Hidden fields: `principalPrn`, `nodePrn`, `membershipId` (`''` when null).
  - `MembersView`: `<h2>Members</h2>`; a `role="search"` GET form with `q` (`aria-label` "Search members", placeholder "Search by name or email", `maxLength={MAX_SEARCH_TEXT}`) and a `role` select labelled "Role" (All, each of `roleChoices` by `roleLabel`, "No role"; hidden when `!rolesKnown`); the `AddMemberDialog` when `add.allowed`; the notices (`role="status"`); the table with the columns Name, Email, Role (Role hidden when `!rolesKnown`), plus an actions column; the `Pager` with `listHref(path, { q, role, offset })` links.
  - Cells: Name = `displayName(row)` plus a `Badge tone="muted"` with `userStatusLabel` when it is not null. Email = the user's email; `Service account` for a service account; `Unknown user` for `unknown`; empty for `unavailable`. Role = one `Badge` per grant (`roleLabel`), or `No role` with a warning sign and `tone="warning"` when the row has no grant.
  - Empty states: `EmptyState title="No members"` when `total === 0`; `title="No member matches"` when `total > 0` and the filtered list is empty.

- [ ] **Step 1: Write the failing tests.**
  - `add-member-dialog.test.tsx`: `opens_from_the_add_a_member_button`, `posts_role_member_by_default_and_admin_when_chosen` (read the `FormData` the stub action receives), `has_no_role_menu_when_withRole_is_false` (no `role` field posted), `keeps_the_chosen_role_after_a_refused_action`, `add_dialog_shows_the_role_not_given_sentence_and_the_reference` (stub returns an error with `consoleRule` and `correlationId: 'corr-x'`; assert the sentence and `getByTestId('correlation-id')` = `corr-x`), `closes_after_a_success`.
  - `member-row-actions.test.tsx`: `shows_change_role_and_remove_by_the_affordances`, `the_blocked_remove_is_disabled_and_says_why`, `change_role_preselects_the_other_role_and_disables_member_for_the_only_admin`, `remove_lists_every_role_it_revokes`, `remove_shows_the_own_row_warning`, `remove_posts_principal_node_and_membership_id`. Keep jsdom at the pinned 30.0.1 (memory note `jsdom-30-1-window-blur-pin`).
  - `members-view.test.tsx` (render the server component as a plain function with a fixed `MembersPageView`): `shows_name_email_and_role_badges`, `shows_service_account_unknown_user_and_no_role`, `hides_the_role_column_and_filter_when_roles_are_unknown`, `shows_each_notice`, `shows_no_members_and_no_member_matches`, `pager_links_keep_q_and_role`, `has_no_axe_violations` (use the axe helper pattern of `ts/packages/paigasus-ui/tests/axe.ts`, or skip this case if the app has no axe helper and say so in the report).
  - Update `tests/unit/user-picker.test.tsx` only if the new props break its render (they are optional, so it should not change).
- [ ] **Step 2: Run them and see them fail.**
  Run: `cd ts/apps/iam-console && pnpm exec vitest run tests/unit/add-member-dialog.test.tsx tests/unit/member-row-actions.test.tsx tests/unit/members-view.test.tsx tests/unit/user-picker.test.tsx`
  Expected: FAIL, the modules do not exist.
- [ ] **Step 3: Implement the four files.**
- [ ] **Step 4: Run the tests again.** Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): add the members table and the member dialogs` with the trailer.

---

### Task 8: The organization routes (overview, General, Members, Teams)

**Files:**
- Modify: `ts/apps/iam-console/app/(console)/orgs/node-ref.ts` (add `NodeResult`)
- Create: `ts/apps/iam-console/app/(console)/orgs/node-header.tsx`, `ts/apps/iam-console/app/(console)/orgs/overview-rows.tsx`
- Modify: `ts/apps/iam-console/app/(console)/orgs/[org]/load.ts`, `[org]/page.tsx`
- Create: `[org]/general/page.tsx`, `[org]/members/page.tsx`, `[org]/teams/page.tsx`
- Test: `ts/apps/iam-console/tests/integration/org-page.test.ts` (rewrite), `tests/unit/overview-rows.test.tsx` (jsdom)

**Interfaces:**
- Consumes: Tasks 1, 4, 7.
- Produces:
  ```ts
  // node-ref.ts
  export type NodeResult<T> = { readonly kind: 'not-found' } | { readonly kind: 'error'; readonly error: PaigasusError } | { readonly kind: 'ok'; readonly node: T };
  // [org]/load.ts
  export type OrganizationNode = { readonly orgId: string; readonly prn: string; readonly name: string; readonly slug: string; readonly lifecycle: NodeLifecycle };
  export async function loadOrganization(deps: { tenancy: Pick<IamClients['tenancy'], 'getOrganization'> }, params: { org: string }): Promise<NodeResult<OrganizationNode>>;
  export type OverviewData = { readonly general: boolean; readonly members: { readonly shown: boolean; readonly count: string | null }; readonly children: { readonly count: string | null } };
  export async function loadOrganizationOverview(deps: MemberRowsDeps & { tenancy: Pick<IamClients['tenancy'], 'listTeams' | 'listMemberships'>; mayI: MayI }, node: OrganizationNode): Promise<OverviewData>;
  export async function loadOrganizationGeneral(deps: { mayI: MayI }, node: OrganizationNode): Promise<{ canRename: boolean; canArchive: boolean; canRestore: boolean }>;
  export async function loadTeamList(deps: { tenancy: Pick<IamClients['tenancy'], 'listTeams'>; mayI: MayI }, node: OrganizationNode, offset: number): Promise<{ teams: IamResult<TeamList>; canCreateTeam: boolean }>;
  // overview-rows.tsx (server component)
  export function OverviewRows(props: { label: string; base: string; data: OverviewData; children: { title: 'Teams' | 'Projects'; description: string } | null }): ReactElement;
  export function NodeHeader(props: { name: string; slug: string; lifecycle: NodeLifecycle }): ReactElement; // in node-header.tsx
  export function childCountLabel(count: number, noun: 'team' | 'project'): string; // "1 team", "2 teams", "50+ teams" at PAGE_SIZE
  ```
  - `loadOrganization` keeps the rules of today's `loadOrganizationPage` (non-UUID → not-found with no call; `invalid-input` → not-found; other failure → error).
  - Overview rows (spec 7.1): General (`Name, slug, archive`) shown when any of `RenameOrganization`, `ArchiveOrganization`, `RestoreOrganization` is allowed; Members (`Manage members and roles`) shown when `mayI('ListMemberships', node)`, count from `loadMemberRows` (D9) only when shown; Teams (`Teams in this organization`) always shown, count from `listTeams({ orgPrn, limit: PAGE_SIZE, offset: 0n })`. Links: `${base}/general`, `${base}/members`, `${base}/teams`. The `SettingsList` label is `Organization settings`.
  - `[org]/page.tsx`: Breadcrumbs (`Organizations` → org name), `NodeHeader`, `OverviewRows`. It reads no `offset`/`moffset` (old URLs do nothing).
  - `[org]/general/page.tsx`: Breadcrumbs (… → `General`), `NodeHeader`, `<h2>General</h2>`, then today's `ManageSection` with the three org actions.
  - `[org]/members/page.tsx`: reads `q` (`parseSearchText`), `role` (`parseRoleFilter`), `offset` (`parseOffset`); a refused value renders `PageError`. It builds `MembersPageDeps` from `iamClients()`, `mayI()`, `discovery().getServiceState('iam', await sessionToken())` and `currentPrincipal()` (`prn` or null on failure). A loader error renders `PageError` (403 view for forbidden). Then Breadcrumbs (… → `Members`), `NodeHeader`, `MembersView`.
  - `[org]/teams/page.tsx`: Breadcrumbs (… → `Teams`), `NodeHeader`, today's `TeamTable` (moved here, `Pager` path `/iam/orgs/<id>/teams`, no `keep`) and `CreateForm` for "Create team".

- [ ] **Step 1: Rewrite the failing tests.** `org-page.test.ts` keeps its current not-found and 403 cases against `loadOrganization`, and adds: `overview_hides_members_without_ListMemberships_and_makes_no_membership_call`, `overview_counts_members_from_rows_without_batch_get` (asserts zero `users.batchGetUsers` calls), `overview_says_50_plus_teams_for_a_full_page`, `overview_hides_general_when_no_lifecycle_action_is_allowed`, `team_list_pages_with_offset`. `overview-rows.test.tsx`: `renders_the_three_rows_with_links_and_counts`, `omits_a_hidden_row`, `shows_no_count_when_it_is_null`.
- [ ] **Step 2: Run them and see them fail.**
  Run: `cd ts/apps/iam-console && pnpm exec vitest run tests/integration/org-page.test.ts tests/unit/overview-rows.test.tsx`
  Expected: FAIL, the new functions do not exist.
- [ ] **Step 3: Implement the files.** The org overview no longer imports `MembersSection` or `loadMembers`.
- [ ] **Step 4: Run the tests and the typecheck.**
  Run: `cd ts/apps/iam-console && pnpm exec vitest run tests/integration/org-page.test.ts tests/unit/overview-rows.test.tsx && moon run iam-console-ts:typecheck`
  Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): split the organization page into overview, general, members and teams` with the trailer.

---

### Task 9: The team and project routes, and the removal of the old members section

**Files:**
- Modify: `…/teams/[team]/load.ts`, `…/teams/[team]/page.tsx`; Create: `…/teams/[team]/general/page.tsx`, `…/teams/[team]/members/page.tsx`, `…/teams/[team]/projects/page.tsx`
- Modify: `…/projects/[project]/load.ts`, `…/projects/[project]/page.tsx`; Create: `…/projects/[project]/general/page.tsx`, `…/projects/[project]/members/page.tsx`
- Delete: `app/(console)/orgs/members.ts`, `app/(console)/orgs/members-section.tsx`
- Modify: `app/_components/membership-form.tsx` (delete `DetachMembershipButton`), `app/(console)/orgs/actions.ts` (delete `attachMembershipAction`, `detachMembershipAction`), `tests/unit/actions-structure.test.ts`, `tests/unit/actions-revalidate.test.ts`
- Test: `ts/apps/iam-console/tests/integration/team-project-pages.test.ts` (rewrite), `tests/integration/membership-commands.test.ts` (keep the `attachMembership` and `detachMembership` command cases: the commands stay)

**Interfaces:**
- Consumes: Task 8 (`NodeResult`, `OverviewData`, `OverviewRows`, `NodeHeader`, `childCountLabel`).
- Produces: `loadTeam`, `loadTeamOverview`, `loadTeamGeneral`, `loadProjectList` in the team `load.ts`; `loadProject`, `loadProjectOverview`, `loadProjectGeneral` in the project `load.ts`. Same shapes as Task 8 with `TeamNode = OrganizationNode & { teamId: string }` and `ProjectNode = TeamNode & { projectId: string }`. `loadTeam` and `loadProject` keep today's `sameNode` URL checks. The team overview rows are General, Members, Projects (`Projects in this team`, label `Team settings`); the project overview rows are General and Members (label `Project settings`, `children: null`).

- [ ] **Step 1: Rewrite the failing tests.** `team-project-pages.test.ts` keeps today's URL-mismatch and not-found cases against `loadTeam`/`loadProject`, and adds `team_overview_counts_projects_and_members`, `project_overview_has_no_children_row`, `project_list_pages_with_offset`. Remove the two deleted actions from `EXPECTED` and from `actions-revalidate.test.ts`.
- [ ] **Step 2: Run them and see them fail.**
  Run: `cd ts/apps/iam-console && pnpm exec vitest run tests/integration/team-project-pages.test.ts tests/unit/actions-structure.test.ts`
  Expected: FAIL.
- [ ] **Step 3: Implement the routes, then delete the old files and exports.** `grep -rn "members-section\|orgs/members'\|DetachMembershipButton\|attachMembershipAction\|detachMembershipAction" ts/apps/iam-console` must print nothing.
- [ ] **Step 4: Run the app gates.**
  Run: `moon run iam-console-ts:typecheck iam-console-ts:test ts:lint`
  Expected: PASS. `iam-console-ts:test` builds the app first.
- [ ] **Step 5: Commit** `feat(ts): split the team and project pages and remove the old members section` with the trailer.

---

### Task 10: The e2e tier and the kind spec

**Files:**
- Modify: `ts/apps/iam-console/tests/e2e/support/world.ts` (handlers)
- Create: `ts/apps/iam-console/tests/e2e/members.spec.ts`
- Modify: `ts/apps/iam-console/tests/e2e/lifecycle.spec.ts` (paths), `tests/e2e/token-leak.spec.ts:171` (paths), `tests/unit/e2e-rows.test.ts` (21 rows)
- Modify: `ts/apps/iam-console/tests/cluster/phase-a/user-search.spec.ts:33-56`

**Interfaces:**
- Consumes: the routes of Tasks 8 and 9; the dialog names of Task 7.
- World changes in `worldHandlers`:
  - `authz.listRoleGrants`: when `req.scopePrn` is set, answer only the grants whose `scopePrn` equals it. Add one grant `{ id: '0190a1d4-0000-7000-8000-0000000000f6', principalPrn: PRINCIPAL_PRN, roleKey: 'org_admin', scopePrn: ORG_PRN }` to the scripted set (with `withScopes`). Keep the `project_viewer` grant at `OTHER_PROJECT_PRN`.
  - `tenancy.listMemberships`: answer the e2e principal only for `principalKind` 0 or 1, and an empty list for 2.
  - `users.batchGetUsers`: answer `{ users: [{ prn: PRINCIPAL_PRN, email: 'e2e-user@paigasus.test', displayName: 'E2E User', status: 'active' }] }` filtered to the requested PRNs.
  - `authz.grantRole`: answer `{ grant: { id: '0190a1d4-0000-7000-8000-0000000000f7', ...req } }`. `authz.revokeRole`: answer `{}`.
- Path changes: `lifecycle.spec.ts` R14 uses `${TEAM_PATH}/general`, R15 and R16 use `${PROJECT_PATH}/general` (R15's pathname assertion too). `token-leak.spec.ts` adds the three `/members` paths to its list.

- [ ] **Step 1: Write the failing spec.** `members.spec.ts`, one test titled `R21: the org overview links to Members, which shows names and roles, and Add a member gives the chosen role (SMA-931)`:
  1. Sign in, `goto(/iam/orgs/${ORG_ID})`, `waitForHydration`. Assert the `list` named `Organization settings` has the links `General`, `Members` (with `1 member`) and `Teams` (with `1 team`).
  2. Click Members; `waitForURL` to `/iam/orgs/${ORG_ID}/members`. The row with `E2E User` shows `e2e-user@paigasus.test` and the badge `Org admin`.
  3. Click "Add a member"; in the form named `Add member`, use the "Enter a PRN" toggle, type `prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e9`, select `Admin` in "Role", submit.
  4. Assert one new `tenancy.attachMembership` call and then one `authz.grantRole` call with `{ roleKey: 'org_admin', scopePrn: ORG_PRN }`, in that order (compare their indexes in `harness.iam.calls`).
  Change `ROWS` in `e2e-rows.test.ts` to 21 and add the SMA-931 spec section 7.7 to its header comment.
- [ ] **Step 2: Run the unit guards.**
  Run: `cd ts/apps/iam-console && pnpm exec vitest run tests/unit/e2e-rows.test.ts tests/unit/e2e-read-only.test.ts tests/unit/world-actions.test.ts`
  Expected: PASS with `members.spec.ts` in place. With `ROWS` at 21 and the spec file absent, `R21 has exactly one test` fails (check this once).
- [ ] **Step 3: Update `world.ts`, `lifecycle.spec.ts` and `token-leak.spec.ts`.** In the kind spec, after the org link click, `goto` the org's `/members` path, click "Add a member", then use the form named `Add member` as today. Update the `waitForURL` pattern of line 43 to accept the overview path. The kind spec runs only from `ci/kind/run.sh specs a`. It cannot run in this task. `iam-console-ts:typecheck` checks it.
- [ ] **Step 4: Run the e2e tier.**
  Run: `moon run iam-console-ts:test-e2e iam-console-ts:typecheck`
  Expected: PASS, R1-R21. If R21 fails on the role select, check that the dialog's select has the accessible name "Role".
- [ ] **Step 5: Commit** `test(ts): cover the node overview and the members page end to end` with the trailer.

---

### Task 11: The changelog and the full gate

**Files:**
- Modify: `ts/apps/iam-console/CHANGELOG.md` (the `[Unreleased]` section)

- [ ] **Step 1: Write the changelog entry** under `## [Unreleased]`, `### Added` and `### Changed`, in the style of the 0.5.0 entry:
  - Added: a Members page for each organization, team and project, with the name, the email and the role badges of each principal, a search box and a role filter (SMA-931). "Add a member" gives a role (Member by default). Each row has "Change role" and "Remove". The console blocks a change that leaves a node with no admin.
  - Changed: the organization, team and project pages are short overviews with links to General, Members and Teams or Projects. The old `offset` and `moffset` parameters of these pages do nothing. The console needs IAM 0.6.0 (`BatchGetUsers`).
- [ ] **Step 2: Format and check the whole tree.**
  Run: `cd ts && pnpm exec prettier --write . && cd .. && moon run ts:fmt ts:lint paigasus-ui-ts:typecheck paigasus-console-core-ts:typecheck iam-console-ts:typecheck`
  Expected: PASS. `git status --short` shows only files of this plan.
- [ ] **Step 3: Run the full gate graph,** as CI does:
  ```bash
  export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
  moon ci :build :test :lint :fmt :deny :osv :machete :actionlint :typecheck :breaking \
    :affected-smoke :parity-corpus-drift :next-env-drift :wasm-getrandom-free \
    :redis-connect-single-site :iam-docker-policy-single-site :error-code-single-site \
    :http-extractor-envelope :input-liveness :promtool :observability-drift \
    :nats-permissions :release-parity :release-parity-py :release-parity-ts \
    :publish-metadata :version-lockstep :workflow-credentials :pyo3-stub-drift :ruff-ci \
    :next-public-free :helm-render :moon-diagnosis-exec :wasm-lockstep :test-e2e \
    --base origin/main \
    --include-relations
  ```
  Expected: every task passes. On this Mac, no single bash runs every gate (root `CLAUDE.md`, "This development Mac only"). Re-run a gate that fails with `mapfile`, `declare -A`, `local -n` or a 512-byte pipe message under the other bash, and report both results. `paigasus-console-core-ts:test-e2e` and `gateway-console-ts:test-e2e` need Docker.
- [ ] **Step 4: Commit** `docs(ts): record the node pages and the members page in the console changelog` with the trailer.

---

## Self-Review Notes

- Spec 7.1 (routes, rows, counts, hidden rows, `IAM_ACTIONS`, old URLs): Tasks 2, 8, 9. Spec 7.2 (cells, badges, status, filter, search, sort, paging, empty states): Tasks 3, 7. Spec 7.3 (loader, caps, partial failures): Task 4. Spec 7.4-7.6a (dialogs, two-step actions, agent_host, last-admin guard and re-check, own row): Tasks 3, 5, 7. Spec 7.7 (actions, unit, integration, e2e, kind): Tasks 5-10. Spec 7.8 (Badge, settings list): Task 1. Spec 8 (SPDX, `mayI`, `@source`, PR split): Global Constraints.
- The API race between two admins (spec 7.6a) is SMA-932. This plan does not close it.
