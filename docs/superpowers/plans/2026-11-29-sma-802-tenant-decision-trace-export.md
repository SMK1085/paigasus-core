# Tenant decision trace export Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An org admin downloads the Dogwood tool decision trace of the org from the gateway console, with the warnings of the CLI, and IAM audits every attempt that reaches it.

**Architecture:** Two PRs. PR 1 (Part 1) adds the IAM read side: the `ExportToolDecisions` action, the `allowed` audit outcome with its partition, and the NATS identity `gateway-decision-exporter`. PR 1 writes no `allowed` row. PR 2 (Part 2) adds the writer: the self-only `AuthorizeAudited` RPC, the gateway route `GET /v1/decisions/trace` over a `DecisionSource` port and the existing pure `export()`, and the console BFF route and page.

**Tech Stack:** Rust 2024 (axum, tonic, prost, sea-orm, async-nats 0.52, cedar-policy), protobuf + buf, Postgres partitions, NATS JetStream, Next.js 16 + vitest (gateway-console), Moon 2.6.6.

**Spec:** `docs/superpowers/specs/2026-11-29-sma-802-tenant-decision-trace-export-design.md` (revision 2). Decisions D1-D24 in its §7 are settled.

## Global Constraints

- Every new source file opens with `// SPDX-License-Identifier: Apache-2.0` (`#` for shell, TOML, Python).
- Rust crates: edition 2024, rust-version 1.95. `cargo clippy --workspace -- -D warnings` is a hard gate: do not add an item in one task that only a later task uses, unless it is `pub` and this task's test uses it.
- Commits: conventional, with a scope from `rs, py, ts, contracts, ci, docs, deps, release, repo, claude, workspace`. Every message ends with the line `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. No line in a commit body starts with `#NNN`.
- **Part 1 commits, the PR 1 title and the PR 1 body never contain the string `SMA-802`** (the Linear stacked-PR rule). Code comments may name it. Part 2 commits may name it.
- Every shell command first runs `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Rust commands run in `rs/`. TS tests run through Moon (`moon run gateway-console-ts:test`), never `pnpm --filter … test`.
- A `.proto` edit is followed by `buf format -w` in `contracts/` and `moon run contracts:generate`. Commit the generated Rust, Python and TS files with the proto.
- IAM and gateway integration tests need Docker. For a filtered nextest run, set `PAIGASUS_REQUIRE_DOCKER=1`, or a Docker-less run passes in silence.
- Values from the spec, verbatim: `ExportToolDecisions`; `STARTER_POLICY_REVISION` 9 → 10; outcome wire string `"allowed"`; partition `audit_log_allowed` `FOR VALUES IN ('allowed')`; identity `gateway-decision-exporter`, inbox `_INBOX_GW_EXP`; `--js-consumer` 16 → 32; `detail` at most 8 keys, key at most 64 bytes, value at most 512 bytes; filter values at most 512 bytes; route `GET /v1/decisions/trace`; `[decision_log.export]` keys `url`, `creds_file`, `ca_file`, `max_events`, `max_range_days` (default 30, 1..=30), `max_concurrent` (default 2, ≥ 1), `timeout_secs` (default 60, ≥ 1); `Retry-After: 10`; console warning text "Decisions of the last 10 minutes can be missing, because the relay to NATS is asynchronous."; BFF route `POST /gateway/api/decision-trace`; BFF header timeout 75 s; file name `decision-trace-<org-uuid>-<since>-<until>.trace` with `YYYYMMDDTHHMMSSZ` times; 403 copy "You do not have permission to export the decision trace of this org."; 404 copy "The decision trace export is not available on this gateway."
- Decisions this plan takes inside the spec's "left to the builder" list (§8): capability `CAPABILITY_GATEWAY_DECISION_TRACE = 8`, wire key `gateway.decision.trace`; IAM audit insert time limit 2 s; consumer `inactive_threshold` 5 s; JSON field names as in the spec §5.7 example.

## Review Focus

1. A query time with an offset sent with a literal `+` (`since=2026-11-01T02:00:00+02:00`, not encoded) and the same time sent as `%2B02:00` must give the same instant and a 200. A plain form decoder turns `+` into a space and refuses it. Test: Task 17, `a_plus_offset_parses_encoded_and_not_encoded`.
2. A `principal` filter with an upper-case UUID or another spelling of the same PRN must select the same lines as the canonical spelling, not 0 lines. Test: Task 11, `a_principal_filter_is_canonical`.
3. A client that disconnects during the NATS read (the BFF aborts the fetch) must leave no consumer on the server and must release the org slot and the permit, so that the next export of that org does not get 429. Tests: Task 12, `a_dropped_read_deletes_its_consumer`; Task 16, `a_dropped_export_releases_the_org_slot_and_the_permit`.
4. An empty range (no decision in it) must give 200 with `lines: 0` and `trace: ""`, and the page must still save a file with the correct name and show "0 lines". Tests: Task 16, `an_empty_range_is_a_200_with_no_lines`; Task 19, `an_empty_trace_saves_an_empty_file`.
5. A gateway error body that is not JSON (for example an HTML 502 from the ingress) must give a BFF error with the generic scrubbed message and the upstream status class, and must not throw. Test: Task 18, `a_non_json_gateway_error_is_scrubbed`.

---

# Part 1 — PR 1: IAM read side and the NATS identity

PR 1 title (no issue key): `feat(rs): add the ExportToolDecisions action, the allowed audit outcome and the decision exporter NATS identity`.
PR 1 body: describe the three parts, state "This PR writes no `allowed` audit row. The writer follows in a second PR, which must deploy only after every IAM replica runs this one.", and record the rollback result of Task 1 Step 6. Do not name the issue key. See the open point on the branch name in Task 6.

### Task 1: The `ExportToolDecisions` action, starter revision 10

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/action.rs` (enum at :13; `ALL` near :151; `as_wire` arms :180-230; `is_write` read block :251-270; `all_covers_every_variant` :347 with the count assert `57`)
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/schema.rs` (`SCHEMA_SRC` action list :11-33)
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/roles.rs` (`STARTER_POLICY_REVISION` :81 and its doc block :44-80; `EXPECTED_STARTER_CONTENT_HASH` :111; `ORG_ADMIN_ACTIONS` :130-165; role-matrix `Case` table, SMA-852 block from :1001)
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/engine.rs` (tests only)
- Test: `rs/crates/services/paigasus-iam/tests/authz_bootstrap.rs`

**Interfaces:**
- Consumes: nothing.
- Produces: `Action::ExportToolDecisions` with `as_wire() == "ExportToolDecisions"`, `is_write() == false`. `STARTER_POLICY_REVISION == 10`.

- [ ] **Step 1: Write the failing tests**

In `action.rs` tests, a one-action test in the style of `the_recompile_action_is_classified_and_round_trips` (:509):

```rust
#[test]
fn the_export_tool_decisions_action_is_a_read_and_round_trips() {
    assert_eq!(Action::ExportToolDecisions.as_wire(), "ExportToolDecisions");
    assert_eq!(Action::parse("ExportToolDecisions"), Some(Action::ExportToolDecisions));
    assert!(!Action::ExportToolDecisions.is_write());
    assert!(Action::ALL.contains(&Action::ExportToolDecisions));
}
```

Change the `all_covers_every_variant` count assert from 57 to 58 and add the arm. In `schema.rs` tests, add `ExportToolDecisions` to the "must be declared in SCHEMA_SRC" list. In the `roles.rs` role-matrix table, add four `Case` rows (pick grant ids above the current maximum):

- `"org_admin allows ExportToolDecisions on its own org"`: `org_admin` on `uni.org_o`, resource `uni.org_o`, expect Allow.
- `"org_member denies ExportToolDecisions"`: `org_member` on `uni.org_o`, resource `uni.org_o`, expect Deny.
- `"org_admin of org O denies ExportToolDecisions on another org"`: `org_admin` on `uni.org_o`, resource `uni.org_other`, expect Deny.
- `"platform_admin allows ExportToolDecisions"`: copy an existing `platform_admin` row, expect Allow.

In `engine.rs` tests, the rollback proxy (see Step 6):

```rust
#[test]
fn a_template_that_names_an_action_absent_from_the_schema_compiles_and_decides() {
    // An org_admin-shaped template that also names Pgs::Iam::Action::"FutureAction",
    // which SCHEMA_SRC does not declare. This is what an IAM binary at revision N
    // meets when the stored row is at revision N+1.
    let compiled = PolicyEngine::compile(&[template_doc_with_future_action()], &[org_admin_grant()]).expect("compiles");
    let d = PolicyEngine::decide(&compiled.policy_set, &slice_for_org_o(), &req(Action::GetOrganization));
    assert_eq!(d.effect, Effect::Allow);
}
```

In `authz_bootstrap.rs`, after `reconcile_system_converges_a_code_change_without_reporting_an_edit` (:285) and in its style:

```rust
#[tokio::test]
async fn a_revision_9_org_admin_converges_to_revision_10_with_export_tool_decisions() {
    // seed the org_admin starter row at revision 9 with source that lacks ExportToolDecisions
    // run reconcile_system
    assert_eq!(stored.revision, 10);
    assert!(stored.source.contains("\"ExportToolDecisions\""));
}
```

- [ ] **Step 2: Run the tests, expect FAIL**

Run: `cd rs && cargo nextest run -p paigasus-iam-core the_export_tool_decisions_action all_covers_every_variant`
Expected: FAIL to compile, `no variant named ExportToolDecisions`.

- [ ] **Step 3: Implement the action**

- `action.rs`: the variant with a doc line ("Read the tool decision trace of an org, SMA-802. Audited on allow too."), the `ALL` entry in schema order, the `as_wire` arm, the arm in the `is_write` read block (`=> false`).
- `schema.rs`: add `ExportToolDecisions` to the action list before `appliesTo`. Do not change `appliesTo` (it stays all four resource types; Part 2 enforces the org kind in the RPC).
- `roles.rs`: add `Action::ExportToolDecisions` as the last entry of `ORG_ADMIN_ACTIONS`. Set `STARTER_POLICY_REVISION` to `10`, with the doc line ``/// `10`: SMA-802 added `ExportToolDecisions` to `org_admin`.`` after a `///` blank line. `platform_admin` needs no edit (its template has no action list). The forbid list is generated from `is_write()`, so it does not change.

- [ ] **Step 4: Update the pinned hash**

Run: `cd rs && cargo nextest run -p paigasus-iam-core starter_policy_content_is_pinned_to_the_declared_revision`
Expected: FAIL, and the message prints the new hash. Paste it into `EXPECTED_STARTER_CONTENT_HASH` (`roles.rs:111`). Run again, expect PASS.

- [ ] **Step 5: Run the tests, expect PASS**

Run: `cd rs && cargo nextest run -p paigasus-iam-core && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test authz_bootstrap`
Expected: PASS.

- [ ] **Step 6: Record the rollback result**

The engine compiles stored templates with `Template::parse` and no schema validation (`engine.rs:71-99`), and `classify_starter_policy` defers to a stored revision that is higher than the binary's (`reconcile.rs:208-212`, test `reconcile_system_defers_to_a_newer_revision`). The engine test of Step 1 shows the same code path with an unknown action. Write the result in a scratch note for the PR 1 body: "An IAM binary at revision 9 loads a stored revision-10 `org_admin` template that names `ExportToolDecisions`: the reconcile defers, the template compiles, and other decisions are unchanged. IAM can roll back past this release." If the engine test does not pass as written, the PR body says instead that IAM cannot roll back past this release, and names the error.

Note: `ts/apps/iam-console/tests/e2e/support/world.ts` `ALL_ACTIONS` does NOT change. Its test compares it with `IAM_ACTIONS` (`ts/packages/paigasus-console-core/src/authorize.ts:47-76`), the hand list of actions that the console asks `mayI` about. The console asks no question about `ExportToolDecisions` (D23).

- [ ] **Step 7: Commit**

```bash
git add rs/crates/libs/paigasus-iam-core/src/authz rs/crates/services/paigasus-iam/tests/authz_bootstrap.rs
git commit -m "feat(rs): add the ExportToolDecisions read action to org_admin at starter revision 10" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 2: `AuditOutcome::Allowed` and the outcome filter

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/audit.rs:9-27` (enum, `as_str`, `parse`) and its test `outcome_roundtrips_through_wire_strings` (:64-70)
- Test: `rs/crates/services/paigasus-iam/tests/grpc_audit.rs`, `rs/crates/services/paigasus-iam/tests/http_audit.rs`, `rs/crates/services/paigasus-iam/tests/audit_log_pg.rs`

**Interfaces:**
- Consumes: nothing.
- Produces: `AuditOutcome::Allowed`, `as_str() == "allowed"`, `AuditOutcome::parse("allowed") == Some(Allowed)`.

