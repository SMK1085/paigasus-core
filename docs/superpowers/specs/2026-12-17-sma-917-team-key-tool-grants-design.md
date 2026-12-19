# SMA-917: Tool grants per team, project and key

- **Linear:** SMA-917 (umbrella ADR-0027). Follow-up of SMA-756 (option B).
- **Status:** Approved by Sven on 2026-12-17 (Gate 1), after the adversarial challenge (§9).
- **Workspaces:** `contracts/`, `rs/` (IAM, iam-core), `ts/` (iam-console, gateway-console,
  console-core, sdk, ui).

## 1. Intent

Today a tool policy exists per org only. SMA-756 lets a tenant narrow tool access to a team or a
key with Cedar `when` clauses over `context.request.scope` and `context.request.key`. The tenant
must write those rules by hand, and no screen shows what a team or a key can call.

This change lets an admin select the tools that a team, a project or an API key can call, with no
Cedar. IAM stores each selection as an allow-list, a **tool grant**. IAM generates Cedar `forbid`
rules from the grants. The gateway enforces them through the `InvokeTool` decision that it
already makes. The gateway code does not change.

## 2. Goals, non-goals, anti-goals

**Goals**

- G1. IAM stores a tool grant per team, per project and per API key.
- G2. A lower level can only remove tools. A save that adds a tool which the level above does not
  allow is rejected.
- G3. IAM generates Cedar `forbid` rules from the grants. The gateway gets them through
  `GetCompiledToolPolicies`, with no gateway code change.
- G4. Admins of a level can restrict the levels below it (delegated administration).
- G5. `iam-console` shows and edits the grants of a team and of a project. `gateway-console` shows
  and edits the grant of a key. Each screen shows the effective tools and why a tool is blocked.

**Non-goals**

- Grants for MCP resources and prompts (SMA-918).
- Grants that permit a tool which the org's tenant policies forbid. A grant only removes.
- Per-user grants. A human OIDC login always has the org PRN as its scope, so grants apply to
  API-key traffic only (§5.5). The console says so (§5.9).
- Runs of the agent host. The agent host calls the gateway with its own key, so the grant of the
  key that started a run does not bind the run's tool calls.
- Argument-level conditions in a grant (for example "only repository X"). Tenants still write
  Cedar for that.
- REST routes for grants. Grants are gRPC and console only in this change.
- Any gateway code change.

**Anti-goals** (a failure even if it works)

- A key can escape a team or project restriction, for example because it is scoped to a project
  of the team, or because two saves ran at the same time.
- A grant edit makes a policy editor's next save fail with a version conflict.
- A team or project admin can loosen a restriction that an admin of a higher level set on their
  own node. (§5.4 states what this rule does and does not cover.)
- A grant save takes down the tool policies of the whole org (an answer that is too large, or a
  set that does not compile).

## 3. Constraints

- The gateway code does not change. It reads one compiled tenant set from
  `GetCompiledToolPolicies`, combines it with the floor, and evaluates Cedar
  (`paigasus-kernel/src/tool_policy/compile.rs:178-245`).
- The gateway's cache token is built from `set.version`, the mode, the fail mode, the webhooks,
  the judge flag and the MCP servers (`paigasus-gateway/src/adapters/policy_source/iam.rs:160-172`).
  An unchanged token keeps the stored compiled set (`cache.rs:660-687`). The gateway rejects a set
  with `version > 0` whose `org_id` is not the org (`iam.rs:133`).
- `context.request.scope` is matched as an exact string. A key's scope is the PRN of its org,
  team or project (`api_key.scope_*_id`, `ck_api_key_scope`), as written by
  `api_key.scope.canonical()` (`application/authenticate_api_key.rs:220`). There is no hierarchy
  in Cedar (SMA-756 spec §5.6).
- Every catalog tool is `Pgs::Gateway::Action::"<name_key>"` in the group `InvokeTool`. A tool
  that is not in the catalog has the group `Unregistered`. A rule that names an action missing
  from the catalog fails strict validation.
