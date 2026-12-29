# SMA-1051: framework classifier, implementation plan

**Goal:** a pure classifier module in `paigasus-gateway-core`.

**Spec:** `2026-12-28-sma-1038-external-agents-design.md`, sections 10.3 and 10.4. Its rule
table has priority over the table in the issue.

**Files** (all in `rs/crates/libs/paigasus-gateway-core/`):

| File | Content |
| -- | -- |
| `src/framework/rules.rs` | The rule table as data |
| `src/framework/mod.rs` | The input types, the limits, `classify` |
| `tests/framework.rs`, `tests/framework_properties.rs` | Fixture tests and the property test |
| `tests/fixtures/framework/` | `captured/`, `synthetic/` and `near/` fixtures |
| `README.md` | The rule table with the known limits |

No new dependency. No I/O and no clock.

**Order:**

1. Make the fixtures. Copy the captured values from `docs/spikes/sma-1065/fixtures/`. Mark each
   other value as synthetic, with its source.
2. Write the tests: one matching and one near fixture for each rule, the conflict rules, the
   limits, the README table, the property test.
3. Write the rule table, then `classify`.
4. Run the format, lint and test targets of the crate.

**Choices:**

- LangGraph and LangChain evidence with no other framework gives `langgraph` (owner decision, 2026-12-29).
- A path "answers" with a 2xx status. It is absent with 404. Each other status matches no rule.
- The path rules read only the status, because the probe does not keep these bodies (spec 10.3).
- An input over its size limit is ignored.
- An input with no rule in the spec table (OpenTelemetry scopes, MCP server name,
  `x-stainless-*`, answer headers) is part of the input type and matches no rule.
