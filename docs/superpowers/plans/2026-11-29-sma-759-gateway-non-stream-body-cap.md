# SMA-759 Non-stream upstream body cap Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The gateway stops a non-stream upstream read when the body passes the cap of its route, answers with a defined 502, and charges the same with interception on and off.

**Architecture:** One capped-read helper in `src/adapters/upstream.rs` replaces `response.bytes()` in both upstream clients. `send` takes a `Read` mode instead of `stream: bool`. Each `Endpoint` names its cap from `AppState`, so the cap is the same in both interception modes. The pipeline maps the new `UpstreamError::BodyTooLarge` to an answer per mode, a byte-based charge, the upstream status in the metric, and one warn line.

**Tech Stack:** Rust 1.95 (edition 2024), axum, reqwest 0.13 (`stream` feature), tokio, cargo-nextest, buf (protobuf codegen), TypeScript (one table entry).

**Spec:** `docs/superpowers/specs/2026-11-29-sma-759-gateway-non-stream-body-cap-design.md` (approved). Read it first. Section numbers below (§ 4.3 and so on) refer to it.

## Global Constraints

- Every new source file opens with `// SPDX-License-Identifier: Apache-2.0`.
- Conventional commits with a workspace scope: `feat(contracts): …`, `feat(rs): …`, `docs(rs): …`. End each commit message with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Do not use `--no-verify`. Do not `--amend` and do not `reset` a commit.
- Rust commands run from `rs/` with the proto shims on `PATH`: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"` on its own line, then the command. Run git on a line of its own.
- The workspace denies warnings. Dead code is a hard error, so no task adds an item that nothing uses yet.
- New wire code: `upstream-response-too-large`, proto `ERROR_REASON_UPSTREAM_RESPONSE_TOO_LARGE = 319`.
- New config key: top-level `max_response_bytes`, default `33_554_432`, env `GATEWAY_MAX_RESPONSE_BYTES`, minimum 1.
- The cap is inclusive: a body of exactly the cap is accepted.
- Caps per route (both interception modes): chat = `AppState.max_response_bytes`; responses = `state.responses.max_held_bytes`; messages and the Anthropic passthrough = `state.messages.max_held_bytes`.
- Never size a buffer from `Content-Length`. Never log body bytes.
- Do not install host software. Do not edit `.github/CODEOWNERS`.

## Review Focus

1. A body that arrives in one chunk larger than the cap (a single 64 KiB chunk against a 1 000-byte cap): the loop must refuse it before the copy, and `read` must be 0. Pinned in Task 3 (`one_large_chunk_is_refused_before_the_copy`).
2. A 2xx with `Content-Length` exactly equal to the cap: accepted, not refused by the pre-check (`>` not `>=`). Pinned in Task 3 (`a_content_length_equal_to_the_cap_is_read`).
3. An empty 2xx body (`Content-Length: 0`): it reads as before and is not an error. Pinned in Task 3 (`an_empty_body_is_read`).
4. A cap hit on `/v1/messages` must render the Anthropic envelope (`{"type":"error","error":{…}}`), not the OpenAI one, and keep `request-id`. Pinned in Task 5 (`messages_over_the_cap_uses_the_anthropic_shape`).
5. A route whose settings are absent (`state.messages == None` on the passthrough): 500 `internal`, never an uncapped read. Pinned in Task 5 (`a_passthrough_without_messages_settings_is_internal`).

---

### Task 1: The contract code

**Files:**
- Modify: `contracts/proto/paigasus/common/v1/error.proto` (after `ERROR_REASON_TOOL_RESULT_UNREPLACEABLE = 318;`)
- Modify: `rs/crates/libs/paigasus-proto/src/error.rs` (`EXPECTED_REASONS`, and the count at line 287)
- Modify: `ts/packages/paigasus-sdk/src/errors/presentation.ts` (`PRESENTATION`)
- Regenerated: the files that `moon run contracts:generate` writes (Rust, Python, TypeScript bindings)

**Interfaces:**
- Produces: the canonical code `upstream-response-too-large`. Task 2 relies on it for `every_gateway_code_is_declared_in_the_canonical_registry`.

