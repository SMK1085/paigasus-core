# SMA-734 — remove the two withdrawn osv waivers, keep the shipped-path guard

Status: revised after the spec challenge, 2026-12-19. Linear: SMA-734. Related: SMA-733 (the braces waiver and the
guard), SMA-778 (the picomatch waiver).

## 1. Problem

SMA-734 asks for a re-check of the braces waiver before 2027-01-02. It expects one of two
results: a fix exists, or the waiver gets a new date. The re-check on 2026-12-19 found a third
case. The advisory is withdrawn.

| Advisory | Package | Withdrawn (osv.dev) | Waiver `ignoreUntil` |
|---|---|---|---|
| GHSA-vfj7-8cjw-p6xm | `braces@3.0.3` | 2026-10-23T12:53:02Z | 2027-01-02 |
| GHSA-fc5q-39xc-vjpf | `picomatch@2.3.2`, `picomatch@4.0.7` | 2026-11-18T15:38:56Z | 2026-12-17 (past) |

GitHub's text for braces: "it's not a practically exploitable vulnerability".

## 2. Measured facts (2026-12-19)

- F1. `POST https://api.osv.dev/v1/query` for npm `braces` 3.0.3 returns `{}`.
- F2. osv-scanner 2.7.1 with an EMPTY config file on `ts/pnpm-lock.yaml` returns rc 0 and 0
  results. The lock file still holds `braces@3.0.3` and both picomatch versions.
- F3. `ci/osv/run.sh` on `main` at `ffc695fa` returns rc 0, two days after the picomatch waiver
  expired.
- F4. There is no newer `braces` (3.0.3), `micromatch` (4.0.8), `fast-glob` (3.3.3) or
  `picomatch` (4.0.7). `@next/eslint-plugin-next` 16.5.3 still pins `fast-glob` 3.3.1. So no
  upgrade removes the packages, and none is necessary.
- F5. `SHIPPED_FREE_WAIVERS` in `ci/osv/shipped_reachability.py` holds only the braces entry.
  The self-test runs its 14 fixtures against this same table. With an empty table, the fixtures
  that expect a failure from the table would pass, so the self-test would fail.
- F6. osv-scanner 2.7.1 prints `osv-scanner.toml has unused ignores:` and both IDs on stderr.
  An expired entry and an entry with a future date both appear. `run.sh` writes stderr to a
  temporary file and prints it only on an error path, so a green run hides this message.
- F7. osv-scanner 2.7.1 prints that `ignoreUntil` is deprecated in favor of `effectiveUntil`.
  Measured on `minimist@1.2.5` with GHSA-xvch-5gv4-984h: `effectiveUntil` with a future date
  gives rc 0, and with a past date gives rc 1 and the finding.

## 3. Goals and non-goals

Goals: no waiver for a withdrawn advisory; `repo:osv` stays green; the guard stays proven and
ready for the next waiver.

Non-goals: dependency or lock file changes; a check that finds withdrawn waivers automatically;
changes to the osv-scanner version or to the exit codes of `run.sh`.

## 4. Approaches

1. **Keep the guard with an empty live table. CHOSEN by Sven, 2026-12-19.** The self-test gets
   its own table. Cost: about 300 lines of Python with no live use now.
2. Delete the guard, its fixtures and its calls. Less code, but the next waiver of this type
   must restore it or go without a guard.
3. Renew the waiver. Rejected: it would hide the finding if GitHub reinstates the advisory.

Sven also decided to remove the picomatch waiver in this change.

## 5. Design

### 5.1 `osv-scanner.toml`

- Remove both `[[IgnoredVulns]]` entries and their comment blocks. The file then holds only
  comments.
- Keep the policy, the format and the `SHIPPED_FREE_WAIVERS` rule in the header.
- Replace the paragraph "The first waiver is ..." with: there is no waiver now; the two earlier
  ones were removed because GitHub withdrew the advisories (SMA-734).
- Add a rule: when you re-check a waiver, run osv-scanner directly with this config. If it lists
  the ID under "unused ignores" while the waiver has not expired, the advisory no longer
  matches, so delete the waiver. Also read the `withdrawn` field at
  `https://api.osv.dev/v1/vulns/<id>`. A withdrawn advisory never reds the gate, also after the
  waiver expires.
- In the format example, replace `ignoreUntil` with `effectiveUntil` (F7). The fixture configs
  keep `ignoreUntil`: the guard reads only their `id` lines.

### 5.2 `ci/osv/shipped_reachability.py`

- `SHIPPED_FREE_WAIVERS: dict[str, str] = {}`.
- New constant `FIXTURE_WAIVERS = {"GHSA-vfj7-8cjw-p6xm": "braces"}`, used only by the
  self-test. The fixtures keep their IDs. A comment says that the ID is test data and not a live
  waiver, and that its withdrawn state does not matter.
- `check` and `_check` take the table as a required parameter, with no default. `main` passes
  `SHIPPED_FREE_WAIVERS`. `self_test` passes `FIXTURE_WAIVERS`.
- `_check` with an empty table returns one line,
  `osv shipped-guard: SHIPPED_FREE_WAIVERS is empty, so there is no waiver to check`, and rc 0.
  It does this after the two file-exists checks and before it parses the lock file. Reason: a
  new pnpm lock file version must not red `repo:osv` while the guard protects nothing. When
  someone adds an entry, every parser check applies again and fails closed.
- New fixture `empty-table.yaml` with the header line `# table: empty`. The self-test then
  passes `{}`. The lock file in it has an unsupported `lockfileVersion` AND a shipped path to
  braces, and the fixture expects rc 0. So it fails if the early return is lost. Add it to
  `EXPECTED_FIXTURES` (15 fixtures).
- The self-test also fails a fixture that returns no output line, so an empty-table run can
  never be silent.
- Correct the text that becomes false: the docstring's exit code 0 also covers an empty table,
  and `fixtures/table-stale.yaml` names `FIXTURE_WAIVERS`.

### 5.3 `ci/osv/run.sh`

No logic change. Add one sentence to the header: the table can be empty, and the guard then
says so and passes.

### 5.4 Docs

`ci/CLAUDE.md` stays correct. The SMA-733 spec and plan are history and do not change.

## 6. Verification

1. `ci/osv/run.sh` returns rc 0 and prints the empty-table line.
2. `--self-test` returns rc 0 with 15 fixtures, under the `python3` on PATH and under
   `/usr/bin/python3` (3.9, the floor).
3. Mutation: remove the early return. The self-test reds on `empty-table.yaml`.
4. Mutation: pass `SHIPPED_FREE_WAIVERS` to the fixtures. The self-test reds.
5. Mutation: the early return gives `[]`. The self-test reds on `empty-table.yaml`. This proves
   the "no output line" rule.
6. Temporary probe: add a live table entry with no waiver in `osv-scanner.toml`. `run.sh` exits
   2 with `table-stale`. This proves that `main` uses the live table. Restore it.
7. After every mutation and the probe are restored, run steps 1 and 2 again.
8. `repo:ruff-ci`, `repo:affected-smoke` and `repo:actionlint` pass.

## 7. Residuals

- If GitHub reinstates an advisory, `repo:osv` fails again. That is the correct result.
- Nothing reports a withdrawn waiver automatically. An expiry date gives no signal for one (F3),
  and `run.sh` hides the scanner's "unused ignores" message on a green run (F6). Only a manual
  re-check finds it.
- Nothing reds if someone deletes the guard calls from `run.sh` (SMA-733 spec section 4.5).
