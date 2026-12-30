# SMA-1045 PR 1: IAM Action and Role to Reseal Agent Credentials Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** IAM knows the action `ResealAgentCredentials` and the Root role `agent_credential_resealer`, so that the reseal calls of PR 2 can ask for a right of their own.

**Architecture:** The change is in the authorization catalog of `paigasus-iam-core`: one action, one role with only this action, and the next starter policy revision. IAM writes the new policies to the database when it starts. No RPC, no route and no migration changes. The pattern is SMA-994 (commit `c311532db`), which added `ResealModelCredentials` and `model_credential_resealer`.

**Tech Stack:** Rust (edition 2024), Cedar, tonic and Postgres test containers, TypeScript (one label map, vitest), Markdown.

**Spec:** `docs/superpowers/specs/2026-12-29-sma-1045-agent-credential-design.md`, sections 8.2, 9, 11 and 12 (item PR 1)

## Global Constraints

- Work only in `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-1045`. Do not push. Do not use `git stash`.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH" PROTO_REPORTER=text`.
- The exact names: action `ResealAgentCredentials`, role `agent_credential_resealer`. The role has the scope kind Root only, and holds only this action. `platform_admin` gets the action from its every-action template, so its template does not change.
- `STARTER_POLICY_REVISION` is 19 on `main` at `3d17dba57`. This plan writes 20. Use the next free number at merge time (Task 4). SMA-1120 and SMA-1121 can take 20 first.
- No change in `contracts/`, in the agent host or in the gateway. No contract holds a list of roles or actions: the wire type of an action and of a role key is `string`. The comment in `contracts/proto/paigasus/iam/v1/models.proto:15` is about the model calls and stays correct.
- Write all prose in ASD-STE100 Simplified Technical English. Keep the SPDX header of each file. This plan makes no new source file.
- Commit scopes: `rs`, `ts`, `repo`. Header and body lines have at most 100 characters. Do not use `--no-verify`. End each message with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.
- Do not edit a `CHANGELOG.md`. The release pull request writes it (Task 4 gives the text for the PR body).

## Decision: archived nodes and a Root action

`ResealAgentCredentials` is a non-restore write. So `forbid_archived_writes_source()` puts it in the generated policy `forbid-archived-writes`. The condition of that policy is `resource has effective_status && resource.effective_status == "archived"`. `entity Root` has no attributes, so the policy never refuses a question about Root.

- A question at Root is permitted, also when organizations are archived. The reseal must reach their blobs.
- The same question at an archived organization is refused, also for `platform_admin`.
- **PR 2 must therefore ask at Root (`prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000`), and never at the organization of the agent.** Tasks 1 and 2 pin the two halves.

`REFUSED_FOR_AGENT_EGRESS` gets the action, as in SMA-994. Only `Authorize::check` in IAM reads that list. The `IsAuthorized` self-query, which the agent host uses, does not read it (`application/authorize.rs:127`). So the list alone does not protect the agent host RPCs. That is an input for PR 2.

## Review Focus

1. The new role on a question about an archived organization, and on Root while an organization is archived: refused, and permitted. (Tasks 1, 2)
2. The two reseal roles are similar: the holder of one must not have the right of the other. (Tasks 1, 2)
3. An API key whose scope is one organization, with the role at Root: the Root question is permitted, because the role belongs to the account. An `org_admin` of that organization is refused. (Task 2)
4. An operator grants the role at an organization by mistake: IAM refuses the grant with `InvalidScope`. (Task 2)
5. A different branch also moved the revision from 19 to 20: git merges that line with no conflict, and no test sees it. The older policy set can then stay in the database. (Task 4)

## File Structure

| File | Responsibility |
|---|---|
| `rs/crates/libs/paigasus-iam-core/src/authz/action.rs` | The action, its wire name and its classes |
| `rs/crates/libs/paigasus-iam-core/src/authz/schema.rs` | The Cedar declaration of the action |
| `rs/crates/libs/paigasus-iam-core/src/authz/roles.rs` | The role, the revision, the content pin and the decision table |
| `rs/crates/services/paigasus-iam/src/application/roles.rs` | The comment that lists the Root roles |
| `rs/crates/services/paigasus-iam/tests/agent_gateway_authz.rs` | The proof against a real IAM and Postgres |
| `ts/apps/iam-console/app/(console)/orgs/_members/roles.ts` | The label of the role |
| `ts/apps/iam-console/tests/unit/members-roles.test.ts` | The label test |
| `docs/ops/RUNBOOK-external-agents.md` | The role and the reserved policy id, for the operator |

