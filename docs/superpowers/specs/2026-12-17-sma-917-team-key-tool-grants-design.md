# SMA-917: Tool grants per team, project and key

- **Linear:** SMA-917 (parent SMA-747, umbrella ADR-0027). Follow-up of SMA-756 (option B).
- **Status:** Draft, before the adversarial challenge. Brainstormed on 2026-12-17.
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
  API-key traffic only (see §5.5).
- Argument-level conditions in a grant (for example "only repository X"). Tenants still write
  Cedar for that.
- Any gateway code change.

**Anti-goals** (a failure even if it works)

- A key can escape a team or project restriction, for example because it is scoped to a project
  of the team, or because it was issued while a grant was being regenerated.
- A grant edit makes a policy editor's next save fail with a version conflict.
- A team or project admin can loosen a restriction that an admin of a higher level set on them.

## 3. Constraints

- The gateway code does not change. It reads one compiled tenant set from
  `GetCompiledToolPolicies`, combines it with the floor, and evaluates Cedar
  (`paigasus-kernel/src/tool_policy/compile.rs:178-245`).
- `context.request.scope` is matched as an exact string. A key's scope is the PRN of its org,
  team or project (`api_key.scope_*_id`, `ck_api_key_scope`). There is no hierarchy in Cedar
  (SMA-756 spec §5.6).
- Every catalog tool is `Pgs::Gateway::Action::"<name_key>"` in the group `InvokeTool`. A tool
  that is not in the catalog has the group `Unregistered`. A rule that names an action missing
  from the catalog fails strict validation.
- The hierarchy is org → team → project. A project cannot move to another team (no move RPC).
  `CreateProject` is the only way a project joins a team (`pg_projects.rs`).
- A key's scope cannot change after issue. There is no update RPC for an API key: only
  `IssueApiKey`, `RevokeApiKey`, `ListApiKeys` and `IntrospectApiKey`.
- Adding an IAM write action changes `forbid_archived_writes_source()`. This needs a
  `STARTER_POLICY_REVISION` bump (now 13) and a new `EXPECTED_STARTER_CONTENT_HASH`.
- Mode `off` skips the tenant set. Mode `log_only` only logs tenant decisions.

## 4. Approaches

Three ways to deliver the generated rules were considered. **A was chosen.**

- **A. A separate grants set, merged when the gateway reads (chosen).** New tables store the
  grants. A third set kind, `grants:<org>`, stores the generated Cedar with its own versions.
  `GetCompiledToolPolicies` returns the tenant rules and the grant rules as one set. The tenant's
  Dogwood text, held versions and `expected_version` do not change, so grant edits and policy
  edits cannot conflict. The cost: the IAM read path merges two artifacts.
- **B. Write the rules into the compiled tenant set.** Each grant save writes a new tenant set
  version. This reuses the most code, but every grant edit moves the version that a policy editor
  holds, so their next save fails. It also mixes grant edits with held versions. Rejected by
  anti-goal 2.
- **C. One rule per key.** IAM computes each key's full chain and writes one rule per key. Every
  key issue and every team edit regenerates many rules, and a key issued before the regeneration
  has no restriction. Rejected by anti-goal 1.

Two more decisions were made in the conversation:

- **Levels:** team, project and key (not team and key only).
- **Narrowing:** grants are stored as written, and the effective set is the intersection
  (option A). When an admin removes a tool from a team, a project grant that lists the tool keeps
  it, but it is blocked. If the team adds the tool back, the project gets it again. There are no
  cascade writes.
- **Delegation:** admins below the org can edit grants (see §5.4).
- **Console:** next to the item: a "Tools" tab on team and project pages in `iam-console`, a
  "Tools" panel on each key in `gateway-console`.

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
- **Effective tools** of a subject = the intersection of the grants in its chain. A missing grant
  is "all tools".
- **Unregistered tools.** When at least one grant applies to a request, a tool that is not in the
  catalog is blocked. An allow-list cannot allow an unknown tool.
- **New catalog tools are blocked.** A tool added to the catalog after a grant was saved is not in
  that grant, so the grant blocks it until an admin selects it (decided 2026-12-17: an allow-list
  fails closed; no "also allow new tools" switch). The console marks such a tool as "new, not
  selected" (§5.9).

### 5.2 Storage (IAM)

A new migration adds:

- `tool_grant`: PK (`org_id`, `subject_kind`, `subject_id`). `subject_kind` is `team`, `project`
  or `key`. Also `revision` (for optimistic concurrency), `updated_at`, `updated_by`.
- `tool_grant_entry`: PK (`org_id`, `subject_kind`, `subject_id`, `name_key`), FK to
  `tool_grant` with `ON DELETE CASCADE`.
