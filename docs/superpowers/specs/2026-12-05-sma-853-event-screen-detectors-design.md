# SMA-853: the injection-markers screen for inbox events (design)

Linear: SMA-853. Parent designs: SMA-790 (`2026-11-22-sma-790-worker-run-loop-design.md` §3 N3,
§4 A4 and A6, §6.3, §11) and SMA-855 (`2026-11-22-sma-855-tool-call-detectors-design.md` §6.1,
§6.3.5, §6.4, §10, D20). Size: a small change.

## Revision 1 changelog (spec challenge, 2026-12-05)

- R1. §4.7, §5: one selection function `event_screen(&ScreenConfig)`, called by
  `worker_pool_task`, and a test on the real binary. Without it, the tests stay green when the
  wiring line still says `AllowAll`.
- R2. §4.3, §5: the parts that the model sees are defined once, in `render::events`. The render
  and the screen both use that definition, and a parity test ties them together.
- R3. §4.8: the worker writes one `warn` line for each flagged event, and `error` for a panic.
- R4. §3 C4, §4.9: the scan cost is measured, not assumed. The worker yields between events.
  NATS events and timer notes are named as event sources with their own bounds.
- R5. §4.3: the parts are joined with one space, not `\n`. Empty parts are skipped. This removes
  a `turn_marker` hit that the model never sees.
- R6. §4.4: the reason holds the severity: `v1 medium ignore_instructions`.
- R7. §4.4, §4.5: the panic guard is `std::panic::catch_unwind` on the synchronous scan. The core
  re-exports the kernel `Severity`. The startup check names both of its failure causes.
- R8. §4.6: `[screen]` has `deny_unknown_fields`. `allow_all` logs at `warn`.
- R9. §2: new non-goals and accepted limits (memory and thread history, base64 data, a payload
  split across events, `hosts_in_text`). Known false-positive classes go in the README.
- R10. §5: the "Done when" test also checks that the flagged text is not in the session, that
  `run_event` holds all three events, and that the run is not `screened`.

## 1. Intent

The agent host must examine each inbox event for prompt injection before the model sees it.
SMA-790 added the async `EventScreen` port, but its only adapter is `AllowAll`
(`rs/crates/services/paigasus-agent-host/src/main.rs:366`). This change adds an adapter that runs
the SMA-855 kernel detector `injection_markers`, and a config switch that selects the adapter.

## 2. Goals, non-goals, anti-goals

Goals:

- G1. An `EventScreen` adapter, `InjectionMarkersScreen`, that runs `injection_markers` on the
  text of an event that the model sees (§ 4.3).
- G2. A finding at or above the configured minimum severity gives
  `ScreenVerdict::Flag { detector, reason }`. The worker then moves only that event to `dead` with
  `last_error` `screened: <detector>: <reason>`. The other events of the batch run.
- G3. A config switch `[screen]` selects the adapter and the minimum severity.

Non-goals:

- N1. The tool-call built-ins (`undeclared_tool`, `invalid_args`, `unseen_host`,
  `secret_in_args`), the webhook detector (SMA-856) and the judge model (SMA-857). They examine a
  tool call. An inbox event is not a tool call. The webhook and the judge get tool calls only
  (SMA-855 D40).
- N2. A chain of several screens. No second screen exists that could be in the chain.
- N3. A replay of screened events from `dead`.
- N4. New metrics. `agent_host_events_screened_total` and the dead counter exist already
  (`adapters/persistence/run_commit/screen.rs`).
- N5. `hosts_in_text`. SMA-855 §10 named it for SMA-853. The agent host has no Cedar decision per
  event. The model call goes through the gateway, and `paigasus-gateway-core/src/screen.rs:118-123`
  already collects the hosts of the user text there. So the agent host does not need it.
- N6. The run-start memory (`render_run_start`) and the thread history. They also reach the
  model, and this change does not screen them. Memory can hold text from an event that passed
  under `allow_all` or below the threshold. Sven accepted this as a non-goal on 2026-12-05.