- The hierarchy is org → team → project. A project cannot move to another team (no move RPC).
  `CreateProject` is the only way a project joins a team (`pg_projects.rs`).
- A key's scope cannot change after issue. There is no update RPC for an API key: only
  `IssueApiKey`, `RevokeApiKey`, `ListApiKeys` and `IntrospectApiKey`. A revoked key cannot be
  re-activated.
- The tonic decode limit is 4 MiB. The tenant compile result alone may be up to
  `max_result_bytes` (3 MiB by default).
- Adding IAM actions changes the starter policy. This needs a `STARTER_POLICY_REVISION` bump
  (now 13) and a new `EXPECTED_STARTER_CONTENT_HASH`.
- Mode `off` skips the tenant set. Mode `log_only` only logs tenant decisions. Without a live
  tenant set the mode is always `off` (`application/tool_policies/fetch.rs`).
- `ReadToolCatalog` is in `org_admin` and `org_member` only, not in `team_admin` or
  `project_admin` (`authz/roles.rs`).

## 4. Approaches

Three ways to deliver the generated rules were considered. **A was chosen.**

- **A. A separate grants set, merged when the gateway reads (chosen).** New tables store the
  grants and the generated Cedar with its own versions. `GetCompiledToolPolicies` returns the
  tenant rules and the grant rules as one set. The tenant's Dogwood text, held versions and
  `expected_version` do not change, so grant edits and policy edits cannot conflict. The cost: the
  IAM read path merges two artifacts, and the served version must encode both.
- **B. Write the rules into the compiled tenant set.** Each grant save writes a new tenant set
  version. This reuses the most code, but every grant edit moves the version that a policy editor
  holds, so their next save fails. It also mixes grant edits with held versions. Rejected by
  anti-goal 2.
- **C. One rule per key.** IAM computes each key's full chain and writes one rule per key. Every
  key issue and every team edit regenerates many rules, and a key issued before the regeneration
  has no restriction. Rejected by anti-goal 1.

Decisions made in the conversation:

- **Levels:** team, project and key (not team and key only).
- **Narrowing:** grants are stored as written, and the effective set is the intersection. When an
  admin removes a tool from a team, a project grant that lists the tool keeps it, but it is
  blocked. If the team adds the tool back, the project gets it again. There are no cascade
  writes.
- **Delegation:** admins of the level above a subject edit its grant (§5.4).
- **Console:** next to the item: a "Tools" tab on team and project pages in `iam-console`, a
  "Tools" panel on each key in `gateway-console`.
- **New catalog tools:** blocked by every existing grant until an admin selects them.

## 5. Design

### 5.1 Model

A **tool grant** belongs to one **subject**: a team, a project or an API key. It holds a set of
tool names (catalog `name_key`s, MCP tools included, for example `github.create_issue`). The set
can be empty, which blocks every tool.

- **No grant row means inherit.** The subject gets every tool that its parent allows. The org
  level allows the whole catalog, as limited by the org's own tenant policies.
- **The chain of a key** is: the key's own grant, then the grant of its scope node, then the
  grants of that node's ancestors. A project-scoped key has the chain key → project → team. A
  team-scoped key has key → team. An org-scoped key has key only.
- **Effective tools** of a subject = the intersection of the grants in its chain, limited to the
  current catalog. A missing grant is "all tools". One domain function in `paigasus-iam-core`
  computes this. The generator, the validator and `GetToolGrant` all use it.
- **Unregistered tools.** When at least one grant applies to a request, a tool that is not in the
  catalog is blocked. An allow-list cannot allow an unknown tool.
- **New catalog tools are blocked.** A tool added to the catalog after a grant was saved is not in
  that grant, so the grant blocks it until an admin selects it (an allow-list fails closed; no
  "also allow new tools" switch). The console marks such a tool as "new, not selected" (§5.9).

### 5.2 Storage (IAM)