- [ ] **Step 1: Write the failing tests**

- `audit.rs`: extend the round-trip test array to `[Committed, Denied, Allowed]` and add `assert_eq!(AuditOutcome::parse("allowed"), Some(AuditOutcome::Allowed));`.
- `audit_log_pg.rs`: `an_allowed_row_round_trips_through_the_store` — `record_out_of_band` an entry with `outcome: Allowed`, then `query(&AuditFilter { outcome: Some(Allowed), .. })` returns exactly that entry (this proves `model_to_entry`, `pg_audit_log.rs:108-109`, reads it).
- `grpc_audit.rs` and `http_audit.rs`: `list_audit_entries_filters_on_allowed` — seed one committed, one denied and one allowed row through `audit_sink().record_out_of_band`; a list with `outcome: "allowed"` returns only the allowed row.

- [ ] **Step 2: Run, expect FAIL**

Run: `cd rs && cargo nextest run -p paigasus-iam-core outcome_roundtrips`
Expected: FAIL, `no variant named Allowed`.

- [ ] **Step 3: Implement**

Add the variant, the `as_str` arm `"allowed"`, the `parse` arm. The gRPC parser (`grpc/audit.rs:59-64`), the HTTP parser (`http/audit.rs:53`), the store filter (`pg_audit_log.rs:192-193`) and the metric label (`pg_audit_log.rs:129-131`) all go through `as_str`/`parse`, so they need no edit. Until Task 3 lands, an `allowed` row goes to `audit_log_other`; the tests still pass.

- [ ] **Step 4: Run, expect PASS**

Run: `cd rs && cargo nextest run -p paigasus-iam-core && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test audit_log_pg --test grpc_audit --test http_audit`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/libs/paigasus-iam-core/src/audit.rs rs/crates/services/paigasus-iam/tests/audit_log_pg.rs rs/crates/services/paigasus-iam/tests/grpc_audit.rs rs/crates/services/paigasus-iam/tests/http_audit.rs
git commit -m "feat(rs): read and filter the allowed audit outcome" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 3: Migration `m0017` — the `audit_log_allowed` partition

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/adapters/persistence/migration/m0017_audit_log_allowed.rs`
- Modify: `rs/crates/services/paigasus-iam/src/adapters/persistence/migration/mod.rs` (mod lines :5-20, `migrations()` vec :26-43)
- Test: `rs/crates/services/paigasus-iam/tests/audit_log_partition_pg.rs`

**Interfaces:**
- Consumes: `m0008_partition_audit_log::{month_leaf_ddl, AUDIT_PARTITION_LOCK_KEY}` (make `month_leaf_ddl` `pub(crate)` if it is private).
- Produces: tables `audit_log_allowed` (LIST partition, RANGE by `occurred_at`), `audit_log_allowed_default`, and monthly leaves `audit_log_allowed_YYYY_MM` for the current month and the next one.

- [ ] **Step 1: Write the failing tests**

In `audit_log_partition_pg.rs`, with its helpers `physical_leaf` (:30) and `row` (:40):

```rust
#[tokio::test]
async fn m0017_routes_an_allowed_row_to_its_monthly_leaf() {
    // insert a row with outcome 'allowed' and occurred_at in the current month
    assert_eq!(physical_leaf(&db, id).await, format!("audit_log_allowed_{y}_{m:02}"));
}

#[tokio::test]
async fn m0017_moves_allowed_rows_out_of_the_default_before_it_attaches() {
    // migrate to m0016, insert an 'allowed' row (it lands in audit_log_other),
    // migrate up: the row now reads back from an audit_log_allowed leaf, and audit_log_other holds no 'allowed' row
}

#[tokio::test]
async fn m0017_down_puts_allowed_rows_back_in_the_default() {
    // up, insert an allowed row, down to m0016: the row survives in audit_log_other
}
```

- [ ] **Step 2: Run, expect FAIL**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test audit_log_partition_pg m0017`
Expected: FAIL, the leaf is `audit_log_other`.

- [ ] **Step 3: Implement `m0017_audit_log_allowed::Migration`**

`up`, in one transaction under `pg_advisory_xact_lock(AUDIT_PARTITION_LOCK_KEY)`, in this order:
1. `CREATE TABLE audit_log_allowed_staging (LIKE audit_log INCLUDING DEFAULTS)`; `INSERT … SELECT … FROM audit_log_other WHERE outcome = 'allowed'`; `DELETE FROM audit_log_other WHERE outcome = 'allowed'`.
2. `CREATE TABLE audit_log_allowed PARTITION OF audit_log FOR VALUES IN ('allowed') PARTITION BY RANGE (occurred_at)`.
3. `CREATE TABLE audit_log_allowed_default PARTITION OF audit_log_allowed DEFAULT`, then `month_leaf_ddl("allowed", y, m)` for the current and the next month.
4. `INSERT INTO audit_log SELECT * FROM audit_log_allowed_staging`; `DROP TABLE audit_log_allowed_staging`.

`down`: move every row of `audit_log_allowed` to a staging table, `DROP TABLE audit_log_allowed` (the leaves go with it), insert the rows back into `audit_log` (they route to `audit_log_other`). The m0008 `down` (:123-172) then still finds every row. Register the migration after `m0016` in `mod.rs`.

- [ ] **Step 4: Run, expect PASS**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test audit_log_partition_pg --test audit_log_pg --test migration_lock_pg`
Expected: PASS, including the existing m0008 tests.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-iam/src/adapters/persistence/migration rs/crates/services/paigasus-iam/tests/audit_log_partition_pg.rs
git commit -m "feat(rs): give the allowed audit outcome its own monthly partition" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 4: The partition maintainer keeps `allowed` leaves

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/adapters/persistence/pg_partition_maintainer.rs` (`MaintenanceReport` :37-43; metric labels :96-97; `ensure_partitions_ahead` :118-122; `prune` :161-179; `default_partition_rows` :191-197)
- Modify: `rs/crates/services/paigasus-iam/src/config.rs:564-582` (doc of `committed_months` only)
- Test: `rs/crates/services/paigasus-iam/tests/audit_partition_maintenance_pg.rs`

**Interfaces:**
- Consumes: Task 3's `audit_log_allowed`.
- Produces: `MaintenanceReport.dropped_allowed: u64`. `prune` returns a struct `Pruned { denied: u64, committed: u64, allowed: u64 }` in place of the `(u64, u64)` pair.

Retention rule (spec §5.2, "the same retention as `committed`"): `allowed` leaves use `RetentionPolicy.committed_months`. No new config key. The doc of `RetentionConfig::committed_months` says it also covers `allowed`.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test]
async fn ensure_ahead_creates_allowed_leaves() {
    // run ensure_partitions_ahead with ahead_months = 2
    assert!(leaves_of(&db, "audit_log_allowed").await.contains(&format!("audit_log_allowed_{y}_{m:02}")));
}

#[tokio::test]
async fn prune_drops_aged_allowed_leaves_with_the_committed_retention() {
    // committed_months = 2, an allowed leaf 4 months old and one 1 month old
    assert_eq!(report.dropped_allowed, 1);
    // committed_months = 0: no allowed leaf is dropped
}
```

Also assert that `default_partition_rows` counts a row placed in `audit_log_allowed_default`.

- [ ] **Step 2: Run, expect FAIL**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test audit_partition_maintenance_pg`
Expected: FAIL to compile, no field `dropped_allowed`.

- [ ] **Step 3: Implement**

- `ensure_partitions_ahead`: iterate `["committed", "denied", "allowed"]`.
- `prune`: add `("allowed", policy.committed_months)` and return `Pruned`.
- `default_partition_rows`: add `audit_log_allowed_default`.
- The partition-dropped metric gets the label `"outcome" => "allowed"`.

- [ ] **Step 4: Run, expect PASS**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test audit_partition_maintenance_pg && cargo nextest run -p paigasus-iam --lib pg_partition_maintainer`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-iam/src/adapters/persistence/pg_partition_maintainer.rs rs/crates/services/paigasus-iam/src/config.rs rs/crates/services/paigasus-iam/tests/audit_partition_maintenance_pg.rs
git commit -m "feat(rs): create and prune allowed audit leaves with the committed retention" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 5: The NATS identity `gateway-decision-exporter`

**Files:**
- Modify: `ops/nats/subjects.env` (inbox prefixes :130-132; reader arrays :157-168; the "three identities" comment :112)
- Modify: `ops/nats/test/accounts.conf.tmpl` (`max_consumers: 16` at :60; a new user block after the reader block :70-76)
- Modify: `ops/nats/check-subjects.sh:118-121` (the `check_identity` chain)
- Modify: `ops/nats/provision-decisions.sh` (`--js-consumer 16` at :53; `add_user` lines :101-103; the creds comment near :21)
- Modify: `ops/nats/README.md:22` (the placeholder list)
- Modify: `ops/nats/permissions.md` §11 (:281-314)
- Modify: `docs/ops/RUNBOOK-nats.md` (identity table :273-278; :324)
- Test: `rs/crates/services/paigasus-iam/tests/nats_permissions.rs` (the spec's file name is right; the reader tests are at :1085, :1143, :1186)

**Interfaces:**
- Consumes: nothing.
- Produces: shell variables `GW_DEC_EXPORTER_INBOX_PREFIX="_INBOX_GW_EXP"`, arrays `GW_DEC_EXPORTER_PUB` (the same five subjects as `GW_DEC_READER_PUB`) and `GW_DEC_EXPORTER_SUB=("$GW_DEC_EXPORTER_INBOX_PREFIX.>")`; template placeholder `{{GW_DEC_EXPORTER_NKEY}}`; creds file `gateway-decision-exporter.creds`.

The gateway export adapter of Task 12 uses a plain pull consumer with `AckPolicy::None`, not an ordered one. The five reader subjects are enough for it (create with and without a name or filter, delete, next, info).

- [ ] **Step 1: Write the failing tests**

In `nats_permissions.rs`: add a `gw_exporter: Identity` field to `Fixture` (:91-102), `mint(dir.path(), "gateway-decision-exporter")` beside :117-119, `.replace("{{GW_DEC_EXPORTER_NKEY}}", …)` beside :133-135, and `const GW_EXPORTER_INBOX: &str = "_INBOX_GW_EXP";` beside :962-964. Then:

```rust
#[tokio::test]
async fn the_decision_exporter_reads_with_a_pull_consumer_and_deletes_it() {
    // gw_publish two events; as gw_exporter: create a pull consumer (AckPolicy::None,
    // filter gateway.decision.<org>, inactive_threshold 5 s), read both, delete it
    assert_eq!(read.len(), 2);
    assert_eq!(stream.info().await.unwrap().state.consumer_count, 0);
}

#[tokio::test]
async fn the_decision_exporter_cannot_publish_or_purge() {
    for subject in ["gateway.decision.x", "$JS.API.STREAM.PURGE.GATEWAY_DECISIONS", "$JS.API.STREAM.CREATE.X"] {
        expect_publish_denied(&client, &mut events, subject).await;
    }
}

#[tokio::test]
async fn the_decision_exporter_cannot_use_the_reader_inbox() {
    // a client of gw_exporter with inbox prefix _INBOX_GW_RD gets a permissions violation on subscribe
}
```

Also raise the account limit expectation if a test pins `max_consumers`.

- [ ] **Step 2: Run, expect FAIL**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test nats_permissions decision_exporter --profile iam-nats`
Expected: FAIL. The template has no `{{GW_DEC_EXPORTER_NKEY}}` block yet, so the server does not know the exporter key and refuses the connect (an authorization violation).

- [ ] **Step 3: Implement the ops files**

- `subjects.env`: add the prefix variable and the two arrays after the reader arrays, with the comment "gateway-decision-exporter — the gateway export route (SMA-802). The same grants as the reader, its own inbox. Deployed with the gateway."; change "The three identities" to "The four identities".
- `accounts.conf.tmpl`: `max_consumers: 32`; a user block with `nkey: "{{GW_DEC_EXPORTER_NKEY}}"`, the five publish subjects and `subscribe: { allow: [ "_INBOX_GW_EXP.>" ] }`, directly after the reader block. One `publish:` line and one `subscribe:` line.
- `check-subjects.sh`: the reader call's last argument becomes `'{{GW_DEC_EXPORTER_NKEY}}'`; add `check_identity gateway-decision-exporter '{{GW_DEC_EXPORTER_NKEY}}' GW_DEC_EXPORTER_PUB GW_DEC_EXPORTER_SUB '{{GW_DEC_PROVISIONER_NKEY}}'` after it.
- `provision-decisions.sh`: `--js-consumer 32`; `add_user gateway-decision-exporter GW_DEC_EXPORTER_PUB GW_DEC_EXPORTER_SUB` after the reader line; a creds comment line "`gateway-decision-exporter.creds` for the gateway export route; deploy it with the gateway".
- `README.md:22`: add `{{GW_DEC_EXPORTER_NKEY}}`.

