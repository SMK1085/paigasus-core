# Agent Setup in the Consoles Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A permitted user grants the agent roles, creates an agent and binds an inbox in the consoles, with no REST call.

**Architecture:** The agent host gets one read RPC, `GetAgentOptions`, and one capability, `agents.authoring`. The IAM console replaces **Change role** with **Edit roles**, which saves a difference of roles. The agents console gets a create page and a bind dialog, whose writes are Server Actions.

**Tech Stack:** protobuf + buf, Rust (tonic, sea-orm), Next.js App Router, React 19, connect-es, zod, vitest, Playwright, Moon.

**Spec:** `docs/superpowers/specs/2026-12-22-sma-1001-agent-setup-in-consoles-design.md`. Read it before each task. It holds the exact UI texts and the two error tables.

## Global Constraints

- Work only in the worktree `.claude/worktrees/sma-1001-agents-console-create-agent`, on the branch `feature/sma-1001-agents-console-create-agent`.
- Every new source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Prefix commands with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH" PROTO_REPORTER=text`.
- Commits: `feat(rs)`, `feat(ts)`, `feat(contracts)` and so on, with `(SMA-1001)` at the end of the subject. Maximum 100 characters in each line. End the message with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`. Never use `--no-verify`. Never amend or reset a commit.
- Do not change IAM rules, IAM roles or any Rust file of `paigasus-iam`.
- A Server Action never redirects, never names `mayI`, and starts with `agentClientsForAction()` or `iamClientsForAction()`.
- The browser never gets the access token. No log line holds an agent name, instructions or a domain.
- Relative imports have no file extension. No new dependency. Do not install host software.
- Run `pnpm -C ts exec prettier --write <files>` on each changed TypeScript file, and `cargo fmt` in `rs/`.
- Documents and UI texts use short, plain sentences. No UI text repeats a message of a service.

## Review Focus

1. **A second click on Create or Bind while the first call runs:** only one call goes out. (Tasks 8, 9)
2. **Instructions with multi-byte characters near the limit:** the limit is 32768 bytes, not characters. (Task 8)
3. **A search in Edit roles that hides a selected role, then a save:** the hidden role stays. (Task 7)
4. **A pasted PRN with spaces around it, or the PRN of a user:** spaces are removed. A PRN that is not a principal is refused before a call. (Task 9)
5. **The session ends while the user types:** the form shows the sign-in message, and the typed values stay. (Task 8)

## File Structure

| File | Responsibility |
|---|---|
| `contracts/proto/paigasus/agents/v1/agents.proto`, `common/v1/service_info.proto` | The RPC and the capability |
| `rs/crates/libs/paigasus-agent-host-core/src/ports.rs` | `tool_names`, `gateway_org_taken` on the ports |
| `rs/crates/services/paigasus-agent-host/src/application/agents/mod.rs` | `AgentAdmin::options` |
| `rs/crates/services/paigasus-agent-host/src/adapters/grpc/agent_service.rs` | The gRPC mapping |
| `ts/packages/paigasus-ui/src/components/checklist-picker.tsx` | `flat` and disabled items |
| `ts/apps/iam-console/app/(console)/orgs/_members/role-table.ts` (new) | The roles on offer by level, and the display order |
| `.../_members/edit-roles.ts` (new) | The `editRoles` command and its form schema |
| `.../_members/edit-roles-dialog.tsx` (new), `role-badges.tsx` (new) | The dialog, and the list cell with `+N` |
| `ts/apps/agents-console/lib/result-unknown.ts` (new) | `resultUnknown`, moved out of the inbox commands |
| `ts/apps/agents-console/app/(console)/orgs/[org]/agents/actions.ts` (new) | The three Server Actions |
| `.../agents/setup-state.ts` (new) | Client-safe input and result types |
| `.../agents/create-command.ts`, `bind-commands.ts` (new) | The commands |
| `.../agents/new/page.tsx`, `new/load.ts` (new) | The create page |
| `ts/apps/agents-console/app/_components/create-agent-form.tsx`, `bind-inbox.tsx`, `setup-copy.ts` (new) | The client components and their texts |

---

### Task 1: Host application layer, `AgentAdmin::options`

**Files:**
- Modify: `rs/crates/libs/paigasus-agent-host-core/src/ports.rs` (`AgentRegistry`, `RunCapabilities`)
- Modify: `rs/crates/services/paigasus-agent-host/src/application/agents/mod.rs`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/helikon/capabilities.rs`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/agent_registry.rs`
- Modify the other implementations: `tests/support/memory_registry.rs` (two), `src/application/agents/tests.rs`, `tests/agents_gateway_pg.rs`, `src/application/worker/test_fakes.rs`
- Test: `src/application/agents/tests.rs`, `src/adapters/helikon/capabilities.rs`, `tests/agents_gateway_pg.rs`

**Interfaces:**
- Produces:
  ```rust
  // RunCapabilities, no default body
  fn tool_names(&self) -> Vec<String>;
  // AgentRegistry
  async fn gateway_org_taken(&self, org: Uuid, gateway: &GatewayModels) -> Result<bool, RegistryError>;
  // application::agents
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct AgentOptions { pub models: Vec<String>, pub tools: Vec<String>, pub egress_allow_domains: Vec<String>, pub gateway_org_taken: bool }
  impl AgentAdmin { pub async fn options(&self, caller: &Caller, org: Uuid) -> Result<AgentOptions, AdminError>; }
  ```

- [ ] **Step 1: Write the failing tests** in `src/application/agents/tests.rs`, with the fakes and builders of that file.

| Test | Assertions |
|---|---|
| `options_need_manage_agents` | A caller with only `ReadAgents` gets `AdminError` forbidden. The registry fake got no call. |
| `options_leave_out_a_model_that_is_too_small` | Models `big` (limits 8192 output, 200000 context) and `small` (512 output, 8192 context): `models == ["big"]`. |
| `options_keep_a_model_with_no_limits` | A model with `model_limits == None` is in `models`. |
| `options_leave_out_bash_without_a_sandbox` | `tools == ["memory", "send_message"]`. With `with_sandbox(true)`: `["memory", "send_message", "Bash"]`. |
| `options_give_the_egress_limit_as_patterns` | Limit `*.example.com` and `api.example.org`: exactly these two strings, in the config order. Each one passes `parse_domain_pattern`. No limit: empty. |
| `options_report_a_taken_gateway` | Another organization has an active agent on a gateway model: `true`. The same organization, or an archived agent: `false`. An empty `GatewayModels`: `false`. |
| `every_option_passes_create` | For each model with all tools and all egress domains, `create` returns `Ok`. |

- [ ] **Step 2: Run them.** `cd rs && cargo nextest run -p paigasus-agent-host application::agents` — Expected: a compile error, `no method named options`.
- [ ] **Step 3: Implement.** `options` calls `authorize_org(..., MANAGE_AGENTS_ACTION)` first. `models` holds each model that the admission rule of create (`check_model`) accepts for the organization, and whose limits from that rule pass `ContextPolicy::default().validate(...)`. The models come from the IAM list of the host (SMA-986). If the list is empty because the host does not have its models yet, the answer is `model-registry-unavailable`. `tools` is `tool_names()` without `BASH_TOOL_NAME` when `!sandbox_configured`. The domains use `HostPattern::host()`, which holds the `*.` of a wildcard and no port. `HelikonCapabilities::tool_names` returns `KNOWN_TOOLS` in its order. Skip the registry call when `gateway.names()` is empty.
- [ ] **Step 4: Implement `PgAgentRegistry::gateway_org_taken`** with `SELECT EXISTS (SELECT 1 FROM agent WHERE archived_at IS NULL AND model = ANY($1) AND org_id <> $2) AS taken`. Add to `tests/agents_gateway_pg.rs` a test `gateway_org_taken_reads_only_active_agents_of_other_orgs` with the three cases of the table.
- [ ] **Step 5: Run.** `cargo nextest run -p paigasus-agent-host application::agents capabilities` and `cargo nextest run -p paigasus-agent-host --test agents_gateway_pg` (it needs Docker) — Expected: PASS. Check that the Docker suite ran and was not skipped. Then `cargo clippy --workspace --all-targets -- -D warnings`.
- [ ] **Step 6: Commit** `feat(rs): compute the options of a new agent in the agent host (SMA-1001)`

---

### Task 2: The RPC and the capability

**Files:**
- Modify: `contracts/proto/paigasus/agents/v1/agents.proto`, `contracts/proto/paigasus/common/v1/service_info.proto`
- Regenerate: `rs/crates/libs/paigasus-proto/src/generated`, `ts/packages/paigasus-proto/src/generated`, `py/packages/paigasus-proto/src/paigasus_proto/generated`
- Modify: `rs/crates/libs/paigasus-proto/src/capability.rs`, `ts/packages/paigasus-discovery/src/types.ts`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/grpc/agent_service.rs`, `src/adapters/http/service_info.rs`
- Modify: `rs/crates/services/paigasus-agent-host/README.md`, `docs/ops/RUNBOOK-agent-host.md` (near 1226-1248), `docs/ops/RUNBOOK-chart.md` (near 993)
- Test: `tests/agents_grpc.rs`, `tests/ingress_http.rs`, `tests/boot_pg.rs`, `ts/packages/paigasus-discovery/tests/vocabulary.test.ts`, `ts/packages/paigasus-proto/src/capability.test.ts`

