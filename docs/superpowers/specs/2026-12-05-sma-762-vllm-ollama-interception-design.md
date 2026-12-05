# SMA-762: Tool interception against vLLM and Ollama upstreams — design

- Linear: SMA-762 (parent SMA-747). Related: SMA-749 (the rules), SMA-761.
- Date: 2026-12-05. Status: revised after the builder check and the spec challenge. Waiting for
  approval.
- Abbreviations: `GC` = `rs/crates/libs/paigasus-gateway-core`. `GW` =
  `rs/crates/services/paigasus-gateway`.

## 1. Intent

The gateway intercepts tool calls in OpenAI Chat Completions streams and bodies. The SMA-749
rules are strict and fail closed. They come from the OpenAI and Anthropic wire formats and from
what the client SDKs accept. Self-hosted users connect the gateway to vLLM or Ollama through
their OpenAI-compatible endpoint. A small difference in that wire format can block a legitimate
tool call in a stream, remove it with no notice, or return a 502 for a body.

This work records real vLLM and Ollama traffic, runs it through the production interceptor, and
gives each recording a verdict: accepted, not parsed, or rejected under named rules. Each rule
that fires gets a decision: relax it or keep it. The reason for each decision names the client
differential that relaxing would open. Sven approves each decision before any rule code changes.
The results go into a RUNBOOK section, so that an operator knows what to expect before they
connect the gateway to these servers.

## 2. Goals, non-goals, anti-goals

Goals:

- G1. Real captures from vLLM and from Ollama, streaming and non-streaming, for the request
  matrix in 5.2.
- G2. A manifest that records, for each capture, every rule that fired (with its record index
  and class) and the facts of the outcome under `block` and under `allow`. A test asserts all of
  it against the production `Interceptor`.
- G3. A decision for each rule that fires: relax or keep, with the reason and the client
  differential.
- G4. The decisions that Sven approves at the checkpoint (5.7) are implemented in this PR.
- G5. A record with tool data that the interceptor removes is never removed without a notice
  (5.6). Sven decided this on 2026-12-05.
- G6. The gateway logs the static rule name when a rule fires, so that an operator can match an
  alert to a RUNBOOK row (5.8).
- G7. A RUNBOOK section for operators (5.9).

Non-goals:

- Ollama's native API (`/api/chat`). The gateway speaks only the OpenAI wire format.
- Tool calls encoded in text that the server does not parse (SMA-749 spec, line 51). A capture
  where this happens gets the verdict `not_parsed` (5.4), and the RUNBOOK says that interception
  does not see such a call.
- vLLM's `/v1/responses` endpoint and Anthropic-format endpoints.
- The request side, for example a `tool_choice` that the gateway narrows before it forwards the
  request to vLLM or Ollama.
- A per-provider dialect switch in the gateway configuration.
- Any server in CI. CI only replays the recorded files.

Anti-goals (a failure even if the tests pass):

- A relaxation that lets a client SDK read a tool call differently from the gateway: a different
  choice, kind, name or arguments (invariant I1), or a call that only one side sees. The
  fail-closed property of SMA-749 is worth more than compatibility.
- A capture that is changed after the recording. A capture holds the raw bytes. The manifest
  holds the sha256 of each capture, and the test checks it.
- A relaxation that is wider than the observed shape.
- A body relaxation. No oracle reads a non-stream body, so nothing can prove that a body
  relaxation opens no differential. A rule that fires on a body is kept.

## 3. Constraints

- Capture host: `dgx1` (SSH alias), an NVIDIA DGX Spark: GB10, aarch64, 121 GB unified memory,
  Docker. Measured on 2026-12-05: dgx1 reaches Docker Hub, Hugging Face and the Ollama registry.
  Its cache holds `vllm/vllm-openai:nightly-aarch64` (about 5 months old) and the model
  `nvidia/Qwen3.6-35B-A3B-NVFP4`.
- Each server publishes its port only on loopback (`-p 127.0.0.1:<port>:<port>`). The capture
  script reaches it through an SSH local forward. Nothing on dgx1 is exposed to the network.