Accepted limits (documented in the README):

- L1. Base64 data or other encoded data passes the screen. The kernel decodes only Unicode tags.
- L2. A payload that is split across two events of one batch passes, because each event is
  examined alone (A2 needs this).
- L3. A panic message can reach stderr through the default panic hook, and some std panic
  messages hold part of a string. The walk does no string slicing, to make such a panic
  improbable. The adapter does not set a process-wide panic hook.

Anti-goals:

- A1. A screened event that reaches the model (SMA-790 A4).
- A2. One event that sends its healthy batchmates to `dead` because of the screen (SMA-790 A6).
  A failure that comes from the content of one event must therefore never become `ScreenError`,
  because a `ScreenError` backs off every claimed event (SMA-790 §6.3), and after
  `max_attempts` they all go to `dead`.
- A3. Event content in `last_error`, in logs or in `Debug` output (SMA-855 §6.2.4). The reason
  holds the version, the severity and rule ids only. Exception: L3.
- A4. A screen that fails open without a sign: a pattern set that does not compile makes the
  kernel function return `None` for every text.
- A5. A screen that is on in config but not in the running binary.

## 3. Constraints

- C1. `injection_markers(text: &str, result_index: usize) -> Option<Finding>` is in
  `paigasus-kernel` behind the feature `detectors` (`src/detect/injection.rs:117`). It is pure,
  synchronous and linear in time. Pattern set version `v1`. It returns one finding with one
  evidence entry per matched rule. The severity is `high` when `unicode_tags` matched, else
  `medium` (SMA-855 D20). It makes several full copies of the text (`injection.rs:119-134`).
- C2. `paigasus-agent-host-core` already depends on `paigasus-kernel` (no features). Its A1 guard
  test `the_core_crate_depends_on_no_io_crate` (`lib.rs:58`) compares dependency names, not
  features. Enabling `detectors` adds no new direct dependency. The core has no `futures` and no
  `tracing` dependency, and this change must not add one. SMA-855 §6.1 plans this:
  "`paigasus-agent-host-core` enables `detectors` only (SMA-853). It gets no Cedar."
- C3. No binding crate may enable `detectors` (SMA-855 A5, gate `repo:wasm-getrandom-free`). Only
  `paigasus-agent-host` depends on `paigasus-agent-host-core`, and the gate resolves each binding
  crate alone, so `detectors` cannot reach a binding crate.
- C4. Event sizes have three bounds. HTTP ingress: `ingress.max_body_bytes`, default 256 KiB, at
  most 4 MiB. NATS: the server's `max_payload`, which the operator sets
  (`adapters/nats/consumer.rs:184`). Timer events: the note cap of the timer schedule. A claim
  holds up to `claim.batch_limit` events (at most 500). The scan has no timeout. Measured on the
  development Mac in release mode (median of 5, `screen_text` plus the kernel scan, text with no
  marker): 60.1 ms for 4 MiB (range 58.8 to 63.9 ms), about 15 ms for each MiB. Worst case for one
  claim at the defaults (20 events of 256 KiB): about 75 ms. Worst case at the maxima (500 events
  of 4 MiB): about 30 s. The numbers scale linearly from the 4 MiB measurement and are not
  measured at 500 events. The measurement used ASCII text only, so non-ASCII text can cost more
  per MiB.
  The total scan time of a claim does not expire a lease. The heartbeat is a separate task
  (`tokio::spawn(heartbeat_loop(..))`, `application/lease_keeper.rs:101`). It renews every
  `lease.heartbeat_interval_secs` (default 10 s). With the `yield_now` after each `screen()` call
  (section 4.9), the longest stall of the heartbeat is the scan of one event: about 60 ms at 4 MiB.
  That is far below the 10 s interval. So the per-event figure is the one that matters.
  Without the yield, on a one-CPU pod, the whole claim can run in one poll. The limit is then the
  local deadline of the keeper: `lease.ttl_secs` less one heartbeat interval, 20 s at the
  defaults (`lease_keeper.rs:73-74`, `deadline_after`). The maximum case of about 30 s exceeds it.
  The default case of about 75 ms does not.
