# AG-UI core rules Implementation Plan (SMA-1040, the part with no I/O)

**Goal:** `paigasus-gateway-core` has the rules for an AG-UI run that need no network: the run input, the bound thread id and the events of the answer.

**Architecture:** One new module `agui` with three files. The route of SMA-1040 comes later and calls it. The module has no I/O, no clock, no config and no log line.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`, sections 8.3, 8.4 and 16. Schema: AG-UI 1.0, see the field table in section 8.3.

## Global Constraints

- The input is hostile. No panic, and the output has a bound.
- No type that holds content has a `Debug` impl. An error text holds no content, except a cut and cleaned role, type or tool call id.
- Types of our own, not `ag-ui-core`.
- Numbers and opaque values keep their text (`RawValue`).

## Review Focus

1. `[call X, result X, changed call X]` gives an error, and a result before its call does not count.
2. `resume: null` is refused too. The key is the condition, not the value.
3. A `RunInput` cannot become a body without a `BoundThreadId`.
4. An outcome with a reserved interrupt ends the stream. It must not look like a success or like a different question.
5. A key with an escape (`"\u0074ype"`) is the same key for each rule.
6. No history that passes gives a call without a result after the steps of an adapter that remove or merge messages. `tests/agui_properties.rs` has a model of these steps for Strands and LangGraph.
7. No free text of the agent in an error event or in a comment.

## Tasks

- [x] **Task 1: the field table** in section 8.3 of the spec, with the definition of the schema for each row.
- [x] **Task 2: `agui/thread.rs`.** `ThreadKey`, `EntryPath`, `ThreadParts`, `BoundThreadId`. A test vector, computed with a second implementation (Python `hmac`), in the test and in section 8.4.
- [x] **Task 3: `agui/input.rs`.** `parse_run_input`, `InputRules`, `RunInput`, `DroppedFields`, `InputError`. Two passes: a walk that finds duplicate keys at each depth, then the types of the table.
- [x] **Task 4: comments in `SseSplitter`.** `SseSplitter::with_comments` gives `SseItem::Comment`. `SseSplitter::new` does not change.
- [x] **Task 5: `agui/events.rs`.** `EventFilter` with `push` and `finish`.
- [x] **Task 6: tests over the fixtures of SMA-1065** (`tests/agui_fixtures.rs`) and property tests (`tests/agui_properties.rs`). The Moon task `test` gets the fixtures as an input.
- [x] **Task 7: the fixes of the independent review.** The call and its result stay together, `SUBAGENT_ERROR`, comments with no text, the lists for error events, the Python names, one reserved interrupt, the depth limit, the `input` of `RUN_STARTED`, and `activity` messages.
- [x] **Task 8: the second review.** A result gets the `subagentRunId` of its call and is not refused. The limits of the tool call rule in the spec.
