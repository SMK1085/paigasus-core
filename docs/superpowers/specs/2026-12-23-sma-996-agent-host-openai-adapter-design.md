# SMA-996: agents on OpenAI and OpenAI-compatible models

Status: approved 2026-12-24 (draft 2, after the spec challenge). Linear: SMA-996. Follows SMA-986 (BYOK),
spec `2026-12-21-sma-986-byok-org-models-design.md`, decision Q10.

## 1. Intent

After SMA-986, an agent can use only a model whose credential has the provider `anthropic`.
`CreateAgent` and `UpdateAgent` refuse an `openai` or `openai_compatible` model with
`model-provider-unsupported`. API clients can already call these models through the gateway.

This change lets an agent use `openai` and `openai_compatible` models. The agent host calls the
gateway in the OpenAI wire format.

Two OpenAI routes exist: Chat Completions (`/v1/chat/completions`) and Responses
(`/v1/responses`). Upstreams differ. Some OpenAI models work only on Responses (for example the
`-pro` and `-codex` models). Many compatible vendors (vLLM, Ollama, llama.cpp) work only on Chat
Completions. So each model records which routes its upstream supports. This is a fact about the
vendor, and both the gateway and the agent host obey it.

In this ticket, agents use only Chat Completions (D9). Helikon cannot send `store: false` or
request encrypted reasoning on Responses, and the gateway mounts `/v1/responses` only when an
operator enables it. A follow-up enables Responses for agents (§ 13).

## 2. Goals, non-goals, anti-goals

Goals:

- G1. An agent can use an active `openai` or `openai_compatible` model that its org can see and
  that works on Chat Completions with tools. A model that needs Responses for tool calls (for
  example GPT-6 without `reasoning_effort: none`) must be set to `RESPONSES` by the admin. The
  agent then gets the clear G4 refusal when it is written, not a failure at run time.
- G2. Each OpenAI-family model has a field that says which OpenAI routes its upstream supports.
  An org admin sets it in the API and in the gateway console.
- G3. The gateway refuses a route that the model does not support, with a clear 400 error, before
  it calls the upstream.
- G4. The agent host calls every OpenAI-family model on Chat Completions. It refuses an agent on a
  model that supports only Responses, with a clear 400 error.
- G5. No existing API client breaks.
- G6. A gateway answer has the same failure class for an OpenAI agent as for an Anthropic agent
  (§ 5.4.3). In particular, a gateway fault gives the attempt back (SMA-851 part F).

Non-goals:

- No cross-format translation in the gateway. An `anthropic` model stays on `/v1/messages`, and an
  OpenAI-family model stays on the OpenAI routes.
- No capability flags in IAM (parallel tool calls, vision, reasoning). The agent host sets the
  capabilities by provider (§ 5.4).
- No Responses route for agents (D9, follow-up in § 13).
- No server-side conversation state. The agent host never sends `previous_response_id`.
- No extended thinking or reasoning effort settings for agents.
- No change to the `scripted` test model.
- No new kill switch for OpenAI agents (D14).

Anti-goals (a failure even if it works):

- An existing API client that calls `/v1/responses` or `/v1/chat/completions` today gets an error
  after the change.
- The key of the agent host shows in a log line, a `Debug` output or an error text.
- One model that does not build or decode stops the host or the gateway from serving the other
  models.
- One misconfigured model pauses all agents (for example a gateway 404 that trips
  `HostFaultBreaker`).
- An agent turn stays stored at the vendor (`store: true`).
- A rotated or revoked agent-host key makes events fail for good.

## 3. Decisions

