# Deferred tool call approvals, PR 1 (agent host, contracts, IAM, gateway core) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A `Defer` decision ends the run cleanly, the host sends an approval request, the inbox principal approves or denies through a reply endpoint, and the next claim resumes the same session and runs the approved call at most once.

**Architecture:** Pure rules go into `paigasus-agent-host-core`: the state machine, the RFC 8785 text, the event classifier, the resolution planner, the approval texts and two ports (`DeferGate`, `ApprovalIssuer`). The service crate adds the SHA-256 and HMAC code (`aws_lc_rs`), migration m0013, the defer commit, the reply endpoint (HTTP and gRPC), the claim changes, the resolution step and the resume run. Contracts get the agents/v1 messages, `ApprovalService`, the IAM `principal_kind` and the decision basis `APPROVAL`.

**Tech Stack:** Rust 2024 (rust-version 1.95), sea-orm with raw SQL, axum, tonic/prost, buf, `aws-lc-rs` 1.19, Helikon `paigasus-helikon` =0.12.0 (core 0.9.0, runtime-tokio 0.4.0), proptest, testcontainers (Postgres).

**Spec:** `docs/superpowers/specs/2026-12-15-sma-795-deferred-approvals-design.md` (revision 3, approved by Sven). Read it before each task. Section numbers (§6.4) and call ids (C37) point into it. This plan covers PR 1 only (§10 items 1 to 8). The gateway-console page, the SDK agents client and the chart PR-2 work are NOT in this plan.

## Global Constraints

- **No issue key in any commit (D7, C30).** No commit subject or body may hold the string `SMA-` followed by `795`. Name the work "deferred tool call approvals". Do not put the key in a code comment, a README line or a test name either: a reviewer cannot tell those apart from commit text. Citing the spec file path is allowed only in this plan.
- Branch: `feature/deferred-approvals-host` (already checked out in the worktree). Do not rename it.
- Commits: conventional, with a workspace scope (`feat(rs): …`, `feat(contracts): …`, `test(rs): …`, `docs(rs): …`). Body lines are 100 characters or less. No `#NNN` line in a body. The last body line is exactly `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never `--no-verify`. Never `--amend` followed by `reset`.
- Every new source file starts with an SPDX header: `// SPDX-License-Identifier: Apache-2.0` (Rust, proto). SQL text inside Rust needs no header.
- Rust crates: edition 2024, rust-version 1.95. No new crate.
- **`paigasus-agent-host-core` gets NO new dependency.** Its A1 guard (`src/lib.rs:70`, `ALLOWED`) must stay green. So the RFC 8785 module uses only `std` and `serde_json`, and every SHA-256 or HMAC call lives in the service crate with `aws_lc_rs::digest::SHA256` and `aws_lc_rs::hmac` (C38). `hmac 0.13` and `sha2 0.11` stay dev-dependencies of the service crate, as the independent test oracle.
- Dead code is a hard error. Each task must pass `cargo clippy --workspace --locked -- -D warnings` alone. A `pub` item of a library crate (`paigasus-agent-host-core`, `paigasus-gateway-core`, and the `pub mod`s of the `paigasus-agent-host` lib) may wait for a later task. A private item or a private field may not.
- Rust commands run from `rs/`. Put the proto shims on `PATH` on a line of its own: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Tests: `cargo nextest run --locked --no-tests=pass -p <crate> …`. The agent host needs `--features test-model`. A filtered Docker run needs `PAIGASUS_REQUIRE_DOCKER=1`. If Docker is down, report it. Do not mark a Docker test as passed.
- **A new `*_pg` test binary must go into the container-group filter of `rs/.config/nextest.toml` (line 242).** That filter names each agent-host binary.
- A `.proto` edit needs `moon run contracts:fmt contracts:lint contracts:generate` (or `buf format -w` first). Commit the regenerated Rust, Python and TypeScript bindings, or the codegen-drift step reds. `moon run contracts:breaking` must pass (additive only).
- A new error reason needs three edits: `error.proto`, the `EXPECTED_REASONS` mirror in `rs/crates/libs/paigasus-proto/src/error.rs` (around line 302), and the table in `rs/crates/libs/paigasus-proto/tests/agents_smoke.rs:117`. A new Rust file that emits a reason goes into `MANIFEST` of `ci/error-registry/check.py` as `emits`, with a membership test.
- A new metric name goes into `rs/crates/libs/paigasus-observability/src/names.rs`, with its labels in the doc comment. The `repo:observability-drift` gate checks it.
- Exact values (copy them byte for byte):
  - Sources: `urn:paigasus:agents:approval` (decision events), `urn:paigasus:agents:outbox` (webhook), `urn:paigasus:agents:timer:system` (expiry timers, existing).
  - Event types: `agents.approval.decision`, `agents.outbox.approval_request`. Decision event `ce_id`: `approval:<row id>`.
  - Outbox kind: `approval_request`, `pacing_exempt = true`.
  - Token: `v1.<b64url(id ‖ nonce)>.<b64url(mac)>`, base64url with no padding. MAC: HMAC-SHA256 over length-prefixed fields in this order: `paigasus-approval-v1`, `inbox_id`, `thread_id`, `id`, `deferral_id`, `call_id`, `args_hash`, `expires_at` as Unix seconds, `nonce`.
  - `approval_url` = `approvals.link_base_url` + `/` + token.
  - Timer note: `approval expiry`. Timer: `origin = 'system'`, `kind = 'follow_up'`.
  - Prompt: `The agent wants to run the tool \`<tool>\`. A policy needs your approval for this call.` Warning line (C53): `Warning: an earlier approved call with the same tool and arguments may have run already. Its outcome is unknown.`
  - Subject: `Approval needed: <agent name> wants to run <tool>`, control characters become spaces, at most 200 characters.
  - Deny texts (with `code::` entries): `APPROVAL_NO_APPROVER` = `no approver available: the inbox principal cannot sign in`; `APPROVAL_UNHASHABLE` = `this call cannot wait for an approval: an argument holds a number that the host cannot check`; `APPROVAL_NO_CHANNEL` = `this call needs a human approval, and the principal has no delivery channel`; `APPROVAL_LIMIT` = `this call needs a human approval, and the inbox has too many open approval requests`. `APPROVAL_NEEDED` stays as it is.
  - Resolution texts: `the approver denied this call`, `approval expired`, `superseded by a new user message`, `outcome unknown: the approved call may or may not have run`.
  - Error reasons: `ERROR_REASON_APPROVAL_NOT_FOUND = 926`, `ERROR_REASON_APPROVAL_FORBIDDEN = 927`, `ERROR_REASON_APPROVAL_EXPIRED = 928`, `ERROR_REASON_APPROVAL_CLOSED = 929` (C22).
  - Config defaults and ranges: `ttl_secs` 259200 (300 to 2592000); `display_args_max_bytes` 4096 (256 to 16384); `max_open_per_inbox` 20 (1 to 500); key files at least 32 bytes.
  - The last migration: `m0013_create_pending_tool_call`.
- Do not install host software (`brew`, global `cargo install`). Use `docker run ubuntu:24.04` if a Linux tool is needed.
- Write comments and docs in ASD-STE100 Simplified Technical English. Technical names stay as they are.
- No log line, metric label, span attribute or error text holds a token, an approval URL path, raw args, the display copy or the prompt (A3, C50).

## Review Focus

1. **Object keys outside the Basic Multilingual Plane, and numbers such as `-0`, `1e21`, `1e-7` and `5e-324`, in the tool args.** RFC 8785 sorts by UTF-16 code units and writes numbers in the ECMAScript form. A `str::cmp` sort or Rust's `{}` float text gives a different hash, and the approved call is then refused as a mismatch. Tests in Task 2: `keys_sort_by_utf16_code_units`, `numbers_use_the_ecmascript_form`.
2. **A display copy cut inside a multi-byte character at `display_args_max_bytes`.** The cut must fall on a char boundary, and `display_truncated` must be true. Test in Task 4: `the_display_copy_is_cut_on_a_char_boundary`.
3. **An agent name or tool name with CR, LF or other control characters in the email subject.** A raw newline in a header is a header injection. Test in Task 4: `the_subject_has_no_control_characters_and_at_most_200_chars`.
4. **A decision event and a superseding user message in the same claimed batch.** The person's approval must stay; only the `open` rows become `superseded`. Test in Task 3: `an_approval_and_a_superseding_event_in_one_batch_keep_the_approval`.
5. **A token with the right prefix but the wrong length, extra padding, or a trailing slash in the route.** Each must give the same `approval-not-found` body as a wrong MAC, and never a 500. Tests in Task 9: `a_token_of_the_wrong_length_is_not_found`, and Task 12: `every_bad_token_gets_the_same_not_found_body`.

---

## File Structure

`paigasus-agent-host-core` (`rs/crates/libs/paigasus-agent-host-core/src/`):
- `deferral.rs` → becomes `deferral/mod.rs` (state machine, `Decision`, `ResolutionOutcome`, `ArgsHash`, `PendingToolCall`), plus `deferral/classify.rs` (event classes, C34), `deferral/plan.rs` (the planner, C44), `deferral/approval.rs` (texts, display copy, `ApprovalIssuer` port, C37).
- `jcs.rs` (new): RFC 8785 text and the number rule.
- `ids.rs`: `PendingCallId`.
- `permission/{decider.rs, ports.rs, reasons.rs, testing.rs}`: `DeferGate`, `PrincipalKind`, `Basis::Approval`, new reasons.
- `run.rs`, `outbox/mod.rs`, `timer/mod.rs`, `fault.rs`: new variants and fields.

`paigasus-agent-host` (`rs/crates/services/paigasus-agent-host/src/`):
- `adapters/approvals/` (new): `mod.rs`, `hash.rs` (SHA-256 of the JCS text), `token.rs` (format, sign, verify), `issuer.rs` (`HmacApprovalIssuer`), `gate.rs` (`RunDeferGate`), `decision_data.rs` (proto3 JSON of `ApprovalDecision` and `ApprovalRequest`).
- `adapters/persistence/migration/m0013_create_pending_tool_call.rs` (new), `adapters/persistence/pending_calls.rs` (new: row reads, guarded updates, the thread-close helper), `adapters/persistence/approval_store.rs` (new: the reply transaction).
- `adapters/persistence/run_commit/{commit.rs, outbox.rs, compaction.rs, approvals.rs (new: step 5b and the resolving step)}`.
- `adapters/persistence/lease_store/claim.rs`, `adapters/persistence/agent_registry.rs`, `timer_store.rs`, `timer_rows.rs`, `scheduler.rs`, `delivery_queue.rs`.
- `adapters/timer_event.rs`, `adapters/helikon/{permissions.rs, classify.rs, resume.rs (new: resume input and the tool wrapper)}`, `adapters/iam/client.rs`, `adapters/outbox/` (webhook data).
- `application/approvals.rs` (new: `ApprovalDesk`), `application/worker/{ports.rs, run.rs, resolution.rs (new)}`.
- `adapters/http/approvals.rs` (new), `adapters/grpc/approval_service.rs` (new), `config.rs`, `main.rs`, `adapters/boot.rs`.
- Tests: `tests/approvals_*.rs` (new), `tests/schema_pg.rs`, `tests/claim_pg.rs`, `tests/support/`.

Other crates: `paigasus-egress-core/src/control.rs`, `paigasus-gateway-core/src/decision_log/agent.rs`, `paigasus-iam/src/{application/agent_principals.rs, adapters/grpc/authz.rs}`, `paigasus-observability/src/names.rs`, `paigasus-proto` (generated, `error.rs`, `tests/agents_smoke.rs`).

Docs: agent-host `README.md`, `agent-host.toml.example`, egress-proxy `README.md`, `docs/ops/RUNBOOK-agent-host.md`, `charts/paigasus/values.yaml` (comments only), `charts/paigasus/README.md`.

---

### Task 1: Core state machine, `Decision`, `ResolutionOutcome`, `ArgsHash`, `PendingCallId`

**Files:**
- Move: `rs/crates/libs/paigasus-agent-host-core/src/deferral.rs` → `src/deferral/mod.rs` (`git mv`)
- Modify: `src/ids.rs` (add `uuid_id!(/// The host id of a pending tool call. The token carries it., PendingCallId, "pending_tool_call");` next to `ThreadId`, line 137)
- Test: `src/value_object_tests.rs` (replace `pending_tool_call_state_allows_only_the_adr_transitions`, line 190, and `pending_tool_call_state_serializes_in_snake_case`, line 217)

