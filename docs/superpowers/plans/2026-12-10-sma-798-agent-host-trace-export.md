# SMA-798 Phase 2: Agent Host Trace Export Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Export one OpenTelemetry trace for each agent-host run, compaction and timer fire, to a
list of OTLP exporters in config, with message content opt-in for each exporter (phase 2 of the
spec).

**Architecture:** A new lib crate `paigasus-telemetry` holds all OTel code. It builds one
`SdkTracerProvider` with one `RootSampler`. Each exporter adds one chain: `FilteringProcessor` →
`BatchSpanProcessor` → `ObservedExporter` → OTLP `SpanExporter` → `TokioHttpClient`.
`paigasus-logging` takes the OTel layer as an optional extra layer. The agent host opens the
spans, reads `traceparent`, counts drops and failures as metrics, and awaits an async shutdown on
every exit of `serve`. The local stack gets Tempo and a Traces row.

**Tech Stack:** Rust 2024, `opentelemetry` / `opentelemetry_sdk` / `opentelemetry-otlp` /
`opentelemetry-http` 0.33.1, `tracing-opentelemetry` 0.34.0, `tracing-subscriber` 0.3, `reqwest`
0.13, tokio, axum (test server), Grafana Tempo, Moon.

**Spec:** `docs/superpowers/specs/2026-12-07-sma-798-agent-host-observability-design.md`,
section 7 (7.0 to 7.6, rulings R1 to R15), the phase 2 rows of section 8, section 11, and
constraint C6. Sections 5, 6, 6A and 9 are out of scope.

## Global Constraints

**Where and how**

- Work only in the worktree `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-798-observability`,
  branch `feature/sma-798-observability-run-inbox-timer-and-outbox`. Use absolute paths.
- Put the proto shims first on `PATH` in every shell:
  `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Do not install host software. Use Docker for a tool that the host does not have.
- Every new source file starts with an SPDX header: `// SPDX-License-Identifier: Apache-2.0`
  (`#` for YAML, TOML and shell). A Markdown file and a JSON file get no header.
- Rust crates use edition 2024 and rust-version 1.95 (`edition.workspace = true`,
  `rust-version.workspace = true`).
- `cargo clippy --locked --all-targets -- -D warnings` must pass. Dead code is a hard error
  (`warnings = "deny"`). Do not add a private item in one task that only a later task uses.
- `cargo fmt --check` must pass.
- A Docker-backed test binary of the agent host goes into the agent-host `filter` line of
  `rs/.config/nextest.toml` (line 241, the `(binary(docker_preflight) or binary(boot_pg) or …)`
  list), the `docker-containers` filter (spec C5). A test binary that needs no Docker goes into
  `NON_DOCKER` in `tests/docker_inventory.rs`.
- Command forms:
  - telemetry crate: `( cd rs && cargo nextest run --locked -p paigasus-telemetry -E 'test(<name>)' )`;
  - agent host unit tests: `( cd rs && cargo nextest run --locked -p paigasus-agent-host --features test-model --lib -E 'test(<name>)' )`;
  - agent host test binary: `( cd rs && PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --locked -p paigasus-agent-host --features test-model --test <binary> -E 'test(<name>)' )`.
    Without `PAIGASUS_REQUIRE_DOCKER=1` a missing Docker gives a silent pass.
- Tasks 2 to 5 add building blocks that only Task 6 wires. Until Task 6, each of them is
  re-exported through one `#[doc(hidden)] pub mod pipeline` in `tel/src/lib.rs`, so that no item
  is dead code. Task 6 removes `pipeline` and makes the modules private.
- Each new test must be proven to bite. The task names the hook. Remove the hook, run the test,
  see it fail, then apply the edit again. Do not restore with `git checkout --`: that also
  discards the change under test. The mutation must compile under `-D warnings`.

**Commits**

- Conventional Commits with a workspace scope. Use `rs` for `rs/`, and `repo` for `ops/`,
  `docs/ops/` and the root `moon.yml`. There is no `ops` scope. The header is 100 characters or
  less. Each body line is 100 characters or less.
- Every commit subject ends with `(SMA-798)`. No body line starts with `#` followed by a number.
- Every commit ends with the trailer `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Do not use `--no-verify`. Do not use `git commit --amend` and then `git reset`.

**Crates (spec 7.2, verbatim values)**

- "`opentelemetry`, `opentelemetry_sdk`, `opentelemetry-otlp` and `opentelemetry-http` 0.33.1, and
  `tracing-opentelemetry` 0.34.0. All with `default-features = false`. `opentelemetry-otlp` gets
  the features `http-proto` and `trace` only." `opentelemetry` and `opentelemetry_sdk` get the
  feature `trace` only. Pin each with `=` (for example `version = "=0.33.1"`).
- "They need `reqwest` 0.13.1 or later (the workspace has 0.13.5)." Use `reqwest = { workspace = true }`.
- "The OTel crates enable no TLS feature and select no rustls provider." No `reqwest-client`,
  `reqwest-blocking-client`, `reqwest-rustls`, `tls-*`, `grpc-tonic`, `gzip-http`, `zstd-http`,
  `internal-logs` or `experimental_*` feature.
- `paigasus-telemetry` installs no rustls provider and has no `rustls` dependency (ADR-0029). No new
  `ring` or `aws-lc-rs` feature. It builds each client with `reqwest::Client::builder()` and no install.
  The only exception is the temporary host install of Task 9, which exists only while SMA-912 is not in `main`.
- "Only `paigasus-telemetry` names OTel types." The public helpers that the host calls have no
  OTel type in their signatures (R11).

**Behaviour values (spec 7.2, 7.4, verbatim)**

- "The host reads no `OTEL_*` variable." No code calls `std::env::var` with an `OTEL_` name. The
  code does not call `with_headers`.
- "Boot refuses more than 32 exporters, so the mask fits in a `u32`."
- Exporter `name`: "a `name` that is not unique or does not match `[a-z0-9_-]{1,32}`" is refused.
- `TraceState` entry: "`paigasus=<mask>`. The mask has one bit for each exporter index, in
  lowercase hex."
- "`SpanLimits` are set in code: at most 628 events for each span (500 for the claim batch limit,
  plus 128) and 500 links. The other limits keep the SDK defaults (128)."
- "`telemetry.traces.shutdown_timeout_secs` (default 5) is the deadline for each processor."
- Defaults of 7.2: `sample_ratio = 1.0`, `shutdown_timeout_secs = 5`, `capture_content = false`,
  `root_spans = ["agent_host.run", "agent_host.compaction", "agent_host.timer.fire"]`,
  `timeout_secs = 10` (range 1 to 60), `max_queue_size = 2048`, `max_export_batch_size = 512`,
  `scheduled_delay_ms = 5000`.
- "It truncates every string attribute value to 32 KiB: on the span, on each span event and on
  each link." 32 KiB = 32768 bytes, cut at a UTF-8 char boundary.
- "The adapter reads at most 64 KiB of the response body. It discards the rest." 64 KiB = 65536 bytes.
- "The `reqwest::Client` sets `connect_timeout` to the smaller of 5 s and `timeout_secs`. It
  follows no redirect (`redirect::Policy::none()`)."
- "From the SDK request it keeps only `content-type` and `content-encoding`. Then it adds the
  headers of the exporter's `headers_file`. It drops every other SDK header."
- `headers_file` refused names: "`content-type`, `content-encoding`, `content-length` and `host`".
  "An error names the file and the line number. It never shows the value."
- Layer flags: "`with_location(false)`, `with_threads(false)`, `with_tracked_inactivity(false)`,
  `with_error_events_to_status(false)` and `with_error_events_to_exceptions(false)`".
- Layer filter: "the Helikon target prefix `paigasus::core` and the host's target
  `paigasus_agent_host` at INFO. Every other target is off".
- `CONTENT_KEY_PREFIXES` (closed list, 12 entries): `gen_ai.prompt`, `gen_ai.completion`,
  `gen_ai.input.`, `gen_ai.output.`, `gen_ai.tool.call.`, `langfuse.observation.input`,
  `langfuse.observation.output`, `langfuse.trace.input`, `langfuse.trace.output`, `mlflow.span`,
  `input.value`, `output.value`. A key is content when it equals a prefix or starts with it.
- Metrics (C1, A1): `agent_host_trace_spans_dropped_total` (counter, labels `exporter`, `reason`
  in `queue_full` | `shutdown`) and `agent_host_trace_export_failures_total` (counter, label
  `exporter`). Both are primed at 0 for each configured exporter and each `reason`. No new alert.
- Failure log: "at most one warning for each exporter in 60 s, with the count since the last
  warning. The log line holds the exporter name and the HTTP status or the error class. It never
  holds a header value or the response body."

**SMA-912 merge order (Sven, 2026-12-10, after a reply from the SMA-912 session).** Phase 2 does not
wait for SMA-912 (R15). SMA-912 switches the workspace `reqwest` to its `rustls` feature and removes
every `ring` install. After that, `reqwest::Client::builder().build()` needs no install. Before that,
`reqwest` uses `rustls-no-provider`, and a client build without an install panics. So:
- If `rs/Cargo.toml` still gives `reqwest` the feature `rustls-no-provider` when Task 9 runs, the
  host `serve` adds ONE temporary install just before `paigasus_telemetry::init`, in the pattern of
  `main` today: `#[allow(deprecated)] let _ = rustls::crypto::ring::default_provider().install_default();`
  with the comment `// Temporary until SMA-912 merges: ADR-0029 removes every provider install.`
  The SMA-912 session removes it when it merges `main`. After that merge the line does not compile,
  so it cannot be missed.
- If SMA-912 is already in `main`, add no install at all.
- `paigasus-telemetry` never installs a provider and never depends on `rustls`, in both cases.

## Review Focus

1. **A `headers_file` from a Kubernetes secret or a Windows editor.** It can have CRLF line ends,
   a trailing empty line, or spaces around the value. A person expects it to load, with no `\r`
   in a header value. Task 1 pins this (`a_crlf_headers_file_parses`).
2. **Content with multi-byte UTF-8 across the 32 KiB cut.** A person expects a valid shorter
   string and no panic. Task 3 (`truncation_keeps_a_char_boundary`) and Task 7
   (`set_content_truncates_and_flags`) pin this.
3. **The three loopback forms and a look-alike host.** `http://localhost`, `http://127.0.0.1` and
   `http://[::1]` are loopback. `http://localhost.example.com` is not. A person expects only the
   first three to pass with `headers_file` or `capture_content`. Task 1 pins this
   (`only_a_loopback_host_may_use_plain_http_with_secrets`).
4. **A `traceparent` that is not a string, or that has the flags `00`.** A number or an object in
   the envelope gives no link and no error. Flags `00` give a link with the not-sampled flag.
   Task 2 (`the_parser_keeps_the_flags`) and Task 10 (`annotate_events` cases) pin this.
5. **A timer fire that the sampler drops.** With `sample_ratio = 0.0` the fire event must have no
   `traceparent` extension, so the run does not link to a trace that does not exist. Task 11 pins
   this (`an_unsampled_fire_writes_no_traceparent`).

## Spec section 8 (phase 2 rows) → tests

