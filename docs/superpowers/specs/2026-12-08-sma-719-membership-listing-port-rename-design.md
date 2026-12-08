# SMA-719: rename the membership listing port and remove `list_by_node`

Linear: SMA-719 (follow-up of SMA-649, spec Q3). Size: a small change. No behaviour change.

## Intent

After SMA-649, one port method serves every wire listing of `ListMemberships`, with and
without a principal kind. Both axes confirm the supplied PRN against storage. The names do not
say this:

- `MembershipKindQuery::list_of_kind` suggests a kind-filtered read only.
- `MembershipRepository::list_by_node` has no production caller. It is a second node-listing
  path beside the node arm of `list_of_kind`. The two paths can drift.
- `MembershipRepository::list_by_principal(Uuid)` confirms nothing. Only its doc comment keeps
  a wire caller off it.

The goal: each name tells a reader which read is guarded and which read is for trusted callers.

## Goals

1. Rename the guarded wire-listing port so that its name says what it is.
2. Remove `MembershipRepository::list_by_node`. Move its tests to the renamed port.
3. Rename `MembershipRepository::list_by_principal` so that the name carries the
   trusted-caller contract.

## Non-goals

- No change to SQL, guards, ordering, paging, errors, or wire behaviour.
- No change to `RoleGrantStore::list_by_principal` (`authz::ports`). It is a different trait
  with the same method name. `docs/ops/RUNBOOK-observability.md` names that one, so it stays.
- No edit to historical specs and plans in `docs/superpowers/`. They record past states.
- No new `repo:*-single-site` gate for the trusted method. A new gate needs `ci.yml` and
  `CLAUDE.md` target registration, which is out of proportion for a low-priority rename.
  Approach 4 (below) is the structural answer if one is wanted.
- No change to `agent_principals::user_in_org`'s behaviour or dependencies.

## Anti-goals

- A wire caller must not reach the unguarded read through a new name or a new path.
- The rename must not make a guard optional or move a guard out of the repository.

## Current state (measured on `9fa44b21`)

- Port definitions: `rs/crates/libs/paigasus-iam-core/src/ports.rs` (lines 255-311), re-export
  in `lib.rs:34`, object-safety assertion in `authz/ports.rs:193`.
- `MembershipKindQuery` implementers: `PgMembershipRepository` and
  `fakes::InMemoryMemberships`.
- `MembershipRepository` implementers (6): `PgMembershipRepository`,
  `fakes::InMemoryMemberships`, `fakes::InMemoryMembershipRepository`, and the test fakes in
  `authenticate_token.rs`, `authenticate_api_key.rs` and `memberships.rs`
  (`StoredPrnDiffersRepo`).
- Callers of `MembershipRepository::list_by_principal` in production code: **two**, not one as
  the issue says.
  - `principal_context::load_all_memberships` (authn introspection).
  - `agent_principals::user_in_org` (SMA-793, merged after the issue was written). Its
    `PrincipalId` comes **from the wire**: `grpc/authz.rs:144` and `:164` parse
    `req.principal_prn` for `CheckAgentPrincipal` and `CheckPrincipalBind`. The application
    layer confirms it before the call: `standing` (`agent_principals.rs:156-161`) checks
    `is_stored_form` (the canonical PRN equals the empty-slot form of its uuid) and then loads
    the stored principal with `find_principal`. `find_principal` loads by uuid and compares no
    PRN. So the check equals the repository's byte-compare only while every stored principal
    PRN has empty region and org slots. The id minter writes them that way (`adapters/id.rs`),
    but no database constraint enforces it. This is the application-layer guard that SMA-649
    rejected for the wire listing. It is not a server-resolved id.
  - Why `user_in_org` does not use the guarded port (recorded, not changed here): it would need
    a new `MembershipListQuery` dependency in `AgentPrincipalServiceDeps`, and a principal
    deleted between `find_principal` and the listing would answer `NotFound` instead of
    `MISSING`. Both are behaviour or wiring changes, out of scope for a rename.
