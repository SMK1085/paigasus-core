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
- New e2e rows: `iam-console` R22, `gateway-console` R31.

## Review Focus

1. **The selection must survive the search filter.** A checked tool that the search hides must still be submitted. Pinned in Task 5 by `submits_every_selected_value_while_the_filter_hides_some`.
2. **Stored names that are blocked above stay unless the admin removes them.** A save must not drop them by accident (spec §4 "stored as written"). Pinned in Task 6 by `keeps_blocked_and_out_of_catalog_names_checked_by_default` and in Task 4 by `put_sends_the_names_as_given`.
3. **The read-only check asks `ManageToolGrants` at the PARENT PRN, not at the page's PRN.** Pinned in Task 3 by `asks_manage_at_the_parent_and_read_nothing_at_the_page`.
4. **A rejection is not a success.** `PutToolGrant` answers OK with `result.case === 'rejected'`. Pinned in Task 4 by `a_rejected_answer_is_a_failed_result_with_the_reason`.
5. **Version conflict copy.** A stale revision (`tool-policy-version-conflict`) must say "someone changed this", not "invalid input". Pinned in Task 4 (`the_version_conflict_has_the_conflict_presentation`) and Tasks 6 and 10 (`FORM_REASON_COPY` rows).

---

## File Structure

**ts/packages/paigasus-sdk/**
- `src/iam.ts`, `src/index.ts` — export `ToolPolicyService`.
- `src/iam/types.ts` — export `ToolGrantLevel`, `ToolGrantNameState`, `ToolGrantEnforcement`.
- `src/errors.ts`, `src/index.ts` — export `reasonFromWire`.
- `src/errors/presentation.ts` — no edit: PR 1 Task 2 adds rows 71-75. Task 1 Step 1 only checks them.
- `tests/iam-tool-policy.test.ts` (new).

**ts/packages/paigasus-console-core/**
- `src/iam-clients.ts` — `toolPolicies` client.
- `src/authorize.ts` — `ManageToolGrants`, `ReadToolGrants` in `IAM_ACTIONS`.
- `src/form.ts` — `formValues`.
- `src/tool-grants.ts` (new) — view types, loader, enforcement, commands, rejection mapping.
- `src/index.ts` — exports.
- `testing/fake-iam.ts` — `toolPolicies: ToolPolicyService`.
- `tests/unit/action-names.test.ts`, `tests/unit/form.test.ts`, `tests/unit/tool-grants-view.test.ts` (new), `tests/integration/tool-grants.test.ts` (new), `tests/integration/tool-policy-client.test.ts` (new).

**ts/packages/paigasus-ui/**
- `src/components/checklist-picker.tsx` (new), `src/index.ts`.
- `tests/checklist-picker.test.tsx` (new).

**ts/apps/iam-console/**
- `app/(console)/orgs/_tools/copy.ts` (new), `_tools/tool-grant-panel.tsx` (new), `_tools/actions.ts` (new), `_tools/tools-page.tsx` (new), `_tools/revalidation.ts` (new).
- `app/(console)/orgs/[org]/teams/[team]/tools/page.tsx` (new), `.../projects/[project]/tools/page.tsx` (new).
- `app/(console)/orgs/[org]/load.ts` (`OverviewData.tools`), `[org]/teams/[team]/load.ts`, `.../projects/[project]/load.ts`, `app/(console)/orgs/overview-rows.tsx`.
- `app/_components/error-copy.ts` — six reason rows.
- `tests/unit/tool-grant-panel.test.tsx` (new), `tests/unit/overview-rows.test.tsx`, `tests/unit/actions-structure.test.ts`, `tests/unit/error-copy.test.ts`, `tests/unit/e2e-rows.test.ts`, `tests/integration/team-project-pages.test.ts`, `tests/integration/tool-grant-pages.test.ts` (new).
- `tests/e2e/support/world.ts` (`ALL_ACTIONS`, a `toolGrantHandlers` helper), `tests/e2e/tool-grants.spec.ts` (new).

**ts/apps/gateway-console/**
- `app/(console)/tool-grants/copy.ts` (new), `tool-grants/actions.ts` (new), `tool-grants/revalidation.ts` (new).
- `app/_components/tool-grant-panel.tsx` (new).
- `app/(console)/service-accounts/{load.ts,view.ts,block.tsx,service-account-id.ts}`, `app/_components/{service-account-section.tsx,service-account-panel.tsx}`.
- `app/(console)/orgs/[org]/{load.ts,page.tsx}`, `.../projects/[project]/{load.ts,page.tsx}`.
- `app/_components/error-copy.ts` — six reason rows.
- `tests/unit/tool-grant-panel.test.tsx` (new), `tests/unit/service-account-panel-tools.test.tsx` (new), `tests/unit/service-account-id.test.ts`, `tests/unit/actions-structure.test.ts`, `tests/unit/error-copy.test.ts`, `tests/unit/e2e-rows.test.ts`, `tests/integration/service-account-section.test.ts`.
- `tests/e2e/support/world.ts`, `tests/e2e/key-tool-grants.spec.ts` (new).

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

**Files:** Modify `ts/packages/paigasus-console-core/src/iam-clients.ts`, `src/authorize.ts`, `testing/fake-iam.ts`, `tests/unit/action-names.test.ts`; `ts/apps/iam-console/tests/e2e/support/world.ts` (`ALL_ACTIONS`). Create `ts/packages/paigasus-console-core/tests/integration/tool-policy-client.test.ts`.

**Interfaces:**
- Produces: `IamClients.toolPolicies: Client<typeof ToolPolicyService>` (with the correlation Proxy, in `createIamClients`); `IAM_ACTIONS` gains `'ManageToolGrants'`, `'ReadToolGrants'` (comment: "SMA-917: the Tools tab and the key Tools panel ask ReadToolGrants at the subject and ManageToolGrants at the parent"); fake IAM `SERVICES.toolPolicies = ToolPolicyService` with no default answers, so handler keys are `'toolPolicies.getToolGrant'`, `'toolPolicies.putToolGrant'`, `'toolPolicies.deleteToolGrant'`, `'toolPolicies.getToolPolicySettings'`, `'toolPolicies.getToolPolicySet'`.

- [ ] **Step 1: Failing tests.**
  - `action-names.test.ts`: new case `holds the two tool grant names` → `expect(IAM_ACTIONS).toEqual(expect.arrayContaining(['ManageToolGrants', 'ReadToolGrants']))`. The `it.each` wire check then also proves PR 1's Rust names.
  - `tool-policy-client.test.ts`: `an_unscripted_grant_rpc_answers_unimplemented` (fake IAM with no handler; `createIamClients(...).toolPolicies.getToolGrant({})` rejects with `Code.Unimplemented`); `a_scripted_get_tool_grant_carries_the_correlation_id` (handler returns `{ restricted: false }`; `iam.calls()` has one `toolPolicies.getToolGrant` call with `correlationId === 'corr-1'`).
- [ ] **Step 2: Run.** `cd ts/packages/paigasus-console-core && pnpm exec vitest run tests/unit/action-names.test.ts tests/integration/tool-policy-client.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.** Add the two names to `ALL_ACTIONS` in `ts/apps/iam-console/tests/e2e/support/world.ts` in the same commit, or `iam-console`'s `world-actions.test.ts` reds.
- [ ] **Step 4: Run.** `moon run paigasus-console-core-ts:test paigasus-console-core-ts:typecheck iam-console-ts:test`. Expected: pass. (`paigasus-console-core-ts:test` needs Docker for its container suite.)
- [ ] **Step 5: Commit.** `git add ts/packages/paigasus-console-core/src/iam-clients.ts ts/packages/paigasus-console-core/src/authorize.ts ts/packages/paigasus-console-core/testing/fake-iam.ts ts/packages/paigasus-console-core/tests ts/apps/iam-console/tests/e2e/support/world.ts` — `feat(ts): add the tool policy client and the tool grant action names to console-core (SMA-917)`.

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

export type ToolGrantDeps = {
  readonly toolPolicies: Pick<IamClients['toolPolicies'], 'getToolGrant'>;
  readonly mayI: MayI;
  readonly iam: ServiceState;
};
export type ToolGrantParams = {
  readonly subject: ToolGrantSubjectRef;
  /** §5.4: the PRN where ManageToolGrants is checked (org for a team, team for a project, scope for a key). */
  readonly managePrn: string;
  readonly orgPrn: string;
  /** false when the subject or its scope node is not active (lifecycle view not 'active'). */
  readonly writable: boolean;
};
export function subjectToPb(subject: ToolGrantSubjectRef): { subject: { case: 'nodePrn'; value: string } | { case: 'apiKeyId'; value: string } };
export function levelOf(level: ToolGrantLevel): ToolGrantLevelView | null;      // UNSPECIFIED → null
export function grantViewOf(answer: GetToolGrantResponseShape, subject: ToolGrantSubjectRef): Omit<ToolGrantOk, 'canManage'>;
export function enforcementOf(value: ToolGrantEnforcement): EnforcementView;  // UNSPECIFIED → 'enforced' (no notice)
export async function loadToolGrant(deps: ToolGrantDeps, params: ToolGrantParams): Promise<ToolGrantView>;
```

Rules the tests fix: `loadToolGrant` makes no call when the capability is absent. Otherwise, in parallel: `getToolGrant` and `mayI('ManageToolGrants', managePrn)`. `canManage = writable && mayManage`. A `forbidden` GetToolGrant is `denied`; any other failure is `error`. `enforcementOf`: `ENFORCED` → `enforced`; `LOG_ONLY` → `log-only`; `OFF` → `off`; `NO_TENANT_SET` → `no-tenant-set`; `UNSPECIFIED` → `enforced` (no notice). This is a plan decision: IAM from PR 1 never sends `UNSPECIFIED`, so it means version skew, and a wrong notice is worse than none. No other call reads the mode, and `orgPrn` in `ToolGrantParams` is not used for it.

- [ ] **Step 1: Failing tests.**
  - Unit (`tool-grants-view.test.ts`): `grant_view_maps_every_name_state` (EFFECTIVE, BLOCKED_ABOVE with `blockedAt: TEAM` → `'team'`, NOT_IN_CATALOG → `blockedAt: null`); `grant_view_of_an_unrestricted_answer_has_no_set_by` (`restricted: false` → `revision '0'`, `setBy null`, `setAtLevel null`, `updatedAt null`); `grant_view_keeps_parent_new_not_selected`; `grant_view_turns_the_revision_into_a_string` (`7n` → `'7'`); `enforcement_of_maps_every_enum_value` (`it.each` over `ENFORCED` → `enforced`, `LOG_ONLY` → `log-only`, `OFF` → `off`, `NO_TENANT_SET` → `no-tenant-set`, `UNSPECIFIED` → `enforced`); `subject_to_pb_uses_the_oneof` (node → `nodePrn`, key → `apiKeyId`).
  - Integration (`tool-grants.test.ts`, fake IAM): `makes_no_call_without_the_capability` (`iam.calls()` empty, view `disabled`); `asks_manage_at_the_parent_and_read_nothing_at_the_page` (a recording `mayI` gets exactly `[['ManageToolGrants', TEAM_PRN]]` for a project subject; the GetToolGrant request has `subject.case === 'nodePrn'` and the project PRN); `a_forbidden_get_is_denied`; `a_degraded_get_is_an_error`; `read_only_when_not_writable_even_if_may_manage`; `read_only_when_may_manage_is_false`; `enforcement_comes_from_the_grant_answer` (a handler answers `enforcement: NO_TENANT_SET` → view `enforcement === 'no-tenant-set'`); `loads_no_other_enforcement_call` (`iam.calls()` holds no `getToolPolicySettings` and no `getToolPolicySet`, for a caller that is not `org_admin`).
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
const revisionField = z.string().trim().regex(/^\d{1,20}$/);
export const toolGrantSubjectForm = z.discriminatedUnion('subjectKind', [
  z.object({ subjectKind: z.literal('node'), subject: prnField }),
  z.object({ subjectKind: z.literal('key'), subject: z.string().trim().pipe(z.uuid()) }),
]);
export const putToolGrantForm = z.object({ grant: toolGrantSubjectForm, expectedRevision: revisionField, names: z.array(z.string().trim().min(1).max(256)).max(MAX_GRANT_NAMES) });
export const deleteToolGrantForm = z.object({ grant: toolGrantSubjectForm, expectedRevision: revisionField });
export type PutToolGrantInput = z.infer<typeof putToolGrantForm>;
export type DeleteToolGrantInput = z.infer<typeof deleteToolGrantForm>;
/** Builds the zod input from a form: subjectKind, subject, expectedRevision (formFields) and every `name` (formValues). */
export function toolGrantFormInput(form: FormData, withNames: boolean): unknown;
/** The rejection with the highest priority, as a PaigasusError that never repeats IAM's message to the user. */
export function toolGrantRejection(rejections: readonly { readonly reason: string; readonly message: string }[]): PaigasusError;
export async function putToolGrant(deps: { readonly toolPolicies: Pick<IamClients['toolPolicies'], 'putToolGrant'> }, input: PutToolGrantInput): Promise<ActionResult>;
export async function deleteToolGrant(deps: { readonly toolPolicies: Pick<IamClients['toolPolicies'], 'deleteToolGrant'> }, input: DeleteToolGrantInput): Promise<ActionResult>;
```