| # | Decision | Who |
|---|---|---|
| D1 | Each OpenAI-family model has a setting in IAM that selects the route (option C). Rejected: Chat Completions only (A), Responses by provider (B). | Sven |
| D2 | The setting is a fact about the upstream, not an instruction for the agent host. The gateway refuses an unsupported route, and the agent host obeys it (option ii). D9 limits agents to Chat Completions for now. Rejected: an agent-host-only hint (i). | Sven |
| D3 | An unset value means `BOTH`. Existing rows and a create with no value get `BOTH`. An admin sets `CHAT_COMPLETIONS` for a chat-only vendor (option a). Rejected: a default by provider (b). | Sven |
| D4 | The enum is `ModelApiSupport`: `UNSPECIFIED`, `CHAT_COMPLETIONS`, `RESPONSES`, `BOTH`. A yes/no flag cannot express "Responses only". | author |
| D5 | The agent host sets the model capabilities by provider, not by Helikon's table, because it sends the org model name and the table knows only vendor ids. | author |
| D6 | The OpenAI provider ignores the Anthropic cache hints. OpenAI caches a long prefix automatically. The `prompt_cache` policy of the agent has no effect on an OpenAI-family model. The docs say so. | author |
| D7 | An agent can change its model to another provider. The providers drop the provider data of another provider. A test proves this for both directions (§ 9). Known limit: a tool-call id of one vendor (`toolu_…`) goes unchanged to the other; a vendor that needs a fixed id format (for example Mistral models on vLLM) can refuse it. | author |
| D8 | The work ships as three stacked PRs, with a sub-issue for each of the first two (§ 10). | author |
| D9 | Agents use only Chat Completions in this ticket (option X). `CreateAgent` and `UpdateAgent` refuse a `RESPONSES`-only model with `model-api-unsupported`. Rejected: Responses for `RESPONSES`-only models after a Helikon patch (Y); prefer Responses plus a `classify.rs` change (Z). Reasons: Helikon sends no `store: false` on Responses (OpenAI's default is `true`) and no `reasoning.encrypted_content`; `[responses] enabled` is `false` by default, so a Responses call from an agent gets a 404. Chat Completions has `store: false` by default. | Sven |
| D10 | A gateway 400 (`model-api-unsupported`, `model-protocol-mismatch`, a bad body) ends only that run as `Deterministic`, as on the Anthropic path. It does not trip the breaker. § 5.4.3 has the full table. | author |
| D11 | A Helikon patch release of `paigasus-helikon-providers-openai` fixes three problems before PR 3 (§ 6). The OpenAI provider gives other `ModelError` variants than the Anthropic provider for the same gateway answer. It sends `max_tokens`, which OpenAI reasoning models refuse on Chat. Its builder derives a `Debug` that shows the key. Rejected: a wrapper in the agent host that re-classifies the provider's error text. That wrapper breaks without a compile error when Helikon changes its text, and it cannot fix `max_tokens`. | Sven, 2026-12-24 |
| D12 | A reader decodes `UNSPECIFIED` as "no value stored" and applies the same rule as IAM. An unknown enum value skips only that one model, with a warning (§ 5.1). | author |
| D13 | `PutModelRequest.api_support` is an `optional` field. An absent field keeps the stored value on an update and gives NULL (`BOTH`) on a create. So D3 holds, and an old client does not reset a `RESPONSES` model. | author |
| D14 | No kill switch. To stop the agents on one model, an admin moves those agents to another model, or sets the model to `RESPONSES` (agents then wait, API clients on Responses keep working). | author |
| D15 | A wrong value for `api_support` on write reuses `model-field-invalid` with `field: api_support`. No new code for this. `model-api-unsupported` is one new `ErrorReason`, shared by the gateway and the agent host. | author |

## 4. Approaches considered

- **A. Chat Completions for every OpenAI-family model.** Smallest change: no contract change. The
  gateway always mounts the route, and almost every compatible vendor supports it. But a
  Responses-only model cannot be used, and reasoning models lose their reasoning between turns.
- **B. Responses for `openai`, Chat Completions for `openai_compatible`.** No contract change and
  better reasoning on OpenAI models. But a compatible vendor that supports Responses (LiteLLM)
  cannot use it, and an OpenAI model that is chat-only cannot be expressed.
- **C. A per-model setting in IAM (chosen).** The most flexible, and the only one that expresses
  every upstream. It costs a contract change, an IAM migration, a console field and a gateway
  check.

## 5. Design

### 5.1 Contract (`contracts/proto/paigasus/iam/v1/models.proto`) and the shared rule

```proto
enum ModelApiSupport {
  MODEL_API_SUPPORT_UNSPECIFIED = 0;
  MODEL_API_SUPPORT_CHAT_COMPLETIONS = 1;
  MODEL_API_SUPPORT_RESPONSES = 2;
  MODEL_API_SUPPORT_BOTH = 3;
}
```

New field `api_support` on `Model`, `AvailableModel` and `RouteModel`, and `optional
ModelApiSupport api_support` on `PutModelRequest` (D13), each with the next free field number. The
change is additive, so `buf breaking` passes.

The rule has one home: `paigasus-iam-core::model_registry`. It holds an `ApiSupport` enum
(`ChatCompletions`, `Responses`, `Both`) and one function:

```rust
/// None = the field does not apply (anthropic).
fn effective_api_support(provider: ModelProvider, stored: Option<ApiSupport>) -> Option<ApiSupport>
```

- `anthropic` gives `None`, whatever is stored.
- An OpenAI-family provider gives the stored value, or `Both` when nothing is stored.

`ModelRow` and `RouteModel` (core types) hold the **stored** `Option<ApiSupport>`. Every read that
leaves IAM, and the gateway check, calls `effective_api_support`. On the wire, `None` is
`UNSPECIFIED`.

Decode rule for every reader (D12):

- `UNSPECIFIED` means "no value stored". The reader applies `effective_api_support` with its own
  provider. So an `anthropic` model with `UNSPECIFIED` is valid, and an old IAM that sends
  `UNSPECIFIED` for every model gives `BOTH` for the OpenAI family (G5).
- An unknown number (for example 99) skips only that model, with one warning that names the model.
  It never fails the whole route set (gateway, `model_source/iam.rs`) or the whole list (agent
  host, `adapters/iam/client.rs`). Do not copy `state_of` or `from_wire`, which fail the whole
  answer.

REST JSON: the field is `api_support`, with the values `chat_completions`, `responses` and `both`.
It is absent for an `anthropic` model.

### 5.2 IAM

- Migration `m0026`: add a nullable `api_support` column (text, with a `CHECK` on the three
  values) to the model table. No backfill: NULL means `BOTH` (D3).
- `PutModel`, gRPC and HTTP (`adapters/http/dto.rs`, `PutModelBody` gets `Option<…>`):
  - Absent (D13): on an update keep the stored value; on a create store NULL.
  - `UNSPECIFIED`: store NULL.
  - An `anthropic` credential and a set value other than `UNSPECIFIED`: refuse with
    `model-field-invalid`, `field: api_support` (D15).
  - An unknown number, or an unknown REST string: refuse with `model-field-invalid`.
  - Otherwise store the value.
- `ReplaceModelCredentialSecret` can change the provider of a credential. The stored value stays.
  The reads follow `effective_api_support`, so a change to `anthropic` hides the value and a
  change back shows it again.
- `ListModels` joins the provider of the credential, so that it can call `effective_api_support`.
  `ListAvailableModels` and `GetModelRoutes` return the field per § 5.1.
- `audit_detail` (`application/models/models.rs`) includes `api_support`.
- `model-api-unsupported` goes into `error.proto` and the shared error tables as one
  `ErrorReason` (D15), in the number range of the other model-registry codes.

### 5.3 Gateway

- `select_route` (`application/model_routes/select.rs`) gets the endpoint, not only the family.
  The OpenAI family splits into `ChatCompletions` and `Responses`.
- Check order: provider (`model-protocol-mismatch`), then credential state (403), then
  `api_support`. So a disabled credential keeps its 403. A mismatch gives 400
  `model-api-unsupported`, and the message names the routes that the model supports. The lookup
  counter gets a new outcome `api_unsupported`, primed at zero.
- `/v1/models` is not affected.
- Existing rows read as `BOTH`, so no current call changes (G5).

### 5.4 Agent host

#### 5.4.1 Catalog and agent writes

- `AvailableModel` gets `api_support` (decoded per § 5.1).
- `model_catalog.rs`: the serving filter accepts all three providers (with the existing limits
  check), except a `RESPONSES`-only model. That model stays in the full list, so `check_model` can
  name the reason. Log the skip only when the value of a model changes, not on every 30 s poll.
- `application/agents/mod.rs` `check_model`: no provider refusal for the three known providers.
  A `RESPONSES`-only model gives a new application error that maps to 400
  `model-api-unsupported` (gRPC `INVALID_ARGUMENT`), with the model name and the supported API in
  the metadata. The code `model-provider-unsupported` stays in the contract for a future provider;
  the doc comments change.
- `check_model` asks a port for the verdict (served, unknown, unsupported API), so the application
  layer stops importing the adapter types `ModelCatalog` and `AvailableProvider`.
- Run start: a model that became `RESPONSES` after the agent was written is treated as a model
  that is no longer served (the existing path). Its events wait. An operator finds them through
  the existing "model not served" signal, which the runbook names.

#### 5.4.2 The model

`gateway_model.rs` `build_model` dispatches on the provider:

- `anthropic`: as today.
- `openai` and `openai_compatible` with `CHAT_COMPLETIONS` or `BOTH`: `OpenAiModel::chat(name)`
  (D9).
  - Base URL: `format!("{}/v1", gateway.base_url.trim_end_matches('/'))`. The provider adds
    `/chat/completions` to the base, and `gateway.base_url` has no `/v1` and can hold a path
    prefix.
  - Auth: the gateway key as a Bearer token (`.api_key`).
  - The gateway HTTP client (no redirect, no proxy, the CA file).
  - The same `RetryingModel`, `RetryAfterCap` and `CanonicalRequest` wrappers.
  - Capabilities (D5), with `.with_capabilities`: `openai` gets streaming, tools and parallel tool
    calls; `openai_compatible` gets streaming and tools. Reasoning and server-managed state are
    not set.
  - The output limit field (§ 6 item 2): `max_completion_tokens` for `openai`, `max_tokens` for
    `openai_compatible`.
- The agent host never formats an OpenAI builder. The `Debug` test runs on the built model and on
  every error (§ 6 item 3).

#### 5.4.3 Failure classes (G6)

The table gives the `RunEnd` class for every gateway answer that an agent call can get. The OpenAI
row must equal the Anthropic row. A contract test renders each `GatewayError` with the real
gateway renderer (both envelopes), sends it through the real provider, and asserts the class.

| Gateway answer | Class |
|---|---|
| 401, 403 (key revoked or rotated, credential disabled) | host fault, the attempt goes back |
| 404 (route off, model not configured) | host fault |
| 400 (`model-api-unsupported`, `model-protocol-mismatch`, a bad body), 413 | deterministic, the thread stays open |
| context length exceeded | deterministic, the thread closes |
| 429 with a short `retry-after` | retried in the run |
| 429 with a long `retry-after` | host fault with back-off (`GatewayBackOff`) |
| 5xx, a transport error, the mid-stream `upstream-error` frame | host fault |
| `content_filter` refusal | deterministic |

`QuotaExceeded` (a budget refusal) is transient today for both providers. That is not new and is
out of scope (§ 11).

#### 5.4.4 Other

- The boot probe: the hint "set `[messages] enabled`" is out of date, because `/v1/models` is
  always mounted. The new warning text says that agents on `anthropic` models need
  `[messages] enabled`. Chat Completions is always mounted. The probe does not call a model route.
- Context window on `openai_compatible` vendors: compaction needs the usage of the last call, and
  a thread closes on `ContextLengthExceeded`. A vendor that ignores
  `stream_options.include_usage`, or that reports an overflow in another shape, can leave a thread
  stuck. This ticket does not add a fallback. The runbook states the requirement: the vendor must
  return usage on a stream. A test proves the behaviour with a stream that has no usage chunk, so
  the limit is known and recorded.
- Tool schemas: the Chat backend sends `strict: true` with a strict schema for every tool. The
  builder checks that every host tool schema passes the strict rules, and records which target
  vendors accept `strict`.
- Dependency: per D11, the OpenAI provider at the release of § 6. Its `helikon-core` and
  `reqwest` must stay compatible with the lockfile. It adds `async-openai` 0.43. `:deny`, `:osv`
  and `:machete` must pass; any exception is a decision for the PR review.

### 5.5 Consoles (`ts/`)

- Gateway console `model-form.tsx`: a select "Supported API" with the three values, shown only
  when the chosen credential is OpenAI-family. Default `BOTH`. The help line is: "Select Chat
  Completions for a vendor that has no Responses API (for example vLLM or Ollama). Select
  Responses for a model that needs it for tool calls (for example GPT-6). Agents cannot use a model
  that supports only Responses."
  - For an OpenAI-family credential, the form sends the field on every save.
  - For an `anthropic` or unknown credential, the form hides the select. It sends
    `UNSPECIFIED` when the stored row has a value, so that IAM clears it, and it leaves the field
    out when the row has none. A switch of the credential from OpenAI to Anthropic thus drops the
    value. A value that IAM already hides behind an Anthropic key is not visible to the console,
    so the console cannot clear it (§ 5.2).
- `model-sections.tsx`: the models table shows the value for OpenAI-family models. Remove the
  `anthropicOnly` copy (`copy.ts:12`).
- Agents console `create-command.ts`: map `MODEL_API_UNSUPPORTED` to a clear message, as
  `MODEL_PROVIDER_UNSUPPORTED` is mapped. Update `ts/apps/agents-console/README.md`.
- The test fake `ts/packages/paigasus-console-core/testing/model-world.ts` gets the field.

### 5.6 Docs

Update the texts that say that agents use only Anthropic models: the agent host README
(lines about `/v1/messages` and the gateway prerequisites), `agent-host.toml.example`,
`docs/ops/RUNBOOK-agent-host.md`, `docs/ops/RUNBOOK-model-credentials.md`, and the SMA-986 spec
(Q10 and § 5.6: add a "superseded by SMA-996" note). The runbook adds:

- Agents use only Chat Completions. A model set to `RESPONSES` cannot serve an agent.
- Set `CHAT_COMPLETIONS` for a vendor with no Responses API, so that API clients get a clear 400.
- Set `RESPONSES` for a model that needs Responses for tool calls (for example GPT-6).
- A compatible vendor must return usage on a stream.
- `PutModel` keeps the stored `api_support` when the field is absent.

## 6. Helikon prerequisite (D11)

A patch release of `paigasus-helikon-providers-openai` (in the Helikon repository, its own Linear
issue, which blocks PR 3):

1. HTTP error classes as the Anthropic provider gives them: an HTTP 400, 401, 403, 404 or 413 gives
   `ModelError::Rejected { status, error_type, message }`. `content_filter` stays `Refused`, and
   `context_length_exceeded` stays `ContextLengthExceeded`. An in-band stream error with the type
   `api_error` (the gateway's mid-stream `upstream-error` frame) gives `Unavailable`. Note: the
   Anthropic provider gives `Transport` for its in-band `api_error`, not `Unavailable`.
   `classify.rs` makes both a host fault, so the run class is the same.
2. A builder option for the output limit field on Chat: `max_tokens` (default, as today) or
   `max_completion_tokens`.
3. A `Debug` on `OpenAiModelBuilder` that writes `<redacted>` for the key.

If the release needs a newer `helikon-core` than 0.9.6, the agent host takes that core too. It is
a semver-compatible bump, but the core changes after 0.9.6 include permission and command-match
changes, so the full agent host suite must pass on it.

## 7. Rollout

Deploy order: IAM, then the gateway, then the consoles, then the agent host.

| Skew | Effect |
|---|---|
| New gateway, old IAM | Every model reads `UNSPECIFIED`, so the OpenAI family is `BOTH` (D12). No change. |
| New console, old IAM | gRPC drops the field; the REST API refuses it (`deny_unknown_fields`). Deploy IAM first. |
| New agent host, old IAM | All OpenAI-family models are `BOTH`; agents can use them on Chat. |
| Old agent host, new IAM | OpenAI agents cannot be written; nothing changes for Anthropic agents. |

Rollback: the gateway, the console and the agent host roll back alone. IAM does not. An old IAM
does not start on a database that holds the new migration. The operator must first drop the column
and delete the migration row (`docs/ops/RUNBOOK-model-credentials.md`, section 4.6). The stored
values are lost. An old agent host does not serve OpenAI models, so the events of OpenAI agents wait
until the new host returns.

## 8. Constraints

- Edition 2024, rust-version 1.95, SPDX headers, conventional commits with a workspace scope.
- The key rules of `gateway_model.rs` apply to the new provider (§ 5.4.2).
- The new proto fields need the codegen for Rust, Python and TypeScript, and `pyo3-stub-drift`
  and the codegen-drift gate must pass.
- The full gate graph of the root `CLAUDE.md` runs before each push.

## 9. Tests (what must be proven)

- iam-core: `effective_api_support` for every provider × stored value.
- IAM: the migration; the write rules of § 5.2 (absent on create and update, `UNSPECIFIED`,
  `anthropic` refusal, unknown number); NULL reads as `BOTH`; a provider change of the credential;
  the field in all four reads; the audit detail.
- Gateway: each of the 3 values × 2 routes; the check order (a disabled credential on the wrong
  route gets 403); the new error code and counter outcome; an existing row (NULL) works on both
  routes; an `anthropic` `RouteModel` with `UNSPECIFIED`; an old-IAM answer (all `UNSPECIFIED`);
  the value 99 skips one model only.
- Agent host:
  - The decode rule: `UNSPECIFIED`, old IAM, the value 99 (one model skipped, the list served).
  - `build_snapshot` builds Anthropic for `anthropic` and Chat for the two OpenAI providers.
  - A fake gateway with `/v1/chat/completions` (extend `tests/support/fake_gateway.rs`). One
    end-to-end run with a tool call and a tool result, through the real binary
    (`gateway_e2e_pg.rs`). The base URL works with a path prefix and with a trailing slash.
  - The body: the org model name, the Bearer key, canonical key order (R11a for the new
    provider), no `store: true`, and the right output limit field per provider.
  - The § 5.4.3 contract test, every row.
  - A `RESPONSES`-only model: `CreateAgent` and `UpdateAgent` give 400 `model-api-unsupported`;
    the catalog does not serve it, and logs it once.
  - A stream with no usage chunk (the recorded limit of § 5.4.4).
  - D7: a thread with Anthropic turns continues on an OpenAI model, and the reverse.
  - `CreateAgent` accepts an OpenAI-family model (the old refusal tests change).
  - No key in the `Debug` of the built model or of any error.
- Consoles: the form shows the select only for OpenAI-family credentials, sends the field for
  them, and leaves it out for `anthropic`; the agents console maps the new reason.

## 10. Delivery

Three stacked PRs. Linear links a PR to an issue by the branch name, and project memory records
two cases where a parent issue closed early. So:

1. Contracts, iam-core, IAM and the gateway check (§ 5.1–5.3): its own sub-issue of SMA-996 and a
   branch with that sub-issue's key.
2. Consoles (§ 5.5): its own sub-issue and branch.
3. Agent host and docs (§ 5.4, § 5.6): the branch `feature/sma-996-…`. It needs the Helikon
   release of § 6.

After each merge, check the state of SMA-996 in Linear.

## 11. Considered and not taken

- `QuotaExceeded` is transient for both providers, so a budget refusal burns the attempts of an
  event. This is not new, and it is not specific to OpenAI. It stays out of this ticket.
- A size estimate as a compaction trigger for vendors without usage (§ 5.4.4): more work than
  this ticket needs. The limit is recorded.

## 12. Left to the builder

- The exact field numbers, the names of the error constants, and the port shape of § 5.4.1.
- How `model-api-unsupported` enters the existing error tables and the console error copy.
- The shape of the fake gateway routes and the SSE fixtures.

## 13. Follow-up (not in this ticket)

Responses for agents: a Helikon OpenAI provider release that can send `store: false` and request
`reasoning.encrypted_content`, then the agent host uses Responses for `RESPONSES` (and maybe
`BOTH`) models. The gateway answers a Responses call with the route off with 404, which is a host
fault (§ 5.4.3); the follow-up must decide whether that can trip the breaker for one model. Per
the sweep rule, this goes into one follow-up, not one issue per item.