**Interfaces:**
- Produces, in `paigasus_agent_host_core::deferral`:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "snake_case")]
  pub enum PendingToolCallState { Open, Decided, Expired, Superseded, Executing, Resolved }
  impl PendingToolCallState { pub fn as_str(self) -> &'static str; pub fn parse(s: &str) -> Option<Self>; }
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "snake_case")]
  pub enum Decision { Approve, Deny }            // as_str / parse: "approve", "deny"
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "snake_case")]
  pub enum ResolutionOutcome { Executed, Denied, Expired, Superseded, OutcomeUnknown, Refused, Abandoned } // as_str / parse: the §6.6 CHECK words
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
  pub struct ArgsHash([u8; 32]);
  impl ArgsHash { pub fn from_bytes(b: [u8; 32]) -> Self; pub fn as_bytes(&self) -> &[u8; 32]; pub fn to_hex(&self) -> String; pub fn from_hex(s: &str) -> Option<Self>; } // 64 lowercase hex
  /// The progress of one row plus the one-time decision (C36).
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub struct CallStatus { pub state: PendingToolCallState, pub decision: Option<Decision>, pub outcome: Option<ResolutionOutcome> }
  impl CallStatus {
      pub fn open() -> Self;
      pub fn decide(self, d: Decision) -> Result<Self, DomainError>;        // Open → Decided, sets decision once
      pub fn expire(self) -> Result<Self, DomainError>;                     // Open → Expired
      pub fn supersede(self) -> Result<Self, DomainError>;                  // Open → Superseded
      pub fn start_executing(self) -> Result<Self, DomainError>;            // Decided + Approve → Executing
      pub fn resolve(self, o: ResolutionOutcome) -> Result<Self, DomainError>; // Executing | Decided+Deny | Expired | Superseded → Resolved
      pub fn abandon(self, o: ResolutionOutcome) -> Result<Self, DomainError>; // any but Resolved → Resolved; o must be Abandoned or Refused
  }
  #[derive(Debug, Clone, PartialEq)]
  pub struct PendingToolCall {
      pub id: PendingCallId, pub inbox: InboxId, pub thread: ThreadId, pub run: RunId,
      pub deferral_id: DeferralId, pub call_id: CallId, pub tool: String, pub handoff_path: Vec<String>,
      pub prompt: String, pub display_args: String, pub display_truncated: bool, pub args_hash: ArgsHash,
      pub expires_at: Timestamp, pub status: CallStatus,
  }
  ```
- `DomainError::InvalidTransition` keeps its shape. If it holds `PendingToolCallState` for `from` and `to`, keep that; a wrong `abandon` outcome gives `InvalidTransition { from, to: Resolved }`.

- [ ] **Step 1: Write the failing tests** in `value_object_tests.rs`:
  - `pending_tool_call_state_allows_only_the_table_transitions`: walk every `(state, decision)` pair and every method. Only the six rows of §6.2 give `Ok`. Every other call gives `Err(DomainError::InvalidTransition { .. })`.
  - `a_decision_is_written_once`: `open().decide(Approve)?.decide(Deny)` is `Err`; `decide` on `Expired` is `Err`.
  - `start_executing_needs_an_approval`: `Decided` + `Deny` gives `Err`.
  - `resolve_rejects_an_approved_row_that_did_not_execute`: `Decided` + `Approve` → `resolve(Executed)` is `Err`.
  - `abandon_takes_only_abandoned_or_refused`: `abandon(Executed)` is `Err`; `abandon(Refused)` from `Executing` is `Ok`; `abandon` on `Resolved` is `Err`.
  - `no_transition_changes_the_decision`: for each allowed transition from a decided status, the result keeps the same `decision`.
  - `the_state_words_match_the_m0013_check`: `as_str` of the six states, two decisions and seven outcomes equals the words of §6.6; `parse(as_str(x)) == Some(x)`.
  - `args_hash_hex_round_trips`: 64 lowercase hex characters; `from_hex` refuses 63 characters, uppercase and non-hex.
- [ ] **Step 2: Run** `cargo nextest run --locked --no-tests=pass -p paigasus-agent-host-core -E 'test(pending_tool_call) | test(decision) | test(args_hash) | test(abandon) | test(start_executing) | test(resolve_rejects)'`. Expected: FAIL (types missing).
- [ ] **Step 3: Implement** the types above. Remove the old `approve`/`deny` methods and the `args` field. Nothing outside tests uses them (§6.2).
- [ ] **Step 4: Run** the Step 2 command, then `cargo clippy -p paigasus-agent-host-core --locked -- -D warnings`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the pending tool call states for deferred tool call approvals`.

### Task 2: RFC 8785 text and the number rule

**Files:**
- Create: `rs/crates/libs/paigasus-agent-host-core/src/jcs.rs`
- Modify: `src/lib.rs` (`pub mod jcs;`)

**Interfaces:**
- Produces, in `paigasus_agent_host_core::jcs`:
  ```rust
  #[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
  pub enum JcsError { #[error("a number is not finite")] NonFinite }
  /// RFC 8785 text of `value`: keys sorted by UTF-16 code units, ECMAScript number text, minimal string escapes.
  pub fn to_jcs(value: &serde_json::Value) -> Result<String, JcsError>;
  /// §6.5 number rule: every integer has |n| <= 2^53; a float always passes.
  pub fn numbers_survive_f64(value: &serde_json::Value) -> bool;
  ```
- Number text: take the shortest round-trip digits and the exponent from `format!("{:e}", x)` (Rust std gives the shortest round-trip digits), then apply the ECMAScript `Number::toString` rules (RFC 8785 §3.2.2.3): `-0` → `0`; exponent in `[-6, 21)` → plain decimal; else `d.ddde±n` with an explicit `+`. An integer `serde_json::Number` (u64/i64) is converted with `as f64` first, as JCS requires.

- [ ] **Step 1: Write the failing tests** (inline `#[cfg(test)]` in `jcs.rs`):
  - `numbers_use_the_ecmascript_form`: the RFC 8785 Appendix B table. At least: `0` → `0`, `-0.0` → `0`, `1e21` → `1e+21`, `1e20` → `100000000000000000000`, `1e-7` → `1e-7`, `1e-6` → `0.000001`, `5e-324` → `5e-324`, `1.7976931348623157e308` → `1.7976931348623157e+308`, `9007199254740992` → `9007199254740992`, `-1.5` → `-1.5`, `0.1` → `0.1`, `123456789012345680000` → `123456789012345680000`.
  - `keys_sort_by_utf16_code_units`: object with keys `"\u{20ac}"`, `"\r"`, `"\u{fb33}"`, `"1"`, `"\u{1f600}"`, `"\u{80}"`, `"ö"` gives the RFC 8785 §3.2.3 order (the `"\u{1f600}"` surrogate pair sorts before `"\u{fb33}"`).
  - `strings_use_minimal_escapes`: the string U+0000, U+001F, `"`, `\`, `/`, U+007F, `é` gives `"\u0000\u001f\"\\/` followed by the raw U+007F and the raw `é`, then `"`. Only control characters below U+0020, `"` and `\` are escaped; `\b \t \n \f \r` use their short forms.
  - `two_key_orders_give_one_text`: `{"b":1,"a":[true,null]}` and `{"a":[true,null],"b":1}` give the same text `{"a":[true,null],"b":1}`.
  - `the_number_rule_holds_at_2_pow_53`: `9007199254740992` passes, `9007199254740993` fails, `-9007199254740993` fails, `1e300` passes, a nested array with a big integer fails.