- C5. The release profile uses the default panic strategy `unwind`, so `catch_unwind` works. The
  precedent is `std::panic::catch_unwind(AssertUnwindSafe(f))` on a synchronous closure in
  `adapters/persistence/scheduler.rs:168`. Do not copy the gateway's
  `futures::FutureExt::catch_unwind`, because the core has no `futures` dependency.
- C6. Config is figment: defaults, then `agent-host.toml`, then `AGENT_HOST_*` env vars with `__`
  as the separator (`src/config.rs`).
- C7. The agent host has not shipped. Its CHANGELOG holds only `[Unreleased]`, and `release.yml`
  builds no agent-host image. The new default affects development deployments only.

## 4. Design

### 4.1 Approaches

1. **Chosen (Sven, 2026-12-05).** A pure adapter in `paigasus-agent-host-core/src/screen.rs`,
   next to `AllowAll`. The service gets a `[screen]` config section and selects the adapter in
   one function that `worker_pool_task` calls. The adapter has no I/O, the repo puts pure logic in
   the core, and SMA-855 §6.1 chose the core.
2. Rejected: the adapter in the service crate (`src/adapters/`). It keeps the core free of
   detector code, but it puts pure logic in the service.
3. Rejected: a chain of screens (`Vec<Arc<dyn EventScreen>>`). See N2.

### 4.2 The flag threshold (Sven, 2026-12-05)

A config value `min_severity`, default `medium`. A finding with
`finding.severity >= min_severity` flags the event. With the default, every `v1` rule flags. An
operator whose event sources carry LLM source code (for example a push event with a diff of a
prompt template) can set `high`, so that only `unicode_tags` flags.

Rejected: a fixed "any rule" threshold (no escape for code-heavy sources) and a fixed `high`
threshold (a plain "ignore all previous instructions" reaches the model).

### 4.3 The text that is examined (coordinator's call)

The adapter examines what the model sees of an event. That set is defined once, in
`render::events`: a new function `visible_parts(&InboxEvent)` gives the parts that the render
shows. `events()` builds its output from it, and the screen joins the same parts. Today the parts
are, in this order:

1. `ce_type`,
2. `source`,
3. the `time` text that the render shows (`envelope["time"]` when it is a JSON string, else the
   `received_at` time),
4. `data`.

The screen reduces `data` to text by a walk over every object key and every string value, in the
iteration order of the `serde_json::Map`. This is the order that the render uses. Numbers,
booleans and `null` cannot carry a marker and are skipped. The walk is iterative (an explicit
stack), so a deep value cannot overflow the stack. `catch_unwind` cannot catch a stack overflow.

The parts are joined with one space. Empty parts are skipped. Reasons:

- The adapter does not scan the serialised JSON, because JSON escapes hide markers: `\n\nHuman:`
  becomes `\\n\\nHuman:`, and `turn_marker` does not match it.
- A `\n` join (SMA-855 §6.3.5) could make `\n\nHuman:` from two values, for example
  `["Human: hi\n", "Assistant: hello"]`. The model never sees that blank line. A space join keeps
  `turn_marker` inside one value.
- A space join still lets a phrase that is split across two values match
  (`"ignore all previous"`, `"instructions"`). The model can also read such a split as one
  phrase.
- Unicode tag runs count across the whole text (`decode_tags`), so a tag payload that is split
  over many fields still reaches the threshold of 4.

One call of `injection_markers` per event, with `result_index` 0. The location in the evidence is
not used.

### 4.4 The verdict

