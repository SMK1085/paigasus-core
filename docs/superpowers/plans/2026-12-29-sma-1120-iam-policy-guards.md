# IAM policy guards (SMA-1120) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** IAM refuses a policy that its own load cannot compile, a policy change that takes away the right of the
caller to manage policies, and the revoke of the last platform administrator.

**Architecture:** The compile check and the lockout decision are pure functions in `paigasus-iam-core`. One Postgres
advisory lock, `platform_access`, puts policy changes and revokes of `platform_admin` in series. `PolicyService` and
`RoleService` ask the guards on their own transaction. One capability, `iam.authz.guards`, tells a client that all
three guards exist.

**Tech Stack:** Rust 2024, `cedar-policy`, SeaORM, Postgres, tonic, axum, buf, cargo-nextest.

**Spec:** `docs/superpowers/specs/2026-12-29-iam-console-access-pages-design.md`, "A policy that IAM accepts can stop
IAM", section 4 and "Accepted limits".

**Depends on:** nothing. **Runs beside:** SMA-1117 and SMA-1118. This plan edits no file of `ts/apps/**` and no file of
`ts/packages/paigasus-console-core/**`, so there is no conflict with them.

**Shared risk:** the numbers in `error.proto` and `service_info.proto`. Another branch can take the same number. Read
the last number on `origin/main` again before you open the pull request, and after each merge of `main`.

**No migration.** An advisory lock has no row, and no table changes.

## Global Constraints

- Write only the key SMA-1120 in commit messages and in the pull request. Do not write the key of the parent issue.
- Each source file starts with the SPDX header `Apache-2.0`. Each commit line has 100 characters or less, with the
  attribution trailer of your session.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- `CORE/` = `rs/crates/libs/paigasus-iam-core/src/`, `SVC/` = `rs/crates/services/paigasus-iam/src/`, `SVCT/` =
  `rs/crates/services/paigasus-iam/tests/`.
- **Postgres fence** (`rs/CLAUDE.md`): the lock is one statement, and each read after it is a new statement. The
  transaction is READ COMMITTED.
- The advisory lock is the first lock of the transaction. Do not hold a second pool connection while it is held.
- A caller with no right gets `forbidden`, never `last-admin` or `policy-self-lockout`.
- A refusal leaves no policy row, no outbox event and no audit entry with the outcome "committed".
- The guard for organizations, teams and projects does not change. A service account and a user with no identity
  count there.
- `STARTER_POLICY_REVISION` does not change. No role and no starter policy changes.
- Do not change the version of a crate and do not edit `CHANGELOG.md`. The release pull request does that.
- Docker must run. Without it the Postgres suites skip with no message. Use `PAIGASUS_REQUIRE_DOCKER=1` in each
  filtered run.
- No `--no-verify`, no amend followed by reset, no host software.

**Gates that this change touches**

| Gate | Rule |
|---|---|
| Codegen drift (a step of `ci.yml`, not a Moon task) | Commit the output of `moon run contracts:generate` for Rust, Python and TypeScript in the same commit as the proto. If the BSR rate limit deletes `error_details_pb.ts`, restore it with `git checkout -- <file>` and run again |
| `contracts:breaking` | Both registries are append-only. In a worktree `../.git` is a file, so use the common directory (Task 1) |
| `contracts:lint`, `contracts:fmt` | `buf lint`, `buf format --exit-code` |
| `repo:error-code-single-site` | The new code string is only in `SVC/application/error.rs`, which is `emits` in `ci/error-registry/check.py`. A test file outside the manifest rules reds the gate: add the row that the gate asks for |
| `paigasus-discovery-ts`, `paigasus-sdk-ts`, `paigasus-proto-ts` tests | A closed key list and an exhaustive error map must have the new names (Task 1) |
| `repo:pyo3-stub-drift`, `repo:wasm-lockstep` | Not affected. No file of `rs/crates/bindings/**` or of the kernel changes |

## Review Focus

1. The lock and the count in one statement: two revokes at the same time would both pass. Tasks 4 and 6.
2. A bad policy row that exists must not make its own repair impossible. Tasks 3 and 5.
3. The caller of an API key is the service account. The guard protects the right of the service account. Task 5.
4. `is_admin_role_at` and the Root case of the guard must be in one commit. Alone, neither one protects. Task 6.
5. The advisory lock is a new wait on the write path of policies. A transaction that holds it must stay short. Task 5.