- No secret goes into the repository or into a recorded command (`HF_TOKEN` included). The local
  servers need no API key.
- Every new source file has an SPDX header. A capture file is data, not source, and has none.
- `.gitattributes` line 33 covers `GC/tests/fixtures/**/*.sse` with `-text`. Add a `-text` entry
  for `GC/tests/fixtures/openai/upstreams/**`, so that the `.json` body captures keep their raw
  bytes too.
- The SDK oracles are the three `OPENAI_RUNNERS` in `GC/tests/support/oracle.rs`: openai-python,
  openai-node and LangChain. They model the SDKs. Only openai-python is pinned to a version, and
  the conformance package in `py/packages/paigasus-gateway-conformance` pins `openai==3.60.0`.
  A model that does not read a new field passes it. So an oracle pass alone is not proof for a
  new shape (5.7).

## 4. Approaches

1. **A manifest with named rules (chosen by Sven on 2026-12-05).** A new `openai/upstreams/`
   fixture directory holds the captures and a `manifest.json`. A test asserts every rule name and
   the outcome facts for each capture. This is the only approach that proves which rule fired.
2. The existing directories. Accepted captures go into `openai/recorded/`, and rejected ones
   into `openai/malformed/` with a row in the table in `GC/tests/fixtures.rs`. This needs the
   least new code. The tests then see only `(malformed)`, so the rule name exists only in the
   RUNBOOK. Rejected for that reason.
3. The RUNBOOK only, with no new tests. This is the fastest. Nothing then stops a later change
   from breaking these servers without notice. Rejected for that reason.

## 5. Design

The work has two phases with a checkpoint between them:

- Phase A: capture, the test hook, the manifest, the outcome test and the silent-removal fix
  (5.1 to 5.6). No rule changes.
- Checkpoint (5.7): Sven approves each relax or keep decision.
- Phase B: the approved relaxations, the rule log (5.8) and the RUNBOOK (5.9).

### 5.1 Capture environment

- vLLM: the current `vllm/vllm-openai` release image for aarch64. If it does not start on the
  GB10, use the cached `nightly-aarch64` image, and the RUNBOOK says that the captures come from
  a nightly build that operators do not run. (My call: the upstream image, not the NVIDIA NGC
  vLLM container. The wire format comes from the vLLM Python code, so the vLLM version matters
  more than the packaging. The RUNBOOK names the version.)
- vLLM model: `nvidia/Qwen3.6-35B-A3B-NVFP4`, with `--enable-auto-tool-choice`, the tool parser
  that the model card names, and the reasoning parser that the model card names. The chat
  template is the model default, unless the model card names another one.
- Ollama: the current `ollama/ollama` image on dgx1, with GPU access, through
  `/v1/chat/completions`. The model is the Qwen3.6 model from the Ollama library if one exists.
  If not, use the nearest tool-capable Qwen3 model. The two servers can then use different
  models. Each server is a separate case, and the RUNBOOK does not compare them.
- After the capture, stop and remove the containers. Keep the images and the model files.

Provenance. The fixture README and the manifest record:

- for each server: the image digest, the server version, the model, the Hugging Face revision or
  the Ollama model digest (tags move), the chat template source, the tool parser, the reasoning
  parser, and the launch command with loopback ports and no secrets;
- for each capture: the request body (committed as `<capture file>.request.json`), the HTTP status, the
  run number, and the sha256 of the capture.

### 5.2 Request matrix

Each request sets `temperature: 0` and a fixed `seed`. Streaming requests set
`stream_options.include_usage`, except for one capture per server (see below). Non-streaming
requests do not send `stream_options`, because vLLM refuses it without `stream: true`. The
requests use the two existing `FUNCTIONS` in `capture.py`.

Scenarios. "Text" means text in `content`. Reasoning text does not count.

