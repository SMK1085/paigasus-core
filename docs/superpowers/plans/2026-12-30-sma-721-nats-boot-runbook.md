# SMA-721 NATS Boot Runbook Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The runbooks describe the SMA-571 boot order for a NATS connect failure.

**Architecture:** Text edits in three runbooks. The spec holds the exact text. No code changes.

**Tech Stack:** Markdown; the `repo:observability-drift` gate.

**Spec:** `docs/superpowers/specs/2026-12-30-sma-721-nats-boot-runbook-design.md`

## Global Constraints

- Do not change the heading `### NATS backend: boot hard-fails on an unreachable broker or a drifted stream (SMA-471)`. `RUNBOOK-nats.md:15` links to its anchor.
- Do not change the stream-drift bullet, the rules, the code, or the older specs and plans.
- Each cited `main.rs` line must hold the named code in the commit that ships.

## Review Focus

- `main` moves before the merge: the cited lines must still be correct. Step 5 checks them; repeat it after each merge of `main`.
- A cross-reference points to text that does not exist (the F7 defect): each new reference must have a target. Step 5 checks this.

---

### Task 1: Correct the three runbooks

**Files:**
- Modify: `docs/ops/RUNBOOK-observability.md` (`:137`, `:681-731`, `:1247`)
- Modify: `docs/ops/RUNBOOK-nats.md` (`:94-97`, `:115`)
- Modify: `docs/ops/RUNBOOK-containers.md` (`:204-205`)

- [x] **Step 1: Run the search of spec section 6 item 1.** Expected: matches in all three files.
- [x] **Step 2: Apply spec sections 5.1 to 5.5** to `RUNBOOK-observability.md`, verbatim, without the quote marks.
- [x] **Step 3: Apply spec sections 5.6 and 5.7** to `RUNBOOK-nats.md`, and 5.8 to `RUNBOOK-containers.md`.
- [x] **Step 4: Run the search again.** Expected: only `RUNBOOK-nats.md:157`.
- [x] **Step 5: Check the references.** Print each cited `main.rs` line and compare it with the text. Check that `RUNBOOK-nats.md` §3 and §4 cover the `could not be ensured`, `could not be loaded` and `could not be parsed` errors, and that `git diff` does not touch the heading.
- [x] **Step 6: Run the gate.** Run `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"` first, then `moon run repo:observability-drift --force`. Expected: pass.
- [x] **Step 7: Commit.** `docs(repo): correct the NATS boot order in the runbooks (SMA-721)`
