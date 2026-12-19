# SMA-917 PR 2: Tool grants in the consoles — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An admin sees and edits the tool grant of a team and of a project in `iam-console`, and of an API key in `gateway-console`. Each screen shows the effective tools and why a tool is blocked.

**Architecture:** `@paigasus/sdk` exports `ToolPolicyService` and three enums. `@paigasus/console-core` gets a `toolPolicies` client, the two new `mayI()` names, and one shared, pure, server-only module `src/tool-grants.ts`: the loader (GetToolGrant, the enforcement state, the capability and permission flags) and the two commands (PutToolGrant, DeleteToolGrant) with the rejection mapping. `@paigasus/ui` gets a domain-free `ChecklistPicker`. Each app keeps its own client panel and its own copy (the plan D16 rule of `error-copy.ts`: two products, two copies; console-core bans React in `src/`).

**Tech Stack:** TypeScript, Next.js 16 App Router (Server Actions), React 19, zod 4, Connect (protobuf-es 2), vitest 5 (jsdom for components), Playwright 1.63 against the fake IAM, Tailwind v4, Moon 2.6.

**Spec:** `docs/superpowers/specs/2026-12-17-sma-917-team-key-tool-grants-design.md` (§5.9 and the console line of §6).
**Depends on:** `docs/superpowers/plans/2026-12-17-sma-917-pr1-iam-tool-grants.md`. **PR 2 starts after PR 1 is merged.** It needs the regenerated TS bindings (`ts/packages/paigasus-proto/src/generated/**`) with `GetToolGrant`, `PutToolGrant`, `DeleteToolGrant`, the grant messages and reasons 71-75, and the Rust wire names `ManageToolGrants` / `ReadToolGrants` in `action.rs` (the console-core action-name test reads them).

## Global Constraints

- Branch: `feature/sma-917-console-tool-grants` off `main` after PR 1 merged. Linear can close SMA-917 when PR 1 merges (two linked PRs). Check the issue state after PR 1 and set it back to In Progress if needed. Close it by hand after this PR merges.
- Every new source file opens with `// SPDX-License-Identifier: Apache-2.0`.
- Commits: conventional, scope `ts` (`feat(ts): …`, `test(ts): …`), and end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. No `#NNN` line in a commit body.
- Every shell step first runs `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Verification uses Moon targets. A focused vitest run uses `pnpm exec vitest run <file>` inside the package directory (never `pnpm --filter <pkg> test`, which is a silent no-op).
- Relative value imports are extensionless (Turbopack).
- An app never imports `@paigasus/proto`. Enums reach an app through `@paigasus/sdk/iam/types`; reasons through `@paigasus/sdk/errors/types`.
- No Server Action calls `mayI()`. Every action calls `iamClientsForAction()` first, then a zod check of only the fields it reads, then a pure command. A `relogin` result never revalidates.
- `mayI()` is cosmetic and fails open. IAM decides every read and write.
- The wire values (proto, PR 1 Task 2): `ToolGrantSubject{ oneof subject { node_prn | api_key_id } }`; `GetToolGrantResponse{ restricted, names[ToolGrantName{name,state,blocked_at}], revision (uint64), set_by, set_at_level, updated_at, parent_effective[ToolGrantParentName{name,new_not_selected}] }`; `Put/DeleteToolGrantResponse{ oneof result { accepted ToolGrantWriteAccepted{revision,grants_version} | rejected ToolPolicyRejections } }`. In TS (protobuf-es 2): `subject: { case: 'nodePrn', value } | { case: 'apiKeyId', value }`, `result: { case: 'accepted' | 'rejected', value }`, `revision: bigint`.
- Authorization (spec §5.4): `ManageToolGrants` at the parent — a team at the org PRN, a project at its team PRN, a key at the key's scope PRN. `ReadToolGrants` at the subject's own PRN (the key's scope PRN for a key).
- The enforcement state is `GetToolGrantResponse.enforcement` (PR 1 Task 2). Any caller who passes `ReadToolGrants` gets it, so team and project admins need no `ReadToolPolicies`. The console makes no `GetToolPolicySettings` or `GetToolPolicySet` call. `UNSPECIFIED` (an older IAM, or version skew) shows no notice: the same as `enforced`. PR 2 does not change IAM.
- The capability key of `ToolPolicyService` is `iam.tool.policies` (`service_info.proto:155`). Without it, no Tools row, link or panel shows.
- A revision mismatch is NOT a `rejected` result. The merged IAM answers it as gRPC `ABORTED` with the reason `tool-policy-version-conflict` (`grant_rpcs.rs:230`, `adapters/grpc/convert.rs:1117`). The SDK maps `Aborted` to the presentation `conflict`, so `callIam` gives the right result. The fake IAM worlds of both e2e tiers throw `denial({ code: Code.Aborted, reason: 'tool-policy-version-conflict' })`. Spec §5.3 and §5.8 say the same.
- The tool grant panel is keyed by the stable subject (the node PRN or the key id), never by the revision. The editor inside the panel is keyed by the revision. The save form never uses `<form action>`. A save and an "Inherit all" dispatch run inside `startTransition`. The wrapper of the action catches a rejected promise.
- The fake IAM log is a property: `iam.calls` (an array) and `iam.callsTo(method)` (a filter). Tests share the log in one file, so compare the length before and after. They never assert an empty log.
- Comments never count the IAM clients ("six", "seven"). Write "the IAM clients".
- New e2e rows: `iam-console` R22, `gateway-console` R31.

## Review Focus

1. **The selection must survive the search filter.** A checked tool that the search hides must still be submitted. Pinned in Task 5 by `submits_every_selected_value_while_the_filter_hides_some`.
2. **Stored names that are blocked above stay unless the admin removes them.** A save must not drop them by accident (spec §4 "stored as written"). Pinned in Task 6 by `keeps_blocked_and_out_of_catalog_names_checked_by_default` and in Task 4 by `put_sends_the_names_as_given`.
3. **The read-only check asks `ManageToolGrants` at the PARENT PRN, not at the page's PRN.** Pinned in Task 3 by `asks_manage_at_the_parent_and_read_nothing_at_the_page`.
4. **A rejection is not a success.** `PutToolGrant` answers OK with `result.case === 'rejected'`. Pinned in Task 4 by `a_rejected_answer_is_a_failed_result_with_the_reason`.
5. **Version conflict copy.** A stale revision (gRPC `ABORTED`, reason `tool-policy-version-conflict`) must say "someone changed this", not "invalid input". Pinned in Task 4 (`the_version_conflict_has_the_conflict_presentation`) and in Tasks 6 and 10 (the `FORM_REASON_COPY` rows).
6. **A success keeps its message.** An accepted write gives a new revision. The result "Tools saved." must stay on screen, and the edit state must reset to the new data. Pinned in Tasks 6 and 10 by `a_success_keeps_the_message_and_resets_the_editor`, in Task 8 by `the_panel_key_does_not_change_with_the_revision`, and in Task 13 by `the_panel_key_is_the_key_id_and_not_the_revision`.
7. **A failed save keeps the selection on the screen and in the next submit.** Pinned in Tasks 6 and 10 by `a_failed_save_keeps_the_selection`.

---

## File Structure

**ts/packages/paigasus-sdk/**
- `src/iam.ts`, `src/index.ts` — export `ToolPolicyService`.
- `src/iam/types.ts` — export `ToolGrantLevel`, `ToolGrantNameState`, `ToolGrantEnforcement`.
- `src/errors.ts`, `src/index.ts` — export `reasonFromWire`.
- `src/errors/presentation.ts` — no edit: PR 1 Task 2 adds rows 71-75. Task 1 Step 1 only checks them.
- `tests/iam-tool-policy.test.ts` (new).

**ts/packages/paigasus-console-core/**
- `src/iam-clients.ts` — `toolPolicies` client; `src/runtime.ts` — comments with no client count.
- `src/authorize.ts` — `ManageToolGrants`, `ReadToolGrants` in `IAM_ACTIONS`.
- `src/form.ts` — `formValues`.
- `src/tool-grants.ts` (new) — view types, `GetToolGrantResponseShape`, loader, enforcement, commands, rejection mapping.
- `src/index.ts` — exports.
- `testing/fake-iam.ts` — `toolPolicies: ToolPolicyService`.
- `tests/unit/action-names.test.ts`, `tests/unit/form.test.ts`, `tests/unit/tool-grants-view.test.ts` (new), `tests/integration/tool-grants.test.ts` (new), `tests/integration/tool-policy-client.test.ts` (new).

**ts/packages/paigasus-ui/**
- `src/components/checklist-picker.tsx` (new), `src/index.ts`.
- `tests/checklist-picker.test.tsx` (new).

**ts/apps/iam-console/**
- `app/(console)/orgs/_tools/copy.ts` (new), `_tools/tool-grant-panel.tsx` (new), `_tools/actions.ts` (new), `_tools/tools-page.tsx` (new), `_tools/revalidation.ts` (new).
- `app/_components/confirm-button.tsx` (new, a copy of the gateway-console file), `app/_components/use-hydrated.ts` (new, a copy of the gateway-console file).
- `app/(console)/orgs/[org]/teams/[team]/tools/page.tsx` (new), `.../projects/[project]/tools/page.tsx` (new).
- `app/(console)/orgs/[org]/load.ts` (`OverviewData.tools`), `[org]/teams/[team]/load.ts`, `.../projects/[project]/load.ts`, `app/(console)/orgs/overview-rows.tsx`.
- `app/_components/error-copy.ts` — six reason rows.
- `tests/unit/tool-grant-panel.test.tsx` (new), `tests/unit/tool-grant-page.test.ts` (new), `tests/unit/overview-rows.test.tsx`, `tests/unit/actions-structure.test.ts`, `tests/unit/actions-revalidate.test.ts`, `tests/unit/error-copy.test.ts`, `tests/unit/e2e-rows.test.ts`, `tests/integration/support.ts` (`clientsFor` gets `toolPolicies`), `tests/integration/team-project-pages.test.ts`.
- `tests/e2e/support/world.ts` (`ALL_ACTIONS`, `toolGrantHandlers`), `tests/e2e/tool-grants.spec.ts` (new).

**ts/apps/gateway-console/**
- `app/(console)/tool-grants/copy.ts` (new), `tool-grants/actions.ts` (new), `tool-grants/revalidation.ts` (new).
- `app/_components/tool-grant-panel.tsx` (new). The existing `app/_components/confirm-button.tsx`, `use-hydrated.ts` and `form-error.tsx` are the sources of the iam-console copies.
- `app/(console)/service-accounts/{load.ts,view.ts,block.tsx,service-account-id.ts}`, `app/_components/{service-account-section.tsx,service-account-panel.tsx}`.
- `app/(console)/orgs/[org]/{load.ts,page.tsx}`, `.../projects/[project]/{load.ts,page.tsx}`.
- `app/_components/error-copy.ts` — six reason rows.
- `README.md` — the row lists up to R31.
- `tests/unit/tool-grant-panel.test.tsx` (new), `tests/unit/service-account-panel-tools.test.tsx` (new), `tests/unit/service-account-id.test.ts`, `tests/unit/service-account-section.test.tsx`, `tests/unit/service-accounts-block.test.tsx`, `tests/unit/token-panel-missing.test.tsx`, `tests/unit/actions-structure.test.ts`, `tests/unit/actions.test.ts`, `tests/unit/error-copy.test.ts`, `tests/unit/e2e-rows.test.ts`, `tests/integration/service-account-section.test.ts`, `tests/integration/org-settings-load.test.ts`, `tests/integration/project-settings-load.test.ts`.
- `tests/e2e/support/world.ts` (the world, `seedApiKey`, the grant handlers), `tests/e2e/key-tool-grants.spec.ts` (new).

---

## Task 1: SDK exports

**Files:** Modify `ts/packages/paigasus-sdk/src/iam.ts`, `src/index.ts`, `src/iam/types.ts`, `src/errors.ts`; Create `ts/packages/paigasus-sdk/tests/iam-tool-policy.test.ts`.

**Interfaces:**
- Produces: `export { ToolPolicyService } from '@paigasus/proto/iam'` through `./iam` and the root barrel. `export { ToolGrantLevel, ToolGrantNameState, ToolGrantEnforcement } from '@paigasus/proto/iam'` through `./iam/types` and the root barrel. `export function reasonFromWire(wire: string): ErrorReason | null` through `./errors` and the root barrel (wraps `fromWireReason` of `@paigasus/proto`; `undefined` becomes `null`).

- [ ] **Step 1: Precondition.** `grep -c "TOOL_GRANT_" ts/packages/paigasus-sdk/src/errors/presentation.ts`. Expected: 5 (PR 1 Task 2 added the rows). If it is not 5, stop: PR 1 is not merged in this branch, or it is wrong. Do not add the rows here.
- [ ] **Step 2: Failing tests** in `tests/iam-tool-policy.test.ts` (mock `createGrpcTransport` the way `iam-factory.test.ts` does):
  - `the_tool_policy_client_reaches_get_tool_grant`: `createIamClient(ToolPolicyService, OPTIONS, { bearer: 't' }).getToolGrant({ subject: { subject: { case: 'nodePrn', value: 'prn:x' } } })` → the recorded call has `method.parent.typeName === 'paigasus.iam.v1.ToolPolicyService'`, `method.name === 'GetToolGrant'`, `method.output.typeName === 'paigasus.iam.v1.GetToolGrantResponse'`.
  - `tool_policy_service_has_the_three_grant_rpcs`: `ToolPolicyService.methods.map((m) => m.name)` contains `GetToolGrant`, `PutToolGrant`, `DeleteToolGrant`.
  - `the_grant_enums_are_guard_free`: import from `../src/iam/types` → `ToolGrantNameState.BLOCKED_ABOVE === 2`, `ToolGrantLevel.PROJECT === 3`, `ToolGrantEnforcement.LOG_ONLY === 2`.
  - `reason_from_wire_resolves_the_grant_reasons`: `reasonFromWire('tool-grant-exceeds-parent') === ErrorReason.TOOL_GRANT_EXCEEDS_PARENT`; `reasonFromWire('tool-policy-version-conflict') === ErrorReason.TOOL_POLICY_VERSION_CONFLICT`; `reasonFromWire('nope') === null`.
- [ ] **Step 3: Run.** `cd ts/packages/paigasus-sdk && pnpm exec vitest run tests/iam-tool-policy.test.ts`. Expected: fail (no export `ToolPolicyService`, `reasonFromWire`).
- [ ] **Step 4: Implement** the exports. Keep the explicit-name rule of `src/index.ts`.
- [ ] **Step 5: Run.** `moon run paigasus-sdk-ts:test paigasus-sdk-ts:typecheck`. Expected: pass (`index-barrel.test.ts` and `server-guard.test.ts` included).
- [ ] **Step 6: Commit.** `git add ts/packages/paigasus-sdk` — `feat(ts): export the tool policy client and the grant enums from the sdk (SMA-917)`.

## Task 2: console-core client, action names and fake IAM

**Files:** Modify `ts/packages/paigasus-console-core/src/iam-clients.ts`, `src/runtime.ts`, `src/authorize.ts`, `testing/fake-iam.ts`, `tests/unit/action-names.test.ts`; `ts/apps/iam-console/tests/e2e/support/world.ts` (`ALL_ACTIONS`). Create `ts/packages/paigasus-console-core/tests/integration/tool-policy-client.test.ts`.

**Interfaces:**
- Produces: `IamClients.toolPolicies: Client<typeof ToolPolicyService>` (with the correlation Proxy, in `createIamClients`); `IAM_ACTIONS` gains `'ManageToolGrants'`, `'ReadToolGrants'` (comment: "SMA-917: the Tools tab and the key Tools panel ask ReadToolGrants at the subject and ManageToolGrants at the parent"); fake IAM `SERVICES.toolPolicies = ToolPolicyService` with no default answers, so handler keys are `'toolPolicies.getToolGrant'`, `'toolPolicies.putToolGrant'`, `'toolPolicies.deleteToolGrant'`, `'toolPolicies.getToolPolicySettings'`, `'toolPolicies.getToolPolicySet'`.
- Comments: the comments that count the clients ("six" in `src/runtime.ts` lines 62 and 72, "seven" in `src/iam-clients.ts` line 52, "six" in the header of `testing/fake-iam.ts`) become wrong. Write "the IAM clients" with no number.

The fake IAM log is a property and a filter: `iam.calls` is an array of all calls, and `iam.callsTo(method)` is the filtered list. There is no `iam.calls()` function.

- [ ] **Step 1: Failing tests.**
  - `action-names.test.ts`: new case `holds the two tool grant names` → `expect(IAM_ACTIONS).toEqual(expect.arrayContaining(['ManageToolGrants', 'ReadToolGrants']))`. The `it.each` wire check then also proves PR 1's Rust names.
  - `tool-policy-client.test.ts`: `an_unscripted_grant_rpc_answers_unimplemented` (fake IAM with no handler; `createIamClients(...).toolPolicies.getToolGrant({})` rejects with `Code.Unimplemented`, AND `iam.callsTo('toolPolicies.getToolGrant')` has length 1: a rejection alone does not prove the route, see `tests/integration/outbox-client.test.ts`); `a_scripted_get_tool_grant_carries_the_correlation_id` (handler returns `{ restricted: false }`; `iam.callsTo('toolPolicies.getToolGrant')` has length 1 and its first entry has `correlationId === 'corr-1'`).
- [ ] **Step 2: Run.** `cd ts/packages/paigasus-console-core && pnpm exec vitest run tests/unit/action-names.test.ts tests/integration/tool-policy-client.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.** Add the two names to `ALL_ACTIONS` in `ts/apps/iam-console/tests/e2e/support/world.ts` in the same commit, or `iam-console`'s `world-actions.test.ts` reds. Change the three client-count comments.
- [ ] **Step 4: Run.** `moon run paigasus-console-core-ts:test paigasus-console-core-ts:typecheck iam-console-ts:test`. Expected: pass. (`paigasus-console-core-ts:test` needs Docker for its container suite.)
- [ ] **Step 5: Commit.** `git add ts/packages/paigasus-console-core/src/iam-clients.ts ts/packages/paigasus-console-core/src/runtime.ts ts/packages/paigasus-console-core/src/authorize.ts ts/packages/paigasus-console-core/testing/fake-iam.ts ts/packages/paigasus-console-core/tests ts/apps/iam-console/tests/e2e/support/world.ts` — `feat(ts): add the tool policy client and the tool grant action names to console-core (SMA-917)`.