- [ ] **Step 2: Run** `cargo nextest run --locked --no-tests=pass -p paigasus-agent-host-core -E 'test(jcs::)'`. Expected: FAIL.
- [ ] **Step 3: Implement** `to_jcs` and `numbers_survive_f64`. No new dependency (the A1 guard test `the_core_crate_depends_on_no_io_crate` must stay green).
- [ ] **Step 4: Run** the Step 2 command and `cargo nextest run --locked -p paigasus-agent-host-core -E 'test(the_core_crate_depends_on_no_io_crate)'`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add an RFC 8785 canonical JSON module to the agent host core`.

### Task 3: The event classifier and the resolution planner

**Files:**
- Create: `src/deferral/classify.rs`, `src/deferral/plan.rs` (core)
- Modify: `src/deferral/mod.rs` (`pub mod classify; pub mod plan;`), `src/timer/mod.rs` (add `pub const TIMER_SOURCE_SYSTEM: &str = "urn:paigasus:agents:timer:system";` and `pub const TIMER_SOURCE_AGENT` with the value of `adapters/timer_event.rs:20`'s sibling), and `rs/crates/services/paigasus-agent-host/src/adapters/timer_event.rs` (its `SOURCE_SYSTEM` and `SOURCE_AGENT` re-export the core constants, so one value exists)

**Interfaces:**
- Produces, in `deferral::classify`:
  ```rust
  pub const APPROVAL_SOURCE: &str = "urn:paigasus:agents:approval";
  pub const APPROVAL_DECISION_TYPE: &str = "agents.approval.decision";
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub enum Trigger { Decision { deferral: Option<DeferralId> }, Expiry { deferral: DeferralId } }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub enum EventClass { Trigger(Trigger), Superseding, Parked, Normal }
  pub struct EventFacts<'a> {
      pub source: &'a str,
      pub timer_deferral: Option<DeferralId>,   // data.deferralId, read only for TIMER_SOURCE_SYSTEM
      pub decision_deferral: Option<DeferralId>, // data.deferralId of an approval event
      pub own_thread: Option<ThreadId>,          // the event's own threadid
      pub resolved_thread: ThreadId,             // after resolve()
      pub resolved_open_deferral: bool,
  }
  pub fn classify_event(f: &EventFacts<'_>) -> EventClass;
  ```
  Rules (§6.11, C15, C34): a trigger is `source == APPROVAL_SOURCE`, or `source == TIMER_SOURCE_SYSTEM` with `timer_deferral` set. Otherwise, when `resolved_open_deferral`: a timer source (`starts_with("urn:paigasus:agents:timer:")`) → `Parked`; `own_thread == Some(resolved_thread)` → `Superseding`; else (a predecessor) → `Parked`. Otherwise `Normal`.
- Produces, in `deferral::plan`:
  ```rust
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct LiveRow { pub id: PendingCallId, pub deferral_id: DeferralId, pub tool: String, pub args_hash: ArgsHash,
      pub status: CallStatus, pub expires_at: Timestamp, pub executing_run: Option<RunId> }
  /// Step 0 of §6.11: read before the transaction.
  #[derive(Debug, Clone, Default, PartialEq, Eq)]
  pub struct SessionFacts { pub open_deferrals: BTreeSet<DeferralId>, pub stored_hashes: BTreeMap<DeferralId, ArgsHash> }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct RowChange { pub id: PendingCallId, pub expected: PendingToolCallState, pub to: CallStatus }
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum ResumeResolution { Approved, Denied(&'static str) }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub enum PlanVerdict {
      Wait,                                                   // a row is still open
      Resume(Vec<(DeferralId, ResumeResolution, ResolutionOutcome)>), // expected outcome per row; Executed is provisional (C54)
      CloseThread,                                            // a step-7 mismatch: changes hold Refused/Abandoned
  }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct ResolutionPlan { pub changes: Vec<RowChange>, pub verdict: PlanVerdict, pub cancel_timers: Vec<DeferralId> }
  pub const DENIED_BY_APPROVER: &str = "the approver denied this call";
  pub const APPROVAL_EXPIRED: &str = "approval expired";
  pub const SUPERSEDED: &str = "superseded by a new user message";
  pub const OUTCOME_UNKNOWN: &str = "outcome unknown: the approved call may or may not have run";
  pub fn plan_resolution(rows: &[LiveRow], batch: &[EventClass], session: &SessionFacts, now: Timestamp, run: RunId) -> ResolutionPlan;
  /// The resolved outcome at the resuming run commit, for an `Executing` row of this run.
  pub fn executed_or_refused(invoked: bool) -> ResolutionOutcome;
  ```
  The planner does steps 4 to 8 of §6.11 in that order, using the `CallStatus` methods only: expiry (named row, or `expires_at <= now`), supersede (only `open` rows), wait, check (set of `deferral_id`s equals `open_deferrals`, and each approved row's `args_hash` equals `stored_hashes`), marker (`Decided`+`Approve` → `Executing`). Resolution table of §6.11: `Executing` by this run → `Approved`; `Executing` by an earlier run → `Denied(OUTCOME_UNKNOWN)` / `OutcomeUnknown`; `Decided`+`Deny` → `Denied(DENIED_BY_APPROVER)` / `Denied`; `Expired` → `Denied(APPROVAL_EXPIRED)` / `Expired`; `Superseded` → `Denied(SUPERSEDED)` / `Superseded`. On `CloseThread`, a row whose hash differs gets `abandon(Refused)`, every other live row `abandon(Abandoned)`, and `cancel_timers` holds every live row. The function reads no clock and no database.

- [ ] **Step 1: Write the failing tests.**
  - In `classify.rs`: `a_decision_event_is_a_trigger_on_any_thread`, `a_system_timer_with_a_deferral_is_a_trigger`, `a_system_timer_without_a_deferral_is_parked_on_a_deferred_thread`, `an_agent_timer_is_parked_on_a_deferred_thread`, `an_event_naming_the_deferred_thread_supersedes`, `an_event_of_a_predecessor_thread_is_parked` (own_thread ≠ resolved_thread, open deferral), `an_event_with_no_threadid_is_normal`, `every_event_on_a_thread_with_no_deferral_is_normal_or_a_trigger`.
  - In `plan.rs` (unit): `one_open_row_waits`; `two_calls_one_approved_waits_and_marks_nothing`; `all_decided_marks_every_approval_executing` (two approvals → two `Executing` changes with `expected = Decided`); `an_overdue_row_expires_without_a_timer_event` (C16); `a_named_expiry_expires_only_that_row`; `an_approval_and_a_superseding_event_in_one_batch_keep_the_approval` (Review Focus 4: rows A `Decided/Approve`, B `Open`, batch `[Trigger(Decision), Superseding]` → B `Superseded`, A `Executing`, verdict `Resume` with A `Approved` and B `Denied(SUPERSEDED)`); `an_earlier_executing_row_gives_outcome_unknown`; `a_hash_mismatch_closes_the_thread_with_refused_and_abandoned`; `a_missing_open_deferral_closes_the_thread`; `the_resolution_texts_are_fixed` (the four constants equal §6.11 byte for byte).
  - In `plan.rs` (proptest, `proptest!` with random rows of 1 to 6, random statuses, random batches, random `now`): `planned_changes_follow_the_transition_table` (applying each `to` via the `CallStatus` method from `expected` is `Ok`), `the_planner_never_changes_a_decision`, `a_superseding_batch_leaves_no_open_row`, `every_change_expects_the_current_state` (`expected == row.status.state`).
- [ ] **Step 2: Run** `cargo nextest run --locked --no-tests=pass -p paigasus-agent-host-core -E 'test(deferral::)'`. Expected: FAIL.
- [ ] **Step 3: Implement** both modules. Move the timer source values into core; `timer_event.rs` uses `pub use paigasus_agent_host_core::timer::{TIMER_SOURCE_SYSTEM as SOURCE_SYSTEM, TIMER_SOURCE_AGENT as SOURCE_AGENT};` so the existing tests stay green.
- [ ] **Step 4: Run** the Step 2 command and `cargo nextest run --locked -p paigasus-agent-host --features test-model -E 'test(timer_event)'`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the event classes and the resolution planner for deferred calls`.

### Task 4: Approval texts, the display copy and the `ApprovalIssuer` port

**Files:**
- Create: `src/deferral/approval.rs` (core)
- Modify: `src/deferral/mod.rs` (`pub mod approval;`)

**Interfaces:**
- Consumes: `PendingToolCall`, `ArgsHash`, `CallStatus` (Task 1); `Timer`, `TimerParts` (existing); `OutboxPayload` (changed in Task 10, so this task does not name it).
- Produces, in `deferral::approval`:
  ```rust
  pub fn approval_prompt(tool: &str, outcome_unknown_warning: bool) -> String;   // the fixed text of §6.3, plus the C53 line
  pub fn display_copy(redacted_args: &serde_json::Value, max_bytes: usize) -> (String, bool); // canonical JSON text, cut on a char boundary
  pub fn approval_subject(agent_name: &str, tool: &str) -> String;               // control chars → ' ', max 200 chars
  pub struct BodyFacts<'a> { pub agent_name: &'a str, pub tool: &'a str, pub prompt: &'a str, pub approval_url: &'a str,
      pub args_hash: &'a ArgsHash, pub expires_at: Timestamp, pub display_args: &'a str, pub display_truncated: bool }
  pub fn approval_body(f: &BodyFacts<'_>) -> String;                             // the §6.8 text/plain body, exact layout
  /// `now + ttl`, rounded up to a whole second (SMA-788 rule, `round_up_to_second`).
  pub fn approval_expiry(now: Timestamp, ttl_secs: u32) -> Timestamp;
  /// One deferred call as the worker builds it (§6.4).
  #[derive(Debug, Clone, PartialEq)]
  pub struct DeferredCall { pub deferral_id: DeferralId, pub call_id: CallId, pub tool: String, pub handoff_path: Vec<String>,
      pub prompt: String, pub redacted_args: serde_json::Value, pub args_hash: ArgsHash }
  pub struct IssueInput<'a> { pub now: Timestamp, pub inbox: InboxId, pub inbox_prn: &'a str, pub agent: AgentId,
      pub agent_name: &'a str, pub thread: ThreadId, pub run: RunId, pub calls: &'a [DeferredCall] }
  #[derive(Debug, Clone, PartialEq)]
  pub struct IssuedApproval { pub row: PendingToolCall, pub token_nonce: [u8; 16], pub timer: Timer, pub token: String,
      pub approval_url: String, pub subject: String, pub body: String }
  #[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
  pub enum IssueError { #[error("the approval could not be issued: {0}")] Failed(String) }
  /// C37: one instant in, every row, timer, token and text out. Injected into the committer.
  pub trait ApprovalIssuer: Send + Sync { fn issue(&self, input: &IssueInput<'_>) -> Result<Vec<IssuedApproval>, IssueError>; }
  ```
- `approval_body` puts the link and the hash before the args, prefixes each args line with `> `, and adds `[The arguments are cut. The full arguments are on the confirmation page only as the hash.]` only when truncated (C49). `expires_at` is written as UTC RFC 3339 with a `Z`.

- [ ] **Step 1: Write the failing tests** (inline):
  - `the_prompt_is_the_fixed_text`, `the_warning_line_follows_the_prompt` (exact §6.3 strings).
  - `the_display_copy_is_cut_on_a_char_boundary` (Review Focus 2): args `{"k":"ééé…"}` with `max_bytes` that falls inside a 2-byte `é` gives a text whose `len() <= max_bytes`, `is_char_boundary` holds, and `truncated == true`; a short value gives `truncated == false` and valid JSON.
  - `the_subject_has_no_control_characters_and_at_most_200_chars` (Review Focus 3): agent name `"a\r\nBcc: x"` gives `"Approval needed: a  Bcc: x wants to run t"`; a 500-char tool gives 200 chars; no char `< 0x20` or `0x7f`.
  - `the_body_matches_the_spec_layout`: a fixed `BodyFacts` gives exactly the §6.8 text (compare to a literal), with the link line before `Argument hash:` and both before the first `> ` line.
  - `a_cut_body_has_the_cut_note`, `every_args_line_is_quoted` (a display copy with an embedded `\nhttps://evil` line still starts with `> `).
  - `the_expiry_is_a_whole_second_after_the_ttl`: `now = 10:00:00.250Z`, ttl 259200 → `13:00:01Z` three days later (rounded up), subsecond part 0.
- [ ] **Step 2: Run** `cargo nextest run --locked --no-tests=pass -p paigasus-agent-host-core -E 'test(approval::)'`. Expected: FAIL.
- [ ] **Step 3: Implement** the functions and the trait. `display_copy` uses `crate::json::canonical_json` for the text (display only; the hash uses `jcs`).
- [ ] **Step 4: Run** the Step 2 command and clippy for the crate. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the approval request texts and the issuer port`.

### Task 5: Contracts, IAM `principal_kind` and the `APPROVAL` basis

**Files:**
- Modify: `contracts/proto/paigasus/agents/v1/agents.proto`, `contracts/proto/paigasus/iam/v1/iam.proto` (`CheckAgentPrincipalResponse`, line 468), `contracts/proto/paigasus/gateway/v1/agent_tool_decision.proto` (lines 27-32, 61-83), `contracts/proto/paigasus/common/v1/error.proto` (after line 499)
- Regenerate: `rs/crates/libs/paigasus-proto/src/generated/**`, Python and TypeScript trees
- Modify: `rs/crates/libs/paigasus-proto/src/error.rs` (`EXPECTED_REASONS`), `rs/crates/libs/paigasus-proto/tests/agents_smoke.rs` (table at line 117)
- Modify: `rs/crates/services/paigasus-iam/src/application/agent_principals.rs` (`AgentPrincipalStanding` gets `kind`, `standing` at line 155), `rs/crates/services/paigasus-iam/src/adapters/grpc/authz.rs` (lines 147-150)
- Modify: `rs/crates/libs/paigasus-gateway-core/src/decision_log/agent.rs` (`AgentRecordBasis::Approval`, field `approver_prn: Option<String>` on the record at line 108, mappings at 255-259 and 332-336)
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/permissions/recorder.rs` (the record it builds sets `approver_prn: None` until Task 8)
- Test: `rs/crates/services/paigasus-iam/tests/grpc_agent_principals.rs`, inline tests in `agent.rs`
- Modify: `ts/packages/paigasus-sdk/src/errors/presentation.ts`. `PRESENTATION` is a total `Record` over `ErrorReason`, so the four new reasons need rows, or `paigasus-sdk-ts:typecheck` fails. Values: `APPROVAL_NOT_FOUND`, `APPROVAL_FORBIDDEN` and `APPROVAL_CLOSED` → `'from-transport'`; `APPROVAL_EXPIRED` → `'conflict'` (HTTP 410 has no row in the transport table).

**Interfaces:**
- Produces in `paigasus.agents.v1` (§6.7 text exactly, plus): `ApprovalRequest` (fields 1-13), `ApprovalDecisionKind`, `ApprovalDecision`, `TimerFired.optional string deferral_id = 8;`, and
  ```proto
  enum ApprovalState { APPROVAL_STATE_UNSPECIFIED = 0; APPROVAL_STATE_OPEN = 1; APPROVAL_STATE_DECIDED = 2; APPROVAL_STATE_EXPIRED = 3;
    APPROVAL_STATE_SUPERSEDED = 4; APPROVAL_STATE_EXECUTING = 5; APPROVAL_STATE_RESOLVED = 6; }
  message Approval { string deferral_id = 1; string tool = 2; string prompt = 3; string display_args = 4; bool display_args_truncated = 5;
    string args_hash = 6; google.protobuf.Timestamp expires_at = 7; ApprovalState state = 8; string agent_name = 9; string inbox_prn = 10;
    ApprovalDecisionKind decision = 11; google.protobuf.Timestamp decided_at = 12; }
  message GetApprovalRequest { string token = 1; }  message GetApprovalResponse { Approval approval = 1; }
  message DecideApprovalRequest { string token = 1; ApprovalDecisionKind decision = 2; }  message DecideApprovalResponse { Approval approval = 1; }
  service ApprovalService { rpc GetApproval(GetApprovalRequest) returns (GetApprovalResponse); rpc DecideApproval(DecideApprovalRequest) returns (DecideApprovalResponse); }
  ```
- IAM: `CheckAgentPrincipalResponse { … PrincipalKind principal_kind = 3; }`. Gateway: `AGENT_DECISION_BASIS_APPROVAL = 4;`, `string approver_prn = 22;`. Errors: the four reasons with comments `"approval-not-found"` (HTTP 404, gRPC NOT_FOUND), `"approval-forbidden"` (403, PERMISSION_DENIED), `"approval-expired"` (410, FAILED_PRECONDITION), `"approval-closed"` (409, FAILED_PRECONDITION).
- IAM: `pub struct AgentPrincipalStanding { pub in_org: bool, pub active: bool, pub kind: Option<PrincipalKind> }`; `kind` is `None` whenever `in_org` is false (C47). The gRPC handler maps `None` to `PRINCIPAL_KIND_UNSPECIFIED`.
- Gateway core: `AgentRecordBasis::Approval` ↔ `pb::AgentDecisionBasis::Approval`; `approver_prn` maps to the proto string (empty ↔ `None`).

- [ ] **Step 1: Write the failing tests.**
  - IAM `grpc_agent_principals.rs`: `the_check_returns_the_user_kind`, `the_check_returns_the_service_account_kind`, `a_principal_outside_the_org_has_an_unspecified_kind` (C47).
  - Gateway core `agent.rs`: `the_approval_basis_round_trips` (domain → proto → domain with `approver_prn = Some("prn:pgs:iam:::principal/…")`), `an_unknown_basis_is_still_bad_enum` (value 99 gives `AgentMapError::BadEnum("basis")`).
  - `paigasus-proto` `agents_smoke.rs`: four new rows `("approval-not-found", ErrorReason::ApprovalNotFound)` … `("approval-closed", ErrorReason::ApprovalClosed)`.
- [ ] **Step 2: Edit the protos**, then run `moon run contracts:fmt contracts:lint contracts:generate contracts:breaking` (shims on `PATH`). Expected: PASS, generated files change, no breaking change.
- [ ] **Step 3: Implement** the IAM kind (the stored kind is read at `agent_principals.rs:165` already), the gateway-core mapping, the mirror rows, and the compile fixes in every struct literal of the changed proto messages (`recorder.rs` sets `approver_prn` from the record, `None` for now).
- [ ] **Step 4: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-iam --test grpc_agent_principals`, `cargo nextest run --locked --no-tests=pass -p paigasus-gateway-core -E 'test(basis)'`, `cargo nextest run --locked -p paigasus-proto`, `cargo build --locked --workspace`, `python3 ci/error-registry/check.py` (from the repo root), and `moon run paigasus-sdk-ts:typecheck paigasus-sdk-ts:test`. Expected: PASS.
- [ ] **Step 5: Commit** (two commits): `feat(contracts): add the approval messages, the approval service and the principal kind`, then `feat(rs): send the principal kind from IAM and map the approval decision basis`.

### Task 6: Migration m0013, the sidecar pin and the manual rollback

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/migration/m0013_create_pending_tool_call.rs`
- Modify: `adapters/persistence/migration/mod.rs` (module line, `Migrator::migrations()` entry), `rs/crates/libs/paigasus-egress-core/src/control.rs:25` and its test at line 357
- Modify: `rs/crates/services/paigasus-agent-host/README.md` (new block `#### m0013: pending tool calls` before `#### m0012: the credential vault`, line 740), `rs/crates/services/paigasus-egress-proxy/README.md:11`
- Test: `rs/crates/services/paigasus-agent-host/tests/schema_pg.rs`

**Interfaces:**
- Produces: table `pending_tool_call` exactly as §6.6 (the CHECKs may be reshaped only within the §6.6 rules); its three partial indexes; `timer.deferral_id text` with `CHECK (deferral_id IS NULL OR (origin = 'system' AND kind = 'follow_up'))` and index `timer_deferral_active ON timer (inbox_id, deferral_id) WHERE deferral_id IS NOT NULL AND status = 'active'`; `inbox_event.parked_on uuid` with index `inbox_event_parked ON inbox_event (inbox_id, parked_on) WHERE parked_on IS NOT NULL AND status = 'pending'`; `run_report_check` dropped and added again with `status IN ('completed', 'stopped', 'deferred')`. Start with `SET LOCAL lock_timeout = '5s';` if m0012 does. `REQUIRED_MIGRATION = "m0013_create_pending_tool_call"`.
- README rollback block: the five steps of §6.6 (C40) in that order, as one fenced `sql` block plus the two notes (do not start the old pods until the block ran; the old sidecar starts after step 5).

- [ ] **Step 1: Write the failing tests** in `schema_pg.rs`:
  - `m0013_refuses_a_bad_row`: inserts that break each rule fail: `state = 'decided'` with no decision; `decision` without `decided_by`; `state = 'executing'` with `decision = 'deny'`; `state = 'resolved'` with no outcome; `expires_at` with a fraction of a second; `args_hash` of 31 bytes; `token_nonce` of 15 bytes; a second row with the same `(inbox_id, deferral_id)`.
  - `m0013_allows_an_expiry_without_a_decision`: `state = 'expired'`, `decided_at` set, `decision` null is accepted.
  - `a_deferral_id_needs_a_system_follow_up_timer`: `timer.deferral_id` on an `agent` timer fails.
  - `a_deferred_run_may_report_message`: `run.status = 'deferred'`, `report = 'message'` is accepted.
  - `the_manual_rollback_of_m0013_in_the_readme_works`: copy the pattern of `the_manual_rollback_of_m0012_in_the_readme_works` (line 796). Seed one open deferral (thread with `open_deferral`, one `open` row, one active system timer with `deferral_id`, one parked event, one deferred run with `report`). Extract the SQL of the README block, run it, then assert: the thread is closed with `open_deferral = false`, the timer is `cancelled`, the event has `not_before <= now()`, the table and both columns are gone, the m0013 row of `agent_host_migrations` is gone. Then run `up` again and assert that m0013 is applied.
  - The existing `the_sidecar_waits_for_the_last_migration` (in `migration/mod.rs`) and the egress-core constant test go red until Step 3.
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test schema_pg -E 'test(m0013) | test(deferral_id) | test(deferred_run)'`. Expected: FAIL.
- [ ] **Step 3: Implement** the migration (raw SQL strings in `const UP`, the pattern of m0012), the `down`, the `REQUIRED_MIGRATION` change and the README block. The egress README line 11 names `m0013_create_pending_tool_call`.
- [ ] **Step 4: Run** the Step 2 command, `cargo nextest run --locked -p paigasus-egress-core`, and `cargo nextest run --locked -p paigasus-agent-host --features test-model -E 'test(the_sidecar_waits_for_the_last_migration)'`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add migration m0013 for pending tool calls and its rollback`.

### Task 7: The expiry timer field and `TimerFired.deferralId`

**Files:**
- Modify (core): `src/timer/mod.rs` (`TimerParts` line 177, `Timer` line 202, `Timer::new` line 238)
- Modify (service): `adapters/persistence/timer_rows.rs` (`TIMER_COLUMNS` line 17, `row_to_view` line 51), `adapters/persistence/timer_store.rs` (`insert_timer` line 247), `adapters/timer_event.rs` (`timer_fired_data` line 34), `adapters/persistence/scheduler.rs` (no change beyond what `TIMER_COLUMNS` brings; check the select at 263-268)
- Test: `src/value_object_tests.rs`, `adapters/timer_event.rs` tests, `tests/timer_store_pg.rs`, `tests/scheduler_pg.rs`

**Interfaces:**
- Produces: `TimerParts.deferral_id: Option<DeferralId>`; `Timer::deferral_id(&self) -> Option<&DeferralId>`. `Timer::new` keeps its signature and returns `Timer`; a `deferral_id` with an origin other than `System` or a kind other than `FollowUp` panics with `"a deferral id needs a system follow-up timer"` (a programmer error, as `round_up_to_second` panics). Add `pub fn try_new(parts: TimerParts) -> Result<Timer, DomainError>` with `DomainError::InvalidTimer` (or the existing timer error variant) for callers that build from rows.
- `timer_fired_data` writes `"deferralId"` only when the timer has one.

- [ ] **Step 1: Write the failing tests.**
  - `a_deferral_id_needs_a_system_follow_up` (core): `try_new` with `Agent` origin and a deferral id is `Err`; with `System` + `FollowUp` is `Ok`.
  - `the_data_matches_the_timer_fired_descriptor` (existing, line 200): extend it with a system timer that has a deferral id; every key, `deferralId` included, is in the `FILE_DESCRIPTOR_SET` descriptor of `TimerFired`.
  - `a_timer_without_a_deferral_has_no_deferral_key`.
  - `timer_store_pg.rs`: `a_system_timer_keeps_its_deferral_id` (insert through `insert_timer`, read back through the store view).
  - `scheduler_pg.rs`: `a_fired_expiry_timer_names_its_deferral` (fire a due system timer with a deferral id; the inserted event has source `urn:paigasus:agents:timer:system` and `data.deferralId`).
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-agent-host-core -E 'test(deferral_id)'` and `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model -E 'test(timer_fired) | test(deferral)' --test timer_store_pg --test scheduler_pg --lib`. Expected: FAIL.
- [ ] **Step 3: Implement.** Every existing `TimerParts { … }` literal gets `deferral_id: None`.
- [ ] **Step 4: Run** the Step 2 commands. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): carry the deferral id on system timers and in TimerFired`.

### Task 8: Preconditions inside the decider (`DeferGate`, `Basis::Approval`, principal kind)

**Files:**
- Modify (core): `src/permission/ports.rs` (`PrincipalKind`, `PrincipalStanding.kind`, `DeferGate`), `src/permission/decider.rs` (`Basis::Approval`, `evaluate`, `Evaluation`, `Outcome`, `ToolCallRecord`), `src/permission/reasons.rs` (four texts, four codes), `src/permission/testing.rs` (`NoDeferral`, `FixedGate`)
- Modify (service): `adapters/iam/client.rs` (lines 172-186), every fake `check_agent_principal` (`policy_source.rs:382`, `probe.rs:252`, `http/auth.rs:384`, `application/agents/tests.rs:144`, `application/delivery/tests.rs:111`) and every `PrincipalStanding { … }` literal, `adapters/permissions/recorder.rs:120-122` (map `Basis::Approval`, set `approver_prn`), `adapters/permissions/principal_check.rs`
- Test: `decider.rs` tests, `recorder.rs` tests (476-498), `principal_check.rs` tests

**Interfaces:**
- Produces (core):
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum PrincipalKind { User, ServiceAccount, Unspecified }
  pub struct PrincipalStanding { pub in_org: bool, pub active: bool, pub kind: PrincipalKind }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub enum GateVerdict {
      /// C4: an approved pair of this run; record `allow` with basis `Approval`, answer `Defer` with no check.
      Approved { approver_prn: String },
      /// Every precondition holds; answer `Defer` with this prompt.
      Defer { prompt: String },
      /// A precondition failed; record and answer `deny`.
      Deny { reason: &'static str, code: &'static str },
  }
  /// C41: the precondition inputs of one run. The adapter hashes the args; core cannot.
  pub trait DeferGate: Send + Sync { fn gate(&self, call: &ToolCall) -> GateVerdict; }
  pub struct NoDeferral;  // always Deny { APPROVAL_NEEDED, code::APPROVAL_NEEDED }
  pub enum Basis { Policy, ToolUnavailable, Failure, Approval }
  pub struct ToolCallRecord { …, pub approver_prn: Option<String> }
  pub struct Outcome { pub decision: FinalDecision, pub reason: Option<&'static str>, pub prompt: Option<String>, pub failed: bool } // drops Copy
  impl ToolCallDecider { pub async fn evaluate(&self, call: &ToolCall, gate: &dyn DeferGate) -> Evaluation; }
  ```
  `evaluate` calls `gate.gate(call)` only when the verdict is `Defer` (after `decide_agent_call`, before `commit`). `Deny` → record `deny`, basis `Policy`, the gate's code. `Approved` → record `allow`, basis `Approval`, `approver_prn`, and `Outcome.decision = Defer` (Helikon treats `Defer` as answered for an approved resolution, ADR (g)). `Defer` → record `defer`, `Outcome.prompt = Some(prompt)`.
- Reasons: the four texts and `code::APPROVAL_NO_APPROVER = "approval_no_approver"`, `code::APPROVAL_UNHASHABLE = "approval_unhashable"`, `code::APPROVAL_NO_CHANNEL = "approval_no_channel"`, `code::APPROVAL_LIMIT = "approval_limit"`, `code::APPROVAL = "approval"` (the allow record of C41).
- Service: `IamClient::check_agent_principal` maps `PRINCIPAL_KIND_USER` → `User`, `SERVICE_ACCOUNT` → `ServiceAccount`, every other value → `Unspecified` (C24).

- [ ] **Step 1: Write the failing tests.**
  - `decider.rs`: `a_defer_without_a_gate_is_approval_needed` (`NoDeferral`: record `deny`, code `approval_needed`, text `APPROVAL_NEEDED`); `a_failed_precondition_records_deny_with_its_code` (one case per code); `a_passing_gate_records_defer_with_the_prompt`; `an_approved_pair_records_allow_with_the_approval_basis` (record `Allow`, `Basis::Approval`, `approver_prn` set; `Outcome.decision == Defer`); `an_allow_or_deny_never_reaches_the_gate` (a counting gate stays at 0 for the `allow` and `deny` sets).
  - `reasons.rs`: `the_approval_texts_are_fixed` (byte for byte, Global Constraints).
  - `recorder.rs`: `the_approval_basis_and_approver_reach_the_record`.
  - `client.rs` / `principal_check.rs`: `the_kind_maps_from_the_response` (user, service account, unspecified, the unknown value 7 → `Unspecified`).
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-agent-host-core -E 'test(permission::)'` and `cargo nextest run --locked -p paigasus-agent-host --features test-model --lib -E 'test(recorder) | test(principal)'`. Expected: FAIL.
- [ ] **Step 3: Implement.** The policy adapter (`permissions.rs:357`) passes `&NoDeferral` for now; Task 11 passes the run's gate. This keeps the current behaviour (every Defer is a Deny with `APPROVAL_NEEDED`), so the SMA-793 tests stay green.
- [ ] **Step 4: Run** the Step 2 commands, then `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test permissions_done_when_pg`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): check the approval preconditions inside the tool call decider`.

### Task 9: Args hash, approval token and `[approvals]` config

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/approvals/{mod.rs, hash.rs, token.rs, issuer.rs}`
- Modify: `adapters/mod.rs` (`pub mod approvals;`), `config.rs` (`ApprovalsConfig` next to `OutboxConfig`, line 194; `Config.approvals: Option<ApprovalsConfig>`; checks in `Config::validate`, line 1546)
- Test: inline tests; `config.rs` tests

**Interfaces:**
- Produces:
  ```rust
  // hash.rs
  pub fn args_hash(args: &serde_json::Value) -> Result<ArgsHash, JcsError>; // SHA-256 (aws_lc_rs::digest::SHA256) over jcs::to_jcs
  // token.rs
  pub struct TokenKeys { /* current: hmac::Key, previous: Option<hmac::Key> */ }
  impl TokenKeys { pub fn from_files(current: &Path, previous: Option<&Path>) -> Result<Self, ConfigError>; pub fn from_bytes(current: &[u8], previous: Option<&[u8]>) -> Self; }
  pub struct MacFields<'a> { pub inbox: InboxId, pub thread: ThreadId, pub id: PendingCallId, pub deferral_id: &'a DeferralId,
      pub call_id: &'a CallId, pub args_hash: &'a ArgsHash, pub expires_at: Timestamp, pub nonce: &'a [u8; 16] }
  pub fn sign(keys: &TokenKeys, f: &MacFields<'_>) -> String;                // v1.<b64url(id‖nonce)>.<b64url(mac)>, current key
  #[derive(Debug, Clone, Copy, PartialEq, Eq)] pub struct ParsedToken { pub id: PendingCallId, pub nonce: [u8; 16], mac: [u8; 32] }
  pub fn parse(token: &str) -> Option<ParsedToken>;                          // None for any format error
  pub fn verify(keys: &TokenKeys, t: &ParsedToken, f: &MacFields<'_>) -> bool; // hmac::verify, current then previous; nonce must equal f.nonce
  // issuer.rs
  pub trait NonceSource: Send + Sync { fn nonce(&self) -> [u8; 16]; }       // production: aws_lc_rs::rand::SystemRandom
  pub struct HmacApprovalIssuer { /* keys, link_base_url, ttl_secs, display_max, ids: Arc<dyn IdSource>, nonces: Arc<dyn NonceSource> */ }
  impl ApprovalIssuer for HmacApprovalIssuer { … }
  // config.rs
  pub struct ApprovalsConfig { pub token_key_file: PathBuf, pub previous_token_key_file: Option<PathBuf>, pub link_base_url: String,
      #[serde(default = "…")] pub ttl_secs: u32, pub display_args_max_bytes: usize, pub max_open_per_inbox: u32,
      #[serde(default)] pub allow_plaintext_link: bool }   // the dev flag for an http link, like outbox.smtp.allow_plaintext
  ```
- `Config::validate` refuses: a missing or short (< 32 bytes) key file, either key; a `link_base_url` that is not `https` (unless `allow_plaintext_link`), or that has a query or a fragment; a value out of range; `[approvals]` without `[iam]` or with `outbox.enabled = false`; `[approvals]` with `worker.enabled` and `timers.enabled = false` (C18).
- The MAC length prefix: each field as a 4-byte big-endian length, then its bytes. UUIDs as 16 raw bytes, the hash as 32 raw bytes, `expires_at` as the decimal text of Unix seconds.

- [ ] **Step 1: Write the failing tests.**
  - `hash.rs`: `the_hash_ignores_key_order`, `the_hash_matches_the_sha2_oracle` (dev-dep `sha2` over the same JCS bytes).
  - `token.rs`: `a_signed_token_verifies`, `the_mac_matches_the_hmac_oracle` (dev-dep `hmac`/`sha2` over the documented length-prefixed fields), `a_changed_byte_does_not_verify` (each of the three parts), `a_token_of_another_row_does_not_verify`, `a_token_under_another_key_does_not_verify`, `a_token_under_the_previous_key_verifies`, `a_token_of_the_wrong_length_is_not_found` (Review Focus 5: `parse` gives `None` for a body of 31 or 33 bytes, `=` padding, a missing part, `v2.` prefix, a trailing `/`), `the_token_needs_no_url_escape` (only `[A-Za-z0-9_.-]`).
  - `issuer.rs`: `one_clock_feeds_row_timer_mac_and_body` (C37: fixed clock `2026-12-15T10:00:00.400Z`, fixed nonce, fixed ids; the row `expires_at`, the timer `next_fire_at` and `scheduled_at`, the MAC input and the RFC 3339 text in the body are one whole-second instant), `the_timer_is_a_system_follow_up_with_the_fixed_note`, `the_url_is_the_base_plus_the_token`.
  - `config.rs`: `approvals_defaults_hold` (259200, 4096, 20), `approvals_refuses_a_short_key`, `approvals_refuses_an_http_link_without_the_dev_flag`, `approvals_refuses_a_link_with_a_query`, `approvals_needs_iam_and_outbox`, `approvals_with_a_worker_needs_timers`, `approvals_ranges_are_checked` (ttl 299 and 2592001, display 255 and 16385, max_open 0 and 501), `the_env_form_sets_the_ttl` (`AGENT_HOST_APPROVALS__TTL_SECS=600`).
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-agent-host --features test-model --lib -E 'test(approvals::) | test(approvals_)'`. Expected: FAIL.
- [ ] **Step 3: Implement.** Use `base64::engine::general_purpose::URL_SAFE_NO_PAD` (the workspace `base64` 0.23). No new dependency.
- [ ] **Step 4: Run** the Step 2 command and clippy. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the approval token, the args hash and the approvals config`.

### Task 10: The defer commit (`RunEnd::Deferred`, step 5b, outbox kind)

**Files:**
- Modify (core): `src/run.rs` (`RunClass::Deferred`, `RunStatus::{Waiting, Skipped}` with `as_str` `"waiting"`, `"skipped"`), `src/outbox/mod.rs` (`OutboxPayload::ApprovalRequest { … }`)
- Modify (service): `application/worker/ports.rs` (`RunEnd::Deferred`), `adapters/helikon/classify.rs:149-150`, `application/worker/run.rs` (build `DeferredCall`s from `RunOutput.session`), `adapters/persistence/run_commit/{commit.rs, outbox.rs}`, create `adapters/persistence/run_commit/approvals.rs` (step 5b), `adapters/persistence/pending_calls.rs` (row insert), `config.rs`/`adapters/boot.rs` (build `HmacApprovalIssuer` when `[approvals]` is set; the committer holds `Option<Arc<dyn ApprovalIssuer>>`)
- Test: `tests/approvals_commit_pg.rs` (new; add to `rs/.config/nextest.toml:242`), `classify.rs` tests (330, 615)

**Interfaces:**
- Consumes: `DeferredCall`, `IssueInput`, `ApprovalIssuer` (Task 4), `HmacApprovalIssuer`, `args_hash` (Task 9), `Timer` with deferral id (Task 7), `insert_timer`.
- Produces:
  ```rust
  // core run.rs
  RunClass::Deferred { output: Option<String>, usage: RunUsage, calls: Vec<DeferredCall> }
  // core outbox/mod.rs
  OutboxPayload::ApprovalRequest { pending_call: PendingCallId, deferral_id: DeferralId, call_id: CallId, tool: String, prompt: String,
      display_args: String, display_truncated: bool, args_hash: ArgsHash, expires_at: Timestamp, approval_url: String, token: String }
  // service worker/ports.rs
  RunEnd::Deferred { output: String, calls: Vec<helikon PendingToolCall>, usage: RunUsage }
  // service run_commit/outbox.rs
  pub(super) struct OutboxWrite<'a> { pub kind: OutboxKind, pub subject: Option<&'a str>, pub body: &'a str, pub payload: serde_json::Value, pub pacing_exempt: bool }
  pub(super) async fn write_outbox(txn, inbox: Uuid, thread: Uuid, run: Uuid, messages: &[OutboxWrite<'_>]) -> Result<OutboxCounts, CommitError>;
  // service run_commit/approvals.rs
  pub(super) async fn defer_step(txn: &DatabaseTransaction, issuer: &dyn ApprovalIssuer, facts: &DeferFacts, calls: &[DeferredCall]) -> Result<u64, CommitError>;
  ```
- Rules: `classify.rs` maps `StopReason::Deferred { calls }` with `calls.is_empty()` to the existing deterministic failure, else to `RunEnd::Deferred`. The worker finds each call's `SessionEvent::ToolDeferred` with the same `deferral_id` in the rows that `prepare_rows` (`session_store.rs:44`) gives, and hashes those args (C46). No matching row → deterministic failure, nothing defers. The commit: `status = 'deferred'`, then step 5b after step 5a: `SELECT now()` once after the lease lock (`db_now_in`, `scheduler.rs:523`), `issuer.issue`, insert the rows, `UPDATE thread SET open_deferral = true`, `insert_timer` per call, `write_outbox` with `kind = approval_request`, `pacing_exempt = true`, the subject, the body and the payload. A unique violation rolls back. `run.report` counts only `Message` kinds (C5); approval requests do not count against `outbox.max_messages_per_run` (C48). `agent_host_outbox_messages_total` gets the label `kind` (`message`, `approval_request`); `recent.md` gets no line for an approval request.
- A `Deferred` end with no issuer (no `[approvals]`) is a host defect (the gate denies first): the commit fails deterministic with `"a deferred run needs [approvals]"`.

- [ ] **Step 1: Write the failing tests.**
  - `classify.rs`: `an_empty_deferred_stop_is_a_deterministic_failure` (existing behaviour kept), `a_deferred_stop_with_calls_is_a_deferred_end`.
  - `approvals_commit_pg.rs` (Postgres, fixed clock issuer): `a_deferred_run_commits_one_row_timer_and_request_per_call` (two calls: two `open` rows, `thread.open_deferral = true`, two active system timers with `deferral_id` and `next_fire_at = expires_at`, two outbox rows with `kind = 'approval_request'` and `pacing_exempt`, `run.status = 'deferred'`); `the_request_does_not_count_as_a_report` (`run.report = 'silent'` with no `send_message`; `'message'` with one); `the_request_is_outside_the_message_limit` (`max_messages_per_run = 1`, one `send_message` and two deferred calls commit); `the_counter_has_a_kind_label`; `the_stored_form_hash_matches` (C46: args with `1.0`, `1e2`, a duplicate key and a U+0000 go through the session write; the row `args_hash` equals `args_hash` of the args read back from `session_event` `jsonb`); `a_call_with_no_tool_deferred_row_fails_the_run`; `no_raw_args_outside_the_session` (A3: the raw args hold a secret and a marker; the display copy replaces the secret with `[REDACTED]` and does not hold the marker; both are absent from the row, `outbox_message.payload`, `body`, `subject` and are only in `session_event`; the payload and the body hold the display copy); `a_duplicate_deferral_id_rolls_back`.
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test approvals_commit_pg` and `cargo nextest run --locked -p paigasus-agent-host --features test-model --lib -E 'test(classify)'`. Expected: FAIL.
- [ ] **Step 3: Implement** the variants, the classify change, the worker step, `write_outbox` with the kind, and step 5b. Every `match` on `RunClass` and `RunStatus` gets its arm (metrics: `agent_host_runs_total` status values `deferred`, `waiting`, `skipped`).
- [ ] **Step 4: Run** the Step 2 commands and `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test outbox_commit_pg --test run_commit_pg`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): commit a deferred run with its rows, timers and approval requests`.

### Task 11: Turn deferral on: the run's `DeferGate` and `run_context`

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/approvals/gate.rs`
- Modify: `adapters/helikon/permissions.rs` (`RunCtx` gets `defer: Arc<RunDeferGate>`; `run_context` line 225; the Defer mapping 213-218 maps `Outcome { decision: Defer, prompt: Some(p) }` to `PermissionDecision::Defer { prompt: p }`), `application/worker/run.rs` (read the run-start inputs), `adapters/persistence/pending_calls.rs` (two reads), the delivery store (enabled channel count)
- Test: `gate.rs` tests, `tests/approvals_defer_pg.rs` (new; nextest filter)

**Interfaces:**
- Produces:
  ```rust
  pub struct DeferInputs { pub approvals_on: bool, pub max_open: u32, pub kind: PrincipalKind, pub has_channel: bool,
      pub open_at_start: u32, pub unknown_pairs: BTreeSet<(String, ArgsHash)>, pub approved: Vec<(String, ArgsHash, String)> } // (tool, hash, approver)
  pub struct RunDeferGate { /* inputs + Mutex<(deferred_count, approved multiset)> */ }
  impl RunDeferGate { pub fn new(i: DeferInputs) -> Self; pub fn none() -> Self; } // none(): resume side off, approvals off
  impl DeferGate for RunDeferGate { fn gate(&self, call: &ToolCall) -> GateVerdict; }
  // pending_calls.rs
  pub async fn open_count(db: &DatabaseConnection, inbox: Uuid) -> Result<u32, DbErr>;
  pub async fn outcome_unknown_pairs(db: &DatabaseConnection, thread: Uuid) -> Result<BTreeSet<(String, ArgsHash)>, DbErr>;
  pub fn run_context(ctx: Arc<RunCtx>, session, cancel, policy, tracer, deferral: bool) -> RunContext<RunCtx>;
  ```
- Gate order (§6.3 table, C4 first): (1) a pair of `approved` → remove one entry, `Approved`; (2) `!approvals_on` → `APPROVAL_NEEDED`; (3) `kind != User` → `APPROVAL_NO_APPROVER`; (4) `!jcs::numbers_survive_f64(args)` → `APPROVAL_UNHASHABLE`; (5) `!has_channel` → `APPROVAL_NO_CHANNEL`; (6) `open_at_start + deferred_count >= max_open` → `APPROVAL_LIMIT`; else count one more, `Defer { prompt: approval_prompt(tool, unknown_pairs.contains(&(tool, hash))) }`.
- `run_context(…, deferral)`: `deferral = approvals_on || resuming` (C39). The flush turn of compaction always passes `false`. The test contexts at `classify.rs:774` and `refused_tool.rs:179` keep `false`. The worker reads the principal kind from the run-start `PrincipalStanding` (C23), `has_channel` and `open_at_start` at run start. `approved` stays empty until Task 15.

- [ ] **Step 1: Write the failing tests.**
  - `gate.rs`: `the_gate_checks_in_the_table_order` (all inputs failing gives `APPROVAL_NEEDED`; then each fix moves to the next code), `a_service_account_inbox_gets_no_approver`, `an_unspecified_kind_gets_no_approver` (an older IAM, C24), `a_big_integer_is_unhashable`, `the_limit_counts_this_runs_deferrals` (`max_open = 2`, `open_at_start = 1`: the first call defers, the second is `APPROVAL_LIMIT`), `the_multiset_bypass_is_one_shot` (C4: two calls of one approved pair: the first is `Approved`, the second meets the preconditions), `the_bypass_works_without_approvals` (C39), `the_warning_line_appears_for_an_unknown_pair` (C53).
  - `approvals_defer_pg.rs` (scripted model, fake IAM): `a_user_inbox_defers_and_the_run_ends_deferred` (one `open` row, tool count 0); `a_service_account_inbox_denies_with_no_approver` (no row, the tool result text equals `APPROVAL_NO_APPROVER`, the decision record is `deny` with code `approval_no_approver`); `no_channel_denies`; `the_open_limit_denies`; `without_approvals_a_defer_stays_approval_needed`; `an_iam_error_at_run_start_is_transient_and_defers_nothing`; `the_flush_turn_does_not_defer`.
- [ ] **Step 2: Run** `cargo nextest run --locked -p paigasus-agent-host --features test-model --lib -E 'test(gate::)'` and `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test approvals_defer_pg`. Expected: FAIL.
- [ ] **Step 3: Implement** the gate, the reads and the wiring.
- [ ] **Step 4: Run** the Step 2 commands, then the SMA-793 suites: `--test permissions_done_when_pg --test worker_pg`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): let a run defer a tool call when approvals are configured`.

### Task 12: The approval request on the webhook and the email channel

**Files:**
- Modify (core): `src/outbox/mod.rs` (`ClaimedItem.payload: serde_json::Value`, line 199)
- Modify (service): `adapters/persistence/delivery_queue.rs` (select `payload`), `adapters/outbox/` webhook channel (CloudEvent for kind `approval_request`), create `adapters/approvals/decision_data.rs` (proto3 JSON of `ApprovalRequest`)
- Test: `tests/outbox_webhook.rs`, `tests/outbox_email.rs`, `decision_data.rs` tests

**Interfaces:**
- Produces: `pub fn approval_request_data(p: &OutboxPayload, inbox_prn: &str, agent: &AgentId, agent_name: &str) -> Option<serde_json::Value>` (camelCase keys of `ApprovalRequest`, `expiresAt` as RFC 3339). The webhook sends `type` `agents.outbox.approval_request`, `source` `urn:paigasus:agents:outbox`, `id` the outbox message id, `threadid`, `correlationid` the run id, `data` from this function, signed as SMA-792 §5.7. The email channel sends `subject` and `body` as it does for a message.
- The exempt lane needs no change: it skips quiet hours and the digest for `pacing_exempt` rows already (SMA-792). Confirm it with a test, do not edit it.

- [ ] **Step 1: Write the failing tests.**
  - `decision_data.rs`: `the_request_data_matches_the_approval_request_descriptor` (every key and enum value against `FILE_DESCRIPTOR_SET`, as `the_data_matches_the_timer_fired_descriptor`).
  - `outbox_webhook.rs`: `an_approval_request_is_a_signed_cloudevent` (type, source, id, threadid, correlationid; the signature verifies with the `hmac` oracle; `data.token` and `data.approvalUrl` present; no raw args).
  - `outbox_email.rs`: `an_approval_request_email_matches_the_spec` (subject and body equal `approval_subject`/`approval_body`; `Content-Type: text/plain`).
  - `outbox_dispatch_pg.rs`: `an_approval_request_skips_quiet_hours` (a channel in quiet hours still sends it, through the exempt rate limit).
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test outbox_webhook --test outbox_email --test outbox_dispatch_pg` and the lib filter `test(decision_data)`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the Step 2 commands, plus `--test outbox_e2e_pg`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): send approval requests by webhook and email`.

### Task 13: The reply endpoint (`ApprovalDesk`, HTTP and gRPC)

**Files:**
- Create: `application/approvals.rs` (`ApprovalDesk`), `adapters/persistence/approval_store.rs`, `adapters/http/approvals.rs`, `adapters/grpc/approval_service.rs`
- Modify: `application/mod.rs`, `adapters/http/mod.rs` (state field `approvals: Option<Arc<ApprovalDesk>>`, merge the routes as at lines 82-84), `adapters/grpc/mod.rs`, `main.rs` / `adapters/boot.rs` (mount only when `[iam]` and `[approvals]` are set), `ci/error-registry/check.py` (`MANIFEST`: the two new transport files as `emits`), `adapters/http/error.rs` or a local map for the four reasons
- Test: `tests/approvals_http.rs`, `tests/approvals_grpc.rs`, `tests/approvals_reply_pg.rs` (new; nextest filter)

**Interfaces:**
- Produces:
  ```rust
  pub enum ReplyError { Unauthenticated, IamUnavailable, Forbidden, NotFound, Closed, Expired, BadRequest, StoreUnavailable }
  pub struct ApprovalView { /* the fields of proto `Approval` */ }
  impl ApprovalDesk {
      pub fn new(store: Arc<dyn ApprovalStore>, keys: Arc<TokenKeys>, iam: Arc<dyn Iam>) -> Self;
      pub async fn get(&self, bearer: Option<&str>, token: &str) -> Result<ApprovalView, ReplyError>;
      pub async fn decide(&self, bearer: Option<&str>, token: &str, decision: Option<Decision>) -> Result<ApprovalView, ReplyError>;
  }
  #[async_trait] pub trait ApprovalStore: Send + Sync {
      async fn load(&self, id: PendingCallId) -> Result<Option<StoredApproval>, StoreError>;     // row + inbox principal, org, archived flag, agent name
      async fn decide(&self, id: PendingCallId, d: Decision, approver_prn: &str) -> Result<DecideResult, StoreError>; // Recorded(row) | NotOpen(row) | Archived
  }
  ```
- Checks in the §6.10 order: 1 bearer + IAM (`authenticate`, `http/auth.rs:85`) → 401 `invalid-token`; 1a IAM down → 503 `iam-unavailable`; 2 `CallerKind::Oidc` only → 403 `approval-forbidden`; 3 parse, load, `verify` → 404 `approval-not-found` (one body for all); 4 principal PRN equals the inbox principal AND the inbox org is in `member_orgs` → 403; 4a archived agent → 409 `approval-closed`; 5 body → 400 `invalid-request-body`; 6 one transaction: the conditional `UPDATE … WHERE id = $1 AND state = 'open' AND decision IS NULL AND expires_at > now() RETURNING …`, then `insert_event_in` (`inbox_repository.rs:115`) on the same transaction with `source` `urn:paigasus:agents:approval`, `ce_id` `approval:<row id>`, `type` `agents.approval.decision`, the row thread, `actorprn` the approver, `time` the transaction `now()`, `schemaversion` 1, `data` `{"deferralId": …, "kind": "APPROVAL_DECISION_KIND_APPROVE" | "…_DENY"}`. `insert_event_in` gives no row for an archived agent → roll back, `approval-closed`. No row updated: same `decision` and `decided_by` → 200 (C14); `expires_at <= now()` or `state = 'expired'` → 410; else 409. A DB error → 503 `store-unavailable`.
- Routes: `GET /v1/approvals/{token}`, `POST /v1/approvals/{token}` with `{"decision": "approve" | "deny"}`. gRPC: `ApprovalService.GetApproval`, `DecideApproval`. The response never holds the token or raw args.

- [ ] **Step 1: Write the failing tests** (fake IAM with OIDC users and an API key):
  - `approvals_reply_pg.rs`: `an_approve_records_the_decision_and_one_event`; `a_duplicate_approve_is_200_with_one_event`; `approve_then_deny_is_closed`; `two_concurrent_replies_make_one_event` (`tokio::join!` of two decides: one `Recorded`, rows = 1 event); `a_reply_after_the_expiry_is_410_with_no_event`; `the_wrong_user_is_forbidden_and_the_row_stays_open` (D1); `a_forwarded_link_is_forbidden_and_the_owner_can_still_approve`; `an_api_key_of_the_owner_is_forbidden` (C13); `a_user_of_another_org_is_forbidden_on_get_and_post` (C47); `an_archived_agent_is_closed` (step 4a); `a_retry_after_executing_is_still_200` (row moved on to `executing`, same decision and approver → 200).
  - `approvals_http.rs`: `every_bad_token_gets_the_same_not_found_body` (Review Focus 5: one changed byte, another row's token, another key, bad format, a trailing slash: identical 404 body); `no_bearer_is_401_before_the_token_check`; `a_bad_body_is_400`; `the_routes_are_absent_without_approvals`; `no_log_line_holds_the_token` (`paigasus_logging::test_support::capture_logs` across GET and POST; no line contains the token or `/v1/approvals/v1.`).
  - `approvals_grpc.rs`: `the_grpc_codes_match_the_table` (UNAUTHENTICATED, PERMISSION_DENIED, NOT_FOUND, FAILED_PRECONDITION, INVALID_ARGUMENT, OK).
  - A membership test that each emitted reason resolves through `ErrorReason::from_wire_reason` (the `emits` rule).
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test approvals_reply_pg --test approvals_http --test approvals_grpc`. Expected: FAIL.
- [ ] **Step 3: Implement.** Do not add a request trace layer. If one is needed, record `MatchedPath`, never the URI (C50).
- [ ] **Step 4: Run** the Step 2 command and `python3 ci/error-registry/check.py` from the repo root. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the approval reply endpoint on HTTP and gRPC`.

### Task 14: The thread-close cleanup and its callers

**Files:**
- Modify: `adapters/persistence/pending_calls.rs` (the helper), `adapters/persistence/run_commit/commit.rs` (the `CLOSE_THREAD_SQL` call at line 184), `adapters/persistence/run_commit/compaction.rs` (line 173), `adapters/persistence/agent_registry.rs` (`archive`, lines 350-359)
- Test: `tests/approvals_close_pg.rs` (new; nextest filter), `tests/agent_registry_pg.rs`, `tests/compaction_commit_pg.rs`

**Interfaces:**
- Produces:
  ```rust
  /// C35: close one thread and end its deferral, in the caller's transaction.
  pub(crate) async fn close_thread_with_cleanup(txn: &DatabaseTransaction, inbox: Uuid, thread: Uuid, refused: &[PendingCallId]) -> Result<CleanupCounts, DbErr>;
  pub(crate) struct CleanupCounts { pub abandoned: u64, pub refused: u64 }
  pub(crate) async fn unpark(txn: &DatabaseTransaction, inbox: Uuid, thread: Uuid) -> Result<u64, DbErr>;
  ```
  The helper runs, in order: `CLOSE_THREAD_SQL`; every row of the thread with `state <> 'resolved'` → `resolved` with `refused` (ids in `refused`) or `abandoned`, `resolved_at = now()`; cancel the active timers of those rows (`UPDATE timer SET status = 'cancelled' … WHERE inbox_id = $1 AND deferral_id = ANY($2) AND status = 'active'`, the timer-store pattern); `open_deferral = false`; `unpark` (`UPDATE inbox_event SET not_before = now(), parked_on = NULL WHERE inbox_id = $1 AND parked_on = $2 AND status = 'pending'`). It logs one `error` line per abandoned row (row id, deferral id, tool through `log_tool_name`).
- Callers: the run commit on `close_thread` (every `RunEnd::Deterministic { close_thread: true }`, including `ContextLengthExceeded`), compaction (a guard: it refuses an open deferral already), and `archive` for every thread with `open_deferral` of the agent's inboxes (C43), after `CANCEL_TIMERS_SQL`.

- [ ] **Step 1: Write the failing tests** (`approvals_close_pg.rs`, each asserts: no live row, no active expiry timer, `open_deferral = false`, no parked event):
  - `a_resuming_run_that_hits_the_context_limit_cleans_up` (a seeded deferred thread; a deterministic end with `close_thread`).
  - `archive_agent_abandons_the_deferred_rows` (C43; and the reply endpoint then answers 409 for that row).
  - `the_helper_marks_refused_rows`.
  - `compaction_still_refuses_an_open_deferral` (the existing test in `compaction_commit_pg.rs` stays green).
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test approvals_close_pg --test agent_registry_pg --test compaction_commit_pg`. Expected: FAIL.
- [ ] **Step 3: Implement** the helper and replace the bare `CLOSE_THREAD_SQL` calls with it.
- [ ] **Step 4: Run** the Step 2 command. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): end the open approvals of a thread when the thread closes`.

### Task 15: The claim: liveness, parking and dead events

**Files:**
- Modify: `adapters/persistence/lease_store/claim.rs` (`CLAIMABLE_SQL` line 55, `LIVENESS_SQL` line 73, `run_thread` line 263, the parking step between `resolve` (line 185) and `claimable.first()` (line 190), the dead-event step after `DEAD_SQL` line 47)
- Test: `tests/claim_pg.rs`, `tests/approvals_parking_pg.rs` (new; nextest filter)

**Interfaces:**
- Consumes: `classify_event`, `EventFacts` (Task 3); `close_thread_with_cleanup` (Task 14).
- Produces: `CLAIMABLE_SQL` also returns `e.source`, `e.data->>'deferralId'` (only used for the system timer source) and, after `resolve`, the `open_deferral` of each resolved thread. Liveness: a thread with `open_deferral = true` is live whatever its `last_run_at`; a `closed` thread is still not live. Parking (C33): after `resolve()`, every event of class `Parked` leaves `claimable`, and in the same transaction gets `parked_on = <deferred thread>` and `not_before` = the earliest `expires_at` of the thread's `open` rows (when none is open, the latest `expires_at` of its live rows); `attempts` does not change. If nothing is left, commit the parking and return no claim. Dead events (C28): for each dead event whose resolved thread has `open_deferral`, call `close_thread_with_cleanup` in the same transaction. A parked event that comes due while a row of its thread is overdue is claimable (Parking item 5).

- [ ] **Step 1: Write the failing tests.**
  - `claim_pg.rs`: `a_deferred_thread_stays_live_after_the_ttl` (`last_run_at` 25 hours back; the next event of that thread claims the same thread, A6); `a_closed_deferred_thread_is_not_live`.
  - `approvals_parking_pg.rs`: `an_old_agent_timer_on_a_deferred_thread_does_not_block_the_inbox` (B1: the timer event is the oldest pending event; a later user event of another thread is claimed at once; the timer event has `parked_on`, a future `not_before` and the same `attempts`); `an_inbox_with_only_parked_events_is_not_a_candidate` (`acquire_next` returns no lease); `a_predecessor_event_is_parked` (ADR (f)); `a_parked_event_that_comes_due_wakes_the_thread` (Parking item 5); `a_dead_event_on_a_deferred_thread_cleans_up` (C28: events reach `max_attempts`; rows `abandoned`, timers cancelled, thread closed; the next event that names the thread goes to a successor thread).
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test claim_pg --test approvals_parking_pg`. Expected: FAIL.
- [ ] **Step 3: Implement.** `CANDIDATES_SQL` gets no new term (§6.11 Parking item 3).
- [ ] **Step 4: Run** the Step 2 command, plus `--test lease_pg --test lease_property_pg --test lease_stress_pg --test worker_pool_pg`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): keep deferred threads live and park the events that wait on them`.

### Task 16: Worker classification and the resolution step (wait, skip, marker)

**Files:**
- Create: `application/worker/resolution.rs`
- Modify (core): `src/fault.rs` (`FaultStage::AfterExecutingMarker`)
- Modify (service): `application/worker/run.rs` (classify the `passed` events, line 225, on every claim, before rendering; remove triggers; `skipped` and `waiting` runs), `adapters/persistence/run_commit/approvals.rs` (the resolution transaction), `adapters/persistence/pending_calls.rs` (live rows `FOR UPDATE` in id order, the guarded update)
- Test: `tests/approvals_resume_pg.rs` (new; nextest filter)

**Interfaces:**
- Consumes: `plan_resolution`, `SessionFacts`, `LiveRow`, `EventClass` (Task 3); `args_hash` (Task 9); `lock_live_lease`, `commit_or_poison` (`lease_store/mod.rs:133`, `:148`); Helikon `open_deferrals(events)` (`deferral.rs:236`).
- Produces:
  ```rust
  pub(crate) enum ResolutionStep { NotDeferred, Waited, Skipped, Resume { plan: ResolutionPlan }, Close { refused: Vec<PendingCallId> } }
  #[async_trait] pub trait ResolutionStore: Send + Sync {   // in application/worker/ports.rs
      async fn resolve(&self, h: &mut LeaseHandle, thread: ThreadId, batch: &[EventClass], session: &SessionFacts, run: RunId, triggers: &[EventId], others: &[EventId]) -> Result<ResolutionStep, CommitError>;
  }
  ```
  The store does steps 1 to 10 of §6.11: lock the lease, lock the live rows, `SELECT now()` once, call the planner, apply each change with `WHERE id = $1 AND state = $expected` (a row count other than 1 → roll back, drop the claim, log at `error`), and commit through `commit_or_poison` (C57). `Wait`: run status `waiting` (fenced), triggers `done`, the other events parked again, `thread.last_run_at` unchanged. A batch of only triggers with no live row (or no open deferral) gives a run with status `skipped`, no model call, triggers `done`. After a `Resume` commit, the worker reaches `FaultStage::AfterExecutingMarker`.
- Step 0 runs before the transaction: read the session, compute `open_deferrals` and the stored-form hash of each `ToolDeferred` (C46).

- [ ] **Step 1: Write the failing tests** (`approvals_resume_pg.rs`, scripted model, a tool of tier `ExternalWrite` that counts its runs):
  - `two_calls_one_approved_waits_without_a_model_call` (run `waiting`, event `done`, model not called).
  - `a_trigger_for_a_resolved_row_alone_is_skipped` (C34); `a_trigger_with_a_user_event_runs_only_the_user_event` (the model input holds no trigger text, A8).
  - `a_late_expiry_event_after_an_approval_is_skipped`.
  - `a_failed_marker_commit_does_not_run_the_tool` (C57: force an error in `commit_or_poison`; tool count 0).
  - `a_fault_after_the_marker_gives_outcome_unknown` (D4: fault at `AfterExecutingMarker`; the next run gives the `OUTCOME_UNKNOWN` text; tool count 0).
  - `a_batch_marker_covers_both_calls` (C29: two approvals, fault at `AfterExecutingMarker`; both outcome unknown; both counts 0).
  - `a_changed_tool_deferred_row_refuses_the_call` (A9: edit the `session_event` args; the thread closes; the row is `refused`; tool count 0).
  - `an_overdue_row_expires_on_another_trigger` (C16).
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test approvals_resume_pg`. Expected: FAIL.
- [ ] **Step 3: Implement.** The resumed model call comes in Task 17. Do not write a placeholder for the `Resume` arm. If the arm cannot compile and pass clippy without the Task 17 code, do Task 17 Step 3 too before this commit, and commit the two tasks one after the other (open point 6). The tests of this task need no resumed model call.
- [ ] **Step 4: Run** the Step 2 command and `--test worker_pg --test worker_crash_pg`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): resolve deferred calls at claim time and mark approved calls before they run`.

### Task 17: The resume run, the tool wrapper and the resolving commit

**Files:**
- Create: `adapters/helikon/resume.rs`
- Modify: `application/worker/run.rs` (build the resume input; call `Runner::run` with deferral on; `InvalidResume` closes the thread), `adapters/helikon/classify.rs` (map `RunError::InvalidResume` to `Deterministic { close_thread: true }`), `adapters/persistence/run_commit/{commit.rs, approvals.rs}` (rows → `resolved`, timers cancelled, `open_deferral = false`, unpark, then step 5b again if the run deferred again), `adapters/approvals/gate.rs` (`approved` filled from the `executing` rows of this run)
- Test: `tests/approvals_resume_pg.rs`

**Interfaces:**
- Consumes: `PlanVerdict::Resume`, `executed_or_refused` (Task 3); `RunDeferGate` (Task 11); `close_thread_with_cleanup`, `unpark` (Task 14).
- Produces:
  ```rust
  /// C54: wraps each tool of a resuming run and records (tool, hash of args) per real invoke.
  pub struct InvokeLog { /* Mutex<Vec<(String, ArgsHash)>> */ }
  impl InvokeLog { pub fn take_one(&self, tool: &str, hash: &ArgsHash) -> bool; }
  pub fn wrap_tools(tools: Vec<Arc<dyn Tool>>, log: Arc<InvokeLog>) -> Vec<Arc<dyn Tool>>;
  pub fn resume_input(resolutions: &[(DeferralId, ResumeResolution)], rendered: Vec<RenderedEvent>, memory: Option<String>) -> AgentInput;
  ```
  `resume_input` adds one `AgentInput::with_resolution` per row (`Approved` or `Denied { reason }`). With no rendered event it sends no user message and no memory block (C55). With rendered events (superseding or unparked) it sends them with the memory block, as today. At the run commit, each `Executing` row of this run gets `executed` when `InvokeLog::take_one` finds its pair, else `refused`. Other rows get the outcome of the plan. The run status is `completed`, `stopped` or `deferred` by how the resumed run ended.

- [ ] **Step 1: Write the failing tests** (in `approvals_resume_pg.rs`):
  - `an_approved_call_runs_once_and_resolves_executed` (tool count 1; row `resolved` / `executed`; timer `cancelled`; `open_deferral = false`).
  - `a_denied_call_gives_the_denial_text` (session `ToolReturned` holds `permission denied: the approver denied this call`; outcome `denied`).
  - `an_expiry_timer_resolves_approval_expired` (tool count 0).
  - `a_superseding_message_runs_after_the_denial_results` (the model sees the `superseded by a new user message` results, then the message).
  - `a_predecessor_message_waits_for_the_approval` (ADR (f): parked; after the approval the tool result comes first, then the parked message).
  - `a_message_with_no_threadid_starts_a_new_thread_and_the_old_one_still_resumes`.
  - `a_re_check_deny_resolves_refused` (C54: the policy set now denies the tool; outcome `refused`, tool count 0).
  - `a_removed_channel_does_not_deny_an_approved_call` (C4).
  - `two_identical_calls_one_approved_meet_the_preconditions_once` (C4 multiset).
  - `the_approved_call_records_allow_with_the_approval_basis` (C41: one `allow` record, basis `APPROVAL`, `approver_prn` the approver).
  - `a_resume_with_no_rendered_event_stores_no_empty_user_message` (C55).
  - `invalid_resume_closes_the_thread_and_abandons_the_rows` (C17: next user event goes to a successor thread).
  - `a_fault_after_the_run_gives_outcome_unknown` (D4: fault at `AfterRun` on a resuming run; count stays 1).
  - `a_landed_commit_then_outcome_unknown_is_skipped_later` (force `CommitError::OutcomeUnknown` after a landed commit; insert a second decision event with a new `ce_id`; the next run is `skipped`; count stays 1).
  - `two_pools_race_on_one_decision_event` (count 1).
  - `two_threads_resume_independently` (G7).
  - `a_resume_on_a_pool_without_approvals_runs_the_call` (C39: count 1; a new Defer in that run is `APPROVAL_NEEDED`).
  - `a_principal_change_after_the_decision_runs_nothing` (C27: fake IAM `active = false`; no marker; count 0; after `max_attempts` the rows are `abandoned`).
  - `the_thread_can_defer_again_on_resume` (the resumed run defers a second call; `open_deferral = true` again; one new row).
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test approvals_resume_pg`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the Step 2 command, then the whole agent-host suite: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --profile agent-host`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): resume a deferred session with the approval results`.