**Interfaces:**
- Consumes: `AgentAdmin::options`, `AgentOptions` (Task 1).
- Produces:
  ```proto
  rpc GetAgentOptions(GetAgentOptionsRequest) returns (GetAgentOptionsResponse);
  message GetAgentOptionsRequest { string org_prn = 1; }
  message GetAgentOptionsResponse {
    repeated string models = 1;
    repeated string tools = 2;
    repeated string egress_allow_domains = 3;
    bool gateway_org_taken = 4;
  }
  ```
  `CAPABILITY_AGENTS_AUTHORING = 17`, wire key `agents.authoring`, TypeScript method `getAgentOptions`.

- [ ] **Step 1: Edit the two proto files.** Each field and the capability get a comment with the meaning from the spec, Part 1. Run `buf format -w` in `contracts/`.
- [ ] **Step 2: Generate.** `moon run contracts:generate --force`. Check with `git status --short` that no generated file is deleted. If `error_details_pb.ts` is deleted, run the command again.
- [ ] **Step 3: Write the failing tests.** In `agents_grpc.rs`: `get_agent_options_maps_every_field`, `get_agent_options_is_forbidden_without_manage_agents` (PERMISSION_DENIED, reason `forbidden`), and `get_agent_options_refuses_a_bad_org_prn` (INVALID_ARGUMENT, reason `invalid-agent-field`, metadata `field` = `org_prn`). Add `agents.authoring` as the LAST entry of each expected capability list in `service_info.rs`, `ingress_http.rs:458-459` and `boot_pg.rs:672,746`, for each case with gRPC on. Add it to the two TypeScript vocabulary tests and to the test in `capability.rs`.
- [ ] **Step 4: Run.** `cargo nextest run -p paigasus-agent-host --test agents_grpc --test ingress_http` — Expected: FAIL (the trait method is missing, then the lists differ).
- [ ] **Step 5: Implement** `get_agent_options` in the order of the other RPCs: slot, authentication, `org_of`, `AgentAdmin`. `enabled` pushes `AgentsAuthoring` last, whenever gRPC is served. Update its doc comment, which says that `agents.memory` is last.
- [ ] **Step 6: Document.** README: the RPC, and the rule that a model too small for the default context policy is not an option. Runbooks: the capability.
- [ ] **Step 7: Run.** The command of Step 4, plus `cargo nextest run -p paigasus-proto`, `cargo nextest run -p paigasus-agent-host --test boot_pg`, `moon run contracts:fmt contracts:lint paigasus-discovery-ts:test paigasus-proto-ts:test`, and the Python tests of `paigasus-proto` — Expected: PASS. If a Moon project id is unknown, read it from `moon query projects`.
- [ ] **Step 8: Commit** `feat(contracts): add GetAgentOptions and the agents.authoring capability (SMA-1001)`