- The set key `grants:<org>` in `tool_policy_state`, with versions in `tool_policy_set_version`
  (origin `grant_change`, `catalog_change`, `tenancy_change` or `recompile`). The stored compiled
  bytes hold only the generated `cedar_policies`. `ToolPolicySetKey` gets a `Grants(org)`
  variant. Grants sets have no held versions and no `expected_version` (grant rows carry their
  own revision). Every code path that reads set keys (held versions, catalog change, recompile in
  `pg_tool_policies.rs`) must handle or skip the new kind explicitly. The grants set records the
  `catalog_revision` it was generated from.

The builder may choose a different table layout if it keeps these semantics.

### 5.3 Validation on save (G2)

A save of the grant of subject S is rejected (a `WriteResult::Rejected`, as tool policy saves do
today) when:

- a name is not in the catalog (`tool-grant-unknown-tool`);
- a name is not in the effective tools of S's parent chain (`tool-grant-exceeds-parent`). The
  rejection lists the names;
- the `expected_revision` does not match (a conflict);
- the number of names exceeds `max_tools` (500).

A save that only removes names is never rejected for the parent rule. A save at a higher level
never fails because of a lower grant (intersection, §4).

### 5.4 Authorization (G4)

Two new IAM actions: `ManageToolGrants` (a write) and `ReadToolGrants` (a read).

**A grant is edited by the admins of the level above the subject.** The action is checked at the
PRN of the subject's parent:

| Subject | Checked at | Who can edit, with starter roles |
|---|---|---|
| team | the org PRN | `org_admin` |
| project | the team PRN | `org_admin`, `team_admin` of that team |
| key | the key's scope PRN | admins of the key's org, team or project |

For a key, "the level above" is the key's own scope node. So a project admin can restrict a key in
their project, and can also loosen it again up to the project's effective tools. This is
intended: the key is below the project, and the project grant still binds it.

Reason: if a team admin could edit their own team's grant, they could delete the restriction an
org admin set on them (anti-goal 3). With this rule, a team admin restricts their projects and
keys, and only an org admin restricts the team.

`ReadToolGrants` is checked at the subject's own PRN (the key's scope PRN for a key), so a team
admin can see the team's own grant.

Starter roles: `org_admin`, `team_admin` and `project_admin` get both actions. `org_member` gets
neither. This bumps `STARTER_POLICY_REVISION` to 14 and the pinned content hash. As for other
writes, `ManageToolGrants` at an archived team or project is forbidden until it is restored.

### 5.5 Generated Cedar

IAM generates one rule per grant row. Each rule has an `@id` of the form `grant/<kind>/<id>`.

```cedar
@id("grant/team/<uuid>")
forbid (principal, action, resource)
when   { ["<team PRN>", "<project PRN 1>", "<project PRN 2>"].contains(context.request.scope) }
unless { action in [Pgs::Gateway::Action::"github.create_issue", Pgs::Gateway::Action::"web.search"] };

@id("grant/project/<uuid>")
forbid (principal, action, resource)
when   { context.request.scope == "<project PRN>" }
unless { action in [ ... ] };

@id("grant/key/<key id>")
forbid (principal, action, resource)
when   { context.request.key == "<key id>" }
unless { action in [ ... ] };
```

- The team rule lists the team PRN and the PRNs of all its projects, archived projects included,
  because the scope check is an exact match. A project-scoped key is then bound by its team.
- An empty allow-list compiles to the same rule with no `unless` clause.
- **Only names in the current catalog are emitted.** A stored name that is no longer in the
  catalog stays in `tool_grant_entry`, but the generator leaves it out, so the rule still passes
  strict validation. If the tool comes back to the catalog, the grant allows it again. This
  matches "stored as written" (§4). The console shows such a name as "not in the catalog".
- The forbid rules intersect by themselves: Cedar denies when any applicable forbid matches. No
  rule needs to know about another.
- Because the rules match only `scope` and `key`, a human OIDC request (scope = org PRN,
  key = "") never matches a grant rule.
- The builder confirms that `action in [...]` and `.contains` on a string set pass strict
  validation under the tool schema (revision 3). **This is the first task of the plan**, because
  the generator depends on it. Fallback forms: `action == A || action == B` for the action list,
  and `scope == P1 || scope == P2` for the PRN list.
- The generated text is not subject to `max_source_bytes`, which limits tenant source only. The
  builder measures the size of a set with 500 tools and 1,000 projects in one team, and records
  whether a cap is needed.

### 5.6 Delivery to the gateway (G3)

- `GetCompiledToolPolicies` returns one `CompiledToolPolicySet`. Its `cedar_policies` is the
  tenant's compiled rules followed by the live grants rules. Its `version` must change when either
  part changes. The builder defines a combined version (for example a pair encoded into the
  existing field, or a new field the gateway ignores) so that the gateway's cache and the
  `version` argument of the RPC keep working. This needs a careful read of
  `paigasus-gateway/src/application/tool_policy/cache.rs` and of the decision log, which records
  the tenant version.