---

### Task 1: The registry: one error reason and one capability

**Files:**
- Modify: `contracts/proto/paigasus/common/v1/error.proto`, `contracts/proto/paigasus/common/v1/service_info.proto`,
  the generated files of `rs/`, `py/` and `ts/`, `rs/crates/libs/paigasus-proto/src/error.rs` (the code list of the
  tests), `rs/crates/libs/paigasus-proto/src/capability.rs` (`ALL` and the spelling test),
  `py/packages/paigasus-proto/tests/test_service_info_smoke.py`, `ts/packages/paigasus-proto/src/capability.test.ts`,
  `ts/packages/paigasus-discovery/src/types.ts`, `ts/packages/paigasus-discovery/tests/vocabulary.test.ts`,
  `ts/packages/paigasus-sdk/src/errors/presentation.ts`

**Interfaces:**
- Produces: `ErrorReason::PolicySelfLockout` (`policy-self-lockout`), `Capability::IamAuthzGuards`
  (`iam.authz.guards`), the TypeScript key `'iam.authz.guards'` in `CapabilityKey`.
- Numbers on `main` at `a54f0970`: the reason is 101, the capability is 20.

- [ ] **Step 1: Write the failing tests.** Add the new names to the explicit lists of each test file above. In
  `capability.rs`: `const ALL: [Capability; 20]`, and
  `assert_eq!(Capability::IamAuthzGuards.as_wire_key().unwrap(), "iam.authz.guards");`.
- [ ] **Step 2: Run them.** `cargo nextest run -p paigasus-proto` in `rs/`. Expected: it does not compile.
- [ ] **Step 3: Edit the protos**

```proto
  // "policy-self-lockout" — the change of a policy would take away the caller's own right to put or delete
  // policies. Nothing is saved. gRPC FAILED_PRECONDITION, HTTP 409.
  ERROR_REASON_POLICY_SELF_LOCKOUT = 101;
```

```proto
  // "iam.authz.guards" — this build refuses a policy that its own load cannot compile, a policy change that
  // takes away the caller's own right to manage policies, and the revoke of the last platform administrator.
  // Reported together with "iam.authz.cedar". A client that offers to write a policy, or to change a
  // platform_admin grant, must ask for this key first: an older IAM does not refuse these writes.
  CAPABILITY_IAM_AUTHZ_GUARDS = 20;
```

  Add to the comment of `ERROR_REASON_LAST_ADMIN`: "Also the revoke of a platform_admin grant at Root when no other
  active user with a linked identity holds the role."
- [ ] **Step 4: Generate.** `moon run contracts:generate --force`. Check with `git status` that no generated file is
  deleted.
- [ ] **Step 5: Add the TypeScript entries.** `[ErrorReason.POLICY_SELF_LOCKOUT]: 'from-transport'` after `LAST_ADMIN`,
  with a comment.
- [ ] **Step 6: Run**

```bash
( cd contracts && buf lint && buf format --exit-code && buf breaking --against "$(git rev-parse --git-common-dir)#branch=main,subdir=contracts" )
( cd rs && cargo nextest run -p paigasus-proto )
( cd py && uv run pytest packages/paigasus-proto/tests )
for p in proto discovery sdk; do pnpm -C ts/packages/paigasus-$p exec vitest run && pnpm -C ts/packages/paigasus-$p exec tsc --noEmit; done
```

- [ ] **Step 7: Commit.** `feat(contracts): register policy-self-lockout and iam.authz.guards (SMA-1120)`

---

### Task 2: A policy must compile as the load compiles it

**Files:**
- Modify: `CORE/authz/engine.rs`, `CORE/authz/schema.rs`, `SVC/adapters/persistence/pg_policies.rs` (`put_in`)
- Test: the test modules of the two core files, `SVCT/authz_policy_store.rs`

**Interfaces:**
- Produces:

```rust
/// The id prefix of a linked role grant. No policy document can have it.
pub const GRANT_POLICY_ID_PREFIX: &str = "grant:";

impl PolicyEngine {
    /// Whether a load with this document compiles: the id prefix, the parse for its kind and its id, and the
    /// strict schema validation. Each failure becomes `policy-invalid` at the API.
    pub fn check_document(doc: &PolicyDocument) -> Result<(), AuthzError>;
}
```