---

### Task 3: Shared console pieces

**Files:**
- Modify: `ts/packages/paigasus-console-core/src/authorize.ts` (`IAM_ACTIONS`)
- Modify: `ts/packages/paigasus-console-core/testing/fake-agents.ts`, `testing/dev-world.ts`
- Modify: `ts/packages/paigasus-sdk/src/agents.ts` (export the type `GetAgentOptionsResponse`)
- Modify: the action list of the IAM console e2e world, if its test reports the new name
- Test: `tests/unit/action-names.test.ts`, `tests/unit/dev-agents-world.test.ts`, and the present test of the fake agent host

**Interfaces:**
- Consumes: the generated messages (Task 2).
- Produces: `'ManageAgents'` in `IAM_ACTIONS`. `FakeAgentsHandlers.getAgentOptions`, `.createAgent` and `.createInbox`, each recorded in `registryCalls` with the method names `GetAgentOptions`, `CreateAgent` and `CreateInbox`. With no handler they answer `forbidden`, as the reads do.

- [ ] **Step 1: Write the failing tests.** `IAM_ACTIONS` contains `ManageAgents`. The fake records the three calls with their bearer and answers `forbidden` with no handler. `DEV_AGENTS_DESCRIPTOR.capabilities` ends with `agents.authoring`.
- [ ] **Step 2: Run.** `moon run paigasus-console-core-ts:test` — Expected: FAIL.
- [ ] **Step 3: Implement.** The comment on `ManageAgents` says that the agents console asks it at the organization, for **Create agent** and **Bind inbox**. The dev world serves two models, the three tools, one egress pattern and `gatewayOrgTaken: false`. Its create and bind add to the in-memory world, so the new agent and inbox show.
- [ ] **Step 4: Run** the command of Step 2 and `moon run paigasus-console-core-ts:typecheck iam-console-ts:typecheck` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): add the agent setup calls to the shared console test host (SMA-1001)`

---

### Task 4: `ChecklistPicker` flat mode and disabled items, `Popover` export

**Files:**
- Modify: `ts/packages/paigasus-ui/src/components/checklist-picker.tsx`, `src/components/popover.tsx` (the "INTERNAL" comment), `src/index.ts`
- Test: `ts/packages/paigasus-ui/tests/checklist-picker.test.tsx`, `tests/axe.test.tsx`

**Interfaces:**
- Produces: `ChecklistItem.disabled?: boolean`. `ChecklistPickerProps.flat?: boolean | undefined`. The exports `Popover`, `PopoverTrigger` and `PopoverContent` of `@paigasus/ui`.

- [ ] **Step 1: Write the failing tests.**

| Test | Assertions |
|---|---|
| `flat shows one list with no group and no "Select all"` | No text `Select all in`, no nested fieldset. The items keep the order of `items`. |
| `a disabled item cannot be toggled` | Its checkbox is disabled. A click does not call `onSelectedChange`. |
| `a disabled selected item still submits` | One hidden input has its value. |
| `Select all does not change a disabled item` | In the group mode, a disabled selected item stays selected, and a disabled unselected item stays unselected. |

- [ ] **Step 2: Run** `moon run paigasus-ui-ts:test` — Expected: FAIL.
- [ ] **Step 3: Implement.** With no `flat` and no `disabled`, the markup does not change. The "Select all" state counts only the items that are not disabled.
- [ ] **Step 4: Run** the command of Step 2 — Expected: PASS, with the old tests unchanged.
- [ ] **Step 5: Commit** `feat(ts): add a flat mode and disabled items to the checklist picker (SMA-1001)`

---

### Task 5: The role table of the IAM console

**Files:**
- Create: `ts/apps/iam-console/app/(console)/orgs/_members/role-table.ts`
- Modify: `ts/apps/iam-console/moon.yml` (the inputs of `test`: add `/rs/crates/libs/paigasus-iam-core/src/authz/roles.rs`)
- Test: create `ts/apps/iam-console/tests/unit/role-table.test.ts`

**Interfaces:**
- Consumes: `NodeLevel`, `LEVEL_ROLE_KEYS`, `roleLabel` of `./roles`.
- Produces (client-safe, no `server-only`):
  ```ts
  export const GRANTABLE_ROLES: Readonly<Record<NodeLevel, readonly string[]>>;
  /** Admin of the level, member of the level, then the others by label. Removes repeats. */
  export function orderRoles(roleKeys: readonly string[], level: NodeLevel): string[];
  ```

- [ ] **Step 1: Write the failing test.** Read `roles.rs` as text, as `action-names.test.ts` reads `action.rs`. Parse each `Role { key, scope_kinds }` of `system_roles()`. Handle `PLATFORM_ADMIN_KEY` and more than one scope kind.
  ```ts
  expect(roles.length).toBeGreaterThanOrEqual(13);
  for (const [level, kind] of [['organization', 'Organization'], ['team', 'Team'], ['project', 'Project']] as const)
    expect([...GRANTABLE_ROLES[level]].sort()).toEqual(roles.filter((r) => r.scopeKinds.includes(kind)).map((r) => r.key).sort());
  expect(orderRoles(['mcp_user', 'org_member', 'agent_admin', 'org_admin'], 'organization')).toEqual(['org_admin', 'org_member', 'agent_admin', 'mcp_user']);
  expect(orderRoles(['zz_new', 'agent_admin'], 'organization')).toEqual(['agent_admin', 'zz_new']);
  ```
  Also: each key of the table has its own label in `ROLE_LABELS` (`roleLabel(key) !== key`).
- [ ] **Step 2: Run** `pnpm -C ts/apps/iam-console exec vitest run tests/unit/role-table.test.ts` — Expected: FAIL, the module does not exist.
- [ ] **Step 3: Implement** the table with the values of the spec, Part 2, in the order of `orderRoles`.
- [ ] **Step 4: Prove the Moon input.** Run `moon run iam-console-ts:test` twice: the second run is a cache hit. Add a comment line to `roles.rs` and run it again: it is not a cache hit. Remove the comment line and check `git diff --stat`.
- [ ] **Step 5: Commit** `feat(ts): add the grantable roles of each node level to the IAM console (SMA-1001)`

---

### Task 6: The `editRoles` command and action

**Files:**
- Create: `ts/apps/iam-console/app/(console)/orgs/_members/edit-roles.ts`
- Modify: `.../_members/commands.ts` (export `resolveTarget`, `readGrants`, `checkLastAdmin` and `Target` for the new file), `.../orgs/actions.ts`
- Test: create `tests/integration/edit-roles.test.ts`. Modify `tests/unit/actions-structure.test.ts` and `tests/unit/actions-revalidate.test.ts`.

**Interfaces:**
- Consumes: `GRANTABLE_ROLES` (Task 5).
- Produces:
  ```ts
  export type EditRolesInput = { readonly principalPrn: string; readonly nodePrn: string; readonly base: readonly string[]; readonly selected: readonly string[] };
  export const editRolesForm: z.ZodType<EditRolesInput>; // each list: at most 64 entries of at most 64 characters
  export async function editRoles(deps: { readonly authz: Pick<IamClients['authz'], 'grantRole' | 'listRoleGrants' | 'revokeRole'> }, input: EditRolesInput): Promise<ActionResult>;
  export function rolesPartlyChanged(error: PaigasusError): boolean; // reads metadata.consolePartial === 'yes'
  export async function editRolesAction(previous: ActionState, form: FormData): Promise<ActionState>;
  ```
  `rolesPartlyChanged` goes into `roles.ts`, because the client dialog uses it. The action reads `form.getAll('base')` and `form.getAll('selected')`.

- [ ] **Step 1: Write the failing tests** with the fake IAM, as `members-commands.test.ts` does. Assert the exact order of the `grantRole` and `revokeRole` calls.

| Test | Input and answer | Assertions |
|---|---|---|
| adds and removes in one save | base `[org_member]`, selected `[agent_admin]` | grant `agent_admin`, then revoke the `org_member` grant |
| keeps a concurrent change | base `[org_member]`, selected `[org_member, agent_admin]`, held `[org_member, mcp_user]` | one grant, no revoke |
| skips a role that is already held | base `[]`, selected `[mcp_user]`, held `[mcp_user]` | no write, `ok: true` |
| revokes the admin role last | base `[org_admin, mcp_user, agent_admin]`, selected `[]`, another admin exists | the last revoke is `org_admin` |
| refuses the last admin | the member is the only `org_admin` | no write, rule `last-admin` |
| refuses a role of another level | selected has `team_admin` at an organization | no IAM call at all, invalid input |
| an unknown held role does not block | base and selected both have `future_role`, and selected adds `mcp_user` | one grant, no revoke of `future_role` |
| a held `agent_host` stays | in base and in selected, plus one other change | no revoke of `agent_host` |
| reports a partial save | the grant succeeds, the last revoke answers `LastAdmin` | `ok: false`, the reason of the error is unchanged, `rolesPartlyChanged(error)` is true |
| a first write that fails is not partial | the first grant answers `forbidden` | `rolesPartlyChanged(error)` is false |
| `not-found` on a revoke is a success | | `ok: true` |
| refuses a truncated read | the grant list hits the cap | rule `too-many-grants`, no write |

- [ ] **Step 2: Run** `pnpm -C ts/apps/iam-console exec vitest run tests/integration/edit-roles.test.ts` — Expected: FAIL.
- [ ] **Step 3: Implement** the seven steps of the spec, Part 2, "The command". The action revalidates after each command run, as `changeRoleAction` does. Keep `changeRole` for now: Task 7 removes it.
- [ ] **Step 4: Run** the command of Step 2 and the two unit files — Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): save a difference of roles with one IAM console action (SMA-1001)`