| Row | Test (task) |
|---|---|
| Primes (two trace counters) | `prime_trace_metrics_sets_every_series_to_zero` (9) |
| Root allow list | `a_child_of_an_allowed_root_reaches_only_the_exporters_that_list_the_root`, `a_root_in_no_list_reaches_no_exporter`, `the_sample_ratio_applies_to_allowed_roots_only`, `the_mask_survives_a_child_that_ends_before_its_root` (6); sampler unit tests (2) |
| Content strip | `content_reaches_only_the_exporter_that_opts_in` (7); `content_keys_are_removed_without_capture_content`, `every_string_value_is_cut_to_32_kib` (3) |
| Content not in the JSON log | `content_is_in_the_exported_span_and_not_in_the_json_log` (9) |
| Blocking exporter | `a_blocking_exporter_does_not_block_the_run_path` (6) |
| HTTP adapter | `the_request_goes_to_the_configured_endpoint_as_given`, `the_header_set_is_exact`, `a_server_that_never_answers_fails_within_the_timeout`, `a_dropped_export_aborts_the_request_task` (4); `the_otlp_request_decodes_and_carries_the_resource` (6) |
| No `OTEL_*` effect | `the_otel_variables_change_nothing` (6) |
| Config checks | the Task 1 refusal tests; `a_headers_file_error_names_the_line_and_not_the_value` (1); `a_backend_that_is_down_does_not_fail_init` (6) |
| `traceparent` | `a_valid_traceparent_parses`, `the_parser_refuses_bad_input` (2); `a_valid_traceparent_gives_a_link_with_attributes` (7) |
| Span tree | `a_run_with_a_tool_call_and_a_message_exports_the_span_tree`, `an_empty_claim_opens_no_span`, `the_run_status_follows_a_transient_class` (10) |
| Timer, compaction, outbox spans | `the_fire_event_carries_the_traceparent_of_the_fire_span`, `the_compaction_root_links_to_the_run`, `the_deliver_span_has_the_head_run_and_the_digest_size` (11) |
| Shutdown | `the_processors_shut_down_in_parallel_within_the_deadline` (6); `finish_awaits_the_shutdown_on_an_error` (9) |
| No `.enter()` | `the_source_holds_no_span_enter` (10) |
| No exporter configured | `init_with_no_exporter_returns_none` (6) |
| `RUST_LOG=warn` | `rust_log_warn_still_exports_spans` (9) |

---

## File map

`…` is `rs/crates/services/paigasus-agent-host`. `tel/` is `rs/crates/libs/paigasus-telemetry`.

| File | Change | Task |
|---|---|---|
| `tel/Cargo.toml`, `tel/moon.yml`, `tel/src/lib.rs` (new) | crate | 1, 3-7 |
| `tel/src/config.rs` (new) | config enum, boot checks, `headers_file` | 1 |
| `tel/src/sampler.rs`, `tel/src/traceparent.rs` (new) | `RootSampler`, mask, parser | 2 |
| `tel/src/filter.rs`, `tel/src/observer.rs` (new) | `FilteringProcessor`, observer, `ObservedExporter` | 3, 5 |
| `tel/src/http.rs`, `tel/src/error.rs` (new) | `TokioHttpClient`, `InitError` | 4 |
| `tel/src/provider.rs`, `tel/src/testing.rs` (new) | `init`, layer, `Telemetry::shutdown`, test capture | 6 |
| `tel/src/span.rs` (new) | span helpers | 7 |
| `rs/Cargo.toml`, `rs/Cargo.lock`, `rs/release-plz.toml`, `ci/affected-graph/run.sh` | registration | 1 |
| `rs/crates/libs/paigasus-logging/src/lib.rs`, `src/test_support.rs` | extra layer, JSON capture | 8 |
| `rs/crates/libs/paigasus-observability/src/names.rs` | two counters | 9 |
| `…/src/config.rs`, `…/agent-host.toml.example` | `[telemetry.traces]` | 9 |
| `…/src/adapters/telemetry.rs` (new), `…/src/adapters/mod.rs` | observer, primes | 9 |
| `…/src/main.rs` | init, layer, `finish`, primes, describe, content flag | 9, 10 |
| `…/Cargo.toml`, `…/moon.yml` | dependency, dev feature | 9 |
| `…/tests/trace_log_stack.rs` (new) | content not in JSON, `RUST_LOG=warn` | 9 |
| `…/src/application/worker/run.rs` | `claim_and_run`, root span, class, tokens | 10 |
| `…/src/application/worker/compaction.rs` | compaction root | 11 |
| `…/src/adapters/helikon/runner.rs`, `…/permissions.rs` | `TracerHandle`, metadata, content | 10 |
| `…/src/adapters/persistence/run_commit/commit.rs` | commit, attempt, outbox write spans | 10 |
| `…/src/adapters/persistence/scheduler.rs`, `…/src/adapters/timer_event.rs` | fire span, `traceparent` | 11 |
| `…/src/application/outbox_loop.rs` | deliver span | 11 |
| `…/tests/trace_tree_pg.rs`, `…/tests/no_span_enter.rs` (new) | span tree, `.enter()` ban | 10, 11 |
| `rs/.config/nextest.toml`, `…/tests/docker_inventory.rs` | registration | 9, 10 |
| `ops/observability/docker-compose.yml`, `ops/observability/tempo/tempo.yaml` (new) | Tempo | 12 |
| `ops/observability/grafana/provisioning/datasources/tempo.yml` (new), `grafana/dashboards/agent-host.json`, `README.md` | datasource, Traces row | 12 |
| `docs/ops/RUNBOOK-agent-host.md` | section 5 Traces, catalog rows | 13 |

---

### Task 1: The crate, the config enum and the boot checks

**Files:**
- Create: `tel/Cargo.toml`, `tel/moon.yml`, `tel/src/lib.rs`, `tel/src/config.rs`
- Modify: `rs/Cargo.toml` (`members`, `[workspace.dependencies]`), `rs/Cargo.lock`,
  `rs/release-plz.toml`, `ci/affected-graph/run.sh` (both `lockfile->all-lint` cases)

**Interfaces:**
- Produces (re-exported from `lib.rs`):
  - `pub struct TracesConfig { pub sample_ratio: f64, pub shutdown_timeout_secs: u64, pub exporters: Vec<ExporterConfig> }`
    with `Default` (1.0, 5, empty), `Deserialize`, `Serialize`, `Debug`, `Clone`, `PartialEq`,
    `#[serde(default, deny_unknown_fields)]`.
  - `#[serde(tag = "kind", rename_all = "snake_case")] pub enum ExporterConfig { Otlp(OtlpExporterConfig) }`
    with `pub fn name(&self) -> &str`.
  - `pub struct OtlpExporterConfig { pub name: String, pub endpoint: String, pub headers_file: Option<PathBuf>, pub extra_ca_bundle_path: Option<PathBuf>, pub capture_content: bool, pub root_spans: Vec<String>, pub timeout_secs: u64, pub max_queue_size: usize, pub max_export_batch_size: usize, pub scheduled_delay_ms: u64 }`
    with `#[serde(deny_unknown_fields)]` and the 7.2 defaults on each optional field.
  - `pub const DEFAULT_ROOT_SPANS: [&str; 3]`, `pub const MAX_EXPORTERS: usize = 32`.
  - `impl TracesConfig { pub fn validate(&self) -> Result<(), ConfigCheckError>; pub fn content_capture(&self) -> bool; pub fn exporter_names(&self) -> Vec<String> }`
  - `#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)] pub enum ConfigCheckError` (no
    `f64` in a variant: the host `ConfigError` derives `Eq`).
  - `pub fn read_headers_file(path: &Path) -> Result<SecretHeaders, HeadersFileError>`
  - `pub struct SecretHeaders(http::HeaderMap)` with `pub fn iter(&self) -> impl Iterator<Item = (&HeaderName, &HeaderValue)>`
    and a `Debug` that prints the header names only.
  - `#[derive(Debug, thiserror::Error)] pub enum HeadersFileError` (`Read { path }`,
    `Line { path, line: usize, reason: &'static str }`).

- [ ] **Step 0: Merge main and record the reqwest TLS feature.** Run `git fetch origin && git merge origin/main` (merge
  message `chore(repo): merge main into the SMA-798 branch (SMA-798)` with the trailer). Then run
  `grep -n '^reqwest = ' rs/Cargo.toml`, and record in the report which feature it holds
  (`rustls` or `rustls-no-provider`). Do not stop on either value. The value decides only the
  temporary host install of Task 9 (see "SMA-912 merge order").

- [ ] **Step 1: Scaffold the crate.** `tel/Cargo.toml`: name `paigasus-telemetry`, version
  `0.0.0`, the workspace keys as in `paigasus-logging/Cargo.toml`, `publish = false`, `[lints]
  workspace = true`, `[features] test-support = []`. Dependencies for this task only: `serde`
  (workspace, `derive`), `thiserror`, `url`, `http` (all `workspace = true`). Dev: `tempfile = "3"` and
  `figment = { workspace = true }` (the tests parse TOML with `Figment::from(Toml::string(..)).extract()`,
  as the host config does). `tel/moon.yml`: id `paigasus-telemetry-rs`,
  `layer: 'library'`, `language: 'rust'`, `fileGroups.upstreams: []` (copy the comment block of
  `paigasus-observability/moon.yml`). `rs/Cargo.toml`: add `"crates/libs/paigasus-telemetry"` to
  `members` (a literal path, A11) and
  `paigasus-telemetry = { path = "crates/libs/paigasus-telemetry", version = "0.0.0" }` to
  `[workspace.dependencies]`. `rs/release-plz.toml`: a `[[package]]` block with `release = false`,
  `publish = false`, `git_release_enable = false`. `ci/affected-graph/run.sh`: add
  `paigasus-telemetry-rs:lint` to both `lockfile->all-lint` lists, in sort order (before
  `paigasus-test-docker-rs:lint`).

- [ ] **Step 2: Write the failing tests** in `config.rs` `mod tests`. One test for each rule:

```rust
#[test] fn the_defaults_match_the_spec() {
    // toml: [[exporters]] kind="otlp" name="tempo" endpoint="http://localhost:4318/v1/traces"
    // assert sample_ratio 1.0, shutdown_timeout_secs 5, capture_content false,
    // root_spans == ["agent_host.run","agent_host.compaction","agent_host.timer.fire"],
    // timeout_secs 10, max_queue_size 2048, max_export_batch_size 512, scheduled_delay_ms 5000.
}
#[test] fn an_unknown_kind_or_key_is_refused() { /* kind="grpc" and an extra key both fail to parse */ }
#[test] fn a_duplicate_name_is_refused() {}
#[test] fn a_name_outside_the_pattern_is_refused() { /* "", 33×'a', "Tempo", "a.b"; 32×'a' passes */ }
#[test] fn an_unparsable_endpoint_is_refused() {}
#[test] fn a_scheme_other_than_http_or_https_is_refused() { /* "ftp://h/v1/traces" */ }
#[test] fn an_endpoint_with_userinfo_or_a_query_is_refused() { /* "http://u:p@h/x", "http://h/x?a=1" */ }
#[test] fn only_a_loopback_host_may_use_plain_http_with_secrets() {
    // with headers_file or capture_content: localhost, 127.0.0.1, [::1] pass;
    // 10.0.0.1 and localhost.example.com fail; https://remote passes; http://remote with neither passes.
}
#[test] fn an_empty_root_spans_is_refused() {}
#[test] fn a_timeout_out_of_range_is_refused() { /* 0 and 61 fail; 1 and 60 pass */ }
#[test] fn a_sample_ratio_out_of_range_is_refused() { /* -0.1, 1.1, NaN fail; 0.0 and 1.0 pass */ }
#[test] fn more_than_32_exporters_are_refused() { /* 33 fail, 32 pass */ }
#[test] fn the_queue_and_batch_sizes_are_checked() { /* queue 0, batch 0, batch > queue, delay 0 fail */ }
#[test] fn the_shutdown_timeout_is_checked() { /* 0 and 61 fail; 1 and 60 pass */ }
#[test] fn a_headers_file_error_names_the_line_and_not_the_value() {
    // file: "Authorization: Bearer ok\nx-key sk-secret-1\n"
    // err text contains the path and "line 2"; err text and {err:?} do not contain "sk-secret-1".
}
#[test] fn a_reserved_header_name_is_refused() { /* Content-Type, content-encoding, Content-Length, HOST */ }
#[test] fn an_invalid_header_value_is_refused() { /* "x-a: a\u{7}b" */ }
#[test] fn a_crlf_headers_file_parses() {
    // "Authorization: Bearer sk-lf-1\r\nlangfuse-project-id:  p1 \r\n\r\n" → 2 headers,
    // values "Bearer sk-lf-1" and "p1", no '\r'.
}
#[test] fn the_headers_debug_shows_names_only() { /* format!("{h:?}") has "authorization", not "sk-lf-1" */ }
#[test] fn content_capture_is_true_when_one_exporter_opts_in() {}
```

