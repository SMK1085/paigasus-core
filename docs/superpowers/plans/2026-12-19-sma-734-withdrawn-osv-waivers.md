# SMA-734 Withdrawn osv Waivers Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Remove the two osv waivers for withdrawn advisories and keep the shipped-path guard proven while its live table is empty.

**Architecture:** The waiver table becomes a required parameter of `check`/`_check`. `main` passes the empty live table, and the self-test passes its own table. An empty table returns one line before the lock file is parsed.

**Tech Stack:** Python standard library (3.9 floor), bash, osv-scanner 2.7.1.

**Spec:** `docs/superpowers/specs/2026-12-19-sma-734-withdrawn-osv-waivers-design.md`

## Global Constraints

- No lock file, dependency, exit code or `run.sh` logic change.
- `ci/osv/shipped_reachability.py` uses only the standard library and runs on Python 3.9.
- Exact empty-table line: `osv shipped-guard: SHIPPED_FREE_WAIVERS is empty, so there is no waiver to check`.
- The fixture IDs and the existing 14 fixtures' lock file content do not change.

## Review Focus

- An empty table with a missing lock file or config: still rc 2 (`no-lockfile`, `no-config`). Step 6.
- A live table entry without a waiver: rc 2 `table-stale` from the real run. Step 5.
- An empty table with a lock file version that the parser does not know: rc 0. `empty-table.yaml`.

### Task 1: Empty live table, self-test table, waiver removal

**Files:**
- Create: `ci/osv/fixtures/empty-table.yaml`
- Modify: `ci/osv/shipped_reachability.py`, `ci/osv/fixtures/table-stale.yaml`, `ci/osv/run.sh` (header comment), `osv-scanner.toml`

**Interfaces:**
- Produces: `check(lockfile: Path, config: Path, waivers: dict[str, str]) -> tuple[int, list[str]]`; `_check` with the same parameters; `fixture_expectation(path) -> tuple[int, str | None, Path, dict[str, str]]`; `FIXTURE_WAIVERS: dict[str, str]`.

- [ ] **Step 1: Write the failing fixture.** `empty-table.yaml` has the header lines `# expect: 0` and `# table: empty`, the content of `bad-version.yaml` below its comments (`lockfileVersion: '6.0'`, and `apps/iam-console > micromatch > braces`), and a comment that gives both reasons. Add it to `EXPECTED_FIXTURES` after `dangling.yaml`.
- [ ] **Step 2: Run** `python3 ci/osv/shipped_reachability.py --self-test`. Expected: rc 2, `empty-table.yaml: expected rc 0 , got rc 2: ... lockfile-version`.
- [ ] **Step 3: Implement** the interfaces above per spec section 5.2: the early return after the two file-exists checks, `# table: empty` giving `{}` and any other `# table:` value raising `SystemExit`, the self-test failure for a fixture with no output line, the docstring, and the comments. Correct `table-stale.yaml` to name `FIXTURE_WAIVERS`. Remove both waivers and rewrite the header in `osv-scanner.toml` per spec section 5.1. Add the `run.sh` header sentence per section 5.3.
- [ ] **Step 4: Run** the self-test with `python3` and `/usr/bin/python3`, then `ci/osv/run.sh`. Expected: `15 fixtures passed`, the exact empty-table line, rc 0.
- [ ] **Step 5: Mutations, each restored after its run.** (a) Remove the early return: self-test rc 2 on `empty-table.yaml`. (b) The self-test uses `SHIPPED_FREE_WAIVERS`: rc 2. (c) The early return gives `[]`: rc 2 on `empty-table.yaml`. (d) Live table `{"GHSA-vfj7-8cjw-p6xm": "braces"}`: `ci/osv/run.sh` rc 2 with `table-stale`.
- [ ] **Step 6: Run** the script with `--lockfile /nonexistent`, then with `--config /nonexistent`. Expected: rc 2 with `no-lockfile`, then `no-config`. Run Step 4 again.
- [ ] **Step 7: Run** `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`, then `moon run repo:osv repo:ruff-ci repo:affected-smoke repo:actionlint`, with the bash that each gate needs. Expected: pass.
- [ ] **Step 8: Commit** `fix(ci): remove the osv waivers for two withdrawn advisories (SMA-734)`.