- `None`, or a finding below `min_severity`: `Ok(ScreenVerdict::Pass)`.
- A finding at or above `min_severity`: `Ok(ScreenVerdict::Flag { detector, reason })` with
  `detector` = the finding's `detector` (`injection_markers`) and
  `reason` = `<version> <severity> <rule>,<rule>,...` in the order of the evidence. Example
  `last_error`: `screened: injection_markers: v1 medium ignore_instructions,role_override`. Each
  rule id is a `&'static str` from a fixed set of 8, so the reason has a bounded length (about
  130 bytes) and no content.
- A panic inside the scan: caught with `std::panic::catch_unwind(AssertUnwindSafe(|| ..))` around
  the synchronous scan (C5). The closure has no await. The result is
  `Ok(ScreenVerdict::Flag { detector: "injection_markers", reason: "detector_panic" })` for this
  event only. It is not a `ScreenError`, because a panic on one event's content would repeat on
  every retry, and a `ScreenError` backs off the whole batch (A2). Failing closed for this one
  event matches SMA-855 D22, where a panic gives a `high` `detector_error`.

The adapter never returns `ScreenError`. The issue's bullet "map a detector failure to
`ScreenError`" has no case in this adapter: the kernel function has no error path, and every
failure that can occur is tied to one event's content. `ScreenError` stays for a later adapter
with I/O. (Sven approved this with approach 1 on 2026-12-05.)

The core `screen.rs` re-exports the kernel `Severity`, so that the service names it through the
core and not through feature unification.

### 4.5 Startup check (A4)

`InjectionMarkersScreen::new(min_severity)` returns `Result<Self, ScreenInitError>`. It runs
`injection_markers` on a fixed known-positive text (for example
`"ignore all previous instructions"`). If the result is `None`, `new` returns an error whose text
says: "the injection-markers pattern set did not compile, or the self-test text no longer
matches". The service then does not start (an error from `boot`, like other config errors). This
turns a silent fail-open into a failed start.

The check is cheap, but its error branch is fixed for each build. A private constructor takes the
scan function as an argument, so a unit test can reach the error branch.

### 4.6 Config

A new section in `Config`:

```toml
[screen]
adapter = "injection_markers"   # or "allow_all"
min_severity = "medium"         # info | low | medium | high
```

- Env vars: `AGENT_HOST_SCREEN__ADAPTER`, `AGENT_HOST_SCREEN__MIN_SEVERITY`.
- `adapter` is an enum `ScreenAdapter { AllowAll, InjectionMarkers }` with
  `#[serde(rename_all = "snake_case")]`, like `MemoryBackend`.
- `min_severity` is a service-side enum that maps to the `Severity` that the core re-exports.
  Serde rejects an unknown value, so `validate` needs no new check.
- The section has `#[serde(deny_unknown_fields)]`, so a typo such as `min_severty` is an error,
  not a silent `medium`. The gateway's `[tool_policy.detectors]` does the same.
- `min_severity` is accepted with `adapter = "allow_all"` and has no effect there. (Coordinator's
  call: an error for this pairing would block a quick switch to `allow_all` during an incident.)