- [ ] **Step 3: Run the tests and see them fail.** Run
  `( cd rs && cargo nextest run -p paigasus-telemetry )` (no `--locked` on this first run, so that
  Cargo writes the new lock entries). Expected: FAIL (the items do not exist).

- [ ] **Step 4: Implement `config.rs`.** `validate` checks each exporter in order and returns the
  first error. Plan calls, beyond the spec list: `shutdown_timeout_secs` range 1 to 60;
  `max_queue_size` ≥ 1; `max_export_batch_size` 1 to `max_queue_size`; `scheduled_delay_ms` ≥ 1;
  `NaN` fails the ratio check. Parse `endpoint` with `url::Url::parse`. Loopback means
  `url.host()` is `Domain("localhost")`, or an IP address for which `is_loopback()` is true.
  `read_headers_file` rules: split on `\n`, strip one trailing `\r`, skip a line that is empty
  after `trim`, split at the first `:`, trim both parts, parse with `HeaderName::from_bytes` and
  `HeaderValue::from_str`, refuse the four reserved names (case-insensitive). Each error names the
  path and the 1-based line number, never the value. The `ConfigCheckError` messages name the key
  path, for example `exporters[1].timeout_secs must be 1 to 60`.

- [ ] **Step 5: Run the tests and clippy.** Run
  `( cd rs && cargo nextest run --locked -p paigasus-telemetry && cargo clippy --locked --all-targets -p paigasus-telemetry -- -D warnings )`.
  Expected: PASS, no warning.

- [ ] **Step 6: Prove the tests bite.** Delete the loopback check. See
  `only_a_loopback_host_may_use_plain_http_with_secrets` FAIL. Apply it again. Then delete the
  reserved-name check and see `a_reserved_header_name_is_refused` FAIL. Apply it again.

- [ ] **Step 7: Commit**

```bash
git add rs/crates/libs/paigasus-telemetry rs/Cargo.toml rs/Cargo.lock rs/release-plz.toml ci/affected-graph/run.sh
git commit -m "feat(rs): add paigasus-telemetry with the trace exporter config (SMA-798)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 2: The root sampler, the mask and the `traceparent` parser

**Files:**
- Create: `tel/src/sampler.rs`, `tel/src/traceparent.rs`
- Modify: `tel/src/lib.rs`, `tel/Cargo.toml` (add `opentelemetry` and `opentelemetry_sdk`)

**Interfaces:**
- Consumes: nothing from Task 1 except the crate.
- Produces (`#[doc(hidden)] pub mod pipeline` in `lib.rs` re-exports these until Task 6 wires them;
  Plan call, so that no item is dead code in between):
  - `pub struct RootSampler` with `pub fn new(root_spans: Vec<Vec<String>>, sample_ratio: f64) -> Self`
    (index = exporter index) and `impl opentelemetry_sdk::trace::ShouldSample`.
  - `pub const MASK_KEY: &str = "paigasus";`
  - `pub fn mask_of(state: &opentelemetry::trace::TraceState) -> u32` (0 when absent or not hex).
  - `pub fn parse_traceparent(value: &str) -> Option<opentelemetry::trace::SpanContext>` (remote, `TraceState::NONE`).
  - `pub fn format_traceparent(cx: &SpanContext) -> String` (`00-<32 hex>-<16 hex>-<2 hex>`).

- [ ] **Step 1: Write the failing tests.**

```rust
// sampler.rs
#[test] fn a_root_in_no_list_is_dropped() { /* name "nats_message" → Drop, TraceState::NONE */ }
#[test] fn a_root_gets_the_mask_of_the_exporters_that_list_it() {
    // lists: [["agent_host.run"], ["x"], ["agent_host.run","y"]] → RecordAndSample,
    // trace_state.get("paigasus") == Some("5")
}
#[test] fn the_ratio_applies_to_allowed_roots_only() {
    // ratio 0.0: allowed root → Drop. ratio 1.0: allowed root → RecordAndSample.
    // ratio 0.0 and a child of a sampled parent → RecordAndSample (the child follows the root).
}
#[test] fn a_child_copies_the_decision_and_the_trace_state_of_its_parent() {
    // sampled parent with "paigasus=2", child name "nats_message" → RecordAndSample, same state.
    // unsampled parent, child name "agent_host.run" → Drop.
}
#[test] fn the_mask_reads_lowercase_hex() { /* "ff" → 255, "zz" → 0, absent → 0 */ }
// traceparent.rs
#[test] fn a_valid_traceparent_parses() { /* "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01" */ }
#[test] fn the_parser_refuses_bad_input() {
    // uppercase hex; version "01"; zero trace id; zero span id; 54 and 56 chars;
    // extra field "…-01-xx"; missing dash; non-hex flags → all None.
}
#[test] fn the_parser_keeps_the_flags() { /* "-00" → !is_sampled(), "-01" → is_sampled(), is_remote() */ }
#[test] fn format_is_the_inverse_of_parse() {}
```

- [ ] **Step 2: Run and see them fail.** `( cd rs && cargo nextest run -p paigasus-telemetry )`
  (no `--locked`). Expected: FAIL to compile.

- [ ] **Step 3: Implement.** `should_sample` follows this rule exactly:

```rust
if let Some(cx) = parent_context.filter(|cx| cx.has_active_span()) {
    let parent = cx.span().span_context().clone();
    let decision = if parent.is_sampled() { RecordAndSample } else { Drop };
    return SamplingResult { decision, attributes: Vec::new(), trace_state: parent.trace_state().clone() };
}
let mask = self.lists.iter().enumerate()
    .filter(|(_, names)| names.iter().any(|n| n == name))
    .fold(0u32, |m, (i, _)| m | (1 << i));
if mask == 0 || Sampler::TraceIdRatioBased(self.ratio)
        .should_sample(None, trace_id, name, span_kind, attributes, links).decision != RecordAndSample {
    return SamplingResult { decision: Drop, attributes: Vec::new(), trace_state: TraceState::NONE };
}
let trace_state = TraceState::NONE.insert(MASK_KEY, format!("{mask:x}")).unwrap_or_default();
SamplingResult { decision: RecordAndSample, attributes: Vec::new(), trace_state }
```

  The root ignores any incoming `tracestate` (R13). The parser checks: length exactly 55; bytes 2,
  35 and 52 are `-`; version `00`; every other byte in `0-9a-f`; trace id and span id not all
  zero.

- [ ] **Step 4: Run and pass.** `( cd rs && cargo nextest run --locked -p paigasus-telemetry && cargo clippy --locked --all-targets -p paigasus-telemetry -- -D warnings )`.

- [ ] **Step 5: Prove the tests bite.** Replace the parent branch with `if false`. See
  `a_child_copies_the_decision_and_the_trace_state_of_its_parent` FAIL. Apply it again. Remove the
  uppercase check (accept `A-F`). See `the_parser_refuses_bad_input` FAIL. Apply it again.

- [ ] **Step 6: Commit** `feat(rs): add the root sampler and the traceparent parser (SMA-798)`.

---

### Task 3: The filtering processor and the observer trait

**Files:**
- Create: `tel/src/filter.rs`, `tel/src/observer.rs` (trait half)
- Modify: `tel/src/lib.rs`

**Interfaces:**
- Consumes: `mask_of` (Task 2).
- Produces:
  - `pub trait TraceExportObserver: Send + Sync + 'static { fn spans_dropped(&self, exporter: &str, reason: DropReason, count: u64); fn export_failed(&self, exporter: &str); }`
    (re-exported at the crate root; Plan call: the trait comes here, because the filter counts
    drops through it).
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)] pub enum DropReason { QueueFull, Shutdown }`
    with `pub const ALL: [Self; 2]` and `pub const fn as_str(self) -> &'static str` (`"queue_full"`, `"shutdown"`).
  - `pub const CONTENT_KEY_PREFIXES: [&str; 12]`, `pub fn is_content_key(key: &str) -> bool`.
  - `pub const MAX_ATTRIBUTE_VALUE_BYTES: usize = 32 * 1024;`
  - `pub fn truncate_utf8(value: &str, max: usize) -> &str`
  - `pub struct FilteringProcessor<P>` with
    `pub fn new(index: u32, name: Arc<str>, capture_content: bool, max_queue_size: usize, in_flight: Arc<AtomicUsize>, observer: Arc<dyn TraceExportObserver>, inner: P) -> Self`,
    `pub fn begin_shutdown(&self)`, `pub fn name(&self) -> &str`, and
    `impl<P: SpanProcessor> SpanProcessor for FilteringProcessor<P>`.

- [ ] **Step 1: Write the failing tests** (`filter.rs`, with a capturing inner processor and a
  counting observer in `mod tests`; build `SpanData` by hand with a `TraceState` mask):

```rust
#[test] fn a_span_without_the_bit_is_not_passed_and_not_counted() { /* mask "2", index 0 → inner 0 spans, observer 0 */ }
#[test] fn a_span_with_the_bit_is_passed() { /* mask "3", index 1 → inner 1 span, in_flight 1 */ }
#[test] fn content_keys_are_removed_without_capture_content() {
    // one key per prefix: gen_ai.prompt, gen_ai.completion, gen_ai.input.messages,
    // gen_ai.output.messages, gen_ai.tool.call.arguments, langfuse.observation.input,
    // langfuse.observation.output, langfuse.trace.input, langfuse.trace.output,
    // mlflow.spanInputs, input.value, output.value — on the span, on one event and on one link.
    // control key paigasus.run.id stays in all three places.
}
#[test] fn content_keys_stay_with_capture_content() {}
#[test] fn every_string_value_is_cut_to_32_kib() { /* 40000-byte value on span, event, link → 32768 bytes each */ }
#[test] fn truncation_keeps_a_char_boundary() { /* 32767 'a' + "é" → 32767 bytes, valid UTF-8 */ }
#[test] fn a_full_queue_drops_and_counts() { /* max 2, 3 spans → inner 2, observer queue_full 1 */ }
#[test] fn a_span_after_begin_shutdown_is_dropped_as_shutdown() {}
#[test] fn is_content_key_matches_equal_and_prefixed_keys() { /* "input.value" yes, "input.value.x" yes, "input" no */ }
```

- [ ] **Step 2: Run and see them fail.**

- [ ] **Step 3: Implement.** `on_end(span)` does the five steps of 7.2 in order: bit check
  (return, no count); strip content keys when `!capture_content` (span attributes,
  `span.events.events[*].attributes`, `span.links.links[*].attributes`); cut every
  `Value::String` and every string in `Value::Array(Array::String)` to
  `MAX_ATTRIBUTE_VALUE_BYTES`; if `shutting_down` → `spans_dropped(name, Shutdown, 1)`; take a
  slot with `in_flight.fetch_update(|n| (n < max).then_some(n + 1))`, on `Err` →
  `spans_dropped(name, QueueFull, 1)`; else `inner.on_end(span)`. `on_start`, `force_flush` and
  `shutdown_with_timeout` forward to `inner`. `on_end` never blocks.