- [ ] **Step 4: Implement the docs**

- `permissions.md` §11: "16 consumers" → "32 consumers"; "three identities" → "four"; a table row `| \`gateway-decision-exporter\` | the gateway export route (SMA-802) | <the five subjects> | \`_INBOX_GW_EXP.>\` |`. Keep the reader row "the export CLI of an operator; never the gateway". Add two paragraphs:
  - Trust boundary: "With the exporter creds in the gateway process, NATS no longer keeps one org's decisions from the gateway. The org isolation of the export depends on gateway code: the subject filter `gateway.decision.<org>` and the `WrongOrg` check of `export()`."
  - Consumer budget: "Each export makes one consumer. The bound is `gateway replicas × max_concurrent + CLI exports + consumers left by an abort ≤ 32`. The export deletes its consumer on every exit path. A consumer that a crash leaves goes away after its `inactive_threshold` of 5 s. A NATS 'maximum consumers' error gives the tenant a 429."
- `RUNBOOK-nats.md`: a row `| \`gateway-decision-exporter\` | the gateway export route | **yes**, with the gateway, as `[decision_log.export] creds_file` |` in the table :273-278; at :324 add "The exporter creds go with the gateway. Revoke them separately from the reader creds."

- [ ] **Step 5: Run, expect PASS**

Run: `/opt/homebrew/bin/bash ops/nats/check-subjects.sh && cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked --no-tests=pass -p paigasus-iam --test nats_permissions --test docker_preflight --profile iam-nats`
Expected: `check-subjects` prints no MISSING line and exits 0; all nats_permissions tests PASS. (`check-subjects.sh` needs bash 4.3+; `/bin/bash` 3.2 exits 1 with `this script needs bash >= 4.3`.)

- [ ] **Step 6: Commit**

```bash
git add ops/nats docs/ops/RUNBOOK-nats.md rs/crates/services/paigasus-iam/tests/nats_permissions.rs
git commit -m "feat(repo): add the gateway-decision-exporter NATS identity and raise the gateway consumer limit to 32" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 6: PR 1 — run the full gate graph

**Files:** none.

- [ ] **Step 1: Run the full graph under system bash 3.2**

Moon picks the first `bash` on `PATH`. Put a shim directory that holds only a `bash` link to `/bin/bash` first; do not prepend `/bin` itself (it shadows proto's tools).

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
SHIM="$(mktemp -d)"; ln -s /bin/bash "$SHIM/bash"; export PATH="$SHIM:$PATH"
git fetch origin
moon ci :build :test :lint :fmt :deny :osv :machete :actionlint :typecheck :breaking \
  :affected-smoke :parity-corpus-drift :next-env-drift :wasm-getrandom-free \
  :redis-connect-single-site :iam-docker-policy-single-site :error-code-single-site \
  :http-extractor-envelope :input-liveness :promtool :observability-drift \
  :nats-permissions :release-parity :release-parity-py :release-parity-ts \
  :publish-metadata :version-lockstep :workflow-credentials :pyo3-stub-drift :ruff-ci \
  :next-public-free :helm-render :moon-diagnosis-exec :wasm-lockstep :test-e2e \
  --base origin/main \
  --include-relations
```

Expected: every task passes except the bash-4+ gates below, which fail with `mapfile: command not found`, `declare: -A: invalid option` or `this script needs bash >= 4.3`. Those failures are artifacts of bash 3.2. Diagnose any other failure with the CLAUDE.md "Diagnosing an unattributed `moon ci` failure" procedure (Step 0 first).

- [ ] **Step 2: Re-run the bash-4+ gates under Homebrew bash, if they were selected**

```bash
/opt/homebrew/bin/bash ci/ruff/run.sh
/opt/homebrew/bin/bash ci/next-public/run.sh
/opt/homebrew/bin/bash ci/publish-metadata/run.sh
/opt/homebrew/bin/bash ops/nats/check-subjects.sh
( cd rs && cargo nextest run --locked --no-tests=pass -p paigasus-iam --test nats_permissions --test docker_preflight --profile iam-nats )
```

Expected: each exits 0. `repo:nats-permissions` is certainly selected (Task 5 edits `ops/nats/**`).

- [ ] **Step 3: Re-run `repo:actionlint` only if its preflight passes**

Run: `/opt/homebrew/bin/bash ci/actionlint/run.sh`
Expected: rc 0 when the preflight reports `pipe capacity 65536 bytes`. When it exits rc 2 with a `small` pipe message, run the gate in a Linux container (`docker run ubuntu:24.04`, per the small-pipe workaround), or record "no local verdict; CI decides".

- [ ] **Step 4: Make the PR 1 branch (decided by the coordinator)**

Linear links a PR to an issue by the branch name and by the commits. The current branch `feature/sma-802-tenant-trace-export` and its two spec commits name the key. So PR 1 ships from a separate branch with only the Part 1 task commits:

```bash
git fetch origin main
git branch feature/decision-export-iam-read-side origin/main
git switch feature/decision-export-iam-read-side
git cherry-pick <the Part 1 task commits, oldest first>
git log --format=%B origin/main..HEAD | grep -c 'SMA-802'   # expect 0
```

The pre-push hook accepts it (`^feature/[a-z0-9._-]+$`). Then switch back to `feature/sma-802-tenant-trace-export`. Part 2 continues there; the spec, the plan and the Part 1 commits stay in its history. After PR 1 merges, rebase this branch on `origin/main` (the Part 1 commits drop out as already applied) before PR 2 is opened.

---

# Part 2 — PR 2: `AuthorizeAudited`, the gateway route and the console

PR 2 title: `feat(rs): let an org admin export the tool decision trace from the gateway console (SMA-802)`.
PR 2 body: "Closes SMA-802. Deploy only after every IAM replica runs PR 1 (an older replica fails `ListAuditEntries` on an `allowed` row)." Include the memory numbers of Task 11 and the measured consumer cleanup of Task 12.

### Task 7: Contracts — the RPC, the error reasons and the capability

**Files:**
- Modify: `contracts/proto/paigasus/iam/v1/iam.proto` (messages near `IsAuthorizedRequest` :354-364; `service AuthorizationService` :425-441)
- Modify: `contracts/proto/paigasus/common/v1/error.proto` (IAM range after `= 64`; gateway range after `= 318`)
- Modify: `contracts/proto/paigasus/common/v1/service_info.proto` (enum `Capability`, after `= 7` at :159)
- Regenerate: `rs/crates/libs/paigasus-proto/src/generated/**`, `py/packages/paigasus-proto/src/paigasus_proto/generated/**`, `ts/packages/paigasus-proto/src/generated/**`
- Modify: `rs/crates/libs/paigasus-proto/src/error.rs` (`EXPECTED_REASONS`, count `102` at the end of `the_registry_contains_exactly_the_expected_reasons`)
- Modify: `rs/crates/libs/paigasus-proto/src/capability.rs` (`ALL: [Capability; 7]` and `the_registry_spells_the_adr_keys_exactly`)
- Modify: `ts/packages/paigasus-discovery/src/types.ts:68` (`CapabilityKey`), `ts/packages/paigasus-discovery/tests/vocabulary.test.ts:46`, `ts/packages/paigasus-proto/src/capability.test.ts`
- Modify: `rs/crates/services/paigasus-iam/src/adapters/grpc/authz.rs` (a stub method), `rs/crates/services/paigasus-agent-host/tests/support/fake_iam.rs:83` (a stub method)

**Interfaces:**
- Consumes: nothing.
- Produces:
  - `message AuthorizeAuditedRequest { string principal_prn = 1; string action = 2; string resource_prn = 3; map<string, string> detail = 4; }`
  - `message AuthorizeAuditedResponse { bool allowed = 1; repeated string determining_policies = 2; string reason = 3; }`
  - `rpc AuthorizeAudited(AuthorizeAuditedRequest) returns (AuthorizeAuditedResponse);` with the comment "Self only. Decides and writes one audit row (allowed or denied) per call. Only for actions with `audits_allow`. Bearer only: no DPoP follow-up. No HTTP twin (SMA-802)."
  - IAM reason `ERROR_REASON_INVALID_AUDIT_DETAIL = 65` ("invalid-audit-detail").
  - Gateway reasons `ERROR_REASON_DECISION_RANGE_INVALID = 319`, `ERROR_REASON_DECISION_EXPORT_DPOP_UNSUPPORTED = 320`, `ERROR_REASON_DECISION_EXPORT_KEY_SCOPE = 321`, `ERROR_REASON_DECISION_EXPORT_TOO_LARGE = 322`, `ERROR_REASON_DECISION_EXPORT_UNAVAILABLE = 323`, each with a comment that names its HTTP status.
  - `CAPABILITY_GATEWAY_DECISION_TRACE = 8;` with the comment `"gateway.decision.trace" — the tenant decision trace export route is mounted (SMA-802).`

- [ ] **Step 1: Write the failing tests**

- `error.rs`: add the six kebab names to `EXPECTED_REASONS`, set the count to `108`.
- `capability.rs`: `ALL: [Capability; 8]` with `Capability::GatewayDecisionTrace`; `assert_eq!(Capability::GatewayDecisionTrace.as_wire_key().unwrap(), "gateway.decision.trace");`.
- `capability.test.ts`: `expect(capabilityWireKey(Capability.GATEWAY_DECISION_TRACE)).toBe('gateway.decision.trace');`.
- `vocabulary.test.ts:46`: add `'gateway.decision.trace'` to `declared`.

- [ ] **Step 2: Run, expect FAIL**

Run: `cd rs && cargo nextest run -p paigasus-proto registry capability`
Expected: FAIL to compile, `no variant GatewayDecisionTrace`.

- [ ] **Step 3: Edit the protos and regenerate**

Run: `cd contracts && buf format -w && cd .. && moon run contracts:generate contracts:lint contracts:breaking`
Expected: PASS; `contracts:breaking` passes, because each change only adds.

- [ ] **Step 4: Add the stubs and the TS key**

- `AuthzGrpc` (`grpc/authz.rs:104`): `async fn authorize_audited(&self, _req: Request<AuthorizeAuditedRequest>) -> Result<Response<AuthorizeAuditedResponse>, Status> { Err(Status::unimplemented("AuthorizeAudited")) }`. Task 9 replaces it.
- `fake_iam.rs` `impl AuthorizationService for Svc`: the same `unimplemented` stub.
- `types.ts:68`: add `'gateway.decision.trace'` to `CapabilityKey`.

- [ ] **Step 5: Run, expect PASS**

Run: `cd rs && cargo nextest run -p paigasus-proto && cargo build --workspace && cd .. && moon run paigasus-proto-ts:test paigasus-discovery-ts:test paigasus-sdk-ts:test`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add contracts rs/crates/libs/paigasus-proto py/packages/paigasus-proto ts/packages/paigasus-proto ts/packages/paigasus-discovery rs/crates/services/paigasus-iam/src/adapters/grpc/authz.rs rs/crates/services/paigasus-agent-host/tests/support/fake_iam.rs
git commit -m "feat(contracts): add AuthorizeAudited, the decision export error codes and the gateway.decision.trace capability (SMA-802)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 8: `Authorizer::decide_unaudited` and `Action::audits_allow`

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/ports.rs:15-18` (trait `Authorizer`)
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/action.rs`
- Modify: `rs/crates/services/paigasus-iam/src/adapters/authz/cedar_authorizer.rs:179-258` and its tests (from :525)
- Modify: `rs/crates/services/paigasus-iam/src/application/authorize.rs` (beside `decide` at :60)

**Interfaces:**
- Consumes: Task 1's action.
- Produces:
  - `Action::audits_allow(self) -> bool` — `true` only for `ExportToolDecisions`.
  - On `trait Authorizer`: `async fn decide_unaudited(&self, req: &AccessRequest) -> Result<Decision, AuthzError> { self.is_authorized(req).await }` (a default body, so `FakeAuthorizer` and the test-only `AllowAll`/`AllowAllAuthorizer` compile unchanged).
  - `Authorize::decide_unaudited(&self, req: &AccessRequest) -> Result<Decision, AuthzError>`.

- [ ] **Step 1: Write the failing tests**

`action.rs`:

```rust
#[test]
fn only_export_tool_decisions_audits_an_allow() {
    for a in Action::ALL { assert_eq!(a.audits_allow(), *a == Action::ExportToolDecisions, "{a:?}"); }
}
```

`cedar_authorizer.rs` tests, with `CapturingAuditSink` (:531-536) and `MemoryDecisionCache`:

```rust
#[tokio::test]
async fn decide_unaudited_sends_nothing_to_the_sink_on_a_miss_or_a_cached_deny() {
    // a principal with no grant: decide_unaudited twice (miss, then cache hit)
    assert_eq!(d1.effect, Effect::Deny); assert_eq!(d2.effect, Effect::Deny);
    assert!(sink.events().is_empty());
}

#[tokio::test]
async fn is_authorized_still_audits_a_deny_after_decide_unaudited_cached_it() {
    // decide_unaudited (miss, caches the deny), then is_authorized (cache hit)
    assert_eq!(sink.events().len(), 1);
}
```

- [ ] **Step 2: Run, expect FAIL**

Run: `cd rs && cargo nextest run -p paigasus-iam-core audits_allow && cargo nextest run -p paigasus-iam --lib decide_unaudited`
Expected: FAIL to compile.

- [ ] **Step 3: Implement**

In `CedarAuthorizer`, move the body of `is_authorized` into a private `async fn decide_with(&self, req: &AccessRequest, audit: bool) -> Result<Decision, AuthzError>`, which calls `self.audit.record` (the cache-hit deny at :205-214 and the miss at :235-244) only when `audit` is `true`. `is_authorized` calls it with `true`; the override of `decide_unaudited` calls it with `false`. The metric and the cache put do not change.

- [ ] **Step 4: Run, expect PASS**

Run: `cd rs && cargo nextest run -p paigasus-iam-core && cargo nextest run -p paigasus-iam --lib cedar_authorizer`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/libs/paigasus-iam-core/src/authz rs/crates/services/paigasus-iam/src/adapters/authz/cedar_authorizer.rs rs/crates/services/paigasus-iam/src/application/authorize.rs
git commit -m "feat(rs): add an unaudited decision path for the audited RPC (SMA-802)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 9: IAM `AuthorizeAudited`

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/adapters/grpc/authz.rs` (replace the Task 7 stub)
- Modify: `rs/crates/services/paigasus-iam/src/adapters/grpc/convert.rs` (the reason constant for `invalid-audit-detail`, beside the other reason constants; this file is on the error-registry manifest)
- Test: `rs/crates/services/paigasus-iam/tests/grpc_authz.rs`

**Interfaces:**
- Consumes: Task 8 `Authorize::decide_unaudited`, `Action::audits_allow`; Task 2 `AuditOutcome::Allowed`; `AppState::audit_sink() -> Arc<dyn AuditLog>` (`http/mod.rs:323`); `AuditLog::record_out_of_band` (`paigasus-iam-core/src/ports.rs:529`); `KernelIdGenerator` (`adapters/id.rs`).
- Produces: the RPC. Constants in `authz.rs`: `AUDIT_WRITE_TIMEOUT: Duration = Duration::from_secs(2)`, `MAX_DETAIL_KEYS: usize = 8`, `MAX_DETAIL_KEY_BYTES: usize = 64`, `MAX_DETAIL_VALUE_BYTES: usize = 512`.

Order of checks in the handler (each refusal returns at once and writes no row):
1. The `AuthContext` (`actor_context`, :62-64), else `missing_auth_context()`.
2. `Action::parse(action)`; unknown, or `!audits_allow()` → `INVALID_ARGUMENT`, reason `invalid-action`.
3. `principal_prn` parses and equals the actor (canonical compare, as `follow_up_self_query` :96-101) → else `PERMISSION_DENIED`, reason `forbidden`.
4. `resource_prn` parses and its resource type is `organization` → else `INVALID_ARGUMENT`, reason `invalid-scope`.
5. The `detail` limits → else `INVALID_ARGUMENT`, reason `invalid-audit-detail`.
6. `self.state.authorize.decide_unaudited(&req)`; an `AuthzError` maps through `convert::status_to_grpc` as today.
7. One `AuditEntry`: `actor_prn: Some(actor)`, `action: as_wire()`, `resource_prn: Some(resource)`, `outcome: Allowed | Denied`, `determining_policies`, `detail` as a JSON object of strings, `correlation_id: Some(KernelIdGenerator.new_correlation_id())` (it adopts the ambient id). `tokio::time::timeout(AUDIT_WRITE_TIMEOUT, audit.record_out_of_band(&entry))`. On an allow: a failure or a timeout → `UNAVAILABLE`, reason `store-unavailable`, retryable. On a deny: log a `warn!` and return the deny.
8. The response: `allowed`, `determining_policies`, `reason` `"allowed"` or `"denied"`. `record_grpc("Authorization", "AuthorizeAudited", …)`.

There is no capability gate. `AuthEnforce` keeps its one-path DPoP rule (`grpc/authn.rs:237-239`), so a DPoP-only call to this path has no bearer and gets `Unauthenticated`.

- [ ] **Step 1: Write the failing tests**

In `grpc_authz.rs`, with `spawn_server`, `channel`, `authed`, `support::provision` and the `audit_log` entity (real `AppState`, so a real `CedarAuthorizer` with `MemoryDecisionCache`). A helper `rows_for(&db, actor) -> Vec<audit_log::Model>` that first drains the denial buffer the way `audit_e2e.rs` does.

```rust
#[tokio::test] async fn authorize_audited_allow_writes_one_allowed_row_with_the_detail() {
    // an org_admin of org O asks ExportToolDecisions on org O with detail {since, until}
    assert!(resp.allowed);
    let rows = rows_for(&db, &actor).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].outcome, "allowed");
    assert_eq!(rows[0].detail["since"], "2026-11-01T00:00:00Z");
    assert!(rows[0].correlation_id.is_some());
}
#[tokio::test] async fn authorize_audited_deny_writes_one_denied_row_not_two() { /* org_member: allowed = false, exactly 1 row, outcome "denied" */ }
#[tokio::test] async fn a_cached_allow_and_a_cached_deny_each_write_one_row() { /* two calls each: 2 allowed rows, then 2 denied rows */ }
#[tokio::test] async fn a_non_self_principal_is_permission_denied_with_no_row() { /* code PermissionDenied, ErrorInfo reason "forbidden", 0 rows */ }
#[tokio::test] async fn a_non_audited_action_is_invalid_argument() { /* action "GetOrganization": InvalidArgument, reason "invalid-action" */ }
#[tokio::test] async fn a_team_resource_is_invalid_argument() { /* a team PRN: InvalidArgument, reason "invalid-scope" */ }
#[tokio::test] async fn each_detail_limit_is_invalid_argument() {
    // 9 keys; a 65-byte key; a 513-byte value: each InvalidArgument, reason "invalid-audit-detail";
    // 8 keys, a 64-byte key and a 512-byte value pass
}
#[tokio::test] async fn an_audit_write_failure_is_unavailable_and_never_an_allow() {
    // ALTER TABLE audit_log RENAME TO audit_log_gone in the test database
    // org_admin call → code Unavailable, reason "store-unavailable"
    // org_member call → Ok, allowed = false
}
#[tokio::test] async fn a_plain_is_authorized_deny_still_writes_its_buffer_row() { /* IsAuthorized self-query by org_member → 1 denied row after the drain */ }
#[tokio::test] async fn a_dpop_follow_up_cannot_call_authorize_audited() { /* metadata authorization: DPoP <t> + dpop: <proof> → Unauthenticated */ }
```

- [ ] **Step 2: Run, expect FAIL**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test grpc_authz authorize_audited`
Expected: FAIL, `Unimplemented`.

- [ ] **Step 3: Implement the handler as above**

- [ ] **Step 4: Run, expect PASS**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-iam --test grpc_authz && cd .. && moon run repo:error-code-single-site`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-iam/src/adapters/grpc rs/crates/services/paigasus-iam/tests/grpc_authz.rs
git commit -m "feat(rs): add the self-only AuthorizeAudited RPC that writes one audit row per call (SMA-802)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 10: `Summary::items(audience)`

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/application/decision_export.rs` (`impl Display for Summary` :288-349; tests `the_summary_has_every_warning` :622-672)

**Interfaces:**
- Consumes: nothing.
- Produces:

```rust
pub enum Audience { Cli, Console }
pub enum ItemKind { Count, Warning }
pub struct ReportItem { pub kind: ItemKind, pub lines: Vec<String> }
impl Summary { pub fn items(&self, audience: Audience) -> Vec<ReportItem>; }
```

Rules (spec §5.6):
- The items are in the F2 order. `impl Display` prints `items(Audience::Cli)`: the first line of each item, then each further line with `"\n  "` in front, then `"\n"`. The CLI text does not change by one byte.
- `Count`: the exported line, the skipped line, the unmapped count line, the duplicates line, the shared-second line, the gaps line, the severity-inferred line. `Warning`: every `WARNING:` item and the hosts line.
- `Audience::Console` text differs in two items only:
  - read stopped: `WARNING: the read stopped at {t}, which is the end of the range plus the maximum lag. The stream holds later` / `messages. A decision of the range that JetStream stored after that time (for example after a long` / `NATS outage) is not in the trace. Ask an operator to run the export with a larger max lag to include it.`
  - scope: `WARNING: the trace is one history for the org. A policy with @scope("session") or` / `@scope("key") replays against the wrong history unless you filter with the Principal field or` / `the API key field. Session ids are empty until SMA-753.`

- [ ] **Step 1: Write the failing tests**

- Extend the fixture of `the_summary_has_every_warning` so that every conditional line shows: one unmapped event (`unknown_enum`), `read_stopped_at = Some(at(T0 + 3610))`, one inferred-severity event, a gap, and the existing Unregistered event. Write the full expected CLI text as the test already does, with the conditional lines at their F2 places.
- New tests:

```rust
#[test]
fn display_is_the_cli_items_joined() {
    let s = summary_with_every_line();
    let joined: String = s.items(Audience::Cli).iter().map(|i| format!("{}\n", i.lines.join("\n  "))).collect();
    assert_eq!(s.to_string(), joined);
}

#[test]
fn the_console_items_name_fields_not_flags() {
    let text: Vec<String> = summary_with_every_line().items(Audience::Console).into_iter().flat_map(|i| i.lines).collect();
    assert!(text.iter().all(|l| !l.contains("--max-lag") && !l.contains("--principal") && !l.contains("--api-key")));
    assert!(text.iter().any(|l| l.contains("the Principal field")));
    assert!(text.iter().any(|l| l.contains("Ask an operator")));
}

#[test]
fn the_hosts_line_is_a_warning_and_the_counts_are_counts() {
    let items = summary_with_every_line().items(Audience::Console);
    let kind_of = |needle: &str| items.iter().find(|i| i.lines[0].contains(needle)).map(|i| i.kind);
    assert_eq!(kind_of("context.call.hosts"), Some(ItemKind::Warning));
    assert_eq!(kind_of("removed "), Some(ItemKind::Count));
}
```

- [ ] **Step 2: Run, expect FAIL**

Run: `cd rs && cargo nextest run -p paigasus-gateway --lib decision_export`
Expected: FAIL to compile, no `Audience`.

- [ ] **Step 3: Implement `items` and rewrite `Display` over it**

- [ ] **Step 4: Run, expect PASS**

Run: `cd rs && cargo nextest run -p paigasus-gateway --lib decision_export && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway --test decision_export_nats`
Expected: PASS; the CLI integration test is unchanged.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-gateway/src/application/decision_export.rs
git commit -m "refactor(rs): build the export summary from ordered items for the CLI and the console (SMA-802)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 11: `TraceQuery`, the shared parsers and the memory budget

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/application/decision_export.rs` (`ExportArgs` :60-74; `parse_time` :76-80; `parse_args` :101-165; `export` :376-485)
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/decision_log/reader.rs` (every `args.<query field>` read)
- Modify: `rs/crates/services/paigasus-gateway/tests/decision_export_nats.rs:105-125` (`args_with`)