A new migration adds new tables only. It does not change the `tool_policy_*` tables or their
CHECK constraints, so an older IAM binary never reads a row it does not know (§5.11).

- `tool_grant`: PK (`org_id`, `subject_kind`, `subject_id`). `subject_kind` is `team`, `project`
  or `key`. Also `revision`, `set_by` (principal), `set_at_level` (`org`, `team` or `project`:
  the level whose admin saved it), `updated_at`.
- `tool_grant_entry`: PK (`org_id`, `subject_kind`, `subject_id`, `name_key`), FK to `tool_grant`
  with `ON DELETE CASCADE`.
- `tool_grant_state`: one row per org: `org_id` PK, `live_version`, `next_revision` (a per-org
  counter), `generator_revision`, `catalog_revision`. This row is the lock (§5.7).
- `tool_grant_set_version`: (`org_id`, `version`) PK, `cedar` TEXT (the generated rules),
  `bytes`, `origin` (`grant_change`, `catalog_change`, `tenancy_change`, `regenerate`),
  `created_at`, `created_by`. A new version goes live directly. There are no held versions.

**Revision.** `tool_grant.revision` takes its value from `tool_grant_state.next_revision`, which
only grows. A delete followed by a re-create therefore never reuses a revision, so a stale client
cannot overwrite a newer grant (no ABA).

The builder may change names and indexes if the semantics stay.

### 5.3 Validation on save (G2)

A save of the grant of subject S compares the new names with the stored names. Let **added** be
the names in the new set that are not in the stored set. For a new grant, the stored set is S's
parent effective set, so "added" is empty when the admin only removes.

The save is rejected (a `WriteResult::Rejected`, as tool policy saves are today) when:

- an added name is not in the catalog (`tool-grant-unknown-tool`);
- an added name is not in the effective tools of S's parent chain
  (`tool-grant-exceeds-parent`). The rejection lists the names;
- the subject is a revoked key, or a key, team or project that does not exist or is in another
  org (`tool-grant-subject-invalid`);
- the subject is a team or project that is itself archived, and its parent is live
  (`tool-grant-subject-archived`). A key whose scope node is archived gets `PermissionDenied`.
  A subject whose parent is archived gets `PermissionDenied` too. The audited check at the parent
  runs first, and `forbid-archived-writes` denies there (§5.4). Archived is the effective status;
- the number of names exceeds the configured `limits.max_tools`;
- the generated set would exceed the size budget (§5.6, `tool-grant-set-too-large`).

A revision mismatch is not a `WriteResult::Rejected`. IAM answers it as gRPC `ABORTED` with the
reason `tool-policy-version-conflict` (`TenancyError::ToolPolicyVersionConflict`). The SDK maps
`ABORTED` to the `conflict` presentation. A client must not look for it in the list of rejections.

Names that were stored before and are now blocked above or no longer in the catalog do not cause
a rejection. A save that only removes names is never rejected by the first two rules. A save at a
higher level never fails because of a lower grant.

### 5.4 Authorization (G4)

Two new IAM actions: `ManageToolGrants` (a write) and `ReadToolGrants` (a read).

**A grant is edited by the admins of the level above the subject.** The action is checked at the
PRN of the subject's parent:

| Subject | Checked at | Who can edit, with starter roles |
|---|---|---|
| team | the org PRN | `org_admin` |
| project | the team PRN | `org_admin`, `team_admin` of that team |
| key | the key's scope PRN | admins of the key's org, team or project |

Reason: if a team admin could edit their own team's grant, they could delete the restriction an
org admin set on them. With this rule, only an org admin restricts a team.

**What this rule does not cover.** A `team_admin` can edit the grant of a project in the team,
also when an org admin saved it. A project admin can edit the grant of a key in the project,
also when a team or org admin saved it. The grant of the parent still binds in both cases, so the
lower admin can never exceed the parent. Each grant stores and shows `set_by` and
`set_at_level`, so the change is visible. Decided at Gate 1 (§9, Q1): this stays as it is. A
grant saved at a higher level is not locked to that level.