These files from the SMA-994 pattern need **no** change:

- `ts/packages/paigasus-console-core/src/authorize.ts`: `IAM_ACTIONS` holds only the actions that a console page asks about. No page asks this one. SMA-994 did not add its action either. The e2e world of the IAM console copies this list, so it does not change.
- `ts/apps/iam-console/app/(console)/orgs/_members/role-table.ts`: `GRANTABLE_ROLES` has no Root level.
- `docs/ops/RUNBOOK-model-credentials.md`: its section 10 is about the model right. Section 5 (the rotation) changes in PR 3, with the command.
- `docs/ops/RUNBOOK-agent-permissions.md`: its revision 19 and its list of ids are facts about the IAM version with `m0027`.

---

### Task 1: The action, the role and the policy revision

One task, because the content pin fails until the action, the role and the revision agree.

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/action.rs` (variant after line 101; `ALL` 220; `REFUSED_FOR_AGENT_EGRESS` 267; `as_wire` 332; `is_write` 458; `refused_for_agent_egress` 478)
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/schema.rs:44`
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/roles.rs` (revision 109-111; `STARTER_POLICY_IDS` 117-136; hash 148; action const after 304; `system_roles` 378; `template_source` 556)
- Test: the `tests` modules of the same three files

**Interfaces:**
- Produces: `Action::ResealAgentCredentials` with `as_wire() == "ResealAgentCredentials"`, `is_write()` true, `is_restore()` false and `refused_for_agent_egress()` true. The role key `"agent_credential_resealer"`. `const AGENT_CREDENTIAL_RESEALER_ACTIONS: &[Action] = &[Action::ResealAgentCredentials]` (private). `STARTER_POLICY_REVISION: u32 = 20`.

- [ ] **Step 1: Write the failing tests in `action.rs`**

```rust
/// SMA-1045: a holder can replace the credential of an external agent, so the reseal is a
/// non-restore write that an agent egress request must not perform.
#[test]
fn the_agent_reseal_action_is_a_non_restore_write_refused_for_agent_egress() {
    let a = Action::ResealAgentCredentials;
    assert!(a.is_write() && !a.is_restore());
    assert!(a.refused_for_agent_egress());
    assert_eq!(a.as_wire(), "ResealAgentCredentials");
    assert_eq!(Action::parse("ResealAgentCredentials"), Some(a));
    assert!(Action::ALL.contains(&a));
}
```

Also change two tests that exist:
- `the_agent_egress_list_is_pinned` (line 591): add `Action::ResealAgentCredentials` directly after `Action::ResealModelCredentials`.
- `all_covers_every_variant` (lines 691, 706): add the match arm, change 77 to 78, and add `+ 1 SMA-1045 agent credential reseal` to the end of the message.

- [ ] **Step 2: Write the failing test in `schema.rs`**

```rust
/// SMA-1045: the reseal of the agent credentials must be declared in `SCHEMA_SRC`.
#[test]
fn the_agent_reseal_action_validates_against_the_embedded_schema() {
    let src = r#"permit(principal, action == Pgs::Iam::Action::"ResealAgentCredentials", resource);"#;
    assert!(validate_policy(src).is_ok());
}
```

- [ ] **Step 3: Write the failing tests in `roles.rs`**

```rust
/// SMA-1045: a holder can replace the credential of each external agent. So the action is on this
/// Root-only role and on no other listed role. `platform_admin` has it through its every-action template.
#[test]
fn agent_credential_resealer_is_root_only_and_holds_one_action() {
    assert_eq!(role("agent_credential_resealer").unwrap().scope_kinds, vec![NodeKind::Root]);
    assert_eq!(AGENT_CREDENTIAL_RESEALER_ACTIONS, &[Action::ResealAgentCredentials]);
    for r in system_roles() {
        let holds = template_source(&r.key).contains(r#"Pgs::Iam::Action::"ResealAgentCredentials""#);
        assert_eq!(holds, r.key == "agent_credential_resealer", "{}", r.key);
    }
    assert!(forbid_archived_writes_source().contains(r#"Pgs::Iam::Action::"ResealAgentCredentials""#));
}
```

Add these cases to `starter_policy_table`, after the last SMA-994 case (line 1551). Each name ends with `(SMA-1045)`. "Root" is `GrantScope::Root` or `root_prn()`. The grant ids are 1030 to 1039, in this order.

| Granted role and scope | Action | Resource | Expect |
|---|---|---|---|
| `agent_credential_resealer`, Root | `ResealAgentCredentials` | Root | Allow |
| `platform_admin`, Root | `ResealAgentCredentials` | Root | Allow |
| `agent_credential_resealer`, Root | `ResealAgentCredentials` | `uni.org_o` | Allow (the control for the next row) |
| `agent_credential_resealer`, Root | `ResealAgentCredentials` | `uni.archived_org` | Deny |
| `platform_admin`, Root | `ResealAgentCredentials` | `uni.archived_org` | Deny |
| `agent_credential_resealer`, Root | `ResealModelCredentials` | Root | Deny |
| `model_credential_resealer`, Root | `ResealAgentCredentials` | Root | Deny |
| `agent_gateway`, Root | `ResealAgentCredentials` | Root | Deny |
| `org_admin`, `uni.org_o` | `ResealAgentCredentials` | Root | Deny |
| `agent_credential_resealer`, Root | `ManageExternalAgents` | `uni.org_o` | Deny |

- [ ] **Step 4: Run the tests to see them fail**

Run: `cd rs && cargo nextest run -p paigasus-iam-core authz::`
Expected: a compile error, `no variant or associated item named 'ResealAgentCredentials'`.

- [ ] **Step 5: Add the action to `action.rs` and `schema.rs`**

In each list and each `match`, put it directly after `ResealModelCredentials`. The order in `ALL` is a part of the policy content. In `is_write` and in `refused_for_agent_egress` it is in the `true` arm. The doc comment of the variant: "Seal the stored credentials of the external agents to a new gateway key (SMA-1045). A non-restore write. Ask it at `Root` only: `forbid-archived-writes` refuses it on an archived organization. A holder can replace a credential, so only `agent_credential_resealer`, a Root role, and `platform_admin` have it."

- [ ] **Step 6: Add the role to `roles.rs`**

- The const `AGENT_CREDENTIAL_RESEALER_ACTIONS` after `MODEL_CREDENTIAL_RESEALER_ACTIONS`. Its comment says why it is a separate role: the operator token goes to the agent host, and with the model right in it a compromised agent host could replace the vendor keys of all organizations (spec 8.2).
- The key is the **last** entry in `STARTER_POLICY_IDS` and in `system_roles()`. The test `starter_policy_ids_matches_what_starter_policies_actually_produces` needs the same order.
- The role: `scope_kinds: vec![NodeKind::Root]`, `system: true`, description `"Seal the stored credentials of the external agents to a new gateway key (the operator's reseal command)."`
- The arm `"agent_credential_resealer" => AGENT_CREDENTIAL_RESEALER_ACTIONS` in `template_source`.

- [ ] **Step 7: Run the tests to see only the content pin fail**

Run: `cd rs && cargo nextest run --no-fail-fast -p paigasus-iam-core authz::`
Expected: one failure, `starter_policy_content_is_pinned_to_the_declared_revision`. Its message prints the new hash.

- [ ] **Step 8: Set the revision first, then the hash**

Set `STARTER_POLICY_REVISION` to 20. Add this doc paragraph after the paragraph for `19`: "`20`: SMA-1045 added `ResealAgentCredentials` (a non-restore write) and the `agent_credential_resealer` role." Then copy the printed hash to `EXPECTED_STARTER_CONTENT_HASH`.

- [ ] **Step 9: Run the checks**

Run: `cd rs && cargo nextest run -p paigasus-iam-core && cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings`
Expected: all tests pass, and the two linters exit 0. The clippy run also proves that no other crate has an exhaustive `match` over `Action`.

- [ ] **Step 10: Commit**

```bash
git add rs/crates/libs/paigasus-iam-core/src/authz
git commit -m "feat(rs): add the action and the role to reseal agent credentials (SMA-1045)" \
  -m "Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>"
```

---

### Task 2: The proof against a real IAM

**Files:**
- Modify: `rs/crates/services/paigasus-iam/tests/agent_gateway_authz.rs`
- Modify: `rs/crates/services/paigasus-iam/src/application/roles.rs:109-113` (comment only)

**Interfaces:**
- Consumes: the action and the role of Task 1. From the test support: `gateway_key_without_grant(&AppState, &Prn) -> (Uuid, String, String)`, which gives the org id, the key and the account PRN. `state.roles.grant(actor: &Prn, principal_prn: &str, role_key: &str, scope_prn: &str)`. `state.orgs.archive(id: Uuid, actor: &PrincipalId)`.
- Produces: in the test file, `struct World { state: AppState, admin: Prn, ch: Channel, key: String, sa_prn: String, key_scope: String, server: JoinHandle<()> }` and `async fn world() -> Option<World>`. `World` also holds the `TestPostgres` of `start_migrated_postgres` and the value of `start_mock_idp`, because a drop of them ends the database and the identity provider.

- [ ] **Step 1: Move the setup of the test that exists into `world()`**

The assertions of `a_key_of_one_org_with_agent_gateway_at_root_reads_the_routes_of_a_second_org` do not change. `world()` returns `None` when `start_migrated_postgres` does. Extend the `//!` comment: the file also covers the reseal right (SMA-1045).

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test agent_gateway_authz`
Expected: 1 test passes.

- [ ] **Step 2: Write the new test**

Name: `only_the_reseal_role_at_root_gives_the_right_to_reseal_agent_credentials`. `RESEAL` is `"ResealAgentCredentials"`, and `root` is `root_prn().canonical()`. `second` and `second_id` are a second organization, made as in the first test. The assertions, in this order:

```rust
assert!(!allowed(&w.ch, &w.key, &w.sa_prn, RESEAL, &root).await, "no grant");

w.state.roles.grant(&w.admin, &w.sa_prn, "org_admin", &w.key_scope).await.expect("grant org_admin");
assert!(allowed(&w.ch, &w.key, &w.sa_prn, "ManageModels", &w.key_scope).await, "the control: the grant is active");
assert!(!allowed(&w.ch, &w.key, &w.sa_prn, RESEAL, &root).await, "an org_admin");

let refused = w.state.roles.grant(&w.admin, &w.sa_prn, "agent_credential_resealer", &w.key_scope).await;
assert!(matches!(refused, Err(TenancyError::InvalidScope(_))), "the role is for Root only");

w.state.roles.grant(&w.admin, &w.sa_prn, "agent_credential_resealer", &root).await.expect("grant at Root");
assert!(allowed(&w.ch, &w.key, &w.sa_prn, RESEAL, &root).await, "a key with the scope of one org");
assert!(!allowed(&w.ch, &w.key, &w.sa_prn, "ResealModelCredentials", &root).await, "not the vendor keys");

w.state.orgs.archive(second_id, &PrincipalId::from_prn(w.admin.clone())).await.expect("archive the second org");
assert!(allowed(&w.ch, &w.key, &w.sa_prn, RESEAL, &root).await, "Root is never archived");
assert!(!allowed(&w.ch, &w.key, &w.sa_prn, RESEAL, &second).await, "an archived org refuses the write");
```

Import `paigasus_iam::application::error::TenancyError`.

- [ ] **Step 3: Prove that the test can fail**

Task 1 already added the feature, so the first run passes. Temporarily change the grant at Root to the role `model_credential_resealer`, and run the command of step 1.
Expected: FAIL at `"a key with the scope of one org"`. Then put the role back with an edit, not with `git checkout`.

- [ ] **Step 4: Correct the comment of `authorize_grant_of`**

The comment lists the other Root roles. The list becomes `tool_policy_reader`, `model_credential_resealer`, `agent_gateway` and `agent_credential_resealer`. Add the sentence "`agent_credential_resealer` holds only `ResealAgentCredentials`." The rule stays correct: none of them holds `GrantRole`.

- [ ] **Step 5: Run the checks**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test agent_gateway_authz --test authz_bootstrap --test authz_agent_scope --test docker_preflight && cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings`
Expected: all tests pass with Docker, and the linters exit 0. `authz_bootstrap` seeds each role and policy. `authz_agent_scope` refuses each role other than `agent_user` at an agent.

- [ ] **Step 6: Commit**

```bash
git add rs/crates/services/paigasus-iam/tests/agent_gateway_authz.rs \
  rs/crates/services/paigasus-iam/src/application/roles.rs
git commit -m "test(rs): prove the right to reseal agent credentials with a real IAM (SMA-1045)" \
  -m "Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>"
```

---

### Task 3: The label in the IAM console

**Files:**
- Modify: `ts/apps/iam-console/app/(console)/orgs/_members/roles.ts:34`
- Test: `ts/apps/iam-console/tests/unit/members-roles.test.ts:36`

**Interfaces:**
- Consumes: the role key of Task 1.
- Produces: `roleLabel('agent_credential_resealer') === 'Agent credential resealer'`.

- [ ] **Step 1: Write the failing test.** Add `agent_credential_resealer: 'Agent credential resealer',` to the table of `labels every starter role and returns an unknown key as it is`, after the `model_credential_resealer` row.

- [ ] **Step 2: Run it to see it fail**

Run: `pnpm -C ts/apps/iam-console exec vitest run tests/unit/members-roles.test.ts tests/unit/role-table.test.ts`
Expected: FAIL, `expected 'agent_credential_resealer' to be 'Agent credential resealer'`. `role-table.test.ts` passes: it reads the new Rust role and finds only the scope kind Root.

- [ ] **Step 3: Add the same row to `ROLE_LABELS`**, after `model_credential_resealer`.

- [ ] **Step 4: Run the checks**

Run: the command of step 2, then `moon run iam-console-ts:typecheck iam-console-ts:lint iam-console-ts:fmt`
Expected: PASS, exit 0.

- [ ] **Step 5: Commit**

```bash
git add "ts/apps/iam-console/app/(console)/orgs/_members/roles.ts" ts/apps/iam-console/tests/unit/members-roles.test.ts
git commit -m "feat(ts): label the role agent_credential_resealer in the IAM console (SMA-1045)" \
  -m "Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>"
```

---

### Task 4: The runbook, the free revision and the full gates

**Files:**
- Modify: `docs/ops/RUNBOOK-external-agents.md`, a new subsection after "The account for the link to the agent host" (line 43)
- Modify, only if step 3 needs it: `rs/crates/libs/paigasus-iam-core/src/authz/roles.rs`

- [ ] **Step 1: Add the subsection `### The role to seal the agent credentials again`** with exactly these facts:

  - The role `agent_credential_resealer` holds only the action `ResealAgentCredentials`. You can grant it only at Root. `platform_admin` also has the action.
  - A holder can replace the credential of each external agent. Give the role only to a service account of one key rotation. Never give it to the account of a gateway or to the account of the link (`agent_gateway`).
  - The role is separate from `model_credential_resealer`. Use a different service account for each of the two roles, because a role belongs to the account and not to the API key.
  - No service asks for this action yet. The agent host will use it (SMA-1045).
  - Before you upgrade IAM, look for a policy of your own with the id `agent_credential_resealer`. IAM does not start when it finds one. See `operator_collision` in `RUNBOOK-observability.md`.

- [ ] **Step 2: Commit** with the header `docs(repo): describe the role agent_credential_resealer (SMA-1045)` and the trailer.

- [ ] **Step 3: Check that the revision is free.** Do this now, and again immediately before the merge.

Run: `git fetch origin main && git show origin/main:rs/crates/libs/paigasus-iam-core/src/authz/roles.rs | grep 'STARTER_POLICY_REVISION: u32'`

- It prints 19: 20 is free. Nothing changes.
- It prints 20 or more: merge `origin/main` with the message `chore(repo): merge main (SMA-1045)`. Set the revision to the value of `main` plus one. Keep the doc paragraph of each revision, and change the number in the paragraph of SMA-1045. Do not use the hash of either side. Run `cargo nextest run -p paigasus-iam-core authz::` and copy the printed hash. Correct the count of 78 if `main` also added an action.

Do not trust a clean merge. Two branches that both change 19 to 20 give no conflict on that line. Only the hash line has a conflict, and the pin test cannot see a revision that did not move. With an equal revision, an older pod can write its policy set over the new one.

- [ ] **Step 4: Run the full gate graph.** Write the script `sma-1045-pr1-gates.sh` in the scratch directory of your session, not in the repository. Run it with `/bin/bash`, in the background.

```bash
#!/bin/bash
set -uo pipefail
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH" PROTO_REPORTER=text
cd /Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-1045 || exit 1
moon ci :build :test :lint :fmt :deny :osv :machete :actionlint :typecheck :breaking \
  :affected-smoke :parity-corpus-drift :next-env-drift :wasm-getrandom-free \
  :redis-connect-single-site :iam-docker-policy-single-site :error-code-single-site \
  :http-extractor-envelope :input-liveness :promtool :observability-drift \
  :nats-permissions :release-parity :release-parity-py :release-parity-ts \
  :publish-metadata :version-lockstep :workflow-credentials :pyo3-stub-drift :ruff-ci \
  :next-public-free :helm-render :moon-diagnosis-exec :wasm-lockstep :sandbox-e2e :test-e2e \
  --base origin/main --include-relations
echo "moon ci rc=$?"
```

Before you run it, compare the targets with the block between the `ci-targets` markers in the root `CLAUDE.md`. That block is the source.
Expected: `moon ci rc=0`. On this Mac no single bash runs every gate ("This development Mac only" in `CLAUDE.md`). Run each gate that fails for its bash version again, directly, with the other bash. For a different failure, first copy the files of step 0 of the diagnosis procedure in `CLAUDE.md`. Report each gate that did not run.

- [ ] **Step 5: Write the text for the PR body** in your report, for the changelog of the next IAM release: the new action and role, the starter policy revision, and the reserved policy id. State that no RPC, no migration and no contract changes.