## Task 3: The shared loader and the view model

**Files:** Create `ts/packages/paigasus-console-core/src/tool-grants.ts`, `tests/unit/tool-grants-view.test.ts`, `tests/integration/tool-grants.test.ts`. Modify `src/index.ts`.

**Interfaces:** (plain data only in the view types: no bigint, no proto message; a client component imports them with `import type`.)

```ts
export const TOOL_POLICIES_CAPABILITY = 'iam.tool.policies';
export function toolPoliciesCapabilityOf(state: ServiceState): boolean; // available && includes(TOOL_POLICIES_CAPABILITY)

export type ToolGrantSubjectRef = { readonly kind: 'node'; readonly prn: string } | { readonly kind: 'key'; readonly id: string };
export type ToolGrantLevelView = 'organization' | 'team' | 'project';
/** From GetToolGrantResponse.enforcement. 'enforced' and the UNSPECIFIED value show no notice. */
export type EnforcementView = 'enforced' | 'off' | 'log-only' | 'no-tenant-set';
export type StoredNameView = { readonly name: string; readonly state: 'effective' | 'blocked-above' | 'not-in-catalog'; readonly blockedAt: ToolGrantLevelView | null };
export type ParentNameView = { readonly name: string; readonly newNotSelected: boolean };
export type ToolGrantOk = {
  readonly kind: 'ok';
  readonly subject: ToolGrantSubjectRef;
  readonly restricted: boolean;
  /** uint64 as a decimal string; "0" when not restricted. */
  readonly revision: string;
  readonly names: readonly StoredNameView[];        // sorted by name
  readonly parentEffective: readonly ParentNameView[]; // IAM's order (sorted)
  readonly setBy: string | null;                     // null when not restricted or empty
  readonly setAtLevel: ToolGrantLevelView | null;
  readonly updatedAt: string | null;                 // YYYY-MM-DD, UTC
  readonly canManage: boolean;
  readonly enforcement: EnforcementView;
};
export type ToolGrantView =
  | { readonly kind: 'disabled' }                    // no iam.tool.policies capability: no call made
  | { readonly kind: 'denied' }                      // GetToolGrant answered forbidden
  | { readonly kind: 'error'; readonly error: PaigasusError }
  | ToolGrantOk;

/** The answer of GetToolGrant. Define it here; no other module defines it. */
export type GetToolGrantResponseShape = Awaited<ReturnType<IamClients['toolPolicies']['getToolGrant']>>;

export type ToolGrantDeps = {
  readonly toolPolicies: Pick<IamClients['toolPolicies'], 'getToolGrant'>;
  readonly mayI: MayI;
  readonly iam: ServiceState;
};
export type ToolGrantParams = {
  readonly subject: ToolGrantSubjectRef;
  /** §5.4: the PRN where ManageToolGrants is checked (org for a team, team for a project, scope for a key). */
  readonly managePrn: string;
  /** false when the subject or its scope node is not active (lifecycle view not 'active'). */
  readonly writable: boolean;
};
export function subjectToPb(subject: ToolGrantSubjectRef): { subject: { case: 'nodePrn'; value: string } | { case: 'apiKeyId'; value: string } };
export function levelOf(level: ToolGrantLevel): ToolGrantLevelView | null;      // UNSPECIFIED → null
export function grantViewOf(answer: GetToolGrantResponseShape, subject: ToolGrantSubjectRef): Omit<ToolGrantOk, 'canManage'>;
export function enforcementOf(value: ToolGrantEnforcement): EnforcementView;  // UNSPECIFIED → 'enforced' (no notice)
export async function loadToolGrant(deps: ToolGrantDeps, params: ToolGrantParams): Promise<ToolGrantView>;
```

`ToolGrantParams` has no `orgPrn` field: nothing reads it. No caller passes one.

Rules the tests fix: `loadToolGrant` makes no call when the capability is absent. Otherwise, in parallel: `getToolGrant` and `mayI('ManageToolGrants', managePrn)`. `canManage = writable && mayManage`. A `forbidden` GetToolGrant is `denied`; any other failure is `error`. `enforcementOf`: `ENFORCED` → `enforced`; `LOG_ONLY` → `log-only`; `OFF` → `off`; `NO_TENANT_SET` → `no-tenant-set`; `UNSPECIFIED` → `enforced` (no notice). This is a plan decision: IAM from PR 1 never sends `UNSPECIFIED`, so it means version skew, and a wrong notice is worse than none. No other call reads the mode. A name with state `ToolGrantNameState.UNSPECIFIED` also means version skew (IAM never sends it). `grantViewOf` maps it to `state: 'blocked-above'` with `blockedAt: null`. The panel then shows the note "Blocked above." (`TOOLS_COPY.blockedAt(null)`).

