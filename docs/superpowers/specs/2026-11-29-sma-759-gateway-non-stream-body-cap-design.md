# SMA-759: cap the non-stream upstream body while it is read

Linear: SMA-759 (parent SMA-747, related SMA-749). Status: revised after the spec challenge,
waiting for approval.

## 1. Intent

On the non-stream path, the gateway reads the full upstream body into memory before it checks
the size. `OpenAiClient::send` and `AnthropicClient::send` both call `response.bytes().await`.
With interception on, `parse_body` then rejects a body over `max_held_bytes`, but the full body is
already in memory. A large or hostile upstream body therefore costs memory up to its full size.

The goal: the gateway stops the read when the body passes a fixed cap. The read buffer of one
non-stream answer is then bounded. The charge must be the same with interception on and with
interception off (the SMA-749 D24 billing parity).

## 2. Goals, non-goals, anti-goals

Goals:

- G1. Every non-stream upstream read stops when the body passes the cap of its route.
- G2. Over the cap, with interception on and `on_failure = block`, a 2xx answer gets the 502
  `tool-interception-malformed-response`, as today.
- G3. With interception off, the cap and the error are defined here (§ 3, § 4.3).
- G4. The charge of an over-cap answer is the same with interception on and off.
- G5. Tests show that the read stops at the cap, that each route uses its own cap, that the
  right error comes back, and that both modes charge the same.

Non-goals:

- The stream path. It already has `max_record_bytes` and `max_held_bytes`.
- A limit on concurrent answers. `N` answers can still hold `N` read buffers.

Anti-goals:

- A cap that is different with interception on and off. Then a body between the two caps is
  charged differently, and G4 fails.
- An allocation sized from the upstream `Content-Length`. An upstream controls that header.
- A cap hit that looks like a provider outage in the metrics.

## 3. Decisions taken with Sven

- D1. The cap source. Each route uses one cap, with interception on and off. The cap is read
  from `AppState` in both modes, never from `ti.limits`. So parity is part of the structure.

  | Route | Cap | Default |
  |---|---|---|
  | `POST /v1/chat/completions` | new top-level `max_response_bytes` | 33_554_432 |
  | `POST /v1/responses` | `[responses].max_held_bytes` | 33_554_432 |
  | `POST /v1/messages` | `[messages].max_held_bytes` | 33_554_432 |
  | Anthropic passthrough (`count_tokens`, `models`) | `[messages].max_held_bytes` | 33_554_432 |

  History: Sven first chose to reuse `[tool_interception].max_held_bytes` (option A). The text
  then said that its default is 32 MiB. The real default is 4 MiB (`Limits::defaults()`). With
  the correct number, Sven chose the new key (option B).
  For chat with interception on, `parse_body` still rejects a body over
  `[tool_interception].max_held_bytes` (4 MiB). This keeps G4. A body between 4 MiB and 32 MiB
  is read in full in both modes, and the guard charges its usage in both modes. Interception on
  then refuses it with the 502 malformed, as today. A body over 32 MiB stops at the read in both
  modes. Consequence: with interception on, the chat read buffer is bounded by 32 MiB, not 4 MiB.

  The new key: `max_response_bytes` in `GatewayConfig`, beside `max_request_bytes`. Env
  `GATEWAY_MAX_RESPONSE_BYTES`. It must be at least 1. It becomes `AppState.max_response_bytes`.

- D2. The approach (approach 1): a cap on `send`. See § 4.1.

  Approaches considered:

  1. A cap on `send` (picked). The change stays in the clients, one helper, one error variant and
     the pipeline arms. The passthrough uses the same argument.
  2. Return a stream for non-stream calls and collect it in the pipeline. Rejected: the
     passthrough then needs its own loop, and `UpstreamResponse::Full` loses its meaning.
  3. `http_body_util::Limited`. Rejected: a new direct dependency for a short loop, and a boxed
     error that must be downcast.