- [ ] **Step 4: Run and pass**, with clippy.

- [ ] **Step 5: Prove the tests bite.** Remove the `fetch_update` slot check. See
  `a_full_queue_drops_and_counts` FAIL. Apply it again. Remove the strip on links only. See
  `content_keys_are_removed_without_capture_content` FAIL. Apply it again.

- [ ] **Step 6: Commit** `feat(rs): add the trace filtering processor and the export observer (SMA-798)`.

---

### Task 4: The `TokioHttpClient` adapter

**Files:**
- Create: `tel/src/http.rs`, `tel/src/error.rs`
- Modify: `tel/src/lib.rs`, `tel/Cargo.toml` (add `opentelemetry-http`, `reqwest`, `tokio`
  (`rt`, `time`), `bytes`, `async-trait`; dev: `axum`, `tokio` (`macros`, `rt-multi-thread`,
  `net`), `futures` (executor))

**Interfaces:**
- Consumes: `SecretHeaders` (Task 1).
- Produces:
  - `#[derive(Debug, thiserror::Error)] pub enum InitError` with, for now,
    `CaRead { path }`, `CaParse { path }`, `CaEmpty { path }`, `Client { exporter: String }`.
  - `pub struct TokioHttpClient` with
    `pub fn new(endpoint: url::Url, headers: SecretHeaders, extra_roots: Vec<reqwest::Certificate>, timeout: Duration, runtime: tokio::runtime::Handle, exporter: &str) -> Result<Self, InitError>`
    and `impl opentelemetry_http::HttpClient` (`async fn send_bytes(&self, request: http::Request<bytes::Bytes>) -> Result<http::Response<bytes::Bytes>, opentelemetry_http::HttpError>`).
  - `pub fn read_extra_roots(path: &Path) -> Result<Vec<reqwest::Certificate>, InitError>`
    (`Certificate::from_pem_bundle`; an empty bundle is `CaEmpty`; the roots ADD to the trust
    store through `ClientBuilder::tls_certs_merge`, as `adapters/outbox/webhook.rs:106` does).
  - `pub(crate) const MAX_RESPONSE_BODY_BYTES: usize = 64 * 1024;`
  - `pub(crate) fn connect_timeout(timeout: Duration) -> Duration` (`timeout.min(5 s)`).

- [ ] **Step 1: Write the failing tests** (`http.rs`, each on
  `#[tokio::test(flavor = "multi_thread", worker_threads = 2)]` with an axum server on
  `127.0.0.1:0`; call `send_bytes` from `tokio::task::spawn_blocking(move || futures::executor::block_on(..))`,
  so that the call runs as on the batch thread):

```rust
async fn the_request_goes_to_the_configured_endpoint_as_given() { /* endpoint …/api/public/otel/v1/traces; request URI "http://other/x" → server path "/api/public/otel/v1/traces", method POST */ }
async fn the_header_set_is_exact() {
    // SDK request headers: content-type: application/x-protobuf, x-sdk-extra: 1, authorization: Basic env.
    // headers file: Authorization: Bearer sk-lf-1 / langfuse-project-id: p1 / x-langfuse-ingestion-version: 4.
    // server header names == {host, content-length, accept, content-type, authorization,
    //   langfuse-project-id, x-langfuse-ingestion-version}; authorization == "Bearer sk-lf-1".
    // If reqwest 0.13.5 sends another transport set than {host, content-length, accept}, fix only
    // that part of the expected set; the assertion stays an equality.
}
async fn a_server_that_never_answers_fails_within_the_timeout() { /* timeout 1 s → Err, elapsed < 2 s */ }
async fn a_dropped_export_aborts_the_request_task() { /* drop the future after 100 ms; the server sees EOF on the socket within 1 s */ }
async fn the_response_body_is_capped_at_64_kib() { /* 200 with 1 MiB body → body.len() == 65536 */ }
async fn a_redirect_is_not_followed() { /* 307 to a second listener → status 307, second listener sees 0 requests */ }
fn a_spawn_after_the_runtime_stopped_is_an_error() { /* handle of a dropped runtime → Err, no panic */ }
fn the_connect_timeout_is_the_smaller_of_5_s_and_the_timeout() { /* 10 → 5, 3 → 3 */ }
```

- [ ] **Step 2: Run and see them fail.**

- [ ] **Step 3: Implement.** The `reqwest::Client`: `.redirect(Policy::none())`,
  `.connect_timeout(connect_timeout(timeout))`, `.no_proxy()` (Plan call: no proxy variable can
  move trace data), and `.tls_certs_merge(roots)` when `extra_roots` is not empty. A failed build
  is `InitError::Client { exporter }`. `send_bytes`: build the outgoing `HeaderMap` from the SDK
  request's `content-type` and `content-encoding` only, then every header of `SecretHeaders`;
  spawn on `runtime` a task that does `tokio::time::timeout(self.timeout, async { POST endpoint, read the body with chunk() up to MAX_RESPONSE_BODY_BYTES, then drop the response })`;
  hold the `JoinHandle` in a private `AbortOnDrop` guard whose `Drop` calls `abort()`; map a
  `JoinError`, a timeout and a reqwest error to `HttpError`. The error text never holds a header
  value or the body.

- [ ] **Step 4: Run and pass**, with clippy.

- [ ] **Step 5: Prove the tests bite.** Copy every SDK header instead of the two. See
  `the_header_set_is_exact` FAIL. Apply it again. Remove `abort()` from `AbortOnDrop::drop`. See
  `a_dropped_export_aborts_the_request_task` FAIL. Apply it again.

- [ ] **Step 6: Commit** `feat(rs): add the tokio HTTP client for OTLP export (SMA-798)`.

---

### Task 5: The observed exporter and the rate-limited failure warning

**Files:**
- Modify: `tel/src/observer.rs`, `tel/src/lib.rs`, `tel/Cargo.toml` (add `tracing`; dev:
  `paigasus-logging` with `features = ["test-support"]`), `tel/moon.yml` (`dependsOn:
  ['paigasus-logging-rs']`, upstreams `/rs/crates/libs/paigasus-logging/src/**/*` and
  `/rs/crates/libs/paigasus-logging/Cargo.toml`)

**Interfaces:**
- Consumes: `TraceExportObserver` (Task 3).
- Produces:
  - `pub struct ObservedExporter<E>` with
    `pub fn new(name: Arc<str>, inner: E, in_flight: Arc<AtomicUsize>, observer: Arc<dyn TraceExportObserver>) -> Self`
    and `impl<E: SpanExporter> SpanExporter for ObservedExporter<E>` (`export`,
    `shutdown_with_timeout`, `force_flush`, `set_resource` all forward).
  - `pub struct FailureWarnLimiter` with `pub fn new(interval: Duration) -> Self` and
    `pub fn on_failure(&self, now: Instant) -> Option<u64>`.
  - `pub fn error_class(error: &OTelSdkError) -> String`.

- [ ] **Step 1: Write the failing tests.**

```rust
#[tokio::test] async fn an_export_releases_its_slots_on_success_and_on_failure() { /* in_flight 5, batch of 3 → 2, both results */ }
#[tokio::test] async fn a_failed_export_is_counted() { /* observer.export_failed("tempo") once per failed batch */ }
#[test] fn the_failure_warning_is_rate_limited() {
    // t0 → Some(1); t0+1s..t0+5s (5 calls) → None; t0+61s → Some(6); t0+62s → None.
}
#[test] fn error_class_names_the_status_or_the_class() {
    // InternalFailure("HTTP export failed with status code: 401") → "status 401";
    // InternalFailure("HTTP export failed: network error") → "network"; Timeout(_) → "timeout";
    // InternalFailure("Authorization: Bearer sk-secret") → "export_error".
}
#[tokio::test] async fn the_warning_holds_no_secret() {
    // capture_logs(); exporter fails with InternalFailure("…Bearer sk-secret… body=xyz") →
    // one line with "trace export failed", "tempo", "failures=1"; no "sk-secret", no "xyz".
}
```

- [ ] **Step 2: Run and see them fail.**

- [ ] **Step 3: Implement.** `export`: `let n = batch.len(); let r = self.inner.export(batch).await; self.in_flight.fetch_sub(n, Ordering::AcqRel);`
  then on `Err(e)`: `observer.export_failed(&name)`, and when `on_failure(Instant::now())` gives
  `Some(count)`:
  `tracing::warn!(exporter = %name, failures = count, error = %error_class(&e), "trace export failed")`.
  `on_failure` counts every call; it returns `Some(count since the last warning, this one
  included)` for the first call and for the first call at least `interval` after the last
  warning; else `None`. The production interval is 60 s. The target of this line is
  `paigasus_telemetry`, which the OTel layer filter of Task 6 excludes, so the warning never
  becomes a span event.

- [ ] **Step 4: Run and pass**, with clippy.

- [ ] **Step 5: Prove the tests bite.** Log `%e` in place of `error_class(&e)`. See
  `the_warning_holds_no_secret` FAIL. Apply it again. Remove the `fetch_sub` on the failure path.
  See `an_export_releases_its_slots_on_success_and_on_failure` FAIL. Apply it again.

- [ ] **Step 6: Commit** `feat(rs): count and rate-limit failed trace exports (SMA-798)`.

---

### Task 6: The provider, `init`, the layer and the async shutdown

**Files:**
- Create: `tel/src/provider.rs`, `tel/src/testing.rs`
- Modify: `tel/src/lib.rs`, `tel/src/error.rs`, `tel/Cargo.toml` (add `opentelemetry-otlp`,
  `tracing-opentelemetry`, `tracing-subscriber`; dev: `opentelemetry-proto = { version = "=0.33.1", default-features = false, features = ["gen-tonic-messages", "trace"] }`, `prost` (workspace))

**Interfaces:**
- Consumes: everything from Tasks 1 to 5.
- Produces (crate root):
  - `pub type BoxedLayer = Box<dyn tracing_subscriber::Layer<tracing_subscriber::Registry> + Send + Sync>;`
  - `pub struct ServiceInfo { pub name: &'static str, pub version: &'static str }`
  - `pub struct Installed { pub telemetry: Telemetry, pub layer: BoxedLayer }`
  - `pub fn init(cfg: &TracesConfig, service: ServiceInfo, runtime: tokio::runtime::Handle, observer: Arc<dyn TraceExportObserver>) -> Result<Option<Installed>, InitError>`
    — `Ok(None)` when `cfg.exporters` is empty (no layer, no provider).
  - `pub struct Telemetry` with `pub async fn shutdown(self, deadline: Duration)`.
  - `InitError` gains `Headers(#[from] HeadersFileError)` and `Exporter { exporter: String }`.
  - `testing` module (`#[cfg(any(test, feature = "test-support"))] pub mod testing`):
    - `pub fn traces_config(exporters: &[(&str, &[&str], bool)]) -> TracesConfig` (name,
      `root_spans`, `capture_content`; endpoint `http://127.0.0.1:9/v1/traces`,
      `scheduled_delay_ms = 10`).
    - `pub fn capture_layer(cfg: &TracesConfig) -> (Capture, BoxedLayer)` and
      `pub fn capture(cfg: &TracesConfig) -> (Capture, tracing::subscriber::DefaultGuard)` (a
      thread-local `Registry` with the layer only).
    - `impl Capture { pub fn spans(&self, exporter: &str) -> Vec<FinishedSpan>; pub fn dropped(&self, exporter: &str, reason: DropReason) -> u64; pub fn failures(&self, exporter: &str) -> u64; pub fn into_telemetry(self) -> Telemetry }`
      (`spans` force-flushes every processor first).
    - `pub struct FinishedSpan { pub name: String, pub trace_id: String, pub span_id: String, pub parent_span_id: String, pub attributes: BTreeMap<String, String>, pub events: Vec<FinishedEvent>, pub links: Vec<FinishedLink>, pub status_error: bool, pub status_description: String }`,
      `pub struct FinishedEvent { pub name: String, pub attributes: BTreeMap<String, String> }`,
      `pub struct FinishedLink { pub trace_id: String, pub span_id: String, pub attributes: BTreeMap<String, String> }`.
      No OTel type in this public API, so the agent host tests need no OTel crate.