| Scenario | Prompt intent | Expected calls |
|---|---|---|
| `single_call` | one `get_weather` call | 1 |
| `parallel_calls` | the existing `PARALLEL` prompt | 4 |
| `text_only` | a question that needs no tool | 0 |
| `text_then_call` | text, then one call | 1 |
| `n2` (vLLM only) | `single_call` with `n: 2` | 1 in choice 0 |

Configurations:

| Server | `tool_choice` | Thinking | Scenarios | Modes |
|---|---|---|---|---|
| vLLM | `auto` | on (model default) | all five | stream and body |
| vLLM | `auto` | off | `single_call`, `parallel_calls` | stream and body |
| vLLM | `required` | on | `single_call`, `parallel_calls` | stream and body |
| vLLM | named (`get_weather`) | on | `single_call` | stream and body |
| Ollama | `auto` | on (model default) | the four that are not `n2` | stream and body |
| Ollama | `auto` | off | `single_call`, `parallel_calls` | stream and body |

(My call: the full scenario set only for the default operator setup, `auto` with thinking on.
The other configurations cover the two scenarios with tool calls. In recent vLLM releases,
`required` and a named function use guided decoding, which has its own streaming code. So these
two configurations reach a different code path.)

One more capture per server: `single_call`, `auto`, thinking on, streaming, without
`include_usage`. openai-python does not send `include_usage` by default, and the stream tail
changes without it.

Runs: three runs for each matrix cell. A script, `shape.py` (or an extension of the existing
`measure.py`), computes a wire-shape signature for each run: the sequence of record kinds and
the keys present, without text or argument values. Keep the first run of each cell. Also keep
each run whose signature differs from the kept one. An extra run gets the suffix `__r<n>`. If a
scenario does not occur in three runs (for example, the model makes one call where four were
asked), the README records this, as R5 in `openai/recorded/README.md` does. The capture is kept
and its `calls` field records what happened.

### 5.3 Capture tool

Extend `GC/tests/fixtures/openai/recorded/capture.py`. Do not write a new tool.

- `--base-url <url>`: the API root. The default stays `https://api.openai.com/v1`.
- When `--base-url` names a loopback host, no key is read and no `Authorization` header is sent.
  `request()` raises today when there is no key. `--key-file` stays required for the OpenAI
  default.
- A non-streaming mode that writes the raw body to `<stem>.json`.
- The new scenarios and the configuration options of 5.2 (`--tool-choice`, `--thinking on|off`,
  `--no-include-usage`, `--n`). How thinking is switched off depends on the server (for example,
  `chat_template_kwargs` for vLLM and `think` for Ollama). The builder confirms the switch for
  each server and records it in the README.
- Each run writes its request body to `<capture file>.request.json`. (Amended 2026-12-05, SMA-762
  Task 5: the file is named after the whole capture file name, for example
  `auto-think__single_call.sse.request.json`.)

### 5.4 Fixture layout and manifest

```
GC/tests/fixtures/openai/upstreams/
  README.md        provenance, how to record again, the run notes
  manifest.json    one entry per capture
  shape.py         the wire-shape signature (if not an extension of measure.py)
  vllm/<config>__<scenario>[__r<n>].{sse,json}
  vllm/<capture file>.request.json
  ollama/<config>__<scenario>[__r<n>].{sse,json}
  ollama/<capture file>.request.json
```

(Corrected 2026-12-05, final review: the request body is `<capture file>.request.json`, for
example `auto-think__single_call.sse.request.json`, not `<config>__<scenario>.request.json`.)

`<config>` names the configuration, for example `auto-think`, `auto-nothink`, `required`,
`named`, `auto-think-nousage`.

One manifest entry per capture:

```json
{
  "file": "ollama/auto-think__single_call.sse",
  "kind": "stream",
  "sha256": "…",
  "verdict": "reject",
  "calls": ["get_weather"],
  "rules": [
    { "record": 3, "class": "malformed", "rule": "object" }
  ],
  "block": {
    "stream_failure": true,
    "dropped_records": [3],
    "notices": ["malformed"],
    "aborted": false,
    "payload_identical": false
  },
  "allow": {
    "stream_failure": true,
    "dropped_records": [],
    "notices": [],
    "aborted": false,
    "payload_identical": true
  },
  "decision": "keep",
  "differential": { "client": "openai-python", "effect": "…" },
  "reason": "…"
}
```

