# SMA-1033 part 2: agents on the Responses API — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An agent on a model with `api_support` `RESPONSES` runs through `/v1/responses` of the gateway with `store: false` and its reasoning items.

**Architecture:** `gateway_model.rs` selects the OpenAI backend from `api_support`. The catalog serves every listed model, so the `ApiUnsupported` verdict goes away. The session store already keeps provider data.

**Tech Stack:** Rust (edition 2024), axum (fake gateway), Postgres testcontainers, Next.js consoles, buf.

**Spec:** `docs/superpowers/specs/2026-12-26-sma-1033-agent-host-responses-api-design.md`, sections 6–9. **Prerequisite:** the Helikon release of part 1 is on crates.io.

## Global Constraints

- Worktree `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-1033-agent-host-responses`, branch `feature/sma-1033-agent-host-responses-api`.
- Commits: `type(scope): subject`, max 100 characters for each line, no `#NNN` line in the body, last line `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`. No `--no-verify`.
- SPDX header on each new source file. Text for users is in Simplified Technical English.
- `BOTH`, `CHAT_COMPLETIONS` and no stored value stay on `/v1/chat/completions` (D2).
- `ERROR_REASON_MODEL_API_UNSUPPORTED` stays in the contract (D8). No gateway code change.
- No reasoning content and no key in a log line.
- Use `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Do not install host software. Do not `git reset` or amend.
- Before you add a Docker-gated test, know that it skips silently with no Docker. Check that it ran.

`AH` = `rs/crates/services/paigasus-agent-host`.

## Review Focus

- A turn with reasoning and a call but no text gives an assistant message with provider data only. The final output, the summary and the console transcript show no empty message. (Task 4)
- A thread that has rows from before the upgrade continues on a `RESPONSES` model. (Task 4)
- A model that changes from `BOTH` to `RESPONSES` and back during a thread. (Task 4)
- `RESPONSES` on an `openai_compatible` model: provider name, capabilities and route are correct. (Task 2)
- An agents console that is newer than its agent host still shows a clear text for `model-api-unsupported`. (Task 5)

---

### Task 1: Move to the Helikon release

**Files:** Modify `AH/Cargo.toml:72-78,177`, `rs/Cargo.lock`

- [ ] **Step 1: Set the exact pins** (`=`) to the published versions of the release: `paigasus-helikon` (now 0.14.6), `-providers-anthropic` (0.5.13), `-providers-openai` (0.6.13), `-sessions-testkit` (0.4.10). Update the lockfile with `cargo update -p <crate> --precise <version>` for these crates only.
- [ ] **Step 2: Check** that there is one `paigasus-helikon-core` in the lockfile, and re-check SMA-786 spec §6.9 as the comment at line 68 says. Read the changelogs of all versions between the old and new pins for changes that touch the host.
- [ ] **Step 3: Run** `cd rs && cargo nextest run --locked -p paigasus-agent-host`. Expected: PASS, with no change to a test. **Commit** `build(rs): update helikon to <version> for the agent host`.

---

### Task 2: The Responses route of the model

**Files:**
- Modify: `AH/src/adapters/helikon/gateway_model.rs` (module docs, `chat_base_url`, `openai_capabilities`, `build_model`, the 404 text of the probe)
- Test: the `tests` module of the same file

**Interfaces:**
- Produces: `pub(crate) fn openai_base_url(base_url: &str) -> String` (the new name of `chat_base_url`); `fn openai_capabilities(provider: AvailableProvider, responses: bool) -> ModelCapabilities`.

- [ ] **Step 1: Write the failing tests:**
  - `build_snapshot_sends_a_model_to_the_route_of_its_api_support`: extend `build_snapshot_sends_an_openai_model_to_the_chat_route_of_the_gateway` with `api_support`:

| Provider | `api_support` | Path | Body |
|---|---|---|---|
| OpenAi | `Responses` | `/v1/responses` | `store == false`, `include == ["reasoning.encrypted_content"]`, `max_output_tokens == 64` |
| OpenAiCompatible | `Responses` | `/v1/responses` | the same |
| OpenAi, OpenAiCompatible | `Both`, `ChatCompletions`, `None` | `/v1/chat/completions` | no key `store`, the limit field as today |

  Each Responses row also asserts the `Bearer` header, no `openai-organization` header and no `openai-project` header.
  - `the_openai_capabilities_follow_the_provider`: with `responses: true`, the value is the Chat value plus `reasoning`. `server_managed_state` is `false`.
  - In `build_snapshot_builds_anthropic_and_chat_by_provider`: a Responses model gives `provider()` `openai` or `openai_compatible`, and its name.
- [ ] **Step 2: Run** `cargo nextest run -p paigasus-agent-host gateway_model`. Expected: FAIL (path `/v1/chat/completions`).
- [ ] **Step 3: Implement.** `m.api_support == Some(ApiSupport::Responses)` selects `OpenAiModel::responses(name).store(false)`. All other builder calls are the same. The probe text becomes: `... agents on openai and openai_compatible models use /v1/chat/completions, which is always mounted, or /v1/responses, which needs [responses] enabled = true`.
- [ ] **Step 4: Run** again. Expected: PASS. **Commit** `feat(rs): call the responses route for responses-only models`.

---

### Task 3: Catalog and agent writes

**Files:**
- Modify: `AH/src/adapters/helikon/model_catalog.rs`, `AH/src/application/agents/{model_admission.rs,mod.rs,error.rs}`, `AH/src/adapters/http/agents/error.rs`, `AH/src/adapters/grpc/status.rs`
- Test: the same files, `AH/tests/agents_gateway_pg.rs:317`, `AH/tests/agents_grpc.rs:683` and the `GetAgentOptions` test after it

- [ ] **Step 1: Change the tests first:**
  - `a_responses_only_model_is_served`: `reasoner` is in `served_names()` and `names()`, and its verdict is `Served(Some(limits))`.
  - `a_model_that_changes_its_api_support_is_never_unknown`: both lists now serve `reasoner`. The reader asserts `Served`. Its doc comment says so.
  - Delete `a_responses_only_model_is_logged_once`.
  - `create_and_update_agent_with_a_responses_only_model_are_accepted`: create gives 201, update from `fast` to `reasoner` gives 200, and the row has the model `reasoner`.
  - gRPC `create_agent_with_a_responses_only_model_is_accepted`; `GetAgentOptions` gives `["fast", "gpt-4o", "large", "reasoner"]`. If the test model `reasoner` has too little room for the default policy, give it the room of `gpt-4o`.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement (D8).** Remove: the `allows_chat_completions` filter, the `responses_only` field and `log_responses_only`, `CatalogVerdict::ApiUnsupported`, `AdminError::ModelApiUnsupported`, its HTTP and gRPC mappings and their test rows. The match on `ErrorReason` in `status.rs:42` keeps its arm, because the reason stays in the contract. Correct the doc comments that name D9 or Chat Completions.
- [ ] **Step 4: Run** `cargo nextest run -p paigasus-agent-host` and `git grep -n "ApiUnsupported\|responses_only\|allows_chat_completions" -- rs/crates/services/paigasus-agent-host`. Expected: PASS, and only the `ErrorReason` arm. **Commit** `feat(rs): accept responses-only models for agents`.

---

### Task 4: Behaviour tests on the real adapters

**Files:**
- Create: `AH/tests/fixtures/openai/responses_tool_call_1.sse`, `responses_tool_call_2.sse`, `responses_text.sse`; update its `README.md`
- Modify: `AH/tests/support/fake_gateway.rs`, `AH/tests/support/session.rs`, `AH/tests/gateway_model_pg.rs`, `AH/tests/gateway_e2e_pg.rs`, `AH/tests/summary_pg.rs`, `AH/tests/approvals_resume_pg.rs`

**Interfaces:**
- Produces in `support/session.rs`: `register_listed_on(models: Vec<AvailableModel>, addr, read_timeout_ms) -> (ModelRegistry, GatewayProbe, TempDir)`. `register_models_on` calls it.
- Produces in `support/fake_gateway.rs`: the route `POST /v1/responses`, and `fn responses_fault(body: &Value) -> Option<&'static str>`.