---

### Task 7: The Edit roles dialog and the role cell

**Files:**
- Create: `.../_members/edit-roles-dialog.tsx`, `.../_members/role-badges.tsx`
- Modify: `.../_members/member-row-actions.tsx`, `members-view.tsx`, `model.ts`, `roles.ts`
- Delete: `changeRole`, `changeRoleForm`, `changeRoleAction` and their tests
- Test: `tests/unit/member-row-actions.test.tsx`, `members-view.test.tsx`, `members-model.test.ts`, `actions-structure.test.ts`, `actions-revalidate.test.ts`, `tests/integration/members-load.test.ts`, `members-commands.test.ts`, `tests/e2e/members.spec.ts`. Create `tests/unit/role-badges.test.tsx`.

**Interfaces:**
- Consumes: `ChecklistPicker` with `flat` and `disabled`, `Popover*` (Task 4). `GRANTABLE_ROLES`, `orderRoles` (Task 5). `editRolesAction`, `rolesPartlyChanged` (Task 6).
- Produces: `RowAffordances = { editRoles: boolean; adminLocked: boolean; hostRoleLocked: boolean; remove: boolean; removeBlocked: boolean; ownRow: boolean }`. `RoleBadges({ roleKeys, level })`. `MemberRowActions` takes `editRoles: FormAction` in place of `changeRole`.