`ReadToolGrants` is checked at the subject's own PRN (the key's scope PRN for a key), so a team
admin can see the team's own grant.

The one audited check always runs at the parent PRN. Unaudited probes at the org, the team and
the project find only `set_at_level` (the first allow). So an operator `forbid` on
`ManageToolGrants` at the parent applies to an org admin too.

The `forbid-archived-writes` rule tests the checked resource, which is the parent. So it does not
cover the subject itself. The application checks the subject (§5.3, `tool-grant-subject-archived`).

Starter roles: `org_admin`, `team_admin` and `project_admin` get both actions. `org_member` gets
neither. `ReadToolCatalog` does not change (§5.8). This bumps `STARTER_POLICY_REVISION` to 14 and
the pinned content hash.

### 5.5 Generated Cedar

IAM generates the rules in a pure generator in `paigasus-iam-core`, with its own
`TOOL_GRANT_GENERATOR_REVISION`. The generator does not use the Dogwood compiler.

```cedar
@id("grant/team/<uuid>")
forbid (principal, action, resource)
when   { ["<team PRN>", "<project PRN 1>", "<project PRN 2>"].contains(context.request.scope) }
unless { action in [Pgs::Gateway::Action::"github.create_issue", Pgs::Gateway::Action::"web.search"] };

@id("grant/project/<uuid>")
forbid (principal, action, resource)
when   { context.request.scope == "<project PRN>" }
unless { action in [ ... ] };

@id("grant/keys/<n>")
forbid (principal, action, resource)
when   { ["<key id 1>", "<key id 2>"].contains(context.request.key) }
unless { action in [ ... ] };
```

- **Team rule.** It lists the team PRN and the PRNs of all its projects, archived projects
  included, because the scope check is an exact match. A project-scoped key is then bound by its
  team.
- **Key rules are grouped.** Keys with the same effective emitted name list share one rule. The
  `@id` is `grant/keys/<n>` with a stable `<n>` (for example a hash of the name list). This keeps
  the text small (§5.6).
- **Grants of revoked keys are skipped.** The generator reads the key status. A revoke does not
  regenerate; the rule of a revoked key is harmless and goes at the next regeneration.
- **Only names in the current catalog are emitted.** A stored name that is no longer in the
  catalog stays in `tool_grant_entry`, but the generator leaves it out. If the tool comes back to
  the catalog, the grant allows it again. This matches "stored as written" (§4).
- **Empty list.** When the emitted list is empty (an empty grant, or every stored name left the
  catalog), the rule has no `unless` clause, so it blocks every tool. `action in []` is never
  emitted.
- **Strings.** Every PRN and key id comes from the same functions that introspection uses
  (`api_key.scope.canonical()` and the key id form of `IntrospectApiKey`). Every string literal is
  escaped for Cedar, even though today's inputs need no escape.
- The forbid rules intersect by themselves: Cedar denies when any applicable forbid matches.
- Because the rules match only `scope` and `key`, a human OIDC request (scope = org PRN,
  key = "") never matches a grant rule. The rules read only `context.request`, so they stay in the
  optimistic set, and `tools/list` hides blocked tools.
- **The `grant/` id prefix is reserved.** A tenant policy save with an `@id` that starts with
  `grant/` is rejected (`tool-policy-id-invalid`). The migration checks the live tenant sets and
  fails with a clear message if one already uses the prefix.
- **First task of the plan: a strict-validation probe.** It runs the empty, one-name and
  full-catalog cases, the team rule and the grouped key rule through `check_compiled` and the
  kernel compile with the tool schema (revision 3). Fallback forms if a form fails:
  `action == A || action == B` and `scope == P1 || scope == P2`.

### 5.6 Delivery to the gateway (G3)

**Merge.** `GetCompiledToolPolicies` returns one `CompiledToolPolicySet`. When the org has a live
tenant set, `cedar_policies` is the tenant's compiled rules followed by the live grants rules.
When the org has no live tenant set, the answer is unchanged: `version` 0, an empty `org_id`,
no rules. Grants are not served then. The mode is always `off` without a live tenant set, so no
enforcement is lost.

