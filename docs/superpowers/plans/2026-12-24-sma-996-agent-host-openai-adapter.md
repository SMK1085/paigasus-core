<!-- moon-diagnosis:ok -->
# Agents on OpenAI and OpenAI-compatible models: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An agent can use an `openai` or `openai_compatible` model through the gateway on Chat Completions. Each OpenAI-family model records the OpenAI routes of its upstream, and the gateway and the agent host obey that record.

**Architecture:** One new enum `ModelApiSupport` goes through the contract, IAM (a nullable column), the gateway (a route check) and the agent host (a catalog filter and an admission check). The rule "unset means `BOTH`, and `anthropic` has no value" lives once, in `paigasus-iam-core::model_registry`. The agent host builds a Helikon `OpenAiModel` on the Chat route for OpenAI-family models. A patch release of the Helikon OpenAI provider first gives the same error classes as the Anthropic provider.

**Tech Stack:** protobuf + buf, Rust (edition 2024, sea-orm migrations, raw SQL, tonic, axum, Helikon), Next 16 + React 19 + vitest + Playwright, release-plz (Helikon).

**Spec:** `docs/superpowers/specs/2026-12-23-sma-996-agent-host-openai-adapter-design.md` (decisions D1–D16 are final).

**Delivery (spec § 10, § 6):**

| Part | Repo | Branch | PR | Blocks |
|---|---|---|---|---|
| H | `~/dev/paigasus/paigasus-helikon` | `feature/sma-1028-openai-rejected-errors` | Helikon PR, then its `chore: release` PR | Part 3 only |
| 1 | paigasus-core | `feature/sma-1029-api-support` (from `feature/sma-996-openai-adapter`) | PR 1, base `main` | Part 2 |
| 2 | paigasus-core | `feature/sma-1030-console-api-support` (from Part 1) | PR 2, base Part 1's branch | Part 3 |
| 3 | paigasus-core | `feature/sma-996-openai-adapter` (fast-forward to Part 2) | PR 3, base Part 2's branch | — |

Part H runs in parallel with Parts 1 and 2. Part 3 starts only after the Helikon release is on crates.io.

## Global Constraints