- [ ] **Step 1: Write the failing model tests.** `editRoles` keeps the present rule: `rolesKnown && canGrant && canRevoke`. `adminLocked` is true for the last admin. `hostRoleLocked` is `!isPlatformAdmin`.
- [ ] **Step 2: Write the failing component tests.**

| Test | Assertions |
|---|---|
| 0, 1, 2, 3 and 4 roles | "No role"; one badge; two badges; two badges and `+1`; two badges and `+2` |
| the `+2` control | It is a button. Its accessible name has the two other labels. A click or Enter shows them. |
| the dialog starts with the held roles | The checked boxes equal the held roles. `base` has one hidden input for each held role. |
| a search that hides a selected role | After the search text `gate`, a submit still posts each selected role. |
| the last admin | The menu item is enabled. The Admin checkbox is checked and disabled, with the text of `MEMBERS_COPY.lastAdmin`. |
| `agent_host` for a caller who is not a platform admin | Disabled, with "Only a platform admin can change this role." A held one still posts in `base` and `selected`. |
| an unknown held role | Checked and disabled. It posts in both lists. |
| no role selected | With a membership: "The member keeps the membership but has no access from this node." With no membership: "This row disappears from the list." |
| own row, the admin role removed | "You will lose your admin rights on this organization." with the word of the level. It does not show while Admin stays selected. |
| a partial error | "Some roles were changed." shows together with the present error text. |