**Served version.** `version` itself must change on every change of either part, because the
gateway token reads only `set.version`. A new field does not work. The served version is:

```
served = (tenant_version << 32) | grants_version
```

- Both parts must stay below 2^32. IAM refuses to write a version at or above that limit and logs
  an error. (Today's versions are far below it.)
- `served` grows when either part grows, so it is injective and the token changes.
- With no grants, `grants_version` is 0. At rollout every org's served version changes once, so
  each gateway recompiles each org once. This is a one-time cost.
- `GetCompiledToolPoliciesRequest.version = Some(v)` decodes `v` into the two parts and returns
  that pair. A `v` with a grants part that does not exist gives `tool-policy-version-not-found`.
- The proto comment on `GetCompiledToolPoliciesResponse` is updated to describe the encoding.
- The decision log does not record a policy version (`DecisionRecord`, `ToolDecisionEvent`). A
  grant decision shows the rule id `grant/...` with the origin `tenant`. The tenant guide explains
  these ids.

**Event.** A new grants version publishes `iam.policy.tool_set.published` with `version` set to
the new served version. The gateway handles it as today (`invalidate_all`). No new subject is
added, so `ops/nats/permissions.md` does not change.

**Size budget.** The merged answer must stay below the 4 MiB decode limit. The budget for the
generated text is `limits.max_grant_bytes` (default 512 KiB). The tenant result limit
(`max_result_bytes`, default 3 MiB) plus this budget plus a margin must stay below 4 MiB;
`validate` checks this at start-up. A grant save over the budget is rejected
(`tool-grant-set-too-large`). A non-grant trigger over the budget (`CreateProject`, a catalog
write) fails with an error, and nothing is written. Keeping the old grants version would leave a
new project unbound, which anti-goal 1 forbids.

**Performance budget.** The gateway evaluates every rule on each decision, and once per catalog
tool on `tools/list`. A case in `paigasus-gateway/tests/perf.rs` measures a full catalog (500
tools) with 200 grant rules. The plan records the result and sets `max_grant_bytes` so that the
worst case stays within the existing perf limits.

**Mode.** Mode `off` skips the tenant set, so it skips grants too. `log_only` only logs a grant
denial. Under fail-open with `max_stale`, grants stop together with the tenant set. The tenant
guide documents this and the propagation delay.

### 5.7 Regeneration triggers and locking

**Locking rule.** Every path that writes a grants version first locks the org's
`tool_grant_state` row (`SELECT … FOR UPDATE`, like `lock_state_in` in `pg_tool_policies.rs`).
Only after the lock does it read grant rows, projects, keys and the catalog. Under READ COMMITTED,
a read after the lock sees the commit of the previous holder. If the row does not exist, the path
inserts it with `ON CONFLICT DO NOTHING` and then locks it.

**Lock order.** A catalog write locks the tenant `tool_policy_state` row first, then the
`tool_grant_state` row. No path takes them in the other order.

**Triggers.** Each trigger regenerates in the same transaction as its cause:

| Cause | What happens |
|---|---|
| `PutToolGrant`, `DeleteToolGrant` | the rules change |
| `CreateProject` | it takes the grants lock **without a condition**, then checks whether the team has a grant, and regenerates if so. So a concurrent team grant save cannot miss the new project |
| any catalog write (put, delete, import) | the emitted names change (§5.5) |
| a `TOOL_GRANT_GENERATOR_REVISION` change | a start-up sweep regenerates every org's grants set, like `recompile.rs` does for tenant sets, but the result goes live directly |

A regeneration that produces byte-identical Cedar writes no version and publishes no event. A
generation or validation failure rejects a grant save, and fails `CreateProject` or the catalog
write with an error. The cause is then not committed.

**Wiring.** `ProjectService` does not depend on tool policies today. A port in
`paigasus-iam-core`, for example `ToolGrantsHook::on_project_created(tx, org, team)`, is injected
into `ProjectServiceDeps` and implemented in the grants module. The catalog path calls the grants
module directly, because both are in the tool policy service. No outbox consumer is used: it is
asynchronous, and a key could be used before the regeneration.

### 5.8 API (contracts)

New RPCs on `ToolPolicyService`:

- `GetToolGrant(subject)` → the stored names (each with a state: effective, blocked above with the
  level, or not in the catalog), the revision, `set_by`, `set_at_level`, and the **parent's
  effective names**, each with a flag "new, not selected". It does not return the whole catalog,
  so `ReadToolCatalog` is not needed. For a team subject the parent is the org. The answer then
  holds the catalog names. The list reflects the parent grant chain and the catalog. A tenant
  policy can still deny a listed tool.
- `PutToolGrant(subject, names, expected_revision)` → `WriteResult` with the rejection codes of
  §5.3. A revision mismatch is gRPC `ABORTED` with the reason `tool-policy-version-conflict`.
- `DeleteToolGrant(subject, expected_revision)` → the subject inherits again.

A subject is a PRN for a team or project, or a key id. The builder settles the exact message
shapes and runs `buf breaking`.

**"New, not selected".** A name is new for a grant when the catalog revision at which the name
first entered the catalog is later than the catalog revision at the grant's last save. The
catalog stores the first-seen revision per name; `updated_at` is not used, because it changes
when a tool is replaced.

### 5.9 Console (G5)

- `@paigasus/sdk/iam` exports `ToolPolicyService`, and `IamClients` gets a `toolPolicies`
  client.
- `paigasus-ui` gets a checklist picker: a searchable list of tools with a checkbox each, grouped
  by namespace (so an MCP server's tools group together). There is no such component today.
- `iam-console`: a "Tools" tab on `orgs/[org]/teams/[team]` and on the project page. It shows the
  parent's effective tools with a checkbox each, the stored names that are blocked above (with the
  level) or not in the catalog, "new, not selected" marks, and `set_by` / `set_at_level`. A
  "Restrict tools" action creates a grant; "Inherit all" deletes it. The tab is hidden without
  `ReadToolGrants`, and read-only without `ManageToolGrants` at the parent.
- `gateway-console`: a "Tools" panel per key in the service-accounts block, with the same picker.
- Both screens say that grants limit API keys only, not people who sign in.
- When the org's mode is `off` or `log_only`, or the org has no live tenant set, both screens
  show a notice that grants are not enforced.
- The "read-only without `ManageToolGrants` at the parent" check needs a capability check at a
  PRN other than the page's own. If `mayI()` cannot do this today, the plan adds a helper.
- Patterns follow the existing blocks (`load.ts`, `commands.ts`, `actions.ts`, `view.ts`, zod
  forms, `callIam`, `toActionResult`).

### 5.10 Audit and docs

- Every grant save or delete writes an IAM audit entry with the subject, the level, and the added
  and removed names.
- `docs/tool-policies/tenant-guide.md` gets a section on grants: API keys only, the reserved
  `grant/` prefix, the rule ids in the decision trace, the propagation delay, fail-open behaviour,
  and who can edit which grant. The SMA-756 hand-written examples stay valid.
- `docs/ops/RUNBOOK-tool-policies.md` gets the size budget, the served-version encoding, and the
  rollback note (§5.11).

### 5.11 Rollout and rollback

- **Rollout.** The migration adds tables only. Each org's served version changes once (§5.6), so
  each gateway recompiles each org once.
- **Rollback.** An older IAM binary ignores the new tables, because it never reads them. It serves
  the tenant version without the grants part. The served version then goes down, so the gateway
  token changes and the gateway loads the tenant-only set. **Grants stop being enforced after a
  rollback**, and nothing in the old binary reports it. The runbook states this. The down
  migration drops the four tables.

## 6. Tests

- **Probe (first task):** the strict-validation cases of §5.5.
- **iam-core:** unit tests for the effective-tools function, the generator (team with projects,
  empty list, emitted list empty after catalog removal, grouped keys, revoked key skipped,
  escaping), and the validator (add rejected, remove accepted, a stored name blocked above does
  not reject, a stored name out of the catalog does not reject).
- **Kernel-level:** compile a tenant set plus generated rules, and check that a project-scoped key
  is blocked by its team grant, that an OIDC request is not, and that the effective-tools function
  agrees with the kernel decision for each tool.
- **Gateway-level (no code change):** run the real `tenant_from_response` and `PolicyCache` on two
  answers that differ only in the grants part, and prove that the set is recompiled.
- **IAM service (Docker):**
  - each trigger of §5.7, and "a grant save does not change the tenant set version";
  - two parallel grant saves for different subjects in one org: both rules are in the result;
  - `CreateProject` in parallel with a team grant save: the new project PRN is in the team rule;
  - a project-scoped key issued, introspected, and decided against the generated set;
  - the size budget rejection, and a `CreateProject` that fails over the budget;
  - the authorization table of §5.4, the archived-subject rejection, and the revoked-key
    rejection;
  - the `grant/` prefix rejection on a tenant policy save.
- **Mutations that must make a test fail:** remove the lock call; remove the `CreateProject`
  hook; make the `CreateProject` lock conditional.
- **Perf:** the `perf.rs` case of §5.6.
- **Starter policy:** the new actions and the revision bump.
- **Console:** unit and integration tests in the style of the existing blocks, and one Playwright
  flow per console.

## 7. Left to the builder

- Table and column names and indexes (§5.2), within the stated semantics.
- Exact proto message shapes (§5.8).
- The stable `<n>` of grouped key rules (§5.5).
- The PR split. A suggested split: PR 1 contracts + IAM (storage, generator, RPCs, roles, merge);
  PR 2 console.

## 8. Calls made by the author (not decided by the user)

- No grant row means inherit; an empty grant blocks all tools.
- Unregistered tools are blocked when any grant applies.
- Stored names stay when a tool leaves the catalog; only emitted names are filtered.
- A key grant is checked at the key's scope PRN.
- Grants are not served without a live tenant set.
- `GetToolGrant` returns the parent's effective names, not the catalog; `ReadToolCatalog` does
  not change. For a team subject these are the catalog names. A tenant policy can still deny a listed tool.
- The served-version encoding `(tenant << 32) | grants`.
- A non-grant trigger over the size budget fails instead of keeping the old grants version.
- Revoke does not regenerate.
- The non-goals for the agent host and REST.

## 9. Adversarial challenge (2026-12-17)

The spec challenger (Opus) returned **NEEDS REWORK** with 3 blockers, 9 major, 12 minor findings
and 6 questions. The main claims were checked in the code before the spec changed.

**Folded in:** the locking rule and lock order (§5.7); the served-version encoding and no grants
without a tenant set (§5.6); the size budget (§5.6); validation of added names only (§5.3); the
reserved `grant/` prefix (§5.5); failure semantics and the generator revision (§5.5, §5.7); the
`ToolGrantsHook` port and no revoke trigger (§5.7); `set_by` / `set_at_level` (§5.4); no catalog
leak through `GetToolGrant` (§5.8); one string-form source and a Docker introspection test (§5.5,
§6); rollout and rollback with tables-only migration (§5.11); the perf case (§5.6); the decision
log correction, the event payload, the configurable name cap, the ABA-safe revision, the
revoked-key and archived-subject rejections, the first-seen catalog revision, Cedar escaping, the
REST and agent-host non-goals, the fail-open documentation, `version = Some(v)` semantics, and
the missing tests.

**Not folded in:** none of the findings was rejected.

**Decided by the user at Gate 1:**

- **Q1.** Should a grant that a higher-level admin saved be editable only at that level or
  higher? **No.** Any admin of the level above the subject can edit it, as §5.4 states.