- `kind`: `stream` or `body`.
- `verdict`: `accept` (no rule fired and the expected calls were decided), `not_parsed` (a tool
  scenario with zero calls in the tool-call fields, for example a tool parser that fell back to
  `<tool_call>` text), or `reject` (one or more rules fired).
- `calls`: the names of the calls that the gateway decided, in order. The test asserts them. This
  proves that `parallel_calls` really has four calls, and it detects a parser that fell back to
  text.
- `rules`: every rule that fired, in order, with the record index, the class (`malformed` or
  `deviation`) and the exact name. The class matters: for example, `long_identifier` is a
  `Deviation` in a stream and a `Malformed` in a body, and the class decides the path in the
  interceptor.
- `block` and `allow`: the facts of the run under each `on_failure` value. The fields above are
  the minimum. The builder may add a fact (for example `truncated` or `hold_limit`) if a capture
  needs it.
- For a body, `block` and `allow` are replaced by `parse_body`: `ok` or the error name.
  The gateway mapping is fixed: under `block` an error is the 502
  `tool-interception-malformed-response`, and under `allow` the body is forwarded unchecked
  (`GW/src/adapters/http/interception.rs:124-137`). One test in `GW` asserts this mapping with
  one rejected body capture.
- `decision`, `differential` and `reason`: required for each entry with `reject`. `decision` is
  `keep` or `relaxed` (after Phase B). `differential` names the client and the effect.

### 5.5 Tests

All stream assertions come from one run of the production `Interceptor`, with the production
splitter (`SseSplitter`), the production verdict flow and `Limits::defaults()`. There is no
second harness.

- **The test hook.** Change `StepError::Malformed` (`GC/src/protocol.rs:103`) to
  `StepError::Malformed(&'static str)`, so that the name survives (`From<Malformed>` at line 110
  drops it today). Add a `#[doc(hidden)] pub fn` on `Interceptor` that returns each
  `(record_index, class, rule)` it saw. `queued_bytes` is the precedent for a hidden accessor.
  The same data feeds the rule log in 5.8.
- **The manifest test** (`GC/tests/upstreams.rs`, new). For each stream capture, under `block`
  and under `allow`, with a decider that allows all: assert `rules`, the `block` or `allow`
  facts, and `calls`. For each `accept` capture: the output is payload-identical (D23 wording;
  D3 re-frames records, so the bytes can differ), no `RecordDropped` or `OnFailure` metric, and
  the three client oracles read the same calls. For a body capture: assert the `parse_body`
  result and `calls`.
- **A decider that blocks by position.** For each parallel capture, run once more with a decider
  that blocks the second call. Assert that the blocked call does not reach any client oracle and
  that the other calls do. `block_named` acts as allow-all on these captures, because their tool
  names do not start with `blocked_`.
- **Split points.** Use every split point for a capture up to 12 KiB, and the `split_points`
  helper (`GC/tests/fixtures.rs:688`) for a larger one. A thinking capture can have one chunk per
  token, and every split point is quadratic in the size.
- **Integrity and completeness.** The test checks the sha256 of each capture. It fails if a
  `.sse` or `.json` capture in `upstreams/` has no manifest entry, or an entry has no file. It
  ignores `README.md`, `manifest.json`, `*.request.json` and `*.py`.
- The existing `recorded_streams_pass_unchanged` requires at least one call. The new test does
  not reuse that check, because `text_only` has no call.

### 5.6 No tool-data record is removed without a notice

Decided by Sven on 2026-12-05.

2026-12-05 (checkpoint decision): the same change applies to the Anthropic Messages stream.
On the same day (controller sweep after that decision) it also applies to the OpenAI Responses
stream.