- Mode `off` skips the tenant set, so it skips grants too. `log_only` only logs a grant denial.
  Grants are not a separate switch.
- A grants set version change enqueues `iam.policy.tool_set.published`, which the gateway already
  handles by invalidating its cache.
- If the org has no tenant set but has grants, the response holds the grants rules plus whatever
  `compiled_or_empty` returns today.
- **Version: the main risk.** `CompiledToolPolicySet.version` is a `uint64`. The gateway cache
  compares it as a string (`cache.rs:655-667`), and the decision log records it as the tenant
  version. The builder reads the cache, the `version` argument of `GetCompiledToolPolicies`, and
  the decision log before the plan fixes an encoding. The rule: the served version must change
  whenever the tenant part or the grants part changes, and the gateway code must not change. A
  change to what the decision log's version means is allowed if the tenant guide and the trace
  export docs say so. If no encoding meets the rule, stop and return to the design.

### 5.7 Regeneration triggers

The grants set is regenerated, and a new version is written in the same transaction as the cause,
when:

| Cause | Why |
|---|---|
| a grant save or delete | the rules change |
| `CreateProject` under a team that has a grant | the team rule must list the new project PRN, before any key can be issued in it |
| any catalog write (put, delete, import) | the generator emits only current catalog names (§5.5), so the rules change when the catalog changes. Stored names are not changed |
| `RevokeApiKey` | the key's grant row is deleted |
| a compiler generation or `TOOL_SCHEMA_REVISION` change | `recompile.rs` covers the grants set like the others |

A regeneration that produces byte-identical Cedar writes no version and publishes no event.

### 5.8 API (contracts)

New RPCs on `ToolPolicyService`:

- `GetToolGrant(subject)` → the stored names, the revision, the effective names, and for each
  catalog tool that is not effective, the level that blocks it (`parent` level and subject).
- `PutToolGrant(subject, names, expected_revision)` → `WriteResult` with the rejection codes of
  §5.3.
- `DeleteToolGrant(subject, expected_revision)` → the subject inherits again.

A subject is a PRN for a team or project, or a key id. The builder settles the exact message
shapes and runs `buf breaking`.

### 5.9 Console (G5)

- `@paigasus/sdk/iam` exports `ToolPolicyService`, and `IamClients` gets a `toolPolicies`
  client.
- `paigasus-ui` gets a checklist picker: a searchable list of tools with a checkbox each, grouped
  by namespace (so an MCP server's tools group together). There is no such component today.
- `iam-console`: a "Tools" tab on `orgs/[org]/teams/[team]` and on the project page. It shows
  three states per tool: allowed, removed here, blocked above (with the level). A "Restrict
  tools" action creates a grant; "Inherit all" deletes it. The tab is hidden without
  `ReadToolGrants`, and read-only without `ManageToolGrants` at the parent.
- `gateway-console`: a "Tools" panel per key in the service-accounts block, with the same picker.
- A catalog tool that was added after the grant's last save is marked "new, not selected". The
  builder picks the data source (for example a catalog entry time compared with the grant's
  `updated_at`).
- When the org's mode is `off` or `log_only`, both screens show a notice that grants are not
  enforced yet.
- The "read-only without `ManageToolGrants` at the parent" check needs a capability check at a
  PRN other than the page's own. If `mayI()` cannot do this today, the plan adds a helper.
- Patterns follow the existing blocks (`load.ts`, `commands.ts`, `actions.ts`, `view.ts`, zod
  forms, `callIam`, `toActionResult`).

### 5.10 Audit and docs

- Every grant save or delete writes an IAM audit entry with the subject and the added and removed
  names.
- `docs/tool-policies/tenant-guide.md` gets a section on grants, and states that grants limit API
  keys only. The SMA-756 hand-written examples stay valid.

## 6. Tests

- iam-core: unit tests for rule generation (team with projects, empty list, key), and for the
  parent check (add rejected, remove accepted).
- Kernel-level: a decision test that compiles a tenant set plus generated grant rules and checks
  that a project-scoped key is blocked by its team grant and that an OIDC request is not.
- IAM service: Docker-backed tests for each trigger in §5.7, for the authorization table in §5.4,
  and for "a grant save does not change the tenant set version".
- Starter-policy tests for the new actions and the archived-scope forbid.
- Console: unit and integration tests in the style of the existing blocks, and one Playwright
  flow per console.
- Proof that the assertions bite: delete the regeneration call on `CreateProject` and see a test
  fail.

## 7. Left to the builder

- Table layout and indexes (§5.2), within the stated semantics.
- The combined version encoding (§5.6), after reading the gateway cache.
- Exact proto message shapes (§5.8).
- The PR split. A suggested split: PR 1 contracts + IAM (storage, generation, RPCs, roles);
  PR 2 console.
