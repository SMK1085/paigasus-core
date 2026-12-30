# The model setting "Ask for usage" in IAM (SMA-1124) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Store the boolean `ask_stream_usage` for each model, and send it to the gateway with the
routes. It is off by default, and nothing uses it yet.

**Architecture:** The field follows `api_support` (SMA-1029): one column, one optional field in the put
request, one effective value for the reads. The gateway loads it into `RouteModel` and does not act on
it.

**Tech Stack:** protobuf with buf, Rust (tonic, prost, SeaORM), PostgreSQL.

**Spec:** `docs/superpowers/specs/2026-12-29-sma-988-gateway-usage-record-design.md`, section 3a, "The
field in IAM".

**Order: SMA-1124 after SMA-1121.** Both change `contracts/proto/paigasus/iam/v1/models.proto`, the
generated `iam/v1` files, `grpc/models.rs`, `http/models.rs`, `pg_model_registry.rs` and
`tests/support/model_iam.rs` of the gateway. You can build this plan at the same time. Merge it second:
rebase on `main`, take the generated files of `main`, and generate again. Do not merge generated files
by hand. SMA-1122 can also touch `RouteModel` literals in gateway tests. The second one to merge
rebases. SMA-1123 is independent.

## Global Constraints

- Write only the key SMA-1124 in commit messages and in the pull request. Do not write the key of the
  parent issue. Linear closes a parent on the first pull request that names it.
- **Out of scope:** the request edit and the answer filter in the gateway, and the checkbox in the
  gateway console. A later sub-issue brings them. No file under `ts/apps/` changes.
- Each new source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Commit messages: `feat(contracts): …` or `feat(rs): …`, each line 100 characters or less, with the
  attribution trailer of your session. No `--no-verify`, no amend followed by reset.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- **Migration `m0028` belongs to this plan.** If `main` already has an `m0028`, use the next number and
  change each place of this plan that names it.
- **Do not change** `STARTER_POLICY_REVISION`, an action or a role. SMA-1121 owns that change. The right
  is the existing `ManageModels` at the owner scope of the model.
- Generate only with `moon run contracts:generate --force`. Never run a bare `buf generate`. If
  `ts/packages/paigasus-proto/src/generated/google/rpc/error_details_pb.ts` is deleted after a run,
  restore it with `git checkout -- <file>` and generate again later.
- `contracts:breaking` reads `../.git`, which is a file in a git worktree. In a worktree, run this in
  `contracts/`: `buf breaking --against "$(git rev-parse --path-format=absolute
  --git-common-dir)#branch=main,subdir=contracts"`. The local `main` must be up to date.
- Gates that this plan touches: `contracts:lint`, `contracts:fmt`, `contracts:breaking` (additive), the
  codegen drift check of `ci.yml`. Gates that must stay as they are: `repo:error-code-single-site` (use
  the existing `model-field-invalid`), `repo:pyo3-stub-drift`, `repo:helm-render`,
  `repo:observability-drift`, `repo:input-liveness` (no configuration key).

## Parallel task map

| Wave | Tasks | Reason |
|---|---|---|
| 1 | 1 contract | No dependency |
| 2 | 2 column and core type | Uses Task 1 for the full build |
| 3 | 3 write path, 4 read path and gateway load | Both use Task 2. Both edit `grpc/models.rs` and `http/models.rs`, so run 3 before 4 when one worktree is used |
| 4 | 5 runbook and full check | Needs all |

## Review Focus

1. An older console that sends no field: the stored `true` must stay. Task 3.
2. A model that moves from an OpenAI key to an `anthropic` key and back. Tasks 3 and 4.
3. An older IAM pod that writes a model during a rolling update. Task 2.
4. All four reads give the same value: list, routes, scope routes, put answer. Task 4.

---

### Task 1: The contract

**Files:**
- Modify: `contracts/proto/paigasus/iam/v1/models.proto`
- Test: `rs/crates/libs/paigasus-proto/tests/model_ask_stream_usage.rs` (new)
- Generated: the three `generated/` directories

**Interfaces:**
- Produces: `bool ask_stream_usage = 13;` in `Model`, `bool ask_stream_usage = 12;` in `RouteModel`,
  `optional bool ask_stream_usage = 10;` in `PutModelRequest`. `AvailableModel` does not change.
- The comments say: the gateway adds `stream_options.include_usage` to a chat stream of this model. The
  value is always false for an `anthropic` credential. In the put request, absent keeps the stored value
  on an update and gives false on a create.

- [ ] **Step 1: Write the failing test**

```rust
use paigasus_proto::paigasus::iam::v1::{Model, PutModelRequest, RouteModel};

#[test]
fn the_setting_is_off_and_absent_by_default() {
    assert!(!Model::default().ask_stream_usage);
    assert!(!RouteModel::default().ask_stream_usage);
    assert_eq!(PutModelRequest::default().ask_stream_usage, None);
}
```

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-proto`. Expected: a compile error.
- [ ] **Step 3: Implement.** Generate. Then run `cargo check --workspace --all-targets`. In production
  mappings, set `ask_stream_usage: false` for now, because Task 4 fills it. In tests, add
  `..Default::default()`.
- [ ] **Step 4: Verify** with the test, `cargo check --workspace --all-targets` and
  `moon run contracts:lint contracts:fmt contracts:breaking`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(contracts): add ask_stream_usage to the model messages (SMA-1124)`