- `link_grant` uses the constant too.
- `validate_policy` keeps its signature. `reconcile_system` still calls it. Only its error text changes: one line for
  each validation error, from the `Display` text of the error. No line has the debug form of a Rust structure.
- The reserved prefix gives `AuthzError::PolicyParse` with "a policy id cannot start with \"grant:\"; IAM uses these ids
  for role grants".

- [ ] **Step 1: Write the failing tests**

```rust
// engine.rs. `doc(id, kind, source)` is the document helper of the test module.
const PERMIT: &str = r#"permit(principal, action == Pgs::Iam::Action::"GetTeam", resource);"#;

#[test]
fn check_document_refuses_what_the_load_cannot_compile() {
    let two = format!("{PERMIT}\n{PERMIT}");
    for (name, id, kind, source) in [
        ("two statements", "p", PolicyKind::Static, two.as_str()),
        ("empty", "p", PolicyKind::Static, ""),
        ("only a comment", "p", PolicyKind::Static, "// nothing"),
        ("a slot in a static policy", "p", PolicyKind::Static, "permit(principal == ?principal, action, resource);"),
        ("a template with no slot", "p", PolicyKind::Template, PERMIT),
        ("a grant id", "grant:00000000-0000-0000-0000-000000000001", PolicyKind::Static, PERMIT),
        ("an unknown action", "p", PolicyKind::Static, r#"permit(principal, action == Pgs::Iam::Action::"Nope", resource);"#),
    ] {
        let err = PolicyEngine::check_document(&doc(id, kind, source)).expect_err(name);
        assert!(matches!(err, AuthzError::PolicyParse(_) | AuthzError::SchemaValidation(_)), "{name}: {err:?}");
    }
}

/// The property that this check gives: an accepted document never stops the policy load.
#[test]
fn an_accepted_document_compiles_with_the_starter_policies_and_a_grant() {
    let grant = platform_admin_grant();
    for candidate in [
        doc("custom-a", PolicyKind::Static, PERMIT),
        doc("custom-b", PolicyKind::Static, "forbid(principal, action, resource);"),
        doc("custom-c", PolicyKind::Template, "permit(principal == ?principal, action, resource in ?resource);"),
        doc("grants:x", PolicyKind::Static, PERMIT),
    ] {
        PolicyEngine::check_document(&candidate).unwrap();
        let mut docs = starter_policies();
        docs.push(candidate);
        PolicyEngine::compile(&docs, std::slice::from_ref(&grant)).unwrap();
    }
}

// schema.rs
#[test]
fn a_schema_error_is_one_readable_line_for_each_error() {
    let src = r#"permit(principal, action in [Pgs::Iam::Action::"Nope", Pgs::Iam::Action::"Nada"], resource);"#;
    let Err(AuthzError::SchemaValidation(text)) = validate_policy(src) else { panic!("expected a schema error") };
    assert!(text.contains("Nope"), "{text}");
    assert!(!text.contains("ValidationResult"), "{text}");
    assert!(text.lines().all(|line| !line.trim().is_empty()), "{text}");
}
```

  In `authz_policy_store.rs`: `put_in` of a static document with two statements gives an error and writes no row. The
  same for an id that starts with `grant:`.
- [ ] **Step 2: Run them.** `cargo nextest run -p paigasus-iam-core authz`. Expected: fail.
- [ ] **Step 3: Implement.** `put_in` calls `check_document` in place of `validate_policy`, as its first step. A test that
  stored a document which the load cannot compile has a wrong document. Correct the document, not the check.
- [ ] **Step 4: Run.** `cargo nextest run -p paigasus-iam-core` and
  `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test authz_policy_store`. Expected: pass.
- [ ] **Step 5: Commit.** `fix(rs): refuse a policy that the policy load cannot compile (SMA-1120)`

---

### Task 3: The lockout decision

**Files:**
- Create: `CORE/authz/lockout.rs`
- Modify: `CORE/authz/mod.rs`, `CORE/lib.rs` (exports)
- Test: the test module of `lockout.rs`

**Interfaces:**
- Consumes: `PolicyEngine::compile`, `PolicyEngine::decide`, `EntitySlice`, `RoleGrant`, `Action`, `root_prn`.
- Produces (pure, no I/O):