**Interfaces:**
- Consumes: Task 10.
- Produces:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceQuery { pub org: Uuid, pub since: SystemTime, pub until: SystemTime, pub principal: Option<String>, pub api_key: Option<String>, pub max_lag: Duration, pub max_events: usize }
pub struct ExportArgs { pub query: TraceQuery, pub out: Option<PathBuf>, pub report: Option<PathBuf>, pub nats_url_file: Option<PathBuf>, pub creds: Option<PathBuf>, pub ca: Option<PathBuf> }
pub const MAX_FILTER_BYTES: usize = 512;
pub fn parse_time(name: &str, value: &str) -> Result<SystemTime, String>;
pub struct Filters { pub principal: Option<String>, pub api_key: Option<String> }
pub fn parse_filters(principal: Option<&str>, api_key: Option<&str>) -> Result<Filters, String>;
pub fn export(query: &TraceQuery, events: impl IntoIterator<Item = Exported>) -> Result<Export, ExportError>;
pub const EXPORT_BUDGET_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_READ_BYTES: usize;      // derived in Step 5
pub const MIN_EVENT_BYTES: usize;     // measured in Step 5
pub const DEFAULT_ROUTE_MAX_EVENTS: usize = 100_000;
pub const MAX_ROUTE_MAX_EVENTS: usize; // derived in Step 5
```

`parse_filters` rules: each value is non-empty and at most 512 bytes; `principal` is parsed with `paigasus_kernel::Prn::parse` and returned as `canonical()`; a bad value gives a message that names the field and never echoes the value. The CLI uses `parse_time` and `parse_filters`; for valid input its behaviour does not change. A `--principal` that is not a PRN is now a usage error (exit 1).

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn a_principal_filter_is_canonical() {
    let upper = "prn:pgs:iam:::user/0190A100-0000-7000-8000-0000000000C3";
    let f = parse_filters(Some(upper), None).unwrap();
    assert_eq!(f.principal.as_deref(), Some("prn:pgs:iam:::user/0190a100-0000-7000-8000-0000000000c3"));
    // the export with the upper-case filter keeps the same lines as the canonical filter
}

#[test]
fn a_filter_over_512_bytes_or_empty_or_not_a_prn_is_refused_without_its_value() {
    let long = "k".repeat(513);
    assert!(parse_filters(None, Some(&long)).unwrap_err().contains("api_key"));
    assert!(parse_filters(None, Some(&"k".repeat(512))).is_ok());
    assert!(parse_filters(Some(""), None).is_err());
    let err = parse_filters(Some("not a prn"), None).unwrap_err();
    assert!(!err.contains("not a prn"));
}

#[test]
fn parse_time_accepts_an_offset_and_refuses_none() {
    assert_eq!(parse_time("since", "2026-01-01T02:00:00+02:00").unwrap(), parse_time("since", "2026-01-01T00:00:00Z").unwrap());
    assert!(parse_time("since", "2026-01-01T00:00:00").unwrap_err().contains("since"));
}
```

Change `principal_and_api_key_filters_select_one_history` (:707-724) to use real PRNs (`prn:pgs:iam:::user/<uuid>`) in place of `prn:a`/`prn:b`. Update the other tests to read `a.query.since`, `a.query.max_lag` and so on.

- [ ] **Step 2: Run, expect FAIL**

Run: `cd rs && cargo nextest run -p paigasus-gateway --lib decision_export`
Expected: FAIL to compile.

- [ ] **Step 3: Implement the split**

`export()` takes `&TraceQuery`. It drains `kept` while it encodes (`for record in kept.drain(..)` or `into_iter`), so a record is freed when its line exists. The reader reads `args.query`.

- [ ] **Step 4: Write the budget test**

The stream refuses a message over `jetstream::MAX_MESSAGE_SIZE` (65 536 bytes, pinned to `subjects.env` by `the_stream_config_matches_subjects_env`), so that is the proven maximum of one stored event. The test measures the largest line:

```rust
#[test]
fn the_read_budget_keeps_one_export_under_256_mb() {
    // a record whose event encodes to just under MAX_MESSAGE_SIZE: every capped field at
    // MAX_FIELD_BYTES (paigasus-gateway-core build.rs:16), and findings and policies added until the event is full
    let event_bytes = ev.bytes.len();
    assert!(event_bytes <= MAX_MESSAGE_SIZE as usize);
    let line_bytes = export(&q, vec![ev]).unwrap().lines[0].len();
    let ratio = line_bytes as f64 / event_bytes as f64;
    // peak per raw byte: 1 (raw) + 2 (decoded record, conservative) + ratio (line) + 6 * ratio (JSON escape, worst case)
    let derived = (EXPORT_BUDGET_BYTES as f64 / (3.0 + 7.0 * ratio)) as usize;
    assert!(MAX_READ_BYTES <= derived, "MAX_READ_BYTES {MAX_READ_BYTES} > derived {derived}; measured ratio {ratio}");
    assert!(MAX_ROUTE_MAX_EVENTS <= MAX_READ_BYTES / MIN_EVENT_BYTES);
}
```

- [ ] **Step 5: Set the constants from the measurement**

Run the test once with `MAX_READ_BYTES = usize::MAX` to print `derived`; set `MAX_READ_BYTES` to it, rounded down to a MiB. `MIN_EVENT_BYTES` is the encoded size of the smallest valid event of the test module (measure it in the same test and pin it). `MAX_ROUTE_MAX_EVENTS = MAX_READ_BYTES / MIN_EVENT_BYTES`, rounded down to a thousand. Write the three numbers, the ratio and the formula into the doc comment of `MAX_READ_BYTES`. Task 12's adapter enforces `MAX_READ_BYTES` on the raw bytes it reads; Task 13 bounds `max_events` by `MAX_ROUTE_MAX_EVENTS`.

- [ ] **Step 6: Run, expect PASS**

Run: `cd rs && cargo nextest run -p paigasus-gateway --lib decision_export && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway --test decision_export_nats`
Expected: PASS.

- [ ] **Step 7: Commit**

```bash
git add rs/crates/services/paigasus-gateway/src/application/decision_export.rs rs/crates/services/paigasus-gateway/src/adapters/decision_log/reader.rs rs/crates/services/paigasus-gateway/tests/decision_export_nats.rs
git commit -m "refactor(rs): split the export query from the CLI options, share the parsers and pin the export memory budget (SMA-802)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 12: The `DecisionSource` port and its NATS adapter

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/application/decision_source.rs` (the port)
- Create: `rs/crates/services/paigasus-gateway/src/adapters/decision_log/export_source.rs` (the adapter)
- Modify: `rs/crates/services/paigasus-gateway/src/application/mod.rs`, `rs/crates/services/paigasus-gateway/src/adapters/decision_log/mod.rs`
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/decision_log/reader.rs` (share the read loop)
- Test: `rs/crates/services/paigasus-gateway/tests/decision_export_nats.rs`

**Interfaces:**
- Consumes: Task 11 `TraceQuery`, `MAX_READ_BYTES`; `jetstream::{STREAM, subject_for}`; `reader::{ReadResult, ReaderError}`.
- Produces:

```rust
// application/decision_source.rs
#[async_trait::async_trait]
pub trait DecisionSource: Send + Sync {
    async fn read(&self, query: &TraceQuery) -> Result<ReadResult, ReaderError>;
}
// adapters/decision_log/export_source.rs
pub const EXPORTER_INBOX_PREFIX: &str = "_INBOX_GW_EXP";
pub const CONSUMER_INACTIVE_THRESHOLD: Duration = Duration::from_secs(5);
pub struct ExportConnection { pub url: SecretString, pub creds_file: Option<PathBuf>, pub ca_file: Option<PathBuf> }
pub struct NatsDecisionSource { /* one client */ }
impl NatsDecisionSource { pub async fn connect(conn: ExportConnection, max_read_bytes: usize) -> Result<Self, ReaderError>; }
impl DecisionSource for NatsDecisionSource { … }
```

New `ReaderError` variant: `ConsumerLimit` ("the decision stream has no free consumer"), for JetStream error code 10026 ("maximum consumers limit reached"; check the constant in async-nats 0.52 `jetstream::ErrorCode`). `TooMany` also fires when the raw bytes read pass `max_read_bytes`.

Adapter rules:
- One long-lived `async_nats::Client`, built once with `retry_on_initial_connect()` (boot does not wait for NATS), `name("paigasus-gateway-decision-trace")`, `custom_inbox_prefix(EXPORTER_INBOX_PREFIX)`, the creds callback and the CA as in `reader::connect` (:70-88).
- A plain ephemeral pull consumer, NOT an ordered one: `async_nats::jetstream::consumer::pull::OrderedConfig` has no `inactive_threshold` field, and async-nats 0.52 fixes it at 30 s (`consumer/pull.rs:665,737`). Use `pull::Config { filter_subject: subject_for(org), deliver_policy: ByStartTime { since - max_lag }, ack_policy: AckPolicy::None, inactive_threshold: CONSUMER_INACTIVE_THRESHOLD, mem_storage: true, ..Default::default() }`.
- A guard holds the stream handle and the consumer name. Its `Drop` spawns `stream.delete_consumer(&name)` on the current runtime. So the consumer goes on success, on an error, on a timeout and when the request future is dropped.
- The read loop is the loop of `read_bounded` (:141-167): the stop at `num_pending`, the stop at `until + max_lag`, the 30 s idle limit, the raw count cap `2 × max_events`. Move it into one private generic function that both the CLI reader and the adapter call; the CLI keeps its ordered consumer.

- [ ] **Step 1: Write the failing tests**

In `decision_export_nats.rs` (the `stack()` helper :87 starts a plain NATS; the identity grants are proved in Task 5, not here):

```rust
#[tokio::test]
async fn the_export_source_reads_only_its_org() {
    // publish 3 events of org A and 2 of org B; NatsDecisionSource::read(query for A)
    assert_eq!(ids(&read.events), vec![1, 2, 3]);
    assert_eq!(consumer_count(&js).await, 0, "the consumer is deleted after a read");
}

#[tokio::test]
async fn a_dropped_read_deletes_its_consumer() {
    // publish 1 event; start read under tokio::time::timeout(1 ms) or abort the task after the consumer exists
    // poll consumer_count for at most 2 s
    assert_eq!(consumer_count(&js).await, 0);
}

#[tokio::test]
async fn the_export_source_refuses_more_raw_bytes_than_its_budget() {
    // max_read_bytes = 1 KiB, publish 20 events
    assert!(matches!(src.read(&q).await, Err(ReaderError::TooMany)));
}

#[tokio::test]
async fn a_full_consumer_budget_is_consumer_limit() {
    // a stack whose account conf sets max_consumers: 1; hold one consumer; read
    assert!(matches!(src.read(&q).await, Err(ReaderError::ConsumerLimit)));
}
```

- [ ] **Step 2: Run, expect FAIL**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway --test decision_export_nats export_source dropped_read`
Expected: FAIL to compile.

- [ ] **Step 3: Implement the port, the adapter and the shared loop**

- [ ] **Step 4: Run, expect PASS**