### Task 18: Metrics, priming, housekeeping gauges and logs

**Files:**
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs` (six new names; `AGENT_HOST_OUTBOX_MESSAGES_TOTAL` doc at line 301 names the `kind` label; `AGENT_HOST_RUNS_TOTAL` doc at line 228 names `deferred`, `waiting`, `skipped`), `main.rs` (~976-990: `describe_*!` and the boot priming), `application/outbox_loop.rs` (housekeeping, near line 590, or the existing once-a-minute loop: the two gauges), `adapters/persistence/pending_calls.rs` (`open_stats`), the increment sites (Tasks 10, 13, 16, 17), `docs/ops/RUNBOOK-agent-host.md` (row at line 172 and new rows)
- Test: `tests/approvals_metrics_pg.rs` (new; nextest filter) or the lib tests with `metrics-util` `DebuggingRecorder`

**Interfaces:**
- Produces: `AGENT_HOST_APPROVAL_REQUESTS_TOTAL = "agent_host_approval_requests_total"`; `AGENT_HOST_APPROVAL_REPLIES_TOTAL` (label `result`: `recorded`, `repeated`, `closed`, `expired`, `forbidden`, `not_found`); `AGENT_HOST_APPROVAL_RESOLUTIONS_TOTAL` (label `outcome`: the seven words of §6.2); `AGENT_HOST_APPROVAL_WAIT_SECONDS` (histogram, `created_at` → `decided_at`, decisions by a person only); `AGENT_HOST_APPROVALS_OPEN` (gauge); `AGENT_HOST_APPROVAL_OLDEST_OPEN_SECONDS` (gauge, 0 when none). `pub fn prime_approval_metrics()` sets every series of the three counters and both `kind` values of the outbox counter to 0 at boot.
- Logs (§6.15): `info` per state change (row id, deferral id, run id, `log_tool_name`), `warn` for `outcome_unknown` and a hash mismatch, `error` for `abandoned`. Never the token, the URL path, raw args, the display copy or the prompt.

- [ ] **Step 1: Write the failing tests:** `every_new_series_is_primed_at_zero` (the `DebuggingRecorder` holds each `result`, each `outcome`, the requests counter and both `kind` values at 0 after `prime_approval_metrics`); `the_gauges_follow_the_open_rows` (two open rows, the oldest 90 s old by the database clock: gauges 2 and about 90; none open: 0 and 0); `a_resolution_counts_its_outcome`; `no_log_line_holds_the_prompt_or_display_args` (capture logs over a defer, a reply and a resume; no line holds the prompt text, the display copy or the token).
- [ ] **Step 2: Run** the new tests (Docker for the gauge test). Expected: FAIL.
- [ ] **Step 3: Implement**, then run `moon run repo:observability-drift`.
- [ ] **Step 4: Run** the Step 2 tests and `moon run repo:observability-drift repo:promtool`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): add the approval metrics and prime them at boot`.