- [ ] **Step 1: Write the failing test.** In `paigasus-proto/src/error.rs`, add `"upstream-response-too-large"` to `EXPECTED_REASONS` next to the other gateway codes, and change the count assertion to `assert_eq!(actual.len(), 103, "the registry should hold 103 reasons");`.
- [ ] **Step 2: Run it and see it fail.** `cd rs && cargo nextest run --locked -p paigasus-proto` → FAIL (102 reasons, missing code).
- [ ] **Step 3: Add the proto value.** After value 318, add:
  ```proto
  // "upstream-response-too-large" — a non-stream upstream answer passed the cap of its route (max_response_bytes, responses.max_held_bytes or messages.max_held_bytes), so the gateway stopped the read (502, OpenAI type "api_error", not retryable, SMA-759).
  ERROR_REASON_UPSTREAM_RESPONSE_TOO_LARGE = 319;
  ```
  Then `buf format -w` in `contracts/`, and `moon run contracts:generate`. If generate fails with a BSR rate limit, check that `error_details_pb.ts` still exists, restore it with git if not, and run it again.
- [ ] **Step 4: Add the TS entry.** In `PRESENTATION`, add `'upstream-response-too-large': 'from-transport'`, beside `upstream-unavailable`.
- [ ] **Step 5: Run the checks.** `cargo nextest run --locked -p paigasus-proto` → PASS. `moon run contracts:fmt contracts:lint paigasus-sdk:typecheck` → PASS (use the real project id of `ts/packages/paigasus-sdk` from its `moon.yml`). `git status` shows only the proto, the generated files, `error.rs` and `presentation.ts`.
- [ ] **Step 6: Commit.** `feat(contracts): add the upstream-response-too-large reason (SMA-759)`.

### Task 2: The gateway error variant

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/http/error.rs`
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/http/anthropic_error.rs`

**Interfaces:**
- Consumes: Task 1's code.
- Produces: `GatewayError::UpstreamResponseTooLarge` (unit variant). It renders as 502, type `api_error`, code `upstream-response-too-large`, `Retryable::No`, and sends `x-should-retry: false` on both envelopes.

- [ ] **Step 1: Write the failing tests** in the existing `#[cfg(test)]` modules:
  - `error.rs`: `upstream_response_too_large_is_a_502_that_says_do_not_retry`: `into_response()` has status 502, body `error.code == "upstream-response-too-large"`, `error.type == "api_error"`, header `x-should-retry == "false"`, and `paigasus-retryable` equal to the value that `Retryable::No` renders.
  - Change `only_the_two_refusals_carry_x_should_retry` on purpose: the `matches!` becomes `RateLimited { .. } | BudgetExhausted { .. } | UpstreamResponseTooLarge`, and rename it `only_the_refusals_and_the_too_large_502_carry_x_should_retry`.
  - `retryability_matches_the_documented_table`: list `UpstreamResponseTooLarge => Retryable::No` by name.
  - `anthropic_error.rs`: add the variant to `the_malformed_502_says_do_not_retry` (header `x-should-retry: false`, Anthropic `error.type` as for the other 502s).
- [ ] **Step 2: Run them and see them fail.** `cargo nextest run --locked -p paigasus-gateway --lib error` → compile error (no variant).
- [ ] **Step 3: Implement.** Add the variant with a doc comment that cites SMA-759. Add its `parts` arm (502, `api_error`, code, message "The upstream response is too large."). Add it to the `Retryable::No` group. In `IntoResponse`, insert `x-should-retry: false` for this variant only (the OpenAI envelope sends it for no other 502). In `anthropic_error.rs`, add it to the `render` match and to the `rerender` arm that holds `ToolInterceptionMalformedResponse | UpstreamRedirected`.
- [ ] **Step 4: Run the tests.** `cargo nextest run --locked -p paigasus-gateway --lib` → PASS, including `every_gateway_code_is_declared_in_the_canonical_registry`.
- [ ] **Step 5: Commit.** `feat(rs): add the upstream-response-too-large gateway error (SMA-759)`.