Run: `cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-gateway --test decision_export_nats`
Expected: PASS, the CLI tests included. Note the time the dropped-read test needed until the count was 0, for the PR body.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-gateway/src/application rs/crates/services/paigasus-gateway/src/adapters/decision_log rs/crates/services/paigasus-gateway/tests/decision_export_nats.rs
git commit -m "feat(rs): read one org's decisions for the export route through a port with a self-deleting consumer (SMA-802)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 13: Config `[decision_log.export]` and the capability flag

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/config.rs` (`DecisionLogConfig` :1378-1409; `DecisionLogConfig::validate` :1430-1475; tests near :3398-3480)
- Modify: `rs/crates/services/paigasus-gateway/gateway.toml.example`
- Modify: `rs/crates/services/paigasus-gateway/src/service_info.rs`
- Modify: every `Capabilities { chat_stream: … }` literal (14 files: `src/service_info.rs`, `src/adapters/http/mod.rs`, and in `tests/`: `responses_proxy.rs`, `tool_history.rs`, `chat_proxy.rs`, `anthropic_passthrough.rs`, `decision_log_e2e.rs`, `service_info.rs`, `messages_proxy.rs`, `tool_policy.rs`, `endpoint_logs.rs`, `messages_interception.rs`, `metrics.rs`, `support/limits.rs`)

**Interfaces:**
- Consumes: Task 7 `Capability::GatewayDecisionTrace`; Task 11 `DEFAULT_ROUTE_MAX_EVENTS`, `MAX_ROUTE_MAX_EVENTS`.
- Produces:

```rust
pub struct DecisionExportConfig {
    #[serde(skip_serializing)] pub url: SecretString,
    pub creds_file: String,
    pub ca_file: Option<String>,
    pub max_events: usize,      // default DEFAULT_ROUTE_MAX_EVENTS
    pub max_range_days: u32,    // default 30
    pub max_concurrent: usize,  // default 2
    pub timeout_secs: u64,      // default 60
}
// DecisionLogConfig gets: pub export: Option<DecisionExportConfig>
// Capabilities gets: pub decision_trace_export: bool  (from_config: cfg.decision_log.export.is_some())
```

Doc comments: `url` "can hold credentials: skipped on Serialize, redacted on Debug (the `limits.redis_url` pattern)"; `creds_file` "the `gateway-decision-exporter` creds"; `ca_file` "a PEM bundle that REPLACES the system trust store"; `max_events` names `MAX_ROUTE_MAX_EVENTS` and the Task 11 numbers. `#[serde(deny_unknown_fields)]`. The table does not need `decision_log.enabled = true`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn the_export_table_is_off_by_default() { assert!(DecisionLogConfig::default().export.is_none()); }
#[test] fn the_export_table_validates_each_limit() {
    // each row: (patch, expected error substring)
    // url = ""                       -> "decision_log.export.url"
    // creds_file = ""                -> "decision_log.export.creds_file"
    // ca_file = ""                   -> "decision_log.export.ca_file"
    // max_events = 0 / MAX_ROUTE_MAX_EVENTS + 1 -> "decision_log.export.max_events"
    // max_range_days = 0 / 31        -> "decision_log.export.max_range_days"
    // max_concurrent = 0             -> "decision_log.export.max_concurrent"
    // timeout_secs = 0               -> "decision_log.export.timeout_secs"
}
#[test] fn the_export_table_works_with_the_decision_log_off() { /* enabled = false, export set: validate Ok */ }
#[test] fn the_export_url_does_not_serialize_and_debug_is_redacted() { /* as the_decision_log_secrets_do_not_serialize_and_debug_is_redacted (:3469) */ }
#[test] fn an_env_override_reaches_the_export_table() { /* GATEWAY_DECISION_LOG__EXPORT__MAX_CONCURRENT=3 -> 3 */ }
```

`service_info.rs`:

```rust
#[test]
fn the_export_flag_advertises_gateway_decision_trace() {
    let caps = Capabilities { chat_stream: false, decision_trace_export: true };
    assert_eq!(caps.enabled(), vec![Capability::GatewayDecisionTrace]);
}
```

Extend `from_config_tracks_stream_enabled_in_both_directions` (or add a twin) for `decision_trace_export`.

- [ ] **Step 2: Run, expect FAIL**

Run: `cd rs && cargo nextest run -p paigasus-gateway --lib config service_info`
Expected: FAIL to compile.

- [ ] **Step 3: Implement, and add `decision_trace_export: false` to every `Capabilities` literal**

- [ ] **Step 4: Run, expect PASS**

Run: `cd rs && cargo nextest run -p paigasus-gateway --lib && cargo build -p paigasus-gateway --tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-gateway
git commit -m "feat(rs): add the [decision_log.export] config and the gateway.decision.trace capability (SMA-802)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 14: The gateway `Iam::authorize_audited`

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/iam/client.rs` (trait :74-99; `IamClient` impl :127-144; `self_authorize_request` :184-203)
- Modify: every gateway `impl Iam` (12 impls in 8 files): `src/adapters/iam/client.rs:128`, `src/adapters/http/mod.rs:319,350`, `src/adapters/http/auth.rs:838`, `tests/chat_proxy.rs:98,643`, `tests/messages_proxy.rs:66`, `tests/metrics.rs:45,62,205`, `tests/support/limits.rs:63`, `tests/service_info.rs:88`

**Interfaces:**
- Consumes: Task 7 generated `AuthorizeAuditedRequest`.
- Produces:

```rust
async fn authorize_audited(&self, caller: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str, detail: &BTreeMap<String, String>) -> Result<bool, IamError>;
```

No default body: each fake states its answer. A fake whose routes never export uses `unreachable!("this route never exports")`.

- [ ] **Step 1: Write the failing test**

In `client.rs` tests, beside the existing `self_authorize_request` tests:

```rust
#[test]
fn the_audited_request_carries_the_caller_credential_and_the_detail() {
    let detail = BTreeMap::from([("since".to_owned(), "2026-11-01T00:00:00Z".to_owned())]);
    let req = audited_request(&CallerCredential::Bearer("tok".into()), "prn:p", "ExportToolDecisions", "prn:o", &detail).unwrap();
    assert_eq!(req.metadata().get("authorization").unwrap(), "Bearer tok");
    assert_eq!(req.get_ref().detail["since"], "2026-11-01T00:00:00Z");
    assert_eq!(req.get_ref().action, "ExportToolDecisions");
}
```

- [ ] **Step 2: Run, expect FAIL**

Run: `cd rs && cargo nextest run -p paigasus-gateway --lib iam::client`
Expected: FAIL to compile.

- [ ] **Step 3: Implement**

Extract the credential metadata of `self_authorize_request` into `fn attach_credential<T>(req: &mut Request<T>, caller: &CallerCredential) -> Result<(), IamError>` and use it in both builders. `fn audited_request(…) -> Result<Request<AuthorizeAuditedRequest>, IamError>` goes through `with_correlation`. `IamClient::authorize_audited` calls `self.authz.clone().authorize_audited(req)` and returns `allowed`. Add the method to the other 11 impls.

- [ ] **Step 4: Run, expect PASS**

Run: `cd rs && cargo nextest run -p paigasus-gateway --lib && cargo build -p paigasus-gateway --tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-gateway
git commit -m "feat(rs): call AuthorizeAudited from the gateway IAM port (SMA-802)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 15: Gateway error cases and the export metric

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/http/error.rs` (enum :62-153; `parts` :217-337; `message` :341-355; `retryable` :361-381; tests :690-716)
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/http/auth.rs:115-125` (`dpop_challenge`: no challenge for `DecisionExportDpopUnsupported`)
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs` (a constant beside the `GATEWAY_*` names, and its entry in the registry list near :537)

**Interfaces:**
- Consumes: Task 7 reasons.
- Produces:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RangeRefusal { #[default] Missing, BadTime, SinceInFuture, SinceNotBeforeUntil, SpanTooLong { max_days: u32 }, BeforeRetention { retention_days: u32 }, BadFilter, UnknownParameter, DuplicateParameter }
// GatewayError gets:
DecisionRangeInvalid { refusal: RangeRefusal, param: &'static str }, // 400 decision-range-invalid, param = the query parameter
DecisionExportDpopUnsupported,  // 401 decision-export-dpop-unsupported
DecisionExportKeyScope,         // 403 decision-export-key-scope (team or project key)
DecisionExportRootKey,          // 400 decision-export-key-scope (a key with no org)
DecisionExportTooLarge { max_events: u32 }, // 413 decision-export-too-large
DecisionExportUnavailable,      // 503 decision-export-unavailable, Retryable::Yes
// names.rs:
pub const GATEWAY_DECISION_TRACE_EXPORTS_TOTAL: &str = "gateway_decision_trace_exports_total"; // label outcome
```

The 429 cases use the existing `RateLimited { retry_after_secs: 10 }`; the 403 deny uses `AuthzDenied`; an IAM outage uses `IamUnavailable`; `WrongOrg` and an IAM `INVALID_ARGUMENT` use `Internal`. `message()` builds the limit messages, for example "The range is longer than 30 days. Export at most 30 days at a time.", "The range starts more than 30 days ago. The decision stream keeps 30 days.", "The range holds more than 100000 decisions. Use a smaller range or a Principal or API key filter.", "since must be before until.", "since is in the future." A message never echoes a query value. `dpop_challenge` (`auth.rs:115-125`) adds no challenge to `DecisionExportDpopUnsupported`: telling a DPoP client to use DPoP is wrong here.

- [ ] **Step 1: Write the failing tests**

The two strum tests (`every_gateway_code_is_declared_in_the_canonical_registry`, `retryability_matches_the_documented_table`) cover the new variants once they exist; add `GatewayError::DecisionExportUnavailable` to the `Retryable::Yes` arm of the table test. New:

```rust
#[tokio::test]
async fn the_export_errors_have_their_status_code_and_param() {
    for (err, status, code) in [
        (GatewayError::DecisionRangeInvalid { refusal: RangeRefusal::SpanTooLong { max_days: 30 }, param: "until" }, 400, "decision-range-invalid"),
        (GatewayError::DecisionExportDpopUnsupported, 401, "decision-export-dpop-unsupported"),
        (GatewayError::DecisionExportKeyScope, 403, "decision-export-key-scope"),
        (GatewayError::DecisionExportRootKey, 400, "decision-export-key-scope"),
        (GatewayError::DecisionExportTooLarge { max_events: 100_000 }, 413, "decision-export-too-large"),
        (GatewayError::DecisionExportUnavailable, 503, "decision-export-unavailable"),
    ] { /* status and body code match */ }
    let body = body_json(GatewayError::DecisionRangeInvalid { refusal: RangeRefusal::SpanTooLong { max_days: 30 }, param: "until" }.into_response()).await;
    assert_eq!(body["error"]["param"], "until");
    assert!(body["error"]["message"].as_str().unwrap().contains("30 days"));
    assert!(dpop_challenge(true, SchemeUsed::Dpop, &GatewayError::DecisionExportDpopUnsupported).is_none());
}
```

- [ ] **Step 2: Run, expect FAIL**

Run: `cd rs && cargo nextest run -p paigasus-gateway --lib http::error`
Expected: FAIL to compile.

- [ ] **Step 3: Implement the variants, the messages and the metric name**

- [ ] **Step 4: Run, expect PASS**

Run: `cd rs && cargo nextest run -p paigasus-gateway --lib && cargo nextest run -p paigasus-observability && cd .. && moon run repo:error-code-single-site repo:observability-drift`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-gateway/src/adapters/http/error.rs rs/crates/services/paigasus-gateway/src/adapters/http/auth.rs rs/crates/libs/paigasus-observability/src/names.rs
git commit -m "feat(rs): add the decision export error cases and the export counter (SMA-802)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 16: The application service `DecisionTraceExport`

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/application/decision_trace.rs`
- Modify: `rs/crates/services/paigasus-gateway/src/application/mod.rs`
- Test: `rs/crates/services/paigasus-gateway/tests/decision_trace_service.rs`

**Interfaces:**
- Consumes: Task 10 `Summary::items`, `Audience::Console`; Task 11 `TraceQuery`, `export`, `DEFAULT_MAX_LAG`; Task 12 `DecisionSource`, `ReaderError`; Task 14 `Iam::authorize_audited`; Task 15 errors; `jetstream::MAX_AGE_SECS` (the 30-day stream retention).
- Produces:

```rust
pub struct ExportCaller { pub principal_prn: String, pub org: Uuid, pub credential: CallerCredential }
pub struct TraceRequest { pub since: SystemTime, pub until: SystemTime, pub filters: Filters }
pub struct ExportLimits { pub max_events: usize, pub max_range_days: u32, pub max_concurrent: usize, pub timeout: Duration }
pub struct DecisionTraceExport { /* source, iam, semaphore, in-flight org set, limits, clock */ }
impl DecisionTraceExport {
    pub fn new(source: Arc<dyn DecisionSource>, iam: Arc<dyn Iam>, limits: ExportLimits, clock: Arc<dyn Fn() -> SystemTime + Send + Sync>) -> Self;
    pub async fn run(&self, caller: &ExportCaller, req: TraceRequest) -> Result<Vec<u8>, GatewayError>; // the JSON body
}
pub const RECENT_WARNING: &str = "Decisions of the last 10 minutes can be missing, because the relay to NATS is asynchronous.";
```

`run`, in this order (spec §5.7 steps 2-7):
1. Input: `until = min(until, now)`; `since > now` → `SinceInFuture`; `since >= until` → `SinceNotBeforeUntil`; `until - since > max_range_days` → `SpanTooLong`; `since < now - MAX_AGE_SECS` → `BeforeRetention { retention_days: 30 }`. `until > now - 10 min` → add `RECENT_WARNING` to the warnings. `detail` = `since`, `until` (normalized UTC RFC 3339), and `principal`, `api_key` when set.
2. Limits, before IAM: insert `caller.org` into the in-flight set or `RateLimited { retry_after_secs: 10 }`; `try_acquire_owned` the semaphore or `RateLimited { retry_after_secs: 10 }`. One RAII guard removes the org and holds the permit.
3. `iam.authorize_audited(&caller.credential, &caller.principal_prn, "ExportToolDecisions", <org PRN>, &detail)`: `Ok(false)` → `AuthzDenied`; `Rpc` `Unavailable`/`DeadlineExceeded`/`Unimplemented`, or `Connect` → `IamUnavailable`; `InvalidArgument` → `Internal` with `error!`; other statuses map as `authz_error` (`auth.rs:706`) does.
4. Under `tokio::time::timeout(limits.timeout, …)`: `source.read(&query)`, then `tokio::task::spawn_blocking` with the guard MOVED into the closure (so a timeout during the blocking stage keeps the permit until the work ends) for `export()`, `summary.read_stopped_at = read.stopped_at`, and the serialization.
5. Errors: `TooMany` from export or reader → `DecisionExportTooLarge { max_events }`; `WrongOrg` → `Internal` and `error!(caller_org, event_org, …)`; `ConsumerLimit` → `RateLimited { retry_after_secs: 10 }`; other `ReaderError`, a join error or the timeout → `DecisionExportUnavailable`.
6. The JSON body, fields `org`, `since`, `until` (after the clamp), `lines`, `skipped` (a map in the order of `Summary.skipped`, keys `SkipReason::as_str()`), `summary` (the `Count` items, lines joined with a space), `warnings` (`RECENT_WARNING` first if set, then the `Warning` items), `trace`. `trace` is written with `Serializer::collect_str` over a `Display` adapter that writes each line and `\n`; no joined `String`.
7. The counter `GATEWAY_DECISION_TRACE_EXPORTS_TOTAL` with one outcome per call (`ok`, `bad_request`, `denied`, `busy`, `too_many`, `timeout`, `unavailable`, `wrong_org`), and one `info!` line with org, since, until, lines, duration and `correlation_id` (from `paigasus_observability::current_ids()`), never trace content.

- [ ] **Step 1: Write the failing tests**

In `tests/decision_trace_service.rs`, with a `FakeSource` (returns scripted `ReadResult`s or errors, records calls, can block on a `Notify`) and a `FakeIam` (scripted `authorize_audited`, records calls; the other methods `unreachable!`), a fixed clock at `NOW`:

```rust
#[tokio::test] async fn an_allowed_export_returns_the_trace_json() {
    // 2 events of the org; body fields: lines == 2, trace ends with '\n', summary[0] starts "exported 2 decisions",
    // warnings contain the Dogwood 1.2 warning, skipped is an object
}
#[tokio::test] async fn an_empty_range_is_a_200_with_no_lines() { /* lines 0, trace "" */ }
#[tokio::test] async fn until_is_clamped_to_now_and_a_recent_until_warns() { /* until = NOW + 1 h → body.until == NOW; warnings[0] == RECENT_WARNING */ }
#[tokio::test] async fn each_input_rule_refuses_without_calling_iam() {
    // since > NOW; since == until; span 31 days; since NOW - 31 days → each DecisionRangeInvalid, iam.calls == 0
}
#[tokio::test] async fn a_second_export_of_one_org_is_429_and_calls_no_iam() { /* first blocks in the source; second → RateLimited{10}; iam.calls == 1 */ }
#[tokio::test] async fn no_free_permit_is_429_with_retry_after_10() { /* max_concurrent 1, two orgs */ }
#[tokio::test] async fn a_dropped_export_releases_the_org_slot_and_the_permit() { /* drop the first run future while it blocks; a new run of that org → 200 */ }
#[tokio::test] async fn a_deny_is_403_and_reads_nothing() { /* source.calls == 0 */ }
#[tokio::test] async fn the_detail_holds_the_normalized_range_and_the_filters() { /* since "2026-11-01T00:00:00Z" from a +02:00 input; principal canonical */ }
#[tokio::test] async fn iam_unavailable_or_unimplemented_is_503_and_invalid_argument_is_500() {}
#[tokio::test] async fn too_many_is_413_and_names_max_events() {}
#[tokio::test] async fn wrong_org_is_500_and_logs_both_orgs() { /* capture_logs: an error line holding both UUIDs */ }
#[tokio::test] async fn a_nats_error_or_the_timeout_is_503_with_no_partial_trace() {}
#[tokio::test] async fn consumer_limit_is_429() {}
#[tokio::test] async fn the_log_line_holds_no_trace_content() { /* capture_logs: no '@' trace line text */ }
```

- [ ] **Step 2: Run, expect FAIL**

Run: `cd rs && cargo nextest run -p paigasus-gateway --test decision_trace_service`
Expected: FAIL to compile.

- [ ] **Step 3: Implement**

- [ ] **Step 4: Run, expect PASS**

Run: `cd rs && cargo nextest run -p paigasus-gateway --test decision_trace_service && cargo clippy -p paigasus-gateway --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-gateway/src/application rs/crates/services/paigasus-gateway/tests/decision_trace_service.rs
git commit -m "feat(rs): add the decision trace export service with range, concurrency and audit rules (SMA-802)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 17: The route `GET /v1/decisions/trace` and its wiring