- D3. The wire error. A new code `upstream-response-too-large` in `common/v1/error.proto`
  (`ERROR_REASON_UPSTREAM_RESPONSE_TOO_LARGE = 319`). See § 4.6 for the contract change.

- D4. The charge of a 2xx over the cap: a completion estimate from the bytes read, with the
  existing `bytes_to_tokens` (D14). See § 4.4.

- D5. The metric: `gateway_upstream_requests_total` records the upstream's own status for a cap
  hit, not the mapped 502. One warn log line names the cap. See § 4.5.

## 4. Design

### 4.1 The read

- `send` takes a read mode instead of `stream: bool`: an enum
  `Read::Stream | Read::Full { max_bytes: usize }` (author's call). Then no caller can pass a cap
  that has no effect. `OpenAiClient::chat_completion` takes the same enum.
- One shared helper in `src/adapters/upstream.rs` does the capped read. It takes a chunk stream
  (`response.bytes_stream()`; the `stream` feature is already on) and the cap. Both clients call
  it. So the unit tests can count each chunk pull (T1).
- Before the loop: if `response.content_length()` is `Some(n)` and `n > max_bytes`, return
  `BodyTooLarge` at once and read nothing. If it is `None`, skip this check.
- In the loop: if `buf.len() + chunk.len() > max_bytes`, return `BodyTooLarge`. The check comes
  before the copy, so `buf.len()` never passes the cap. The loop pulls no chunk after the chunk
  that passes the cap.
- The cap is inclusive: a body of exactly `max_bytes` bytes is accepted. This agrees with
  `parse_body` (`body.len() > max_bytes`).
- The capacity is bounded too: `buf` reserves at most `max_bytes - buf.len()` more bytes for each
  chunk, so the capacity never passes the cap. `buf` starts empty and is never pre-sized from
  `Content-Length`.
- A chunk read error maps through `classify` (`Timeout` or `Transport`), as `bytes()` errors do
  now. The non-stream timeout still bounds the whole read.
- Returning drops the response, which cancels the upstream request. On HTTP/1 that closes the
  connection. On HTTP/2 it resets the stream. T2 tests HTTP/1 only.
- The cap counts the bytes that the chunk stream yields. Today these are wire bytes, because the
  workspace enables no reqwest decompression feature. If a decompression feature is enabled
  later, the cap still bounds memory, but `content_length()` is then `None` and the pre-check is
  skipped.

### 4.2 The error variant

`UpstreamError::BodyTooLarge { provider, status, head, read, limit }`.

- `status`: the upstream status. It is known before the read, and the billing and the metric
  depend on it.
- `head`: the `ResponseHead`, so that the 502 keeps the upstream `request-id` (D8) and the
  operator can give it to the provider.
- `read`: the bytes read before the stop (for the byte estimate, § 4.4). It is 0 after the
  `Content-Length` pre-check. In that case the byte estimate uses `limit`, because the upstream
  declared a body over the cap.
- `limit`: the cap.
- Its `Display` text has no body content.
- The hand-written tests that list each `UpstreamError` variant get `BodyTooLarge` by name:
  `openai_error_maps_timeout_to_504_and_the_rest_to_502` (`error.rs`) and
  `the_openai_error_texts_are_byte_unchanged` (`upstream.rs`).

### 4.3 The HTTP answer

New `GatewayError::UpstreamResponseTooLarge`: 502, type `api_error`, code
`upstream-response-too-large`, `Retryable::No`.

| Case | Answer |
|---|---|
| Interception off, any status | 502 `upstream-response-too-large` |
| Interception on, `block`, 2xx | 502 `tool-interception-malformed-response` (G2) |
| Interception on, `allow`, 2xx | 502 `upstream-response-too-large` |
| Interception on, any mode, non-2xx | 502 `upstream-response-too-large` |
| Anthropic passthrough | 502 `upstream-response-too-large` |

- Why `allow` gets the too-large error: `allow` forwards the original body on a failure. The
  gateway stopped the read, so it has no body to forward. It does not claim that interception
  refused the body. This changes today's behaviour for a 2xx over the cap (§ 7).
- With interception on and a 2xx, the gateway records `Metric::OnFailure("malformed")` in both
  `block` and `allow`, as a `parse_body` failure does today.
- The answer keeps only the upstream `request-id` from `head` (`head.apply_request_id`). It does
  not copy `retry-after` or `x-should-retry`. The cap-hit arm sets `x-should-retry: false` on every
  answer, also on the `tool-interception-malformed-response` answer, which sends no such header
  itself.
- The request report header (`paigasus-tool-decisions`) is added, as on the other error arms.
- No retry. Both envelopes send `x-should-retry: false`. Reason: an SDK retries a 5xx two times
  when this header is not `false`. Each retry makes the upstream generate a full answer again,
  and the operator pays for each one. The OpenAI envelope (`IntoResponse` in `error.rs`) sends
  the header for this variant. The test `only_the_two_refusals_carry_x_should_retry` changes on
  purpose to allow it. The Anthropic envelope adds the variant to the `rerender` arm in
  `anthropic_error.rs` that holds `ToolInterceptionMalformedResponse`. That match ends in
  `_ => {}`, so the compiler does not force this. The test `the_malformed_502_says_do_not_retry`
  gets the variant. `ToolInterceptionMalformedResponse` on the OpenAI envelope does not change.
- The passthrough: if `state.messages` is `None`, it returns `GatewayError::Internal`, as it does
  for a missing client. It never falls back to "no cap".

### 4.4 Billing

- 2xx over the cap (D4): the guard gets `set_completion_estimate(bytes_to_tokens(n))`, where `n`
  is `read`, or `limit` after the pre-check. The upstream did the work, and the usage is at the
  end of the body, which the gateway did not read. The estimate can overcharge, because JSON and
  logprobs bytes are not output tokens. This stops a caller who makes very large answers from
  avoiding the budget. The charge is the same with interception on and off (G4).
- Non-2xx over the cap: no charge. The `matches!` in the pipeline `Err` arm (now
  `Connect | Redirect`) gets `BodyTooLarge` with a non-2xx status.
- Non-2xx with a chunk read error: no charge (author's call). Today `bytes()` fails as
  `Transport`, and that keeps the request estimate. Now the status is known before the read, so
  the gateway knows that the upstream refused. The helper therefore returns the status with the
  read error, and the pipeline marks no charge for a non-2xx. If this makes the helper too
  complex, the builder can keep today's charge and say so in the PR.
- The passthrough charges nothing, as today.
- A body at or under the cap: no change. The guard reads the original body before interception
  (D24).

### 4.5 Observability

- `gateway_upstream_requests_total` records the upstream status of a `BodyTooLarge` (D5), with
  the same `endpoint` label. So the `GatewayUpstreamErrors` alert does not count a cap hit as a
  provider error. Update the doc comment of `record_upstream_call`.
- One `tracing::warn!` line for each cap hit: `endpoint`, the upstream `status`, `limit`, and the
  config key name (`max_response_bytes`, `responses.max_held_bytes` or
  `messages.max_held_bytes`). No body bytes.

### 4.6 The contract change (D3)

- `contracts/.../common/v1/error.proto`: `ERROR_REASON_UPSTREAM_RESPONSE_TOO_LARGE = 319`, with
  a comment. Run `buf format -w`.
- Regenerate the Rust, Python and TypeScript bindings (`contracts:generate`). The codegen-drift
  gate checks them.
- `rs/crates/libs/paigasus-proto/src/error.rs`: add the reason to `EXPECTED_REASONS` and raise
  the count from 102 to 103.
- `ts/packages/paigasus-sdk/src/errors/presentation.ts`: add the code to the `PRESENTATION`
  table (`'from-transport'`, like the other upstream codes). A missing key is a `tsc` error.
- The PR then touches `contracts/`, `rs/`, `py/` (generated code only) and `ts/`. Run the full
  gate graph before the push.

### 4.7 Memory bound

The cap bounds the read buffer: at most `max_bytes`, length and capacity, plus one chunk from
hyper. The steps after the read add more: `non_stream_usage` parses the body into a
`serde_json::Value`, and with interception on `parse_body` parses it again. So one answer can use
a multiple of the cap. An operator must size memory with that multiple.

## 5. Tests

- T1, the helper (unit): a counting chunk stream. Exactly the cap is accepted. Cap + 1 returns
  `BodyTooLarge` with `read` and `limit`. No chunk is pulled after the chunk that passes the cap.
  The capacity of the result never passes the cap.
- T1b, the pre-check (unit, raw `TcpListener` mock): the mock sends a 2xx head with
  `Content-Length: cap + 1` and then no body. `send` returns `BodyTooLarge` well before the
  timeout. Without the pre-check, the test waits and fails. Run it for both clients.
- T2, smoke (integration): a mock upstream sends an endless chunked 2xx body. The request runs
  inside a `tokio::time::timeout` far below the first-byte timeout. It must get the 502, not a
  504. HTTP/1 only.
- T3, the cap of each route (integration): give chat, responses and messages three different
  caps. For each route, send a body between its own cap and the next cap, and check that the
  route uses its own cap. Check the answer per mode as in § 4.3: interception off, on with
  `block`, on with `allow`, and a non-2xx. Messages uses the Anthropic error shape. Include the
  passthrough.
- T4, billing parity (integration): model it on `a_blocked_body_charges_like_the_upstream`
  (`tests/tool_interception.rs`). Set one small cap through `AppState.max_response_bytes` in
  both modes. A 2xx over the cap charges `bytes_to_tokens(read)` in both modes. A non-2xx over the
  cap charges nothing in both modes.
- T5, the headers: both envelopes send `x-should-retry: false` for the new variant, and the 502
  keeps the upstream `request-id`.
- T6, the metric: a cap hit records the upstream status, not 502.
- T7: a body under the cap behaves as before. The existing suites cover this.
- The new `AppState` field must be added to every `AppState { .. }` literal in `tests/` and in
  `src/adapters/http/mod.rs`. The plan must count these sites, and the `send` call sites in
  `tests/openai_egress.rs` and `tests/anthropic_egress.rs`.

## 6. Left to the builder

- The exact names of the enum and the helper.
- The mock body shapes.
- Whether the non-2xx read-error case (§ 4.4) fits the helper without extra complexity.

## 7. Rollout and rollback

Three classes of deployment change with no config change:

1. Chat with interception off: a non-stream answer over 32 MiB changes from 200 to 502.
2. Responses and messages with interception off: a non-stream answer over their `max_held_bytes`
   changes from 200 to 502.
3. Interception on with `on_failure = "allow"`: a 2xx over the route cap changes from a forwarded
   200 to a 502.

Docs to update:

- `rs/crates/services/paigasus-gateway/CHANGELOG.md`: a "Changed" entry for the three classes,
  the new key, and the new error code.
- `gateway.toml.example`: the new `max_response_bytes` line, and the `max_held_bytes` comments
  of `[tool_interception]`, `[responses]` and `[messages]`. They must say which key caps the
  non-stream upstream body.
- The doc comments of the same config fields in `src/config.rs` and `src/adapters/http/mod.rs`.
- `docs/ops/RUNBOOK-anthropic-messages.md`: the `max_held_bytes` row.

Rollback: raise the key of the route. For chat this is `max_response_bytes`, which has no effect
on streams. For responses and messages, `max_held_bytes` also raises the stream hold limit.

## 8. Rejected challenge findings

None rejected. Every finding is folded in above. One question stays a builder call: the non-2xx
read-error charge (§ 4.4).
