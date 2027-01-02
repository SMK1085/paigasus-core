# paigasus-gateway-core

The gateway's tool-call interception core (SMA-749, ADR-0027). It is a synchronous state
machine with no I/O: it reads model response bytes, finds every tool call, holds it until it
is complete, asks a decider, and rewrites blocked calls into a notice.

`paigasus-gateway` drives it. Design: `docs/superpowers/specs/2026-11-09-sma-749-tool-call-assembler-design.md`.

The module `agui` is separate from the interceptor. It holds the rules of an AG-UI run that need no
I/O: the run input, the bound thread id and the events of the answer (SMA-1040). Rules and field
table: `docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`, sections 8.3 and 8.4.

## Framework detection (SMA-1051)

`framework::classify` is a pure function. It reads the signals that a caller saw and gives a
framework id, a version when one is known, a confidence and the evidence, or `unknown`. The design
is part 1, sections 10.3 and 10.4, of
`docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`.

**The result is a hint.** An agent can forge each signal. The result must never go into a Cedar
entity, a policy input, a grant, a limit, a routing decision or a route answer.

### Conflict rules

- The highest confidence of the matched rules decides.
- Two frameworks with that confidence give `unknown`. The evidence holds both.
- One exception: when the evidence names LangGraph and LangChain, and no other framework, the
  result is `langgraph`. A LangGraph agent sends LangChain signals too. The confidence and the
  version come from the LangGraph evidence. The evidence holds all matched rules.
- With a third framework, the exception does not apply.
- LangChain evidence alone gives `langchain`, with a note that LangGraph is possible.
- A token of a vendor SDK alone, such as `OpenAI/Python`, matches no rule.
- A value that an admin sets has priority. The caller does this, not the classifier.

### Rules

Versions of the measured signals: `paigasus-helikon-runtime-agentcore` 0.6.16, `strands-agents`
1.71.0 with `ag_ui_strands` 1.2.0, `langgraph` 1.3.6 with `ag-ui-langgraph` 0.2.0. A signal can
change with each release. "Captured" means that the fixture comes from the SMA-1065 spike.
"Synthetic" means that nobody captured the value.