### Task 3: The capped read and the clients

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/upstream.rs` (`Read`, `UpstreamError::BodyTooLarge`, `read_capped`, unit tests)
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/openai/client.rs`
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/anthropic/client.rs`
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/http/error.rs` (`From<UpstreamError>`)
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/http/pipeline.rs`, `src/adapters/http/anthropic_passthrough.rs` (call sites only, see Step 5)
- Modify: `rs/crates/services/paigasus-gateway/src/config.rs`, `src/main.rs`, `src/adapters/http/mod.rs` (the key and the `AppState` field)
- Modify: every `AppState { .. }` literal: `src/main.rs` (1), `src/adapters/http/mod.rs` (3), and in `tests/`: `messages_proxy.rs` (1), `tool_policy.rs` (2), `decision_log_e2e.rs` (1), `service_info.rs` (1), `responses_proxy.rs` (1), `tool_history.rs` (2), `chat_proxy.rs` (2), `anthropic_passthrough.rs` (1), `endpoint_logs.rs` (1), `messages_interception.rs` (1), `metrics.rs` (5), `support/limits.rs` (1)
- Modify: the `send`/`chat_completion` calls in `tests/openai_egress.rs` (5) and `tests/anthropic_egress.rs` (11)

**Interfaces:**
- Consumes: `GatewayError::UpstreamResponseTooLarge` (Task 2).
- Produces:
  ```rust
  // upstream.rs
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum Read { Stream, Full { max_bytes: usize } }

  // new variant of UpstreamError
  BodyTooLarge { provider: Provider, status: StatusCode, head: ResponseHead, read: usize, limit: usize }

  pub(crate) async fn read_capped<S>(provider: Provider, status: StatusCode, head: ResponseHead,
      content_length: Option<u64>, chunks: S, max_bytes: usize) -> Result<Bytes, UpstreamError>
  where S: Stream<Item = Result<Bytes, reqwest::Error>> + Unpin;

  // clients
  OpenAiClient::send(&self, route: UpstreamRoute, body: Bytes, read: Read) -> Result<UpstreamResponse, UpstreamError>
  OpenAiClient::chat_completion(&self, body: Bytes, read: Read) -> Result<UpstreamResponse, UpstreamError>
  AnthropicClient::send(&self, route: AnthropicRoute, method: Method, body: Bytes, read: Read, fwd: &Forward) -> Result<UpstreamResponse, UpstreamError>

  // state and config
  GatewayConfig.max_response_bytes: usize   // default 33_554_432, validate >= 1
  AppState.max_response_bytes: usize
  ```
  Task 5 relies on all of these names. `UpstreamResponse::Full` and `::Stream` do not change.

- [ ] **Step 1: Write the failing unit tests for `read_capped`** in `upstream.rs`. Drive it with `futures::stream::iter` over `Ok(Bytes)` items, wrapped so that each pull increments an `Arc<AtomicUsize>`. Cap `1_000` unless named:
  - `a_body_of_exactly_the_cap_is_read`: chunks 10 × 100 → `Ok`, `len == 1000`.
  - `one_byte_over_the_cap_is_refused`: 10 × 100 then 1 × 1 → `Err(BodyTooLarge { read: 1000, limit: 1000, status, .. })`, the given status carried.
  - `no_chunk_is_pulled_after_the_one_that_passes_the_cap`: 20 × 100 → `Err`, pull counter `== 11`.
  - `one_large_chunk_is_refused_before_the_copy`: one chunk of 65_536 → `Err(BodyTooLarge { read: 0, .. })`.
  - `the_capacity_never_passes_the_cap`: cap `1_000`, chunks 7 × 130 + 1 × 90 → `Ok`, and the `Vec` capacity before `Bytes::from` is `<= 1000` (assert through a small internal function that returns the `Vec`, or assert `len` and expose capacity in a `#[cfg(test)]` helper).
  - `a_content_length_over_the_cap_reads_nothing`: `content_length = Some(1001)` → `Err(BodyTooLarge { read: 0, limit: 1000, .. })`, pull counter `== 0`.
  - `a_content_length_equal_to_the_cap_is_read`: `Some(1000)` and 10 × 100 → `Ok`.
  - `an_empty_body_is_read`: `Some(0)`, no chunks → `Ok`, empty.
  - `the_body_too_large_text_has_no_body_bytes`: the `Display` of `BodyTooLarge` names provider, status and limit, and contains no chunk content.