- [ ] **Step 1: Write the failing tests** (`provider.rs` `mod tests`, through `testing::capture`):

```rust
#[test] fn init_with_no_exporter_returns_none() {}
#[test] fn a_child_of_an_allowed_root_reaches_only_the_exporters_that_list_the_root() {
    // a: ["agent_host.run"], b: ["agent_host.compaction"]; root "agent_host.run" with child "c" →
    // a has 2 spans with one trace id, b has 0.
}
#[test] fn a_root_in_no_list_reaches_no_exporter() { /* root "nats_message" with a child → a and b empty */ }
#[test] fn the_sample_ratio_applies_to_allowed_roots_only() { /* ratio 0.0: allowed root → no spans; children too */ }
#[test] fn the_mask_survives_a_child_that_ends_before_its_root() { /* child closes first; both reach a */ }
#[test] fn the_span_limits_hold_a_full_claim() { /* 500 links + 600 events → 500 links, 600 events exported */ }
#[test] fn the_layer_adds_no_location_thread_or_timing_attributes() {
    // no attribute key starts with "code." or "thread.", and none is "busy_ns" or "idle_ns".
}
#[test] fn an_error_event_sets_no_status_and_no_exception() {
    // tracing::error!(error = "boom", "failed") in the span → status_error false, no event named "exception".
}
#[test] fn the_layer_filter_passes_only_the_two_targets() {
    // info span target "paigasus_agent_host::x" exported; target "paigasus::core::agent" exported;
    // target "reqwest" and target "paigasus_telemetry" not exported.
}
#[test] fn a_blocking_exporter_does_not_block_the_run_path() {
    // exporter whose export never returns; max_queue_size 4, batch 1; 20 roots in < 500 ms;
    // dropped(queue_full) == 16 and the in-flight count == 4 (the span inside the blocked export
    // still holds its slot).
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_processors_shut_down_in_parallel_within_the_deadline() {
    // two blocking exporters + one capturing; deadline 1 s → shutdown returns in < 2 s;
    // the capturing exporter has its spans.
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_backend_that_is_down_does_not_fail_init() { /* endpoint on a closed port → Ok(Some(_)) */ }
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_otlp_request_decodes_and_carries_the_resource() {
    // init against an axum server; one span; shutdown → body decodes as ExportTraceServiceRequest;
    // resource attributes are exactly service.name and service.version.
}
```

  And one file `tel/src/no_otel_env.rs` (`#[cfg(test)] mod no_otel_env;` in `lib.rs`), with one
  test, so that the variables stay in its nextest process:

```rust
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_otel_variables_change_nothing() {
    // SAFETY note, then set: OTEL_EXPORTER_OTLP_ENDPOINT, OTEL_EXPORTER_OTLP_TRACES_ENDPOINT (both
    // to a second listener), OTEL_EXPORTER_OTLP_HEADERS and OTEL_EXPORTER_OTLP_TRACES_HEADERS
    // ("x-env=1"), OTEL_EXPORTER_OTLP_TIMEOUT and _TRACES_TIMEOUT ("1"), _COMPRESSION and
    // _TRACES_COMPRESSION ("gzip"), _PROTOCOL and _TRACES_PROTOCOL ("grpc"), OTEL_BSP_MAX_QUEUE_SIZE
    // ("1"), OTEL_BSP_SCHEDULE_DELAY ("600000"), OTEL_BSP_MAX_EXPORT_BATCH_SIZE ("1"),
    // OTEL_BSP_EXPORT_TIMEOUT ("1"), OTEL_TRACES_SAMPLER ("always_off"), OTEL_TRACES_SAMPLER_ARG
    // ("0"), OTEL_SPAN_ATTRIBUTE_COUNT_LIMIT, OTEL_SPAN_EVENT_COUNT_LIMIT,
    // OTEL_SPAN_LINK_COUNT_LIMIT ("1"), OTEL_RESOURCE_ATTRIBUTES ("env.key=1"),
    // OTEL_SERVICE_NAME ("env-name"), OTEL_SDK_DISABLED ("true").
    // Then init (scheduled_delay_ms 50) and make one root with 3 attributes, 3 events, 3 links.
    // Assert within 5 s: the configured listener got the request and the second got none; no
    // x-env header; no content-encoding; content-type application/x-protobuf; the server delays
    // 200 ms and the export still succeeds (0 failures); the span has 3 attributes, 3 events,
    // 3 links; the resource is exactly service.name = the configured name and service.version.
}
```

- [ ] **Step 2: Run and see them fail.**

- [ ] **Step 3: Implement.** `init` calls `cfg.validate()` only as a guard (the host already
  validated). For exporter `i` (`ExporterConfig::Otlp`):
  1. `headers = cfg.headers_file.map(read_headers_file).transpose()?.unwrap_or_default()`;
     `roots = extra_ca_bundle_path.map(read_extra_roots)`.
  2. `SpanExporter::builder().with_http().with_http_client(TokioHttpClient::new(..)).with_endpoint(endpoint).with_timeout(Duration::from_secs(timeout_secs)).with_protocol(Protocol::HttpBinary).with_retry_policy(RetryPolicy::recommended()).build()`
     (section 11 resolved: `WithHttpConfig::with_retry_policy` exists in 0.33.1,
     `exporter/http/mod.rs:850`; Plan call: pin the documented default in code: 3 retries,
     100 ms initial delay, 1600 ms maximum, 100 ms jitter. A retry sleeps with
     `std::thread::sleep` on the batch thread, `retry.rs:19-27`, so it never blocks a run.)
     Do not call `with_headers` or `with_compression` (the `Compression` enum has no "none";
     no compression feature is compiled, so an env value is ignored, `exporter/mod.rs:258-283`).
  3. `in_flight = Arc::new(AtomicUsize::new(0))`;
     `ObservedExporter::new(name, otlp, in_flight.clone(), observer.clone())`.
  4. `BatchSpanProcessor::builder(observed).with_batch_config(BatchConfigBuilder::default().with_max_queue_size(q).with_max_export_batch_size(b).with_scheduled_delay(Duration::from_millis(d)).build()).build()`.
     Plan call: do not enable `experimental_trace_batch_span_processor_with_async_runtime`; its two
     setters are the only way to set `max_export_timeout` and `max_concurrent_exports`, and the
     sync processor does not read those two fields (`span_processor.rs:1045,1049`
     `#[allow(dead_code)]`).
  5. Call `bsp.set_resource(&resource)` on the owned processor before you wrap it (the SDK calls
     `set_resource(&mut self)` at build, `provider.rs:494`, and an `Arc` delegate cannot forward it).
  6. `Arc::new(FilteringProcessor::new(i, name, capture_content, q, in_flight, observer, bsp))`.
  The provider: `SdkTracerProvider::builder().with_sampler(RootSampler::new(lists, ratio)).with_span_limits(SpanLimits { max_events_per_span: 628, max_links_per_span: 500, max_attributes_per_span: 128, max_attributes_per_event: 128, max_attributes_per_link: 128 }).with_resource(Resource::builder_empty().with_service_name(name).with_attribute(KeyValue::new("service.version", version)).build())`
  plus one private `Delegate(Arc<FilteringProcessor<BatchSpanProcessor>>)` for each processor.
  `Delegate` forwards `on_start` and `on_end`; its `force_flush`, `shutdown_with_timeout` and
  `set_resource` do nothing, so a provider drop never blocks. The layer:
  `tracing_opentelemetry::layer().with_tracer(provider.tracer(service.name)).with_location(false).with_threads(false).with_tracked_inactivity(false).with_error_events_to_status(false).with_error_events_to_exceptions(false).with_error_fields_to_exceptions(false).with_error_records_to_exceptions(false).with_filter(Targets::new().with_target("paigasus::core", Level::INFO).with_target("paigasus_agent_host", Level::INFO))`,
  boxed. (Plan call: the last two flags are not in the spec list; `layer.rs:757,816` show that
  they also turn errors into exceptions, so R7 needs them off.)
  `Telemetry::shutdown`: call `begin_shutdown()` on every processor, then one
  `tokio::task::spawn_blocking(move || p.shutdown_with_timeout(deadline))` for each, in a
  `JoinSet`; await all; log a `warn` with the exporter name for each `Err`. Build `testing` on the
  same private `build` function with a capturing exporter in place of OTLP. After this step,
  remove the `#[doc(hidden)] pub mod pipeline` of Task 2 and make the modules private. The build
  must stay free of dead code.

- [ ] **Step 4: Run and pass**, with clippy. Also run
  `( cd rs && cargo tree --locked -p paigasus-telemetry -e features | grep -E 'opentelemetry[-_a-z]* feature "(reqwest|tls|rustls|grpc|internal-logs)' )`.
  Expected: no output.

- [ ] **Step 5: Prove the tests bite.** Replace the sampler with `Sampler::AlwaysOn`. See
  `a_child_of_an_allowed_root_reaches_only_the_exporters_that_list_the_root` FAIL. Apply it again.
  Remove the `with_resource` call. See `the_otel_variables_change_nothing` FAIL (the resource
  then holds `OTEL_RESOURCE_ATTRIBUTES`). Apply it again. Run the shutdown joins one after the
  other in place of the `JoinSet`. See `the_processors_shut_down_in_parallel_within_the_deadline`
  FAIL. Apply it again.

- [ ] **Step 6: Commit** `feat(rs): build the trace provider with one chain per exporter (SMA-798)`.

---

### Task 7: The span helpers and the content rule end to end

**Files:**
- Create: `tel/src/span.rs`
- Modify: `tel/src/lib.rs`

**Interfaces:**
- Consumes: `parse_traceparent`, `format_traceparent` (Task 2), `is_content_key`,
  `truncate_utf8`, `MAX_ATTRIBUTE_VALUE_BYTES` (Task 3).
- Produces (crate root; no OTel type in any signature, R11):
  - `pub const INPUT_KEY: &str = "langfuse.observation.input";`
  - `pub const OUTPUT_KEY: &str = "langfuse.observation.output";`
  - `pub const CONTENT_TRUNCATED_KEY: &str = "paigasus.content.truncated";`
  - `pub fn link_traceparent(span: &tracing::Span, traceparent: &str, attributes: &[(&'static str, String)]) -> bool`
    (true when a link was added).
  - `pub fn traceparent_of(span: &tracing::Span) -> Option<String>` (`None` when not sampled).
  - `pub fn set_content(span: &tracing::Span, key: &'static str, value: &str)`.
  - `pub fn set_metadata(span: &tracing::Span, key: &'static str, value: &str)`.
  - `pub fn add_event(span: &tracing::Span, name: &'static str, attributes: &[(&'static str, String)])`.
  - `pub fn set_error_status(span: &tracing::Span)` (status `Error` with an empty description, R7).

- [ ] **Step 1: Write the failing tests** (`span.rs`, through `testing::capture`):