Fixtures, in the event shapes of the recorded streams (`rs/crates/libs/paigasus-gateway-core/tests/fixtures/responses/recorded/`):

| File | Output items |
|---|---|
| `responses_tool_call_1.sse` | `rs_1` (`enc-1`), `fc_1` = `call_01`: `memory` `view` of `/memories`, all other properties `null`, with the keys in schema order and a space after each colon |
| `responses_tool_call_2.sse` | `rs_2` (`enc-2`), `fc_2` = `call_02`: the same call |
| `responses_text.sse` | `rs_3` (`enc-3`), `msg_1`, `phase: final_answer`, text `Hello, nice to meet you!` |

The terminal event has another `encrypted_content` (`enc-1-terminal`), as the real API does, and usage.

- [ ] **Step 1: Extend the fake gateway.** `responses_fault` refuses with 400: `store` that is not `false`; one `call_id` in two `function_call` items; a `function_call_output` with no earlier call; a `function_call` with no output; a `reasoning` item whose next non-reasoning item is not an assistant message or a `function_call`, or that has none. The request is recorded in each case. Test each rule and one good body in `gateway_model_pg.rs`: `the_fake_refuses_a_bad_responses_input`.
- [ ] **Step 2: Write the class tests** on the new route. Change `run_case` to take a small enum (`Anthropic`, `OpenAi`, `OpenAiCompatible`, `OpenAiResponses`) in place of `pb::ModelProvider`. Run the cases of the `openai_*` tests for `OpenAiResponses`, with the same `Want` and scope: 401, 403, 404, 400 and 413, context length, short and long 429, both `insufficient_quota` cases, 5xx, stall. Plus:
  - `responses_404_with_an_empty_body_pauses_only_the_model`: body `""`, scope `MODEL_SCOPED`.
  - `responses_mid_stream_upstream_error_is_a_host_fault`: the first frames of `responses_text.sse` up to the first text delta, then the text of `RESPONSES_TERMINAL_SSE_ERROR`. One request, scope `HOST_WIDE`, no final output. Add the file `responses_terminal.sse` to `paigasus-gateway/tests/fixtures/errors/` with a `compare(...)` line in `tests/error_fixtures.rs`, as `chat_terminal.sse` has, and read it from there.