- [ ] **Step 2: Run them and see them fail.** `cargo nextest run --locked -p paigasus-gateway --lib upstream` → compile error.
- [ ] **Step 3: Implement `Read`, `BodyTooLarge` and `read_capped`.** The loop: pre-check `content_length > max_bytes as u64`; then for each chunk, `if buf.len() + chunk.len() > max_bytes` return `BodyTooLarge { read: buf.len(), .. }`; else `buf.reserve_exact(chunk.len())` (so capacity tracks length and never passes the cap) and extend. A chunk error maps through `classify(provider, e)`. Return `Bytes::from(buf)`. Add `BodyTooLarge` to `From<UpstreamError> for GatewayError` → `GatewayError::UpstreamResponseTooLarge`. Add `BodyTooLarge` by name to `openai_error_maps_timeout_to_504_and_the_rest_to_502` (`error.rs`) and to `the_openai_error_texts_are_byte_unchanged` (`upstream.rs`, a new expected line).
- [ ] **Step 4: Run the unit tests.** `cargo nextest run --locked -p paigasus-gateway --lib upstream error` → PASS.
- [ ] **Step 5: Wire the clients, the key and the call sites.**
  - Both clients: `stream: bool` becomes `read: Read`. `Read::Stream` keeps the stream branch as it is. `Read::Full { max_bytes }` calls `read_capped(provider, status, head, response.content_length(), response.bytes_stream(), max_bytes)`. OpenAI's head stays `ResponseHead::default()` as today. `Accept` and the timeout follow `matches!(read, Read::Stream)`.
  - `config.rs`: add `max_response_bytes` beside `max_request_bytes`, default `33_554_432`, doc comment: "The cap on one non-stream chat upstream answer, with tool interception on or off (SMA-759). Over it the gateway stops the read and answers 502 `upstream-response-too-large`." Validate `>= 1` the way `max_request_bytes` is validated. Add a config test that the default is `33_554_432` and that `GATEWAY_MAX_RESPONSE_BYTES=5` sets it.
  - `AppState.max_response_bytes` with the same doc comment; `main.rs` sets it from the config. Add `max_response_bytes: 33_554_432` (or a test-local constant) to every literal listed under **Files**.
  - `pipeline.rs`: add the `Endpoint` field `max_body_bytes: fn(&AppState) -> Option<usize>`, and pass `Read::Full { max_bytes: cap }` with `cap` from it. Its three values are (chat `|s| Some(s.max_response_bytes)`, responses `|s| s.responses.as_ref().map(|r| r.max_held_bytes)`, messages `|s| s.messages.as_ref().map(|m| m.max_held_bytes)`). A `None` returns `GatewayError::Internal` before the limits admission. Stream requests pass `Read::Stream`.
  - `anthropic_passthrough.rs`: `Read::Full { max_bytes }` from `state.messages`; `None` → `GatewayError::Internal` before the limits admission.
  - The egress tests: replace `false` with `Read::Full { max_bytes: usize::MAX }` and `true` with `Read::Stream`. Behaviour is unchanged there.
- [ ] **Step 6: Write the client tests (T1b)** in each client's test module: `a_content_length_over_the_cap_is_refused_before_any_body` — a raw `tokio::net::TcpListener` that answers `HTTP/1.1 200 OK\r\nContent-Length: 2001\r\nContent-Type: application/json\r\n\r\n` and then keeps the socket open with no body. Call `send(…, Read::Full { max_bytes: 2000 }, …)` inside `tokio::time::timeout(Duration::from_secs(2), …)`; expect `Ok(Err(BodyTooLarge { status: 200, read: 0, limit: 2000, .. }))`. Also `a_chunked_body_over_the_cap_is_refused`: an axum mock with a chunked 2xx body of 3 × 1000 bytes and cap 2000 → `BodyTooLarge { read: 2000, .. }`.
- [ ] **Step 7: Run the crate.** `cargo nextest run --locked -p paigasus-gateway` → PASS (the gateway Docker suites need Docker; if Docker is not reachable, say so and do not set `PAIGASUS_SKIP_DOCKER`). `cargo clippy --locked -p paigasus-gateway --all-targets -- -D warnings` → no warnings. `cargo fmt --check` → clean.
- [ ] **Step 8: Commit.** `feat(rs): read the non-stream upstream body with a cap (SMA-759)`.

  At this point an over-cap answer already returns 502 `upstream-response-too-large` through the generic `Err` arm, with the generic charge. Task 5 sets the final semantics.