### Task 19: README, config example, chart and runbook docs

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/README.md` (new `## Approvals` before `## Migrations`, line 1438; `## Event ingress`, 520-583; `### Tool-call permissions`, 431; `## Timers`, 1184; `## Outbox`, 1263; the metrics list, 1424; the configuration table from line 9), `rs/crates/services/paigasus-agent-host/agent-host.toml.example` (a commented `[approvals]` block), `charts/paigasus/values.yaml` (comments of `secretFiles` and `configToml`, lines 284-289, only), `charts/paigasus/README.md` (an approvals paragraph under "The agent host (`agentHost`)", line 397), `docs/ops/RUNBOOK-agent-host.md` (the keys, the metrics, the two-phase key rotation of C56, the rollout order of §6.18)

**Interfaces:** none (documentation). Content per §6.17 and §6.18 PR 1: the life of a call, the states, the token, the route status table of §6.10, the config keys, the metrics, the rollout (IAM and gateway first, then the host with no `[approvals]`, then the key Secret and `[approvals]` with `timers.enabled`), the at-most-once rule, the supersede rule (only the deferred thread itself supersedes; a predecessor event is parked; no `threadid` starts a new thread), the service-account rule (D8), the thread-close cleanup (C35), the archive rule (C43), the residual self-approval risk R9, and that only the deferral switch and the routes need `[approvals]` (C39). Do not mention the issue key.