- Callers of `list_by_node`: no production caller. Tests in
  `tests/tenancy_memberships.rs` (3 call sites) and the fake `InMemoryMemberships`
  (`list_of_kind`'s node arm calls it).
- Callers of `list_of_kind`: `MembershipService::list` (`application/memberships.rs:259`) and
  the Postgres tests in `tests/tenancy_memberships.rs`.
- No CI gate, Moon task or nextest config names any of these symbols.

## Approaches

1. **Rename in place, remove `list_by_node` (chosen).** Rename the trait and method. Remove
   `list_by_node` from the trait and from all implementers. The fake keeps its node guard as a
   private helper. Small diff, the issue's own design.
2. **Move the guarded listing into `MembershipRepository`.** One trait instead of two. Rejected:
   `MembershipRepository` has six implementers, five of them test fakes. The separate read port
   exists to avoid this cost (the port doc and `authz::ports::SystemPolicyReconciler` record the
   rule).
3. **Keep `list_by_node` and make it delegate to the guarded port.** Removes the drift risk but
   keeps a dead method on a trait. Rejected: the issue asks for removal, and dead code that six
   implementers must carry has no value.
4. **Move the unguarded read into its own narrow port** (raised by the spec challenge). A
   one-method trait, for example `TrustedMembershipLookup`. All four consumers use only that
   method: `AuthenticateToken`, `AuthenticateApiKey`, `principal_context` and
   `AgentPrincipalService`. `MembershipService` then cannot reach the unguarded read at all,
   which enforces Anti-goal 1 by type, not by name. Three fakes lose five `unimplemented!`
   stubs each. Cost: new wiring in the composition roots and in four service deps, so a larger
   diff than the issue asks for. **Open for Sven at Gate 1.** My recommendation is approach 1
   now; approach 4 is a sound follow-up if the name alone is not enough.

## Design

### Names (my calls; the issue gives them as examples)

| Old | New |
|---|---|
| trait `MembershipKindQuery` | trait `MembershipListQuery` |
| `MembershipKindQuery::list_of_kind` | `MembershipListQuery::list` |
| `MembershipServiceDeps::kinds`, `MembershipService::kinds` | `listing` |
| `MembershipRepository::list_by_principal` | `MembershipRepository::list_by_principal_uuid_trusted` |
| `MembershipRepository::list_by_node` | removed |

The signature of each renamed method does not change. `list` has the signature of
`list_of_kind`: `(&self, axis: &MembershipAxis, kind: Option<PrincipalKind>, limit: u64, offset: u64)`.

`list` does not clash: no other trait that `PgMembershipRepository` or `InMemoryMemberships`
implements has a method named `list`. The compiler proves this.

### Postgres adapter (`pg_memberships.rs`)

- Remove `list_by_node`. `node_list_sql` stays; the guarded `list` is now its only caller.
- `list_by_principal_uuid_trusted` keeps the body of `list_by_principal`.
- Update the module doc and the doc comments of `MembershipRow`, `LIST_BY_PRINCIPAL_SQL` and
  `LIST_BY_ORG_SQL` that name the old methods.

### Fakes

- `fakes::InMemoryMemberships`: remove `list_by_node` from the `MembershipRepository` impl.
  Move its body (node guard, filter, sort) into a private inherent helper. The `list` node arm
  calls that helper. Behaviour stays the same.
- The four other test fakes: remove their `list_by_node` method (each is `unimplemented!`).
  Rename `list_by_principal` and update the `unimplemented!` messages that name it.

### Doc comments

- The doc of `list_by_principal_uuid_trusted` states the contract as a criterion, not only
  as a list of callers: "the caller holds a `PrincipalId` that the server resolved, or the
  caller confirmed the supplied PRN against the stored principal before the call. Any other
  PRN from the wire goes through `MembershipListQuery::list`." It then names the two callers
  as examples of each case (`principal_context::load_all_memberships`: server-resolved;
  `agent_principals::user_in_org`: confirmed by `standing` against the stored-PRN rule, that
  is, stored principal PRNs keep empty region and org slots; no database constraint enforces
  that rule, and the call-site comment says so).
- The same criterion replaces the "authn introspection only" sentence in the module doc of
  `pg_memberships.rs`.
- A call-site comment at `agent_principals.rs` (the `list_by_principal_uuid_trusted` call)
  points to the checks in `standing` that make the call trusted.
- Update every Rust doc or comment that names an old symbol (`grpc/tenancy.rs`,
  `http/memberships.rs`, `memberships.rs`, `fakes.rs`, `principal_context.rs`,
  `authenticate_token.rs`, `authenticate_api_key.rs`).

### Tests (`tests/tenancy_memberships.rs`)

| Old | New |
|---|---|
| `list_by_node_on_org_returns_its_members` | `list_on_org_node_returns_its_members`, calls `list(&MembershipAxis::Node(..), None, 10, 0)` |
| `every_membership_read_path_agrees_on_the_creator`, `list_by_node` arm | same test, calls `list(&MembershipAxis::Node(node), None, 50, 0)` |
| `list_of_kind_keeps_only_members_of_that_kind_on_both_axes`, last assert | `list(&at_org, None, 200, 0)` |
| `list_of_kind_*` test names | `list_*` (for example `list_confirms_the_node_prn`) |
| `list_by_principal_orders_by_created_at_and_paginates` | `list_by_principal_uuid_trusted_orders_by_created_at_and_paginates` |

Calls to `list_by_principal` in the tests become `list_by_principal_uuid_trusted`. Each test
keeps its assertions. No test is deleted. Update the prose and `expect` strings in
`tenancy_memberships.rs` that name an old symbol (around lines 333-346, 379, 395, 399,
419-421, 457 and 507). The assertion message "the unfiltered path is unchanged" (line 447)
becomes "`kind = None` keeps every kind", because both sides now use the same port.

**New unit tests** (`application/memberships.rs` tests, over `fakes::InMemoryMemberships`). No
test pins the fake's node guard today, and this change moves that guard into a helper:

- `list_refuses_a_forged_node_prn`: a node PRN with a forged slot answers `PrnMismatch`.
  Use `fakes::forged_variants` where it fits.
- `list_answers_not_found_for_an_unknown_node`: an unknown node answers `NotFound`.

Write both before the move and see them pass on the old code, then keep them green after it.

Other construction sites of the `kinds` field, found by the compiler: `adapters/http/mod.rs:514`,
`application/memberships.rs:278`, `:299` and `:559`, and `tests/tenancy_events_pg.rs:307`. The node arm of
`every_membership_read_path_agrees_on_the_creator` still covers each of the three node SQLs,
because `list` with `kind = None` runs the same SQL with `$4 = NULL`.

## Acceptance

Use `git grep` (it skips the ignored `rs/target/`), not `grep -r`. Before the `cargo` and `moon`
commands, run `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`, so that the shell uses
the repository-pinned tools.

- `git grep -nE 'MembershipKindQuery|list_of_kind|list_by_node' -- rs` finds nothing.
- `git grep -nP 'list_by_principal(?!_uuid_trusted)' -- rs` finds only `RoleGrantStore` uses
  (method `list_by_principal(&self, p: &PrincipalId)` and its callers). Per file, the count
  must drop from the base count (measured on `9fa44b21`) by exactly the membership hits that
  file holds. The builder records the per-file before/after table in the plan's final task and
  reads each remaining hit in the three files that hold both traits: `agent_principals.rs`,
  `authenticate_token.rs` and `fakes.rs`.
- The production call sites of `list_by_principal_uuid_trusted` (outside `#[cfg(test)]`
  modules, `fakes.rs` and `tests/`) are exactly `principal_context.rs` and
  `agent_principals.rs`.
- `cargo build`, `cargo clippy --workspace -- -D warnings`, `cargo fmt --check` pass.
- Test names: `cargo nextest list -p paigasus-iam -p paigasus-iam-core` before and after.
  The two name sets differ only by the rename map in the Tests section plus the two new unit
  tests. Every filtered run (for example `--test tenancy_memberships`) uses
  `PAIGASUS_REQUIRE_DOCKER=1`, so that a missing Docker daemon fails instead of a quiet skip.
- All `paigasus-iam` and `paigasus-iam-core` tests pass with Docker on.
- The full `moon ci` graph from the root `CLAUDE.md` is green **in CI on the PR**. On this Mac
  no single local bash runs every gate, so the local check is the cargo commands above plus
  `moon run paigasus-iam-rs:test paigasus-iam-rs:lint`.

## Left to the builder

- The name of the private node helper in `fakes::InMemoryMemberships`. Two constraints: it must
  not be `list` (an inherent method shadows the trait method on the concrete type), and it must
  not contain `list_by_node` (the first acceptance grep). Note that two private test structs in
  `authenticate_token.rs` and `authenticate_api_key.rs` are also named `InMemoryMemberships`.
- Wording of the updated doc comments, in the same style as the code around them.