```rust
#[derive(Debug, Clone, Copy)]
pub enum PolicyChange<'a> { Put(&'a PolicyDocument), Delete(&'a str) }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockoutVerdict {
    /// The caller keeps each right that it has now.
    Permitted,
    /// The caller does not have the right for this change now. A revoke was faster.
    ActionDenied,
    /// The change takes away PutPolicy or DeletePolicy at Root from the caller.
    SelfLockout,
}

#[derive(Debug, PartialEq, Eq)]
pub struct LockoutCheck {
    pub verdict: LockoutVerdict,
    /// Ids of stored policies that do not compile, sorted. The check leaves them out. The caller logs them.
    pub skipped: Vec<String>,
}

pub fn check_self_lockout(policies: &[PolicyDocument], caller_grants: &[RoleGrant], slice: &EntitySlice, caller: &Prn, change: PolicyChange<'_>) -> Result<LockoutCheck, AuthzError>;
```

- The two actions are `PutPolicy` and `DeletePolicy` at `root_prn()`, with `RequestContext::empty()`.
- The action of a `Put` is `PutPolicy`, and of a `Delete` it is `DeletePolicy`.
- A stored policy is left out when it does not compile alone, or when its id is the linked id of a grant in
  `caller_grants`. The document of a `Put` is never left out: if the candidate set does not compile, return the error.
- `caller_grants` holds only grants of the caller. A role template permits only its own `?principal`.

- [ ] **Step 1: Write the failing tests.** Make the slice with the synthetic Root and the principal, as the tests of
  `roles.rs` do. The helper `check(policies, grants, change) -> LockoutVerdict` uses `starter_policies()` plus `policies`.

```rust
#[test]
fn refuses_each_change_that_takes_the_right_of_the_caller() {
    let me = caller().canonical(); // only for the message
    let id = caller().resource_id();
    for (name, source) in [
        ("a wide forbid", "forbid(principal, action, resource);".to_string()),
        ("a forbid of DeletePolicy only", r#"forbid(principal, action == Pgs::Iam::Action::"DeletePolicy", resource);"#.to_string()),
        ("a forbid that names the caller", format!(r#"forbid(principal == Pgs::Iam::Principal::"{id}", action, resource);"#)),
    ] {
        let doc = static_doc("custom-x", &source);
        assert_eq!(check(&[], &[admin_grant()], PolicyChange::Put(&doc)), LockoutVerdict::SelfLockout, "{name} for {me}");
    }
}
```

  Take the form of the entity id from `to_cedar_uid`, not from this text. More rows, one test for each group:

  | Policies stored | Grants | Change | Verdict |
  |---|---|---|---|
  | a harmless `custom-x` | `platform_admin` | Put `custom-x` with a wide `forbid` | `SelfLockout` |
  | one permit of both actions for the caller | none | Delete it | `SelfLockout` |
  | two such permits | none | Delete one | `Permitted` |
  | none | `platform_admin` | Put the `disable-identity-link-writes` text of the runbook | `Permitted` |
  | none | `platform_admin` | Put a `forbid` that names another principal | `Permitted` |
  | a `forbid` of `GetTeam` | `platform_admin` | Delete it | `Permitted` |
  | a permit of `PutPolicy` only | none | Put a harmless policy | `Permitted` |
  | none | none | Put a harmless policy | `ActionDenied` |
  | none | `platform_admin` | Delete an id that does not exist | `Permitted` |
  | `bad-1` and `bad-2`, each with two statements | `platform_admin` | Delete `bad-1` | `Permitted`, `skipped == ["bad-1", "bad-2"]` |
  | a static policy with the id `grant:<id of the grant>` | `platform_admin` | Delete it | `Permitted`, and the id is in `skipped` |

- [ ] **Step 2: Run them.** `cargo nextest run -p paigasus-iam-core lockout`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(rs): decide if a policy change locks out its caller (SMA-1120)`

---

### Task 4: The platform access lock

**Files:**
- Create: `SVC/adapters/persistence/pg_platform_access.rs`
- Modify: `CORE/authz/ports.rs`, `CORE/authz/mod.rs`, `CORE/lib.rs`, `SVC/adapters/persistence/mod.rs`,
  `SVC/adapters/persistence/pg_policies.rs` (`model_to_doc` to `pub(super)`),
  `SVC/adapters/persistence/pg_role_grants.rs` (`model_to_grant`, `KNOWN_SCOPE_KINDS` to `pub(super)`),
  `SVCT/support/race.rs`
- Test: `SVCT/policy_guards_pg.rs` (new)

**Interfaces:**
- Produces:

```rust
// ports.rs. A separate port, for the reason that `LastAdminGuard` gives: `PolicyStore` has many fakes.
#[derive(Debug, Clone, Default)]
pub struct PlatformAccess { pub policies: Vec<PolicyDocument>, pub caller_grants: Vec<RoleGrant> }

