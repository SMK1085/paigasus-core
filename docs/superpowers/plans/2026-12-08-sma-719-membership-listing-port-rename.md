# SMA-719 Membership Listing Port Rename Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rename the guarded membership listing port, remove the unused `list_by_node`, and
rename the unguarded principal listing so that its name carries the trusted-caller contract.
No behaviour change.

**Architecture:** Pure rename and removal across `paigasus-iam-core` (port traits) and
`paigasus-iam` (Postgres adapter, fakes, services, tests). Each task leaves the workspace
compiling and green. A new pair of unit tests pins the fake's node guard before Task 3 moves it.

**Tech Stack:** Rust 2024, async-trait, SeaORM/Postgres, cargo-nextest, Moon.

**Spec:** `docs/superpowers/specs/2026-12-08-sma-719-membership-listing-port-rename-design.md`

## Global Constraints

- No change to SQL text, guards, ordering, paging, error variants, or wire behaviour.
- Do not touch `RoleGrantStore::list_by_principal` (`authz::ports`) or its implementers and callers.
- Do not edit historical files under `docs/superpowers/` (other than this plan and the SMA-719 spec).
- Every source file keeps its SPDX header. Commits: conventional, scope `rs`, end with
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never `--no-verify`, never `--amend`.
- Shell setup for every command: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Run
  `cargo` commands from `rs/`. Run `git grep … -- rs` and `moon` commands from the repository
  root: from `rs/`, the pathspec `rs` matches nothing, and an empty-output check passes without a search.
- A filtered nextest run that hits Docker-backed tests sets `PAIGASUS_REQUIRE_DOCKER=1`.
- Use `git grep`, not `grep -r` (it skips `rs/target/`).
- Names (fixed by the spec):
  - trait `MembershipKindQuery` -> `MembershipListQuery`
  - method `list_of_kind` -> `list` (same signature:
    `async fn list(&self, axis: &MembershipAxis, kind: Option<PrincipalKind>, limit: u64, offset: u64) -> Result<Vec<MembershipRecord>, RepositoryError>`)
  - field `kinds` on `MembershipServiceDeps` and `MembershipService` -> `listing`
  - `MembershipRepository::list_by_principal` -> `list_by_principal_uuid_trusted` (same signature)
  - `MembershipRepository::list_by_node` -> removed

## Review Focus

1. A forged node PRN on the in-memory fake still answers `PrnMismatch` after the guard moves into a helper (pinned by Task 1, kept by Task 3).
2. An unknown node on the fake still answers `NotFound`, not an empty list (Task 1).
3. The three node SQL arms (`LIST_BY_ORG_SQL`, `LIST_BY_TEAM_SQL`, `LIST_BY_PROJECT_SQL`) stay covered by `every_membership_read_path_agrees_on_the_creator` after the move to `list(Node, None, ..)` (Task 3).
4. `MembershipService` does not start to call `list_by_principal_uuid_trusted` (Task 5 call-site check).
5. A Docker-less filtered run must not report green (constraint above).

---

### Task 0: Record the baseline

**Files:** none in the repo. Output goes to the session scratchpad
`/private/tmp/claude-501/s/872810424151/scratchpad/sma-719/`.

- [ ] **Step 1:** `mkdir -p` the scratchpad dir. Run
  `cargo nextest list -p paigasus-iam -p paigasus-iam-core --message-format oneline > <dir>/tests-before.txt`. Expected: exit 0, non-empty file.