- Every new source file starts with `// SPDX-License-Identifier: Apache-2.0` (`#` for Python).
- Rust: edition 2024, `rust-version = "1.95"`. Workspace `warnings = deny`: no type, field or function is staged for a later task. A task that adds an item also uses it.
- Conventional commits with a workspace scope: `feat(contracts):`, `feat(rs):`, `feat(ts):`, `docs(repo):`, `build(rs):`. End every commit message with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never `--no-verify`.
- **Parts 1 and 2: no commit message, PR title or PR body contains the text `SMA-996`** (Linear closes the parent issue). Part 3 may name it.
- Helikon (Part H): branch `feature/<sma-####>-<kebab-title>`; commit subject `<type>(<scope>): SMA-1028 <lowercase message>`; use `fix(providers-openai)` for every commit so release-plz makes a patch release.
- Before any `moon`, `buf` or `cargo nextest` call: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- A `.proto` edit needs `buf format -w` (from `contracts/`), then `moon run contracts:generate`. Never run `buf generate` by hand. Commit the generated Rust, Python and TS files.
- Run Rust tests with `cargo nextest run -p <crate>` from `rs/`. IAM and agent-host Postgres tests use the shared server (`start_migrated_postgres` in IAM, the agent host's own helper). Put each new test in the file or module where the tests of that code already live.
- A new Prometheus outcome is primed at zero.
- A test that claims a mapping must fail when the mapping line is removed. Where a step names a mutation, apply it once, see the test fail, and restore it.
- After a TS change: `moon run ts:fmt ts:lint <app>-ts:typecheck <app>-ts:test`. vitest does not type-check.
- Wire values (spec § 5.1): proto `MODEL_API_SUPPORT_UNSPECIFIED = 0`, `_CHAT_COMPLETIONS = 1`, `_RESPONSES = 2`, `_BOTH = 3`. REST and audit strings: `chat_completions`, `responses`, `both`. The REST field is absent for an `anthropic` model.
- The error code is `model-api-unsupported`: HTTP 400, gRPC `INVALID_ARGUMENT`, not retryable. A bad written value reuses `model-field-invalid` with `field: api_support` (D15).
- The help text of the console select is fixed by spec § 5.5: "Select Chat Completions for a vendor that has no Responses API (for example vLLM or Ollama). Select Responses for a model that needs it for tool calls (for example GPT-6). Agents cannot use a model that supports only Responses."
- The agent host never formats an OpenAI builder, and no `Debug` output, log line or error text holds the gateway key.

## Review Focus

1. **The log of an unknown `api_support` value on every 30 s poll.** D12 says "one warning that names the model". The agent host lists models every 30 s, so a plain `warn!` in the decoder writes 2,880 lines a day for one bad row. Expected: one warning per model until the model decodes again. Task 3.3 adds the memory and the test `an_unknown_api_support_warns_once_until_it_decodes_again`.
2. **A grant on a model that the gateway skipped (value 99).** The route set holds grants that point at model ids. A skipped model must not leave a grant that resolves to nothing or fails the set. Expected: the grants of the skipped model are dropped with it, and the other models still resolve. Task 1.7, test `an_unknown_api_support_skips_the_model_and_its_grants`.
3. **A base URL with a trailing slash or a path prefix.** `https://gw.example/ai/` must give `https://gw.example/ai/v1`, not `…/ai//v1` or `…/v1/v1`. Task 3.4, unit test `the_chat_base_url_adds_v1_once`, and the e2e test runs with a prefix and a trailing slash.
4. **A console user who switches the credential from OpenAI to Anthropic after a select change.** The hidden select must not send its old value, or IAM refuses the save with `model-field-invalid`. Task 2.4, test `drops the supported API when the key changes to Anthropic`.
5. **A disabled credential on a route that the model does not support.** The person must see 403 (the credential), not 400 (the route). Task 1.8, test `a_disabled_credential_on_an_unsupported_route_is_403`.
6. **A model-scoped host fault and the host pause (D16).** A gateway 403 or 404 for one model must pause only that model; the other models keep running. A give-back for a paused model must not make its pause longer. A 401, a long 429, a 5xx, a transport error or a sandbox fault must still pause the whole pool. Known limit: a host-wide 403 (key permission or scope) pauses the models one by one, and a 5xx of one vendor still pauses the host, because Helikon errors hold no gateway code. Task 3.6a, tests `a_model_pause_leaves_the_host_and_other_models_running`, `a_paused_model_gives_its_events_back_without_a_run`, `a_host_scoped_host_fault_still_pauses_the_pool`.

---

## Part H — Helikon patch release (repo `~/dev/paigasus/paigasus-helikon`, Linear SMA-1028)

Paths in this part are relative to `~/dev/paigasus/paigasus-helikon`. `OAI` = `crates/paigasus-helikon-providers-openai`. Current state on `origin/main`: `paigasus-helikon-providers-openai` 0.6.10, `paigasus-helikon-core` 0.9.8, `async-openai` 0.43, `reqwest` 0.13, `rust-version = "1.95"`. The local `main` is one commit behind `origin/main` (`7cf60f10`, the MSRV raise); branch from `origin/main`. The gates of that repo are `cargo fmt --all -- --check`, `cargo clippy --workspace --all-features --all-targets -- -D warnings`, `cargo test --workspace --all-features`, `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps`, `npx markdownlint-cli2` and the `scripts/check-*.sh` checks. Wire fixtures carry a CAPTURED or HAND-AUTHORED label (CONTRIBUTING.md).

The reference mapping is the Anthropic provider: `crates/paigasus-helikon-providers-anthropic/src/error.rs` `map_error_type` gives `ModelError::Rejected { status: u16, error_type: String, message: String }` for HTTP 400, 401, 403, 404 and 413 after its quota and context rules. `ModelError` is in `crates/paigasus-helikon-core/src/model.rs`.

### Task H.1: The branch

- [ ] **Step 1:** `git -C ~/dev/paigasus/paigasus-helikon fetch origin && git -C ~/dev/paigasus/paigasus-helikon switch -c feature/sma-1028-openai-rejected-errors origin/main`. Expected: `rust-version = "1.95"` in `Cargo.toml`.
- [ ] **Step 2:** Copy Part H of this plan to `docs/superpowers/plans/2026-12-24-sma-1028-openai-rejected-errors.md` in the Helikon repo (its rule: plans land on the feature branch). Commit: `docs(providers-openai): SMA-1028 add the plan for the rejected error classes`.

### Task H.2: Gateway 4xx answers give `Rejected`, an in-band `api_error` gives `Unavailable`

> Pre-flight amendment (C3): also update the existing tests that expect the old mapping: in `transport.rs` `status_mapping`, `stopped_read_gives_other_with_the_reason`, `an_error_object_with_no_message_keeps_a_reason`, the quota table near `status_401_and_403_give_refused`, `stopped_read_logs_the_status_and_no_body`; in `tests/error_body_limit_wire.rs` `stalled_400_on_the_responses_api`, the trickled 400 body test, `cut_400_body_is_not_retried`, `body_over_the_limit_loses_its_code` and the helper `assert_not_read_400`. 400/404/413 become `Rejected`; 422 stays `Other`. The "error object has no message" rewrite in `map_error_status` now applies to `Rejected` (401/403): `Rejected` with the fixed reason text as `message`.

**Files:**
- Modify: `OAI/src/error.rs` (`classify_api_error`, module doc lines 9-16), `OAI/src/backend/transport.rs` (`map_error_status` and its doc), `OAI/src/backend/inband.rs` (only the `parity_with_http_path` table)
- Test: `OAI/src/error.rs` `mod tests`, `OAI/src/backend/transport.rs` `mod tests`, `OAI/tests/error_body_limit_wire.rs`, `OAI/tests/chat_streaming.rs`
- Docs: `OAI/README.md` error table, the provider page under `docs/book/`

**Interfaces:**
- Consumes: `ModelError::Rejected { status: u16, error_type: String, message: String }`, `ModelError::Unavailable` (core 0.9.8).
- Produces: the mapping below. No signature changes: `classify_api_error(origin: ErrorOrigin, code: Option<&str>, ty: Option<&str>, message: &str, retry_after_ms: Option<u64>) -> ModelError` and `map_error_status(status, headers, body) -> ModelError` keep their signatures.

The rule order in `classify_api_error` after this task: 5xx → `Unavailable`; account-limit code/type or 402 → `QuotaExceeded`; 429 → `RateLimited`; `code == "context_length_exceeded"` → `ContextLengthExceeded`; `type == "content_filter"` → `Refused`; **`ErrorOrigin::Http` with status 400, 401, 403, 404 or 413 → `Rejected { status, error_type: ty.unwrap_or(""), message }`**; **`type == "api_error"` (any origin) → `Unavailable`**; `ErrorOrigin::Stream` with 401/403 → `Refused` (unchanged, as Anthropic's `stream_auth_error_stays_refused`); else `Other`. In `map_error_status`, a 400, 401, 403, 404 or 413 whose body is unread (limit) or malformed gives `Rejected { status, error_type: "", message: <the existing reason text> }`; 422 stays `Other`.

- [ ] **Step 1: Write the failing tests.**
  - `error.rs`: rename `maps_401_to_refused` → `maps_http_401_to_rejected`; add `maps_http_400_401_403_404_413_to_rejected` (table; asserts `status`, `error_type == "invalid_request_error"`, `message`); `http_422_stays_other`; `content_filter_at_400_stays_refused`; `context_length_at_400_stays_context_length_exceeded`; `inband_api_error_is_unavailable` (`ErrorOrigin::Stream(None)`, `ty = Some("api_error")`, `code = Some("upstream-error")`); `inband_401_stays_refused`.
  - `transport.rs`: rename `status_401_and_403_give_refused` → `status_401_and_403_give_rejected`; add `an_unread_or_malformed_4xx_body_gives_rejected_with_an_empty_type` (400, 404, 413).
  - `inband.rs` `parity_with_http_path`: the table now expects `rejected` on the HTTP side for 400/401/403/404 and the in-band side keeps `refused`/`other`; the test name stays and its doc says why the two sides differ (Anthropic's split).
  - `tests/error_body_limit_wire.rs`: `stalled_400_body_gives_other` → `stalled_400_body_gives_rejected`, `stalled_401_and_403_bodies_give_refused` → `…_give_rejected`, `cut_400_body_gives_other` → `cut_400_body_gives_rejected`.
  - `tests/chat_streaming.rs`: `the_gateway_upstream_error_frame_is_unavailable`, fed the exact HAND-AUTHORED frame `data: {"error":{"message":"upstream stream error","type":"api_error","param":null,"code":"upstream-error"}}` (the gateway's `TERMINAL_SSE_ERROR`, `paigasus-core` `rs/crates/services/paigasus-gateway/src/adapters/http/chat.rs:45`), after one text chunk. Expect `ModelError::Unavailable`.
- [ ] **Step 2:** `cargo test -p paigasus-helikon-providers-openai --all-features`. Expected: FAIL on the new and renamed tests.
- [ ] **Step 3: Implement** the rule order above in `classify_api_error` and the unread/malformed branch in `map_error_status`. Update the module doc and the `map_error_status` doc. Update `OAI/README.md` and the `docs/book/` provider page with the HTTP table (400/401/403/404/413 `Rejected`, 429 `RateLimited`, 5xx `Unavailable`, in-band `api_error` `Unavailable`).
- [ ] **Step 4:** Run Step 2 again. Expected: PASS. Mutation: delete the `Rejected` arm; `maps_http_400_401_403_404_413_to_rejected` fails. Delete the `api_error` arm; `the_gateway_upstream_error_frame_is_unavailable` fails. Restore both.
- [ ] **Step 5: Commit** `fix(providers-openai): SMA-1028 map 4xx answers to rejected as the anthropic provider does`.

### Task H.3: The output limit field on Chat

**Files:**
- Modify: `OAI/src/builder.rs`, `OAI/src/model.rs`, `OAI/src/backend/chat.rs` (`build_request`, today `builder.max_tokens(m)` at about line 203), `OAI/src/lib.rs` (export)
- Test: `OAI/src/backend/chat.rs` `mod tests`, `OAI/tests/chat_wire.rs`
- Docs: `OAI/README.md`, `docs/book/` provider page

**Interfaces:**
- Produces (public API, used by Part 3):
  ```rust
  /// The request field that carries the output token limit on Chat Completions.
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
  #[non_exhaustive]
  pub enum OutputLimitField { #[default] MaxTokens, MaxCompletionTokens }
  impl OpenAiModelBuilder { pub fn output_limit_field(mut self, field: OutputLimitField) -> Self }
  ```
  `OpenAiModel` keeps the value. The Responses backend ignores it (it sends `max_output_tokens`).

- [ ] **Step 1: Write the failing tests.** `chat.rs`: `max_tokens_is_the_default` (request JSON has `max_tokens: 64`, no `max_completion_tokens`); `max_completion_tokens_is_sent_when_selected` (has `max_completion_tokens: 64`, no `max_tokens`). `tests/chat_wire.rs`: `the_wire_body_carries_the_selected_limit_field` (wiremock body match for both values).
- [ ] **Step 2:** `cargo test -p paigasus-helikon-providers-openai --all-features`. Expected: FAIL (`output_limit_field` not found).
- [ ] **Step 3: Implement** `OutputLimitField` and `output_limit_field`; `build_request` calls `max_completion_tokens(m)` or `max_tokens(m)` by the field. Export the enum from `lib.rs`. Document it in the README and the book (reasoning models refuse `max_tokens` on Chat).
- [ ] **Step 4:** Run Step 2 again. Expected: PASS.
- [ ] **Step 5: Commit** `fix(providers-openai): SMA-1028 add the max_completion_tokens option for chat`.

### Task H.4: A redacted `Debug` of the builder

**Files:**
- Modify: `OAI/src/builder.rs` (`enum AuthSource` derives `Debug` today, lines 13-18)
- Test: `OAI/src/builder.rs` `mod tests` (create the module if absent)

**Interfaces:**
- Produces: `impl fmt::Debug for AuthSource` that writes `Env`, `ApiKey(<redacted>)`, `Bearer(<redacted>)`. `OpenAiModelBuilder` keeps `#[derive(Debug)]`, so its output now redacts.

- [ ] **Step 1: Write the failing test** `builder_debug_redacts_the_key_and_the_bearer`: `format!("{:?}", OpenAiModel::chat("m").api_key("sk-test-SECRET-1"))` contains `<redacted>` and not `SECRET-1`; the same for `.bearer("tok-SECRET-2")`. Also `built_model_debug_has_no_key`: `format!("{:?}", OpenAiModel::chat("m").api_key("sk-test-SECRET-3").build().unwrap())` does not contain `SECRET-3`.
- [ ] **Step 2:** Run the crate tests. Expected: FAIL on the first test.
- [ ] **Step 3: Implement** the manual `Debug` for `AuthSource`; remove `Debug` from its derive list.
- [ ] **Step 4:** Run the crate tests. Expected: PASS. Mutation: put `Debug` back in the derive; the test fails.
- [ ] **Step 5: Commit** `fix(providers-openai): SMA-1028 redact the key in the builder debug output`.

### Task H.5: Verification, PR and release

- [ ] **Step 1:** Run every gate of the repo (list above). Expected: all pass.
- [ ] **Step 2:** Push and open the PR. Title: `fix(providers-openai): SMA-1028 align error classes, add max_completion_tokens, redact builder debug`. Human step: review and merge.
- [ ] **Step 3:** After the merge, release-plz opens or updates the `chore: release` PR. Check that it bumps `paigasus-helikon-providers-openai` as a patch (expected `0.6.12`; version 0.6.11 existed before the fix) and lists the three fixes. Human step: Sven merges the release PR; the merge publishes to crates.io.
- [ ] **Step 4:** Verify the release: `cargo info paigasus-helikon-providers-openai@0.6.12` shows the version and its `paigasus-helikon-core` requirement (`^0.9.9` expected) and its `paigasus-helikon-runtime-tokio` requirement (`^0.4.9` expected). Record the released version for Task 3.4. If a requirement is newer, Task 3.2 takes that version.

---

## Part 1 — Contracts, iam-core, IAM and the gateway (PR 1, SMA-1029)

Paths relative to the worktree root. `IAM` = `rs/crates/services/paigasus-iam`, `CORE` = `rs/crates/libs/paigasus-iam-core/src/model_registry`, `GW` = `rs/crates/services/paigasus-gateway`.

### Task 1.1: The branch

- [ ] **Step 1:** `git switch -c feature/sma-1029-api-support feature/sma-996-openai-adapter`. Expected: `git log --oneline -2` shows `docs(repo): add the implementation plan for the agent-host OpenAI adapter` and `docs(repo): add the design for the agent-host OpenAI adapter`. PR 1 carries the spec and plan commits.

### Task 1.2: The contract and the shared error code

> Pre-flight amendment (C7): the proto comment on `model-api-unsupported` says that only the agent host sends the metadata `model` and `api_support`. The gateway's envelope has no metadata.

**Files:**
- Modify: `contracts/proto/paigasus/iam/v1/models.proto`, `contracts/proto/paigasus/common/v1/error.proto`, `rs/crates/libs/paigasus-proto/src/error.rs` (`EXPECTED_REASONS`), `ts/packages/paigasus-sdk/src/errors/presentation.ts`
- Regenerate: `rs/crates/libs/paigasus-proto/src/generated/**`, `py/packages/paigasus-proto/src/paigasus_proto/generated/**`, `ts/packages/paigasus-proto/src/generated/**`
- Modify (compile fixes only): every `pb::RouteModel`, `pb::AvailableModel`, `pb::Model` and `pb::PutModelRequest` struct literal that the compiler names (`IAM/src/adapters/grpc/models.rs` `model_to_pb`, `available_to_pb`, `routes_to_pb`, `put_model`; `GW/tests/model_source_iam.rs:44`, `GW/tests/support/model_iam.rs:620`). Set the new field to `0` / `None` there; Tasks 1.6 and 1.7 replace those values.

**Interfaces:**
- Produces:
  ```proto
  enum ModelApiSupport { MODEL_API_SUPPORT_UNSPECIFIED = 0; MODEL_API_SUPPORT_CHAT_COMPLETIONS = 1; MODEL_API_SUPPORT_RESPONSES = 2; MODEL_API_SUPPORT_BOTH = 3; }
  Model.api_support = 12; AvailableModel.api_support = 6; RouteModel.api_support = 11;
  PutModelRequest: optional ModelApiSupport api_support = 9;
  ```
  Each field has a comment: "`UNSPECIFIED` = no value stored; for an OpenAI-family model the reader treats it as `BOTH`; an `anthropic` model always has `UNSPECIFIED` (D3, D12 of the agent-host OpenAI adapter spec)". `PutModelRequest.api_support`: "absent keeps the stored value on an update and stores nothing on a create (D13)".
  `ERROR_REASON_MODEL_API_UNSUPPORTED = 939;` in the shared range after `MODEL_PROVIDER_UNSUPPORTED = 938`, comment: `"model-api-unsupported" — the model does not support the OpenAI API of this call. Emitted by the gateway and the agent host. HTTP 400, gRPC INVALID_ARGUMENT. Metadata: model, api_support. Not retryable.`
  Rust `pb::ModelApiSupport`, `pb::ErrorReason::ModelApiUnsupported`; TS `ModelApiSupport`, `ErrorReason.MODEL_API_UNSUPPORTED`.

- [ ] **Step 1: Write the failing test:** add `"model-api-unsupported"` to `EXPECTED_REASONS` in `rs/crates/libs/paigasus-proto/src/error.rs`.
- [ ] **Step 2:** `cargo nextest run -p paigasus-proto -E 'test(the_registry_contains_exactly_the_expected_reasons)'`. Expected: FAIL.
- [ ] **Step 3: Implement** the proto edits; `cd contracts && buf format -w`; `moon run contracts:generate`; fix the struct literals; add `[ErrorReason.MODEL_API_UNSUPPORTED]: 'from-transport'` to `presentation.ts`.
- [ ] **Step 4:** Run Step 2 again, then `moon run contracts:lint contracts:fmt contracts:breaking paigasus-sdk-ts:typecheck` and `cargo build --workspace --locked` (from `rs/`). Expected: PASS; `buf breaking` passes (additive change).
- [ ] **Step 5: Commit** `feat(contracts): add the supported OpenAI API of a model and model-api-unsupported` (include the generated files).

### Task 1.3: The shared rule in iam-core

**Files:**
- Create: `CORE/api_support.rs`
- Modify: `CORE/mod.rs` (`mod api_support; pub use api_support::*;`)
- Test: `CORE/api_support.rs` `#[cfg(test)] mod tests`

**Interfaces:**
- Produces:
  ```rust
  #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
  pub enum ApiSupport { ChatCompletions, Responses, #[default] Both }   // Default = D3
  impl ApiSupport {
      pub fn as_str(self) -> &'static str;              // "chat_completions" | "responses" | "both"
      pub fn parse(s: &str) -> Option<Self>;            // inverse of as_str
      pub fn allows_chat_completions(self) -> bool;
      pub fn allows_responses(self) -> bool;
  }
  /// None = the field does not apply (anthropic).
  pub fn effective_api_support(provider: ModelProvider, stored: Option<ApiSupport>) -> Option<ApiSupport>;
  /// The D12 read of a wire value.
  #[derive(Clone, Copy, PartialEq, Eq, Debug)]
  pub enum WireApiSupport { NotStored, Value(ApiSupport), Unknown(i32) }
  pub fn api_support_from_wire(raw: i32) -> WireApiSupport;   // 0 → NotStored, 1..=3 → Value, else Unknown
  pub fn api_support_to_wire(value: Option<ApiSupport>) -> i32; // None → 0
  ```
  The wire functions use `paigasus_proto` `ModelApiSupport` (iam-core already depends on `paigasus-proto`).

- [ ] **Step 1: Write the failing tests:** `effective_api_support_covers_every_provider_and_stored_value` (3 providers × {None, ChatCompletions, Responses, Both}: `anthropic` → `None` for all four; OpenAI family → stored or `Both`); `as_str_and_parse_round_trip`; `parse_refuses_other_text` (`""`, `"BOTH"`, `"unspecified"`); `the_wire_read_follows_d12` (0, 1, 2, 3, 99, -1); `the_wire_write_of_none_is_unspecified`.
- [ ] **Step 2:** `cargo nextest run -p paigasus-iam-core -E 'test(/api_support/)'`. Expected: FAIL (module missing).
- [ ] **Step 3: Implement** the module.
- [ ] **Step 4:** Run Step 2 again. Expected: PASS. Mutation: make `effective_api_support` return `stored` for `anthropic`; the first test fails.
- [ ] **Step 5: Commit** `feat(rs): add the supported OpenAI API rule to iam-core`.

### Task 1.4: IAM storage

**Files:**
- Create: `IAM/src/adapters/persistence/migration/m0026_model_api_support.rs`
- Modify: `IAM/src/adapters/persistence/migration/mod.rs` (the `mod` line and the `Box::new` entry), `IAM/src/adapters/persistence/entities/model.rs`, `IAM/src/adapters/persistence/pg_model_registry.rs` (`MODEL_COLS`, `to_model`, `models_by_owner_sql`, `models`, `upsert_model_in`, `route_set`), `CORE/ports.rs` (`ModelRow`, new `ModelView`, `ModelRegistryRepository::models`), `CORE/mod.rs` (`RouteModel`), `IAM/src/application/fakes.rs` (`InMemoryModelRegistry`)
- Modify (compile fixes): every core `ModelRow` / `RouteModel` literal the compiler names, including `GW/src/adapters/model_source/iam.rs:171`, `GW/src/application/model_routes/select.rs:153`, `GW/src/application/model_routes/secrets.rs:303`, `GW/tests/support/model_iam.rs:286`, `GW/tests/models_list.rs:52`, `CORE/resolve.rs:124` (set `api_support: None`; Task 1.7 sets the gateway value).
- Test: `IAM/tests/model_registry_pg.rs`

**Interfaces:**
- Consumes: `ApiSupport` (Task 1.3).
- Produces:
  ```rust
  // CORE/ports.rs
  pub struct ModelRow { /* existing fields */, pub api_support: Option<ApiSupport> }   // the STORED value
  #[derive(Clone, PartialEq, Eq, Debug)]
  pub struct ModelView { pub row: ModelRow, pub provider: ModelProvider }
  impl ModelView { pub fn api_support(&self) -> Option<ApiSupport> }  // effective_api_support(provider, row.api_support)
  // ModelRegistryRepository: `models` now joins the credential
  async fn models(&self, org: Uuid, owner: OwnerScope) -> Result<Vec<ModelView>, RepositoryError>;
  // CORE/mod.rs
  pub struct RouteModel { /* existing fields */, pub api_support: Option<ApiSupport> }  // the STORED value
  ```
  Migration: `ALTER TABLE model ADD COLUMN api_support text NULL CONSTRAINT model_api_support_check CHECK (api_support IN ('chat_completions','responses','both'))`. No backfill. Down: drop the column.

- [ ] **Step 1: Write the failing tests** in `IAM/tests/model_registry_pg.rs`: `the_api_support_column_round_trips` (each of the three values and `None`); `a_null_api_support_reads_as_none` (a row written by raw SQL without the column); `the_check_constraint_refuses_other_text` (raw `UPDATE … SET api_support = 'chat'` fails); `models_returns_the_provider_of_the_credential`; `route_set_carries_the_stored_api_support`.
- [ ] **Step 2:** `cargo nextest run -p paigasus-iam --test model_registry_pg`. Expected: FAIL (compile).
- [ ] **Step 3: Implement** the migration, the entity field, the SQL (add `m.api_support` to `MODEL_COLS`; `models` joins `model_credential c ON c.id = m.credential_id` for `c.provider`), `ModelView`, the fake, and the compile fixes. `ModelRegistryService::list_models` (`IAM/src/application/models/models.rs:199`) returns `Vec<ModelView>` now; its gRPC/REST callers keep compiling through a temporary `.row` access that Task 1.6 replaces.
- [ ] **Step 4:** Run Step 2 again, then `cargo nextest run -p paigasus-iam -p paigasus-iam-core -p paigasus-gateway`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): store the supported OpenAI API of a model in IAM`.

### Task 1.5: IAM write rules, reads and audit

> Pre-flight amendment (C2): this task also changes `adapters/grpc/models.rs` (near line 378) and `adapters/http/models.rs` (near line 375) so that they compile: pass `api_support: ApiSupportInput::Absent` and read `.row` from the `ModelView`. Task 1.6 then replaces these with the real mapping.

**Files:**
- Modify: `IAM/src/application/models/models.rs` (`ModelInput`, `put_model`, `audit_detail`, `list_models`), `IAM/src/application/models/routes.rs` (`AvailableModel`, `list_available`), `IAM/src/application/models/mod.rs` (export), callers in `routes.rs:198` and `grants.rs:381` tests
- Test: `IAM/src/application/models/models.rs` `mod tests`, `IAM/src/application/models/routes.rs` tests, `IAM/src/application/models/credentials.rs` tests

**Interfaces:**
- Consumes: `ModelView`, `ApiSupport`, `effective_api_support`.
- Produces:
  ```rust
  /// The api_support of a PutModel (D13).
  #[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
  pub enum ApiSupportInput { #[default] Absent, Unset, Set(ApiSupport) }
  pub struct ModelInput { /* existing fields */, pub api_support: ApiSupportInput }
  pub async fn put_model(&self, actor: &Prn, scope: &Prn, input: ModelInput) -> Result<PutOutcome<ModelView>, TenancyError>;
  pub async fn list_models(&self, actor: &Prn, scope: &Prn) -> Result<Vec<ModelView>, TenancyError>;
  // routes.rs
  pub struct AvailableModel { /* existing fields */, pub api_support: Option<ApiSupport> }  // EFFECTIVE
  ```
  Rules in `put_model` (spec § 5.2): `Absent` keeps the stored value on an update and stores `None` on a create; `Unset` stores `None`; `Set(_)` with an `anthropic` credential → `TenancyError::ModelFieldInvalid { field: "api_support" }`; `Set(v)` otherwise stores `Some(v)`. `audit_detail` adds `"api_support": row.api_support.map(ApiSupport::as_str)` (the stored value, `null` when unset).

- [ ] **Step 1: Write the failing tests** (`models.rs` tests): `a_create_without_api_support_stores_none_and_reads_both`; `an_update_without_api_support_keeps_the_stored_value` (create `Responses`, update `Absent`, still `Responses`); `unset_stores_none`; `a_set_value_on_an_anthropic_credential_is_model_field_invalid` (asserts `field: "api_support"`); `unset_on_an_anthropic_credential_is_accepted`; `the_audit_detail_carries_api_support` (`"responses"` and `null`). `routes.rs` tests: `list_available_gives_the_effective_api_support` (anthropic → `None`, openai NULL → `Both`, openai `ChatCompletions` → `ChatCompletions`). `credentials.rs` tests: `a_provider_change_hides_and_shows_api_support_again` (model `Responses` on `openai`; `replace_credential_secret` to `anthropic` → `list_models` gives `None`; back to `openai` → `Responses`).
- [ ] **Step 2:** `cargo nextest run -p paigasus-iam -E 'test(/api_support|provider_change/)'`. Expected: FAIL.
- [ ] **Step 3: Implement** `ApiSupportInput`, the rules, the audit key and `AvailableModel.api_support`. The credential is already loaded inside the transaction of `put_model`; use its provider.
- [ ] **Step 4:** Run Step 2 again. Expected: PASS. Mutation: remove the `Absent` keep branch; `an_update_without_api_support_keeps_the_stored_value` fails.
- [ ] **Step 5: Commit** `feat(rs): apply the api_support write rules in IAM`.

### Task 1.6: IAM gRPC and REST

**Files:**
- Modify: `IAM/src/adapters/grpc/models.rs` (`put_model` at about 371, `model_to_pb`, `available_to_pb`, `routes_to_pb`, worst-case size tests at about 570), `IAM/src/adapters/http/models.rs` (`put_model` 367, `model_json` 233, `available_json` 264, `routes_json` 275), `IAM/src/adapters/http/dto.rs` (`PutModelBody` at 1446)
- Test: `IAM/tests/grpc_models.rs`, `IAM/tests/http_models.rs`

**Interfaces:**
- Consumes: `ApiSupportInput`, `ModelView`, `api_support_from_wire`, `api_support_to_wire`.
- Produces: `pub(crate) fn model_to_pb(m: &ModelView) -> pb::Model` (sends the effective value); `available_to_pb` and `routes_to_pb` send the effective value (`effective_api_support(credential.provider, model.api_support)` for routes). `PutModelBody` gets `#[serde(default)] api_support: Option<String>`. gRPC decode: field absent → `Absent`; `0` → `Unset`; `1..=3` → `Set`; unknown → `ModelFieldInvalid { field: "api_support" }`. REST decode: absent or `null` → `Absent`; `ApiSupport::parse` → `Set`; other text → `ModelFieldInvalid { field: "api_support" }`. REST JSON: `"api_support": "<as_str>"` only when the effective value is `Some`, absent otherwise.

- [ ] **Step 1: Write the failing tests.** `grpc_models.rs`: `put_model_api_support_absent_unspecified_and_set` (create absent → read `BOTH`; set `RESPONSES` → read `RESPONSES`; update absent → still `RESPONSES`; `UNSPECIFIED` → `BOTH`); `put_model_unknown_api_support_is_model_field_invalid` (value 99; metadata `field = api_support`); `an_anthropic_model_reads_unspecified_in_all_four_reads` (PutModel answer, ListModels, ListAvailableModels, GetModelRoutes); `an_openai_model_reads_its_value_in_all_four_reads`. `http_models.rs`: `put_model_accepts_the_three_strings_and_refuses_others` (`"chat"` → 400 `model-field-invalid`, `field: api_support`); `the_api_support_key_is_absent_for_anthropic`. Size tests: `worst_case_routes` and `worst_case_available` set `BOTH` on every entry.
- [ ] **Step 2:** `cargo nextest run -p paigasus-iam --test grpc_models --test http_models` and `cargo nextest run -p paigasus-iam -E 'test(/worst_case/)'`. Expected: FAIL.
- [ ] **Step 3: Implement** the conversions and the DTO field.
- [ ] **Step 4:** Run Step 2 again. Expected: PASS. Mutation: send `row.api_support` (stored) instead of the effective value in `model_to_pb`; `an_openai_model_reads_its_value_in_all_four_reads` (NULL case) fails.
- [ ] **Step 5: Commit** `feat(rs): expose api_support in the IAM model API`.

### Task 1.7: The gateway reads `RouteModel.api_support` (D12)

> Post-#716 amendment: #716 (SMA-1014) changed the gateway source. The wire mapping is `routes_from_response(key: ScopeKey, GetScopeModelRoutesResponse) -> ScopeRoutes` in `adapters/model_source/iam.rs` (near line 246; the `RouteModel` literal near 264); `RoutesBuilder` holds `set: RouteSet`, and the wire mapping is `model_pb()`. The answer carries no grants: an unknown value skips only the model, so name the test `an_unknown_api_support_skips_the_model` and set the unknown value with `FakeModelIam::set_answer`. The warn-once memory is shared across scopes behind a lock, and an answer for one scope must not clear the entries of another scope.

> Pre-flight amendment (C6): the gateway source warns once per model for an unknown `api_support` value, until that model decodes again, like Task 3.3. Add the test `an_unknown_api_support_warns_once_until_it_decodes_again` for the gateway source.

**Files:**
- Modify: `GW/src/adapters/model_source/iam.rs` (`routes_from_response` at 152; `RouteModel` literal at 171)
- Test: `GW/tests/model_source_iam.rs`, `GW/tests/support/model_iam.rs` (`RoutesBuilder` gets a way to set `api_support` per model)

**Interfaces:**
- Consumes: `api_support_from_wire`, `WireApiSupport`.
- Produces: `RouteModel.api_support` holds `None` for `NotStored`, `Some(v)` for `Value(v)`. `Unknown(n)` skips that model and every grant of its id, with one `tracing::warn!(model = %name, value = n, "the model has an unknown api_support value; the gateway does not route it")`. It never returns `SourceError` for this field. Do not use `state_of`/`provider_of` as the pattern.

- [ ] **Step 1: Write the failing tests:** `an_unspecified_api_support_decodes_as_not_stored`; `an_old_iam_answer_with_every_value_unspecified_decodes`; `an_unknown_api_support_skips_the_model_and_its_grants` (two models, one with 99 and one grant each; the set holds the good model and its grant only; the call returns `Ok`); `an_anthropic_route_model_with_unspecified_is_valid`.
- [ ] **Step 2:** `cargo nextest run -p paigasus-gateway --test model_source_iam`. Expected: FAIL.
- [ ] **Step 3: Implement** the decode and the skip.
- [ ] **Step 4:** Run Step 2 again. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): decode the api_support of a gateway route`.

### Task 1.8: The gateway route check

> Post-#716 amendment: `OrgRoutes` / `cache.org` are now `ScopeRoutes` / `cache.scope(key)`; the test fixtures are `route_set()` and `routes(caller)`. The new test `the_shared_iam_fixture_selects_as_before` uses `EndpointFamily::OpenAi`: change it with the endpoint split. The runbook error table is § 7.2 and the lookup outcomes are § 8.1 (not § 11.3). The `main.rs` metric description is near lines 463-466.

**Files:**
- Modify: `GW/src/application/model_routes/select.rs` (`EndpointFamily`, `OUTCOMES`, `select_route`, module doc lines 6-11), `GW/src/adapters/http/pipeline.rs:137-144` (family from `endpoint.upstream`), `GW/src/adapters/http/anthropic_passthrough.rs:90` (unchanged `Anthropic`), `GW/src/adapters/http/error.rs` (`GatewayError`, `parts`, `message`, `retryable`), `GW/src/adapters/http/anthropic_error.rs` (`anthropic_type`), `GW/src/main.rs:460-463` (counter description), `rs/crates/libs/paigasus-observability/src/names.rs:111-113` ("all six"), `docs/ops/RUNBOOK-model-credentials.md` (error table at about 281-300: one row for `model-api-unsupported`; § 11.3 the new outcome)
- Test: `GW/src/application/model_routes/select.rs` `mod tests`, `GW/src/adapters/http/error.rs` tests, `GW/tests/chat_proxy.rs`, `GW/tests/responses_proxy.rs`

**Interfaces:**
- Consumes: `effective_api_support`, `ApiSupport::{allows_chat_completions, allows_responses}`.
- Produces:
  ```rust
  pub enum EndpointFamily { Anthropic, ChatCompletions, Responses }   // OpenAi is split
  const OUTCOMES: [&str; 6] = ["hit", "not_configured", "disabled", "protocol_mismatch", "api_unsupported", "registry_unavailable"];
  GatewayError::ModelApiUnsupported { supported: ApiSupport }
  ```
  `parts()`: `(StatusCode::BAD_REQUEST, "invalid_request_error", Some("model-api-unsupported"), Some("model"), <message>)`. `message()`: `"The model does not support this endpoint. It supports only /v1/chat/completions."` for `ChatCompletions`, `"… only /v1/responses."` for `Responses`. `retryable()`: `No`. `anthropic_type`: `invalid_request_error`. Check order in `select_route`: state → `fits` (provider, `protocol_mismatch`) → credential state (403) → `effective_api_support` (`api_unsupported`) → `hit`. `pipeline.rs`: `Upstream::OpenAi(UpstreamRoute::ChatCompletions)` → `ChatCompletions`, `Upstream::OpenAi(UpstreamRoute::Responses)` → `Responses`.

- [ ] **Step 1: Write the failing tests.** `select.rs` tests: `each_api_support_value_on_each_openai_route` (3 values × 2 routes; `ChatCompletions` model on `Responses` → `ModelApiUnsupported { supported: ChatCompletions }`, and the reverse; `Both` passes both); `a_null_api_support_passes_both_routes`; `a_disabled_credential_on_an_unsupported_route_is_403`; `an_anthropic_model_ignores_api_support` (stored `Responses` on an `anthropic` credential, `Anthropic` family → hit); `an_unsupported_route_counts_api_unsupported` (use the existing `counted()` helper); `priming_sets_every_outcome_to_zero` covers the sixth entry through `OUTCOMES`. `error.rs`: extend `model_errors_map_to_their_status_and_reason` with the new variant (400, `model-api-unsupported`, param `model`, the message names the route) and `retryability_matches_the_documented_table`. `chat_proxy.rs`: `a_responses_only_model_is_refused_on_chat_with_no_upstream_call`. `responses_proxy.rs`: `a_chat_only_model_is_refused_on_responses_with_no_upstream_call`.
- [ ] **Step 2:** `cargo nextest run -p paigasus-gateway -E 'test(/api_support|api_unsupported|unsupported_route|responses_only|chat_only|model_errors_map|retryability/)'`. Expected: FAIL.
- [ ] **Step 3: Implement** the split, the check, the variant and its renderings, the counter outcome, and the doc texts.
- [ ] **Step 4:** Run Step 2 again, then `cargo nextest run -p paigasus-gateway -p paigasus-observability`. Expected: PASS, including `every_gateway_code_is_declared_in_the_canonical_registry`. Mutation: move the api_support check above the credential state check; `a_disabled_credential_on_an_unsupported_route_is_403` fails.
- [ ] **Step 5: Commit** `feat(rs): refuse a route that the model does not support in the gateway`.

### Task 1.9: Gateway error fixtures pinned to the renderer

The agent-host contract test of Task 3.6 reads the bodies of real gateway errors. Following the existing pattern (`fake_gateway.rs` reads `paigasus-gateway/tests/fixtures/anthropic/*` with `include_str!`), the gateway writes golden files and a gateway test pins each one to the real renderer.

**Files:**
- Create: `GW/tests/error_fixtures.rs`, `GW/tests/fixtures/errors/` with, per case, `<case>.openai.json` (body of `GatewayError::into_response()`) and `<case>.anthropic.json` (`anthropic_error::render(err, None)`); and `chat_terminal.sse` (the chat `TERMINAL_SSE_ERROR`)
- Modify: `GW/src/adapters/http/chat.rs:45` (`pub(crate) const TERMINAL_SSE_ERROR` → `pub const`, as the Responses and Messages constants are)

Cases (file stem → variant): `invalid_credential` → `InvalidCredential` (401); `credential_disabled` → `ModelCredentialDisabled` (403); `not_configured` → `ModelNotConfigured { model }` with the label `agent-model`, built as the `error.rs` tests build a `ModelLabel` (404); `api_unsupported` → `ModelApiUnsupported { supported: ChatCompletions }` (400); `protocol_mismatch` → `ModelProtocolMismatch` (400); `bad_request_body` → `BadRequestBody` (400); `request_too_large` → `RequestTooLarge` (413); `rate_limited` → `RateLimited { retry_after_secs: 2 }` (429); `upstream_unavailable` → `UpstreamUnavailable`.

- [ ] **Step 1: Write the failing test** `the_error_fixtures_match_the_renderer`: for each case, the rendered status and body bytes equal the file bytes; `chat_terminal.sse` equals `TERMINAL_SSE_ERROR`. On a mismatch the message prints the rendered bytes.
- [ ] **Step 2:** `cargo nextest run -p paigasus-gateway --test error_fixtures`. Expected: FAIL (files missing).
- [ ] **Step 3:** Write each fixture file from the bytes that the failing test prints. The test holds the expected status of each case in its case table. Add a `README.md` to the folder that says the files come from the renderer and that this test keeps them equal.
- [ ] **Step 4:** Run Step 2 again. Expected: PASS. Change one byte of a file; the test fails; restore.
- [ ] **Step 5: Commit** `test(rs): pin the gateway error bodies to fixtures for the agent host`.

### Task 1.10: Part 1 verification

- [ ] **Step 1:** `git log --format=%B origin/main..HEAD | grep -c SMA-996` → `0`.
- [ ] **Step 2:** From the root, with the proto shims on `PATH`, run the target list between the `ci-targets` markers of the root `CLAUDE.md`:
  `moon ci :build :test :lint :fmt :deny :osv :machete :actionlint :typecheck :breaking :affected-smoke :parity-corpus-drift :next-env-drift :wasm-getrandom-free :redis-connect-single-site :iam-docker-policy-single-site :error-code-single-site :http-extractor-envelope :input-liveness :promtool :observability-drift :nats-permissions :release-parity :release-parity-py :release-parity-ts :publish-metadata :version-lockstep :workflow-credentials :pyo3-stub-drift :ruff-ci :next-public-free :helm-render :moon-diagnosis-exec :wasm-lockstep :sandbox-e2e :test-e2e --base origin/main --include-relations`
  On this Mac no single bash runs every gate (root `CLAUDE.md`): re-run `repo:ruff-ci`, `repo:next-public-free`, `repo:publish-metadata`, `repo:nats-permissions` and `repo:version-lockstep` with `/opt/homebrew/bin/bash ci/<gate>/run.sh` if the `moon ci` run used bash 3.2, and read those results. Expected: every target passes, including the codegen drift (run `moon run contracts:generate` and `git diff --exit-code`).
- [ ] **Step 3:** Hand off to the PR stage. PR title without `SMA-996`, for example `feat(rs): record the supported OpenAI API of each model`.

---

## Part 2 — Consoles (PR 2, SMA-1030)

`GC` = `ts/apps/gateway-console`, `M` = `GC/app/(console)/models`, `AC` = `ts/apps/agents-console`, `CC` = `ts/packages/paigasus-console-core`.

### Task 2.1: The branch

- [ ] **Step 1:** `git switch -c feature/sma-1030-console-api-support feature/sma-1029-api-support`. PR 2's review base is Part 1's branch; CI still diffs against `origin/main`.

### Task 2.2: The SDK export and the fake model world

**Files:**
- Modify: `ts/packages/paigasus-sdk/src/iam/types.ts` (export `ModelApiSupport`), `ts/packages/paigasus-sdk/src/index.ts:32` (same list), `CC/testing/model-world.ts` (`SeedModel` at 54-65, `Model` at 106-118, `modelView` 314-326, `putModel` 368-410, seeding at 497, `listModelGrants` about 592, `listAvailableModels` 600-616), `GC/tests/e2e/support/model-routes.ts` (about 258-270: pass `apiSupport` into the `RouteModel`)
- Test: `ts/packages/paigasus-sdk/tests/iam-types.test.ts:55-61`, `CC/tests/integration/model-world.test.ts`

**Interfaces:**
- Produces: `SeedModel.apiSupport?: ModelApiSupport` (stored; omitted = unset). The fake applies spec § 5.1–5.2: reads give `UNSPECIFIED` for `anthropic`, the stored value or `BOTH` otherwise; `putModel` with the field absent keeps the stored value on an update and stores unset on a create; a set value on an `anthropic` credential answers `model-field-invalid` with `field: api_support`.

- [ ] **Step 1: Write the failing tests:** `iam-types.test.ts` expects `ModelApiSupport`. `model-world.test.ts`: `reads BOTH for an OpenAI model with no stored value`; `keeps the stored value when a put leaves the field out`; `refuses a set value on an Anthropic key with model-field-invalid (api_support)`; `reads UNSPECIFIED for an Anthropic model in every list`.
- [ ] **Step 2:** `moon run paigasus-sdk-ts:test paigasus-console-core-ts:test`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Run Step 2 again and `moon run ts:fmt ts:lint paigasus-console-core-ts:typecheck`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): add the supported OpenAI API to the model fake`.

### Task 2.3: The value in the models table

**Files:**
- Modify: `M/view.ts` (`ModelRowView` at 46; new `ApiSupportName`, `API_SUPPORT_LABEL`), `M/load.ts` (`apiSupportName`, rows at 130-168), `GC/app/_components/model-sections.tsx` (show the value; remove the line at 141), `M/copy.ts` (remove `anthropicOnly` at 12)
- Test: `GC/tests/unit/model-view.test.ts`, `GC/tests/integration/models-load.test.ts`, `GC/tests/unit/model-sections.test.tsx` (remove `'says that agents can use only Anthropic models'` at 89-92)

**Interfaces:**
- Produces:
  ```ts
  export type ApiSupportName = 'chat_completions' | 'responses' | 'both';
  export const API_SUPPORT_LABEL: Record<ApiSupportName, string> = { chat_completions: 'Chat Completions', responses: 'Responses', both: 'Chat Completions and Responses' };
  // ModelRowView gains: apiSupport: ApiSupportName | null   (null for anthropic and UNSPECIFIED)
  export function apiSupportName(value: ModelApiSupport): ApiSupportName | null;   // in load.ts
  ```

- [ ] **Step 1: Write the failing tests:** `models-load.test.ts`: `maps the supported API of an OpenAI model and null for Anthropic`. `model-sections.test.tsx`: `shows the supported API of an OpenAI model`; `shows no supported API for an Anthropic model`; `does not say that agents use only Anthropic models` (the old text is absent).
- [ ] **Step 2:** `moon run gateway-console-ts:test`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Run Step 2 again with `ts:fmt ts:lint gateway-console-ts:typecheck`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): show the supported OpenAI API of a model`.

### Task 2.4: The select in the model form

**Files:**
- Modify: `GC/app/_components/model-form.tsx` (`InputName` at 29, `FIELDS` at 32-42, the select after the credential select at 131-147), `M/actions.ts` (`MODEL_FIELDS` at 28), `M/model-commands.ts` (`addModelForm` 40-52, `editModelForm` 54, `IAM_FIELDS` 64-74, `formRecord` 111-122; `setModelState` 152-170 stays without the field), `M/copy.ts` (label and help text)
- Test: `GC/tests/unit/model-panel.test.tsx`, `GC/tests/integration/model-commands.test.ts`, `GC/tests/integration/model-actions.test.ts`, `GC/tests/e2e/playground-models.spec.ts` (R35)

**Interfaces:**
- Consumes: `KeyRow.provider`, `ApiSupportName`, `API_SUPPORT_LABEL`, `ModelRowView.apiSupport`.
- Produces: the form field `apiSupport` (`<select name="apiSupport">`, label "Supported API", the three options, default `both`, the edit default from `target.apiSupport ?? 'both'`), shown only when `keys.find(k => k.id === credentialId)?.provider` is `openai` or `openai-compatible`; when hidden it is not in the `FormData`. zod: `apiSupport: z.enum(['chat_completions','responses','both']).optional()`. `IAM_FIELDS.apiSupport = 'api_support'`. `formRecord` sets `apiSupport` (proto enum) only when the field is present. `FIELDS.api_support = 'apiSupport'` so a `model-field-invalid` with `field: api_support` marks the select.

- [ ] **Step 1: Write the failing tests:** `model-panel.test.tsx`: `shows the supported API only for an OpenAI-family key`; `sends the supported API for an OpenAI key` (exact `toEqual` on the sent fields with `apiSupport: 'chat_completions'`); `leaves the supported API out for an Anthropic key` (update `'sends the fields with the prices as text, and closes the form'` at 143 to assert the key is absent); `drops the supported API when the key changes to Anthropic` (choose OpenAI key, set Responses, switch to the Anthropic key, save → no `apiSupport`); `shows the help text` (the exact text of spec § 5.5). `model-commands.test.ts`: `maps apiSupport to the proto enum`; `omits apiSupport when the form has none`; `setModelState sends no apiSupport`. `model-actions.test.ts`: `passes apiSupport through the action`. e2e R35: the OpenAI model is saved with "Chat Completions", and the models table shows it.
- [ ] **Step 2:** `moon run gateway-console-ts:test`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Run Step 2 again, then `moon run ts:fmt ts:lint gateway-console-ts:typecheck gateway-console-ts:test-e2e` (needs Docker). Expected: PASS. Mutation: remove the provider condition on the select; `leaves the supported API out for an Anthropic key` fails.
- [ ] **Step 5: Commit** `feat(ts): add the supported API select to the model form`.

### Task 2.5: The agents console

**Files:**
- Modify: `AC/app/(console)/orgs/[org]/agents/create-command.ts` (the switch at 63-67), `AC/app/(console)/orgs/[org]/agents/setup-state.ts` (failure union), `AC/app/_components/setup-copy.ts`, `AC/app/_components/create-agent-view.tsx` (branch at about 70, only if it switches on the failure kind)
- Test: `AC/tests/integration/create-agent.test.ts` (the `it.each` table at about 150-175)

**Interfaces:**
- Produces: the failure `'model-api-unsupported'` with the copy `'The model supports only the Responses API. Agents need a model that supports Chat Completions. Choose another model, or ask an admin to change the supported API of this model.'` `ErrorReason.MODEL_API_UNSUPPORTED` maps to it. `MODEL_PROVIDER_UNSUPPORTED` keeps `'options-changed'`.

- [ ] **Step 1: Write the failing test:** add the row `['model-api-unsupported', Code.InvalidArgument, { model: 'gpt-pro', api_support: 'responses' }, { kind: 'failure', failure: 'model-api-unsupported' }]` to the table.
- [ ] **Step 2:** `moon run agents-console-ts:test`. Expected: FAIL.
- [ ] **Step 3: Implement.** Do not change `AC/README.md` in this part. The agent host does not offer OpenAI-family models before Part 3, so Task 3.9 changes the README.
- [ ] **Step 4:** Run Step 2 again with `ts:fmt ts:lint agents-console-ts:typecheck`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): explain a model that supports only the Responses API`.

### Task 2.6: Part 2 verification

- [ ] **Step 1:** `git log --format=%B feature/sma-1029-api-support..HEAD | grep -c SMA-996` → `0`.
- [ ] **Step 2:** Run the full `moon ci` target list of Task 1.10 Step 2 with `--base origin/main --include-relations`, plus the bash-4 re-runs. Expected: PASS.
- [ ] **Step 3:** Hand off to the PR stage (base: `feature/sma-1029-api-support`).

---

## Part 3 — The agent host and the docs (PR 3, SMA-996)

`AH` = `rs/crates/services/paigasus-agent-host`. Precondition: Part H is released (Task H.5 Step 4).

### Task 3.1: The branch

- [ ] **Step 1:** `git switch feature/sma-996-openai-adapter && git merge --ff-only feature/sma-1030-console-api-support`. Expected: fast-forward (both descend from the plan commit). PR 3's review base is Part 2's branch.

### Task 3.2: Helikon core 0.9.9 and runtime-tokio 0.4.9

D11 / spec § 6: the OpenAI provider needs core 0.9.9 and runtime-tokio 0.4.9; the lockfile holds 0.9.6 and 0.4.6. The facade `=0.14.0` accepts `^0.9.6` and `^0.4.6`, so only the lock moves.

**Files:** Modify `rs/Cargo.lock`.

- [ ] **Step 1:** `cd rs && cargo update -p paigasus-helikon-core --precise 0.9.9`, then `cargo update -p paigasus-helikon-runtime-tokio --precise 0.4.9` (or the versions Task H.5 Step 4 recorded). Expected: only these two crates and their own new dependencies move; read `git diff -- Cargo.lock`, every changed entry has a crates.io source.
- [ ] **Step 2:** `cargo nextest run -p paigasus-agent-host` (the full suite, Docker on). Expected: PASS. The core changes after 0.9.6 include permission and command-match changes, so a failure here is a finding, not a flake: stop and report it.
- [ ] **Step 3:** `moon run repo:deny repo:osv`. Expected: PASS.
- [ ] **Step 4: Commit** `build(rs): move helikon-core to 0.9.9 for the openai provider`.

### Task 3.3: The D12 read of `AvailableModel.api_support`

> Post-#716 amendment: the `client.rs` tests are near lines 875-950.

**Files:**
- Modify: `AH/Cargo.toml` (`paigasus-iam-core = { workspace = true }`), `AH/moon.yml` (`dependsOn: 'paigasus-iam-core-rs'` with the comment "`{ workspace = true }` in Cargo.toml, so this edge is hand-written"; the `upstreams` group already holds iam-core), `AH/src/adapters/iam/client.rs` (`AvailableModel` at 125, `IamClient` at 181, `list_available_models` at 273), `AH/tests/support/fake_iam.rs` (`set_available_model_rows`), `AH/tests/support/stub_iam.rs` (`available` at 94)
- Test: `AH/src/adapters/iam/client.rs` tests (about 860-940)

**Interfaces:**
- Consumes: `api_support_from_wire`, `effective_api_support`, `ApiSupport`, `ModelProvider` (map `AvailableProvider` to it).
- Produces:
  ```rust
  pub struct AvailableModel { /* existing fields */, pub api_support: Option<ApiSupport> }  // EFFECTIVE
  impl AvailableProvider { pub fn registry_provider(self) -> ModelProvider }
  // IamClient gains: reported_unknown_api_support: Mutex<HashSet<String>>
  // tests/support/fake_iam.rs
  pub fn set_available_model_rows(&self, models: Vec<pb::AvailableModel>)
  ```
  Decode: `NotStored` → `effective_api_support(provider, None)`; `Value(v)` → `effective_api_support(provider, Some(v))`; `Unknown(n)` → skip the model; `warn!(model = %name, value = n, "IAM listed a model with an unknown api_support value; the agent host does not serve it")` only when the name is not in `reported_unknown_api_support`, then insert it; a name that decodes again leaves the set. The unknown-provider rule (`from_wire`, whole call fails) stays as it is.

- [ ] **Step 1: Write the failing tests:** `an_unspecified_api_support_is_both_for_openai_and_none_for_anthropic`; `an_old_iam_without_the_field_gives_both`; `an_unknown_api_support_skips_only_that_model` (three models, one with 99; the call returns the other two); `an_unknown_api_support_warns_once_until_it_decodes_again` (`capture_logs`; two calls with 99 → one warning; a call with 1, then 99 again → a second warning).
- [ ] **Step 2:** `cargo nextest run -p paigasus-agent-host -E 'test(/api_support/)'`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Run Step 2 again and `moon run repo:affected-smoke repo:machete`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): read the supported OpenAI API of a catalog model`.

### Task 3.4: Build an OpenAI model on Chat Completions

**Files:**
- Modify: `AH/Cargo.toml` (`paigasus-helikon-providers-openai = "=0.6.12"`), `rs/Cargo.lock`, `AH/src/adapters/helikon/gateway_model.rs` (`build_model` at 223, `build_snapshot` at 247, `GatewayModelError`)
- Test: `AH/src/adapters/helikon/gateway_model.rs` tests

**Interfaces:**
- Consumes: `AvailableModel { name, provider, api_support, .. }`, `OpenAiModel::chat`, `OpenAiModelBuilder::{base_url, api_key, http_client, with_capabilities, output_limit_field}`, `OutputLimitField` (Task H.3), `ModelCapabilities` (core: `streaming`, `tools`, `parallel_tool_calls`).
- Produces:
  ```rust
  fn build_model(model: &AvailableModel, gateway: &GatewayConfig, key: &GatewayKey, client: &reqwest::Client) -> Result<SharedModel, GatewayModelError>;
  pub(crate) fn chat_base_url(base_url: &str) -> String;   // format!("{}/v1", base_url.trim_end_matches('/'))
  fn openai_capabilities(provider: AvailableProvider) -> ModelCapabilities;
  fn output_limit_field(provider: AvailableProvider) -> OutputLimitField;  // OpenAi → MaxCompletionTokens, OpenAiCompatible → MaxTokens
  GatewayModelError::OpenAiModel { name: String, source: paigasus_helikon_providers_openai::BuildError }
  ```
  `build_model` dispatches on `model.provider`: `Anthropic` as today; `OpenAi` and `OpenAiCompatible` → `OpenAiModel::chat(&model.name)` with `chat_base_url`, `.api_key(key.as_str())`, `client.clone()`, `openai_capabilities` (`openai`: streaming, tools, parallel tool calls; `openai_compatible`: streaming, tools; nothing else), `output_limit_field`, wrapped in the same `RetryingModel::new(RetryAfterCap(CanonicalRequest(model)), policy)`. `build_snapshot` passes the whole `AvailableModel`. The catalog still serves only `anthropic` after this task (Task 3.5 opens it).

- [ ] **Step 1: Write the failing tests:** `the_chat_base_url_adds_v1_once` (`https://gw.example` → `https://gw.example/v1`; `https://gw.example/` → same; `https://gw.example/ai/` → `https://gw.example/ai/v1`); `build_snapshot_builds_anthropic_and_chat_by_provider` (extend `build_snapshot_builds_each_model_with_its_limit` with one model per provider; assert the capabilities of each built model); `the_openai_capabilities_follow_the_provider`; extend `no_built_value_or_boot_error_shows_the_key` to the OpenAI models and `GatewayModelError::OpenAiModel`.
- [ ] **Step 2:** `cargo nextest run -p paigasus-agent-host -E 'test(/chat_base_url|build_snapshot|openai_capabilities|shows_the_key/)'`. Expected: FAIL.
- [ ] **Step 3: Implement.** Add the dependency (`cargo add` is not used; edit `Cargo.toml`, then `cargo update -p paigasus-helikon-providers-openai`); read the lock diff (`async-openai` 0.43 and its tree, crates.io only).
- [ ] **Step 4:** Run Step 2 again, then `moon run repo:deny repo:osv repo:machete`. Expected: PASS. A new licence or advisory exception is a decision for the PR review: record it in the PR body, do not add it silently.
- [ ] **Step 5: Commit** `feat(rs): build openai-family models on the chat completions route`.

### Task 3.5: The catalog filter and the admission port

> Pre-flight amendment (D1): remove `ModelCatalog::provider_of` when it loses its last production caller. Keep `AdminError::ModelProviderUnsupported` per spec § 5.4.1, with its changed doc.

**Files:**
- Create: `AH/src/application/agents/model_admission.rs`
- Modify: `AH/src/application/agents/mod.rs` (imports at 38-39; `catalog` field type; `with_catalog` at 101-108; `check_model` at 325-366; doc comments), `AH/src/application/agents/error.rs` (new variant; the doc of `ModelProviderUnsupported` says "a provider that the host does not know; no current provider gives it"), `AH/src/adapters/http/agents/error.rs` (mapping at about 60), `AH/src/adapters/grpc/status.rs` (the `InvalidArgument` arm at 41), `AH/src/adapters/helikon/model_catalog.rs` (filter at 96; docs at 5-6, 49, 238; the port impl; a skip-log memory), `AH/src/main.rs` (the `with_catalog` call, if the coercion needs it)
- Test: `AH/src/adapters/helikon/model_catalog.rs` tests (replace `an_openai_model_is_not_served` at 392), `AH/src/adapters/http/agents/error.rs` tests (173, 223, and `every_agent_api_code_is_in_the_registry`), `AH/src/adapters/grpc/status.rs` tests (115), `AH/tests/agents_gateway_pg.rs` (replace `create_agent_with_an_openai_model_is_refused_with_model_provider_unsupported` at 295), `AH/tests/agents_grpc.rs` (`get_agent_options_gives_the_catalog_models_of_the_host_org` at 683)

**Interfaces:**
- Consumes: `AvailableModel.api_support`, `ApiSupport::allows_chat_completions`, `ModelLimits`.
- Produces:
  ```rust
  // application/agents/model_admission.rs
  #[derive(Clone, Debug, PartialEq, Eq)]
  pub enum CatalogVerdict {
      /// Served; `None` while a refresh has published the name before its limits.
      Served(Option<ModelLimits>),
      /// IAM lists the model, but it supports only the Responses API (D9).
      ApiUnsupported,
      /// Not served, and no named reason.
      Unknown,
  }
  pub trait ModelAdmission: Send + Sync {
      fn is_ready(&self) -> bool;
      fn host_org(&self) -> Option<Uuid>;
      fn is_fixed(&self, model: &str) -> bool;
      fn names(&self) -> Arc<[String]>;
      fn verdict(&self, model: &str) -> CatalogVerdict;
  }
  // AgentService: catalog: Option<Arc<dyn ModelAdmission>>; pub fn with_catalog(self, catalog: Arc<dyn ModelAdmission>) -> Self
  AdminError::ModelApiUnsupported { model: String }
  ```
  HTTP: `(400, "model-api-unsupported", "the model supports only the Responses API, and agents use Chat Completions", [("model", model), ("api_support", "responses")])`; gRPC: `INVALID_ARGUMENT`. `check_model` keeps its order (fixed → ready → host org) and then maps `Served` → limits (or `ModelRegistryUnavailable` for `None`), `ApiUnsupported` → `ModelApiUnsupported`, `Unknown` → `UnknownModel`. `application/agents/mod.rs` no longer imports `ModelCatalog` or `AvailableProvider`. `ModelCatalog` implements `ModelAdmission`: `verdict` gives `ApiUnsupported` when the listed model has `api_support == Some(ApiSupport::Responses)`.
  Filter in `refresh_once`: `limits_ok(m) && m.api_support.is_none_or(ApiSupport::allows_chat_completions)` (all three providers). A skipped `RESPONSES` model stays in `listed`. The catalog keeps `responses_only: Mutex<BTreeSet<String>>` and logs `info!(model = %name, "the model supports only the Responses API; agents cannot use it")` only for a name that enters the set; a name that leaves the set is removed silently.

- [ ] **Step 1: Write the failing tests.** `model_catalog.rs`: `openai_and_openai_compatible_models_are_served`; `a_responses_only_model_is_listed_but_not_served`; `a_responses_only_model_is_logged_once` (`capture_logs`; three refreshes → one line; value changes to `BOTH` and back → a second line). `agents_gateway_pg.rs`: `create_agent_with_an_openai_model_is_accepted` (`gpt-4o`); `create_and_update_agent_with_a_responses_only_model_give_model_api_unsupported` (HTTP 400, reason, metadata `model`, `api_support`). `agents_grpc.rs`: `get_agent_options_…` now expects `["fast","gpt-4o","large"]`, and a `RESPONSES` model is absent. `http/agents/error.rs` and `grpc/status.rs`: the new variant maps to 400 / `INVALID_ARGUMENT` and is in the registry.
- [ ] **Step 2:** `cargo nextest run -p paigasus-agent-host -E 'test(/served|responses_only|model_api_unsupported|openai_model_is_accepted|get_agent_options|agent_api_code/)'`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Run Step 2 again and `moon run repo:error-code-single-site`. Expected: PASS. Mutation: drop the `allows_chat_completions` condition from the filter; `a_responses_only_model_is_listed_but_not_served` fails.
- [ ] **Step 5: Commit** `feat(rs): let agents use openai-family models on chat completions`.

### Task 3.6: The failure-class contract (spec § 5.4.3)

> Pre-flight amendment (C1): a Chat `finish_reason: content_filter` gives `FinishReason::ContentFilter`, not `Refused`, so the turn ends `Completed`. Planned work in this task: `classify.rs` gives `deterministic(_, false)` when the last model call finished with `ContentFilter`. Update the classify tests near line 755. If the helper `start_with_prefix` is first used in Task 3.7, add it in 3.7 instead (D4).

**Files:**
- Modify: `AH/tests/support/fake_gateway.rs` (route `POST /v1/chat/completions` beside `/v1/messages`; `Recorded` gets `path: String`; an optional path prefix, `FakeGateway::start_with_prefix(prefix: &str, replies: Vec<Reply>)`), `AH/moon.yml` (test input `/rs/crates/services/paigasus-gateway/tests/fixtures/errors/**/*`)
- Create: `AH/tests/fixtures/openai/` with HAND-AUTHORED SSE files `chat_text.sse`, `chat_tool_call.sse`, `chat_content_filter.sse`, `chat_no_usage.sse` (a `README.md` labels each one and the shape it follows) and `context_length_exceeded.body.json` (`{"error":{"message":"…","type":"invalid_request_error","param":"messages","code":"context_length_exceeded"}}`)
- Test: `AH/tests/gateway_model_pg.rs`

**Interfaces:**
- Consumes: the fixtures of Task 1.9 (`include_str!`), `class_case`, `Want`, `host_fault_want`, `deterministic_want` (existing).
- Produces: `async fn class_case_on(provider: pb::ModelProvider, replies: Vec<Reply>, want: Want) -> Option<(Rig, Outcome)>`; `class_case` becomes `class_case_on(Anthropic, …)`. `Reply::Error` bodies for the gateway rows come from the fixture files, per envelope.

- [ ] **Step 1: Write the failing tests**, one per row, each for `openai` (OpenAI envelope) and each existing Anthropic row switched to the Anthropic fixture of the same case:
  `openai_401_and_403_are_host_faults` (`invalid_credential`, `credential_disabled`; `host_fault_want`); `openai_404_is_a_host_fault` (`not_configured`); `openai_400_and_413_are_deterministic` (`api_unsupported`, `protocol_mismatch`, `bad_request_body`, `request_too_large`; thread stays open); `openai_context_length_is_deterministic_and_closes_the_thread`; `openai_short_429_is_retried_in_the_run` (`rate_limited` with `retry-after: 2`, then `chat_text.sse`); `openai_long_429_is_a_host_fault_with_back_off` (`retry-after: 60`); `openai_5xx_is_a_host_fault` (`upstream_unavailable` on every attempt); `openai_mid_stream_upstream_error_is_a_host_fault` (`chat_text.sse` first chunk, then `chat_terminal.sse`); `openai_content_filter_is_deterministic`; `openai_transport_error_is_a_host_fault` (`Reply::Stall`). Each asserts the same `Want` as the Anthropic row.
- [ ] **Step 2:** `cargo nextest run -p paigasus-agent-host --test gateway_model_pg`. Expected: FAIL (no chat route).
- [ ] **Step 3: Implement** the fake route, the fixtures and the helper. Do not change `classify.rs` unless a row fails with the released provider; a needed change there is a finding to report in the PR body.
- [ ] **Step 4:** Run Step 2 again. Expected: PASS, every row. Mutation: remove the `Rejected` 401/403 arm in `classify.rs`; both providers' 401 tests fail.
- [ ] **Step 5: Commit** `test(rs): prove the same failure class for openai and anthropic agents`.

### Task 3.6a: The model key of the host-fault breaker (spec D16, § 5.4.3)

**Files:**
- Modify: `AH/src/application/worker/ports.rs` (`RunEnd::HostFault` at about 150; new `FaultScope`), `AH/src/application/worker/breaker.rs` (whole file), `AH/src/application/worker/run.rs` (`serve` doc at 130, `run_claim` after the agent read at about 200, `open_failed` at about 418, `commit` at about 505, `host_fault` at about 563; new `model_paused`), `AH/src/adapters/helikon/classify.rs` (`host_fault`, `model_error`), `AH/src/application/worker/pool.rs` (the `RunEnd::HostFault` value in the tests at 385), `AH/src/application/worker/test_fakes.rs` (new helper), `rs/crates/libs/paigasus-observability/src/names.rs` (new constant beside `AGENT_HOST_WORKER_HOST_FAULT_PAUSED` at 258, and in the two name lists at about 997 and 1266), `docs/ops/RUNBOOK-agent-host.md` (metric table at 150, the "Likely causes" line at 367, the "Confirm" query at 391)
- Test: `AH/src/application/worker/breaker.rs` `mod tests`, `AH/src/application/worker/run.rs` tests, `AH/src/adapters/helikon/classify.rs` tests

**Interfaces:**
- Consumes: `LeaseKeeper::host_fault(BackOff)`, `RunWorker::host_fault_delays`, `ResolvedAgent.definition.model_id`, `OpenOutcome::HostFault`.
- Produces:
  ```rust
  // application/worker/ports.rs
  /// Which part of the host a host fault stops (spec D16).
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum FaultScope { Host, Model }
  RunEnd::HostFault { error: String, retry_after: Option<Duration>, scope: FaultScope }

  // application/worker/breaker.rs
  pub const MODEL_KEY_IDLE: Duration = Duration::from_secs(1200);   // 2 × HOST_FAULT_PAUSE_CAP
  pub const MAX_MODEL_KEYS: usize = 512;
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum FaultKey<'a> { Host, Model(&'a str) }
  // HostFaultBreaker { settings, state: Mutex<Keys> }
  // Keys { host: State, models: HashMap<String, ModelState> }; ModelState { state: State, last_fault: Instant }
  pub fn record_host_fault(&self, key: FaultKey<'_>, run_started: Instant, now: Instant) -> Option<Duration>;
  pub fn record_completed(&self, model: &str);        // resets the host key, removes the model key
  pub fn pause_left(&self, now: Instant) -> Option<Duration>;              // the host key; also sweeps the model keys
  pub fn model_pause_left(&self, model: &str, now: Instant) -> Option<Duration>;
  #[cfg(test)] fn model_keys(&self) -> usize;

  // application/worker/run.rs
  async fn host_fault(&self, keeper: &LeaseKeeper, claim: &Claim, targets: &[InboxEvent], error: String, retry_after: Option<Duration>, key: FaultKey<'_>, run_started: Instant, usage: Option<RunUsage>) -> Step;
  async fn model_paused(&self, keeper: &LeaseKeeper, claim: &Claim, targets: &[InboxEvent], model: &str, left: Duration) -> Step;
  async fn commit(&self, keeper: &LeaseKeeper, record: RunRecord, model: &str) -> Committed;

  // observability names.rs
  /// A gauge: the number of models whose runs pause after model-scoped host faults in a row (spec
  /// D16). No label: a model name is org data. Primed at 0.
  pub const AGENT_HOST_WORKER_MODELS_PAUSED: &str = "agent_host_worker_models_paused";

  // application/worker/test_fakes.rs
  pub(crate) fn resolved_agent_on(agent: AgentId, principal: PrincipalId, model: &str) -> ResolvedAgent;
  ```
  Scope in `classify.rs`: `Rejected` 401 → `Host`; `Rejected` 403 and 404 → `Model`; `RateLimited`, `GatewayBackOff`, `Unavailable`, `Transport` → `Host`. `open_failed` passes `FaultKey::Host`. `run_claim` maps `FaultScope::Model` to `FaultKey::Model(&agent.definition.model_id)`.
  Pause check in `run_claim`: after the agent read succeeds and before the screen loop, `if let Some(left) = self.breaker.model_pause_left(&agent.definition.model_id, Instant::now()) { return self.model_paused(keeper, claim, &claim.events, &agent.definition.model_id, left).await; }`. `model_paused` builds `BackOff { error: "the model pauses after host faults in a row; the attempt is given back", retry: self.host_fault_delays(targets, Some(left)), usage: None }`, calls `keeper.host_fault`, counts `count_run("host_fault")`, logs `debug!(run, model, left_secs, "the model pauses; the events go back with no run")`, and does NOT call `record_host_fault`. A failed back-off drops the lease, as `host_fault` does.
  Logs at a pause start: `warn!(scope = "host", pause_secs, in_row, "the worker pool pauses after host faults in a row")` (the old text, with `scope`), and `warn!(scope = "model", model = %model, pause_secs, in_row, "the runs of one model pause after host faults in a row")`.
  Gauge: `new()` sets `AGENT_HOST_WORKER_MODELS_PAUSED` to 0. Each change of the set of model keys with a running pause sets it to that count.
  No escalation: model pauses never start a host pause, also when many models pause.
  Sweep (in `record_host_fault` and in the host `pause_left`): end each model pause that is over; drop each key with no running pause whose `last_fault` is `MODEL_KEY_IDLE` or more before `now`. A new key that would make the map larger than `MAX_MODEL_KEYS` first runs the sweep, then drops the key with the oldest `last_fault`.

- [ ] **Step 1: Write the failing tests.**
  - `breaker.rs` (settings `pause_after: 3`, `pause: 30 s`, `start_paused = true`):
    - `a_model_pause_leaves_the_host_and_other_models_running`: three `FaultKey::Model("a")` faults → the third gives `Some(30 s)`; `model_pause_left("a", now) == Some(30 s)`; `pause_left(now) == None`; `model_pause_left("b", now) == None`.
    - `host_faults_and_model_faults_count_apart`: two `Host` faults, then two `Model("a")` faults → every result is `None`; both reads are `None`.
    - `a_completed_run_resets_the_host_and_its_own_model_only`: three faults on `"a"` and three on `"b"`; `record_completed("a")` → `"a"` is `None`, `"b"` is `Some(30 s)`. Then two `Host` faults, `record_completed("b")`, one `Host` fault → `None`.
    - `a_model_pause_doubles_after_it_ends`: three faults on `"a"` at `t0`; `model_pause_left("a", t0 + 30 s) == None`; one fault with `run_started = now = t0 + 31 s` → `Some(60 s)`.
    - `a_fault_of_a_run_that_started_before_a_model_pause_does_not_double_it`: the pattern of `a_host_fault_of_a_run_that_started_before_the_pause_does_not_double_it`, on `Model("a")`; then `model_pause_left("a", later) == Some(29 s)`.
    - `an_idle_model_key_is_dropped`: one fault on `"a"` at `t0`; `pause_left(t0 + 1199 s)` → `model_keys() == 1`; `pause_left(t0 + 1200 s)` → `model_keys() == 0`.
    - `a_paused_model_key_is_not_dropped_as_idle`: 9 faults on `"a"` at `t0` (pause 600 s); `pause_left(t0 + 599 s)` → `model_keys() == 1`.
    - `the_model_keys_are_capped`: one fault each on `"m0"` … `"m512"` (513 names, `now` rises by 1 ms per fault) → `model_keys() == 512`. Then two more faults on `"m0"` both give `None` (its old count was dropped with its key), and two more faults on `"m512"` give `None`, then `Some(30 s)`.
    - `the_models_paused_gauge_counts_the_paused_models`: `DebuggingRecorder`; after `new()` the gauge is `Some(0.0)`; pause `"a"` and `"b"` → `2.0`; `record_completed("a")` → `1.0`; `pause_left(now + 30 s)` → `0.0`. `AGENT_HOST_WORKER_HOST_FAULT_PAUSED` stays `0.0` all through.
    - Update the six existing tests to `FaultKey::Host` and `record_completed("m")`. Their assertions stay.
  - `classify.rs`:
    - `a_401_host_fault_is_host_wide`: `Rejected { status: 401, .. }` → `RunEnd::HostFault { scope: FaultScope::Host, .. }`.
    - `a_403_and_a_404_host_fault_are_model_scoped`: statuses 403 and 404, `error_type` `permission_error`, `not_found_error` and `invalid_request_error` → `scope: FaultScope::Model`.
    - `the_link_and_limit_host_faults_are_host_wide`: `RateLimited { retry_after_ms: Some(60_000) }`, `Other(GatewayBackOff { retry_after_ms: 60_000 })`, `Unavailable`, `Transport("x")` → `scope: FaultScope::Host`.
    - Add `scope` to every existing `RunEnd::HostFault` value in the classify tests.
  - `run.rs` (the existing `rig`; the agent model is `"scripted"` from `resolved_agent`):
    - `a_paused_model_gives_its_events_back_without_a_run`: before `serve`, three `r.worker.breaker.record_host_fault(FaultKey::Model("scripted"), now, now)`. Then `serve`. Assert: `r.runner.calls() == 0`; `r.committer.host_faults().len() == 1`; every `retry` delay is `>= Duration::from_secs(30)`; the error text is `"the model pauses after host faults in a row; the attempt is given back"`; `AGENT_HOST_RUNS_TOTAL{class="host_fault"} == 1`; `r.worker.pause_left() == None`; `model_pause_left("scripted", now) == Some(30 s)` (the give-back did not double it).
    - `a_paused_model_does_not_stop_an_agent_on_another_model`: pause `"other"` as above; the runner ends `Completed`. Assert: `r.runner.calls() == 1`; the commit class is `completed`; `model_pause_left("other", now)` is still `Some(_)`.
    - `a_model_scoped_host_fault_pauses_only_its_model`: the runner ends `HostFault { scope: FaultScope::Model, .. }`; three runs on the same worker. Assert: `r.worker.pause_left() == None`; `model_pause_left("scripted", now) == Some(30 s)`; `AGENT_HOST_WORKER_HOST_FAULT_PAUSED == 0.0`; `AGENT_HOST_WORKER_MODELS_PAUSED == 1.0`.
    - `a_host_scoped_host_fault_still_pauses_the_pool`: the same with `scope: FaultScope::Host`. Assert: `r.worker.pause_left() == Some(30 s)`; `model_pause_left("scripted", now) == None`.
    - `a_completed_run_ends_the_pause_of_its_model`: pause `"scripted"`, advance the clock 30 s, the runner ends `Completed`, `serve`. Assert `r.worker.breaker.model_keys() == 0`.
    - `an_open_host_fault_counts_on_the_host_key`: extend `an_open_host_fault_ends_the_run_before_the_model` with three open faults on one worker; assert `r.worker.pause_left() == Some(30 s)`.
    - Update `a_run_claimed_before_the_pause_does_not_double_it` to `FaultKey::Host` and `scope: FaultScope::Host`, and add `scope` to every other `RunEnd::HostFault` value in `run.rs` and `pool.rs` tests.
  - `paigasus-observability`: the existing name-list tests cover the new constant once it is in both lists.
- [ ] **Step 2:** `cargo nextest run -p paigasus-agent-host -E 'test(/breaker|host_fault|paused|model_scoped|host_wide|model_key/)'`. Expected: FAIL (compile errors first: `FaultScope`, `FaultKey`, `model_pause_left`).
- [ ] **Step 3: Implement** the interfaces above. Doc comments: the module doc of `breaker.rs` names the two key kinds and D16; the doc of `serve` says that a host pause takes no claim and a model pause is checked in `run_claim`. In `RUNBOOK-agent-host.md`: add the row `| agent_host_worker_models_paused | gauge | none | The number of models whose runs pause after host faults (a gateway 403 or 404 for that model). |` under the row of `agent_host_worker_host_fault_paused`, change that row's text to "1 while the worker pool pauses after host-wide host faults, else 0.", add the cause line "- The runs of one model pause after model-scoped host faults (`agent_host_worker_models_paused` is more than 0). The log line `the runs of one model pause after host faults in a row` names the model." after line 367, and add `max(agent_host_worker_models_paused)` to the Confirm query block.
- [ ] **Step 4:** Run Step 2 again, then `cargo nextest run -p paigasus-agent-host` (the full suite, Docker on), `cargo nextest run -p paigasus-observability`, and `moon run paigasus-agent-host-rs:lint repo:observability-drift`. Expected: PASS. Mutations, one at a time, each restored:
  - In `classify.rs`, give 403 the scope `Host`: `a_403_and_a_404_host_fault_are_model_scoped` fails.
  - In `run_claim`, delete the `model_pause_left` check: `a_paused_model_gives_its_events_back_without_a_run` fails (`runner.calls() == 1`).
  - In `model_paused`, add a `record_host_fault` call: `a_paused_model_gives_its_events_back_without_a_run` fails (`Some(60 s)`).
  - In `record_host_fault`, count every key on the host state: `a_model_pause_leaves_the_host_and_other_models_running` fails.
  - In the sweep, delete the idle drop: `an_idle_model_key_is_dropped` fails.
- [ ] **Step 5: Commit** `feat(rs): pause only the model of a model-scoped host fault`.

### Task 3.7: End to end on Chat, the body, D7 and the usage limit

> Pre-flight amendment (C5, D2): add a unit test that converts every host tool schema with the OpenAI provider's strict conversion and checks the strict rules: `additionalProperties: false` on every object, every property in `required`, no keyword that strict mode refuses. In `a_chat_stream_without_usage_completes_with_no_usage`, assert exact column values, not "what `to_run_usage` gives".

**Files:**
- Test: `AH/tests/gateway_e2e_pg.rs`, `AH/tests/gateway_model_pg.rs`, `AH/src/adapters/helikon/gateway_model.rs` tests (R11a)

- [ ] **Step 1: Write the failing tests.**
  - `gateway_e2e_pg.rs`: `the_real_binary_runs_an_openai_agent_with_a_tool_call` — `FakeIam` lists `gpt-test` with `MODEL_PROVIDER_OPENAI`; the fake gateway runs with the prefix `/ai` and the config `base_url` ends in `/ai/`; replies `chat_tool_call.sse`, then `chat_text.sse`. Assert: both requests went to `/ai/v1/chat/completions`; `authorization: Bearer <key>`; body `model == "gpt-test"` (the org name, not a vendor id); no `"store": true`; `max_completion_tokens` present and `max_tokens` absent; the second request holds the tool result message; every `tools[].function.strict == true`; the run ends `completed`. The agent lists the host tools that `get_agent_options` offers, so every host tool schema passes through the strict conversion.
  - `gateway_model_pg.rs`: `an_openai_compatible_body_uses_max_tokens`; `a_chat_stream_without_usage_completes_with_no_usage` (`chat_no_usage.sse`; the run ends `completed` and the token columns hold what `classify::to_run_usage` gives for no usage; the test comment says that compaction then cannot trigger, the recorded limit of § 5.4.4); `a_thread_moves_from_anthropic_to_openai_and_back` (D7: run 1 on an Anthropic model; UpdateAgent to an OpenAI model; run 2 body on `/v1/chat/completions` holds the earlier user and assistant turns and no `cache_control` or `thinking` key; UpdateAgent back; run 3 body on `/v1/messages` holds no OpenAI-only key).
  - `gateway_model.rs`: extend `the_body_bytes_do_not_depend_on_the_key_order_of_a_map` (R11a) to an OpenAI model.
- [ ] **Step 2:** `cargo nextest run -p paigasus-agent-host --test gateway_e2e_pg --test gateway_model_pg` and the R11a test. Expected: FAIL.
- [ ] **Step 3: Implement** what the tests need in the fake gateway (prefix routing). No product change is expected; if one is needed, it is a finding for the PR body.
- [ ] **Step 4:** Run Step 2 again. Expected: PASS.
- [ ] **Step 5: Commit** `test(rs): run an openai agent end to end through the gateway`.

### Task 3.8: The boot probe hint

**Files:**
- Modify: `AH/src/adapters/helikon/gateway_model.rs:327`
- Test: `AH/src/adapters/helikon/gateway_model.rs` tests

- [ ] **Step 1: Write the failing test** `the_probe_404_says_which_agents_need_the_messages_route` (`capture_logs`): the warning is exactly `"the gateway probe failed: the route is off or missing; agents on anthropic models need [messages] enabled = true on the gateway; agents on openai and openai_compatible models use /v1/chat/completions, which is always mounted"`.
- [ ] **Step 2:** `cargo nextest run -p paigasus-agent-host -E 'test(the_probe_404_says_which_agents_need_the_messages_route)'`. Expected: FAIL.
- [ ] **Step 3: Implement** the new text. The probe still calls only `GET /v1/models`.
- [ ] **Step 4:** Run Step 2 again. Expected: PASS.
- [ ] **Step 5: Commit** `fix(rs): name the anthropic agents in the gateway probe hint`.

### Task 3.9: The docs (spec § 5.6, D6)

**Files:**
- Modify: `ts/apps/agents-console/README.md` (lines 32-33, to this text: "The models are the models in IAM of the organization of the agent host, of the providers `anthropic`, `openai` and `openai_compatible`. A model that supports only the Responses API is not offered. Another organization gets no model."), `AH/README.md` (199-200, 206, 211, 221-226, 387, 522, 625), `AH/agent-host.toml.example` (36-37), `docs/ops/RUNBOOK-agent-host.md` (379-380, 414-415), `docs/ops/RUNBOOK-model-credentials.md` (§ 4.3 at 187, § 7.3 at 300, § 12.3 at 645), `docs/superpowers/specs/2026-12-21-sma-986-byok-org-models-design.md` (Q10 row at 103 and § 5.6 at 442-447: a "Superseded by SMA-996 (`docs/superpowers/specs/2026-12-23-sma-996-agent-host-openai-adapter-design.md`)" note)

Content: agents call `anthropic` models on `/v1/messages` and `openai`/`openai_compatible` models on `/v1/chat/completions`; only `anthropic` agents need `[messages] enabled = true`; the `prompt_cache` policy has no effect on OpenAI-family models, which cache a long prefix automatically (D6). The runbook adds the five lines of spec § 5.6 (Chat only, `RESPONSES` cannot serve an agent; `CHAT_COMPLETIONS` for a vendor without Responses; `RESPONSES` for GPT-6-type models; a compatible vendor must return usage on a stream; `PutModel` keeps the stored `api_support` when the field is absent), the D14 way to stop agents on one model, the D7 tool-call id limit, and the `strict` note: the host sends `strict: true` for every tool; OpenAI applies it; for vLLM, Ollama and llama.cpp write what each vendor's own documentation says and mark it "not measured".

- [ ] **Step 1:** `moon run paigasus-agent-host-rs:test` covers `every_fault_anchor_is_a_runbook_heading` (it reads `RUNBOOK-agent-host.md`). Keep every heading it names.
- [ ] **Step 2:** Edit the files.
- [ ] **Step 3:** `cargo nextest run -p paigasus-agent-host -E 'test(every_fault_anchor_is_a_runbook_heading)'` and `moon run repo:actionlint` (check 12 if a doc names `ciReport.json`). Expected: PASS.
- [ ] **Step 4: Commit** `docs(repo): describe agents on openai-family models`.

### Task 3.10: Part 3 verification

- [ ] **Step 1:** Run the full `moon ci` target list of Task 1.10 Step 2 with `--base origin/main --include-relations`, plus the bash-4 re-runs. Expected: PASS, including `:deny`, `:osv` and `:machete` with the new dependency.
- [ ] **Step 2:** Hand off to the PR stage (base: `feature/sma-1030-console-api-support`). After each merge of PR 1, 2 and 3, check the state of SMA-996 in Linear (spec § 10).

---

## Self-review notes

- Spec coverage: § 5.1 → 1.2, 1.3; § 5.2 → 1.4–1.6, 1.8 (error table); § 5.3 → 1.7, 1.8; § 5.4.1 → 3.3, 3.5; § 5.4.2 → 3.4, 3.7; § 5.4.3 → 1.9, 3.6, 3.6a (D16); § 5.4.4 → 3.7 (usage, strict), 3.8 (probe), 3.2/3.4 (dependency); § 5.5 → 2.2–2.5; § 5.6 → 3.9; § 6 → H.2–H.5; § 9 tests are named in the owning tasks; § 10 → the branch tasks.
- Decisions this plan makes within spec § 12: field numbers 12/6/11/9; error number 939 (shared range, beside `model-provider-unsupported`); the port `ModelAdmission` with `CatalogVerdict`; the gateway error bodies reach the agent host as fixtures pinned to the renderer (Task 1.9), not as a dev-dependency on the gateway crate; the agent host takes `paigasus-iam-core` as a normal dependency for the one rule (it already links `cedar-policy` through gateway-core, so the binary gains little).