- [ ] **Step 3: Write the replay tests** in `gateway_model_pg.rs`:
  - `responses_tool_turns_send_the_reasoning_items_back`: replies 1, 2, text. Three requests. The `input` of request 2 ends with `rs_1, call_01, output`. The `input` of request 3 is the `input` of request 2 plus `rs_2, call_02, output`. The values are `enc-1` and `enc-2`, not the terminal values. The `arguments` strings are byte-identical to the fixture. The run is completed with the text of the fixture, and the run has one final output with no empty message.
  - `the_next_run_sends_the_same_bytes`: a second run on the thread. The serialized `input` items of the last request of run 1 are a byte prefix of the `input` of run 2.
  - `memory_text_changes_only_its_own_part` (F10): the same with a memory file, so that the run has memory text. After you remove the memory part from both, the shared items are equal.
  - `rows_from_before_the_upgrade_still_work`: session rows with a Chat turn (text, call, result, no provider data), then a run on the Responses model. It completes, and the old call is in the `input`.
  - `a_thread_moves_between_responses_chat_and_anthropic`: Responses, Chat (the same model name, `BOTH`), Anthropic, Responses. The Chat and Anthropic bodies have no `encrypted_content`, `openai_responses` or `phase` at any depth (`object_keys` and the raw text). The last body has `enc-1` again.
- [ ] **Step 4: Write the approval test** in `approvals_resume_pg.rs`, `a_resumed_run_sends_the_reasoning_with_its_call`. Let `Rig::worker` take an optional `ModelRegistry`, and give it a Responses model on the fake gateway. Reply 1 is `responses_tool_call_1.sse` with the tool name `TEST_EXTERNAL_TOOL_NAME` and its arguments. The run defers, the approval arrives, and the resumed run sends `rs_1, call_01, output`. A second case has memory text.
- [ ] **Step 5: Write the summary test** in `summary_pg.rs`: `a_responses_summary_has_store_false`. The request goes to `/v1/responses`, has `store: false`, and the summary text is the text of the fixture.
- [ ] **Step 6: Write the binary test** in `gateway_e2e_pg.rs`: `the_real_binary_runs_a_responses_agent_with_two_tool_turns`, after the pattern of the OpenAI test, with `set_available_model_rows` and `api_support` `RESPONSES`. Path `/ai/v1/responses` for all three requests, `store: false`, `enc-1` in request 2, `enc-1` and `enc-2` in request 3 in order, `tools[].strict == true`. No `enc-` text and no key in the log.
- [ ] **Step 7: Run** `cargo nextest run -p paigasus-agent-host -p paigasus-gateway` with Docker on. Expected: PASS, and no "skipping" line for the new tests. Then remove `.store(false)`, run, and see the binary test fail. Put it back. **Commit** `test(rs): cover agents on the responses route`.