Rules: priority order `tool-policy-version-conflict`, `tool-grant-subject-invalid`, `tool-grant-subject-archived`, `tool-grant-exceeds-parent`, `tool-grant-unknown-tool`, `tool-grant-set-too-large`, then the first other entry. The error: `presentation: 'conflict'` for the version conflict, else `'invalid-input'`; `reason: reasonFromWire(raw)`; `rawReason: raw`; `domain: ErrorDomain.IAM`; `correlationId: null`; `transport: { kind: 'grpc', code: Code.FailedPrecondition, codeName: 'FailedPrecondition' }` (IAM answered OK with a rejection; the console reports it in the shape of a precondition failure). An empty `rejected` list gives `generic`. An answer with no `result` case gives `generic` (version skew). The command sends the names exactly as given: no dedupe, no filter (IAM canonicalises, PR 1 Task 16).

- [ ] **Step 1: Failing tests.**
  - `form.test.ts`: `form_values_reads_every_value_and_drops_blanks_and_files`.
  - `tool-grants-view.test.ts`: `the_version_conflict_has_the_conflict_presentation`; `rejection_priority_picks_subject_invalid_before_exceeds_parent`; `an_unknown_rejection_reason_keeps_the_raw_reason` (`reason null`, `rawReason 'x-new'`); `put_form_refuses_a_bad_revision_and_a_bad_key_id` (`'-1'`, `'abc'`, key `'not-a-uuid'` → `success: false`); `put_form_accepts_an_empty_name_list` (an empty grant blocks all tools and is valid).
  - `tool-grants.test.ts`: `put_sends_the_names_as_given` (request `names` equal `['b', 'a', 'gone.tool']`, `expectedRevision === 3n`, `subject.subject.case === 'apiKeyId'`); `an_accepted_put_is_ok`; `a_rejected_answer_is_a_failed_result_with_the_reason` (`{ ok: false, error: { presentation: 'invalid-input', rawReason: 'tool-grant-exceeds-parent' } }`); `delete_sends_the_expected_revision`; `a_denied_put_is_forbidden`.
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
  /** When set, one <input type="hidden" name={name} value=…> per selected value, in items order, ALWAYS (also for values the filter hides). */
  name?: string;
  readOnly?: boolean;
  searchLabel?: string;       // default 'Search'
  emptyMessage?: string;      // default 'Nothing matches.'
  className?: string;
}
/** The text before the first '.', or '' when there is no dot or the dot is first. */
export function namespaceOf(value: string): string;
export function ChecklistPicker(props: ChecklistPickerProps): ReactElement;
```

Behaviour: a search input (`role="searchbox"`, case-insensitive substring over value and label); groups sorted by name, the `''` group last with the heading "Other"; each group is a `<fieldset>` with a `<legend>` and a tri-state group checkbox ("Select all in <group>", `indeterminate` when partly selected) that acts on the VISIBLE items of the group only; each item is a native `<input type="checkbox">` with a `<label>`; a live count line "N of M selected" (`aria-live="polite"`); `readOnly` disables every checkbox and the group boxes. Checkboxes carry no `name`; only the hidden inputs submit.

- [ ] **Step 1: Failing tests** (`tests/checklist-picker.test.tsx`, a controlled wrapper with `useState`):
  - `namespace_of_takes_the_text_before_the_first_dot` (`'github.create_issue'` → `'github'`, `'a.b.c'` → `'a'`, `'plain'` → `''`, `'.x'` → `''`).
  - `groups_items_by_namespace_with_other_last` (headings in order `github`, `web`, `Other`).
  - `toggles_one_item` (click label `web.search` → `onSelectedChange` set holds it).
  - `filters_by_search_case_insensitively` (`'CREATE'` shows `github.create_issue` only; the empty message for `'zzz'`).
  - `submits_every_selected_value_while_the_filter_hides_some` (render inside `<form>`, select two, search hides one; `new FormData(form).getAll('names')` holds both).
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

**Files:** Create `ts/apps/iam-console/app/(console)/orgs/_tools/copy.ts`, `_tools/tool-grant-panel.tsx`, `tests/unit/tool-grant-panel.test.tsx`. Modify `app/_components/error-copy.ts`, `tests/unit/error-copy.test.ts`.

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
  readonly inheritConfirm: (noun: SubjectNoun) => string; // "Remove the grant? The team then gets every tool that the level above allows."
  readonly emptyWarning: 'No tool is selected. This blocks every tool.';
  readonly readOnly: 'You can see these tools, but you cannot change them. An admin of the level above can.';
  readonly setBy: (who: string, level: ToolGrantLevelView | null, date: string | null) => string; // "Last saved by <who>, an organization admin, on 2026-12-17."
  readonly newMark: 'New, not selected';
  readonly blockedAt: (level: ToolGrantLevelView | null) => string; // "Blocked by the team grant." / "Blocked above."
  readonly notInCatalog: 'Not in the tool catalog now.';
  readonly unavailableGroup: 'Not available now';
  readonly saved: 'Tools saved.';
  readonly inherited: 'The grant is removed. This item gets every tool that the level above allows.';
  readonly denied: 'You cannot view the tools here.';
  readonly disabled: 'Tool policies are not enabled on this IAM.';
};
// The notices (spec §5.9):
// off:           'Tool policies are off for this organization. The gateway does not apply tool grants.'
// log-only:      'Tool policies are in log-only mode for this organization. The gateway logs a blocked tool call, but it does not stop it.'
// no-tenant-set: 'This organization has no tool policy set. The gateway does not apply tool grants until an organization admin saves one.'
// No fourth notice: 'enforced' and the UNSPECIFIED value show none.

// tool-grant-panel.tsx — 'use client'
export type ToolGrantActions = { readonly save: FormAction; readonly inherit: FormAction };
export function ToolGrantPanel(props: { readonly view: ToolGrantOk; readonly noun: SubjectNoun; readonly actions: ToolGrantActions }): ReactElement;
```