- [ ] **Step 1: Write** the sections. Keep them in STE.
- [ ] **Step 2: Run** `git diff --stat charts/` and check that only `values.yaml` comments and `charts/paigasus/README.md` changed (no template, so no golden file changes). Run `moon run repo:helm-render`. Expected: PASS.
- [ ] **Step 3: Run** `git diff origin/main...HEAD -- . ':!docs/superpowers' | grep '^+' | grep -c 'SMA-795'`. Expected: `0` (no added line outside the spec and the plan names the issue key).
- [ ] **Step 4: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test schema_pg -E 'test(rollback)'` (the README block of Task 6 still parses). Expected: PASS.
- [ ] **Step 5: Commit** `docs(rs): document deferred tool call approvals in the agent host`.

### Task 20: The done-when test and the mutation checks

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/tests/approvals_done_when_pg.rs` (nextest filter)
- Modify: `tests/support/fake_iam.rs` (OIDC users, the principal kind), `tests/support/` helpers as needed

**Interfaces:**
- Consumes: everything above; the real HTTP router with `ApprovalDesk`; two worker pools on one database; `ScriptedModel`; a counting tool of tier `ExternalWrite` that the default policy defers.

- [ ] **Step 1: Write the test** `a_call_approved_a_day_later_runs_once_on_a_new_worker` with the five steps of §11 exactly:
  1. Worker A claims a user event; the model calls the tool; the run ends `deferred`. Assert one `open` row, `thread.open_deferral`, one active system timer, one approval request with `pacing_exempt`, tool count 0, and worker A takes the next claim.
  2. Move `thread.last_run_at` and the row's `created_at` back by 25 hours. Stop worker A.
  3. `POST /v1/approvals/{token}` as the inbox principal (fake IAM OIDC user) → 200.
  4. Worker B (a new pool) claims the decision event and resumes the same thread (no new thread row). Tool count 1. The model finishes. Row `resolved` / `executed`, timer `cancelled`, `open_deferral = false`.
  5. Replay the same decision event id and post the same approval again (200). Tool count stays 1.
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test approvals_done_when_pg`. Expected: PASS.
- [ ] **Step 3: Run the mutation checks** (§11). Apply each mutation alone. It must compile. Run the named test with `--no-fail-fast` and expect FAIL. Remove each mutation by deleting the marked insert, not by `git checkout`:
  1. Remove the marker `UPDATE` (the `Decided` → `Executing` change is skipped). Expected FAIL: `a_fault_after_the_run_gives_outcome_unknown` (the tool runs twice).
  2. Remove the `open_deferral` term of the liveness rule. Expected FAIL: `a_call_approved_a_day_later_runs_once_on_a_new_worker` (a fresh thread after 25 hours).
  3. Remove the parking step. Expected FAIL: `an_old_agent_timer_on_a_deferred_thread_does_not_block_the_inbox` and `an_inbox_with_only_parked_events_is_not_a_candidate`.
  4. Remove the dead-event step. Expected FAIL: `a_dead_event_on_a_deferred_thread_cleans_up`.
  5. Remove `AND state = 'open'` from the reply `UPDATE`. Expected FAIL: `approve_then_deny_is_closed`.
  6. Make the C4 bypass not remove its entry. Expected FAIL: `two_identical_calls_one_approved_meet_the_preconditions_once`.
  Record each result (mutation, test outcome, failing assertion) for the PR description.
- [ ] **Step 4: Run** `git diff --stat` and check that no mutation is left. Expected: only this task's test files changed.
- [ ] **Step 5: Commit** `test(rs): add the end-to-end test of deferred tool call approvals`.

### Task 21: Full verification

**Files:** none (a fix goes into a new commit with the scope of the owning task)

- [ ] **Step 1: Run** `cd rs && cargo fmt --check && cargo clippy --workspace --locked -- -D warnings`. Expected: no output, exit 0.
- [ ] **Step 2: Run** the full gate graph from the repository root, with the proto shims on `PATH`. Copy the target list from the root `CLAUDE.md`, between the `ci-targets` markers:
  ```bash
  export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
  moon ci :build :test :lint :fmt :deny :osv :machete :actionlint :typecheck :breaking \
    :affected-smoke :parity-corpus-drift :next-env-drift :wasm-getrandom-free \
    :redis-connect-single-site :iam-docker-policy-single-site :error-code-single-site \
    :http-extractor-envelope :input-liveness :promtool :observability-drift \
    :nats-permissions :release-parity :release-parity-py :release-parity-ts \
    :publish-metadata :version-lockstep :workflow-credentials :pyo3-stub-drift :ruff-ci \
    :next-public-free :helm-render :moon-diagnosis-exec :wasm-lockstep :test-e2e \
    --base origin/main --include-relations
  ```
  Expected: every task passes. Apply the bash split of the root `CLAUDE.md`: pick one bash for `moon ci`, then run the other-bash gates directly (`/bin/bash ci/affected-graph/run.sh`; `/opt/homebrew/bin/bash` for `ci/ruff/run.sh`, `ci/next-public/run.sh`, `ci/publish-metadata/run.sh`, `ci/version-lockstep/run.sh`, `ops/nats/check-subjects.sh` plus the nats nextest half; `repo:actionlint` only when its pipe preflight passes). Read those direct results, not the `moon ci` verdict, for those gates.
- [ ] **Step 3: Run** `moon run contracts:generate` and `git status --short`. Expected: no generated drift.
- [ ] **Step 4: Run** `git log origin/main..HEAD --format='%s%n%b' | grep -c 'SMA-795'`. Expected: `0`. Also check the branch name has no key (`feature/deferred-approvals-host`).
- [ ] **Step 5:** If a gate fails, follow "Diagnosing an unattributed `moon ci` failure" in the root `CLAUDE.md` (capture first). Fix in a new commit. Then report the gate results and the Task 20 mutation results to the coordinator. Do not push.

---

## Open points for the coordinator

1. **The core crate cannot hold the hash or `ryu-js`.** The A1 guard of `paigasus-agent-host-core` (`lib.rs:70`) allows no new dependency. So `jcs.rs` uses `std` only (the shortest digits come from `format!("{:e}")`), and SHA-256 and HMAC live in the service crate (`adapters/approvals/`). C6 named `ryu-js` or `serde_jcs`; neither is in `rs/Cargo.lock`, and neither may enter the core crate.
2. **The decider cannot hash the args.** The decider is in core. The plan gives it the `DeferGate` port, whose service-side implementation hashes the args, holds the C4 multiset and counts the run's deferrals. An approved call returns `Outcome.decision = Defer` with a record of `allow` / `APPROVAL` (C4 plus C41).
3. **Run-start inputs that the spec does not name a source for.** The `APPROVAL_NO_CHANNEL` check needs "an enabled delivery channel of the principal", the limit needs the open count of the inbox, and C53 needs the `outcome_unknown` pairs of the thread. The plan reads all three once at run start.
4. **The error registry.** `ci/error-registry/check.py` has no reason rows. The rows live in `paigasus-proto/src/error.rs` (`EXPECTED_REASONS`) and `tests/agents_smoke.rs`. The two new transport files go into `MANIFEST` as `emits`.
5. **New test binaries.** Each new `*_pg` binary must go into the container-group filter of `rs/.config/nextest.toml` (line 242). The spec does not say so.
6. **Task 16 and Task 17 may need to land together.** The `Resume` arm of the resolution step has no honest intermediate behaviour. If it does not compile without the resume run, the implementer does both tasks before the Task 16 commit (two commits, one after the other, both green).