- [ ] **Step 1: Failing tests.**
  - Unit (`tool-grants-view.test.ts`): `grant_view_maps_every_name_state` (EFFECTIVE, BLOCKED_ABOVE with `blockedAt: TEAM` → `'team'`, NOT_IN_CATALOG → `blockedAt: null`); `grant_view_maps_an_unspecified_name_state_to_blocked_above` (`state 'blocked-above'`, `blockedAt null`); `grant_view_of_an_unrestricted_answer_has_no_set_by` (`restricted: false` → `revision '0'`, `setBy null`, `setAtLevel null`, `updatedAt null`); `grant_view_keeps_parent_new_not_selected`; `grant_view_turns_the_revision_into_a_string` (`7n` → `'7'`); `enforcement_of_maps_every_enum_value` (`it.each` over `ENFORCED` → `enforced`, `LOG_ONLY` → `log-only`, `OFF` → `off`, `NO_TENANT_SET` → `no-tenant-set`, `UNSPECIFIED` → `enforced`); `subject_to_pb_uses_the_oneof` (node → `nodePrn`, key → `apiKeyId`). Build an answer with `create(GetToolGrantResponseSchema, …)` or through the fake IAM.
  - Integration (`tool-grants.test.ts`, fake IAM): `makes_no_call_without_the_capability` (read `iam.calls.length` before the load and after it: equal. The log is shared in the file, so never assert an empty log. The view is `disabled`); `asks_manage_at_the_parent_and_read_nothing_at_the_page` (a recording `mayI` gets exactly `[['ManageToolGrants', TEAM_PRN]]` for a project subject; the GetToolGrant request, from `iam.callsTo('toolPolicies.getToolGrant')`, has `subject.case === 'nodePrn'` and the project PRN); `a_forbidden_get_is_denied`; `a_degraded_get_is_an_error`; `read_only_when_not_writable_even_if_may_manage`; `read_only_when_may_manage_is_false`; `enforcement_comes_from_the_grant_answer` (a handler answers `enforcement: NO_TENANT_SET` → view `enforcement === 'no-tenant-set'`); `loads_no_other_enforcement_call` (`iam.callsTo('toolPolicies.getToolPolicySettings')` and `iam.callsTo('toolPolicies.getToolPolicySet')` both have length 0, for a caller that is not `org_admin`).
- [ ] **Step 2: Run.** `cd ts/packages/paigasus-console-core && pnpm exec vitest run tests/unit/tool-grants-view.test.ts tests/integration/tool-grants.test.ts`. Expected: fail (module missing).
- [ ] **Step 3: Implement** `src/tool-grants.ts` (`import 'server-only'` first; all IAM calls through `callIam`; enums from `@paigasus/sdk/iam/types`). Export the names above from `src/index.ts`.
- [ ] **Step 4: Run.** `moon run paigasus-console-core-ts:test paigasus-console-core-ts:typecheck`. Expected: pass.
- [ ] **Step 5: Commit.** `git add ts/packages/paigasus-console-core/src ts/packages/paigasus-console-core/tests` — `feat(ts): load the tool grant view in console-core (SMA-917)`.

## Task 4: The shared commands and the rejection mapping

**Files:** Modify `ts/packages/paigasus-console-core/src/tool-grants.ts`, `src/form.ts`, `src/index.ts`, `tests/unit/form.test.ts`, `tests/integration/tool-grants.test.ts`, `tests/unit/tool-grants-view.test.ts`.

**Interfaces:**

```ts
// form.ts
/** Every non-empty string value of `name`, trimmed, in form order. A File value is dropped. */
export function formValues(form: FormData, name: string): string[];

// tool-grants.ts
export const MAX_GRANT_NAMES = 2000;          // a request bound only; IAM's limits.max_tools decides
const UINT64_MAX = 18_446_744_073_709_551_615n;
// The refine tests the regex itself, so BigInt never sees a value that is not a decimal number.
const revisionField = z.string().trim().regex(/^\d{1,20}$/).refine((value) => /^\d{1,20}$/.test(value) && BigInt(value) <= UINT64_MAX);
export const toolGrantSubjectForm = z.discriminatedUnion('subjectKind', [
  z.object({ subjectKind: z.literal('node'), subject: prnField }),
  z.object({ subjectKind: z.literal('key'), subject: z.string().trim().pipe(z.uuid()) }),
]);
export const putToolGrantForm = z.object({ grant: toolGrantSubjectForm, expectedRevision: revisionField, names: z.array(z.string().trim().min(1).max(256)).max(MAX_GRANT_NAMES) });
export const deleteToolGrantForm = z.object({ grant: toolGrantSubjectForm, expectedRevision: revisionField });
export type PutToolGrantInput = z.infer<typeof putToolGrantForm>;
export type DeleteToolGrantInput = z.infer<typeof deleteToolGrantForm>;
/** Builds the zod input from a form: subjectKind, subject, expectedRevision (formFields) and every `names` field (formValues). */
export function toolGrantFormInput(form: FormData, withNames: boolean): unknown;
/** The rejection with the highest priority, as a PaigasusError that never repeats IAM's message to the user. */
export function toolGrantRejection(rejections: readonly { readonly reason: string; readonly message: string }[]): PaigasusError;
export async function putToolGrant(deps: { readonly toolPolicies: Pick<IamClients['toolPolicies'], 'putToolGrant'> }, input: PutToolGrantInput): Promise<ActionResult>;
export async function deleteToolGrant(deps: { readonly toolPolicies: Pick<IamClients['toolPolicies'], 'deleteToolGrant'> }, input: DeleteToolGrantInput): Promise<ActionResult>;
```

Rules:
- **A revision mismatch is NOT in `rejected`.** The merged IAM (`grant_rpcs.rs:230`, `adapters/grpc/convert.rs:1117`) answers it as gRPC `ABORTED` with the reason `tool-policy-version-conflict`. The SDK maps `Aborted` to the presentation `conflict` (`transport-status.ts:38`), so `callIam` already gives the right result. `toolGrantRejection` has no row for this reason. The commands need no special code for it.
- Priority order of the rejections: `tool-grant-subject-invalid`, `tool-grant-subject-archived`, `tool-grant-exceeds-parent`, `tool-grant-unknown-tool`, `tool-grant-set-too-large`, then the first other entry.
- The error object is complete. It is built as `{ ...neverReachedIam({ presentation: 'invalid-input', message: 'IAM refused the change.', transport: { kind: 'grpc', code: Code.FailedPrecondition, codeName: 'FailedPrecondition' } }), domain: ErrorDomain.IAM, rawDomain: 'iam.paigasus.io', reason: reasonFromWire(raw), rawReason: raw }`. `neverReachedIam` is in `src/errors.ts` and takes exactly `presentation`, `message` and `transport`; it sets `correlationId: null`, `requestId: null`, `retryable: false` and `metadata: {}`. (IAM answered OK with a rejection; the console reports it in the shape of a precondition failure.) The user never sees the message.
- An empty `rejected` list gives `neverReachedIam({ presentation: 'generic', … })`. An answer with no `result` case gives the same (version skew).
- The command sends the names exactly as given: no dedupe, no filter (IAM canonicalises, PR 1 Task 16).
- `revisionField` rejects a value over the uint64 limit. A larger value would make protobuf serialization throw an error that is not a `ConnectError`, and `callIam` would throw it again.

- [ ] **Step 1: Failing tests.**
  - `form.test.ts`: `form_values_reads_every_value_and_drops_blanks_and_files`.
  - `tool-grants-view.test.ts`: `rejection_priority_picks_subject_invalid_before_exceeds_parent`; `a_rejection_error_is_a_complete_paigasus_error` (every `PaigasusError` field is present: `message`, `rawDomain`, `requestId`, `retryable`, `metadata`, `domain` is `ErrorDomain.IAM`); `an_unknown_rejection_reason_keeps_the_raw_reason` (`reason null`, `rawReason 'x-new'`); `put_form_refuses_a_bad_revision_and_a_bad_key_id` (revisions `'-1'`, `'abc'`, `'18446744073709551616'` and key `'not-a-uuid'` → `success: false`; revision `'18446744073709551615'` → `success: true`); `put_form_accepts_an_empty_name_list` (an empty grant blocks all tools and is valid).
  - `tool-grants.test.ts`: `put_sends_the_names_as_given` (request `names` equal `['b', 'a', 'gone.tool']`, `expectedRevision === 3n`, `subject.subject.case === 'apiKeyId'`); `an_accepted_put_is_ok`; `a_rejected_answer_is_a_failed_result_with_the_reason` (`{ ok: false, error: { presentation: 'invalid-input', rawReason: 'tool-grant-exceeds-parent' } }`); `the_version_conflict_has_the_conflict_presentation` (the fake IAM handler for `toolPolicies.putToolGrant` throws `denial({ code: Code.Aborted, reason: 'tool-policy-version-conflict' })`; the result is `{ ok: false, error: { presentation: 'conflict', reason: ErrorReason.TOOL_POLICY_VERSION_CONFLICT } }`); `delete_sends_the_expected_revision`; `a_denied_put_is_forbidden`.