- [ ] **Step 2:** From the repo root run `git grep -c 'list_by_principal' -- rs > <dir>/lbp-before.txt`. Expected: 23 files (the spec's base counts, for example `authenticate_token.rs:16`, `fakes.rs:13`, `tenancy_memberships.rs:12`).

No commit.

### Task 1: Pin the fake's node guard

**Files:**
- Modify (tests module): `rs/crates/services/paigasus-iam/src/application/memberships.rs` (next to `list_answers_not_found_for_an_unknown_principal`, about line 768)

**Interfaces:**
- Consumes: existing test helpers `seed_principal`, `seed_org_and_team(&store, org_n, team_n, now) -> (Uuid, Uuid)`, `new_service`, `actor`, `Page::new`, `MembershipFilter::Node(String)`, `PrincipalKindFilter::{Any, Only}`; `fakes::FORGED_REGION`.
- Produces: tests `list_refuses_a_forged_node_prn`, `list_answers_not_found_for_an_unknown_node`.

- [ ] **Step 1: Write the two tests**

`list_refuses_a_forged_node_prn`: seed one `User` principal with an org membership and a team
membership (org and team from `seed_org_and_team`). For each `kind` in
`[PrincipalKindFilter::Any, PrincipalKindFilter::Only(PrincipalKind::User)]`:
- control: `svc.list(MembershipFilter::Node(<canonical org prn>), kind, page)` returns 1 row, and the same for the canonical team prn;
- these shapes each answer `Err(TenancyError::PrnMismatch)` (message `"{kind:?} {shape}"`):
  - `"team, wrong org slot"`: `TeamId::from_parts(Uuid::from_u128(0xF0F0), team).canonical()`
  - `"organization, forged region"`: `OrganizationId::from_prn(Prn::build("iam", FORGED_REGION, None, "organization", org)?)`
  - `"team, forged region"`: `TeamId::from_prn(Prn::build("iam", FORGED_REGION, Some(org), "team", team)?)`

(These are the org and team shapes of `fakes::forged_variants`. Call that helper if a project
can be seeded in this test module; otherwise build the three shapes inline as above. The project
shape needs a seeded project, else it answers `NotFound`.)

`list_answers_not_found_for_an_unknown_node`: for both kinds above,
`svc.list(MembershipFilter::Node(OrganizationId::from_uuid(Uuid::from_u128(0x0f4b)).canonical()), kind, page)`
answers `Err(TenancyError::NotFound)`.

- [ ] **Step 2: Run them on the old code**

Run: `cargo nextest run -p paigasus-iam --lib -E 'test(list_refuses_a_forged_node_prn) | test(list_answers_not_found_for_an_unknown_node)'`
Expected: 2 passed. (They pin existing behaviour; they must pass now.)

- [ ] **Step 3: Prove they bite.** Temporarily delete the `PrnMismatch` check in
  `fakes::InMemoryMemberships::list_by_node` (`fakes.rs` about line 711). Re-run Step 2: expected
  `list_refuses_a_forged_node_prn` FAILS. Restore the check by re-typing it (do NOT use
  `git checkout --` on the file), re-run, expected 2 passed. `git diff fakes.rs` is empty.

- [ ] **Step 4: Commit** `test(rs): pin the node guard of the in-memory membership listing (SMA-719)`

### Task 2: Rename the guarded listing port

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/ports.rs` (trait at about 299-311, and the doc at 281-284 that names it), `src/lib.rs:34`, `src/authz/ports.rs:193`
- Modify: `rs/crates/services/paigasus-iam/src/adapters/persistence/pg_memberships.rs` (module doc 10-14, impl 434-450)
- Modify: `rs/crates/services/paigasus-iam/src/application/fakes.rs` (import 20, docs 57 and 1007, impl 723-745)
- Modify: `rs/crates/services/paigasus-iam/src/application/memberships.rs` (import 26, doc 45, field 71 and 86, `new` 103, call 259, doc 251, test deps 278, 299, 559)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/http/mod.rs:514`, `adapters/http/memberships.rs:25`, `adapters/grpc/tenancy.rs:34-37`
- Modify: `rs/crates/services/paigasus-iam/tests/tenancy_events_pg.rs:307`, `tests/tenancy_memberships.rs` (import 19, every `list_of_kind` call and test name and doc)

**Interfaces:**
- Produces: `pub trait MembershipListQuery` with `async fn list(..)` (signature in Global Constraints); `MembershipServiceDeps { listing: Arc<dyn MembershipListQuery>, .. }`.

- [ ] **Step 1: Rename** the trait, method, field and every use and doc mention. Trait doc: start with "Read port: the guarded wire membership listing". Test renames in `tenancy_memberships.rs`:
  `list_of_kind_keeps_only_members_of_that_kind_on_both_axes` -> `list_keeps_only_members_of_that_kind_on_both_axes`,
  `list_of_kind_confirms_the_principal_prn` -> `list_confirms_the_principal_prn`,
  `list_of_kind_confirms_the_node_prn` -> `list_confirms_the_node_prn`.
- [ ] **Step 2: Check** `git grep -nE 'MembershipKindQuery|list_of_kind' -- rs` prints nothing.
- [ ] **Step 3: Build and test**
  `cargo build --workspace --all-targets --locked && cargo clippy --workspace --all-targets --locked -- -D warnings`
  then `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam -p paigasus-iam-core --locked`. Expected: all pass.
- [ ] **Step 4: Commit** `refactor(rs): rename the membership listing port to MembershipListQuery::list (SMA-719)`

### Task 3: Remove `MembershipRepository::list_by_node`

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/ports.rs` (remove the method and its doc, about line 286-287)
- Modify: `pg_memberships.rs` (remove `list_by_node` at about 381-384; update the docs of `MembershipRow` 64-65, `LIST_BY_ORG_SQL` 121-122 so they name `MembershipListQuery::list` instead)
- Modify: `fakes.rs` (`InMemoryMemberships`: move the body of `list_by_node` into a private inherent helper; the `MembershipListQuery::list` node arm calls it; update the doc above the impl. `InMemoryMembershipRepository`: remove its `list_by_node`.)
- Modify: `authenticate_token.rs:653-655`, `authenticate_api_key.rs:435-437`, `memberships.rs:361-363` (remove each fake's `list_by_node`)
- Modify: `tests/tenancy_memberships.rs`

**Interfaces:**
- Consumes: `MembershipListQuery::list` from Task 2.
- Produces: `MembershipRepository` without `list_by_node`.

- [ ] **Step 1: Move the tests first** in `tenancy_memberships.rs` (bring `MembershipAxis` into the test as needed):
  - `list_by_node_on_org_returns_its_members` -> `list_on_org_node_returns_its_members`, calling
    `repo.list(&MembershipAxis::Node(TenancyNodeRef::Organization(org.id.clone())), None, 10, 0)`. Same assertions.
  - `every_membership_read_path_agrees_on_the_creator`: the node arm calls
    `repo.list(&MembershipAxis::Node(node.clone()), None, 50, 0)`; the `expect` text reads
    `"membership present in the node listing"`. Update the doc above the test (about 333-346) to name `MembershipListQuery::list` for the node SQLs.
  - `list_keeps_only_members_of_that_kind_on_both_axes`: last assertion calls
    `repo.list(&at_org, None, 200, 0)` with message `"kind = None keeps every kind"`.
- [ ] **Step 2: Remove** `list_by_node` from the trait and all six implementers. Helper name: your choice, but not `list` and not containing `list_by_node` (for example `node_rows`).
- [ ] **Step 3: Check** `git grep -n 'list_by_node' -- rs` prints nothing.
- [ ] **Step 4: Build and test** with the Task 2 Step 3 commands. Expected: all pass, Task 1's two tests included, and `every_membership_read_path_agrees_on_the_creator` passes.
- [ ] **Step 5: Commit** `refactor(rs): remove the unused MembershipRepository::list_by_node (SMA-719)`

### Task 4: Rename `list_by_principal` to `list_by_principal_uuid_trusted`

**Files:**
- Modify: `ports.rs` (method and doc, about 280-285)
- Modify: `pg_memberships.rs` (impl about 377, module doc 13-14, docs 64 and 104 and 122)
- Modify: `fakes.rs` (impls about 702 and 835, docs 696, 784, 812, the `unimplemented!` messages at 821-842, and the `list` principal arm about 735)
- Modify: `authenticate_token.rs` (membership fake only: about 605-654); `authenticate_api_key.rs` (about 382-436); `memberships.rs` test fake (about 357)
- Modify: `principal_context.rs:15, 36`; `agent_principals.rs:185`
- Modify: `tests/tenancy_memberships.rs` (membership calls 255-303, 381, docs 339-341, 379, 395)

**Interfaces:**
- Produces: `MembershipRepository::list_by_principal_uuid_trusted(&self, principal: Uuid, limit: u64, offset: u64)`.

- [ ] **Step 1: Rename** the method on the trait, all five implementers and all membership callers. Leave every `RoleGrantStore::list_by_principal(&PrincipalId)` use as it is. In the three files that hold both, check each hit by its receiver and signature (`self.grants`, `role_grant_store`, `&PrincipalId` are RoleGrantStore).
- [ ] **Step 2: Doc contract.** Port doc of `list_by_principal_uuid_trusted`, in this sense:
  "Filters on a bare uuid and confirms no PRN. Trusted callers only: the caller holds a
  `PrincipalId` that the server resolved, or the caller confirmed the supplied PRN against the
  stored principal before the call. Any other PRN from the wire goes through
  [`MembershipListQuery::list`], which confirms it against storage (SMA-649). Callers today:
  `principal_context::load_all_memberships` (server-resolved) and
  `agent_principals::user_in_org` (confirmed by `standing` against the stored-PRN rule: stored
  principal PRNs keep empty region and org slots, and no database constraint enforces it; see
  the call site)." Use the same criterion in the
  module doc of `pg_memberships.rs`.
- [ ] **Step 3: Call-site comment** above the call in `agent_principals::user_in_org`: the id came
  from the wire, and `standing` checked `is_stored_form` and loaded the stored principal with
  `find_principal` before this call; that is what makes the trusted read safe here.
- [ ] **Step 4: Test rename** `list_by_principal_orders_by_created_at_and_paginates` ->
  `list_by_principal_uuid_trusted_orders_by_created_at_and_paginates`; update the `expect` text at about 395.
- [ ] **Step 5: Check** `git grep -nP 'list_by_principal(?!_uuid_trusted)' -- rs` and read every hit: each one is a RoleGrantStore use.
- [ ] **Step 6: Build and test** with the Task 2 Step 3 commands. Expected: all pass.
- [ ] **Step 7: Commit** `refactor(rs): rename list_by_principal to list_by_principal_uuid_trusted (SMA-719)`

### Task 5: Verify the acceptance criteria

**Files:** none changed unless a check fails.

- [ ] **Step 1:** `git grep -nE 'MembershipKindQuery|list_of_kind|list_by_node' -- rs` prints nothing.
- [ ] **Step 2:** `git grep -cP 'list_by_principal(?!_uuid_trusted)' -- rs` against `lbp-before.txt`. Write a per-file before/after table into the PR notes. Each file's drop equals its membership hits; the hits that remain are RoleGrantStore uses only.
- [ ] **Step 3:** Production call sites of `list_by_principal_uuid_trusted` outside the trait, its implementers, `#[cfg(test)]` modules, `fakes.rs` and `tests/`: exactly `principal_context.rs` and `agent_principals.rs`.
- [ ] **Step 4:** `cargo nextest list -p paigasus-iam -p paigasus-iam-core --message-format oneline > tests-after.txt`, then diff the name sets with `tests-before.txt`. Allowed differences only: the five renames (Tasks 2, 3, 4) and the two new tests (Task 1).
- [ ] **Step 5:** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `moon run paigasus-iam-rs:test paigasus-iam-core-rs:test paigasus-iam-rs:lint`. Expected: all green with Docker on.
- [ ] **Step 6:** No commit unless a step needed a fix. The full `moon ci` graph runs in CI on the PR.