**Files:**
- Create: `rs/crates/services/paigasus-gateway/src/adapters/http/decision_trace.rs`
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/http/auth.rs` (a new public function; reuses `credentials` :639, `org_header` :335, `introspect_error` :686)
- Modify: `rs/crates/services/paigasus-gateway/src/domain/mod.rs` (a key-scope helper beside `org_of` :112)
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/http/mod.rs` (`AppState` :56-92; `router` :147-241)
- Modify: `rs/crates/services/paigasus-gateway/src/main.rs` (`AppState` literal :150-168)
- Modify: every `AppState { … }` literal (`src/adapters/http/mod.rs` and 12 files in `tests/`: `responses_proxy.rs`, `tool_history.rs`, `chat_proxy.rs`, `anthropic_passthrough.rs`, `messages_proxy.rs`, `tool_policy.rs`, `endpoint_logs.rs`, `messages_interception.rs`, `metrics.rs`, `decision_log_e2e.rs`, `support/limits.rs`, `service_info.rs`)
- Modify: `rs/crates/services/paigasus-gateway/Cargo.toml` (add `percent-encoding = "2"`; it is already in `rs/Cargo.lock`)
- Test: `rs/crates/services/paigasus-gateway/tests/decision_trace_http.rs`

**Interfaces:**
- Consumes: Task 16 `DecisionTraceExport`, `ExportCaller`, `TraceRequest`; Task 11 `parse_time`, `parse_filters`; Task 12 `NatsDecisionSource`; Task 13 config.
- Produces:

```rust
// domain/mod.rs
pub enum KeyScope { Org(Uuid), Narrower, NoOrg }
pub(crate) fn key_scope_of(scope_prn: &str) -> KeyScope;
// auth.rs
pub async fn authenticate_export_caller(iam: &dyn Iam, headers: &HeaderMap, dpop_enabled: bool) -> Result<ExportCaller, GatewayError>;
// http/mod.rs AppState gets
pub decision_trace: Option<Arc<DecisionTraceExport>>,
// http/decision_trace.rs
pub const ROUTE: &str = "/v1/decisions/trace";
pub async fn get_decision_trace(State(state): State<AppState>, headers: HeaderMap, RawQuery(query): RawQuery) -> Response;
pub fn parse_trace_query(raw: Option<&str>) -> Result<TraceRequest, GatewayError>;
```

`authenticate_export_caller` (spec §5.7 step 1, no `InvokeModel`):
- `credentials(headers, dpop_enabled, false)`: `None` → `MissingBearer`; `Dpop` → `DecisionExportDpopUnsupported`, no IAM call.
- `Bearer`: `introspect_api_key`; `active` → `key_scope_of(scope_prn)`: `Org(o)` → caller with `CallerCredential::ApiKey`; `Narrower` → `DecisionExportKeyScope`; `NoOrg` → `DecisionExportRootKey`; empty scope → `MissingScope`. Otherwise the OIDC leg as in `bearer_iam_auth` (:202-244), with `preserve_outage`, then the org from `org_header` + `resolve_org`, `CallerCredential::Bearer`. The org header is checked by IAM inside `AuthorizeAudited` (an org that the user cannot reach is a deny).

`parse_trace_query`: split `raw` on `&` and the first `=`; percent-decode each part with `percent_encoding::percent_decode_str`, and do NOT turn `+` into a space (no parameter holds a space; RFC 3339 offsets hold `+`). Known keys: `since`, `until` (required), `principal`, `api_key`. An unknown key (`org` too) → `DecisionRangeInvalid { refusal: UnknownParameter, param: <static name> }`; a key twice → `DuplicateParameter`; a missing one → `Missing`; a bad time → `BadTime`; a bad filter → `BadFilter`.

Router: when `state.decision_trace` is `Some`, merge `Router::new().route(ROUTE, get(get_decision_trace))` with no auth layer (the handler authenticates, so the order of the refusals is its own) and no body limit. When `None`, mount nothing (404). Success: 200, `content-type: application/json`, `cache-control: no-store`. `main.rs`: when `config.decision_log.export` is `Some`, build `NatsDecisionSource::connect(…, MAX_READ_BYTES)` and `DecisionTraceExport::new(…, clock = SystemTime::now)`; log "the decision trace export route is on (SMA-802)".

- [ ] **Step 1: Write the failing tests**

In `tests/decision_trace_http.rs`, a `FakeIam` (introspect and `authorize_audited` scripted; `is_authorized_self` panics, which proves the route never asks `InvokeModel`) and a `FakeSource`:

```rust
#[tokio::test] async fn an_oidc_org_admin_gets_200_json_no_store() {}
#[tokio::test] async fn the_route_never_asks_invoke_model() { /* is_authorized_self panics if called */ }
#[tokio::test] async fn a_plus_offset_parses_encoded_and_not_encoded() {
    // ?since=2026-11-01T02:00:00+02:00&until=…  and  ?since=2026-11-01T02:00:00%2B02:00&until=…
    // both 200 with body.since == "2026-11-01T00:00:00Z"
}
#[tokio::test] async fn an_org_query_parameter_is_400() {}
#[tokio::test] async fn a_repeated_parameter_is_400() {}
#[tokio::test] async fn a_missing_since_is_400_in_the_openai_envelope() { /* body.error.code == "decision-range-invalid", param "since" */ }
#[tokio::test] async fn dpop_is_401_with_no_iam_call_and_no_challenge() { /* dpop_enabled = true; no WWW-Authenticate */ }
#[tokio::test] async fn a_team_key_is_403_and_a_root_key_is_400() {}
#[tokio::test] async fn an_org_key_exports_its_own_org() { /* authorize_audited got the org PRN of the key scope */ }
#[tokio::test] async fn a_deny_is_403_insufficient_permissions() {}
#[tokio::test] async fn a_400_and_a_429_call_no_authorize_audited() {}
#[tokio::test] async fn the_route_is_absent_without_the_config() { /* decision_trace: None → 404 */ }
#[tokio::test] async fn service_info_advertises_the_capability_with_the_config() { /* GET /v1/service-info lists "gateway.decision.trace" */ }
```

Each 5.7 outcome (413, 503, 500, 429) is covered once in Task 16; here one row per status class proves the mapping reaches the wire: add `the_service_errors_reach_the_wire_with_their_status` with a 413, a 429 (`Retry-After: 10`), a 503 and a 500.

- [ ] **Step 2: Run, expect FAIL**

Run: `cd rs && cargo nextest run -p paigasus-gateway --test decision_trace_http`
Expected: FAIL to compile.

- [ ] **Step 3: Implement, and add `decision_trace: None` to every `AppState` literal**

- [ ] **Step 4: Run, expect PASS**

Run: `cd rs && cargo nextest run -p paigasus-gateway --lib --test decision_trace_http --test decision_trace_service --test service_info && cargo clippy --workspace -- -D warnings && cd .. && moon run repo:deny repo:machete repo:http-extractor-envelope`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rs/crates/services/paigasus-gateway rs/Cargo.lock
git commit -m "feat(rs): serve GET /v1/decisions/trace when [decision_log.export] is set (SMA-802)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 18: The console BFF route `POST /gateway/api/decision-trace`

**Files:**
- Create: `ts/apps/gateway-console/app/api/decision-trace/route.ts`
- Create: `ts/apps/gateway-console/lib/decision-trace-route.ts`
- Create: `ts/apps/gateway-console/lib/decision-trace-client.ts`
- Create: `ts/apps/gateway-console/lib/route-checks.ts` (the shared local checks)
- Modify: `ts/apps/gateway-console/lib/chat-route.ts` (use `lib/route-checks.ts`; behaviour unchanged)
- Modify: `ts/apps/gateway-console/proxy.ts:31` (`publicPaths`)
- Test: `ts/apps/gateway-console/tests/unit/decision-trace-route.test.ts`, `ts/apps/gateway-console/tests/unit/proxy.test.ts`

**Interfaces:**
- Consumes: Task 17's route and error codes; `mapError` from `@paigasus/sdk/errors` (`ErrorInput` `{ kind: 'http', status, headers, body }`); `sessionExpired`, `neverReachedIam`, `requestCorrelationId` from `@paigasus/console-core`.
- Produces:

```ts
// lib/route-checks.ts (moved out of chat-route.ts, unexported there today)
export function originOf(value: string | null): string | null;
export function mediaTypeOf(request: Request): string | null;
export function localError(status: number, presentation: Presentation, message: string, correlationId: string | null, reason?: ErrorReason | null, rawReason?: string | null): PaigasusError;
export function errorResponse(status: number, error: PaigasusError, correlationId: string | null): Response;
// lib/decision-trace-client.ts
export const DECISION_TRACE_HEADER_TIMEOUT_MS = 75_000;
export type TraceQuery = { org: string; since: string; until: string; principal?: string; apiKey?: string };
export function fetchDecisionTrace(baseUrl: string, bearer: string, query: TraceQuery, correlationId: string | null, signal: AbortSignal): Promise<Response>;
// lib/decision-trace-route.ts
export type DecisionTraceRouteDeps = { publicOrigin: () => Promise<string>; session: () => Promise<{ accessToken: string } | null>; gatewayBaseUrl: () => string | null; correlationId: () => Promise<string | null>; fetchTrace: typeof fetchDecisionTrace };
export const NOT_AVAILABLE_MESSAGE = 'The decision trace export is not available on this gateway.';
export function createDecisionTraceRoute(deps: DecisionTraceRouteDeps): (request: Request) => Promise<Response>;
```

