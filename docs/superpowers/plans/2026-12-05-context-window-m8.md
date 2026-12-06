# Context-window stop inside a tool call (M8): plan

> **For agentic workers:** use superpowers:subagent-driven-development.

**Goal:** close the thread when a context-window stop happens inside a tool-call turn, and base the window rule on the real finish reason.

**Decision (Sven, 2026-12-05):** M8 closes the thread in its own small PR. The sweep (PR #578) named the method: a per-call wrapper that records the finish reason and the usage of the last model call.

**Spec:** `docs/superpowers/specs/2026-11-30-sma-791-context-window-design.md`. The sweep plan `docs/superpowers/plans/2026-12-05-context-window-sweep.md` (Task 6 and its supersession note) holds the background.

## Global Constraints

- HOST = `rs/crates/services/paigasus-agent-host`. Rust edition 2024, SPDX header on every source file.
- `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`. No dead code.
- Tests: `cd rs && cargo nextest run -p paigasus-agent-host-core -p paigasus-agent-host --features paigasus-agent-host/test-model` (Docker). The soak figures must not change: compactions after runs 9, 16, …, 100; cache ratios 0.827 / 0.563.
- A test is proven by a compiling mutation. Restore by deleting the mutated line.
- No Helikon change and no pin bump.
- Commits: conventional, scope `rs` (or `docs`), trailer `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`, signed, never `--no-verify`, never amend+reset, never a bare `git stash`. README, CHANGELOG and commit bodies in ASD-STE100 Simplified Technical English.

## Facts

- Since PR #578, HOST/src/adapters/helikon/classify.rs applies a window rule to a run that ends `Completed` or `Stopped`: `last_call.input_tokens + output_tokens >= context_window_tokens` → `Deterministic { close_thread: true }`. The flush (`flush_end`) and the summary (`end_of`) have the same rule; the summary also needs a `Length` finish.
- The run and flush paths have no finish reason (`RunResult` has none), so a run that ends normally at or above a configured window that is lower than the real one is closed too. The README and `config.rs` tell operators not to set `context_window_tokens` below the real window.
- A tool-call turn cut with `Length` ends as `AgentError::ToolCallsNotRun { finish_reason: Some(Length) }`. `TokioRunner::run` returns `Err` and drops the `RunResult`, so the usage of the last call is lost. Today that path is `Deterministic` with `close_thread: false`. A failed run stores no session rows, so every later event on the thread can fail the same way.
- The agent loop emits `ModelEvent::Usage` and `ModelEvent::Finish` per model call through the `SharedModel` the host passes in.

## Task 1: a per-call recorder and the M8 close

- Add a small wrapper around the `SharedModel` that the runner builds for each run (and each flush). It passes every event through unchanged and keeps, per run, the finish reason and the usage of the LAST model call. It must not change the stream (order, errors, cancellation) or the cache behaviour.
- Run path: for `ToolCallsNotRun { finish_reason: Some(Length) }`, if the recorded last-call usage fills the window (`>=`), classify it like `ContextLengthExceeded` (`Deterministic { close_thread: true }`). Otherwise keep today's class.
- Run and flush paths: require a recorded `Length` finish for the window rule. A normal end (`Stop`/`EndTurn`) no longer closes the thread, even at or above the configured window. If no finish was recorded, keep the PR #578 behaviour (usage only) and say why.
- Flush path: the same tool-call `Length` case ends `FlushEnd::ContextExceeded` when the window is filled (the flush then commits its memory first, as PR #578 made it).
- Docs: HOST/README.md and the `config.rs` doc comment: remove the operator rule "must not be lower than the real window" where the finish reason now prevents the false close, or reduce it to what is still true; remove "A later change covers it" for the tool-call path. CHANGELOG entry.
- Tests: wrapper unit tests (events unchanged; last finish and last usage recorded; reset per run). Classify/runner tests: tool-call `Length` at the window → close; one token below → today's class; `Stop` at the window → no close (new); `Length` at the window → close (kept). A fake-gateway `gateway_model_pg` case: a tool-call turn that stops with `model_context_window_exceeded` closes the thread. Flush case. Prove the run-path and the new `Stop` case with compiling mutations.