- [ ] **Step 2: Run.** `cd ts/packages/paigasus-console-core && pnpm exec vitest run tests/unit/form.test.ts tests/unit/tool-grants-view.test.ts tests/integration/tool-grants.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** `moon run paigasus-console-core-ts:test paigasus-console-core-ts:typecheck`. Expected: pass.
- [ ] **Step 5: Commit.** `git add ts/packages/paigasus-console-core/src ts/packages/paigasus-console-core/tests` — `feat(ts): add the tool grant commands to console-core (SMA-917)`.

## Task 5: `ChecklistPicker` in `@paigasus/ui`

**Files:** Create `ts/packages/paigasus-ui/src/components/checklist-picker.tsx`, `tests/checklist-picker.test.tsx`. Modify `src/index.ts`.

**Interfaces:** (`'use client'`; no Next import — `no-next-imports.test.ts`; hand-written, no shadcn CLI.)

```ts
export interface ChecklistItem {
  value: string;
  /** Default: value. */
  label?: string;
  /** A short tag after the label, for example "New, not selected". */
  mark?: string;
  /** A second line, for example "Blocked by the team grant". */
  note?: string;
  /** Default: namespaceOf(value). */
  group?: string;
}
export interface ChecklistPickerProps {
  items: readonly ChecklistItem[];
  selected: ReadonlySet<string>;
  onSelectedChange: (next: ReadonlySet<string>) => void;
  /** The legend of the fieldset, and the accessible name of the list. */
  label: string;
  /** When set, one <input type="hidden" name={name} value=…> per selected value that is in `items`, in items order, ALWAYS (also for values the filter hides). */
  name?: string;
  readOnly?: boolean;
  searchLabel?: string;       // default 'Search'
  emptyMessage?: string;      // default 'Nothing matches.' Shown when no item is visible.
  className?: string;
}
/** The text before the first '.', or '' when there is no dot or the dot is first. */
export function namespaceOf(value: string): string;
export function ChecklistPicker(props: ChecklistPickerProps): ReactElement;
```

Behaviour: a search input (`role="searchbox"`, case-insensitive substring over value and label); groups sorted by name, the `''` group last with the heading "Other"; each group is a `<fieldset>` with a `<legend>` and a tri-state group checkbox ("Select all in <group>", `indeterminate` when partly selected) that acts on the VISIBLE items of the group only; each item is a native `<input type="checkbox">` with a `<label>`; a live count line "N of M selected" (`aria-live="polite"`); `readOnly` disables every checkbox and the group boxes. Checkboxes carry no `name`; only the hidden inputs submit.

Two rules that keep the owning form correct:
- **The search input has no `name`, and its `onKeyDown` calls `preventDefault()` for the Enter key.** HTML submits a form when the user presses Enter in a text input. The picker sits inside the save form of the panel. Enter must not save.
- **Only a selected value that is in `items` counts.** The hidden inputs, the "N of M selected" line and the group boxes use only the selected values that are in `items`. A value in `selected` that has no item (for example a parent name that a refresh removed) is not submitted and is not counted. `onSelectedChange` still gets the full set that the user changed, without any silent drop of values the picker did not touch.

- [ ] **Step 1: Failing tests** (`tests/checklist-picker.test.tsx`, a controlled wrapper with `useState`):
  - `namespace_of_takes_the_text_before_the_first_dot` (`'github.create_issue'` → `'github'`, `'a.b.c'` → `'a'`, `'plain'` → `''`, `'.x'` → `''`).
  - `groups_items_by_namespace_with_other_last` (headings in order `github`, `web`, `Other`).
  - `toggles_one_item` (click label `web.search` → `onSelectedChange` set holds it).
  - `filters_by_search_case_insensitively` (`'CREATE'` shows `github.create_issue` only; the default empty message for `'zzz'`).
  - `shows_the_empty_message_prop` (`emptyMessage="The tool catalog is empty."` and `items=[]` → that text shows).
  - `submits_every_selected_value_while_the_filter_hides_some` (render inside `<form>`, select two, search hides one; `new FormData(form).getAll('names')` holds both).
  - `enter_in_the_search_does_not_submit_the_form` (render inside a `<form onSubmit={spy}>`; `userEvent.type(searchbox, 'a{Enter}')` → the spy is not called; `new FormData(form).has(searchbox.name)` is false because the search has no name).
  - `ignores_a_selected_value_that_is_not_an_item` (`selected` holds `'gone.tool'`, `items` does not: `getAll('names')` has no `'gone.tool'`, and the count line counts only the items).
  - `the_group_box_selects_only_visible_items` (filter to one item of a group of two, click the group box → only that one added).
  - `the_group_box_is_indeterminate_when_partly_selected`.
  - `read_only_disables_every_checkbox` (every `role="checkbox"` is disabled; clicks call nothing).
  - `shows_the_mark_and_the_note`.
  - `shows_the_selected_count`.
  - `has_no_axe_violations` (`expectNoAxeViolations()`).
- [ ] **Step 2: Run.** `cd ts/packages/paigasus-ui && pnpm exec vitest run tests/checklist-picker.test.tsx`. Expected: fail (module missing).
- [ ] **Step 3: Implement**, and export `ChecklistPicker`, `namespaceOf`, `type ChecklistItem`, `type ChecklistPickerProps` from `src/index.ts`.
- [ ] **Step 4: Run.** `moon run paigasus-ui-ts:test paigasus-ui-ts:typecheck`. Expected: pass. (A `@paigasus/ui` source edit also selects both consoles' `build` and `test`, by design.)
- [ ] **Step 5: Commit.** `git add ts/packages/paigasus-ui` — `feat(ts): add a searchable checklist picker to the ui kit (SMA-917)`.

## Task 6: iam-console copy and the Tools panel

**Files:** Create `ts/apps/iam-console/app/(console)/orgs/_tools/copy.ts`, `_tools/tool-grant-panel.tsx`, `ts/apps/iam-console/app/_components/confirm-button.tsx`, `ts/apps/iam-console/app/_components/use-hydrated.ts`, `ts/apps/iam-console/tests/unit/tool-grant-panel.test.tsx`. Modify `app/_components/error-copy.ts`, `tests/unit/error-copy.test.ts`.

**The two helper files.** `confirm-button.tsx` and `use-hydrated.ts` exist only in `ts/apps/gateway-console/app/_components/`. `iam-console` has neither. Copy both files unchanged into `ts/apps/iam-console/app/_components/` (plan D16: two products, two copies). Keep the SPDX line. Add a header comment that names the source file, and that nothing gates a divergence. `ConfirmButton` takes `testId`, `label`, `confirmLabel`, `confirmation`, `hidden` (a record of hidden fields), `disabled` and `onConfirm(form: FormData)`. It renders its own `<form>` and calls `event.preventDefault()` before `onConfirm`, so it is NOT a form action. `useHydrated()` is false in the server render and true after hydration.

**Interfaces:**

```ts
// copy.ts — client-safe: no server-only, type imports only besides the copy.
export type SubjectNoun = 'team' | 'project' | 'key';
export const TOOLS_COPY: {
  readonly title: 'Tools';
  readonly apiKeysOnly: 'Tool grants limit API keys only. They do not limit people who sign in.';
  readonly notice: Readonly<Record<Exclude<EnforcementView, 'enforced'>, string>>; // three notices
  readonly inherits: (noun: SubjectNoun) => string;   // "This team has no grant. It can use every tool that the organization allows." (project: "…that its team allows."; key: "…that its scope allows.")
  readonly restrict: 'Restrict tools';
  readonly save: 'Save tools';
  readonly inheritAll: 'Inherit all';
  readonly confirm: 'Confirm';                         // the label of the confirm button of "Inherit all"
  readonly inheritConfirm: (noun: SubjectNoun) => string; // "Remove the grant? The team then gets every tool that the level above allows."
  readonly emptyWarning: 'No tool is selected. This blocks every tool.';
  readonly emptyCatalog: 'The tool catalog is empty.';
  readonly readOnly: 'You can see these tools, but you cannot change them here.';
  readonly setBy: (who: string, level: ToolGrantLevelView | null, date: string | null) => string;
  readonly newMark: 'New, not selected';
  readonly blockedAt: (level: ToolGrantLevelView | null) => string; // "Blocked by the team grant." / "Blocked above."
  readonly notInCatalog: 'Not in the tool catalog now.';
  readonly unavailableGroup: 'Not available now';
  readonly saved: 'Tools saved.';
  readonly inherited: 'The grant is removed. This item gets every tool that the level above allows.';
  readonly unreached: 'No answer came back from the server. Reload the page and check the result.';
  readonly denied: 'You cannot view the tools here.';
  readonly disabled: 'Tool policies are not enabled on this IAM.';
};
// setBy with a level:    "Last saved by <who>, an organization admin, on 2026-12-17."
//   (team: "a team admin"; project: "a project admin")
// setBy without a level: "Last saved by <who> on 2026-12-17."
// setBy without a date:  drop " on <date>" in both forms.
// The notices (spec §5.9):
// off:           'Tool policies are off for this organization. The gateway does not apply tool grants.'
// log-only:      'Tool policies are in log-only mode for this organization. The gateway logs a blocked tool call, but it does not stop it.'
// no-tenant-set: 'This organization has no tool policy set. The gateway does not apply tool grants until an organization admin saves one.'
// No fourth notice: 'enforced' and the UNSPECIFIED value show none.

