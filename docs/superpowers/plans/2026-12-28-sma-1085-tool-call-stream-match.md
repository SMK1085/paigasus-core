# SMA-1085 tool call and stream match: implementation plan

**Goal:** Measure if the gateway can match each call at the agent tool server with the tool call
events in the AG-UI stream of agent A, on Strands, LangGraph and Helikon, and refuse no correct call.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-1038-entry-paths-inbox-subagents-approvals-design.md`,
section 9.1 and row X2 of section 11.

**Output:** test code and fixtures in `docs/spikes/sma-1085/`, and the report
`docs/superpowers/specs/2026-12-28-sma-1085-tool-call-stream-match-findings.md`.

## Constraints

- Throwaway code. Nothing in `rs/`, `py/`, `ts/`, `ci/` or `.github/` changes.
- It uses the harness and the pins of `docs/spikes/sma-1065/`. It changes no file there.
- Each server binds `127.0.0.1`. The model is a mock model. No real model call.
- Fewer than 300 files in the pull request. So the records of one test are one file.

## Steps

- [x] `match.py`: the rules as pure functions, used by the live gateway and by the offline count.
- [x] `gateway.py`: the AG-UI proxy and the agent tool server in one process, with one clock.
- [x] `mock.py`: the scenarios (parallel, repeated, changed form, retry, nested call, approval).
- [x] The agents: Strands, LangGraph (streaming and not streaming), Helikon (own tool, and the
  packaged MCP tool). Each has a control variant with the token in a shared variable.
- [x] `drive.py`: observe mode (each call gets an answer), enforce mode (a call waits for its event,
  or the gateway refuses it), the attack, and the controls.
- [x] `count.py`: counts each rule from the fixtures. A second run gives the same tables.
- [x] The report, with one clear statement.

## Review focus

1. The rule must not use data that the real gateway does not have. The true run of a call is in
   the records for the count only.
2. A check that cannot fail. Each control must give a refusal.
3. A call that gets its answer before the check hides an event that comes only after the answer.
   So the enforce mode holds the call.