```rust
#[test] fn a_valid_traceparent_gives_a_link_with_attributes() { /* one link, ids equal, cloudevents.event_id attr */ }
#[test] fn an_invalid_traceparent_gives_no_link() { /* returns false, links empty */ }
#[test] fn traceparent_of_a_sampled_span_has_its_ids() { /* "00-<trace>-<span>-01" equals the exported ids */ }
#[test] fn traceparent_of_a_dropped_span_is_none() {}
#[test] fn set_content_truncates_and_flags() {
    // 40000 bytes ending in multi-byte chars → value ≤ 32768 bytes, valid UTF-8, and
    // paigasus.content.truncated == "true"; a short value has no flag.
}
#[test] fn set_content_refuses_a_key_that_is_not_content() { /* key "paigasus.run.id" → attribute absent */ }
#[test] fn content_reaches_only_the_exporter_that_opts_in() {
    // exporters a (capture) and b (no capture), both list "r". In root "r": set_content(INPUT_KEY);
    // set_metadata(&span, "input.value", "m2") (a later setter with a content key); add_event with
    // gen_ai.prompt; link_traceparent with output.value; set_metadata("paigasus.x", "1") →
    // a has all four content keys; b has none of them; both keep paigasus.x.
}
#[test] fn add_event_and_metadata_go_to_otel_only() { /* exported; a fmt layer on the same registry sees neither */ }
```

- [ ] **Step 2: Run and see them fail.**

- [ ] **Step 3: Implement** each helper with `tracing_opentelemetry::OpenTelemetrySpanExt`
  (`add_link_with_attributes`, `context`, `set_attribute`, `add_event`, `set_status`).
  `set_content` returns without a write when `!is_content_key(key)`; it cuts the value to
  `MAX_ATTRIBUTE_VALUE_BYTES` and sets `CONTENT_TRUNCATED_KEY = true` when it cut. Content is
  never a `tracing` field.

- [ ] **Step 4: Run and pass**, with clippy.

- [ ] **Step 5: Prove the tests bite.** Remove the `is_content_key` guard in `set_content`. See
  `set_content_refuses_a_key_that_is_not_content` FAIL. Apply it again. Set `capture_content`
  to `true` for every `FilteringProcessor` in `build`. See
  `content_reaches_only_the_exporter_that_opts_in` FAIL. Apply it again.

- [ ] **Step 6: Commit** `feat(rs): add the span helpers for links, content and status (SMA-798)`.

---

### Task 8: `paigasus-logging` takes an extra layer

**Files:**
- Modify: `rs/crates/libs/paigasus-logging/src/lib.rs:13-34`, `src/test_support.rs`

**Interfaces:**
- Produces:
  - `pub type ExtraLayer = Box<dyn tracing_subscriber::Layer<tracing_subscriber::Registry> + Send + Sync>;`
    (the same type as `paigasus_telemetry::BoxedLayer`; `paigasus-logging` gets no new dependency).
  - `pub fn init_with_layer(service: &str, default_level: &str, extra: Option<ExtraLayer>)`;
    `init(service, default_level)` calls it with `None`.
  - `test_support::capture_json(default_level: &str, extra: Option<ExtraLayer>) -> (LogBuffer, tracing::subscriber::DefaultGuard)`
    — the production stack, thread-local, with the JSON layer on the buffer.

- [ ] **Step 1: Write the failing tests** (`lib.rs` `mod tests` and `test_support.rs` `mod tests`):

```rust
#[test] fn the_env_filter_applies_to_the_json_layer_only() {
    // extra = a layer that counts on_event calls; capture_json("warn", Some(extra)); info!("x") →
    // JSON text lacks "x"; the counting layer saw 1 event.
}
#[test] fn capture_json_writes_the_production_json_shape() {
    // capture_json("info", None); info_span!("s", k = 1).in_scope(|| info!("m")) → one line that
    // parses as JSON with fields.message == "m" and spans[0].name == "s".
}
```

- [ ] **Step 2: Run and see them fail.** `( cd rs && cargo nextest run --locked -p paigasus-logging --features test-support )`.

- [ ] **Step 3: Implement** one private
  `fn subscriber<W>(default_level: &str, extra: Option<ExtraLayer>, writer: W) -> impl tracing::Subscriber + Send + Sync where W: for<'a> MakeWriter<'a> + Send + Sync + 'static`
  that returns `registry().with(extra).with(fmt::layer().json().with_current_span(true).with_span_list(true).with_writer(writer).with_filter(env_filter(default_level)))`.
  `init_with_layer` uses it with `std::io::stdout` and `try_init`. `capture_json` uses it with a
  `LogBuffer` and `set_default`. Update the module docs of `lib.rs` and `test_support.rs` (the
  env filter is now per layer; `capture_json` is the production JSON format).

- [ ] **Step 4: Run and pass**, with clippy for `paigasus-logging`, `paigasus-iam`,
  `paigasus-gateway` and `paigasus-agent-host` (the three callers of `init` still compile).

- [ ] **Step 5: Prove the test bites.** Move `env_filter(..)` back to a global `.with(..)` on the
  registry. See `the_env_filter_applies_to_the_json_layer_only` FAIL. Apply it again.

- [ ] **Step 6: Commit** `feat(rs): let paigasus-logging take an extra tracing layer (SMA-798)`.

---

### Task 9: The agent host config, the counters, `init` and the shutdown on every exit

**Files:**
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs` (two constants near
  `AGENT_HOST_RUNS_TOTAL`, and `ALL`)
- Modify: `…/src/config.rs` (`Config` field, figment defaults near line 1370, `validate`,
  `ConfigError::Telemetry`), `…/agent-host.toml.example`
- Create: `…/src/adapters/telemetry.rs`; modify `…/src/adapters/mod.rs`
- Modify: `…/src/main.rs:148-405` (`serve`), `:827` (`describe_agent_host_metrics`), `:1-15` (doc)
- Modify: `…/Cargo.toml` (`paigasus-telemetry = { workspace = true }`; dev:
  `paigasus-telemetry = { workspace = true, features = ["test-support"] }`), `…/moon.yml`
  (`dependsOn` `paigasus-telemetry-rs`; upstreams `/rs/crates/libs/paigasus-telemetry/src/**/*`
  and `/rs/crates/libs/paigasus-telemetry/Cargo.toml`)
- Create: `…/tests/trace_log_stack.rs`; modify `…/tests/docker_inventory.rs` (`NON_DOCKER`)

**Interfaces:**
- Consumes: `paigasus_telemetry::{init, Installed, ServiceInfo, TracesConfig, ConfigCheckError, TraceExportObserver, DropReason, Telemetry}` (Tasks 1-6),
  `paigasus_logging::init_with_layer` (Task 8).
- Produces:
  - `names::AGENT_HOST_TRACE_SPANS_DROPPED_TOTAL = "agent_host_trace_spans_dropped_total"`,
    `names::AGENT_HOST_TRACE_EXPORT_FAILURES_TOTAL = "agent_host_trace_export_failures_total"`.
  - `pub struct TelemetryConfig { pub traces: paigasus_telemetry::TracesConfig }` (`Default`,
    serde `default`) and `pub telemetry: TelemetryConfig` on `Config`.
  - `ConfigError::Telemetry(paigasus_telemetry::ConfigCheckError)` (`#[error("telemetry.traces: {0}")]`).
  - `adapters::telemetry::MetricsTraceObserver` (`impl TraceExportObserver`) and
    `pub fn prime_trace_metrics(exporters: &[String])`.
  - `async fn finish(result: anyhow::Result<()>, shutdown: impl Future<Output = ()>) -> anyhow::Result<()>` in `main.rs`.

- [ ] **Step 1: Write the failing tests.**

```rust
// adapters/telemetry.rs (DebuggingRecorder, as outbox_loop.rs:1105 does)
#[test] fn prime_trace_metrics_sets_every_series_to_zero() {
    // ["tempo","langfuse"] → 4 dropped series (×queue_full, shutdown) and 2 failure series, all Counter(0); 6 in total.
}
#[test] fn the_observer_counts_drops_and_failures() {}
// config.rs
#[test] fn the_telemetry_section_defaults_to_no_exporter() {}
#[test] fn an_exporter_loads_from_the_toml_file() { /* Jail with [[telemetry.traces.exporters]] */ }
#[test] fn a_bad_exporter_fails_validate() { /* name "Bad" → Err(ConfigError::Telemetry(_)) */ }
// main.rs
#[tokio::test] async fn finish_awaits_the_shutdown_on_an_error() { /* flag set, Err returned unchanged */ }
#[tokio::test] async fn finish_awaits_the_shutdown_on_success() {}
// names.rs: extend the registration test with the two names.
```

  `tests/trace_log_stack.rs` (no Docker; add `"trace_log_stack"` to `NON_DOCKER`):

```rust
#[test] fn content_is_in_the_exported_span_and_not_in_the_json_log() {
    // (capture, layer) = testing::capture_layer(traces_config(&[("a", &["agent_host.run"], true)]));
    // (logs, _guard) = paigasus_logging::test_support::capture_json("trace", Some(layer));
    // span = info_span!(target: "paigasus_agent_host::test", parent: None, "agent_host.run",
    //   langfuse.observation.input = tracing::field::Empty);   // declared so that a regression shows
    // span.in_scope(|| info!("inside")); set_content(&span, INPUT_KEY, "MARKER-7c1"); drop(span);
    // Positive control: capture.spans("a")[0].attributes[INPUT_KEY] == "MARKER-7c1".
    // Check: !logs.text().contains("MARKER-7c1"), and logs.text() contains "inside".
}
#[test] fn rust_log_warn_still_exports_spans() {
    // SAFETY: own process under nextest. set RUST_LOG=warn; capture_json("info", Some(layer));
    // an INFO root "agent_host.run" → exported; the JSON text holds no line for it.
}
```

- [ ] **Step 2: Run and see them fail.**

- [ ] **Step 3: Implement.**
  - `names.rs`: help texts "Spans that a trace exporter dropped, labeled by exporter (a
    configured name) and reason (queue_full or shutdown)." and "Failed trace exports, labeled by
    exporter (a configured name)." Add both to `ALL` and to `describe_agent_host_metrics`.
  - `Config::validate` calls `self.telemetry.traces.validate()`.
  - `agent-host.toml.example`: a commented `[telemetry.traces]` block with the two exporters of
    spec 7.2.
  - `main.rs` `serve`: only when `rs/Cargo.toml` still gives `reqwest` the feature
    `rustls-no-provider`, add the temporary install of "SMA-912 merge order" just before
    `paigasus_telemetry::init`. A test in `main.rs` builds `init` with one exporter and proves that
    the client build does not panic.
  - `main.rs` `serve`: after `config.validate()?`, take
    `let deadline = Duration::from_secs(config.telemetry.traces.shutdown_timeout_secs)`; call
    `paigasus_telemetry::init(&config.telemetry.traces, ServiceInfo { name: "paigasus-agent-host", version: env!("CARGO_PKG_VERSION") }, tokio::runtime::Handle::current(), Arc::new(MetricsTraceObserver))?`;
    split `Installed` into `telemetry` and `layer`; call
    `paigasus_logging::init_with_layer("paigasus-agent-host", &config.log_level, layer)`. Move the
    rest of today's body into `async fn run(config: Config, metrics_handle…) -> anyhow::Result<()>`
    unchanged. `serve` ends with
    `finish(run(config).await, async move { if let Some(t) = telemetry { t.shutdown(deadline).await } }).await`.
    So the `?` exits, the boot-signal return (`main.rs:306`), the boot failure (`main.rs:312`) and
    the end after the drain (`main.rs:404`) all reach the one awaited shutdown (R5). Call
    `prime_trace_metrics(&config.telemetry.traces.exporter_names())` next to the other primes,
    when the recorder exists.
  - Update the step list in the `main.rs` doc comment (lines 1-15).

- [ ] **Step 4: Run and pass.** Unit tests, `trace_log_stack`, `names` tests, and clippy for the
  agent host with `--features test-model`.