// tool-grant-panel.tsx — 'use client'
export type ToolGrantActions = { readonly save: FormAction; readonly inherit: FormAction };
export function ToolGrantPanel(props: { readonly view: ToolGrantOk; readonly noun: SubjectNoun; readonly actions: ToolGrantActions }): ReactElement;
```

Error copy rows (`FORM_REASON_COPY`, both apps the same words). A page refresh follows each of these answers (Task 7), so each sentence says that the page now shows the current tools:
- `TOOL_POLICY_VERSION_CONFLICT`: 'Someone changed these tools after you opened the page. The page now shows the current tools. Make your change again.'
- `TOOL_GRANT_EXCEEDS_PARENT`: 'The level above no longer allows some of the tools you added. The page now shows the current tools. Try again.'
- `TOOL_GRANT_UNKNOWN_TOOL`: 'Some of the tools you added are no longer in the tool catalog. The page now shows the current tools. Try again.'
- `TOOL_GRANT_SUBJECT_INVALID`: 'This item does not exist any more, or the API key is revoked.'
- `TOOL_GRANT_SUBJECT_ARCHIVED`: 'This item is archived. Restore it before you change its tools.'
- `TOOL_GRANT_SET_TOO_LARGE`: 'The tool grants of this organization are too large. Select fewer tools, or ask an operator to raise the limit.'

### The panel design (the full text; Task 10 copies it)

The panel is two components in one file. The parent of the panel gives it a `key` that is the STABLE SUBJECT, never the revision (Task 8). Reason: an accepted write gives a new revision, and the refreshed page and the action result commit together. A key that holds the revision would mount a new panel and drop the result "Tools saved.".

1. **`ToolGrantPanel` holds the action and the result.**
   - Types: `type PanelCommand = { readonly control: 'save' | 'inherit'; readonly form: FormData }` and `type PanelState = null | { readonly control: 'save' | 'inherit'; readonly result: ActionResult; readonly unreached: boolean }`. (`ActionResult` is `Exclude<ActionState, null>` from `@paigasus/console-core`.)
   - One `useActionState`: `const [state, dispatch, pending] = useActionState(run, null)`. `run(_previous: PanelState, command: PanelCommand): Promise<PanelState>` calls `actions.save(null, command.form)` or `actions.inherit(null, command.form)` by `command.control`. When the action returns `null`, `run` returns `null`.
   - **A rejected action promise does not throw.** A network failure rejects the Server Action call. `useActionState` would then throw to the `(console)` error boundary and unmount the page. `run` therefore wraps the call in `try { … } catch { return { control: command.control, result: { ok: false, error: unreachedError() }, unreached: true }; }`. `unreachedError()` is a private function in the panel file. It is the same as `unreachedError()` in `app/(console)/dead-letters/dead-letters-frame.tsx` of this app: `presentation: 'generic'`, `domain/reason/rawReason/rawDomain/correlationId/requestId: null`, `retryable: null`, `metadata: {}`, `transport: { kind: 'transport', cause: 'network' }`, and `message: TOOLS_COPY.unreached`. The panel shows it as `<FormError error={…} message={TOOLS_COPY.unreached} />`.
   - What the precedent does. The existing frames (`dead-letters-frame.tsx`, and `service-account-frame.tsx` in gateway-console) use `catch { … }` with no variable. They swallow every error and do not rethrow, and they do not look for a Next.js control-flow error. This is safe in this repository: `tests/unit/actions-structure.test.ts` bans `redirect`, `permanentRedirect`, `forbidden`, `unauthorized` and `notFound` in every Server Action, so no action can throw a redirect. Follow the precedent. Do not add a rethrow.
   - The panel renders ONE result region: `<div data-testid="tool-grant-result">`. A success (`result.ok`) renders `<p role="status">` with `TOOLS_COPY.saved` (control `save`) or `TOOLS_COPY.inherited` (control `inherit`). A failure renders `FormError`. The failure message is the unreached text when `state.unreached`, else the default of `FormError`.
   - The panel renders `<ToolGrantEditor key={view.revision} view={view} noun={noun} pending={pending} dispatch={dispatch} />` below the region. A new revision remounts only the editor. The result survives, and the edit state resets to the new server data. `expectedRevision` comes from the current props, so it is never older than the page. A failure that keeps the revision keeps the selection.
2. **`ToolGrantEditor` holds the edit state.**
   - State: `editing` (false at first for an unrestricted grant, true for a restricted one) and `selected: ReadonlySet<string>`. Initial `selected`: for a restricted grant, every stored name (blocked and out-of-catalog names included); for an unrestricted grant, none until "Restrict tools" is clicked, which then selects every parent name.
   - All controls are disabled while `pending` is true.
   - Always shows `TOOLS_COPY.apiKeysOnly`, then the notice when `view.enforcement !== 'enforced'`.
   - Unrestricted, not editing: the `inherits(noun)` sentence, the parent list read-only through `ChecklistPicker` (`readOnly`, all checked), and, when `view.canManage` and `useHydrated()`, a "Restrict tools" button.
   - Restricted or editing: the `setBy` line (restricted only; see the copy above, with the "without a level" form), then the picker. Its items are the parent names (mark `newMark` when `newNotSelected`) plus every stored name that is not effective, in the group `unavailableGroup` (note `blockedAt(..)` or `notInCatalog`). The panel always puts ALL stored names into `items`, so a stored name is never dropped by the picker. The picker has `name="names"`. The panel passes `emptyMessage={TOOLS_COPY.emptyCatalog}` only when `items` is empty.
   - `emptyWarning` shows while nothing is selected.
   - **Do not use `<form action>`.** React 19 calls `form.reset()` after a form action. A controlled checkbox then returns to its state at mount on the screen, while the React state and the hidden inputs keep the selection. The screen and the next submit disagree. The save form uses `onSubmit`: `event.preventDefault(); const form = new FormData(event.currentTarget); startTransition(() => dispatch({ control: 'save', form }));` (`startTransition` from `react`). The save form holds the hidden fields `subjectKind` (`view.subject.kind`), `subject` (the PRN or the key id) and `expectedRevision` (`view.revision`), and the picker's hidden `names` inputs, and the "Save tools" submit button.
   - "Inherit all" is a SIBLING of the save form, never inside it (`ConfirmButton` renders its own `<form>`). It is `<ConfirmButton testId="tool-grant-inherit" label={TOOLS_COPY.inheritAll} confirmLabel={TOOLS_COPY.confirm} confirmation={TOOLS_COPY.inheritConfirm(noun)} hidden={{ subjectKind, subject, expectedRevision }} disabled={pending} onConfirm={(form) => startTransition(() => dispatch({ control: 'inherit', form }))} />`. The `startTransition` is necessary: a `useActionState` dispatch outside a transition gives a React error and no correct pending state.
   - Restricted and editing, no `canManage`: `TOOLS_COPY.readOnly` (the sentence says nothing about who can change the grant, because an archived subject and a revoked or expired key are also read-only), the picker read-only, no Save, no Inherit, no Restrict.
   - After a remount the focus goes to the body. `manage-controls.tsx` behaves the same. Accept it: the `role="status"` region announces the result.

- [ ] **Step 1: Failing tests** (`tool-grant-panel.test.tsx`, jsdom, stub actions with `vi.fn`; mock `next/navigation` (`usePathname`) and `next/link` as `tests/unit/manage-controls.test.tsx` does, and provide the zone context that `useZone` reads the way that file does, because `FormError` needs them):
  - `shows_the_api_keys_only_note_always`.
  - `shows_the_notice_for_each_enforcement_state` (`it.each` over `off`, `log-only`, `no-tenant-set`: the text of `TOOLS_COPY.notice`; none for `enforced`, which is also the view of `UNSPECIFIED`).
  - `unrestricted_shows_the_parent_tools_read_only_and_restrict` (checkboxes disabled; button "Restrict tools").
  - `restrict_selects_every_parent_tool_and_saves_with_revision_zero` (click Restrict, then Save → the action's FormData has `expectedRevision '0'` and `getAll('names')` equal to the parent names).
  - `keeps_blocked_and_out_of_catalog_names_checked_by_default` (stored `old.tool` blocked at team and `gone.tool` not in catalog are in `getAll('names')` on save, and their notes show).
  - `marks_new_not_selected_tools`.
  - `shows_set_by_and_level` (with a level: "Last saved by <who>, a team admin, on <date>."; with `setAtLevel: null`: "Last saved by <who> on <date>.").
  - `inherit_all_needs_a_confirm_and_sends_the_revision` (click "Inherit all", then the button named "Confirm"; the inherit action gets `expectedRevision`).
  - `inherit_all_runs_in_a_transition_without_a_react_error` (spy on `console.error`: no call).
  - `read_only_without_manage` (no Save, no Inherit, no Restrict; the text of `TOOLS_COPY.readOnly`, which has no word about "admin").
  - `shows_the_empty_warning_when_nothing_is_selected`.
  - `shows_the_empty_catalog_message_only_when_there_are_no_items` (items empty → "The tool catalog is empty."; items present and a search that matches nothing → "Nothing matches.").
  - `a_success_keeps_the_message_and_resets_the_editor` (the save action returns `{ ok: true }`; rerender the same panel with the same `key` and a new `view.revision` and new names: "Tools saved." still shows, and the checkboxes show the new server data).
  - `the_next_save_sends_the_new_revision` (after that rerender, Save sends `expectedRevision` equal to the new revision).
  - `a_failed_save_keeps_the_selection` (the action returns a failure and the view keeps its revision: the same checkboxes are still checked on screen, and `getAll('names')` of the next save holds the same names).
  - `a_rejected_action_shows_an_error_and_does_not_throw` (the action returns a rejected promise: the text `TOOLS_COPY.unreached` shows, and the render does not throw).
  - `an_enter_in_the_search_does_not_save` (type `{Enter}` in the search box: the save action is not called).
  - `all_controls_are_disabled_while_the_action_is_pending`.
  - `error-copy.test.ts`: the six reason keys are real `ErrorReason` values (the existing every-key assertion covers it) and `formMessage` of a `tool-policy-version-conflict` error returns the conflict sentence above.
- [ ] **Step 2: Run.** `cd ts/apps/iam-console && pnpm exec vitest run tests/unit/tool-grant-panel.test.tsx tests/unit/error-copy.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** `moon run iam-console-ts:test iam-console-ts:typecheck`. Expected: pass.
- [ ] **Step 5: Commit.** `git add "ts/apps/iam-console/app/(console)/orgs/_tools" ts/apps/iam-console/app/_components/error-copy.ts ts/apps/iam-console/app/_components/confirm-button.tsx ts/apps/iam-console/app/_components/use-hydrated.ts ts/apps/iam-console/tests/unit` — `feat(ts): add the tool grant panel to iam-console (SMA-917)`.

## Task 7: iam-console Server Actions

**Files:** Create `ts/apps/iam-console/app/(console)/orgs/_tools/actions.ts`, `_tools/revalidation.ts`. Modify `tests/unit/actions-structure.test.ts`, `tests/unit/actions-revalidate.test.ts`.

**Interfaces:**

```ts
// revalidation.ts (plain module)
export function refreshesAfterToolGrant(result: ActionResult): boolean;
// = result.ok || (result.error.presentation !== 'relogin' && !(result.error.presentation === 'invalid-input' && result.error.rawReason === null))
// actions.ts ('use server')
export async function saveToolGrantAction(_previous: ActionState, form: FormData): Promise<ActionState>;   // iamClientsForAction → putToolGrantForm.safeParse(toolGrantFormInput(form, true)) → putToolGrant → revalidatePath(TENANCY_PATH, 'layout')
export async function inheritToolGrantAction(_previous: ActionState, form: FormData): Promise<ActionState>; // deleteToolGrantForm, deleteToolGrant
```

The refresh rule: refresh after a success and after every IAM answer except `relogin`. Do not refresh after the form check of the action itself, because the page has nothing new then. A form-check failure has `presentation: 'invalid-input'` and `rawReason === null`. An IAM rejection (reasons 71-75) also has `presentation: 'invalid-input'`, but its `rawReason` is set, so it refreshes. A version conflict has `presentation: 'conflict'` and refreshes. After the refresh the page shows the current data, so the panel needs no "reload" step.

- [ ] **Step 1: Failing tests.**
  - `actions-structure.test.ts` `EXPECTED` gains `'(console)/orgs/_tools/actions.ts': ['inheritToolGrantAction', 'saveToolGrantAction']`. The structure checks (iamClientsForAction first, no mayI, no navigation helper) run on the new file.
  - `actions-revalidate.test.ts` exists and tests every action. Its `iamClientsForAction` mock (about line 69) has no `toolPolicies` member: add `toolPolicies: { putToolGrant, deleteToolGrant }` with `vi.fn` members. Add the tests: `save_tool_grant_revalidates_after_a_success`; `save_tool_grant_revalidates_after_an_iam_rejection` (`rawReason` set); `save_tool_grant_revalidates_after_a_version_conflict`; `save_tool_grant_does_not_revalidate_after_relogin`; `save_tool_grant_does_not_revalidate_after_a_form_check_failure` (a bad `expectedRevision`: no `putToolGrant` call, no revalidate); the same five for `inheritToolGrantAction`.
- [ ] **Step 2: Run.** `cd ts/apps/iam-console && pnpm exec vitest run tests/unit/actions-structure.test.ts tests/unit/actions-revalidate.test.ts`. Expected: fail (file missing).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** `moon run iam-console-ts:test`. Expected: pass.
- [ ] **Step 5: Commit.** `git add "ts/apps/iam-console/app/(console)/orgs/_tools" ts/apps/iam-console/tests/unit` — `feat(ts): add the tool grant server actions to iam-console (SMA-917)`.

## Task 8: iam-console Tools pages and the overview row

**Files:** Create `ts/apps/iam-console/app/(console)/orgs/_tools/tools-page.tsx`, `[org]/teams/[team]/tools/page.tsx`, `[org]/teams/[team]/projects/[project]/tools/page.tsx`, `tests/unit/tool-grant-page.test.ts`. Modify `[org]/load.ts`, `[org]/teams/[team]/load.ts`, `.../projects/[project]/load.ts`, `orgs/overview-rows.tsx`, `tests/integration/support.ts`, `tests/unit/overview-rows.test.tsx`, `tests/integration/team-project-pages.test.ts`.

**Interfaces:**

```ts
// [org]/load.ts
export type OverviewData = { …; readonly tools: boolean };          // org overview: always false
// [org]/teams/[team]/load.ts
export async function loadTeamTools(deps: ToolGrantDeps, node: TeamNode): Promise<ToolGrantView>;
//   subject { kind: 'node', prn: node.prn }, managePrn organizationPrn(node.orgId), writable lifecycleView(node.lifecycle) === 'active'
// .../projects/[project]/load.ts
export async function loadProjectTools(deps: ToolGrantDeps, node: ProjectNode): Promise<ToolGrantView>;
//   managePrn teamPrn(node.orgId, node.teamId)
// loadTeamOverview / loadProjectOverview: deps gain flags only:
//   tools = toolPoliciesCapabilityOf(deps.iam) && await deps.mayI('ReadToolGrants', node.prn)
// _tools/tools-page.tsx (server)
export async function ToolsPage(props: {
  readonly view: ToolGrantView;
  readonly noun: 'team' | 'project';
  readonly breadcrumbs: readonly { readonly label: string; readonly href?: string }[];   // there is no Crumb type; the members page types its crumbs inline
  readonly header: ReactElement;
}): Promise<ReactElement>;
//   denied → TOOLS_COPY.denied; disabled → TOOLS_COPY.disabled; error → SectionError;
//   ok → <ToolGrantPanel key={view.subject.kind === 'node' ? view.subject.prn : view.subject.id} …/>
// overview-rows.tsx: data.tools → <SettingsListItem href={`${base}/tools`} title="Tools" description="Which tools API keys can call" icon={TOOLS_ICON} />
```

**The panel key is the stable subject, never the revision.** An accepted write gives a new revision, and a revision key would mount a new panel and lose "Tools saved." (Task 6). The key is the PRN of the team or project.

Each page: `iamClients()`, `mayI()`, `loadTeam`/`loadProject` first (403 view on denial, as the other tabs), then `discovery().getServiceState('iam', …)`, then the tools loader with `{ toolPolicies: clients.toolPolicies, mayI: may, iam }`. Nobody passes an `orgPrn` to the loaders.