Rules:
- Order: Origin (403), media type `application/json` (415), session (401 `sessionExpired()`), body read with a small cap (4 KiB → 413), JSON, zod `z.strictObject({ org: z.string().refine(isUuid), since: rfc3339Z, until: rfc3339Z, principal: z.string().max(512).optional(), apiKey: z.string().max(512).optional() })` (400), no gateway URL (502). `rfc3339Z` is a regex for `YYYY-MM-DDTHH:MM:SS(.fff)?Z`.
- `fetchDecisionTrace`: `GET <base>/v1/decisions/trace?since=…&until=…[&principal=…][&api_key=…]` with `encodeURIComponent`; headers `authorization: Bearer <token>`, `paigasus-org: <org>`, `paigasus-correlation-id` when set. The header timeout is `AbortSignal.any([signal, AbortSignal.timeout(75_000)])` until the response head arrives.
- 200: `new Response(upstream.body, { status: 200, headers: { 'content-type': 'application/json', 'cache-control': 'no-store', <correlation> } })`. No parse, no buffer.
- 404: `localError(404, 'disabled', NOT_AVAILABLE_MESSAGE, …)`.
- Other statuses: read at most 64 KiB of the body; `JSON.parse` in a `try`; `mapError({ kind: 'http', status, headers, body })`; scrub the message only when `reason === null` (the chat-route rule, `chat-route.ts:109-112`). A registered reason (the codes of Task 7, `rate-limited`, `insufficient-permissions`) keeps its gateway message.
- `proxy.ts`: add `'/api/decision-trace'` to `publicPaths`.

- [ ] **Step 1: Write the failing tests**

In the style of `tests/unit/chat-route.test.ts` (injected deps, no fetch faking):

```ts
describe('the local checks, in order', () => {
  it('refuses a foreign origin with 403 and never calls the gateway', async () => { /* fetchTrace not called */ });
  it('refuses a non-JSON body with 415', async () => {});
  it('answers 401 without a session', async () => {});
  it('refuses a body without a Z time with 400', async () => {});
  it('refuses an unknown body key with 400', async () => {});
});
it('sends the session bearer, the org header and the correlation id', async () => {
  expect(fetchTrace).toHaveBeenCalledWith('http://gateway.test', 'session-token', { org: ORG, since, until }, CORRELATION, expect.any(AbortSignal));
});
it('passes a 200 body through as a stream with no-store', async () => { /* response.body is the upstream stream object; header no-store */ });
it('keeps the gateway message of a registered reason', async () => { /* 400 decision-range-invalid message "The range is longer than 30 days…" reaches the client */ });
it('maps a gateway 404 to the not-available message', async () => {});
it('a_non_json_gateway_error_is_scrubbed', async () => { /* 502 with text/html body: status 502, generic message, no throw */ });
```

`proxy.test.ts`: `/api/decision-trace` passes without a session redirect.

- [ ] **Step 2: Run, expect FAIL**

Run: `moon run gateway-console-ts:test`
Expected: FAIL, the module does not exist.

- [ ] **Step 3: Implement, then move the shared checks out of `chat-route.ts`**

- [ ] **Step 4: Run, expect PASS**

Run: `moon run gateway-console-ts:test gateway-console-ts:typecheck ts:lint ts:fmt`
Expected: PASS, `chat-route.test.ts` unchanged and green.

- [ ] **Step 5: Commit**

```bash
git add ts/apps/gateway-console
git commit -m "feat(ts): add the decision trace BFF route to the gateway console (SMA-802)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

### Task 19: The console page and form

**Files:**
- Create: `ts/apps/gateway-console/app/(console)/orgs/[org]/decision-trace/page.tsx`
- Create: `ts/apps/gateway-console/app/_components/decision-trace-form.tsx` (client component)
- Create: `ts/apps/gateway-console/app/_components/decision-trace-file.ts` (pure helpers)
- Modify: `ts/apps/gateway-console/app/_components/gateway-state.ts:13-33`
- Modify: `ts/apps/gateway-console/app/(console)/orgs/[org]/page.tsx:53-57` (a link beside the Playground link)
- Test: `ts/apps/gateway-console/tests/unit/decision-trace-file.test.ts`, `ts/apps/gateway-console/tests/unit/decision-trace-form.test.tsx`, `ts/apps/gateway-console/tests/unit/gateway-state.test.ts`

**Interfaces:**
- Consumes: Task 18's route at `/gateway/api/decision-trace`; Task 7 key `gateway.decision.trace`.
- Produces:

```ts
// gateway-state.ts
export const DECISION_TRACE_CAPABILITY = 'gateway.decision.trace';
// GatewayView gets: decisionTrace: boolean  (state === 'available' && capabilities.includes(DECISION_TRACE_CAPABILITY))
// decision-trace-file.ts
export function utcStamp(rfc3339: string): string;                         // '2026-11-01T00:00:00Z' -> '20261101T000000Z'
export function traceFileName(org: string, since: string, until: string): string; // 'decision-trace-<org>-<since>-<until>.trace'
export function fromUtcInput(value: string): string;                       // '2026-11-01T00:00' -> '2026-11-01T00:00:00Z'
export const FORBIDDEN_MESSAGE = 'You do not have permission to export the decision trace of this org.';
// decision-trace-form.tsx
export function DecisionTraceForm(props: { orgId: string }): ReactElement;
```

Page: the same prelude as `playground/page.tsx:20-35` (`isUuid` → `notFound()`, `loadSettingsPrelude`, `loadOrganizationHead`, `Breadcrumbs`). If `!gatewayView(gateway).decisionTrace`, render `NOT_AVAILABLE_MESSAGE` (from Task 18) and no form. No `mayI` (D23). The org page gets `<ZoneLink prefetch={false} href={`${path}/decision-trace`} className="hover:underline" data-testid="decision-trace-link">Decision trace</ZoneLink>` beside the Playground link (the gateway console has no Primary-nav entry for the playground; `lib/nav.ts:22-26` holds only Overview).

Form: From and To as `<input type="datetime-local">` labelled "(UTC)", Principal and API key text inputs (optional), "Export trace" button. On submit: `fetch('/gateway/api/decision-trace', { method: 'POST', headers: { 'content-type': 'application/json' }, body })`. On 200: parse the JSON, build `new Blob([body.trace], { type: 'text/plain' })`, save it at once through an `<a download>` and `URL.createObjectURL`, keep the Blob for "Save again", and show "<n> lines exported", the file name, "Skipped: <reason> <n> · …", every summary line and every warning (`body.until` is the clamped one; the file name uses the body's `since` and `until`). On 403: `FORBIDDEN_MESSAGE`. On 400, 413, 429 and others: the error message of the BFF body. While the request runs, the button is disabled.

- [ ] **Step 1: Write the failing tests**

```ts
it('utcStamp and traceFileName', () => {
  expect(utcStamp('2026-11-01T00:00:00Z')).toBe('20261101T000000Z');
  expect(traceFileName(ORG, '2026-11-01T00:00:00Z', '2026-11-08T00:00:00Z')).toBe(`decision-trace-${ORG}-20261101T000000Z-20261108T000000Z.trace`);
  expect(fromUtcInput('2026-11-01T00:00')).toBe('2026-11-01T00:00:00Z');
});
it('gatewayView sets decisionTrace only for an available gateway with the key', () => {});
// decision-trace-form.test.tsx, in the style of tests/unit/playground.test.tsx
it('saves the trace and shows the counts and the warnings', async () => {});
it('an_empty_trace_saves_an_empty_file', async () => { /* trace "" → a Blob of size 0, "0 lines exported", the correct file name */ });
it('save again saves the same Blob', async () => {});
it('shows the permission message on 403', async () => {});
it('shows the gateway message on 400, 413 and 429', async () => {});
```

- [ ] **Step 2: Run, expect FAIL**

Run: `moon run gateway-console-ts:test`
Expected: FAIL, the modules do not exist.

- [ ] **Step 3: Implement**

- [ ] **Step 4: Run, expect PASS**

Run: `moon run gateway-console-ts:test gateway-console-ts:typecheck gateway-console-ts:build ts:lint ts:fmt`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add ts/apps/gateway-console
git commit -m "feat(ts): add the decision trace export page to the gateway console (SMA-802)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

An e2e test is optional (spec §6). This plan adds none: the two-zone tier needs a gateway with `[decision_log.export]` and a NATS stack, which it does not start today.

### Task 20: PR 2 — run the full gate graph

**Files:** none.

- [ ] **Step 1: Run the full graph under system bash 3.2**

The same command and shim as Task 6 Step 1.
Expected: every task passes except the bash-4+ gates (bash 3.2 artifacts). `paigasus-gateway-rs:test`, `paigasus-iam-rs:test` and `gateway-console-ts:test-e2e` need Docker.

- [ ] **Step 2: Re-run the bash-4+ gates under Homebrew bash, for each one the graph selected**

The same five commands as Task 6 Step 2. Expected: each exits 0. `repo:ruff-ci` is selected by the regenerated Python under `py/packages/paigasus-proto/`.

- [ ] **Step 3: `repo:actionlint`**

As Task 6 Step 3.

- [ ] **Step 4: Check the deploy note**

The PR 2 body holds the deploy order, the Task 11 numbers and the Task 12 cleanup time. Then follow the feature-factory open-pr stage.

---

## Files touched

**Part 1 (PR 1):** `rs/crates/libs/paigasus-iam-core/src/authz/{action.rs,schema.rs,roles.rs,engine.rs}`, `rs/crates/libs/paigasus-iam-core/src/audit.rs`, `rs/crates/services/paigasus-iam/src/adapters/persistence/{migration/m0017_audit_log_allowed.rs,migration/mod.rs,pg_partition_maintainer.rs}`, `rs/crates/services/paigasus-iam/src/config.rs`, `rs/crates/services/paigasus-iam/tests/{authz_bootstrap.rs,audit_log_pg.rs,grpc_audit.rs,http_audit.rs,audit_log_partition_pg.rs,audit_partition_maintenance_pg.rs,nats_permissions.rs}`, `ops/nats/{subjects.env,check-subjects.sh,provision-decisions.sh,permissions.md,README.md,test/accounts.conf.tmpl}`, `docs/ops/RUNBOOK-nats.md`.

**Part 2 (PR 2):** `contracts/proto/paigasus/{iam/v1/iam.proto,common/v1/error.proto,common/v1/service_info.proto}` and the generated Rust, Python and TS; `rs/crates/libs/paigasus-proto/src/{error.rs,capability.rs}`; `ts/packages/paigasus-discovery/{src/types.ts,tests/vocabulary.test.ts}`, `ts/packages/paigasus-proto/src/capability.test.ts`; `rs/crates/libs/paigasus-iam-core/src/authz/{ports.rs,action.rs}`; `rs/crates/services/paigasus-iam/src/adapters/{authz/cedar_authorizer.rs,grpc/authz.rs,grpc/convert.rs}`, `rs/crates/services/paigasus-iam/src/application/authorize.rs`, `rs/crates/services/paigasus-iam/tests/grpc_authz.rs`; `rs/crates/services/paigasus-agent-host/tests/support/fake_iam.rs`; `rs/crates/libs/paigasus-observability/src/names.rs`; `rs/crates/services/paigasus-gateway/{Cargo.toml,gateway.toml.example,src/main.rs,src/config.rs,src/service_info.rs,src/domain/mod.rs}`, `src/application/{mod.rs,decision_export.rs,decision_source.rs,decision_trace.rs}`, `src/adapters/decision_log/{mod.rs,reader.rs,export_source.rs}`, `src/adapters/iam/client.rs`, `src/adapters/http/{mod.rs,auth.rs,error.rs,decision_trace.rs}`, and the gateway tests (`decision_export_nats.rs`, `decision_trace_service.rs`, `decision_trace_http.rs`, plus the `AppState`/`Capabilities`/`impl Iam` literal sites listed in Tasks 13, 14 and 17); `rs/Cargo.lock`; `ts/apps/gateway-console/{proxy.ts,app/api/decision-trace/route.ts,lib/decision-trace-route.ts,lib/decision-trace-client.ts,lib/route-checks.ts,lib/chat-route.ts,app/_components/{gateway-state.ts,decision-trace-form.tsx,decision-trace-file.ts},app/(console)/orgs/[org]/page.tsx,app/(console)/orgs/[org]/decision-trace/page.tsx}` and its unit tests.