- [ ] **Step 3: Run** `pnpm -C ts/apps/iam-console exec vitest run tests/unit` — Expected: FAIL.
- [ ] **Step 4: Implement.** The menu item and the title are "Edit roles". The picker label is "Roles", its search label is "Search roles", and the button is "Save roles". Keep the selection in React state, so it stays after an error. Remove all `changeRole` names. `git grep -in 'changeRole\|change role' ts/apps/iam-console -- ':!*CHANGELOG.md'` gives no line.
- [ ] **Step 5: Extend the e2e test.** After the add in `members.spec.ts`, open **Edit roles** for `E2E User`, search `agent`, select Agent admin and save. One `grantRole` with `roleKey: 'agent_admin'` and `scopePrn: ORG_PRN` goes out. Open the dialog again, clear Agent admin and save: one `revokeRole` goes out. Make the fake world stateful for this if it is not.
- [ ] **Step 6: Run** `moon run iam-console-ts:test iam-console-ts:typecheck iam-console-ts:test-e2e` — Expected: PASS.
- [ ] **Step 7: Commit** `feat(ts): replace change role with edit roles in the IAM console (SMA-1001)`

---

### Task 8: Create agent

**Files:**
- Create: `ts/apps/agents-console/lib/result-unknown.ts` (move `resultUnknown` with its comment, and update its imports)
- Create: `app/(console)/orgs/[org]/agents/{actions.ts,setup-state.ts,create-command.ts,new/page.tsx,new/load.ts}`
- Create: `app/_components/{create-agent-form.tsx,setup-copy.ts}`
- Modify: `lib/agents.ts`, `lib/console.ts`, `lib/capabilities.ts`, `lib/nav.ts`, `app/(console)/orgs/[org]/{page.tsx,load.ts}`
- Test: create `tests/integration/create-agent.test.ts` and `tests/unit/create-agent-form.test.tsx`. Modify `tests/integration/capabilities.test.ts`, `tests/unit/actions-structure.test.ts`, `tests/unit/agent-host-calls.test.ts`, and the present integration test of the organization page.

**Interfaces:**
- Consumes: `getAgentOptions`, `createAgent` and the fakes (Tasks 2, 3).
- Produces:
  ```ts
  // lib/agents.ts: AgentsMethod gets 'GetAgentOptions' | 'CreateAgent' | 'CreateInbox'; the ready value gets `agent: AgentServiceClient`
  // lib/console.ts: also exports mayI, currentPrincipal, iamClientsForAction
  // lib/capabilities.ts: AUTHORING_CAPABILITY = 'agents.authoring'; AgentsCapabilities.authoring: boolean
  // lib/nav.ts
  export const agentPath = (orgId: string, agentId: string): string;
  export const newAgentPath = (orgId: string): string; // `${orgPath(orgId)}/agents/new`
  // setup-state.ts, client-safe
  export type CreateAgentInput = { orgId: string; name: string; model: string; instructions: string; tools: string[]; egressText: string };
  export type AgentField = 'name' | 'model' | 'instructions' | 'tools' | 'egressDomains';
  export type SetupFailure = { kind: 'failure'; failure: 'name-taken' | 'options-changed' | 'gateway-org-taken' | 'inbox-exists' | 'agent-archived' | 'forbidden' | 'unknown' | 'other'; presentation: Presentation; correlationId: string | null };
  export type CreateAgentResult = { kind: 'created'; agentId: string } | { kind: 'invalid'; field: AgentField | null } | { kind: 'relogin' } | SetupFailure;
  // create-command.ts
  export async function createAgent(deps: { agent: Pick<AgentServiceClient, 'createAgent'> }, input: unknown): Promise<CreateAgentResult>;
  // actions.ts
  export async function createAgentAction(input: CreateAgentInput): Promise<CreateAgentResult>;
  ```

- [ ] **Step 1: Write the failing command tests.**