`tests/integration/support.ts` has a `clientsFor` function with five clients and no `toolPolicies`. Add `toolPolicies: createIamClient(ToolPolicyService, options, auth)`.

- [ ] **Step 1: Failing tests.**
  - `overview-rows.test.tsx`: `shows_the_tools_row_only_when_data_tools` (href ends in `/tools`). Add `tools` to the `OverviewData` literal (about line 27).
  - `team-project-pages.test.ts` (fake IAM, with the support helpers): `team_overview_shows_tools_with_read_tool_grants_and_the_capability`; `team_overview_hides_tools_without_the_capability_and_asks_nothing`; `project_overview_asks_read_tool_grants_at_the_project`; `team_tools_checks_manage_at_the_org` (the `ScriptedMayI.asked` list holds `ManageToolGrants` at the org PRN); `project_tools_checks_manage_at_the_team`; `an_archived_team_is_read_only` (`canManage false`). Add `tools` to the four `toEqual` literals (about lines 170, 189, 369, 385).
  - `tool-grant-page.test.ts` (unit, new). Method of `tests/unit/dead-letters-page.test.ts`: mock `../../lib/console` with `vi.hoisted`, then read the element tree that the function returns. No iam-console integration test calls a page function. Call `ToolsPage(element.props)` with the props of the element. Tests: `an_ok_view_renders_the_panel_keyed_by_the_subject` (the tree holds `ToolGrantPanel`, its `key` equals the team PRN); `the_panel_key_does_not_change_with_the_revision` (two views with revision `'1'` and `'2'` give the same key); `a_denied_view_renders_the_denied_line_not_a_403` (the text `TOOLS_COPY.denied`); `a_disabled_view_renders_the_disabled_line`; `an_error_view_renders_a_section_error`.