2026-12-05 (final review): a `Deviation` on a record that carries tool data now also gives the
notice. Before, the `Deviation` path opened no hold, so a deviating first tool-data record was
removed with no notice when no hold was open. Now it opens the same hold as a `Malformed` record,
in all three stream formats. The remaining limits are in SMA-749 § 11 and in
`docs/ops/RUNBOOK-tool-policies.md` section 13.

Today, in `GC/src/interceptor.rs:306-311`, a record that fails with `Malformed` while nothing is
held is removed and counted, and the stream does not fail. This happens under `block` and under
`allow`. If that record holds a complete tool call, the client gets `finish_reason:
"tool_calls"` and no call, and no notice. No unchecked call reaches the client, so this is fail
closed, but an agent loop can stop with no signal.

The change: a record that fails with `Malformed` and has a `tool_calls` or `function_call` key in
any choice's `delta` is a stream failure, as a `Deviation` is. Under `block`, the client gets the
`(malformed)` notice. The test uses a raw key scan of the record, not the classifier, because the
classifier is what failed.

Under `allow`, the failure today removes the failing record and passes the rest through
(`interceptor.rs:312-315` and `529-537`). If that record holds an argument fragment, the client
runs arguments that the model did not write. For example, a removed fragment `, "dry_run": true`
turns a dry run into a real run. The change (my call, the same class of defect as 5.6): under
`allow`, the failing record is forwarded as received, after the queued frames that are released.
SMA-749 § 5.3 says "the rest is forwarded as received", and this makes the failing record part of
"the rest".

Each change gets a unit test, a hand-built fixture in `make_fixtures.py`, a dated note in the
SMA-749 spec § 11, and an entry in the GC CHANGELOG (or the gateway CHANGELOG, where GC changes
are recorded). Existing negative tests are narrowed, never deleted.

### 5.7 Checkpoint: relax decisions

After Phase A, stop and show Sven a table: each rule that fired, the captures, the proposed
decision, the client differential, and the evidence. Change rule code only for rows that Sven
approves.

A rule is proposed for relaxing only if all of these hold:

1. The real capture is read by the pinned openai-python SDK in
   `py/packages/paigasus-gateway-conformance`, through the raw `create(stream=True)` loop and
   through the `.stream()` helper, and the result is a committed golden.
2. The LangChain model is re-checked against the current LangChain source, and the re-check is
   written in the decision. The openai-node model gets the same re-check.
3. `GC/tests/properties.rs` P1 stays green. The generator in `GC/tests/support/streams.rs` is
   extended to the relaxed shape and its neighbours.
4. The decider that blocks by position passes on every parallel capture.
5. A negative fixture sits next to the positive one: the nearest shape that must still fail.
6. The decision states the trust source of the field. A field that a tool parser fills from
   model text (for example `function.name` or `arguments`) is reachable by prompt injection. An
   envelope field (for example `object`) comes from server code. A relaxation of a field that the
   model controls needs a stronger reason.
7. The relaxation is limited to the observed shape.
8. It is a stream rule. A body rule is never relaxed (section 2, anti-goals).