| Rule | Signal | Framework | Confidence | Fixture | Known limits |
| -- | -- | -- | -- | -- | -- |
| `helikon.marker` | `/.well-known/paigasus-helikon.json` has `framework: "helikon"` | helikon | high | synthetic | Helikon has it since `paigasus-helikon-core` 0.9.14 (SMA-1055). |
| `helikon.openapi.title` | OpenAPI `info.title` is "Paigasus Helikon Agent Server" | helikon | high | synthetic | Only the runs server with the feature `openapi` has the document. A developer can change the title. |
| `helikon.openapi.version-extension` | OpenAPI `info.x-paigasus-helikon-version` | helikon | high | synthetic | Helikon has it since `paigasus-helikon-core` 0.9.14 (SMA-1055). |
| `helikon.card.extension` | Card extension `https://paigasus.io/extensions/helikon/v1` | helikon | high | synthetic | Helikon has it since `paigasus-helikon-core` 0.9.14 (SMA-1055). |
| `langgraph.openapi.title` | OpenAPI `info.title` is "LangSmith Agent Server" | langgraph | high | synthetic | Read in `langgraph-api` 0.20.7. A proxy can change it. |
| `langgraph.info.py-version` | `/info` has `langgraph_py_version` | langgraph | high | synthetic | Read in `langgraph-api` 0.20.7. An authenticated server answers 401 to the probe. |
| `strands.paths.ping-openapi-docs` | `/ping`, `/openapi.json`, `/docs` answer, `/health` gives 404 | strands | medium | captured | A FastAPI service with a `/ping` route looks the same. |
| `langgraph.paths.health-openapi-docs` | `/health`, `/openapi.json`, `/docs` answer, `/ping` gives 404 | langgraph | medium | captured | A common FastAPI service looks the same. The body of `/health` is not read. |
| `langgraph.card.extension` | Card extension `https://langchain.com/a2a/extensions/history-scope/v1` | langgraph | medium | synthetic | A2A was not in the spike. |
| `langgraph.card.skill-tags` | One card skill has the tags `assistant` and `langgraph` | langgraph | medium | synthetic | A developer can use these tags. |
| `helikon.agui.permission-denied` | `CUSTOM helikon.permission_denied` | helikon | medium | captured | Only a run with a denied tool shows it. |
| `langgraph.agui.on-interrupt` | `CUSTOM on_interrupt` | langgraph | medium | captured | Only a run with an interrupt shows it. The name is not specific. |
| `strands.agui.error.force-stop` | `RUN_ERROR` code `STRANDS_FORCE_STOP` | strands | medium | captured | Only a failed run shows it. |
| `strands.agui.error.thread-busy` | `RUN_ERROR` code `THREAD_BUSY` | strands | medium | captured | The code is not specific. |
| `strands.agui.error.pending-interrupts` | `RUN_ERROR` code `PENDING_INTERRUPTS` | strands | medium | captured | The code is not specific. |
| `strands.agui.interrupt.approved-flag` | `RUN_FINISHED` with an interrupt for each tool call | strands | medium | captured | It suggests the approval format `approved-flag`. |
| `langgraph.agui.interrupt.decisions-list` | One `CUSTOM on_interrupt` with `action_requests` and `review_configs` | langgraph | medium | captured | It suggests the approval format `decisions-list`. |
| `helikon.user-agent` | Model call token `paigasus-helikon/<version>` | helikon | medium | synthetic | Helikon has it since `paigasus-helikon-core` 0.9.14 (SMA-1055). |
| `strands.user-agent` | Model call token `strands-agents/<version>` | strands | medium | captured | Only on the Anthropic format. |
| `strands.user-agent.ts` | Model call token `strands-agents-ts-sdk` | strands | medium | synthetic | The token was not verified. |
| `langchain.user-agent.anthropic` | Model call token `langchain-anthropic/<version>` | langchain | medium | captured | LangGraph sends the same token. |
| `langchain.user-agent.openai-js` | Model call token `langchainjs-openai/<version>` | langchain | medium | synthetic | The token was not verified. LangGraph for JavaScript looks the same. |
| `helikon.paths.ping-only` | `/ping` answers, `/openapi.json`, `/docs`, `/health` give 404 | helikon | low | captured | Many services have only `/ping`. |
| `strands.card.defaults` | Card name "Strands Agents" and version "0.0.1" | strands | low | synthetic | A developer who sets a name removes the signal. |
| `helikon.agui.error.agent-error` | `RUN_ERROR` code `AGENT_ERROR` | helikon | low | captured | The code is not specific. |
| `helikon.agui.error.validation-error` | `RUN_ERROR` code `VALIDATION_ERROR` | helikon | low | captured | The code is not specific. |
| `helikon.agui.thinking-events` | Events `THINKING_TEXT_MESSAGE_*` | helikon | low | captured | SMA-1066 removes these events from Helikon. |
| `helikon.agui.comment-period` | A comment line each 15 s | helikon | low | captured | Other server libraries also use 15 s. |

No rule reads the AG-UI answer headers, the `x-stainless-*` headers, the MCP server name or the
OpenTelemetry scope names. The spike found no marker in the headers, and no OTLP receiver exists.
Path rules read only the status. A 401 or a 500 shows neither that a path exists nor that it does
not exist.

### Size limits

An input over its limit is ignored. It is not cut.

| Input | Limit |
| -- | -- |
| Body of a probe answer | 256 KiB |
| One AG-UI event | 64 KiB |
| AG-UI events | the first 1024, and 1 MiB in total |
| `User-Agent` | the first 8 values, 512 bytes each |
| Version in the result | 64 bytes of `A-Z a-z 0-9 . - + _` |

## Publishing

Not published.