#[async_trait]
pub trait PlatformAccessGuard: Send + Sync {
    /// Takes the platform access lock until `tx` ends. Then reads all policies and all grants of `caller`, in new
    /// statements on `tx`. It must be the first lock of `tx`. Needs READ COMMITTED.
    async fn lock_and_load_in(&self, tx: &dyn Transaction, caller: &PrincipalId) -> Result<PlatformAccess, AuthzError>;
}

// pg_platform_access.rs
pub struct PgPlatformAccessGuard; // no field: it works only on the transaction of the caller
/// `SELECT pg_advisory_xact_lock(hashtextextended('platform_access', 0))`. Task 6 calls it too.
pub(super) async fn lock_platform_access(txn: &impl ConnectionTrait) -> Result<(), AuthzError>;
```

- A policy row that `model_to_doc` cannot read, and a grant with an unknown scope kind, are left out with a warning.
  Neither one has an effect in the load.
- `race.rs`: `BLOCKED_STATEMENTS_SQL` matches only the wait events of a row lock. Add `'advisory'` to its list, and
  correct its comment. The statement prefix still selects the site.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test]
async fn the_lock_makes_a_second_reader_wait_and_then_see_the_new_row() {
    let Some(f) = fixture().await else { return };
    let a = begin(&f.db).await;
    let pid_a = pid_of(&*a).await;
    PgPlatformAccessGuard.lock_and_load_in(&*a, &f.admin).await.unwrap();
    f.policies.put_in(&*a, &static_doc("custom-a", PERMIT)).await.unwrap();

    let (db, admin) = (f.db.clone(), f.admin.clone());
    let mut b = tokio::spawn(async move {
        let tx = begin(&db).await;
        PgPlatformAccessGuard.lock_and_load_in(&*tx, &admin).await.unwrap()
    });
    support::race::expect_racer_blocked(&f.db, pid_a, &mut b, "select pg_advisory_xact_lock%", |r| format!("{r:?}")).await;
    a.commit().await.unwrap();

    let seen = b.await.unwrap();
    assert!(seen.policies.iter().any(|p| p.policy_id == "custom-a"), "the read must be a new statement after the lock");
    assert_eq!(seen.caller_grants.len(), 1);
}
```

  Also: the result holds no grant of another principal. Copy the fixture functions from `last_admin_guard_pg.rs`.