A "keep" decision gets its reason and its differential in the manifest and in the RUNBOOK, with
the operator's options: for example, a server flag that changes the shape, or `on_failure =
"allow"` and what it does after 5.6.

The issue lists likely candidates: the `object` rule, `incomplete_arguments`,
`multi_choice_tool_calls` and `long_identifier`. These are hypotheses. Only the captures decide.
For `n2`, the expected rule is `multi_choice_tool_calls`, the known SMA-749 § 11 limitation. Its
expected decision is "keep".

Each approved relaxation gets a unit test, a hand-built fixture, a dated note in the SMA-749
spec § 11, and a CHANGELOG entry. Existing negative tests are narrowed, never deleted. A
relaxation changes the ADR-0027 core. If Sven asks for an ADR note at the checkpoint, the
relaxation waits for it.

### 5.8 The rule log

When a rule fires, the gateway logs one event with the static rule name and its class, for
example `rule="object" class="malformed"`. The core stays sans-IO: it returns the rule in its
data (the accessor in 5.5, or an action), and `GW` writes the log. The rule name is from a closed
set, so the log holds no content. The metric labels do not change. The RUNBOOK names the log
field. A `GW` test asserts the log event for one rejected capture.

### 5.9 RUNBOOK

Add § 13 "Tool interception with vLLM and Ollama upstreams" at the end of
`docs/ops/RUNBOOK-tool-policies.md`. Do not insert it after § 2: the alert rule
`ops/observability/prometheus/rules/gateway.rules.yml:88` and other documents link to § 12 by
number, and a new section before it would break those links.

§ 13 holds:

- The server versions, models, parsers and configurations that were tested, and the capture
  date. A statement that other versions, models or parsers were not tested.
- A table from the manifest: server, configuration, scenario, stream or body, verdict, rules,
  what the client sees under `block` and under `allow`, decision.
- For each kept rule: what the operator sees (the `(malformed)` notice, the metric, the log field
  of 5.8) and what they can do.
- The `not_parsed` case, and that interception does not see such a call.
- What `on_failure = "allow"` does after 5.6.

`docs/ops/RUNBOOK-anthropic-messages.md` § 5 (the malformed-records alert) gets a one-line link to
§ 13.

## 6. Left to the builder

- The exact Ollama model tag, the parser names from the model card, and the thinking switch for
  each server.
- The test helper structure, as long as 5.5 holds.
- The order of manifest entries, and extra outcome facts if a capture needs them.

## 7. Calls I made (for Sven to check)

- Ollama also runs on dgx1, not on the Mac.
- The upstream vLLM image, not the NVIDIA NGC container.
- One vLLM model with its model-card tool parser and reasoning parser.
- The request matrix in 5.2: the full scenario set only for `auto` with thinking on.
- Three runs per cell. A script decides which runs differ, so this is not a judgement.
- Under `allow`, the failing record is forwarded as received (5.6). This goes further than the
  silent-removal fix that Sven approved.
- The rule log in 5.8.
- The new RUNBOOK section is § 13.

## 8. Review changelog (2026-12-05)

Folded in from the builder check and the spec challenge (verdict: NEEDS REWORK):

- The outcome model was a single enum that did not match `interceptor.rs`. It is now facts for
  `block` and `allow`, every rule with its record index and class, and a separate body model.
- The rule names come from the production `Interceptor` through a hidden accessor, not from a
  second harness that steps `OpenAiStream` with its own verdicts.
- The tests use `Limits::defaults()`, the production splitter, bounded split points, and
  "payload-identical".
- The request matrix fixes `tool_choice` and thinking. Request bodies, seeds, model revisions,
  chat templates, parsers, HTTP status and sha256 are recorded.
- A `calls` field and the `not_parsed` verdict detect a parser that fell back to text.
- The relax gate requires the pinned SDK golden, the LangChain and openai-node re-checks, P1, a
  decider that blocks by position, a negative fixture and the trust source. Body relaxations are
  excluded. The oracle set is the three `OPENAI_RUNNERS`.
- The silent removal and the `allow` fragment removal are fixed (5.6).
- The rule log (5.8) lets an operator match an alert to a RUNBOOK row.
- The RUNBOOK section is § 13, so the § 12 alert link stays valid.
- `.gitattributes` covers the `.json` body captures. The completeness check names its file
  types. `capture.py` sends no key to a loopback host and no `stream_options` in a body request.
  One capture per server runs without `include_usage`.
- A relaxation narrows existing negative tests and never deletes them, and gets a CHANGELOG
  entry.
- Sven's answers: a checkpoint before any rule change (5.7), and the silent-removal fix in this
  PR (5.6).

Considered and not acted on:

- Generate the RUNBOOK table from the manifest by a script. The table is written once and
  reviewed. The structured `differential` field and the review are enough for one RUNBOOK
  section.
- The NVIDIA NGC vLLM container as the capture target. See 5.1.
- The request side (`allowed_tools` narrowing). Out of scope; see section 2.