- [ ] **Step 5: Prove the tests bite.** In `paigasus-telemetry::set_content`, replace the OTel
  write with `span.record(key, value)`. See `content_is_in_the_exported_span_and_not_in_the_json_log`
  FAIL (spec 8 bite proof). Apply it again. Remove `shutdown.await` from `finish`. See
  `finish_awaits_the_shutdown_on_an_error` FAIL. Apply it again. Remove the `increment(0)` for
  `reason = "shutdown"`. See `prime_trace_metrics_sets_every_series_to_zero` FAIL. Apply it again.

- [ ] **Step 6: Commit** `feat(rs): wire trace export into the agent host boot and shutdown (SMA-798)`.

---

### Task 10: The run spans, the Langfuse metadata, the content and the commit spans

**Files:**
- Modify: `…/src/application/worker/run.rs:125-176` (`serve`), new `claim_and_run`, `:186`
  (`run_claim`), `:592` (`count_run`)
- Modify: `…/src/application/worker/compaction.rs:209` (`compact` takes the run span; Task 11
  uses it — Plan call: change the signature here and drop the span at the end of `compact`, so
  that nothing is dead)
- Modify: `…/src/adapters/helikon/runner.rs:16-30, 133-155, 194-205`,
  `…/src/adapters/helikon/permissions.rs:224-228` and its six test callers
- Modify: `…/src/adapters/persistence/run_commit/commit.rs:86-110, 179`
- Modify: `…/src/main.rs:510` (`.with_content_capture(config.telemetry.traces.content_capture())`)
- Create: `…/tests/trace_tree_pg.rs`, `…/tests/no_span_enter.rs`
- Modify: `rs/.config/nextest.toml:241` (add `binary(trace_tree_pg)`),
  `…/tests/docker_inventory.rs` (`"no_span_enter"` in `NON_DOCKER`)

**Interfaces:**
- Consumes: `link_traceparent`, `add_event`, `set_content`, `set_metadata`, `set_error_status`,
  `INPUT_KEY`, `OUTPUT_KEY`, `testing::*` (Tasks 6, 7).
- Produces:
  - `enum ClaimRun { Empty, Failed(ClaimError), Ran { step: Step, span: tracing::Span } }` (private).
  - `async fn claim_and_run(&self, keeper: &LeaseKeeper, inbox: &InboxId, shutdown: &CancellationToken, started: Instant) -> ClaimRun`.
  - `fn run_span(claim: &Claim, inbox: &InboxId, claim_ms: u64) -> tracing::Span` and
    `fn annotate_events(span: &tracing::Span, events: &[InboxEvent])` (private, `run.rs`).
  - `pub(crate) async fn compact(&self, keeper: &LeaseKeeper, job: CompactionJob, shutdown: &CancellationToken, run_span: tracing::Span) -> CompactionStep`.
  - `HelikonAgentRunner::with_content_capture(self, on: bool) -> Self`.
  - `pub fn run_context(ctx, session, cancel, policy, tracer: TracerHandle) -> RunContext<RunCtx>`.

- [ ] **Step 1: Write the failing tests.**

  `run.rs` unit tests (pure, through `testing::capture`):

```rust
#[test] fn annotate_events_adds_one_event_per_inbox_event_and_links_valid_traceparents() {
    // 4 events: valid traceparent, uppercase traceparent, traceparent as a JSON number, none →
    // 4 "cloudevents.event" span events with cloudevents.event_id/_source/_type; 1 link with the
    // same three attributes.
}
#[test] fn the_run_class_sets_the_status() {
    // transient, deterministic, host_fault, discarded → status_error, empty description;
    // completed, stopped, screened, shutdown → no error. paigasus.run.class recorded once.
}
```

  `tests/no_span_enter.rs`:

```rust
#[test] fn the_source_holds_no_span_enter() {
    // walk CARGO_MANIFEST_DIR/src/**/*.rs; every line that contains ".enter()" is a finding;
    // assert the list is empty and print "file:line" for each.
}
```

  `tests/trace_tree_pg.rs` (`#![cfg(feature = "test-model")]`, Docker, `#[tokio::test]`
  current-thread so the thread-local capture sees every task). Build the rig from
  `support::soak::Rig` (the real `RunWorker`, `HelikonAgentRunner` and `PgRunCommitter`). Give the
  first turn a script that calls `send_message` once and then answers (see `script(1)` in
  `tests/outbox_e2e_pg.rs:66`). Exporters: `a` (default root spans, `capture_content = true`) and
  `b` (default root spans, no capture):

```rust
async fn a_run_with_a_tool_call_and_a_message_exports_the_span_tree() {
    // Insert one event with a valid traceparent and one with an invalid one; rig.serve().
    // Tree in `a` (one trace): root "agent_host.run" (parent id all zero) →
    //   child "invoke_agent <agent>" → "agent.turn" → descendants starting "chat " and
    //   "execute_tool send_message"; root → "agent_host.run.commit" → "agent_host.run.commit.attempt"
    //   (paigasus.commit.attempt = "1") → "agent_host.outbox.write" (paigasus.outbox.message_count = "1").
    // Root attributes: paigasus.claim.duration_ms parses as u64; run/inbox/thread/agent ids equal
    //   the rig's; paigasus.run.event_count "2"; paigasus.run.class "completed";
    //   paigasus.run.input_tokens and _output_tokens present; status not error.
    // Root: 2 "cloudevents.event" events, 1 link.
    // langfuse.user.id == the inbox principal PRN on the root and on "invoke_agent …";
    //   langfuse.session.id == the thread uuid on both.
    // `a` root has INPUT_KEY (contains the event text) and OUTPUT_KEY; `b` root has neither, and
    //   `b` has the same span names.
}
async fn an_empty_claim_opens_no_span() { /* no event; serve → NothingToClaim; no "agent_host.run" */ }
async fn the_run_status_follows_a_transient_class() { /* the scripted model fails as in worker_pg's transient case → class "transient", status_error, empty description */ }
async fn the_runner_sets_no_content_when_capture_is_off() { /* runner built without with_content_capture(true); `a` root has no INPUT_KEY */ }
```

- [ ] **Step 2: Run and see them fail.** `no_span_enter` passes today (no `.enter()` in `src/`);
  prove it bites in Step 5 instead.

- [ ] **Step 3: Implement.**
  - `serve`: replace the claim `match` with `claim_and_run`. `Empty` → the old `Ok(None)` release;
    `Failed(e)` → the old warn and `LeaseEnd::Dropped`; `Ran { step, span }` → the old step
    handling; `self.compact(&keeper, *job, shutdown, span)` when a job exists, else drop `span`.
  - `claim_and_run`: time `keeper.claim(..)` with `Instant`; on `Ok(Some(claim))` build
    `run_span`, call `annotate_events`, then `self.run_claim(..).instrument(span.clone()).await`.
    The span opens only on `Some` (R2).
  - `run_span`: `tracing::info_span!(parent: None, "agent_host.run", paigasus.claim.duration_ms = claim_ms, paigasus.run.id = Empty, paigasus.inbox.id = Empty, paigasus.thread.id = Empty, paigasus.agent.id = Empty, paigasus.run.event_count = claim.events.len(), paigasus.run.class = Empty, paigasus.run.input_tokens = Empty, paigasus.run.output_tokens = Empty)`,
    then record the run, inbox and thread uuids.
  - `annotate_events`: for each event, `attrs = [("cloudevents.event_id", ce_id), ("cloudevents.event_source", source), ("cloudevents.event_type", ce_type)]`;
    `add_event(span, "cloudevents.event", &attrs)`; when `event.envelope.get("traceparent")` is a
    JSON string, `link_traceparent(span, s, &attrs)`.
  - `run_claim`: record `paigasus.agent.id` (`agent.id.as_prn().canonical()`) on
    `Span::current()` after the resolve; record the two token fields where `usage` is computed.
  - `count_run(class)`: also record `paigasus.run.class` on `Span::current()` and call
    `set_error_status` for `transient`, `deterministic`, `host_fault` and `discarded`. Plan call:
    `stopped` leaves the status unset (the spec list omits it; it is a normal end).
  - `compact(.., run_span)`: for this task, `drop(run_span)` at the end; Task 11 moves it.
  - `runner.rs`: field `content_capture: bool` (default false) and `with_content_capture`. In
    `run`: `let span = Span::current();` `set_metadata(&span, "langfuse.session.id", &thread)`,
    `set_metadata(&span, "langfuse.user.id", &spec.principal.as_prn().canonical())`; build
    `TracerHandle::builder().with_session_id(thread).with_user_id(prn).with_tag("agent-host").build()`
    and pass it to `run_context`; when `content_capture`, `set_content(&span, INPUT_KEY, &spec.turn.events)`
    before `user_message` takes the turn, and `set_content(&span, OUTPUT_KEY, output)` for a
    `Completed` or `Stopped` end. In `flush`: the same two `set_metadata` calls and the same
    `TracerHandle`, no content (R15).
  - `permissions.rs`: `run_context` gets `tracer: TracerHandle`; the six test callers pass
    `TracerHandle::default()`.
  - `commit.rs`: wrap the body of `commit_record` in `.instrument(info_span!("agent_host.run.commit"))`;
    each `attempt` call in
    `.instrument(info_span!("agent_host.run.commit.attempt", paigasus.commit.attempt = attempt))`,
    and `set_error_status` on that span when the attempt returns `Err`; wrap `write_outbox` (line 179)
    in `.instrument(info_span!("agent_host.outbox.write", paigasus.outbox.message_count = r.outbox.len()))`.
  - `main.rs:510`: `.with_content_capture(config.telemetry.traces.content_capture())`.
  - Use `.instrument(..)` everywhere. Do not use `.enter()`.

- [ ] **Step 4: Run and pass.** The unit tests, `no_span_enter`, `trace_tree_pg` (with
  `PAIGASUS_REQUIRE_DOCKER=1`), `docker_inventory`, and the existing `worker_pg`, `flush_pg`,
  `permissions_done_when_pg` and `compaction_pg` binaries. Then clippy.

- [ ] **Step 5: Prove the tests bite.** Remove `.instrument(span.clone())` in `claim_and_run`.
  See the tree test FAIL (the commit spans become roots). Apply it again. Remove the
  `link_traceparent` call. See `annotate_events_adds_one_event_per_inbox_event_and_links_valid_traceparents`
  FAIL. Apply it again. Pass `TracerHandle::default()` in `runner.rs`. See the tree test FAIL on
  `langfuse.user.id` of "invoke_agent …". Apply it again. Add `let _g = tracing::Span::current().enter();`
  to `run.rs`. See `the_source_holds_no_span_enter` FAIL. Remove it.

- [ ] **Step 6: Commit** `feat(rs): trace each agent-host run from the claim to the outbox write (SMA-798)`.

---

### Task 11: The timer fire, compaction and outbox deliver spans

**Files:**
- Modify: `…/src/adapters/persistence/scheduler.rs:253-300` (`attempt`)
- Modify: `…/src/adapters/timer_event.rs:64` (`build_fire_event`) and its three test callers
- Modify: `…/src/application/worker/compaction.rs:209-287`
- Modify: `…/src/application/outbox_loop.rs:338-370` (the spawned send task) and its tests
- Modify: `…/tests/trace_tree_pg.rs`

**Interfaces:**
- Consumes: `traceparent_of`, `set_error_status`, `testing::*`, `compact(.., run_span)` (Task 10).
- Produces: `pub fn build_fire_event(timer: &Timer, fire_at: Timestamp, now: Timestamp, event_id: EventId, traceparent: Option<&str>) -> Result<NewInboxEvent, SchemaError>`.

- [ ] **Step 1: Write the failing tests.**