### Task 4: Test support for large and endless bodies

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/tests/support/mod.rs`
- Test: the new mock is used in Task 5; this task adds one self-test in `tests/chat_proxy.rs`.

**Interfaces:**
- Produces:
  ```rust
  MockOpenAi::spawn_chunked(status: StatusCode, chunk: Bytes, count: Option<usize>) -> MockOpenAi
  // chunked transfer, no Content-Length; count None = endless
  MockOpenAi::bytes_written(&self) -> usize   // body bytes the mock wrote so far
  ```

- [ ] **Step 1: Write the self-test** `the_chunked_mock_sends_count_chunks_without_a_length` in `tests/chat_proxy.rs`: spawn with `count: Some(3)` and a 100-byte chunk; a plain `reqwest` GET to `base_url` gets no `content-length` header and a 300-byte body; `bytes_written() == 300`.
- [ ] **Step 2: Run it and see it fail.** `cargo nextest run --locked -p paigasus-gateway --test chat_proxy chunked` → compile error.
- [ ] **Step 3: Implement** the mock with `axum::body::Body::from_stream` over a counting stream (`futures::stream::repeat` then `take` when `count` is `Some`). It answers every path, like the other `MockOpenAi` modes, so it works as the Anthropic upstream too.
- [ ] **Step 4: Run it.** PASS.
- [ ] **Step 5: Commit.** `test(rs): add a chunked upstream mock for body-cap tests (SMA-759)`.

### Task 5: The pipeline semantics

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/http/pipeline.rs`
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/http/anthropic_passthrough.rs`
- Modify: `rs/crates/services/paigasus-gateway/src/adapters/http/interception.rs` (only if a helper for the per-mode decision fits there)
- Create: `rs/crates/services/paigasus-gateway/tests/non_stream_body_cap.rs`

**Interfaces:**
- Consumes: Task 3 (`Read`, `BodyTooLarge`, `Endpoint.max_body_bytes`, `AppState.max_response_bytes`), Task 4 (`spawn_chunked`, `bytes_written`), Task 2 (`UpstreamResponseTooLarge`).
- Produces: the `Endpoint` field `cap_key: &'static str` (`"max_response_bytes"`, `"responses.max_held_bytes"`, `"messages.max_held_bytes"`), used in the warn line.

Behaviour of a dedicated `Err(UpstreamError::BodyTooLarge { status, head, read, limit, .. })` arm, placed before the generic `Err` arm:

| | 2xx | non-2xx |
|---|---|---|
| Answer, interception off | `UpstreamResponseTooLarge` | `UpstreamResponseTooLarge` |
| Answer, on + `block` | `ToolInterceptionMalformedResponse` | `UpstreamResponseTooLarge` |
| Answer, on + `allow` | `UpstreamResponseTooLarge` | `UpstreamResponseTooLarge` |
| `Metric::OnFailure("malformed")` | on only (both modes) | never |
| Guard | `set_completion_estimate(bytes_to_tokens(if read == 0 { limit } else { read }))` | `mark_no_charge()` |
| `record_upstream_call` | upstream `status` | upstream `status` |
| Headers | upstream `request-id` only (`apply_request_id`), `x-should-retry: false`, `paigasus-retryable: false`, request report | same |

Plus one `tracing::warn!(endpoint, status = status.as_u16(), limit, config_key = endpoint.cap_key, "the upstream answer passed the body cap")`. Update the doc comment of `record_upstream_call` to say that a cap hit records the upstream status. The `on_failure` mode is `limits.on_failure` of the `interception` tuple. A non-2xx chunk read error keeps today's charge (the request estimate); the spec § 6 allows this, and the PR body must say so.

Passthrough: the same arm, with no interception, `mark_no_charge()` in all cases, the warn line with `config_key = "messages.max_held_bytes"`.

- [ ] **Step 1: Write the failing integration tests** in `tests/non_stream_body_cap.rs` (SPDX header, `mod support;`). Build apps with the existing helpers (`app_with_interception`, `ti_with`, and the responses and messages app builders used in `tests/responses_proxy.rs` and `tests/messages_proxy.rs`), setting the caps through `AppState`: chat `1_000`, responses `2_000`, messages `3_000`. Use `spawn_chunked` with 100-byte chunks of valid-looking JSON bytes.
  - `each_route_uses_its_own_cap` (T3): chat with 1 500 bytes → 502 `upstream-response-too-large`; responses with 1 500 → 200; responses with 2 500 → 502; messages with 2 500 → 200; messages with 3 500 → 502. (Use a body that is complete valid JSON for the 200 cases: `spawn_json` with a padded body of the stated size.)
  - `the_answer_follows_the_interception_mode` (T3), chat 2xx over the cap: off → `upstream-response-too-large`; on `block` → `tool-interception-malformed-response`; on `allow` → `upstream-response-too-large`; a 500 upstream over the cap, on `block` → `upstream-response-too-large`.
  - `messages_over_the_cap_uses_the_anthropic_shape` (Review Focus 4): use `spawn_json_with_headers` with a `request-id` header and a 3 500-byte body (the pre-check path). Expect the body `{"type":"error","error":{"type":"api_error",…}}`, `x-should-retry: false`, and the mock's `request-id` header is in the answer.
  - `the_passthrough_is_capped` and `a_passthrough_without_messages_settings_is_internal` (Review Focus 5): `count_tokens` over the cap → 502 `upstream-response-too-large`; with `messages: None` → 500 `internal` and the mock got 0 requests.
  - `an_endless_body_stops_at_the_cap` (T2): chat, `spawn_chunked(200, 100 bytes, None)`, the whole request inside `tokio::time::timeout(Duration::from_secs(5), …)` → `Ok`, status 502 (not 504). HTTP/1 only.
  - `an_over_cap_body_charges_the_same_in_both_modes` (T4), modelled on `a_blocked_body_charges_like_the_upstream` in `tests/tool_interception.rs`: for `ti` in `[None, Some(block)]`, a chunked 2xx over the cap charges `C_on == C_off`, and `C_off` equals the charge of the same request on an upstream timeout plus `250` (`bytes_to_tokens(1_000)`). The same with `spawn_json` (the pre-check path, `read == 0`) gives the same charge. A 500 over the cap charges `0` in both modes.
  - `a_cap_hit_records_the_upstream_status` (T6): with the metrics recorder of `tests/metrics.rs`, a 2xx cap hit increments `gateway_upstream_requests_total` with the 2xx `status_class`, not 5xx.
  - `a_cap_hit_logs_the_config_key` : with `paigasus_logging::test_support::capture_logs_at(WARN)`, one line holds `config_key=max_response_bytes` and `limit=1000`, and no body bytes.