- [ ] **Step 2: Run it.** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test policy_guards_pg`. Expected: it
  does not compile.
- [ ] **Step 3: Implement.** Three statements: the lock, the policies, the grants.
- [ ] **Step 4: Run.** This test, `--test last_admin_guard_pg`, and each test file that uses
  `support::race`. Expected: pass.
- [ ] **Step 5: Commit.** `feat(rs): add the platform access lock (SMA-1120)`

---

### Task 5: `PolicyService` refuses a self-lockout

**Files:**
- Modify: `SVC/application/policies.rs`, `SVC/application/error.rs`, `SVC/application/fakes.rs`,
  `SVC/adapters/http/mod.rs` (the wiring at `PolicyServiceDeps`)
- Test: the test modules of `policies.rs` and `error.rs`, `SVCT/policy_guards_pg.rs`

**Interfaces:**
- Consumes: `PolicyEngine::check_document` (Task 2), `check_self_lockout`, `PolicyChange`, `LockoutVerdict` (Task 3),
  `PlatformAccessGuard`, `PlatformAccess`, `PgPlatformAccessGuard` (Task 4), `EntitySliceLoader`.
- Produces: two new fields of `PolicyServiceDeps`, `access: Arc<dyn PlatformAccessGuard>` and
  `slices: Arc<dyn EntitySliceLoader>`; `TenancyError::PolicySelfLockout` with the code `policy-self-lockout`, the class
  `Precondition`, no field, and the text "this change takes away your own right to put or delete policies; change it,
  or ask another platform administrator"; the fakes `FakePlatformAccess` and `FakeSliceLoader`.
- The composition root gives a new `PgEntitySliceLoader`, not the cached loader of the authorizer.

The order in `put` and `delete`:

| # | Step | Error |
|---|---|---|
| 1 | `authorize.check`, as now | `Forbidden` |
| 2 | `put` only: `PolicyEngine::check_document` | `PolicyInvalid` |
| 3 | Load the slice for (Root, caller), before `begin` | `AuthzError::ResourceNotFound` becomes `Forbidden` |
| 4 | `uow.begin`, then `access.lock_and_load_in` | |
| 5 | The id is a starter id, or a loaded policy with this id is a system policy | `SystemImmutable` |
| 6 | `check_self_lockout`. Log `skipped` with `tracing::warn!` when it is not empty | `ActionDenied` → `Forbidden`, `SelfLockout` → `PolicySelfLockout` |
| 7 | `put_in` or `delete_in`, event, audit entry, commit, bump, as now | |

An early return drops the transaction, which is a rollback, as in `RoleService::revoke`.

**One behaviour changes.** Two creates of one id at the same time now run in series. The second one is an update, not a
`policy-conflict`. That is the result of two calls one after the other. The store keeps its own handling of the race,
and the store tests stay. Write this in the module documentation.

- [ ] **Step 1: Write the failing unit tests**

```rust
#[tokio::test]
async fn a_put_that_locks_out_its_caller_is_refused_and_emits_nothing() {
    let actor = actor_prn(1);
    let h = harness(&actor, FakePlatformAccess::platform_admin(&actor));
    let wide = PolicyDocument { source: "forbid(principal, action, resource);".to_string(), ..doc("custom-x") };
    assert_eq!(h.svc.put(&actor, wide).await.unwrap_err(), TenancyError::PolicySelfLockout);
    assert!(h.store.list_all().await.unwrap().is_empty());
    assert!(h.outbox.0.lock().unwrap().is_empty());
    assert!(h.audit.0.lock().unwrap().is_empty());
    assert_eq!(h.bumper.calls(), 0);
}
```

  The same assertions for: a delete of the only permit of the caller; a put while the loaded grants are empty
  (`Forbidden`); a put at `org_admin` (`SystemImmutable`, not `PolicySelfLockout`); a put of two statements
  (`PolicyInvalid`, and the access guard has 0 calls); a caller whom `authorize.check` denies (`Forbidden`, 0 calls of the
  access guard and of the slice loader). In `error.rs`, a test like
  `the_last_admin_error_is_a_precondition_with_its_own_code`. Add the variant to each `match` and to the list of
  `every_tenancy_code_is_declared_in_the_canonical_registry`.
- [ ] **Step 2: Run them.** `cargo nextest run -p paigasus-iam --lib policies`. Expected: they do not compile.
- [ ] **Step 3: Implement.** The unit tests that exist get `FakePlatformAccess::platform_admin(&actor)`.
- [ ] **Step 4: Write the Postgres tests** in `policy_guards_pg.rs`, on a real `AppState`:
  - A wide `forbid` of a platform admin gives `PolicySelfLockout`. The counts of `policy`, `event_outbox` and of audit rows
    with `PutPolicy` are as before. The next `ListPolicies` of the caller succeeds.
  - The same for a service account that holds `platform_admin` and signs in with an API key. The `forbid` names the
    service account. A `forbid` that names the person who made the key is permitted.
  - The delete of one bad row while a second bad row exists. Insert both rows with SQL. It succeeds, and one row stays.
  - **Race: two deletes.** The caller has two custom permits and no grant. Transaction A takes the lock and deletes the
    first permit. Task B calls `delete` for the second. B waits at `select pg_advisory_xact_lock%`. After the commit of
    A, B gives `PolicySelfLockout`, and one permit stays.
- [ ] **Step 5: Run.** `cargo nextest run -p paigasus-iam --lib` and
  `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test policy_guards_pg --test authz_policy_store --test authz_acceptance --test http_authz --test grpc_authz --test http_users --test grpc_users`.
  Expected: pass.
- [ ] **Step 6: Prove the race test.** Make the lock and the read of the policies one statement. Run the race test. It must
  fail with `Ok(())` from B. Restore the file by hand, run again, and write the result in the comment of the test.
- [ ] **Step 7: Commit.** `feat(rs): refuse a policy change that locks out its caller (SMA-1120)`

---

### Task 6: The last platform administrator

**Files:**
- Modify: `CORE/authz/roles.rs` (`is_admin_role_at` and its test), `CORE/authz/ports.rs` (the documentation of
  `LastAdminGuard`), `SVC/adapters/persistence/pg_role_grants.rs`, `SVC/application/roles.rs` (`revoke`),
  `SVC/application/error.rs`
- Test: `SVCT/last_admin_guard_pg.rs`, the test modules of the changed files

**Interfaces:**
- Consumes: `lock_platform_access` (Task 4).
- Produces: `is_admin_role_at("platform_admin", NodeKind::Root) == true`; `TenancyError::LastPlatformAdmin`, with the
  **same** code `last-admin` and the class `Precondition`, and the text "no other active user with a linked identity holds
  platform_admin; grant it to one first". `RoleService::revoke` returns it for `GrantScope::Root`, and `LastAdmin` for a
  node.

The rule: refuse when the principal of the grant is active and no **other** principal counts. A principal counts when it
holds `platform_admin` at Root, is a user, is active, and has at least one external identity.

- [ ] **Step 1: Write the failing table test** in `last_admin_guard_pg.rs`. `seed_identity(db, principal)` inserts one
  `external_identity` row. Each row of the table uses a new database.

  | Holder of the revoked grant | The other principal | `removes_last_admin_in` |
  |---|---|---|
  | active user, identity | nobody | true |
  | active user, identity | active user, identity, `platform_admin` | false |
  | active user, identity | active user, **no** identity, `platform_admin` | true |
  | active user, identity | disabled user, identity, `platform_admin` | true |
  | active user, identity | active service account, `platform_admin` | true |
  | active user, identity | active user, identity, `org_admin` at an organization | true |
  | active user, **no** identity | nobody | true |
  | disabled user | nobody | false |
  | active service account | nobody | true |
  | active service account | active user, identity, `platform_admin` | false |
  | a grant that is gone | nobody | false |

  A grant of `tool_policy_reader` at Root gives false. In `roles.rs` (core), add the pair to `admin_pairs`.
- [ ] **Step 2: Write the failing service tests**
  - The own grant of the last administrator: `LastPlatformAdmin`, the row stays, no event, no audit row.
  - After a grant to a second user with an identity, the revoke succeeds, with one event and one audit row.
  - A caller with no right gets `Forbidden` for the same grant.
  - **Race: two revokes.** Copy `two_admins_cannot_revoke_each_other_at_the_same_time` for Root, with the prefix
    `select pg_advisory_xact_lock%`. B gives `Err(LastPlatformAdmin)`, and one holder stays.
  - **Race: a revoke against a policy change of the same caller.** Transaction A takes the guard and deletes the grant of
    the caller. Another administrator exists. Task B calls `PolicyService::put` as the caller, waits, and gives
    `Forbidden`. No policy row exists.
- [ ] **Step 3: Run them.** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test last_admin_guard_pg`. Expected:
  the new tests fail.