```rust
// timer_event.rs
#[test] fn a_traceparent_becomes_an_extension() { /* Some(tp) → envelope["traceparent"] == tp; None → no key */ }
// outbox_loop.rs (FakeQueue / FakeChannel of mod tests; testing::capture with root_spans ["agent_host.outbox.deliver"])
#[tokio::test] async fn the_deliver_span_has_the_head_run_and_the_digest_size() {
    // a digest claim with 3 items → one "agent_host.outbox.deliver" root: paigasus.outbox.kind "webhook",
    // paigasus.outbox.result "sent", paigasus.run.id == items[0].run, paigasus.outbox.digest_size "3";
    // no attribute key contains "subject" or "body"; no value equals an item subject or body.
}
#[tokio::test] async fn a_single_send_has_no_digest_size() {}
```

  In `tests/trace_tree_pg.rs`:

```rust
async fn the_compaction_root_links_to_the_run() {
    // rig and run count of the first rotate test of tests/compaction_pg.rs; exporter a lists
    // "agent_host.compaction" → one "agent_host.compaction" root whose links hold the trace and
    // span id of the run root of the same run; the Helikon flush spans are its descendants;
    // langfuse.user.id is set on it.
}
async fn the_fire_event_carries_the_traceparent_of_the_fire_span() {
    // a due timer (support::timer); PgScheduler::fire_due(1) → one "agent_host.timer.fire" root;
    // the inbox event envelope["traceparent"] == "00-<its trace id>-<its span id>-01".
}
async fn an_unsampled_fire_writes_no_traceparent() { /* sample_ratio 0.0 → envelope has no "traceparent" */ }
async fn a_pass_with_no_due_timer_opens_no_span() {}
```

- [ ] **Step 2: Run and see them fail.**

- [ ] **Step 3: Implement.**
  - `scheduler.rs` `attempt`: after the `SELECT … FOR UPDATE OF t SKIP LOCKED` returns a row
    (line 261-264), open `info_span!(parent: None, "agent_host.timer.fire", paigasus.timer.id = %ctx.id, paigasus.inbox.id = Empty)`.
    Move the rest of the function into a private `async fn fire_row(&self, txn, row, ctx, org, now, span: &Span) -> Result<Option<Fired>, Failure>`
    awaited with `.instrument(span.clone())`. Pass `traceparent_of(&span).as_deref()` to
    `build_fire_event`. Plan call: `set_error_status` on the span when `fire_row` returns `Err`.
    `fire_due` opens no span. A retried fire writes a new `traceparent`; the duplicate check
    compares type and data only (`inbox_repository.rs:147`), so that is not a mismatch.
  - `timer_event.rs`: `if let Some(tp) = traceparent { event.set_extension("traceparent", ExtensionValue::String(tp.to_owned()))?; }`.
  - `compaction.rs`: pass `run_span` into `try_compact`. In the `Decision::Compact` arm only:
    `let span = info_span!(parent: None, "agent_host.compaction", paigasus.run.id = %job.run.uuid(), paigasus.thread.id = %job.thread.uuid());`
    `span.follows_from(&run_span); drop(run_span);` then
    `self.compact_thread(..).instrument(span).await`. Every other arm drops `run_span`. Plan call:
    a compaction that does no work exports no `agent_host.compaction` root.
  - `outbox_loop.rs`: in the spawned task, open
    `info_span!(parent: None, "agent_host.outbox.deliver", paigasus.outbox.kind = kind.as_str(), paigasus.outbox.result = Empty, paigasus.run.id = Empty, paigasus.outbox.digest_size = Empty)`;
    record `paigasus.run.id` from `claim.items.first()`; record `digest_size = claim.items.len()`
    when `claim.digest_id.is_some()`; record `result` (`"refused"` for a refusal, else the
    `SendResult` variant: `"sent"`, `"transient"`, `"permanent"`, `"channel_fault"`); run the body
    with `.instrument(span)`. The span never holds `subject` or `body` (R13). It is not in the
    default `root_spans`.

- [ ] **Step 4: Run and pass**, plus `scheduler_pg`, `timer_wake_pg`, `outbox_dispatch_pg` and
  `compaction_pg`, then clippy.

- [ ] **Step 5: Prove the tests bite.** Pass `None` in place of `traceparent_of(&span)`. See
  `the_fire_event_carries_the_traceparent_of_the_fire_span` FAIL. Apply it again. Remove
  `follows_from`. See `the_compaction_root_links_to_the_run` FAIL. Apply it again. Remove the
  `digest_size` record. See `the_deliver_span_has_the_head_run_and_the_digest_size` FAIL. Apply it again.

- [ ] **Step 6: Commit** `feat(rs): trace timer fires, compactions and outbox sends (SMA-798)`.

---

### Task 12: Tempo in the local stack and the Traces row

**Files:**
- Modify: `ops/observability/docker-compose.yml`
- Create: `ops/observability/tempo/tempo.yaml`, `ops/observability/grafana/provisioning/datasources/tempo.yml`
- Modify: `ops/observability/grafana/dashboards/agent-host.json`, `ops/observability/README.md`

- [ ] **Step 1: Add Tempo.** Service `tempo`: image `grafana/tempo:<X.Y.Z>` (Plan call: the
  newest release tag that `docker pull` accepts on the day, written exactly; never `latest`),
  `command: ["-config.file=/etc/tempo.yaml"]`, `ports: ["4318:4318", "3200:3200"]`, volume
  `./tempo/tempo.yaml:/etc/tempo.yaml:ro`. `tempo.yaml`: `server.http_listen_port: 3200`;
  `distributor.receivers.otlp.protocols.http.endpoint: "0.0.0.0:4318"`; `storage.trace.backend: local`,
  `local.path: /var/tempo/traces`, `wal.path: /var/tempo/wal`. Datasource: name `Tempo`, uid
  `tempo`, type `tempo`, `access: proxy`, url `http://tempo:3200`, not default.

- [ ] **Step 2: Add the Traces row** at the bottom of `agent-host.json`: a `row` panel titled
  `Traces`, and one `table` panel (Plan call) with datasource `{ "type": "tempo", "uid": "tempo" }`
  and one target `{ "queryType": "traceql", "query": "{ name = \"agent_host.run\" }", "limit": 20 }`.
  Put both below the last panel (`gridPos.y` after the Tokens row). Keep panel ids unique.

- [ ] **Step 3: Verify.** Run
  `docker compose -f ops/observability/docker-compose.yml config -q`,
  `python3 -m json.tool ops/observability/grafana/dashboards/agent-host.json > /dev/null`,
  `( cd rs && cargo nextest run --locked --no-tests=pass -p paigasus-observability --test drift )`,
  then `docker compose -f ops/observability/docker-compose.yml up -d tempo` and
  `curl -s localhost:3200/ready` until it prints `ready`. Expected: all pass.

- [ ] **Step 4: Do the 7.6 check by hand.** Start the stack and the agent host with the scripted
  test model (runbook section 3), with one exporter `tempo` at
  `http://localhost:4318/v1/traces`. Send one event that makes the agent call a tool and write to
  the outbox. In Grafana, open the Traces row. Expected: one trace with the tree of spec 7.3,
  `paigasus.claim.duration_ms` on the root, and a `cloudevents.event` span event for the trigger.
  Write the exact commands that worked into the runbook in Task 13.

- [ ] **Step 5: Commit** `feat(repo): add Tempo and a Traces row to the local stack (SMA-798)`.

---

### Task 13: The runbook entry

**Files:**
- Modify: `docs/ops/RUNBOOK-agent-host.md` (section 2 catalog, section 3, section 5 "Traces")

- [ ] **Step 1: Write section 5.** Replace "Phase 2. Not yet available." with these subsections:
  - **5.1 Turn on trace export**: the `[telemetry.traces]` keys and the 7.2 defaults; the root
    allow list rule ("a span goes to exporter X only when the root of its trace is in X's
    `root_spans`"); `sample_ratio` applies to allowed roots only; no exporter means no OTel layer.
  - **5.2 What the host ignores**: no `OTEL_*` variable has an effect; no proxy variable has an
    effect (Plan call of Task 4).
  - **5.3 Langfuse**: the endpoint `<host>/api/public/otel/v1/traces`; the example
    `headers_file` copied verbatim from spec 7.2 (`Authorization: Bearer sk-lf-...`,
    `langfuse-project-id: <project id>`, `x-langfuse-ingestion-version: 4`); HTTP/protobuf only;
    a self-hosted Langfuse must be v3.22.0 or later; nobody tested this set against a server yet;
    a key rotation needs a restart (R15); `capture_content = true` is needed for input and output.
  - **5.4 Content and privacy**: the `CONTENT_KEY_PREFIXES` list; an exporter without
    `capture_content` gets none of these keys; the 32 KiB cap and `paigasus.content.truncated`;
    the principal id is metadata and goes to every exporter.
  - **5.5 Shutdown and the grace period**: `drain_for` plus `shutdown_timeout_secs` must fit in
    the termination grace period of the pod.
  - **5.6 Trace export counters**: what each counter means, that both are primed at 0, that no
    alert reads them yet, and what to check when they grow (backend reachability, `timeout_secs`,
    `max_queue_size`, the rate-limited `trace export failed` warning).
  - **5.7 See a trace locally**: the exact commands of Task 12 Step 4.
- [ ] **Step 2: Add the two counters** to section 2 as a new subsection "2.8 Trace export"
  (name, type, labels, meaning), and add Tempo to the stack steps of section 3.
- [ ] **Step 3: Verify.** `( cd rs && cargo nextest run --locked --no-tests=pass -p paigasus-observability --test drift )`
  passes (the runbook anchor check).
- [ ] **Step 4: Commit** `docs(repo): add the trace export runbook entry (SMA-798)`.

---

### Task 14: The repo gates

**Files:** only what a gate asks for (for example `rs/deny.toml` or a machete allowlist; see the
memory note on dependency waivers). Do not add a waiver for `openssl-sys` or `native-tls`.

- [ ] **Step 1: Dependency gates.** Run `moon run repo:deny repo:osv repo:machete`. Expected:
  PASS. A `multiple-versions` line is a warning only (`deny.toml:66`). A new license or advisory
  is a finding: fix it with a version choice, never with a broad waiver.
- [ ] **Step 2: The lockfile.** Run `( cd rs && cargo build --locked --workspace && git diff --exit-code Cargo.lock )`.
  Expected: no diff.
- [ ] **Step 3: The TLS shape.** Run
  `( cd rs && cargo tree --locked -p paigasus-telemetry -e normal -i openssl-sys )` and the same
  for `native-tls`: "did not match any packages". Run
  `( cd rs && cargo tree --locked -p paigasus-telemetry -e normal -i rustls )`: every path to
  `rustls` goes through `reqwest`, none through an `opentelemetry*` crate.
- [ ] **Step 4: Section 11.** Record in the PR body that `opentelemetry-otlp` 0.33.1 exposes
  `WithHttpConfig::with_retry_policy` (`src/exporter/http/mod.rs:850,890`) and that Task 6 sets
  `RetryPolicy::recommended()` in code.
- [ ] **Step 5: The registration gates.** Run `moon run repo:affected-smoke repo:input-liveness repo:observability-drift`.
  `repo:affected-smoke` needs system `/bin/bash` 3.2 on this Mac (root `CLAUDE.md`, "This
  development Mac only"). Expected: PASS, with A6 (upstreams) and A11 (literal members) green.
- [ ] **Step 6: The full graph.** Run the `moon ci` command between the `ci-targets` markers of the
  root `CLAUDE.md`. Re-run the gates that need another bash directly, as that file says.
- [ ] **Step 7: Commit** any gate fix as `fix(rs): <what> for the trace export dependencies (SMA-798)`.