---

### Task 2: The column and the core types

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/adapters/persistence/migration/m0028_model_ask_stream_usage.rs`
- Modify: `migration/mod.rs`, `adapters/persistence/entities/model.rs`,
  `adapters/persistence/pg_model_registry.rs`, `application/fakes.rs` (all in
  `rs/crates/services/paigasus-iam/src/`)
- Modify, in `rs/crates/libs/paigasus-iam-core/src/model_registry/`: `mod.rs`, `ports.rs`,
  `api_support.rs`, `resolve.rs`
- Modify: each full literal of `ModelRow` and `RouteModel` in IAM and in the gateway. The compiler names
  them.
- Test: `api_support.rs`, `rs/crates/services/paigasus-iam/tests/model_registry_pg.rs`

**Interfaces:**
- Produces: `ModelRow.ask_stream_usage: bool` and `RouteModel.ask_stream_usage: bool`. Both hold the
  **stored** value, as `api_support` does.
- Produces, in `paigasus_iam_core::model_registry`, beside `effective_api_support`:

```rust
/// The value that applies to a model. It is always `false` for `anthropic`, which reports its usage anyway.
pub fn effective_ask_stream_usage(provider: ModelProvider, stored: bool) -> bool;
```

- SQL of `up`: `SET LOCAL lock_timeout = '5s';`, then
  `ALTER TABLE model ADD COLUMN ask_stream_usage boolean NOT NULL DEFAULT false;`. The `down` drops the
  column. The doc comment follows `m0026` and names the rollback hazard and the runbook section 4.7.
- The default makes an insert of an older IAM pod valid. `upsert_model_in` must write the column in the
  insert list **and** in the `DO UPDATE` list.

- [ ] **Step 1: Write the failing tests**

```rust
// api_support.rs
#[test]
fn ask_stream_usage_is_never_on_for_anthropic() {
    assert!(!effective_ask_stream_usage(ModelProvider::Anthropic, true));
    for provider in [ModelProvider::OpenAi, ModelProvider::OpenAiCompatible] {
        assert!(effective_ask_stream_usage(provider, true));
        assert!(!effective_ask_stream_usage(provider, false));
    }
}
// model_registry_pg.rs (Docker): the_ask_stream_usage_column_round_trips
// Insert with true, read, update to false, read. Read the raw column each time.
assert_eq!((stored(&db, id).await, listed.ask_stream_usage, routed.ask_stream_usage), (true, true, true));
assert_eq!(stored(&db, id).await, false);
// model_registry_pg.rs (Docker): a_row_of_an_older_version_reads_false
// Go down to m0027 with steps_down_to("m0027_role_grant_agent_scope"), insert a model with raw SQL, go up.
assert!(!read.ask_stream_usage);
```

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-iam-core api_support`. Expected: a compile error.
- [ ] **Step 3: Implement.** Register the migration after `m0027`. In the `RouteModel` that the gateway
  builds in `adapters/model_source/iam.rs`, set `m.ask_stream_usage` now. In test literals, set `false`.
- [ ] **Step 4: Run** the core tests, `cargo check --workspace --all-targets`, and
  `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test model_registry_pg --test
  authz_agent_scope`. The second suite counts the migrations above `m0026`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): store ask_stream_usage for each model (SMA-1124)`

---

### Task 3: The write path

**Files:**
- Modify and test, in `rs/crates/services/paigasus-iam/src/`: `application/models/models.rs`,
  `adapters/grpc/models.rs` (put), `adapters/http/dto.rs`, `adapters/http/models.rs` (put)

**Interfaces:**
- Consumes: `ModelRow.ask_stream_usage` (Task 2), `PutModelRequest.ask_stream_usage` (Task 1).
- Produces: `ModelInput.ask_stream_usage: Option<bool>` and, in `PutModelBody`,
  `#[serde(default)] pub ask_stream_usage: Option<bool>`.
- Produces: `ModelView::ask_stream_usage(&self) -> bool`, the effective value, beside
  `ModelView::api_support`.
- Rules:

| Input | `openai`, `openai_compatible` | `anthropic` |
|---|---|---|
| absent, create | stores `false` | stores `false` |
| absent, update | keeps the stored value | keeps the stored value, the reads give `false` |
| `Some(false)` | stores `false` | stores `false` |
| `Some(true)` | stores `true` | `TenancyError::ModelFieldInvalid { field: "ask_stream_usage" }`, and nothing is written |

- `audit_detail` gets the key `"ask_stream_usage"` with the stored value.

- [ ] **Step 1: Write the failing tests** in the test module of `application/models/models.rs`, one for
  each cell of the table, and these:

```rust
// a_provider_change_hides_and_keeps_the_setting
// put openai with Some(true); put the anthropic credential with None; put openai again with None
assert!(!anthropic_view.ask_stream_usage());
assert!(openai_again.ask_stream_usage());
// the_audit_row_holds_the_setting
assert_eq!(audit.detail["ask_stream_usage"], serde_json::json!(true));
```

In `dto.rs`, assert that a body without the key gives `None`, and that a text value gives a decode error.

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-iam models`. Expected: a compile error.
- [ ] **Step 3: Implement.** Put the check beside the check of `api_support`, inside the same
  transaction and before the write.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit.** `feat(rs): let an administrator set ask_stream_usage (SMA-1124)`

---

### Task 4: The read path and the load into the gateway

**Files:**
- Modify, in `rs/crates/services/paigasus-iam/src/`: `adapters/grpc/models.rs` (`model_to_pb`,
  `route_models_to_pb`, `route_model_to_pb`), `adapters/http/models.rs` (`model_json`,
  `route_model_json`)
- Test: `rs/crates/services/paigasus-iam/tests/grpc_models.rs`, `tests/http_models.rs`,
  `rs/crates/services/paigasus-gateway/tests/model_source_iam.rs`

**Interfaces:**
- Consumes: `ModelView::ask_stream_usage` (Task 3), `effective_ask_stream_usage` (Task 2).
- Produces: the **effective** value on each wire message. In JSON the key `ask_stream_usage` is always
  there, with `true` or `false`.
- Produces for a later sub-issue: `ResolvedRoute.model.ask_stream_usage` in the gateway. No gateway code
  reads it here.

- [ ] **Step 1: Write the failing tests**

```rust
// grpc_models.rs (Docker), in the form of a_provider_change_hides_and_shows_api_support_in_all_four_reads
// put_model with Some(true), then read the put answer, ListModels, the org routes and the scope routes
assert_eq!([put, listed, routed, scoped], [true; 4]);
// put_model with Some(true) for an anthropic credential
assert_eq!(field_of(&status), Some("ask_stream_usage"));
// http_models.rs (Docker)
assert_eq!(read["ask_stream_usage"], serde_json::json!(true));
assert_eq!((status, body["code"].as_str()), (StatusCode::BAD_REQUEST, Some("model-field-invalid")));
// model_source_iam.rs in the gateway: the fake IAM sends true for one model and nothing for the other
assert!(routes.models["asks"].model.ask_stream_usage);
assert!(!routes.models["plain"].model.ask_stream_usage);
```

Use the helpers of each file for the field and for the error code.

- [ ] **Step 2: Run** `cargo nextest run -p paigasus-gateway --test model_source_iam` and
  `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test grpc_models --test http_models`.
  Expected: the new IAM cases FAIL. The gateway case can pass already, because Task 2 set the field.
- [ ] **Step 3: Implement.** `route_models_to_pb` finds the provider of each model through its
  credential, as it does for `api_support`.
- [ ] **Step 4: Run again.** Expected: PASS. Also run the size test
  `the_routes_of_one_project_caller_fit_the_gateway_decode_limit`, with `true` in its fixture.
- [ ] **Step 5: Commit.** `feat(rs): send ask_stream_usage with the model routes (SMA-1124)`

---

### Task 5: Runbook and the full check

**Files:**
- Modify: `docs/ops/RUNBOOK-model-credentials.md`: a new section 4.7 "Roll back IAM over m0028", after 4.6

- [ ] **Step 1: Write section 4.7** in the form of 4.6. It holds the query that records the values
  (`SELECT id FROM model WHERE ask_stream_usage;`) and the SQL:

```sql
BEGIN;
ALTER TABLE model DROP COLUMN IF EXISTS ask_stream_usage;
DELETE FROM seaql_migrations WHERE version = 'm0028_model_ask_stream_usage';
COMMIT;
```

  Say that a rollback below `m0026` needs section 4.7 first, then 4.6. Say that the gateway does not use
  the setting yet, and that an older gateway ignores it.
- [ ] **Step 2: Full check, after the rebase on a `main` that holds SMA-1121**

```bash
moon run contracts:lint contracts:fmt contracts:breaking
moon run contracts:generate --force && git status --short   # no change
(cd rs && cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings)
(cd rs && cargo nextest run -p paigasus-proto -p paigasus-iam-core -p paigasus-gateway -p paigasus-agent-host)
(cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam)
for p in proto sdk console-core; do pnpm -C ts/packages/paigasus-$p exec tsc --noEmit && pnpm -C ts/packages/paigasus-$p exec vitest run; done
pnpm -C ts/apps/gateway-console exec tsc --noEmit && pnpm -C ts/apps/gateway-console exec vitest run
(cd py && uv run pytest packages/paigasus-proto)
moon run repo:error-code-single-site
```

Expected: all green. If `tsc` names a full `Model` literal in `console-core/testing/`, add
`askStreamUsage: false` there and name the file in the pull request.
- [ ] **Step 3: Commit.** `docs(repo): add the rollback of the ask_stream_usage column (SMA-1124)`