- [ ] **Step 2: Run them and see them fail.** `cargo nextest run --locked -p paigasus-gateway --test non_stream_body_cap` → the mode, billing, metric and log tests FAIL; `each_route_uses_its_own_cap` and the endless test may already pass after Task 3.
- [ ] **Step 3: Implement** the arm in `pipeline.rs` and in `anthropic_passthrough.rs` per the table above, and add `cap_key` to the three `Endpoint` values.
- [ ] **Step 4: Run them.** `cargo nextest run --locked -p paigasus-gateway` → PASS. Clippy and fmt as in Task 3.
- [ ] **Step 5: Commit.** `feat(rs): answer, charge and record a non-stream body over the cap (SMA-759)`.

### Task 6: Operator docs

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/CHANGELOG.md` (`[Unreleased]`)
- Modify: `rs/crates/services/paigasus-gateway/gateway.toml.example` (the top-level keys; `[tool_interception]` line 172; `[responses]` line 188; `[messages]` around line 223)
- Modify: `rs/crates/services/paigasus-gateway/src/config.rs` and `src/adapters/http/mod.rs` (the `max_held_bytes` doc comments of the three tables and settings structs)
- Modify: `docs/ops/RUNBOOK-anthropic-messages.md` (the `max_held_bytes` row, line 38)

- [ ] **Step 1: CHANGELOG.** Under `### Changed`: the three deployment classes of spec § 7, word for word in meaning (chat over 32 MiB 200 → 502; responses and messages over `max_held_bytes` 200 → 502; `on_failure = "allow"` over the cap 200 → 502), the 2xx byte-based charge, and the rollback of § 7. Under `### Added`: `max_response_bytes` and the code `upstream-response-too-large` (not retryable, `x-should-retry: false`).
- [ ] **Step 2: Comments.** `gateway.toml.example`: add `# max_response_bytes = 33554432   # env GATEWAY_MAX_RESPONSE_BYTES; one non-stream chat answer; over it is a 502 "upstream-response-too-large"` beside `max_request_bytes`. The `[tool_interception]` `max_held_bytes` comment: it caps the body that interception checks, and `max_response_bytes` caps the read. The `[responses]` and `[messages]` comments: the key caps the non-stream upstream read with interception on or off. The same meaning in the Rust doc comments and in the runbook row.
- [ ] **Step 3: Check.** `cargo nextest run --locked -p paigasus-gateway --lib config` → PASS (the example file is parsed by a config test, if one exists). `git diff --stat` shows only doc and comment changes.
- [ ] **Step 4: Commit.** `docs(rs): document the non-stream body cap (SMA-759)`.

### Task 7: The full gate graph

- [ ] **Step 1:** From the repo root, run the `moon ci` command between the `ci-targets` markers of the root `CLAUDE.md`, with `--base origin/main --include-relations`. Read the bash-version notes in the root `CLAUDE.md` for the gates that need a different bash; re-run those gates directly and record their result.
- [ ] **Step 2:** Every gate is green, or each red is shown to be a host artifact named in `CLAUDE.md` and passes when re-run the right way. Report each with its evidence. No commit unless a gate needs a fix; a fix gets its own commit with the scope of its workspace.