Error copy rows (`FORM_REASON_COPY`, both apps the same words):
- `TOOL_POLICY_VERSION_CONFLICT`: 'Someone changed these tools after you opened the page. Reload the page and try again.'
- `TOOL_GRANT_EXCEEDS_PARENT`: 'The level above no longer allows some of the tools you added. Reload the page and try again.'
- `TOOL_GRANT_UNKNOWN_TOOL`: 'Some of the tools you added are no longer in the tool catalog. Reload the page and try again.'
- `TOOL_GRANT_SUBJECT_INVALID`: 'This item does not exist any more, or the API key is revoked.'
- `TOOL_GRANT_SUBJECT_ARCHIVED`: 'This item, or the item above it, is archived. Restore it before you change its tools.'
- `TOOL_GRANT_SET_TOO_LARGE`: 'The tool grants of this organization are too large. Select fewer tools, or ask an operator to raise the limit.'

Panel behaviour: always shows `apiKeysOnly`, then the notice when `enforcement !== 'enforced'`. Not restricted: the `inherits` sentence, the parent list read-only through `ChecklistPicker` (`readOnly`, all checked), and — when `canManage` and hydrated — a "Restrict tools" button that switches to edit mode with every parent name selected. Restricted: `setBy` line; a picker whose items are the parent names (marks `newMark` when `newNotSelected`) plus the stored names that are not effective in the group `unavailableGroup` (note `blockedAt(..)` or `notInCatalog`), checked by default; "Save tools" and a two-step "Inherit all" (`ConfirmButton`). The save form holds hidden `subjectKind`, `subject`, `expectedRevision` and the picker's `name="names"` inputs. `emptyWarning` shows while nothing is selected. Without `canManage`: `readOnly` copy, picker read-only, no buttons. Each form uses `useActionState`; `FormError` shows a failure; a success shows `saved` / `inherited`. The panel is keyed by `revision` by its parent, so a revalidated success starts a fresh panel.