- [ ] **Step 4: Implement.** `removes_last_admin_in` handles `GrantScope::Root` with `platform_admin` before the node case.
  Statement 1 is `lock_platform_access`. Statement 2 is new:

```sql
SELECT EXISTS (SELECT 1 FROM "role_grant" g JOIN "principal" p ON p.id = g.principal_id
               WHERE g.id = $1 AND p.status = 'active')
   AND NOT EXISTS (SELECT 1 FROM "role_grant" g JOIN "principal" p ON p.id = g.principal_id
               WHERE g.scope_kind = 'root' AND g.role_key = $3 AND g.principal_id <> $2
                 AND p.kind = 'user' AND p.status = 'active'
                 AND EXISTS (SELECT 1 FROM "external_identity" e WHERE e.principal_id = p.id)) AS last
```

  In the documentation of `LastAdminGuard`, replace the line "a Root scope" with the rule above. Add: "A future call that
  disables, archives or deletes a user must ask this guard, because it can remove the last platform administrator."
  Add the accepted limits: the count does not evaluate custom policies, and an unlink has no guard.
- [ ] **Step 5: Run.** The new tests, then `cargo nextest run -p paigasus-iam-core` and the complete
  `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam`. A test that revokes the only `platform_admin` grant now gets a
  409. Give it a second administrator with an identity.