- [ ] **Step 2: Run.** `cd ts/apps/iam-console && pnpm exec vitest run tests/unit/overview-rows.test.tsx tests/integration/team-project-pages.test.ts tests/unit/tool-grant-page.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** `moon run iam-console-ts:test iam-console-ts:typecheck iam-console-ts:build`. Expected: pass (the build proves the two new routes compile with Turbopack).
- [ ] **Step 5: Commit.** `git add "ts/apps/iam-console/app/(console)/orgs" ts/apps/iam-console/tests` — `feat(ts): add the Tools tab to the team and project pages (SMA-917)`.

## Task 9: iam-console Playwright flow (R22)

**Files:** Create `ts/apps/iam-console/tests/e2e/tool-grants.spec.ts`. Modify `tests/e2e/support/world.ts`, `tests/unit/e2e-rows.test.ts`.

**Interfaces:**
- `world.ts`: `DEFAULT_DESCRIPTOR.capabilities` gains `'iam.tool.policies'`.
- `export function toolGrantHandlers(state: ToolGrantWorld): FakeIamHandlers` with `export type ToolGrantWorld = { nextRevision: bigint; grants: Map<string, { names: string[]; revision: bigint; setBy: string; setAtLevel: ToolGrantLevel; updatedAt: Timestamp }> }`. One counter for the whole world, `nextRevision`, starts at `0n` and only grows. A revision is never used again after a delete.
  - `toolPolicies.getToolGrant`: parent effective `['github.create_issue', 'github.list_issues', 'web.search']`; stored names have state `EFFECTIVE`; `revision` is the grant revision (`0n` when there is none); the answer carries `setBy`, `setAtLevel` and `updatedAt` of the stored grant (a restricted grant has `setBy: 'admin@example.test'`, `setAtLevel: ToolGrantLevel.ORGANIZATION`, and a fixed `updatedAt` of `2026-12-17T10:00:00Z`), because R22 checks the "Last saved by" line. Every answer has `enforcement: LOG_ONLY`.
  - `toolPolicies.putToolGrant`: when `expectedRevision` differs from the stored revision (`0n` when there is none), **throw `denial({ code: Code.Aborted, reason: 'tool-policy-version-conflict' })`**. This is what IAM does (a revision mismatch is not a `rejected` result). Else `state.nextRevision += 1n`, store the grant with that revision, and answer `accepted`.
  - `toolPolicies.deleteToolGrant`: the same check with the same throw; then remove the grant and answer `accepted` with revision `0n`.
  - `worldHandlers` includes them.
- Harness: the existing iam-console tier (fake IAM, fake IdP, TLS terminator and the standalone server in a worker fixture; no Docker).

- [ ] **Step 1: Write the test** with this exact title: `test('R22: restrict the tools of a team, then inherit all (SMA-917)', …)`. The title holds no apostrophe: `e2e-rows.test.ts` finds titles with the regex `/^test\('(R\d+):/gm`, and Prettier would rewrite a quote inside a single-quoted string. Steps: sign in; open the team overview; click the "Tools" row; see the api-keys-only note and the log-only notice; click "Restrict tools"; uncheck `web.search`; search `list` and check that `github.list_issues` stays checked; click "Save tools"; see "Tools saved." AND see it stay (the panel is keyed by the subject, so the message survives the new revision) while `web.search` is still unchecked and the "Last saved by admin@example.test, an organization admin, on 2026-12-17." line shows; reload, wait for hydration; `web.search` is unchecked; click "Inherit all", then the button "Confirm"; see the inherits sentence and the message of `TOOLS_COPY.inherited`.
- [ ] **Step 2: Update `tests/unit/e2e-rows.test.ts`.** It has no list to add a row to. Line 19 is `Array.from({ length: 21 }, …)`: change `21` to `22`. Add "SMA-917 § 6" to the header comment and to the `describe` title (`… SMA-931 § 7.7 and SMA-917 § 6`).
- [ ] **Step 3: Run.** `moon run iam-console-ts:test-e2e iam-console-ts:test`. Expected: pass. A hydration wait goes through `tests/e2e/support/hydration.ts`.
- [ ] **Step 4: Commit.** `git add ts/apps/iam-console/tests` — `test(ts): add the team tool grant flow to the iam-console e2e tier (SMA-917)`.

## Task 10: gateway-console copy and the Tools panel

**Files:** Create `ts/apps/gateway-console/app/(console)/tool-grants/copy.ts`, `ts/apps/gateway-console/app/_components/tool-grant-panel.tsx`, `ts/apps/gateway-console/tests/unit/tool-grant-panel.test.tsx`. Modify `app/_components/error-copy.ts`, `tests/unit/error-copy.test.ts`. (`app/_components/confirm-button.tsx`, `use-hydrated.ts` and `form-error.tsx` already exist in gateway-console. Import them as `./confirm-button`, `./use-hydrated` and `./form-error`. Create nothing for them.)

**How to build it.** Copy `ts/apps/iam-console/app/(console)/orgs/_tools/copy.ts` and `…/_tools/tool-grant-panel.tsx` of Task 6 (they exist when this task runs). Plan D16: two products, two copies. Nothing gates a divergence. The header comment of each copy says so and names the iam-console file. Make exactly these changes:

1. `copy.ts`: no change in the words. `TOOLS_COPY` has the same members and strings, including `confirm: 'Confirm'`, `emptyCatalog`, `unreached`, `readOnly: 'You can see these tools, but you cannot change them here.'`, and `setBy` with its "without a level" form. `SubjectNoun` stays, but the panel always uses `'key'`, so `inherits('key')` says "…that its scope allows." and `inheritConfirm('key')` says "Remove the grant? The key then gets every tool that the level above allows.".
2. `tool-grant-panel.tsx`: the props are `ToolGrantPanel(props: { readonly view: ToolGrantOk; readonly keyPrefix: string; readonly actions: ToolGrantActions })`. There is no `noun` prop. The heading is `Tools of key <keyPrefix>` (an `<h3>`).
3. The imports of `ConfirmButton`, `useHydrated` and `FormError` come from the same folder (`./confirm-button`, `./use-hydrated`, `./form-error`).
4. `unreachedError()` is a private copy of the one in `app/_components/service-account-frame.tsx` of this app (same fields as in Task 6).
5. `error-copy.ts`: the same six `FORM_REASON_COPY` rows as Task 6, with the same words:
   - `TOOL_POLICY_VERSION_CONFLICT`: 'Someone changed these tools after you opened the page. The page now shows the current tools. Make your change again.'
   - `TOOL_GRANT_EXCEEDS_PARENT`: 'The level above no longer allows some of the tools you added. The page now shows the current tools. Try again.'
   - `TOOL_GRANT_UNKNOWN_TOOL`: 'Some of the tools you added are no longer in the tool catalog. The page now shows the current tools. Try again.'
   - `TOOL_GRANT_SUBJECT_INVALID`: 'This item does not exist any more, or the API key is revoked.'
   - `TOOL_GRANT_SUBJECT_ARCHIVED`: 'This item is archived. Restore it before you change its tools.'
   - `TOOL_GRANT_SET_TOO_LARGE`: 'The tool grants of this organization are too large. Select fewer tools, or ask an operator to raise the limit.'

The panel design is the one of Task 6, and every rule of it applies here without change. In short: the parent keys `ToolGrantPanel` by the stable subject (Task 13), never by the revision. `ToolGrantPanel` holds one `useActionState` over `PanelCommand = { control: 'save' | 'inherit'; form: FormData }` with state `null | { control; result: ActionResult; unreached: boolean }`. Its `run` calls `actions.save(null, form)` or `actions.inherit(null, form)` inside `try … catch`, and the `catch` returns the `unreachedError()` result (the repository precedent `catch { … }` in the frames swallows every error and does not rethrow; Server Actions never redirect, as `actions-structure.test.ts` bans the navigation helpers). The panel renders the result region `data-testid="tool-grant-result"` (`<p role="status">` with `saved` or `inherited`, else `FormError`). Inside it renders `<ToolGrantEditor key={view.revision} …/>`, which holds `editing`, `selected` and the hidden `expectedRevision={view.revision}`. The save form uses `onSubmit` with `preventDefault()`, `new FormData(event.currentTarget)` and `startTransition(() => dispatch({ control: 'save', form }))`, never `<form action>`. "Inherit all" is a sibling of the save form: `<ConfirmButton … confirmLabel={TOOLS_COPY.confirm} onConfirm={(form) => startTransition(() => dispatch({ control: 'inherit', form }))} />`. The picker has `name="names"` and no search `name`. The panel passes `emptyMessage={TOOLS_COPY.emptyCatalog}` only when `items` is empty. All controls are disabled while `pending`.

- [ ] **Step 1: Failing tests** (`tool-grant-panel.test.tsx`; the full list of Task 6 with `view.subject = { kind: 'key', id }`, and the heading test). Every test is listed here:
  - `shows_the_api_keys_only_note_always`.
  - `shows_the_notice_for_each_enforcement_state` (`it.each` over `off`, `log-only`, `no-tenant-set`; none for `enforced`).
  - `unrestricted_shows_the_parent_tools_read_only_and_restrict` (the inherits sentence says "its scope").
  - `restrict_selects_every_parent_tool_and_saves_with_revision_zero`.
  - `keeps_blocked_and_out_of_catalog_names_checked_by_default`.
  - `marks_new_not_selected_tools`.
  - `shows_set_by_and_level` (with and without a level).
  - `inherit_all_needs_a_confirm_and_sends_the_revision`.
  - `inherit_all_runs_in_a_transition_without_a_react_error`.
  - `read_only_without_manage` (the text of `TOOLS_COPY.readOnly`; no Save, Inherit or Restrict).
  - `shows_the_empty_warning_when_nothing_is_selected`.
  - `shows_the_empty_catalog_message_only_when_there_are_no_items`.
  - `a_success_keeps_the_message_and_resets_the_editor`.
  - `the_next_save_sends_the_new_revision`.
  - `a_failed_save_keeps_the_selection`.
  - `a_rejected_action_shows_an_error_and_does_not_throw`.
  - `an_enter_in_the_search_does_not_save`.
  - `all_controls_are_disabled_while_the_action_is_pending`.
  - `the_heading_names_the_key_prefix` (`Tools of key <prefix>`).
  - `error-copy.test.ts`: the six `FORM_REASON_COPY` rows exist and are real `ErrorReason` keys; `formMessage` of a `tool-policy-version-conflict` error returns the conflict sentence.
- [ ] **Step 2: Run.** `cd ts/apps/gateway-console && pnpm exec vitest run tests/unit/tool-grant-panel.test.tsx tests/unit/error-copy.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** `moon run gateway-console-ts:test gateway-console-ts:typecheck`. Expected: pass.
- [ ] **Step 5: Commit.** `git add "ts/apps/gateway-console/app/(console)/tool-grants" ts/apps/gateway-console/app/_components ts/apps/gateway-console/tests/unit` — `feat(ts): add the key tool grant panel to gateway-console (SMA-917)`.

## Task 11: gateway-console Server Actions

**Files:** Create `ts/apps/gateway-console/app/(console)/tool-grants/actions.ts`, `tool-grants/revalidation.ts`. Modify `tests/unit/actions-structure.test.ts`, `tests/unit/actions.test.ts`.

**Interfaces:** `saveToolGrantAction`, `inheritToolGrantAction` with the Task 7 signatures; `revalidatePath(SETTINGS_PATH, 'layout')`. `refreshesAfterToolGrant(result: ActionResult): boolean` is `result.ok || (result.error.presentation !== 'relogin' && !(result.error.presentation === 'invalid-input' && result.error.rawReason === null))`. The reason: an IAM rejection also has the presentation `invalid-input`, but its `rawReason` is set, and the page must refresh then. A failure of the form check of the action has `rawReason === null` and does not refresh. A `relogin` never refreshes.

- [ ] **Step 1: Failing tests.**
  - `actions-structure.test.ts`: `EXPECTED` gains `'(console)/tool-grants/actions.ts': ['inheritToolGrantAction', 'saveToolGrantAction']`.
  - `tests/unit/actions.test.ts` exists and tests each action. Add `toolPolicies: { putToolGrant, deleteToolGrant }` (`vi.fn`) to its `iamClientsForAction` mock, and these tests: `save_tool_grant_revalidates_after_a_success`; `save_tool_grant_revalidates_after_an_iam_rejection`; `save_tool_grant_revalidates_after_a_version_conflict`; `save_tool_grant_does_not_revalidate_after_relogin`; `save_tool_grant_does_not_revalidate_after_a_form_check_failure`; the same five for `inheritToolGrantAction`.
- [ ] **Step 2: Run.** `cd ts/apps/gateway-console && pnpm exec vitest run tests/unit/actions-structure.test.ts tests/unit/actions.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** `moon run gateway-console-ts:test`. Expected: pass.
- [ ] **Step 5: Commit.** `git add "ts/apps/gateway-console/app/(console)/tool-grants" ts/apps/gateway-console/tests/unit` — `feat(ts): add the key tool grant server actions to gateway-console (SMA-917)`.

## Task 12: gateway-console loader and page wiring

**Files:** Modify `ts/apps/gateway-console/app/(console)/service-accounts/{load.ts,view.ts,service-account-id.ts}`, `app/(console)/orgs/[org]/{load.ts,page.tsx}`, `.../projects/[project]/{load.ts,page.tsx}`, `tests/unit/service-account-id.test.ts`, `tests/unit/service-account-section.test.tsx`, `tests/unit/service-accounts-block.test.tsx`, `tests/unit/token-panel-missing.test.tsx`, `tests/integration/service-account-section.test.ts`, `tests/integration/org-settings-load.test.ts`, `tests/integration/project-settings-load.test.ts`.

**Interfaces:**

```ts
// service-account-id.ts
/** `?tools=`: a UUID selects the Tools panel of one key. Any other value is ignored. */
export function parseKeyParam(raw: string | readonly string[] | undefined): string | null;
// view.ts
export type ApiKeyRowView = { …; readonly scopePrn: string; /** The Tools link shows (capability, ReadToolGrants at scopePrn). */ readonly tools: boolean };
export type KeyToolsView = { readonly kind: 'none' } | { readonly kind: 'not-listed' } | { readonly keyId: string; readonly prefix: string; readonly kind: 'loaded'; readonly view: ToolGrantView };
export type SelectedView = … | { readonly kind: 'ok'; …; readonly tools: KeyToolsView };
// SectionOk gets NO `tools` member. Only the "Tools" link of a key sets `?tools=`.
// The pagers and the select links drop it. (If they kept it, a key pager or a select link would
// change the shown keys, the key would not be in the rows, and the panel would say "This key is not on this page.")
// load.ts
export type SectionDeps = { …; readonly toolPolicies: ToolGrantDeps['toolPolicies'] };
export type SectionParams = { …; readonly tools: string | null };   // no orgPrn: nothing reads it
// [org]/load.ts and projects/[project]/load.ts: SettingsParams gains `tools`.
```

Rules: a key row's `tools = toolPoliciesCapabilityOf(deps.iam) && await deps.mayI('ReadToolGrants', key.scopePrn)` (memoized per PRN, so one question for the usual single scope). The panel loads only when `?tools=` names a key in the SHOWN page of the selected account (bounded fan-out, D14): `loadToolGrant(deps, { subject: { kind: 'key', id }, managePrn: key.scopePrn, writable: flags.writable && row.active && key.status === 'active' })`. A `?tools=` id that is not in the shown rows gives `not-listed` and makes no call. A revoked or expired key still shows its grant, read-only.

**Fixtures (this task, so that the typecheck of Step 4 passes).** The new required fields (`scopePrn`, `tools` on a key row; `tools` on `SelectedView` ok; `tools` in the params and deps) break these literals. Update all of them in this task:
- `tests/unit/service-account-section.test.tsx` (about lines 38, 59, 62), `tests/unit/service-accounts-block.test.tsx` (about line 58), `tests/unit/token-panel-missing.test.tsx` (about line 41; the earlier text of the plan never named this file);
- `tests/integration/service-account-section.test.ts` (the literals at about lines 75 and 79, and the `toEqual` rows at about lines 185-188);
- `tests/integration/org-settings-load.test.ts` (the deps literal at about line 67) and `tests/integration/project-settings-load.test.ts` (about line 45).
Task 13 later adds only the `actions.tools` member to the action literals.

- [ ] **Step 1: Failing tests.**
  - `service-account-id.test.ts`: `parse_key_param_takes_a_uuid_only`.
  - `tests/integration/service-account-section.test.ts` (fake IAM): `key_rows_show_tools_with_read_tool_grants_at_the_key_scope`; `key_rows_hide_tools_without_the_capability_and_ask_nothing`; `tools_param_loads_the_grant_of_a_listed_key_only` (one `iam.callsTo('toolPolicies.getToolGrant')` call with `apiKeyId` = the key id; `ManageToolGrants` asked at the key's scope PRN); `tools_param_for_an_unlisted_key_makes_no_call` (compare `iam.callsTo('toolPolicies.getToolGrant').length` before and after); `a_revoked_key_grant_is_read_only`; `the_enforcement_notice_comes_from_the_grant_answer` (`iam.callsTo('toolPolicies.getToolPolicySettings')` has length 0; the view `enforcement` equals the answer).
  - Update the existing literals as listed above.
- [ ] **Step 2: Run.** `cd ts/apps/gateway-console && pnpm exec vitest run tests/unit/service-account-id.test.ts tests/integration/service-account-section.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.** Pages pass `toolPolicies: clients.toolPolicies` and `tools: parseKeyParam(query['tools'])`.
- [ ] **Step 4: Run.** `moon run gateway-console-ts:test gateway-console-ts:typecheck`. Expected: pass.
- [ ] **Step 5: Commit.** `git add "ts/apps/gateway-console/app/(console)" ts/apps/gateway-console/tests` — `feat(ts): load the tool grant of a selected key in gateway-console (SMA-917)`.

## Task 13: gateway-console panel wiring

**Files:** Modify `ts/apps/gateway-console/app/_components/service-account-panel.tsx`, `service-account-section.tsx`, `app/(console)/service-accounts/block.tsx`. Create `tests/unit/service-account-panel-tools.test.tsx`. Modify `tests/unit/service-accounts-block.test.tsx`, `tests/unit/service-account-section.test.tsx`, `tests/unit/token-panel-missing.test.tsx`: only the `actions.tools` member of their action literals. Task 12 already changed their view fixtures.

**Interfaces:**
- `ServiceAccountActions` gains `readonly tools: ToolGrantActions`; `serviceAccountsBlock` passes `{ save: saveToolGrantAction, inherit: inheritToolGrantAction }`.
- `KeysList`: a "Tools" `ZoneLink` per row when `key.tools` (`href = linkHref(path, { saOffset, sa, keyOffset, tools: key.id })`, `aria-label "Tools of key <prefix>"`). This is the ONLY link that sets `tools`. The key pager (`offsetPagerHrefs(…, { saOffset, sa })`) and the select links (`linkHref(path, { saOffset, sa: row.id })`) do not carry `tools`.
- `ServiceAccountPanel`: under the keys list, `KeyToolsSection({ tools: KeyToolsView, actions })`: `loaded` + `ok` → `<ToolGrantPanel key={tools.keyId} view={tools.view} keyPrefix={tools.prefix} actions={actions.tools} />`; `denied` → "You cannot view the tools of this key."; `disabled` → nothing; `error` → `FormError`; `not-listed` → "This key is not on this page."
- **The panel key is the stable subject: the key id.** It is never `keyId:revision` and never the revision. An accepted write gives a new revision, and a key with the revision would mount a new panel and lose "Tools saved." (Task 10). `KeyToolsSection` uses `key={tools.keyId}`.
- The tools forms use their own `useActionState` inside `ToolGrantPanel`, not the frame runner. A rejected tools action is caught inside `ToolGrantPanel` (Task 10), so it never reaches the `(console)` error boundary, and it never unmounts the frame or an open `TokenPanel`. A tools save never touches the token panel.

- [ ] **Step 1: Failing tests** (`service-account-panel-tools.test.tsx`): `shows_a_tools_link_per_key_with_tools_true`; `the_tools_link_keeps_sa_and_offsets`; `the_pager_and_select_links_drop_the_tools_param`; `renders_the_tool_grant_panel_for_a_loaded_key`; `the_panel_key_is_the_key_id_and_not_the_revision` (rerender with a new `view.revision`: the panel is the same instance, and "Tools saved." from the stub action stays); `a_rejected_tools_action_leaves_an_open_token_panel` (render the frame with an open `TokenPanel` and a stub tools action that rejects: the token text is still visible, and the unreached text shows); `renders_the_denied_line`; `renders_the_not_listed_line`; `renders_nothing_for_none`.
- [ ] **Step 2: Run.** `cd ts/apps/gateway-console && pnpm exec vitest run tests/unit/service-account-panel-tools.test.tsx`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** `moon run gateway-console-ts:test gateway-console-ts:typecheck gateway-console-ts:build`. Expected: pass.
- [ ] **Step 5: Commit.** `git add ts/apps/gateway-console/app ts/apps/gateway-console/tests/unit` — `feat(ts): show the Tools panel per key in gateway-console (SMA-917)`.

## Task 14: gateway-console Playwright flow (R31)

**Files:** Create `ts/apps/gateway-console/tests/e2e/key-tool-grants.spec.ts`. Modify `tests/e2e/support/world.ts`, `tests/unit/e2e-rows.test.ts`, `ts/apps/gateway-console/README.md`.

**Interfaces:**
- `world.ts`: `DEFAULT_IAM_DESCRIPTOR.capabilities` gains `'iam.tool.policies'`.
- **A new option, not a change of the seeded account.** Add `seedApiKey?: boolean` to the world options, with the exported constants `SEEDED_KEY_ID` and `SEEDED_KEY_PREFIX`. With `seedApiKey: true` (and `seedServiceAccount: true`) the seeded account gets one active key whose `scopePrn` is `ORG_PRN`. Without it the world is unchanged. Reason: R20 (`call-count.spec.ts`) uses `seedServiceAccount: true` and asserts exactly one more `authz.isAuthorized` call. A key in the default seed would add a `ReadToolGrants` question and break R20, R16 (`api-key-token.spec.ts`) and `service-accounts.spec.ts`. Only R31 sets `seedApiKey: true`.
- Stateful `toolPolicies.*` handlers as in Task 9 (the same `ToolGrantWorld` design: one counter `nextRevision` that only grows, a stored `setBy`, `setAtLevel` and `updatedAt` per grant; a revision mismatch **throws `denial({ code: Code.Aborted, reason: 'tool-policy-version-conflict' })`**), keyed by `apiKeyId`. Every `getToolGrant` answer carries `enforcement: OFF`, so the "off" notice shows.
- Harness: the single-zone project of the gateway-console tier (fake IAM world, fake gateway). The tier needs Docker (`gateway-console-ts:test-e2e`).

- [ ] **Step 1: Write the test** with the title `test('R31: restrict the tools of an API key, then inherit all (SMA-917)', …)`, with `seedServiceAccount: true` and `seedApiKey: true`: sign in at the org page; select `seeded-bot`; click "Tools of key <SEEDED_KEY_PREFIX>"; see the api-keys-only note and the "off" notice; "Restrict tools"; uncheck `web.search`; "Save tools"; see "Tools saved." and see it stay, with `web.search` still unchecked; reload; `web.search` unchecked; "Inherit all", then the button "Confirm"; the inherits sentence for a key.
- [ ] **Step 2: Update the row list and the README.** In `tests/unit/e2e-rows.test.ts` the list is explicit: add `'R31'` after `'R30'`, and add SMA-917 to the header comment. In `README.md` (the "Test tiers" text about lines 107-109), add R31 (the key tool grant of SMA-917, `single-zone` project) to the row lists, so that the README lists the rows up to R31.
- [ ] **Step 3: Run.** `moon run gateway-console-ts:test-e2e gateway-console-ts:test`. Expected: pass (R16, R20 and the service account specs unchanged).
- [ ] **Step 4: Commit.** `git add ts/apps/gateway-console/tests ts/apps/gateway-console/README.md` — `test(ts): add the key tool grant flow to the gateway-console e2e tier (SMA-917)`.

## Task 15: Full gate run

**Files:** none, unless a gate reds.

- [ ] **Step 1:** `moon run ts:lint ts:fmt`. Expected: pass. On a Prettier failure run `pnpm -C ts exec prettier --write <files>` and commit `style(ts): format the tool grant console files (SMA-917)`.
- [ ] **Step 2:** `moon run paigasus-sdk-ts:typecheck paigasus-console-core-ts:typecheck paigasus-ui-ts:typecheck iam-console-ts:typecheck gateway-console-ts:typecheck`. Expected: pass (typecheck is a separate target from the tests).
- [ ] **Step 3:** Run the `moon ci` command between the `ci-targets` markers of the root `CLAUDE.md`, with `--base origin/main --include-relations`. Re-run the bash-4+ gates under `/opt/homebrew/bin/bash` as the root `CLAUDE.md` says (`ci/next-public/run.sh` matters here: the panels are client code). Expected: green, or only the documented host artifacts.
- [ ] **Step 4:** Mutation checks (each must compile; revert by deleting the change, not with `git checkout`):
  - In `ChecklistPicker`, render hidden inputs only for visible items → `submits_every_selected_value_while_the_filter_hides_some` fails.
  - In `ChecklistPicker`, delete the `preventDefault()` for Enter in the search → `enter_in_the_search_does_not_submit_the_form` fails.
  - In `loadToolGrant`, ask `ManageToolGrants` at `subject.prn` instead of `managePrn` → `asks_manage_at_the_parent_and_read_nothing_at_the_page` fails.
  - In `putToolGrant`, treat `rejected` as `ok` → `a_rejected_answer_is_a_failed_result_with_the_reason` fails.
  - In `revisionField`, delete the `refine` → `put_form_refuses_a_bad_revision_and_a_bad_key_id` fails.
  - In `ToolsPage` of iam-console, change the panel `key` to `view.revision` → `the_panel_key_does_not_change_with_the_revision` fails.
  - In the iam-console `ToolGrantPanel`, remove the `startTransition` around the `dispatch` of "Inherit all" → `inherit_all_runs_in_a_transition_without_a_react_error` fails.
  - In the iam-console `ToolGrantPanel`, remove the `try … catch` in `run` → `a_rejected_action_shows_an_error_and_does_not_throw` fails.
  - In `refreshesAfterToolGrant` of iam-console, return `true` for a form-check failure → `save_tool_grant_does_not_revalidate_after_a_form_check_failure` fails.
  Record the failing test names in the PR description. `git status --short` is empty after.

---

## Self-review

**Spec §5.9 coverage**

| Spec §5.9 point | Tasks |
|---|---|
| `@paigasus/sdk/iam` exports `ToolPolicyService`; `IamClients.toolPolicies` | 1, 2 |
| `paigasus-ui` checklist picker: searchable, a checkbox each, grouped by namespace | 5 |
| iam-console "Tools" tab on the team page and the project page | 8 |
| Parent's effective tools with a checkbox each | 3, 6, 10 |
| Stored names blocked above (with the level) or not in the catalog | 3, 6, 10 |
| "New, not selected" marks | 3, 6, 10 |
| `set_by` / `set_at_level` | 3, 6, 10 |
| "Restrict tools" creates a grant; "Inherit all" deletes it | 4, 6, 7, 10, 11 |
| Hidden without `ReadToolGrants` | 8 (row, `mayI` at the subject), 12 (key link), 3 (`denied` view) |
| Read-only without `ManageToolGrants` at the parent; helper for a check at another PRN | 3 (`mayI` already takes any PRN: no new helper; only the two names are added in 2) |
| gateway-console "Tools" panel per key, same picker | 10-13 |
| "Grants limit API keys only" on both screens | 6, 10 |
| Notice for mode `off`, `log_only`, no live tenant set | 3, 6, 10 (from `GetToolGrantResponse.enforcement`, mapped; any grant reader gets it) |
| Patterns of the existing blocks (load/commands/actions/view, zod, `callIam`, `toActionResult`) | 3, 4, 7, 11, 12 |
| Rejection reasons 71-75 mapped to copy; the version conflict (gRPC `ABORTED`, presentation `conflict`) mapped to copy | 4, 6, 10 |
| §6 console: unit and integration tests, one Playwright flow per console | 3-8, 10-13; R22 (9), R31 (14) |

**Type consistency.** Defined once: `reasonFromWire` and the three enums (Task 1); `IamClients.toolPolicies`, the two action names (Task 2); `TOOL_POLICIES_CAPABILITY`, `toolPoliciesCapabilityOf`, `ToolGrantSubjectRef`, `ToolGrantLevelView`, `EnforcementView`, `StoredNameView`, `ParentNameView`, `ToolGrantOk`, `ToolGrantView`, `GetToolGrantResponseShape`, `ToolGrantDeps`, `ToolGrantParams` (no `orgPrn`), `subjectToPb`, `levelOf`, `grantViewOf`, `enforcementOf`, `loadToolGrant` (Task 3); `formValues`, `MAX_GRANT_NAMES`, `toolGrantSubjectForm`, `putToolGrantForm`, `deleteToolGrantForm`, `toolGrantFormInput`, `toolGrantRejection` (no version-conflict row), `putToolGrant`, `deleteToolGrant` (Task 4); `ChecklistPicker`, `ChecklistItem`, `ChecklistPickerProps`, `namespaceOf` (Task 5); `TOOLS_COPY` (with `confirm`, `emptyCatalog`, `unreached`), `SubjectNoun`, `ToolGrantActions`, `ToolGrantPanel`, `ToolGrantEditor`, `PanelCommand`, `PanelState`, and the iam-console copies of `ConfirmButton` and `useHydrated` (Task 6, copied in 10, where `ToolGrantPanel` takes `keyPrefix` and no `noun`); `saveToolGrantAction`, `inheritToolGrantAction`, `refreshesAfterToolGrant` (Tasks 7, 11, the same rule); `OverviewData.tools`, `loadTeamTools`, `loadProjectTools` (no `orgPrn`), `ToolsPage` (inline breadcrumb type, no `Crumb`) (Task 8); `ToolGrantWorld`, `toolGrantHandlers` (Task 9, reused in 14); `parseKeyParam`, `KeyToolsView`, `ApiKeyRowView.scopePrn/tools`, `SectionParams.tools` (no `orgPrn`; no `SectionOk.tools`) (Task 12); `seedApiKey`, `SEEDED_KEY_ID`, `SEEDED_KEY_PREFIX` (Task 14). The form field names `subjectKind`, `subject`, `expectedRevision`, `names` are the same in Tasks 4, 6 and 10. The panel key is the stable subject in Tasks 8 and 13 and is never the revision. The version conflict is gRPC `ABORTED` in Tasks 4, 9 and 14.

**Review Focus check.** 1 → Task 5; 2 → Tasks 4 and 6; 3 → Task 3; 4 → Task 4; 5 → Tasks 4, 6 and 10; 6 → Tasks 6, 8, 10 and 13; 7 → Tasks 6 and 10. Task 15 Step 4 mutates nine of them.

**Points not settled by the spec, and the choice made.**
- The enforcement notice reads `GetToolGrantResponse.enforcement` (PR 1). `UNSPECIFIED` shows no notice. The plan makes no `GetToolPolicySettings` or `GetToolPolicySet` call, so team and project admins see the same notice as an org admin. The fourth `unknown` notice is gone.
- A rejection has no correlation id (IAM answers OK). The error reference then shows none.
- A revision mismatch is not a rejection. The merged IAM answers it as gRPC `ABORTED` with the reason `tool-policy-version-conflict`. The merged code is the contract, and the spec §5.3 and §5.8 now say so.
- The panel and its copy exist twice (one per app), by the plan D16 rule that already governs `error-copy.ts` and `form-error.tsx`. `ConfirmButton` and `useHydrated` also exist twice. Nothing gates a divergence.
- The panel is keyed by the stable subject. The editor inside it is keyed by the revision. A success keeps its message and resets the edit state.
- The save form does not use `<form action>`, because React 19 resets the form after an action and a controlled checkbox then disagrees with the React state.
- The wrapper of the action catches a rejected promise and shows a client-built error. It follows the existing `unreachedError()` precedent, which swallows every error and does not rethrow. Server Actions never redirect (`actions-structure.test.ts`), so this is safe.
- After a conflict or a rejection the page refreshes, and the unsaved selection is gone because the revision changed.
- Changed after plan review found two gaps: the five SDK `PRESENTATION` rows now belong to PR 1 Task 2 (Task 1 only checks them), because the table is total over `ErrorReason`; and the enforcement state now comes from `GetToolGrantResponse.enforcement`, because team and project admins lack `ReadToolPolicies`.
- Changed after the pre-flight scan: the 28 findings are in the tasks above. No task refers to a finding by number.