| Case | Assertions |
|---|---|
| a valid input | The request has the PRN of the organization, the trimmed name, and `egressDomains.domains` from the lines. `context` is absent. The result has the agent id. |
| no egress text | `egressDomains` is absent. |
| egress text `" a.example.com\r\n\nb.example.com\na.example.com "` | `['a.example.com', 'b.example.com']` |
| instructions `"line 1\nline 2"` | The request holds exactly this text, with LF only. |
| a name with 64 emoji; with 65 | sent; `invalid` with `name`, and no call |
| a name with a control character, or only spaces | `invalid` with `name`, and no call |
| instructions with 16384 two-byte characters; one more | sent; `invalid` with `instructions`, and no call |
| 65 different domains | `invalid` with `egressDomains`, and no call |
| input that is not the expected shape | `invalid` with `null`, and no call |
| each host reason of the create table of the spec | the mapped `failure`, or `invalid` with the field from `metadata.field` (`egress_domains` gives `egressDomains`) |
| `invalid-agent-field` with a field that the form does not have | `failure: 'other'` |
| `store-unavailable`, and a transport error | `failure: 'unknown'` |
| no session, through the action | `relogin`, and no call |

- [ ] **Step 2: Write the failing page and form tests.**

| Case | Assertions |
|---|---|
| the link on the organization page | It shows with `agents.authoring` and `ManageAgents`. It is hidden without either one. |
| the options answer | The select has the models. The checkboxes have the tools, and none is checked. |
| no egress limit | No egress field. With a limit, the text lists the patterns. |
| no model | "No model is available for this organization. The agent host uses only the Anthropic models of one organization in IAM." and no form |
| `gatewayOrgTaken` | "Another organization already uses the models of this host." and no form |
| `forbidden` | the 403 page |
| no capability, and an `Unimplemented` answer | the `AgentsUnavailable` text |
| an error result, and `relogin` | The message shows, and all typed values stay. |
| two fast clicks on Create agent | One action call. The button is disabled while it runs. |
| success | `router.push` gets the path of the agent page **without** the `/agents` base path. |

- [ ] **Step 3: Run** `pnpm -C ts/apps/agents-console exec vitest run` — Expected: the new tests FAIL.
- [ ] **Step 4: Implement.** The form calls the action with one plain argument from controlled inputs, in a transition. It is not a `<form action>`. The page passes the action as a prop, as the other pages do. Set `useRouter` from `next/navigation`: it adds the base path itself. `setup-copy.ts` holds the texts of the two tables of the spec. For `unknown`: "The agent may exist. Check the list before you try again." with a link to the organization page. Do not call `GetAgentOptions` on the organization page.
- [ ] **Step 5: Update the hand-written lists.** `EXPECTED` gets `'(console)/orgs/[org]/agents/actions.ts': ['createAgentAction']`. `HOST_METHODS` gets `getAgentOptions`, `createAgent` and `createInbox`.
- [ ] **Step 6: Run** `moon run agents-console-ts:test agents-console-ts:typecheck` — Expected: PASS.
- [ ] **Step 7: Commit** `feat(ts): create an agent in the agents console (SMA-1001)`

---

### Task 9: Bind inbox

**Files:**
- Create: `app/(console)/orgs/[org]/agents/bind-commands.ts`, `app/_components/bind-inbox.tsx`
- Modify: `agents/actions.ts`, `agents/setup-state.ts`, `app/_components/setup-copy.ts`, `agents/[agent]/{page.tsx,load.ts}`
- Test: create `tests/integration/bind-inbox.test.ts` and `tests/unit/bind-inbox.test.tsx`. Modify `actions-structure.test.ts` and the present integration test of the agent page.

**Interfaces:**
- Consumes: `SetupFailure`, `agentClientsForAction().agent`, `currentPrincipal`, `iamClientsForAction` (Task 8).
- Produces:
  ```ts
  export type BindTarget = { kind: 'me' } | { kind: 'service-account'; prn: string };
  export type BindInboxInput = { agentPrn: string; target: BindTarget };
  export type BindInboxResult = { kind: 'bound'; inboxId: string } | { kind: 'invalid' } | { kind: 'relogin' } | SetupFailure;
  export type ServiceAccountChoices = { kind: 'ok'; accounts: { prn: string; name: string }[]; truncated: boolean } | { kind: 'forbidden' } | { kind: 'relogin' } | { kind: 'unavailable' };
  export async function bindInboxAction(input: BindInboxInput): Promise<BindInboxResult>;
  export async function listBindableServiceAccountsAction(orgId: string): Promise<ServiceAccountChoices>;
  ```

- [ ] **Step 1: Write the failing command tests.**