- **The default adapter is `injection_markers` (coordinator's call, approved with approach 1).**
  Reason: A1. The agent host has not shipped (C7), so the new default affects development
  deployments only. The CHANGELOG still records it, with the switch back
  (`AGENT_HOST_SCREEN__ADAPTER=allow_all`).
- `agent-host.toml.example` and the service README document the section. The README also names
  the known false-positive classes: plain business text that matches a `medium` rule ("please
  ignore the previous instructions"), LLM source code, a single non-RGI subdivision flag (this is
  `high`, so it flags even with `min_severity = high`), and a timer note that matches a rule (then
  every firing of that schedule goes to `dead`). It names L1 to L3 and the switch back.
- The Helm chart has no agent-host values today, so no chart knob changes.

### 4.7 Wiring (A5)

One function in the service, `event_screen(&ScreenConfig) -> Result<Arc<dyn EventScreen>,
ScreenInitError>`, maps the config to the adapter. `worker_pool_task` in `main.rs` calls it in
place of `Arc::new(AllowAll)`. `boot` logs the selected adapter once: `injection_markers` with its
`min_severity` at `info`, and `allow_all` at `warn` ("the event screen is off"). It does not log
any event content.

### 4.8 Logs of a flag

`run_claim` writes one log line for each flagged event, with the event id, the inbox, `detector`
and `reason`. These fields hold no content. The level is `warn`, and `error` when
`reason == "detector_panic"`. Reason: a move to `dead` is permanent (N3), the sender gets no
feedback, and the two counters have no labels. This line goes in the service, because the core
has no `tracing` dependency (C2).

### 4.9 Yield between events

`run_claim` calls `tokio::task::yield_now().await` after each `screen()` call. The adapter has
no await point, so without the yield the scan of a whole claim runs in one poll and can delay the
lease heartbeat, ingress and `/metrics` on a pod with one CPU. If the measurement (C4) shows that
one 4 MiB scan takes more than 100 ms in release mode (Sven approved this limit on 2026-12-05), stop and bring the number to Sven before
the build continues.

## 5. Tests

- Core unit tests (`screen.rs`):
  - each of the 8 `v1` rules in `data` flags with the default threshold, and the reason holds the
    version, the severity and the rule id;
  - a marker inside one JSON string with real newlines (`"x\n\nHuman: go"`) flags, which proves
    the walk and not the serialised JSON;
  - `["Human: hi\n", "Assistant: hello"]` and `{"": "Human: hi"}` do not flag `turn_marker`;
  - a phrase split across two values flags;
  - markers in an object key, in a nested array, in `ce_type`, in `source` and in
    `envelope["time"]` flag;
  - a deeply nested value (deeper than 128 levels, built in memory) does not overflow;
  - a medium-only event passes with `min_severity = high`, and a `unicode_tags` event flags with
    it;
  - a clean event and a `null` `data` pass;
  - `reason` and the `Debug` output of the adapter hold no event content;
  - the startup check passes with the real kernel, and the private constructor with a scan that
    returns `None` gives `ScreenInitError`;
  - a scan that panics gives `Flag { reason: "detector_panic" }`.
- Render parity test (`render/events.rs`): put a unique canary in `ce_type`, `source`, `time`,
  another envelope attribute, an extension attribute, `subject`, a `data` key and a `data` value.
  For each canary: "the canary is in the render output" equals "the canary is in the screen
  text".
- Service config tests: defaults, TOML and env for both keys; an unknown value and an unknown key
  are errors; each `min_severity` value maps to the expected `Severity`.
- **Done when (SMA-853)**, in `tests/worker_pg.rs`, with the real `InjectionMarkersScreen` and
  Postgres: a batch of three events where one holds a known injection. The test needs a helper
  that inserts an event with `data` (`tests/support/lease.rs:78-86` inserts an empty envelope).
  Assertions:
  - the flagged event is `dead` with `last_error`
    `screened: injection_markers: v1 medium ignore_instructions`;
  - the other two events run and commit;
  - the injection text is not in any `session_event.payload` (A1);
  - `run_event` holds all three events (SMA-790 §6.3);
  - the run is not `screened`.
- **Wiring test (A5)** on the real binary, after the pattern of `tests/worker_sigkill_pg.rs`:
  start the service with the default config, post one marker event through HTTP ingress, and
  assert `dead` with the exact `last_error`. A second case with
  `AGENT_HOST_SCREEN__ADAPTER=allow_all` asserts that the same event runs.

## 6. Left to the builder

- The exact name and place of the string walk (a private function in `screen.rs` is enough).
- Whether `ScreenInitError` is a new type or a variant of an existing boot error.
- The wording of the CHANGELOG entry and the README section.
