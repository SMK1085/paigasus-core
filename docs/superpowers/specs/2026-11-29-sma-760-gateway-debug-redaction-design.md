# SMA-760: keep tool arguments out of `Debug` output (design)

Linear: SMA-760 (parent SMA-747, feeds SMA-755). Crate: `rs/crates/libs/paigasus-gateway-core`.
Size: a medium change. Two crates (`paigasus-gateway-core` and the service `paigasus-gateway`),
no public field type changes, no new dependency.

## 1. Intent

`ToolCall` derives `Debug`, so `{:?}` prints `arguments`. Arguments are model output and can
carry secrets. Today only a doc comment stops a `tracing` line such as `warn!(?call, …)` from
leaking them. SMA-755 stores only a keyed digest of the arguments in the decision log. A `Debug`
that prints the plain value would defeat that. The goal: `Debug` of any core type is safe to log.

## 2. What exists today (measured 2026-11-29)

An audit of every `Debug` type in `src/` (all subdirectories) and a spec challenge found these
types that print content or a digest:

| Type | File | What `Debug` prints today |
|---|---|---|
| `ToolCall` | `types.rs` | `arguments` (model output) |
| `PriorCall` | `turn.rs` | `arguments` (an earlier model output, sent back by the caller) |
| `ToolDefinition` | `turn.rs` | `schema` (the caller's JSON schema) |
| `Record` (`pub(crate)`) | `sse.rs` | `data`, the raw SSE payload |
| `Event` (`pub(crate)`) | `responses/classify.rs` | the parsed event `Value`, with argument deltas |
| `Action` | `interceptor.rs` | `Emit(Bytes)`, the raw frame bytes; `Decide { calls }` through `ToolCall` |
| `Slot` (private) | `policy/raw.rs` | `Replace(String)`: re-rendered caller JSON, which can hold whole `messages` and `input` arrays with earlier arguments (`policy/rewrite.rs`) |
| `ArgumentDigest` | `decision_log/record.rs` | all 32 bytes of `hmac_sha256` and `key_id`; it reaches `{:?}` through `Action::Reported` and `DecisionRecord` |

These derived types print content only through a child: `TurnFacts`, `ToolTurn` (through
`PriorCall` and `ToolDefinition`), `SseItem` (through `Record`), `DecisionDetail`, `ReportedCall`
and `DecisionRecord` (through `ArgumentDigest`).

Identifiers are untrusted text too. On the response side the model writes the tool name, id and
namespace (capped at 1024 bytes). On the request side the caller writes `PriorCall.name`, `id`,
`item_id` and `ToolDefinition.name`, with no length cap. `Record.event` is the raw upstream
`event:` line, limited only by `max_record_bytes`. Every other output path of the crate puts a
name through `report::sanitize_name` (at most 128 bytes of `[A-Za-z0-9_.:-]`).

These types hold raw content and have **no** `Debug`, so they are safe today:

- `protocol.rs`: `Frame`, `Step`.
- `body.rs`: `BodyCalls`.
- `interceptor.rs`: `Track` (private), `Interceptor`.
- `sse.rs`: `SseSplitter`, `BomState`.
- `screen.rs`: `Collect<'a>` (tool-result texts).
- `policy/raw.rs`: `Member`, `RawObject`, `Element`, `RawArray`, `ObjectEdit`, `ArrayEdit`, `Pairs`.
- the stream assemblers: `AnthropicStream`, `OpenAiStream`, `ResponsesStream`,
  `responses::assembly::Assembly`, and the `openai/` helpers `Fragment`, `NameArgs`,
  `ChoiceAssembly`.

Recorded residual. The types that keep a derived `Debug` print raw identifiers. On the request
side the length is not capped. These are `ToolResultRef.call_id`, `ToolResultRef.name`,
`ToolResultRef.item_id`, `LatestTurn.call_ids`, `LatestTurn.result_call_ids`,
`ToolChoice::Named`, `ToolChoice::AllowedTools`, `RequestEntry.tool`, `RequestPlan.removed`,
`ResultTarget`, `ScreenRecord.tool`, and `CallEvent.tool` and `AppendCall.tool` (through
`PendingWrite`). On the response side the length is capped at 1024 bytes. These are
`ReportEntry.name` and `CallFacts`. No argument or body content reaches this output. `Debug`
escapes control characters. The residual is log volume. The same id also appears in two forms:
sanitized in `PriorCall`, and raw in `LatestTurn`.

`StepError` holds only `&'static str`; it is not a content type. Every other `Debug` type holds
only ids, names, codes, counts or closed-set strings. `Action::Count(Metric)` holds only
`&'static str` and `f64`.

`RequestScreen` (`screen.rs`) and `SeenHosts` (`policy/snapshot.rs`) already have a hand-written
count-only `Debug`, with a canary test. They use `write!` with `{}`, which does not escape.

No production `tracing` call in `paigasus-gateway-core` or `paigasus-gateway` formats one of the
leaking types today (grep, 2026-11-29). So this change prevents a leak; it does not fix a live one.

## 3. Goals, non-goals, anti-goals

Goals:

- G1. `ToolCall`, `PriorCall`, `ToolDefinition`, `Record`, `Event`, `Action` and `ArgumentDigest`
  get a hand-written `Debug` (section 5). It shows identity and shape, never content.
- G2. `Slot` loses its `Debug` derive. No code or test needs it (the tests compare with `!=`).
- G3. Every identifier that a G1 impl (and a section 5.2 impl) prints goes through
  `sanitize_name`, so it is bounded and holds only safe characters.
- G4. A unit test per redacted type asserts the **exact** `Debug` string, for a value that holds a
  canary in every content field. It also asserts that the canary is absent from `{:#?}`.
- G5. A pipeline canary test (section 6) formats every output of the crate's entry points with
  `{:?}` and `{:#?}`, for all three formats, and asserts that the canary is absent. It catches a
  future content field on a type that keeps a derived `Debug`.
- G6. A compile-time guard fails the build when one of the no-`Debug` types in section 2 gets a
  `Debug`.
- G7. The doc comments on `ToolCall`, `PriorCall` and `ToolDefinition` change from a warning to a
  description of what `Debug` shows.
- G8. The service crate `paigasus-gateway` gets the same treatment (section 5.2). Sven added this
  scope at Gate 1 on 2026-11-29.

Non-goals:

- N1. `UpstreamError` in the service crate (`adapters/upstream.rs`) wraps a `reqwest::Error`,
  whose `Debug` prints the upstream URL with the caller's query string. That is a URL, not body
  content, and the tests read that `Debug` for diagnosis. It stays as it is.
- N2. `PolicySnapshot` prints the compiled tenant Cedar set through the kernel's `ToolPolicies`.
  That is tenant configuration, not caller or model content.
- N3. `Display`, `serde`, and the report JSON. They do not change.

Anti-goals:

- A1. Do not change a public field type (for example to a `Redacted<String>` wrapper). That
  changes every call site, for the same result.
- A2. Do not remove `PartialEq` or `Clone`. `assert_eq!` keeps working, but its failure message
  loses the argument text and the `Emit` bytes. Two different frames of the same length then
  print the same text. Where an existing test message prints actions with `{acts:?}`
  (`interceptor.rs` tests), it changes to the emit renderer that the test module already has.

## 4. Approaches

1. **A hand-written `impl fmt::Debug` per type (picked).** No new dependency, about ten lines
   per impl. It uses `debug_struct`, not the `write!` form of `RequestScreen`, on purpose:
   `debug_struct` quotes strings through `String`'s `Debug`, which escapes control characters.
2. A `Redacted<T>` field wrapper. Rejected by A1.
3. A crate-local macro that writes the impls. Rejected: the impls have different shapes, and a
   macro hides what each one prints.

## 5. Design

Each impl destructures `self` with **no** `..` (for example
`let Self { choice, position, id, name, namespace, kind, arguments } = self;`). Inside the
defining crate `#[non_exhaustive]` does not stop this. So a new field is a compile error, and
the author must decide whether `Debug` shows it. Each impl ends with `finish_non_exhaustive()`,
which prints `..` to show that content is left out.

"Sanitized" means `report::sanitize_name(x)`. That function is already `pub`, so the impls in
`types.rs`, `turn.rs`, `sse.rs` and `decision_log/record.rs` import it.

| Type | `Debug` shows |
|---|---|
| `ToolCall` | `choice`, `position`, `id` (sanitized), `name` (sanitized), `namespace` (sanitized), `kind`, `arguments_len` (bytes) |
| `PriorCall` | `id` (sanitized), `name` (sanitized), `kind`, `local_shell`, `item_id` (sanitized), `arguments_len` |
| `ToolDefinition` | `name` (sanitized), `namespace` (sanitized), `kind`, `has_schema` (`true` or `false`) |
| `Record` | `event` (sanitized), `data_len` |
| `Event` | `Done`; `UpstreamError(..)`; `Known { ty, .. }` (`ty` is `&'static str`) |
| `Action` | `Emit { len }`; `Decide { hold, calls }` (calls through the `ToolCall` impl); `Wake`, `Count` and `Reported` as the derive prints them |
| `ArgumentDigest` | `key_id` (sanitized), `hmac_sha256: ..` |

An `Option` field prints `Some("…")` or `None`, as the derive does.

`TurnFacts`, `ToolTurn`, `SseItem`, `DecisionDetail`, `ReportedCall` and `DecisionRecord` keep
their derive. They become safe through their children. G5 tests that.

### 5.1 The compile-time guard (G6)

- One `macro_rules! assert_no_debug` in a crate-level `#[cfg(test)]` module. Its body is the
  `static_assertions::assert_not_impl_any!` technique, copied inline: a trait with two blanket
  impls, one of them bounded on `Debug`, and a use of `<T as Trait<_>>::item`. The marker type
  in it needs `#[allow(dead_code)]`, because the workspace sets `warnings = "deny"`.
- Each defining file calls the macro from its own `#[cfg(test)] mod tests`, so that a private type
  (for example `Track`) is in scope.
- A type with a lifetime is named with `'static` (for example `RawObject<'static>`). A generic
  type is named with a type argument that does implement `Debug`, so that a derive's `T: Debug`
  bound cannot hide a regression. No type in today's list is generic.
- The plan has a negative-control step: add `#[derive(Debug)]` to `Frame`, see the build fail
  with E0283 at the guard line, then revert.

### 5.2 The service crate `paigasus-gateway` (G8)

An audit of all derived `Debug` types in `rs/crates/services/paigasus-gateway/src` (2026-11-29)
found these content holders. No production `tracing` call or `{:?}` formats one of them today.
Secrets are already safe: the config uses `secrecy::SecretString`, and the clients, credentials
and keys have a hand-written `Debug` with tests.

| Type | File | Content today | `Debug` shows after the change |
|---|---|---|---|
| `ChatCompletionRequest` | `adapters/http/dto.rs` | `messages`, `extra` | `model`, `stream`, `messages_len`, `extra_len` |
| `ResponsesRequest` | `adapters/http/dto.rs` | `input`, `previous_response_id`, `conversation`, `prompt`, `extra` | `model`, `stream`, `background`, `has_input`, `has_previous_response_id`, `has_conversation`, `has_prompt`, `extra_len` |
| `MessagesRequest` | `adapters/http/dto.rs` | `messages`, `extra` | `model`, `stream`, `messages_len`, `extra_len` |
| `RequestOutcome` | `application/tool_policy/request.rs` | `body` (the rewritten request body) | `body_len`, `entries`, `snapshot`, `session`, `history` (these hold identifiers only) |
| `EnvelopeBytes` | `adapters/http/bytes.rs` | the raw inbound body | `EnvelopeBytes { len }` |
| `UsageScanner` | `adapters/http/usage.rs` | `line`, `data` (upstream SSE bytes) | the counters and flags, plus `line_len` and `data_len` |
| `AnthropicUsageScanner` | `adapters/http/anthropic_usage.rs` | `line`, `data`, `line_head` | the counters and flags, plus `line_len`, `data_len` and `line_head_len` |
| `StreamUsage` | `adapters/http/usage.rs` | through its scanners | keeps its derive; safe through its children |
| `ResponsesUsageScanner`, `JsonScan`, `TypeBuf` | `adapters/http/responses_usage.rs` | fragments of upstream SSE data: `head`, the current JSON key, the event `type` bytes | the counters and states, plus lengths; no byte array |
| `Forward` | `adapters/anthropic/client.rs` | `query` (the caller's query string), `headers` (caller `anthropic-*` values) | `query_len`, and the header **names** only |

The `model` value is a caller string, but it is not content, and the request log already prints
it. The same rules as section 5 apply: destructure with no `..`, use `debug_struct`, and end
with `finish_non_exhaustive()`. The builder reads each scanner's fields and keeps every field
that is a number, a `bool` or a closed-set enum.

Not changed (identifier-level or configuration): `PendingWrite`, `TenantPolicies`, `PolicyText`
(tenant Cedar text), the decision-log byte holders (`Entry`, `KvEntry`, `Exported`, `Export`:
serialized audit records with a digest only), and `IamError`.

The compile-time guard (section 5.1) also covers the service crate's content holders with no
`Debug`: `Relay` and `Call` (`adapters/http/interception.rs`), the passthrough `Call`, `AppState`,
and the history `Body` types. The service crate gets its own copy of the ten-line macro (my
call). A shared copy would need a `test-support` feature on `paigasus-gateway-core` for one macro.

## 6. Tests

- Red first. Write the G4 tests before the impls, and see them fail against the derived `Debug`.
  The derive prints the canary, so this failure is real proof.
- G4 unit tests in the existing `#[cfg(test)]` modules. The canary is a fixed string such as
  `CANARY-ARGS-7f3a`. Put it in every content field, and also in an identifier with an unsafe
  character, so that the test shows the sanitizing.
- G5 pipeline test, in the crate's `tests/` directory or in `interceptor.rs` tests. It drives
  `Interceptor` for chat, Anthropic and Responses streams that carry canary arguments, with the
  existing `Run` helper. It formats every `Action` with `{:?}` and `{:#?}`. It does the same for
  the outputs of `parse_request`, `parse_body`, `plan_request` and `decide_calls`. It asserts that
  the canary is absent from all of them.
- G6 guard, with the negative control in section 5.1.
- G8: one exact-string unit test per changed service-crate type, with a canary in every content
  field, red first. The canary sweep in `tests/tool_policy.rs` (about line 2162) also formats
  the parsed `facts` and the `RequestOutcome` with `{:?}` and `{:#?}`, and asserts that its
  canary is absent.
  The integration test has no public path to build a `RequestOutcome`. The `RequestOutcome` check
  lives in the unit test `debug_hides_request_outcome_body` (`application/tool_policy/request.rs`).
- The whole crate suite stays green: `cargo nextest run -p paigasus-gateway-core`,
  `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`. The service crate
  `paigasus-gateway` must still build and pass, because it reads these types.

## 7. Left to the builder

- Where the G5 test lives, and which existing fixtures it reuses.
- The exact canary values.

## 8. Considered and not taken

- A closed-set `type` field in `Event::UpstreamError`'s `Debug`. The upstream error object has no
  closed set, so it stays `UpstreamError(..)`.
- A `test-support` feature on `paigasus-gateway-core` that exports the guard macro. Two copies
  of a ten-line test macro cost less.