| Case | Assertions |
|---|---|
| target `me` | `CreateInbox` gets the PRN of `whoAmI`. |
| target `me`, `whoAmI` fails or names no principal | `failure: 'other'`, and no `CreateInbox` |
| no session | `relogin`, and no call to IAM or to the host |
| a service account PRN with spaces around it | The request has the canonical PRN. |
| text that is not a principal PRN | `invalid`, and no call |
| each host reason of the bind table of the spec | the mapped `failure` |
| a lost answer | `failure: 'unknown'` |
| the list: 3 pages, disabled accounts between active ones | Only active accounts, each page read once |
| the list: 201 active accounts | 200 accounts and `truncated: true` |
| the list: more than 1000 rows | The read stops at 1000 rows, with `truncated: true`. |
| the list: `forbidden`; another error | `forbidden`; `unavailable` |

- [ ] **Step 2: Write the failing dialog tests.**

| Case | Assertions |
|---|---|
| the button | It shows with `agents.registry` and `ManageAgents`, also without `agents.authoring`. It is hidden for an archived agent and without `ManageAgents`. |
| the render of the agent page | No `ListServiceAccounts` call |
| a `forbidden` list | Only "Me", and "To bind a service account, you also need the role Org admin." |
| an `unavailable` list | "Me" and the PRN field stay. |
| Continue | The second step names the principal and shows "You cannot remove or move this inbox later. Only archiving the agent stops it." No bind call yet. |
| two fast clicks on Bind inbox | One action call |
| success, in this order | The dialog closes. A message with a link to `inboxPath(orgId, inboxId)` shows. The focus is on the message. Then `router.refresh()` runs one time. |
| an error | The dialog stays open with the text and the choice. |

- [ ] **Step 3: Run** `pnpm -C ts/apps/agents-console exec vitest run` — Expected: the new tests FAIL.
- [ ] **Step 4: Implement.** `bindInboxAction` calls `agentClientsForAction()` first, and `currentPrincipal()` only when the result is `ready`. The text for `forbidden` depends on the target. The dialog calls the list action when it opens. Stop the focus return of the dialog to its button after a success, so that the message keeps the focus.
- [ ] **Step 5: Update `EXPECTED`** to `['bindInboxAction', 'createAgentAction', 'listBindableServiceAccountsAction']`.
- [ ] **Step 6: Run** `moon run agents-console-ts:test agents-console-ts:typecheck` — Expected: PASS.
- [ ] **Step 7: Commit** `feat(ts): bind an inbox in the agents console (SMA-1001)`

---

### Task 10: Agents console end-to-end and leak tests, documents

**Files:**
- Create: `ts/apps/agents-console/tests/e2e/agent-setup.spec.ts`
- Modify: `tests/e2e/support/world.ts`, `tests/e2e/token-leak.spec.ts`, `tests/e2e/no-store.spec.ts` (its list of paths), `ts/apps/agents-console/README.md`, `ts/apps/iam-console/README.md` if it names **Change role**

**Interfaces:**
- Consumes: Tasks 8 and 9.
- Produces: a stateful world. `AGENTS_DESCRIPTOR` has `agents.authoring`. `createAgent` and `createInbox` change the lists. `iamHandlers()` has `serviceAccounts.listServiceAccounts` and an `authz.isAuthorized` answer.

- [ ] **Step 1: Write the e2e test.** Create an agent from the link on the organization page and arrive on its page. Bind "Me", and see the message with the link. Bind the service account `build-bot`, and see two inboxes. The recorded `CreateAgent` and `CreateInbox` requests have the expected fields.
- [ ] **Step 2: Extend the leak test.** Add the create page to the client navigation and to the document list. Run the create, list and bind actions in the walk. Raise the minimum of Server Action answers from 3 to 6. Add the create page to the Flight check.
- [ ] **Step 3: Prove that the leak test sees the new pages.** Put the needle of the positive control into a model name of the fake options for one run. The scan must fail. Remove it.
- [ ] **Step 4: Run** `moon run agents-console-ts:test-e2e` — Expected: PASS. The hydration, focus and network specs also pass.
- [ ] **Step 5: Document** the two features, the needed roles, and the limit that a team or project service account needs its PRN.
- [ ] **Step 6: Commit** `test(ts): cover the agent setup end to end in the agents console (SMA-1001)`

---

### Task 11: The full gate graph

- [ ] **Step 1:** Fetch `origin/main`. If the branch is behind, merge it with the subject `chore(repo): merge main into the agent setup branch (SMA-1001)`.
- [ ] **Step 2:** Run the `moon ci` command between the `ci-targets` markers of the root `CLAUDE.md`. Re-run the gates that need another bash, as that file says. Fix each real failure in the task that owns it.
- [ ] **Step 3:** Run the codegen drift check: `moon run contracts:generate --force && git diff --exit-code`.
- [ ] **Step 4:** Lint the commit range: `pnpm -C ts exec commitlint --from origin/main --to HEAD`.
- [ ] **Step 5:** Start the console dev stack and look at the four screens in light and dark mode: the member list, **Edit roles**, **Create agent**, **Bind inbox**. Record a screenshot of each one for the PR.