A failure here that needs a change in Helikon is a stop: report it to Sven, because it needs one more Helikon release.

---

### Task 5: Consoles

**Files:**
- Modify: `ts/apps/gateway-console/app/(console)/models/copy.ts:76`, `ts/apps/gateway-console/tests/unit/model-panel.test.tsx:338`
- Modify: `ts/apps/agents-console/app/_components/setup-copy.ts:18`, `ts/apps/agents-console/tests/unit/create-agent-form.test.tsx:79,131`, `ts/apps/agents-console/README.md:33`

- [ ] **Step 1: Change the expected texts in the tests**, then run them. Expected: FAIL.
  - Gateway console: `Select Chat Completions for a vendor that has no Responses API (for example vLLM or Ollama). Select Responses for a model that needs it for tool calls (for example GPT-6). Then agents and API clients of this model can use only the Responses route. An operator must turn this route on in the gateway.`
  - Agents console: `This agent host does not support models that support only the Responses API. Choose another model, or ask an admin to update the agent host.`
- [ ] **Step 2: Change the copy.** The failure case itself and its tests stay. The README of the agents console says that a `responses` model is offered.
- [ ] **Step 3: Run** `moon run gateway-console-ts:test agents-console-ts:test ts:lint ts:fmt` and the typecheck targets of both apps (use `moon query projects` for the exact ids). Expected: PASS. **Commit** `feat(ts): update the responses api texts of the consoles`.

---

### Task 6: Docs and the contract comment

**Files:**
- Modify: `docs/ops/RUNBOOK-model-credentials.md` (lines 235-236, 497, 854, 915-950, 964-974), `docs/ops/RUNBOOK-agent-host.md` (382-385, 415-425), `AH/README.md` (200, 208, 664-668)
- Modify: `contracts/proto/paigasus/common/v1/error.proto:635`, and the generated code

- [ ] **Step 1: Change the runbooks and the README.** Each bullet of spec section 7 gets its text. Section 13 of the model runbook gets a new part, "Set up a GPT-6 model for agents", with these steps: 1. Set `[responses] enabled = true` in the gateway, and restart it. 2. If API clients call this model on `/v1/chat/completions`, make a second model name with the same vendor model. 3. Set `api_support` to `RESPONSES` on the name for the agents. 4. Wait 30 seconds. 5. Make the agent. Section 13.2 loses the `RESPONSES` method and gets `disable the model`. It has a warning: agents that waited because of `RESPONSES` start after the upgrade.
- [ ] **Step 2: Say what an operator sees:** the pause of one model with 404 when the route is off (`agent_host_worker_models_paused`), the INFO line of Helikon for removed reasoning items and its fixed text, the limit with memory text (F10), and the rule for a changed vendor behind a name.
- [ ] **Step 3: Change the comment** of `ERROR_REASON_MODEL_API_UNSUPPORTED`: the gateway emits it; an agent host before this release also emitted it, with the metadata `model` and `api_support`. Read `contracts/CLAUDE.md`, run `buf format -w` and the generate task, and commit the generated files.
- [ ] **Step 4: Check** that no old text is left: `git grep -n -i "only the Responses API\|Agents use only Chat\|cannot use a model that supports only" -- docs/ops rs contracts ts ':!*CHANGELOG*'`. Expected: only the new console text and its tests. **Commit** `docs(repo): document agents on the responses api`.

---

### Task 7: Gates and PR

- [ ] **Step 1: Run the full gate command** between the `ci-targets` markers of the root `CLAUDE.md`. Read its section on the bash versions first, and run a gate again with the other bash before you call it red.
- [ ] **Step 2: Check the diff against the spec**, section by section. No debug code, no change outside the file lists of this plan.
- [ ] **Step 3: Stage 5** (`feature-factory:local-review`), **Stage 6** (PR `feat(rs): run agents on the responses api`, with the rollout order and the upgrade note of spec section 8), **Stage 7** (`feature-factory:coderabbit-loop`), then GATE 2.
- [ ] **Step 4: After the merge and the release**, send the versions to the homelab session with the rollout order: the gateway with `[responses] enabled = true`, the agent host, the consoles. The case of the issue (an agent on `gpt-6-luna` with the tool `memory`) runs there.