- [ ] **Step 1: Failing tests** (`tool-grant-panel.test.tsx`, jsdom, stub actions with `vi.fn`):
  - `shows_the_api_keys_only_note_always`.
  - `shows_the_notice_for_each_enforcement_state` (`it.each` over `off`, `log-only`, `no-tenant-set`: the text of `TOOLS_COPY.notice`; none for `enforced`, which is also the view of `UNSPECIFIED`).
  - `unrestricted_shows_the_parent_tools_read_only_and_restrict` (checkboxes disabled; button "Restrict tools").
  - `restrict_selects_every_parent_tool_and_saves_with_revision_zero` (click Restrict, then Save → the action's FormData has `expectedRevision '0'` and `getAll('names')` equal to the parent names).
  - `keeps_blocked_and_out_of_catalog_names_checked_by_default` (stored `old.tool` blocked at team and `gone.tool` not in catalog are in `getAll('names')` on save, and their notes show).
  - `marks_new_not_selected_tools`.
  - `shows_set_by_and_level`.
  - `inherit_all_needs_a_confirm_and_sends_the_revision`.
  - `read_only_without_manage` (no Save, no Inherit, no Restrict; read-only copy).
  - `shows_the_empty_warning_when_nothing_is_selected`.
  - `error-copy.test.ts`: the six reason keys are real `ErrorReason` values (the existing every-key assertion covers it) and `formMessage` of a `tool-policy-version-conflict` error returns the conflict sentence.
- [ ] **Step 2: Run.** `cd ts/apps/iam-console && pnpm exec vitest run tests/unit/tool-grant-panel.test.tsx tests/unit/error-copy.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** `moon run iam-console-ts:test iam-console-ts:typecheck`. Expected: pass.
- [ ] **Step 5: Commit.** `git add "ts/apps/iam-console/app/(console)/orgs/_tools" ts/apps/iam-console/app/_components/error-copy.ts ts/apps/iam-console/tests/unit` — `feat(ts): add the tool grant panel to iam-console (SMA-917)`.

## Task 7: iam-console Server Actions

**Files:** Create `ts/apps/iam-console/app/(console)/orgs/_tools/actions.ts`, `_tools/revalidation.ts`. Modify `tests/unit/actions-structure.test.ts`.

**Interfaces:**

```ts
// revalidation.ts (plain module)
export function refreshesAfterToolGrant(result: ActionResult): boolean; // every result except relogin and invalid-input from the form check
// actions.ts ('use server')
export async function saveToolGrantAction(_previous: ActionState, form: FormData): Promise<ActionState>;   // iamClientsForAction → putToolGrantForm.safeParse(toolGrantFormInput(form, true)) → putToolGrant → revalidatePath(TENANCY_PATH, 'layout')
export async function inheritToolGrantAction(_previous: ActionState, form: FormData): Promise<ActionState>; // deleteToolGrantForm, deleteToolGrant
```

- [ ] **Step 1: Failing tests.** `actions-structure.test.ts` `EXPECTED` gains `'(console)/orgs/_tools/actions.ts': ['inheritToolGrantAction', 'saveToolGrantAction']`. A new unit test in the same file is not needed: the structure checks (iamClientsForAction first, no mayI, no navigation helper) run on the new file. Add `refreshes_after_every_tool_grant_result_but_relogin` to `tests/unit/actions-revalidate.test.ts` if that file tests the other revalidation helpers; else put it in `tests/unit/tool-grant-panel.test.tsx`.
- [ ] **Step 2: Run.** `cd ts/apps/iam-console && pnpm exec vitest run tests/unit/actions-structure.test.ts`. Expected: fail (file missing).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** `moon run iam-console-ts:test`. Expected: pass.
- [ ] **Step 5: Commit.** `git add "ts/apps/iam-console/app/(console)/orgs/_tools" ts/apps/iam-console/tests/unit` — `feat(ts): add the tool grant server actions to iam-console (SMA-917)`.

## Task 8: iam-console Tools pages and the overview row

**Files:** Create `ts/apps/iam-console/app/(console)/orgs/_tools/tools-page.tsx`, `[org]/teams/[team]/tools/page.tsx`, `[org]/teams/[team]/projects/[project]/tools/page.tsx`, `tests/integration/tool-grant-pages.test.ts`. Modify `[org]/load.ts`, `[org]/teams/[team]/load.ts`, `.../projects/[project]/load.ts`, `orgs/overview-rows.tsx`, `tests/unit/overview-rows.test.tsx`, `tests/integration/team-project-pages.test.ts`.

**Interfaces:**

```ts
// [org]/load.ts
export type OverviewData = { …; readonly tools: boolean };          // org overview: always false
// [org]/teams/[team]/load.ts
export async function loadTeamTools(deps: ToolGrantDeps, node: TeamNode): Promise<ToolGrantView>;
//   subject { kind: 'node', prn: node.prn }, managePrn organizationPrn(node.orgId), orgPrn organizationPrn(node.orgId), writable lifecycleView(node.lifecycle) === 'active'
// .../projects/[project]/load.ts
export async function loadProjectTools(deps: ToolGrantDeps, node: ProjectNode): Promise<ToolGrantView>;
//   managePrn teamPrn(node.orgId, node.teamId), orgPrn organizationPrn(node.orgId)
// loadTeamOverview / loadProjectOverview: deps gain toolPolicies-free flags only:
//   tools = toolPoliciesCapabilityOf(deps.iam) && await deps.mayI('ReadToolGrants', node.prn)
// _tools/tools-page.tsx (server)
export async function ToolsPage(props: { readonly view: ToolGrantView; readonly noun: 'team' | 'project'; readonly breadcrumbs: readonly Crumb[]; readonly header: ReactElement }): Promise<ReactElement>;
//   denied → TOOLS_COPY.denied; disabled → TOOLS_COPY.disabled; error → SectionError; ok → <ToolGrantPanel key={view.revision} …/>
// overview-rows.tsx: data.tools → <SettingsListItem href={`${base}/tools`} title="Tools" description="Which tools API keys can call" icon={TOOLS_ICON} />
```

Each page: `iamClients()`, `mayI()`, `loadTeam`/`loadProject` first (403 view on denial, as the other tabs), then `discovery().getServiceState('iam', …)`, then the tools loader with `{ toolPolicies: clients.toolPolicies, mayI: may, iam }`.

- [ ] **Step 1: Failing tests.**
  - `overview-rows.test.tsx`: `shows_the_tools_row_only_when_data_tools` (href ends in `/tools`).
  - `team-project-pages.test.ts`: `team_overview_shows_tools_with_read_tool_grants_and_the_capability`; `team_overview_hides_tools_without_the_capability_and_asks_nothing`; `project_overview_asks_read_tool_grants_at_the_project`. Update every existing `OverviewData` literal with `tools`.
  - `tool-grant-pages.test.ts` (fake IAM, the support helpers of the other page tests): `team_tools_checks_manage_at_the_org` (isAuthorized calls hold `ManageToolGrants` at the org PRN); `project_tools_checks_manage_at_the_team`; `an_archived_team_is_read_only` (`canManage false`); `the_team_tools_page_renders_the_panel` (render the page function; the output holds `Tools` and the api-keys-only note); `a_denied_tools_page_shows_the_denied_line_not_a_403`.
- [ ] **Step 2: Run.** `cd ts/apps/iam-console && pnpm exec vitest run tests/unit/overview-rows.test.tsx tests/integration/team-project-pages.test.ts tests/integration/tool-grant-pages.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** `moon run iam-console-ts:test iam-console-ts:typecheck iam-console-ts:build`. Expected: pass (the build proves the two new routes compile with Turbopack).
- [ ] **Step 5: Commit.** `git add "ts/apps/iam-console/app/(console)/orgs" ts/apps/iam-console/tests` — `feat(ts): add the Tools tab to the team and project pages (SMA-917)`.

## Task 9: iam-console Playwright flow (R22)

**Files:** Create `ts/apps/iam-console/tests/e2e/tool-grants.spec.ts`. Modify `tests/e2e/support/world.ts`, `tests/unit/e2e-rows.test.ts`.

**Interfaces:**
- `world.ts`: `DEFAULT_DESCRIPTOR.capabilities` gains `'iam.tool.policies'`; `export function toolGrantHandlers(state: { grants: Map<string, { names: string[]; revision: bigint }> }): FakeIamHandlers` — stateful `toolPolicies.getToolGrant` (parent effective `['github.create_issue', 'github.list_issues', 'web.search']`; stored names `EFFECTIVE`), `putToolGrant` (revision + 1, or `rejected` `tool-policy-version-conflict` when `expectedRevision` differs), `deleteToolGrant`. Every `getToolGrant` answer has `enforcement: LOG_ONLY`. `worldHandlers` includes them.
- Harness: the existing iam-console tier (fake IAM, fake IdP, TLS terminator and the standalone server in a worker fixture; no Docker).

- [ ] **Step 1: Write the test** `R22: restrict a team's tools, then inherit all (SMA-917)`: sign in; open the team overview; click the "Tools" row; see the api-keys-only note and the log-only notice; click "Restrict tools"; uncheck `web.search`; search `list` and check that `github.list_issues` stays checked; click "Save tools"; see "Tools saved."; reload, wait for hydration; `web.search` is unchecked and the "Last saved by" line shows; click "Inherit all", then "Confirm"; see the inherits sentence. Add `'R22'` to `e2e-rows.test.ts`.
- [ ] **Step 2: Run.** `moon run iam-console-ts:test-e2e iam-console-ts:test`. Expected: pass. A hydration wait goes through `tests/e2e/support/hydration.ts`.
- [ ] **Step 3: Commit.** `git add ts/apps/iam-console/tests` — `test(ts): add the team tool grant flow to the iam-console e2e tier (SMA-917)`.

## Task 10: gateway-console copy and the Tools panel

**Files:** Create `ts/apps/gateway-console/app/(console)/tool-grants/copy.ts`, `app/_components/tool-grant-panel.tsx`, `tests/unit/tool-grant-panel.test.tsx`. Modify `app/_components/error-copy.ts`, `tests/unit/error-copy.test.ts`.

**Interfaces:** the same as Task 6, a COPY (plan D16: nothing gates a divergence; the header comment says so and names the iam-console file). `noun` is always `'key'`. The panel heading is `Tools of key <prefix>`: `ToolGrantPanel(props: { readonly view: ToolGrantOk; readonly keyPrefix: string; readonly actions: ToolGrantActions })`.

- [ ] **Step 1: Failing tests:** the Task 6 list with `noun: 'key'` (`inherits('key')` says "its scope"), plus `the_heading_names_the_key_prefix`, and the six `FORM_REASON_COPY` rows in `error-copy.test.ts`.
- [ ] **Step 2: Run.** `cd ts/apps/gateway-console && pnpm exec vitest run tests/unit/tool-grant-panel.test.tsx tests/unit/error-copy.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** `moon run gateway-console-ts:test gateway-console-ts:typecheck`. Expected: pass.
- [ ] **Step 5: Commit.** `git add "ts/apps/gateway-console/app/(console)/tool-grants" ts/apps/gateway-console/app/_components ts/apps/gateway-console/tests/unit` — `feat(ts): add the key tool grant panel to gateway-console (SMA-917)`.

## Task 11: gateway-console Server Actions

**Files:** Create `ts/apps/gateway-console/app/(console)/tool-grants/actions.ts`, `tool-grants/revalidation.ts`. Modify `tests/unit/actions-structure.test.ts`.

**Interfaces:** `saveToolGrantAction`, `inheritToolGrantAction` with the Task 7 signatures; `revalidatePath(SETTINGS_PATH, 'layout')`; `refreshesAfterToolGrant` as Task 7.

- [ ] **Step 1: Failing test.** `EXPECTED` gains `'(console)/tool-grants/actions.ts': ['inheritToolGrantAction', 'saveToolGrantAction']`.
- [ ] **Step 2: Run.** `cd ts/apps/gateway-console && pnpm exec vitest run tests/unit/actions-structure.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** `moon run gateway-console-ts:test`. Expected: pass.
- [ ] **Step 5: Commit.** `git add "ts/apps/gateway-console/app/(console)/tool-grants" ts/apps/gateway-console/tests/unit` — `feat(ts): add the key tool grant server actions to gateway-console (SMA-917)`.

## Task 12: gateway-console loader and page wiring

**Files:** Modify `ts/apps/gateway-console/app/(console)/service-accounts/{load.ts,view.ts,service-account-id.ts}`, `app/(console)/orgs/[org]/{load.ts,page.tsx}`, `.../projects/[project]/{load.ts,page.tsx}`, `tests/unit/service-account-id.test.ts`, `tests/integration/service-account-section.test.ts`, `tests/integration/org-settings-load.test.ts`, `tests/integration/project-settings-load.test.ts`.

**Interfaces:**

```ts
// service-account-id.ts
/** `?tools=`: a UUID selects the Tools panel of one key. Any other value is ignored. */
export function parseKeyParam(raw: string | readonly string[] | undefined): string | null;
// view.ts
export type ApiKeyRowView = { …; readonly scopePrn: string; /** The Tools link shows (capability, ReadToolGrants at scopePrn). */ readonly tools: boolean };
export type KeyToolsView = { readonly kind: 'none' } | { readonly kind: 'not-listed' } | { readonly keyId: string; readonly prefix: string; readonly kind: 'loaded'; readonly view: ToolGrantView };
export type SelectedView = … | { readonly kind: 'ok'; …; readonly tools: KeyToolsView };
export type SectionOk = { …; readonly tools: string | null };   // kept in the pager and select links
// load.ts
export type SectionDeps = { …; readonly toolPolicies: ToolGrantDeps['toolPolicies'] };
export type SectionParams = { …; readonly orgPrn: string; readonly tools: string | null };
// [org]/load.ts and projects/[project]/load.ts: SettingsParams gains `tools`; the project loader passes project.orgPrn.
```

Rules: a key row's `tools = toolPoliciesCapabilityOf(deps.iam) && await deps.mayI('ReadToolGrants', key.scopePrn)` (memoized per PRN, so one question for the usual single scope). The panel loads only when `?tools=` names a key in the SHOWN page of the selected account (bounded fan-out, D14): `loadToolGrant(deps, { subject: { kind: 'key', id }, managePrn: key.scopePrn, orgPrn, writable: flags.writable && row.active && key.status === 'active' })`. A `?tools=` id that is not in the shown rows gives `not-listed` and makes no call. A revoked or expired key still shows its grant, read-only.

- [ ] **Step 1: Failing tests.**
  - `service-account-id.test.ts`: `parse_key_param_takes_a_uuid_only`.
  - `service-account-section.test.ts` (fake IAM): `key_rows_show_tools_with_read_tool_grants_at_the_key_scope`; `key_rows_hide_tools_without_the_capability_and_ask_nothing`; `tools_param_loads_the_grant_of_a_listed_key_only` (one `toolPolicies.getToolGrant` call with `apiKeyId` = the key id; `ManageToolGrants` asked at the key's scope PRN); `tools_param_for_an_unlisted_key_makes_no_call`; `a_revoked_key_grant_is_read_only`; `the_enforcement_notice_comes_from_the_grant_answer` (no `getToolPolicySettings` call; the view `enforcement` equals the answer).
  - Update the existing `SectionParams`/`SettingsParams` literals with `orgPrn` and `tools`.
- [ ] **Step 2: Run.** `cd ts/apps/gateway-console && pnpm exec vitest run tests/unit/service-account-id.test.ts tests/integration/service-account-section.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.** Pages pass `toolPolicies: clients.toolPolicies` and `tools: parseKeyParam(query['tools'])`.
- [ ] **Step 4: Run.** `moon run gateway-console-ts:test gateway-console-ts:typecheck`. Expected: pass.
- [ ] **Step 5: Commit.** `git add "ts/apps/gateway-console/app/(console)" ts/apps/gateway-console/tests` — `feat(ts): load the tool grant of a selected key in gateway-console (SMA-917)`.

## Task 13: gateway-console panel wiring

**Files:** Modify `ts/apps/gateway-console/app/_components/service-account-panel.tsx`, `service-account-section.tsx`, `app/(console)/service-accounts/{block.tsx,view.ts}`. Create `tests/unit/service-account-panel-tools.test.tsx`. Modify `tests/unit/service-accounts-block.test.tsx`, `tests/unit/service-account-section.test.tsx` where their props change.

**Interfaces:**
- `ServiceAccountActions` gains `readonly tools: ToolGrantActions`; `serviceAccountsBlock` passes `{ save: saveToolGrantAction, inherit: inheritToolGrantAction }`.
- `KeysList`: a "Tools" `ZoneLink` per row when `key.tools` (`href = linkHref(path, { saOffset, sa, keyOffset, tools: key.id })`, `aria-label "Tools of key <prefix>"`).
- `ServiceAccountPanel`: under the keys list, `KeyToolsSection({ tools: KeyToolsView, actions })`: `loaded` + `ok` → `<ToolGrantPanel key={`${keyId}:${view.revision}`} …/>`; `denied` → "You cannot view the tools of this key."; `disabled` → nothing; `error` → `FormError`; `not-listed` → "This key is not on this page."
- The tools forms use their own `useActionState`, not the frame runner: a tools save never touches the token panel.

- [ ] **Step 1: Failing tests** (`service-account-panel-tools.test.tsx`): `shows_a_tools_link_per_key_with_tools_true`; `the_tools_link_keeps_sa_and_offsets`; `renders_the_tool_grant_panel_for_a_loaded_key`; `renders_the_denied_line`; `renders_nothing_for_none`.
- [ ] **Step 2: Run.** `cd ts/apps/gateway-console && pnpm exec vitest run tests/unit/service-account-panel-tools.test.tsx`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** `moon run gateway-console-ts:test gateway-console-ts:typecheck gateway-console-ts:build`. Expected: pass.
- [ ] **Step 5: Commit.** `git add ts/apps/gateway-console/app ts/apps/gateway-console/tests/unit` — `feat(ts): show the Tools panel per key in gateway-console (SMA-917)`.

## Task 14: gateway-console Playwright flow (R31)

**Files:** Create `ts/apps/gateway-console/tests/e2e/key-tool-grants.spec.ts`. Modify `tests/e2e/support/world.ts`, `tests/unit/e2e-rows.test.ts`.

**Interfaces:**
- `world.ts`: `DEFAULT_IAM_DESCRIPTOR.capabilities` gains `'iam.tool.policies'`; stateful `toolPolicies.*` handlers as Task 9 (keyed by `apiKeyId`), with every `getToolGrant` answer carrying `enforcement: OFF` so the "off" notice shows. The seeded account gets one active key whose `scopePrn` is `ORG_PRN`.
- Harness: the single-zone project of the gateway-console tier (fake IAM world, fake gateway). The tier needs Docker (`gateway-console-ts:test-e2e`).

- [ ] **Step 1: Write the test** `R31: restrict the tools of an API key, then inherit all (SMA-917)`: sign in at the org page; select `seeded-bot`; click "Tools of key <prefix>"; see the api-keys-only note and the "off" notice; "Restrict tools"; uncheck `web.search`; "Save tools"; see "Tools saved."; reload; `web.search` unchecked; "Inherit all", "Confirm"; the inherits sentence for a key. Add `'R31'` to `e2e-rows.test.ts`.
- [ ] **Step 2: Run.** `moon run gateway-console-ts:test-e2e gateway-console-ts:test`. Expected: pass.
- [ ] **Step 3: Commit.** `git add ts/apps/gateway-console/tests` — `test(ts): add the key tool grant flow to the gateway-console e2e tier (SMA-917)`.

## Task 15: Full gate run

**Files:** none, unless a gate reds.

- [ ] **Step 1:** `moon run ts:lint ts:fmt`. Expected: pass. On a Prettier failure run `pnpm -C ts exec prettier --write <files>` and commit `style(ts): format the tool grant console files (SMA-917)`.
- [ ] **Step 2:** `moon run paigasus-sdk-ts:typecheck paigasus-console-core-ts:typecheck paigasus-ui-ts:typecheck iam-console-ts:typecheck gateway-console-ts:typecheck`. Expected: pass (typecheck is a separate target from the tests).
- [ ] **Step 3:** Run the `moon ci` command between the `ci-targets` markers of the root `CLAUDE.md`, with `--base origin/main --include-relations`. Re-run the bash-4+ gates under `/opt/homebrew/bin/bash` as the root `CLAUDE.md` says (`ci/next-public/run.sh` matters here: the panels are client code). Expected: green, or only the documented host artifacts.
- [ ] **Step 4:** Mutation checks (each must compile; revert by deleting the change, not with `git checkout`):
  - In `ChecklistPicker`, render hidden inputs only for visible items → `submits_every_selected_value_while_the_filter_hides_some` fails.
  - In `loadToolGrant`, ask `ManageToolGrants` at `subject.prn` instead of `managePrn` → `asks_manage_at_the_parent_and_read_nothing_at_the_page` fails.
  - In `putToolGrant`, treat `rejected` as `ok` → `a_rejected_answer_is_a_failed_result_with_the_reason` fails.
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
| Rejection reasons 71-75 and the version conflict mapped to copy | 4, 6, 10 |
| §6 console: unit and integration tests, one Playwright flow per console | 3-8, 10-13; R22 (9), R31 (14) |

**Type consistency.** Defined once: `reasonFromWire` and the three enums (Task 1); `IamClients.toolPolicies`, the two action names (Task 2); `TOOL_POLICIES_CAPABILITY`, `toolPoliciesCapabilityOf`, `ToolGrantSubjectRef`, `ToolGrantLevelView`, `EnforcementView`, `StoredNameView`, `ParentNameView`, `ToolGrantOk`, `ToolGrantView`, `ToolGrantDeps`, `ToolGrantParams`, `subjectToPb`, `levelOf`, `grantViewOf`, `enforcementOf`, `loadToolGrant` (Task 3); `formValues`, `MAX_GRANT_NAMES`, `toolGrantSubjectForm`, `putToolGrantForm`, `deleteToolGrantForm`, `toolGrantFormInput`, `toolGrantRejection`, `putToolGrant`, `deleteToolGrant` (Task 4); `ChecklistPicker`, `ChecklistItem`, `ChecklistPickerProps`, `namespaceOf` (Task 5); `TOOLS_COPY`, `SubjectNoun`, `ToolGrantActions`, `ToolGrantPanel` (Task 6, copied in 10); `saveToolGrantAction`, `inheritToolGrantAction`, `refreshesAfterToolGrant` (Tasks 7, 11); `OverviewData.tools`, `loadTeamTools`, `loadProjectTools`, `ToolsPage` (Task 8); `parseKeyParam`, `KeyToolsView`, `ApiKeyRowView.scopePrn/tools`, `SectionParams.orgPrn/tools` (Task 12). The form field names `subjectKind`, `subject`, `expectedRevision`, `names` are the same in Tasks 4, 6 and 10.

**Review Focus check.** 1 → Task 5; 2 → Tasks 4 and 6; 3 → Task 3; 4 → Task 4; 5 → Tasks 4, 6, 10. Tasks 15 Step 4 mutates three of them.

**Points not settled by the spec, and the choice made.**
- The enforcement notice reads `GetToolGrantResponse.enforcement` (PR 1). `UNSPECIFIED` shows no notice. The plan makes no `GetToolPolicySettings` or `GetToolPolicySet` call, so team and project admins see the same notice as an org admin. The fourth `unknown` notice is gone.
- A rejection has no correlation id (IAM answers OK). The error reference then shows none.
- The panel and its copy exist twice (one per app), by the plan D16 rule that already governs `error-copy.ts` and `form-error.tsx`. Nothing gates a divergence.
- Changed after plan review found two gaps: the five SDK `PRESENTATION` rows now belong to PR 1 Task 2 (Task 1 only checks them), because the table is total over `ErrorReason`; and the enforcement state now comes from `GetToolGrantResponse.enforcement`, because team and project admins lack `ReadToolPolicies`.