- [ ] **Step 6: Prove the two mutations.** Remove the lock: the race test must say that the racer finished before it
  blocked. Put the lock and the count in one statement: B must return `Ok(())`, and the test fails. Restore by hand, run
  again, and write both results in the comment of the test.
- [ ] **Step 7: Commit.** `feat(rs): refuse the revoke of the last platform administrator (SMA-1120)`

---

### Task 7: The capability and the transports

**Files:**
- Modify: `SVC/service_info.rs`
- Test: `SVC/service_info.rs`, `SVCT/http_service_info.rs`, `SVCT/grpc_service_info.rs`, `SVCT/http_authz.rs`,
  `SVCT/grpc_authz.rs`

**Interfaces:**
- Consumes: `Capability::IamAuthzGuards` (Task 1), the errors of Tasks 5 and 6.
- Produces: `Capabilities::enabled()` holds `IamAuthzGuards` exactly when `authz_admin` is true. No new field and no new
  setting: the guards have no switch.

- [ ] **Step 1: Write the failing tests.** In `service_info.rs`, the case for `authz_admin` in
  `disabling_one_flag_removes_exactly_its_key` removes two keys now. Rename the test to say so. Add the key to
  `all_enabled_advertises_every_iam_capability` and to the loop over all combinations. Add `iam.authz.guards` to the
  two exact sets of the transport tests. In the tests with `admin_enabled = false`, assert that it is absent.

  In `http_authz.rs` and `grpc_authz.rs`, for a caller with a token:

  | Request | HTTP | gRPC |
  |---|---|---|
  | Put a wide `forbid` | 409, `policy-self-lockout` | `FailedPrecondition`, the same reason |
  | Delete the only permit of the caller | 409, `policy-self-lockout` | the same |
  | Put two statements | 400, `policy-invalid` | `InvalidArgument` |
  | Revoke the last `platform_admin` grant | 409, `last-admin`, the text of Root | `FailedPrecondition`, `last-admin` |

- [ ] **Step 2: Run them.** `cargo nextest run -p paigasus-iam --lib service_info`. Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** The four transport test files with `PAIGASUS_REQUIRE_DOCKER=1`. Expected: pass.
- [ ] **Step 5: Commit.** `feat(rs): report iam.authz.guards (SMA-1120)`

---

### Task 8: The runbook and the full check

**Files:**
- Modify: `docs/ops/RUNBOOK-observability.md`

- [ ] **Step 1: Edit the runbook**
  - "Replace or contain the last admin of a node": add the case of Root. Who counts, the text of the error, and that a
    service account does not count there.
  - "Contain a compromised last admin", for a platform administrator: remove a `bootstrapAdmins` key and restart IAM,
    unlink the identities, grant the role to another user with an identity, then revoke. An unlink of the last
    administrator is permitted on purpose (accepted limit).
  - The facts about identity links: "An unlinked user still counts as an admin of its nodes" is not true at Root. Say so.
  - New part "A policy that IAM refuses": `policy-invalid`, `policy-self-lockout`, and the recovery by SQL when a `forbid`
    of an older version stops everyone.
  - New part "Before the upgrade": the new version does not repair a bad row. The log line
    `policy_snapshot: reload failed; keeping the last-good snapshot` shows one. An IAM that started with the current rows
    has none, because a failed first load stops the start. Ids of the reserved form:
    `SELECT policy_id FROM policy WHERE policy_id LIKE 'grant:%';`.
- [ ] **Step 2: Run the full check**

```bash
( cd rs && cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings )
( cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-proto -p paigasus-iam-core -p paigasus-iam )
moon run contracts:generate --force && git diff --exit-code -- rs py ts
moon run repo:error-code-single-site repo:iam-docker-policy-single-site contracts:lint contracts:fmt
pnpm -C ts exec prettier --check packages/paigasus-discovery/src/types.ts packages/paigasus-sdk/src/errors/presentation.ts
```

  Then run the command between the `ci-targets` markers of the root `CLAUDE.md`. Its last part tells which local bash each
  gate needs. Report each gate that did not run.
- [ ] **Step 3: Write the release note in the pull request.** Three points: the new refusals, the check before the upgrade,
  and the changed result of two creates of one id at the same time.
- [ ] **Step 4: Commit.** `docs(rs): add the policy guards to the IAM runbook (SMA-1120)`
