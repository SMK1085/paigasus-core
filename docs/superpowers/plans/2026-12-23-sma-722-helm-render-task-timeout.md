# SMA-722 helm-render task timeout Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** End a hung `repo:helm-render` task after 900 s, and document how to find the hang.

**Architecture:** One moon `options.timeout` on the task. The rest is documentation, plus one code comment. No gate pins the option (spec D4).

**Tech Stack:** moon 2.6.6, bash, helm 4.3.2.

**Spec:** `docs/superpowers/specs/2026-12-23-sma-722-helm-render-task-timeout-design.md`

## Global Constraints

- The value is `timeout: 900` (seconds).
- The four `script:` lines of the task and `ci/helm-render/run.sh` do not change.
- The `moon.yml` comment does not name the Python package manager (gate A14).
- `ci/helm-render/README.md` does not name moon's CI report file (actionlint check 12).
- The `CLAUDE.md` sentence does not contain `**Step 1`.

## Review Focus

- A helm that hangs on start: `timed-out`, no stdout marker (Task 1, test a).
- A helm that hangs in one chart script: the last marker names that script (Task 1, test b).
- A healthy run: passes and stays far below 900 s (Task 1, step 3).
- An orphan that holds the output pipes: moon still exits at the limit (Task 1, elapsed time).

### Task 1: The option

**Files:** Modify `moon.yml` (task `helm-render`).

- [ ] **Step 1:** In throwaway clones, run the hang tests of the spec. (a) A stub helm that sleeps, `timeout: 10`, the full script. (b) A stub that sleeps only under `env.sh`, `timeout: 60`, only the real-run line, so that the test is short. Assert the operation status `timed-out`, the exit code of moon, the elapsed time and the last stdout marker.
- [ ] **Step 2:** Add `options: timeout: 900` after `inputs`, and a comment paragraph that points to the README section "Task timeout".
- [ ] **Step 3:** Run `moon run repo:helm-render --force`: it passes. `moon query tasks` shows 900. Time the three modes in sequence.

### Task 2: The documentation

**Files:** Modify `ci/helm-render/README.md`, `ci/helm-render/helm_render.py:55-59` (comment), `CLAUDE.md` (Step 2 of the diagnosis block).

- [ ] **Step 1:** Write the README section and the changes to residual risks 6, 7 and 10 and to the local times, as spec D3 says.
- [ ] **Step 2:** Change the comment and the `CLAUDE.md` sentence, as spec D3 says.
- [ ] **Step 3:** Run `repo:affected-smoke` (`/bin/bash`), `repo:actionlint` (Homebrew bash), `repo:moon-diagnosis-exec`, `repo:input-liveness`, `repo:ruff-ci` (Homebrew bash). All pass.
- [ ] **Step 4:** Commit.
