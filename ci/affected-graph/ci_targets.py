# SPDX-License-Identifier: Apache-2.0
# SMA-541 — CI target-array coverage gate.
#
# `.github/workflows/ci.yml` runs `moon ci` over a HAND-WRITTEN target array. Nothing asserted that
# array was complete, so a new `repo:*` gate could be added to moon.yml, be perfectly correct, pass
# locally via `moon run repo:<name>`, and never run in CI. There was no red check — the gate simply
# did not exist. That is the SMA-525 silent-omission class, one level up.
#
# Measured, and the reason the reverse check (C2) exists: `moon ci` exits **0** on a target that
# resolves to nothing, including the MIXED case where real targets surround one dead entry
# (`moon ci :promtool :bogus-target :actionlint` -> "Resolved targets: 1", rc 0). So a typo'd or
# renamed entry in `T` was a silent no-op on every PR. Since SMA-1018 the plan writer also refuses
# a target that matches no CI task (ci/ci-shards/shards.py).
#
# Follows ci/affected-graph/cargo_moon_parity.py's conventions: rc 0/1/2, a `--self-test` negative
# control wired into run.sh's `--negative-control` branch, and never parsing moon.yml.
#
# usage: ci_targets.py [--self-test]
import difflib
import inspect
import json
import re
import subprocess
import sys
from itertools import zip_longest
from pathlib import Path


class GateAssertionError(RuntimeError):
    """An AUTHORIAL mistake -> rc 1, never rc 2.

    A missing `T=(...)` line, two of them, an absent CLAUDE.md marker: all of these mean someone
    edited a file into a shape this gate cannot read, which is a red with a fix, not a broken tool.
    Routing them to rc 2 would make run.sh `exit 2` the WHOLE affected-graph guard, destroying the
    diagnostics of all eight cascade cases, A1-A5 and assert_affected_query for that run — and
    labelling "you added a second example" as something that triages as "re-run the job" (D2).
    """


class MoonOutputError(RuntimeError):
    """Moon's query output did not have the shape this gate requires -> rc 2.

    Same contract as cargo_moon_parity.py's class of the same name: "moon told us nothing" must
    abort as infrastructure, so a moon upgrade that reshapes the task object fails loudly rather
    than quietly stopping the assertion.
    """


INFRA_ERRORS = (
    subprocess.CalledProcessError,
    json.JSONDecodeError,
    OSError,
    MoonOutputError,
)

# Any `T=` / `T+=` assignment line. Deliberately BROADER than T_ARRAY_RE so that an append
# (`T+=(:new-gate)`) or a second conditional array is REJECTED rather than silently unexamined:
# C1 would still pass while C2 never saw the appended entries.
T_ASSIGN_RE = re.compile(r"^[ \t]*T[ \t]*\+?=", re.MULTILINE)

# The canonical single-line array. `[ \t]*$` rather than `\s*$` is DEFENSIVE, not load-bearing:
# `(.*?)` cannot cross a newline without re.DOTALL, so `\s*$` would not in fact accept a multi-line
# array either.
#
# An earlier version of this comment claimed the stricter anchor changes CRLF behaviour, reddening
# with a misleading "must stay on one line" message on a CRLF checkout. That state is UNREACHABLE
# and the claim is withdrawn (measured, SMA-554 E6): read_input uses Path.read_text(), i.e. text
# mode with newline=None, so universal-newline translation has already turned "\r\n" into "\n"
# before this regex — or any other check in this file — sees the text.
T_ARRAY_RE = re.compile(r"^[ \t]*T=\((.*?)\)[ \t]*$", re.MULTILINE)

# The `moon ci` step's whole branch block, pinned as an EXACT LITERAL rather than matched by
# shape. SMA-541's regex-based predecessor was bypassed four times during its own review — a
# subsetted array, a subset behind a leading flag, an `echo` prefix, multiple spaces, and a
# trailing comment supplying the expansion — and every one was "the pattern did not describe the
# thing someone wrote". There is no clever spelling of a string that is not that string.
#
# Copied VERBATIM from .github/workflows/ci.yml, indentation included — re-verify against the real
# file (`awk '/^ *T=\(/{f=1;next} f&&c<18{print;c++}' .github/workflows/ci.yml`, anchored on the
# `T=(…)` line rather than a hardcoded line range so it cannot rot when the file shifts) before
# editing this tuple; do not hand-format an entry. Same rule ci/actionlint/run.sh's
# T_INVOCATION_ALLOWLIST states for itself, and keeping both pins on that one rule is what makes
# co-updating them mechanical.
#
# CO-UPDATE SITES (SMA-554 §6). An edit to these lines touches FOUR places, not one:
#   1. .github/workflows/ci.yml, after the `T=(…)` line      — the block itself
#   2. ci/actionlint/run.sh, T_INVOCATION_ALLOWLIST, PLAN_INVOCATION_ALLOWLIST and
#      RUN_CONTROL_ALLOWLIST                                 — check 8b's exact-literal pins
#   3. ci/actionlint/run.sh, block_execution_verdict         — check 8d's derived expectation
#   4. this tuple
# ci/ci-shards/shards.py imports this tuple and compares the whole step with it. That check runs
# outside the Moon plan, so it also sees an edit that loses the result of the Moon run.
# Checks 8b and 8d are NOT redundant with this one and must not be deleted on the grounds that
# ci_targets.py now pins the same lines: 8d EXECUTES the block against stubs of `python3` and
# `moon` on four GitHub event paths, which is the control that closes an in-bash `if false; then … fi` wrap (it
# carries a fixture for that construction). It does NOT see a step-level `if: ${{ false }}` on the
# step itself: `extract_moon_step_block` skips every step key that is not `run:` while seeking the
# block, so a step-level `if:` leaves the extracted block byte-identical and 8d reports clean on
# all four event paths. ci/ci-shards/shards.py closes that case since SMA-1018: it rejects any
# `if:` on this step. This tuple is a second, independently-scheduled opinion.
#
# SMA-1018: `T` goes to the plan writer, and Moon reads the plan. So each `--write-plan` line hands
# `T` over, and the one Moon line must carry `--plan`. The `--check-run` line compares what ran with
# the plan. The `rm` line stops a report or a plan that the cache restored from passing as the one
# of this run.
# <!-- moon-diagnosis:ok --> The `rm` line names Moon's report file only to delete it.
#
# The `T=(…)` line directly above the block is deliberately NOT part of this tuple: every new
# `repo:*` gate appends to it, so including it would red this gate on the single most routine edit
# in the repo, and C1-C3 already assert the array's contents. It is used as the ANCHOR instead.
MOON_CI_BRANCH_BLOCK = (
    "          P=.moon/cache/ci-plan.json R=.moon/cache/runReport.json",
    '          rm -f .moon/cache/ciReport.json "$R" "$P"',
    '          if [ "$EVENT" = "pull_request" ]; then',
    '            python3 ci/ci-shards/shards.py --write-plan "$P" --shard "$SHARD" --base origin/main "${T[@]}"',
    "          elif [ -n \"${BEFORE:-}\" ] && ! grep -qE '^0+$' < <(printf '%s' \"$BEFORE\"); then",
    '            python3 ci/ci-shards/shards.py --write-plan "$P" --shard "$SHARD" --base "$BEFORE" "${T[@]}"',
    "          else",
    "            # Initial push with no usable base: the full list of the job, to warm the caches.",
    '            python3 ci/ci-shards/shards.py --write-plan "$P" --shard "$SHARD" "${T[@]}"',
    "          fi",
    "          rc=0",
    '          if python3 ci/ci-shards/shards.py --is-empty "$P"; then',
    '            echo "The changes affect no task of this job. Moon does not start."',
    "          else",
    '            moon exec --plan "$P" --on-failure continue --ci || rc=$?',
    "          fi",
    '          python3 ci/ci-shards/shards.py --check-run "$P" "$R" --moon-exit "$rc" || rc=$((rc ? rc : 1))',
    '          exit "$rc"',
)

# DEMOTED (SMA-554): this regex no longer defines any SHAPE rule — MOON_CI_BRANCH_BLOCK above does,
# by exact literal. Its only remaining job is CARDINALITY: count command-position `moon ci` and
# `moon exec` lines and require exactly EXPECTED_MOON_CI_INVOCATIONS, which is the one thing an
# exact-literal pin cannot see (a SECOND invocation elsewhere in the file, or a duplicate of the
# block). SMA-1018: the block uses `moon exec`. An added `moon ci` line is still counted.
#
# That demotion is what makes its known false negatives tolerable rather than holes. `$MOON ci …`,
# a `FOO=1 moon ci …` env-assignment prefix, a `moon()` shell-function shadow and a `\`-continued
# invocation are all uncounted (L1). Check 8d in ci/actionlint/run.sh catches three of the four
# behaviourally, by executing the block and counting real `moon` invocations — the env-assignment
# prefix, the shell-function shadow, and the `\`-continued invocation. Measured false for
# `$MOON ci …` specifically: 8d logs exactly one correct invocation and reports clean (the `set -u`
# abort on the undefined `$MOON` happens after the real call is already counted), so that one form
# is uncaught by any control in the repo.
#
# Anchored at COMMAND POSITION — `moon` must be the line's first token — with `[ \t]+` between the
# two words, so neither a `#` comment nor a `name:` field is mistaken for an invocation. Verified
# against the real ci.yml: it matches exactly the one invocation line, and none of the prose
# comments or two `name:` fields that mention `moon ci`.
MOON_CI_LINE_RE = re.compile(r"^[ \t]*moon[ \t]+(?:ci|exec)\b.*$", re.MULTILINE)

# How many command-position `moon ci` and `moon exec` lines the whole file may carry. A new
# invocation reds and must be reviewed — the same default-deny stance D10 takes on a
# project-scoped `T` entry.
EXPECTED_MOON_CI_INVOCATIONS = 1

# The two constants above must agree, and nothing else asserts it (SMA-554 D8). B's "exactly 1 in
# the file" only means "the block's one and none outside it" because MOON_CI_BRANCH_BLOCK happens
# to contribute exactly one matching line. A future edit changing the block's invocation count
# while updating only one constant would leave B silently meaning something else — the same
# two-derived-things-drift-apart class the floors elsewhere in this file guard against. Asserted at
# MODULE SCOPE so it fires on import, before any check runs, rather than only under --self-test.
_BLOCK_INVOCATIONS = sum(1 for line in MOON_CI_BRANCH_BLOCK if MOON_CI_LINE_RE.match(line))
assert _BLOCK_INVOCATIONS == EXPECTED_MOON_CI_INVOCATIONS, (
    f"MOON_CI_BRANCH_BLOCK carries {_BLOCK_INVOCATIONS} `moon ci`/`moon exec` line(s) but "
    f"EXPECTED_MOON_CI_INVOCATIONS is {EXPECTED_MOON_CI_INVOCATIONS}; update both together"
)

# The docs command is delimited EXPLICITLY, not recognised by prose shape. Prose-shape matching was
# fragile in both directions against ordinary doc edits: converting the command to a fenced code
# block zero-matches it, and CLAUDE.md already carries two neighbouring `moon ci …` spans that a
# reword could turn into a second match (D7). Markers also make the contract visible to whoever
# edits the file, and keep the illustrative gate list in the same bullet safely outside.
MARKER_BEGIN = "<!-- ci-targets:begin -->"
MARKER_END = "<!-- ci-targets:end -->"

# task name -> why this CI-eligible `repo` task is deliberately absent from ci.yml's `T`.
# SHIPS EMPTY, and that is the point: it is the sanctioned escape, not a live exemption.
#
# It exists because `runInCI: false` — the only exemption C1 would otherwise honour — is documented
# in this repo as BROKEN for this purpose: "Do NOT set `runInCI: false`: Moon also excludes such
# tasks from `moon run` whenever CI=true, which would make the CI gate resolve zero tasks and exit
# 1" (ts/moon.yml:31-32, repeated at :45-46). CI-eligible-but-not-in-`T` tasks already exist one
# project over — `build-release` on all 13 Rust crates, `contracts:generate`, `ts:commitlint`,
# `ts:check-config-only` — so the day a `repo:*` gate needs its own workflow step, the alternative
# to this table is someone deleting the assertion.
#
# An entry is a RECORDED DECISION, not a silent exemption: the reason string is required and a
# blank one is itself an assertion failure, mirroring cargo_moon_parity.py's ALLOW_NO_CARGO_BACKING.
# The reason must NAME WHERE THE TASK RUNS INSTEAD — the workflow file and step, or the job — not
# merely why it is out of `T`. Nothing here asserts an exempted task is invoked anywhere at all, so
# an exemption reopens this gate's own problem statement for that one task by construction, and the
# reason string is the only record a reviewer can check it against.
T_EXEMPT = {}

# The floor. C1 compares two derived sets, and two EMPTY sets compare equal — so a project-id
# filter that stops matching, or a moon output shape change, would print PASS while asserting
# nothing. Every task named here must be present and CI-eligible in the parsed `repo` set.
# Same role as cargo_moon_parity.py's REQUIRED_FFI_TASKS.
#
# The three release-parity* tasks joined the floor with SMA-530: they now carry a negative
# control, and check_forward's `want`/`got` shrink CONSISTENTLY when a task is dropped from
# `T` and made CI-ineligible in the same edit — so without a floor entry the control could be
# switched off entirely with every check green.
REQUIRED_REPO_TASKS = (
    "affected-smoke",
    "promtool",
    "publish-metadata",
    "release-parity",
    "release-parity-py",
    "release-parity-ts",
    # SMA-593. Same reasoning as the three release-parity* entries above: this gate carries a
    # --negative-control, and check_forward's `want`/`got` shrink CONSISTENTLY when a task is
    # dropped from `T` and made CI-ineligible in the same edit, so without a floor entry the
    # whole gate — control included — could be switched off with every check green.
    "workflow-credentials",
    # SMA-539. Same reasoning as the release-parity* and workflow-credentials entries: this gate
    # carries a --negative-control, and check_forward's `want`/`got` shrink CONSISTENTLY when a
    # task is dropped from `T` and made CI-ineligible in the same edit — so without a floor entry
    # the whole gate, control included, could be switched off with every check green.
    "ruff-ci",
    # SMA-502. Same reasoning as the release-parity*, workflow-credentials and ruff-ci entries:
    # this gate carries a --negative-control, and check_forward's `want`/`got` shrink CONSISTENTLY
    # when a task is dropped from `T` and made CI-ineligible in the same edit — so without a floor
    # entry the whole gate, control included, could be switched off with every check green.
    "next-public-free",
    # SMA-513 PR 2b. Same reasoning as the four entries above: repo:helm-render carries a
    # --negative-control, and check_forward's `want`/`got` shrink CONSISTENTLY when a task is
    # dropped from `T` and made CI-ineligible in the same edit — so without a floor entry the whole
    # gate, control included, could be switched off with every check green.
    "helm-render",
    # SMA-714. Same reasoning as the entries above: repo:moon-diagnosis-exec carries a
    # --negative-control, and check_forward's `want`/`got` shrink CONSISTENTLY when a task is
    # dropped from `T` and made CI-ineligible in the same edit — so without a floor entry the whole
    # gate, control included, could be switched off with every check green.
    "moon-diagnosis-exec",
    # SMA-637. Same reasoning as the entries above: repo:next-env-drift now carries a
    # --negative-control, and check_forward's `want`/`got` shrink CONSISTENTLY when a task is
    # dropped from `T` and made CI-ineligible in the same edit — so without a floor entry the whole
    # gate, control included, could be switched off with every check green.
    "next-env-drift",
    # SMA-693. Same reasoning as the entries above: repo:wasm-lockstep carries a
    # --negative-control, and check_forward's `want`/`got` shrink CONSISTENTLY when a task is
    # dropped from `T` and made CI-ineligible in the same edit — so without a floor entry the whole
    # gate, control included, could be switched off with every check green.
    "wasm-lockstep",
)

# SMA-553 D13 — repo:input-liveness's `inputs: ['**/*']` is load-bearing, and asserting it ONLY
# inside that gate would make it the sole judge of its own configuration. This is the second,
# independently-scheduled copy: it runs inside repo:affected-smoke.
#
# THE NAME IS HISTORICAL: each value is that gate's WHOLE authored input set — globs first
# (sorted), then literal files (sorted) — because moon resolves a wildcard `inputs:` entry into
# inputGlobs and a LITERAL path into inputFiles. While this table held only repo:input-liveness
# every value was a glob; repo:version-lockstep (SMA-576) declared sixteen literal paths and no
# glob at all, so a glob-only comparison would have read every one of them as absent and the entry
# could not have been written. (SMA-684 added one glob and one more literal path: eighteen now.) The order is FIXED (globs, then files) purely so the comparison is
# deterministic and the failure message reads in a stable order; what actually catches a widening
# such as `rs/Cargo.toml` -> `rs/*.toml` is the changed STRING, which moves the entry between the
# buckets and out of the expected sequence at the same time. The constant keeps its name because
# CLAUDE.md's gotchas reference it verbatim.
#
# repo:version-lockstep's entry is the file-level twin of its SELF_SCHEDULED_GATES pin below: that
# one proves the gate still RUNS both halves, this one proves it is still SCHEDULED by every file
# that carries a version. Drop `py/uv.lock` here and the gate stops re-keying on the one file a
# `ci/python-env/run.sh lock` rewrite touches — it would still report PASS, from cache, over a tree it never read.
SELF_TASK_EXPECTED_GLOBS = {
    "input-liveness": ("**/*",),
    "version-lockstep": (
        "py/packages/*/pyproject.toml",
        "ci/version-lockstep/run.sh",
        "py/packages/paigasus-kernel/pyproject.toml",
        "py/packages/paigasus-proto/pyproject.toml",
        "py/pyproject.toml",
        "py/uv.lock",
        "rs/Cargo.lock",
        "rs/Cargo.toml",
        "rs/crates/bindings/paigasus-node-bindings/Cargo.toml",
        "rs/crates/bindings/paigasus-node-bindings/index.js",
        "rs/crates/bindings/paigasus-node-bindings/package.json",
        "rs/crates/bindings/paigasus-py-bindings/Cargo.toml",
        "rs/crates/bindings/paigasus-py-bindings/pyproject.toml",
        "rs/crates/bindings/paigasus-wasm/Cargo.toml",
        "rs/crates/bindings/paigasus-wasm/package.json",
        "rs/crates/libs/paigasus-kernel/Cargo.toml",
        "rs/crates/libs/paigasus-proto-derive/Cargo.toml",
        "rs/crates/libs/paigasus-proto/Cargo.toml",
    ),
    # SMA-572. repo:actionlint's whole authored declaration, and the reason the rest of this
    # file's pins are reachable at all. Checked from ci_targets.py, which runs inside
    # repo:affected-smoke — a DIFFERENT gate — so this is not self-judging: narrowing
    # repo:actionlint's inputs is a root-moon.yml edit, which schedules affected-smoke.
    "actionlint": ("**/*",),
    # SMA-572. These two were exempted in this design's first draft on the grounds that
    # repo:input-liveness asserts declared-glob liveness generically. That is wrong, and an
    # adversarial review caught it: task_inputs.py asserts a DECLARED glob still matches a
    # tracked file — it cannot see a REMOVED DECLARATION. Both lists carry entries whose
    # deletion moon.yml itself documents as fatal: publish-metadata's
    # .github/workflows/security-scan.yml ("Check 4 ASSERTS ON IT"; moon.yml:520-521) and
    # error-code's broad rs/crates/**/src/**/*.rs ("the one case it exists for would be the one
    # case it never runs on"; moon.yml:628-630). Both sets are STATIC — no runtime discovery —
    # so exact match is affordable, exactly as for version-lockstep's eighteen.
    # The three py/ entries below arrived with SMA-578's Python arm (P0/P1/P2) and are
    # load-bearing, not incidental: P0 discovers the PyPI-bound set by globbing
    # py/packages/*/pyproject.toml, and P2 asserts the README/LICENSE those manifests
    # declare exist on disk. Drop either and the gate stops being scheduled by a change to
    # the very files it reads — the drift this pin exists to catch. They are globs rather
    # than the literal paths the rest of this tuple uses because the scan set is discovered
    # at runtime: a literal list could not select the task for a py package that does not
    # exist yet, which was itself a review finding (a new PyPI-marked package otherwise
    # passed green). .github/workflows/wheels.yml was a fourth such entry until SMA-593:
    # P-D6 read it, and P-D6 now lives in repo:workflow-credentials, which declares its own
    # inputs. security-scan.yml stays — Check 4 still asserts on it.
    "publish-metadata": (
        "py/packages/*/LICENSE",
        "py/packages/*/README.md",
        "py/packages/*/pyproject.toml",
        "rs/crates/**/*",
        ".github/workflows/security-scan.yml",
        ".gitignore",
        "ci/publish-metadata/categories.py",
        "ci/publish-metadata/crates-io-categories.txt",
        "ci/publish-metadata/publishable.py",
        "ci/publish-metadata/run.sh",
        "rs/.cargo/config.toml",
        "rs/Cargo.lock",
        "rs/Cargo.toml",
        "rs/release-plz.toml",
        "rs/rust-toolchain.toml",
    ),
    # SMA-774 — the policy compiler under rs/tools/ emits error codes too, so the gate keys on its
    # sources and tests (the `moon.yml` task lists both globs).
    "error-code-single-site": (
        "ci/error-registry/**/*",
        "rs/crates/**/src/**/*.rs",
        "rs/tools/**/src/**/*.rs",
        "rs/tools/**/tests/**/*.rs",
        "contracts/proto/paigasus/common/v1/error.proto",
    ),
    # SMA-587/SMA-572. An EXPECTED entry, not an exemption: unlike release-parity's
    # ecosystem-specific globs, this gate's whole authored input set is two static globs, so an
    # exact-match pin is cheap and does not fight a legitimately growing list. moon.yml's own
    # comment on this task says the first glob is DELIBERATELY IDENTICAL to check.py's SCAN_GLOB —
    # "scheduling and scanning must not be able to drift apart" — which makes that glob's exact
    # text load-bearing here too: narrowing or renaming it silently reopens the gap it exists to
    # close (the one case this gate exists for — a NEW handler in a NEW file — becomes the one
    # case it never runs on).
    "http-extractor-envelope": (
        "ci/http-extractor/**/*",
        "rs/crates/services/*/src/adapters/http/**/*.rs",
    ),
    # SMA-593. Two globs, no literal files — MEASURED against moon 2.5.3, which reports this
    # task with an inputGlobs object holding both entries (plus the injected workspace-config
    # glob, filtered above) and NO inputFiles key at all. The first glob is deliberately
    # identical to workflow_credentials.py's SCAN_GLOB, which moon.yml's own comment on this
    # task records: scheduling and scanning must not be able to drift apart, so narrowing or
    # renaming it silently reopens the bypass-by-file-rename this gate exists to close. The
    # second is what makes WORKFLOW_CREDENTIALS_SH_CALL_SITES below reachable — drop it and
    # the pin stays green on exactly the PR that deletes the negative control it pins.
    "workflow-credentials": (
        ".github/workflows/*.y*ml",
        # Dot-prefixed workflows need their own glob — `*` matches no leading dot, in moon's
        # matcher or in python's. Waived in task_inputs.py's ALLOW_DEAD_INPUT as a forward
        # guard: it matches nothing today and must schedule the gate the day it does.
        ".github/workflows/.*.y*ml",
        "ci/workflow-credentials/**/*",
        # A LITERAL path, so moon resolves it into inputFiles and it sorts after both globs
        # (measured on 2.5.3). The gate shells out to the package manager, pinned in .prototools, so without
        # this input a package-manager bump could not invalidate a cached PASS.
        ".prototools",
        "ci/python-env/run.sh",
    ),
    # SMA-600. Five globs then one literal, in check_gate_inputs' comparison order (globs sorted,
    # then files sorted) — NOT the authored order in moon.yml. The first two are deliberately
    # identical to check.py's SCAN_GLOB and STUB_GLOB, which moon.yml's own comment on this task
    # records: scheduling and scanning must not be able to drift apart, so narrowing either one
    # silently reopens the gap the gate exists to close. The three manifest entries are what make
    # a cfg-gated #[pyfunction], a module-name rename, or a pyo3 bump re-key the gate.
    "pyo3-stub-drift": (
        "ci/pyo3-stub/**/*",
        "rs/crates/bindings/*/*.pyi",
        "rs/crates/bindings/*/Cargo.toml",
        "rs/crates/bindings/*/pyproject.toml",
        "rs/crates/bindings/*/src/**/*.rs",
        "rs/Cargo.lock",
    ),
    # SMA-539. Two globs then four literals, in check_gate_inputs' comparison order. The two py/
    # entries are the rule set and the ruff version pin; .moon/tasks/python.yml is what makes a
    # divergence between py:lint's invocation and this gate's re-key the gate (AC B5). Order
    # MEASURED against moon 2.5.3's `moon query tasks`: `ci/**/*.py` and `ci/ruff/**/*` are
    # reported as inputGlobs (sorted first), the other four as inputFiles (sorted after).
    "ruff-ci": (
        "ci/**/*.py",
        "ci/ruff/**/*",
        ".moon/tasks/python.yml",
        ".prototools",
        "ci/python-env/run.sh",
        "py/pyproject.toml",
        "py/uv.lock",
    ),
    # SMA-502. Four globs, no literal files, in check_gate_inputs' comparison order (globs sorted
    # first, then files sorted — there are none here). The negated entries keep built .next
    # trees out of the hash walk: .moon/workspace.yml deliberately omits '**/.next/**' from
    # hasher.ignorePatterns, so a ts/**/* glob alone would re-key this gate on every console build
    # while scanning nothing it hashed. Confirmed against `moon query projects`' resolved
    # inputGlobs/inputFiles for repo:next-public-free (moon 2.5.3): reported verbatim as authored,
    # no drop, rewrite or re-sort of a negated glob.
    # SMA-502 fix wave. Re-baselined from what `moon query projects` REPORTS, not from what was
    # authored: 'ts/apps/**/*' + 'ts/packages/**/*' left twelve tracked, SCANNED files outside the
    # declared inputs (ts/eslint.config.js, ts/package.json, ts/moon.yml, ts/pnpm-workspace.yaml,
    # ts/tsconfig.base.json, ts/.npmrc, ts/.prettierignore, ts/.prettierrc.js,
    # ts/commitlint.config.cjs, ts/scripts/check-config-only.mjs, both ts/tooling/*.mjs), so a PR
    # touching only one of those never scheduled the gate. 'ts/**/*' matches the gate's own corpus
    # expression; the first '!' entry keeps the console's built .next tree out of the hash walk.
    # SMA-510 added the second '!' entry, for the app-shell package's own `test-e2e` fixture build
    # under ts/packages/*/tests/e2e/fixture/.next (root moon.yml's `next-public-free` task records
    # the same measurement next to that entry).
    # SMA-511 added the '!ts/apps/*/tests/fixtures/*/.next/**' entry, for the iam-console's
    # client-boundary fixture builds, which run inside iam-console-ts:test.
    "next-public-free": (
        "!ts/apps/*/.next/**",
        "!ts/apps/*/tests/fixtures/*/.next/**",
        "!ts/packages/*/tests/e2e/fixture/.next/**",
        "ci/next-public/**/*",
        "ts/**/*",
    ),
    # SMA-513 PR 2b. Globs first, then literals, in check_gate_inputs' comparison order (globs
    # sorted, then files sorted — `.proto/plugins/helm.toml` sorts before `.prototools` because
    # `/` < `t`). The two helm files are the byte pin the golden files depend on: drop them and a
    # helm bump serves a cached PASS. The proto and the two TypeScript files are what check 1a
    # reads; drop one and a new capability slug or a changed derivation line no longer re-keys it.
    # SMA-688: the chain registry and the version files are what row 8a reads (SMA-799: six).
    "helm-render": (
        "charts/**/*",
        "ci/helm-render/**/*",
        # SMA-513 PR 3: row 7 renders the kind job's values files.
        "ci/kind/values/**/*",
        ".proto/plugins/helm.toml",
        ".prototools",
        "ci/images/chains.toml",
        "ci/python-env/run.sh",
        "contracts/proto/paigasus/common/v1/service_info.proto",
        "rs/crates/services/paigasus-agent-host/Cargo.toml",
        "rs/crates/services/paigasus-gateway/Cargo.toml",
        "rs/crates/services/paigasus-iam/Cargo.toml",
        "ts/apps/agents-console/package.json",
        "ts/apps/gateway-console/package.json",
        "ts/apps/iam-console/package.json",
        "ts/packages/paigasus-discovery/src/core/state.ts",
        "ts/packages/paigasus-proto/src/capability.ts",
    ),
    # SMA-714. CLAUDE.md holds the procedure the gate runs, and .prototools holds the moon pin,
    # the event most likely to move a report field. Drop either and the gate serves a cached
    # PASS on the exact edit it exists to catch.
    "moon-diagnosis-exec": (
        "ci/moon-diagnosis/**/*",
        ".prototools",
        "CLAUDE.md",
    ),
    # SMA-637. Six globs then one literal, in check_gate_inputs' comparison order (globs sorted,
    # then files sorted). MEASURED with moon 2.5.3's `moon query projects` on 2026-10-01.
    # ts/pnpm-lock.yaml is the entry SMA-519 exists for: the Next version drives this file's
    # content, so dropping it serves a cached PASS on a Next upgrade. The day an app with
    # next.config.mjs (or another extension) lands, moon.yml must add its glob, and this entry
    # must change in the same commit.
    "next-env-drift": (
        "ci/next-env/**/*",
        "ts/apps/*/app/**/*",
        "ts/apps/*/next-env.d.ts",
        "ts/apps/*/next.config.ts",
        "ts/apps/*/package.json",
        "ts/apps/*/tsconfig.json",
        "ts/pnpm-lock.yaml",
    ),
    # SMA-693. One glob then three literals, in check_gate_inputs' comparison order (globs sorted,
    # then files sorted). The workflow is what pin_check.py reads, rs/Cargo.lock is what the real
    # run reads through `git show HEAD:`, and .prototools pins the package manager the gate shells out to.
    # Drop any one and the gate serves a cached PASS on the exact edit it exists to catch.
    "wasm-lockstep": (
        "ci/wasm-lockstep/**/*",
        ".github/workflows/wasm-lockstep.yml",
        ".prototools",
        "ci/python-env/run.sh",
        "rs/Cargo.lock",
    ),
}

# SMA-592. contracts:generate's inputs, pinned to exact equality. This task is not a repo:* gate,
# but the step "Codegen drift gate" of ci.yml delegates its freshness to it: the step runs
# `moon run contracts:generate` and diffs the three generated dirs, so a dropped input makes the
# step compare the committed output against itself and pass having asserted nothing.
#
# Globs first, then files, each alphabetically — the order check_contracts_generate_inputs
# compares in, mirroring check_gate_inputs. The injected .moon/* glob is filtered before
# comparison and is deliberately absent here.
#
# The values are WORKSPACE-relative, as `moon query tasks` resolves them: a project-relative entry
# in contracts/moon.yml (`proto/**/*`) is reported prefixed with the project source
# (`contracts/proto/**/*`), while a `/`-prefixed workspace-relative entry (`/py/uv.lock`) is
# reported bare (`py/uv.lock`). SELF_TASK_EXPECTED_GLOBS above needs no such distinction because
# the `repo` project's source IS the workspace root, so both forms coincide there. Measured, not
# reasoned about — the two forms are indistinguishable in the authored moon.yml.
#
# The trade-off is accepted deliberately: a legitimate edit to these inputs reds the gate until
# this constant is updated. An edit to how the repo's codegen is keyed SHOULD stop a human.
CONTRACTS_GENERATE_INPUTS = (
    "contracts/proto/**/*",
    ".prototools",
    "ci/python-env/run.sh",
    "contracts/buf.gen.googleapis.yaml",
    "contracts/buf.gen.yaml",
    "contracts/buf.lock",
    "contracts/buf.yaml",
    "py/uv.lock",
)

# C3 checks the flag tail too. The first spec draft omitted it on the stated grounds that
# assert_include_relations "already owns the flag question" — it did not: that function read ci.yml
# only (SMA-1018 replaced it with assert_affected_query, because ci.yml has no such flag now).
# The documented LOCAL command still uses `moon ci`. Without this, it could
# lose --include-relations and silently under-build, which is the very behaviour that makes
# checking the docs worth doing (D6).
REQUIRED_DOC_FLAGS = ("--base origin/main", "--include-relations")

# C4 — this gate's own call sites in run.sh, and (SMA-553) repo:input-liveness's inside its own
# task script. Placing a gate inside repo:affected-smoke rather than making it a repo:* task of its
# own (D1) means C1 does NOT cover it: its execution depends on these lines, and deleting one
# leaves everything green. Matched WITH their bash suffixes because the bare name
# `assert_ci_targets` also appears in the function definition, so a name-only match would survive
# deleting the call.
#
# SMA-542 closed the actionlint half of this class: ACTIONLINT_SH_CALL_SITES below pins
# repo:actionlint's own call sites from here. In return, and as of the SMA-542 residual closure
# (PR 150 follow-up), check 8c in ci/actionlint/run.sh pins THESE two entries — this gate's own
# call sites, copied verbatim there as T_AFFECTED_GRAPH_CALL_SITES — from that independently
# scheduled file. Neither gate is now the sole judge of its own SCHEDULING (check 8 still pins
# `:affected-smoke`'s presence in `T`) nor of its own WIRING (check 8c pins these two lines
# directly): deleting `assert_ci_targets || SUITE_RC=1` used to remove C4 silently along with
# itself, with nothing outside ci/affected-graph/ able to notice — check 8c catches that now.
#
# What remains, and is inherent rather than an oversight, is the same shape check 8c's own comment
# names for its production call site (ci/actionlint/run.sh, ACTIONLINT_SH_CALL_SITES below):
# deleting THAT call site (the `done < <(affected_graph_wiring_verdict ...)` line) and this entry's
# `assert_ci_targets || SUITE_RC=1` in the SAME edit still silences both directions at once — two
# independently-scheduled gates are the most the graph offers, and closing a combined deletion
# needs a third, which only moves the same problem one level out.
RUN_SH_CALL_SITES = (
    "assert_ci_targets || SUITE_RC=1",
    # The `|| NEG_RC=1` suffix is as load-bearing as the command. Matching the prefix alone left
    # `--self-test || true` looking identical to a wired call site: the self-test still RUNS, its
    # failure is simply swallowed, and the negative control silently stops being able to report red
    # — the rotted-self-test outcome moon.yml's affected-smoke comment was written about. Both
    # entries now pin their propagation, symmetrically (CodeRabbit round 3), and check 8c in
    # ci/actionlint/run.sh mirrors that same suffix requirement from its own copy of these two
    # strings.
    '"$HERE/ci_targets.py" --self-test || NEG_RC=1',
    # SMA-638. The two entries above pin the CALLS; these two pin the only path that REACHES the
    # --self-test call. `run.sh` initialises NEGATIVE=0, so deleting the flag parse leaves the
    # --negative-control branch unentered: run.sh falls through to run_suite and exits 0 having
    # run the real suite twice. Both pinned strings are SUBSTRING-matched like their neighbours,
    # so a commented-out copy still satisfies them — recorded in ci/affected-graph/README.md,
    # not closed here. ci/actionlint/run.sh's T_AFFECTED_GRAPH_CALL_SITES carries the same two.
    '[ "${1-}" = "--negative-control" ] && NEGATIVE=1',
    'if [ "$NEGATIVE" = 1 ]; then',
)

# repo:input-liveness's resolved script must run BOTH its negative control and the real check —
# UNDER `set -euo pipefail`, which is pinned here as a THIRD required line and is as load-bearing
# as either invocation. Moon's `script:` blocks do not enable errexit, so a script's exit status is
# simply its LAST command's; deleting the pipefail line touches neither python3 line's TEXT, so a
# check that pinned only the two invocations would stay green while a failing `--self-test` is
# silently swallowed and only the real check's result is reported — the exact SMA-526
# rotted-negative-control failure moon.yml's own comment on this task cites (measured: with the
# line removed and a deliberately-failing first line, `moon run repo:input-liveness --force`
# reported "Tasks: 1 completed"). Deleting either python3 line leaves a task that still schedules,
# still exits 0, and asserts half (or none) of what its name claims. Its `inputs: ['**/*']` is
# asserted separately, by SELF_TASK_EXPECTED_GLOBS above.
#
# Unlike RUN_SH_CALL_SITES these are matched as WHOLE LINES, and the asymmetry is deliberate:
# `python3 ci/affected-graph/task_inputs.py` is a strict PREFIX of the same line plus
# ` --self-test`, so under a substring test deleting the REAL RUN would leave C4 green while the
# gate no longer ran at all. The run.sh entries cannot be whole-line matched in return — they are
# indented in the file and the second is a mid-line fragment — but they do not need to be: each
# already carries its `|| RC=1` propagation suffix, which makes it unambiguous (SMA-553 D10).
SELF_SCHEDULED_GATES = {
    "input-liveness": (
        "set -euo pipefail",
        "python3 ci/affected-graph/task_inputs.py --self-test",
        "python3 ci/affected-graph/task_inputs.py",
    ),
    # SMA-530. Three sibling tasks over one script, each with its own control: their
    # ECOSYSTEM-SPECIFIC inputs are distinct (moon.yml:81-85, 96-101, 112-119), so a PR
    # touching only ts/packages/paigasus-sdk/.releaserc.json selects release-parity-ts and
    # neither sibling — one shared control would leave that PR running a parity gate with
    # nothing proving it can report red. The input sets are NOT disjoint overall: all three
    # also list ci/release-parity/**/* and .prototools, which is why an edit under
    # ci/release-parity/ schedules all three.
    # Measured net cost +890ms/+733ms/+1111ms per task (~20%).
    #
    # WHOLE-LINE matched, and that is load-bearing in one direction here: the real-run line
    # is a strict PREFIX of the control line in all three tasks, so a substring test would
    # let the REAL RUN be deleted while this pin stayed green. `set -euo pipefail` is pinned
    # as a first-class required line for the reason recorded at :211-221 — Moon's script:
    # blocks have no errexit, so deleting it leaves both invocations' text untouched while a
    # failing control is silently swallowed.
    #
    # These pin the moon.yml INVOCATION only. The control BLOCK they invoke
    # (ci/release-parity/run.sh:60-69) is pinned separately by RELEASE_PARITY_SH_CALL_SITES
    # below — deleting the block while leaving the flag parse makes --negative-control fall
    # through to the real suite and exit 0, which these entries cannot see.
    "release-parity": (
        "set -euo pipefail",
        "ci/release-parity/run.sh --negative-control",
        "ci/release-parity/run.sh",
    ),
    "release-parity-py": (
        "set -euo pipefail",
        "ci/release-parity/run.sh --ecosystem python-semantic-release --negative-control",
        "ci/release-parity/run.sh --ecosystem python-semantic-release",
    ),
    "release-parity-ts": (
        "set -euo pipefail",
        "ci/release-parity/run.sh --ecosystem semantic-release --negative-control",
        "ci/release-parity/run.sh --ecosystem semantic-release",
    ),
    # SMA-576 — repo:version-lockstep, same four-line shape and the same reasoning end to end.
    # The pipefail line is exactly as load-bearing as any invocation: Moon takes a `script:`
    # block's status from its LAST command, so without it a failing `--self-test` or
    # `--negative-control` that has stopped being able to report red is masked by the real run
    # passing, and the gate ships with no proof it bites. The whole-line discipline matters here
    # for the same prefix reason as above — `bash ci/version-lockstep/run.sh` is a strict prefix
    # of BOTH the `--self-test` and the `--negative-control` line, so under a substring test
    # deleting the REAL RUN would leave this check green while CI only ever ran fixture tables and
    # a control against a synthetic tree and never looked at the repo's actual versions.
    # `--self-test` (SMA-576 fix-wave finding 1) closes the same "declared but never invoked"
    # rot this whole table exists to prevent: before this entry, nothing in CI ever ran
    # `run_self_tests` / `SELF_TEST_COUNT` / `site_verdict_self_test`, so they could bit-rot
    # silently while ci/version-lockstep/README.md kept presenting `--self-test` as part of the
    # guard.
    "version-lockstep": (
        "set -euo pipefail",
        "bash ci/version-lockstep/run.sh --self-test",
        "bash ci/version-lockstep/run.sh --negative-control",
        "bash ci/version-lockstep/run.sh",
    ),
    # SMA-572 — the three gates SMA-530 left out, plus repo:actionlint. Same three-line shape
    # and the same reasoning: Moon takes a `script:` block's status from its LAST command, so
    # `set -euo pipefail` is exactly as load-bearing as either invocation. Whole-line matched,
    # which is what makes the first two safe — `bash ci/publish-metadata/run.sh` is a strict
    # PREFIX of its own --negative-control line, so a substring test would report the script
    # fully wired after the REAL RUN had been deleted.
    #
    # repo:affected-smoke's third entry has NO TRUE-POSITIVE COVERAGE and that is deliberate:
    # any state in which the bare `ci/affected-graph/run.sh` line is absent is a state in which
    # THIS function never runs (run.sh:405-409 exits inside the --negative-control branch,
    # before run_suite at :412). Its real enforcement is check 8e in ci/actionlint/run.sh,
    # which is scheduled independently. It is kept here so the table's contract stays "every
    # line, one rule" — do not read it as coverage.
    "affected-smoke": (
        "set -euo pipefail",
        "ci/affected-graph/run.sh --negative-control",
        "ci/affected-graph/run.sh",
    ),
    "publish-metadata": (
        "set -euo pipefail",
        "bash ci/publish-metadata/run.sh --negative-control",
        "bash ci/publish-metadata/run.sh",
    ),
    # No prefix hazard here (--self-test and --single-site are distinct suffixes), but matched
    # whole-line like every other entry: the table's contract is one rule, not per-entry rules.
    "error-code-single-site": (
        "set -euo pipefail",
        "python3 ci/error-registry/check.py --self-test",
        "python3 ci/error-registry/check.py --single-site",
    ),
    # SMA-587/SMA-572 — repo:http-extractor-envelope, same three-line shape as
    # error-code-single-site above: `--self-test` runs first in the same script block (moon.yml's
    # own comment on this task: "a rotted checker must red rather than ship green"), and
    # `set -euo pipefail` is exactly as load-bearing as either invocation, since Moon takes a
    # `script:` block's status from its LAST command — without it a failing `--self-test` would be
    # masked by a passing `--check`. Its real-run line (`--check`) is NOT a prefix of its
    # self-test line, so unlike error-code-single-site's sibling entries there is no prefix hazard
    # here either, but it is matched whole-line like every other entry because the table's contract
    # is one rule, not per-entry rules.
    "http-extractor-envelope": (
        "set -euo pipefail",
        "python3 ci/http-extractor/check.py --self-test",
        "python3 ci/http-extractor/check.py --check",
    ),
    # SMA-593 — repo:workflow-credentials. FOUR lines, like version-lockstep and unlike the
    # three-line gates: a `--self-test` invocation as well as a `--negative-control`, because the
    # rule table lives in the checker (in-process) while the wiring rows live in run.sh, and
    # neither half proves the other can report red. All three modes go through run.sh rather than
    # calling the checker directly, so each gets the `probe` preflight — `python3
    # workflow_credentials.py` would fail on `import yaml` — and the wrapper's 3 -> 1 exit-code
    # translation. Whole-line matched like every other entry, and here that is load-bearing in the
    # usual direction: `bash ci/workflow-credentials/run.sh` is a strict PREFIX of BOTH flagged
    # lines, so under a substring test deleting the REAL RUN would leave this pin green while CI
    # only ever ran a fixture table and a synthetic control and never read the repo's workflows.
    # `set -euo pipefail` is exactly as load-bearing as any invocation: Moon takes a `script:`
    # block's status from its LAST command, so without it a failing self-test or control is masked
    # by the passing real run.
    "workflow-credentials": (
        "set -euo pipefail",
        "bash ci/workflow-credentials/run.sh --self-test",
        "bash ci/workflow-credentials/run.sh --negative-control",
        "bash ci/workflow-credentials/run.sh",
    ),
    # One command, so the script's status IS its status — there is no pipefail line to pin.
    # Registered mainly so its `inputs` pin below is not an orphan_globs row: repo:actionlint's
    # `['**/*']` is the premise that every check in ci/actionlint/run.sh (8, 8b, 8c, 8d and the
    # new 8e) runs on every PR, and until SMA-572 nothing asserted it. Narrowing it to
    # `.github/workflows/**` was a green edit that silently switched all five off.
    "actionlint": (
        "ci/actionlint/run.sh",
    ),
    # SMA-600 — repo:pyo3-stub-drift. FOUR lines, like version-lockstep and workflow-credentials:
    # a --self-test (a synthetic fixture table) AND a --negative-control (the REAL tree, three
    # mutations), because neither proves the other can report red. `set -euo pipefail` is exactly
    # as load-bearing as any invocation — Moon takes a `script:` block's status from its LAST
    # command, so without it a failing self-test or control is masked by the passing real run.
    # Whole-line matched: `python3 ci/pyo3-stub/check.py` is a strict PREFIX of all three, so a
    # substring test would report the gate fully wired after any one had been deleted.
    "pyo3-stub-drift": (
        "set -euo pipefail",
        "python3 ci/pyo3-stub/check.py --self-test",
        "python3 ci/pyo3-stub/check.py --negative-control",
        "python3 ci/pyo3-stub/check.py --check",
    ),
    # SMA-539. Four lines, like the other self-scheduled gates: `set -euo pipefail` is what makes
    # a failing control propagate, since Moon takes a `script:` block's status from its LAST
    # command.
    "ruff-ci": (
        "set -euo pipefail",
        "bash ci/ruff/run.sh --self-test",
        "bash ci/ruff/run.sh --negative-control",
        "bash ci/ruff/run.sh",
    ),
    # SMA-502. Four lines, like the other self-scheduled gates: `set -euo pipefail` is what makes
    # a failing control propagate, since Moon takes a `script:` block's status from its LAST
    # command.
    "next-public-free": (
        "set -euo pipefail",
        "bash ci/next-public/run.sh --self-test",
        "bash ci/next-public/run.sh --negative-control",
        "bash ci/next-public/run.sh",
    ),
    # SMA-513 PR 2b. Four lines, like the other self-scheduled gates: `set -euo pipefail` is what
    # makes a failing control propagate, since Moon takes a `script:` block's status from its LAST
    # command. Whole-line matched: `bash ci/helm-render/run.sh` is a strict PREFIX of both flagged
    # lines, so a substring test would report the gate wired after the REAL RUN was deleted.
    "helm-render": (
        "set -euo pipefail",
        "bash ci/helm-render/run.sh --self-test",
        "bash ci/helm-render/run.sh --negative-control",
        "bash ci/helm-render/run.sh",
    ),
    # SMA-714. Four lines, like the other self-scheduled gates. Whole-line matched:
    # `bash ci/moon-diagnosis/run.sh` is a strict PREFIX of both flagged lines.
    "moon-diagnosis-exec": (
        "set -euo pipefail",
        "bash ci/moon-diagnosis/run.sh --self-test",
        "bash ci/moon-diagnosis/run.sh --negative-control",
        "bash ci/moon-diagnosis/run.sh",
    ),
    # SMA-637. Three lines: a --negative-control and no --self-test (spec §8 leaves the self-test
    # out). `set -euo pipefail` is what makes a failing control propagate, since Moon takes a
    # `script:` block's status from its LAST command. Whole-line matched:
    # `bash ci/next-env/run.sh` is a strict PREFIX of the flagged line.
    "next-env-drift": (
        "set -euo pipefail",
        "bash ci/next-env/run.sh --negative-control",
        "bash ci/next-env/run.sh",
    ),
    # SMA-693. Four lines, like the other self-scheduled gates. Whole-line matched:
    # `bash ci/wasm-lockstep/run.sh` is a strict PREFIX of both flagged lines.
    "wasm-lockstep": (
        "set -euo pipefail",
        "bash ci/wasm-lockstep/run.sh --self-test",
        "bash ci/wasm-lockstep/run.sh --negative-control",
        "bash ci/wasm-lockstep/run.sh",
    ),
}

# SMA-530. A script-pinned gate whose `inputs` are NOT separately pinned must say so here,
# with a reason — the repo's established idiom (T_EXEMPT, ALLOW_DEAD_INPUT,
# ALLOW_NO_CARGO_BACKING, BRANCH_SKIP, COE_SKIP all work this way).
#
# Why an exemption rather than dropping the pairing rule: repo:affected-smoke's own inputs
# are the most load-bearing input list in the repo (moon.yml:160-197, several entries
# carrying explicit do-not-remove comments), so when it is script-pinned later it MUST also
# have its globs pinned. A plain subset rule would let that be skipped in silence.
SELF_TASK_GLOBS_EXEMPT = {
    "release-parity": (
        "narrow ecosystem-specific globs, unlike input-liveness's `**/*` which IS the thing "
        "that gate exists to protect; declared-glob liveness is asserted generically by "
        "repo:input-liveness (ci/affected-graph/task_inputs.py), so a second exact-match copy "
        "here would red on every legitimate inputs edit and buy nothing"
    ),
    "release-parity-py": "as release-parity",
    "release-parity-ts": "as release-parity",
    # SMA-572/SMA-573. NOT a skip — a delegation, and the harder half of this issue. This gate's
    # twenty inputs are the most load-bearing list in the repo (every pin in this file is
    # reachable only because it lists `moon.yml`), so they ARE pinned — by check 8e in
    # ci/actionlint/run.sh, which is scheduled independently of this gate. An entry in
    # SELF_TASK_EXPECTED_GLOBS instead would make repo:affected-smoke the sole judge of its own
    # reachability, which is the exact defect SMA-573 exists to close; it would also be an exact
    # match against a list that legitimately grows every time a gate keys on a new directory.
    # ACTIONLINT_SH_CALL_SITES pins check 8e's production call site AND its table's arity floor,
    # so this delegation cannot rot silently.
    "affected-smoke": (
        "inputs pinned by check 8e in ci/actionlint/run.sh instead — an entry here would make "
        "this gate the sole judge of its own reachability, and exact-match a twenty-entry "
        "list that legitimately grows; ACTIONLINT_SH_CALL_SITES pins 8e's call site and arity "
        "floor so the delegation cannot rot (SMA-572/SMA-573)"
    ),
}

# SMA-539. task name -> reason a `repo:*` task whose RESOLVED `script:` mentions `--self-test`
# or `--negative-control` is deliberately absent from SELF_SCHEDULED_GATES above.
#
# SHIPS EMPTY, and that is the point: it is the sanctioned escape, not a live exemption. It exists
# because Task 4 registered `repo:ruff-ci` in moon.yml, ci.yml's `T` and CLAUDE.md — three correct
# edits — while leaving it out of SELF_SCHEDULED_GATES entirely, and `repo:affected-smoke` still
# passed at rc 0: the three self-scheduled-gate registries in this file (SELF_SCHEDULED_GATES,
# SELF_TASK_EXPECTED_GLOBS, T_EXEMPT-shaped tables) only validate entries already present as KEYS,
# never the completeness of the key set itself against what moon actually reports running. Nothing
# short of a human noticing caught it. check_self_scheduled_coverage below closes that gap by
# deriving the "must be registered" set from moon's own resolved script text instead of from
# another hand-maintained list, so the next `ruff-ci` reds instead of shipping silent.
#
# An entry here is a RECORDED DECISION, mirroring T_EXEMPT/ALLOW_DEAD_INPUT/BRANCH_SKIP: the
# reason string is required (a blank one is itself an assertion failure), and an entry naming a
# task whose script no longer mentions either flag is reported stale — the same "a typo is loud,
# a leftover is silent" reasoning T_EXEMPT's stale_exempt row and check_forward's docstring give.
SELF_SCHEDULED_COVERAGE_EXEMPT = {}

# SMA-512, fix wave (final review). The tailwind-source guard checks ONE app per invocation
# (`--app <dir>`), so an app that never invokes it is simply unguarded — the silent skip the
# parameterization was meant to remove, moved rather than closed. Every ts/apps/* directory (one
# with a `package.json` — the same test ci/next-env/run.sh applies) must therefore be a member of
# this set, and its Moon project's RESOLVED `test` script must carry all three lines the guard
# needs: the self-test and the negative control prove the assertion can fire, and the real run for
# THAT app is the assertion.
#
# This is a SET of app names now, not a dict of hand-copied lines. The original shape stored three
# literal lines per app, so an entry for a second app could read `--app ts/apps/iam-console` —
# copied from the only existing entry — and MEASURE AS PASSING, because nothing tied the stored
# text to the key it lived under. The three expected lines are now DERIVED from the app name by
# `_expected_tailwind_lines` below, so there is nowhere left to write the wrong one: naming an app
# here means "this app's guard invocation must match `_expected_tailwind_lines(<name>)`," full
# stop.
TAILWIND_GUARD_INVOCATIONS = {"agents-console", "gateway-console", "iam-console"}


def _expected_tailwind_lines(app):
    """The three ci/tailwind-source/run.mjs invocation lines `app`'s `test` script must carry.

    DERIVED, not stored, so a registry entry can no longer name another app's `--app` directory
    (fix-wave finding A) and an entry can no longer register with fewer than three lines (the old
    per-app tuple could hold any length; a set membership check cannot).
    """
    run = "node ../../../ci/tailwind-source/run.mjs"
    return (
        f"{run} --self-test",
        f"{run} --negative-control",
        f"{run} --app ts/apps/{app}",
    )

# C4, actionlint half (SMA-542). repo:actionlint's self-tests, mutation battery, and the check-8,
# check-8b, check-8c AND check-8d production call sites are each invoked from ONE call site inside
# ci/actionlint/run.sh. That script cannot assert its own invocation — deleting the self-test calls
# was the sole survivor of SMA-525's mutation battery, deleting the check-8 call site was fix-wave
# finding I1, deleting the check-8b call site reopened that SAME defect one round later (CodeRabbit
# round 4, finding C1) on the check that replaced check-8 as the primary guard, and check-8c and
# check-8d are each their own SMA-542 residual closure (PR 150 follow-up, closing L6 and L12
# respectively) — so the assertion lives here, in a gate scheduled independently of it. The reverse
# direction is check 8 (still-`:affected-smoke`-in-`T`) and check 8c (still-invokes-ci_targets.py,
# i.e. RUN_SH_CALL_SITES above) in that same script: neither gate is the sole judge of its own
# scheduling OR its own wiring.
#
# REACHABILITY IS NOT AUTOMATIC. This check only runs when repo:affected-smoke is scheduled, so
# moon.yml lists `ci/actionlint/**/*` among its inputs. Without that entry a PR deleting these
# lines would not schedule this task at all, while repo:actionlint (inputs: ['**/*']) still ran and
# asserted nothing — the exact defect this closes. Do not remove that input.
#
# Matched as WHOLE LINES, like SELF_SCHEDULED_GATES and unlike RUN_SH_CALL_SITES:
# `run_self_tests` is a strict substring of its own definition line `run_self_tests() {`, so a
# substring test would report the file as wired after the call had been deleted. The third,
# fourth, fifth and sixth entries, the `done < <(...)` lines closing check 8's, check 8b's, check
# 8c's and check 8d's production `while` loops, are unambiguous the same way: `ci_target_floor_
# verdict`, `all_invocation_verdicts`, `affected_graph_wiring_verdict` and
# `block_execution_verdict` are each also invoked from inside their own self-test fixtures (e.g.
# `ci_target_floor_verdict "$tmp"` / `all_invocation_verdicts "$tmp" "$skip"` /
# `affected_graph_wiring_verdict "$tmp"` / `block_execution_verdict "$tmp"`), but none of those
# calls is the whole `done < <(...)` line that schedules the PRODUCTION run, so a whole-line match
# cannot confuse them. The third entry closed fix-wave finding I1 (the reviewer deleted that exact
# block and measured: full gate rc 0, this gate PASS, with T_FLOOR/swallowed/continue-on-error
# asserting nothing until it closed). The fourth entry closes the SAME defect reopened one round
# later against check 8b (CodeRabbit round 4, finding C1) — measured the same way: deleting the
# whole "# Check 8b ..." block left run.sh at rc 0 and this gate PASSing, because
# invocation_allowlist_self_test still calls the function; only the production `done < <(...)` line
# proves it is also applied to the real ci.yml. The fifth entry closes check 8c's OWN production
# call site the same way — without it, deleting check 8c's block would leave run.sh at rc 0 and
# THIS gate PASSing, because affected_graph_wiring_self_test still calls the function, which is
# exactly the recursive version of the residual check 8c itself exists to close: pinning check 8c
# by anything OTHER than its own production line would make it the sole judge of its own wiring.
# The sixth entry closes check 8d's OWN production call site the same way (SMA-542 residual
# closure, PR 150 follow-up — closing README L12) — without it, deleting check 8d's block would
# leave run.sh at rc 0 and THIS gate PASSing, because block_execution_self_test still calls the
# function.
#
# SMA-612 — the pipe-capacity preflight in ci/actionlint/run.sh. Its call line sits at run.sh's
# top level and is pinned at COLUMN 0 (ACTIONLINT_SH_CALL_SITES). The six lines inside
# pipe_capacity_preflight() carry real leading whitespace, so they are pinned stripped
# (ACTIONLINT_SH_INDENTED_CALL_SITES). The check-10 precedent pins the call, the status capture
# and the routing arms for the same reason: a one-token edit to any one of them (a constant in
# place of the capture, an empty `small)` arm, a deleted status guard) disables the preflight
# while every other pinned line stays byte-identical. Kept as named tuples so the self-test below
# can drive its deletion and indentation rows from them.
PIPE_CAPACITY_CALL_SITES = (
    '[ "$SELF_TEST_ONLY" = 1 ] || pipe_capacity_preflight',
)
PIPE_CAPACITY_INDENTED_CALL_SITES = (
    "grep -qxF 'actionlint = \"1.7.12\"' .prototools || infra \".prototools no longer pins actionlint 1.7.12. The pipe-capacity probe (SMA-612) exists only for that version. Re-decide it per docs/superpowers/specs/2026-09-19-sma-612-actionlint-pipe-capacity-design.md D9.\"",
    'pc_out="$( (cd py && bash ../ci/python-env/run.sh run py python3 -c "$PIPE_CAPACITY_PROBE_PY") | tail -n1)" || pc_rc=$?',
    '[ "$pc_rc" -eq 0 ] || infra "the pipe-capacity probe failed (rc $pc_rc) via \'ci/python-env/run.sh run py\'. No check ran."',
    'case "$(pipe_capacity_verdict "$pc_out")" in',
    'small) infra "a new pipe on this host holds only $pc_out bytes (floor $PIPE_CAPACITY_FLOOR). With pipes this small, the gate cannot finish: bash 5.x here-strings in its own self-tests deadlock above $pc_out bytes, and the pinned actionlint writes each run: script into shellcheck\'s stdin before it starts shellcheck (rhysd/actionlint#650). No check ran. See ci/actionlint/README.md, \\"Small pipes on macOS\\"." ;;',
    '*) infra "the pipe-capacity probe printed \'$pc_out\', not a positive integer. No check ran." ;;',
)
# SMA-1018 — checks 8f and 8g. Each has a line that reports every verdict as a failure and the
# `done < <(...)` line that applies the check to the real file. The self-tests call the verdict
# functions too, so without these pins a deleted loop leaves the gate green, and a later edit can
# then delete the workflow step. A named tuple so that the self-test below can drive its rows from it.
WORKFLOW_STEP_CALL_SITES = (
    '[ -z "$verdict" ] || fail "check 8f: the cargo lockfile step of ci.yml is wrong: $verdict"',
    'done < <(cargo_lock_step_verdict .github/workflows/ci.yml ${T_CARGO_LOCK_STEP_REQUIRED+"${T_CARGO_LOCK_STEP_REQUIRED[@]}"})',
    '[ -z "$verdict" ] || fail "check 8f: ci/cargo-lock-integrity/run.sh is wrong: $verdict"',
    'done < <(script_pin_verdict ci/cargo-lock-integrity/run.sh ${T_CARGO_LOCK_SH_CALL_SITES+"${T_CARGO_LOCK_SH_CALL_SITES[@]}"})',
    '[ -z "$verdict" ] || fail "check 8g: the shard check step of ci.yml is wrong: $verdict"',
    'done < <(cargo_lock_step_verdict .github/workflows/ci.yml ${T_CI_SHARDS_STEP_REQUIRED+"${T_CI_SHARDS_STEP_REQUIRED[@]}"})',
    '[ -z "$verdict" ] || fail "check 8g: ci/ci-shards/run.sh is wrong: $verdict"',
    'done < <(script_pin_verdict ci/ci-shards/run.sh ${T_CI_SHARDS_SH_CALL_SITES+"${T_CI_SHARDS_SH_CALL_SITES[@]}"})',
    '[ -z "$verdict" ] || fail "check 8g: ci/ci-shards/shards.py is wrong: $verdict"',
    'done < <(script_pin_verdict ci/ci-shards/shards.py ${T_CI_SHARDS_PY_CALL_SITES+"${T_CI_SHARDS_PY_CALL_SITES[@]}"})',
)
#
# COLUMN 0, not stripped-both-sides (CodeRabbit, PR 150). check_self_invocation used to build
# `actionlint_lines` with `line.strip()`, so a required line was satisfied by that exact TEXT
# appearing anywhere in the file — including indented inside `if false; then … fi` or a heredoc,
# neither of which ever executes. Wrapping one of these six calls in a conditional block is
# exactly the shape a false negative would take, and it conventionally INDENTS the wrapped line, so
# matching now requires no leading whitespace at all (trailing whitespace is still stripped). This
# is a deliberate ASYMMETRY with the other three haystacks, not an oversight: RUN_SH_CALL_SITES
# matches substrings because its lines are indented inside a bash function, and
# SELF_SCHEDULED_GATES and RELEASE_PARITY_SH_CALL_SITES strip both sides because their lines are
# indented (moon task scripts inside YAML; the `if` body inside run.sh) — all three would break
# under a column-0 requirement. This haystack is different: `run_self_tests`,
# `selftest_mutation_battery` and all four `done < <(...)` lines all sit at run.sh's TOP LEVEL
# (verified: none is nested in a function, `if`, or loop), so column 0 is where the real, executing
# call sites actually live, and is available as a signal here in a way it is not for the other three.
#
# THIS IS NOT REACHABILITY ANALYSIS, and does not claim to be — parsing bash control flow in
# Python is fragile and out of scope (spec decision). What it does NOT close: a required line
# copied into an UNINDENTED `if false; then … fi` block, or an unindented heredoc, still satisfies
# it — column 0 rejects the common case (an indented copy) without attempting the general one. That
# residual is recorded in ci/actionlint/README.md's Limitations section.
#
# PROPAGATION CONTRACT — these entries carry no `|| RC=1` suffix, and that is not the hole
# RUN_SH_CALL_SITES' suffixes close. `run_self_tests` and `selftest_mutation_battery` report through
# run.sh's global `FAILED`, as its ten self-tests already do (run.sh:43-46); NONE of the four
# `done < <(...)` lines has anything to propagate — each is the tail of a `while` loop whose body
# already calls `fail()` per verdict. The consequence is that a future `run_self_tests || FAILED=1` (or an
# equally harmless reformat of any `done < <(...)` line) would red this check even though it is
# harmless; restore the bare line, or update this constant.
ACTIONLINT_SH_CALL_SITES = (
    "run_self_tests",
    "selftest_mutation_battery",
    "done < <(ci_target_floor_verdict .github/workflows/ci.yml)",
    # Check 8b's production call site (SMA-542 CodeRabbit round 4, finding C1) — reopens fix-wave
    # I1 one check later: deleting the whole "# Check 8b ..." block from run.sh left the full gate
    # at rc 0 and this gate PASSing, because invocation_allowlist_self_test still calls the
    # FUNCTION; only this line proves it is also applied to the real ci.yml. Whole-line matched
    # for the same reason as the entry above it: `all_invocation_verdicts` also appears inside
    # the self-test fixtures (`all_invocation_verdicts "$tmp" "$skip"` and
    # `all_invocation_verdicts /nonexistent/ci.yml`), so a substring test would be satisfied
    # by those and survive deleting this exact line.
    'done < <(all_invocation_verdicts .github/workflows/ci.yml "$REPORTED_LINENOS")',
    # Check 8c's production call site (SMA-542 residual closure, PR 150 follow-up) — the reverse
    # pin: repo:actionlint's own check that ci/affected-graph/run.sh still invokes THIS gate
    # (RUN_SH_CALL_SITES, above). Same shape as the two entries above it: `affected_graph_wiring_
    # verdict` is also called from inside its own self-test fixture
    # (`affected_graph_wiring_verdict "$tmp"`), so a substring test would be satisfied by that call
    # and survive deleting this exact production line.
    "done < <(affected_graph_wiring_verdict ci/affected-graph/run.sh)",
    # Check 8d's production call site (SMA-542 residual closure, PR 150 follow-up — closes
    # ci/actionlint/README.md's L12): the block-execution check that closes the "wrap the whole
    # invocation block in an always-false conditional" gap check 8b's line-shaped matching cannot
    # see. Same shape as the three entries above it: `block_execution_verdict` also appears inside
    # its own self-test fixtures (`block_execution_verdict "$tmp"`,
    # `block_execution_verdict /nonexistent/ci.yml`, ...), so a substring test would be satisfied
    # by those and survive deleting this exact production line.
    "done < <(block_execution_verdict .github/workflows/ci.yml)",
    # Check 8e's production call site (SMA-572/SMA-573) — the pin that makes
    # SELF_TASK_GLOBS_EXEMPT["affected-smoke"] a delegation rather than a skip. Same shape as
    # the four entries above it: `affected_smoke_block_verdict` is also called from inside its
    # own self-test fixtures (`affected_smoke_block_verdict "$tmp"`,
    # `affected_smoke_block_verdict /nonexistent/moon.yml`), so a substring test would be
    # satisfied by those and survive deleting this exact production line.
    "done < <(affected_smoke_block_verdict moon.yml)",
    # ...and the INPUT table's arity floor, which is a second, different hole. The verdict
    # function iterates its table, so an EMPTIED table emits zero verdicts and the gate passes
    # having asserted nothing — MEASURED before this floor existed: with the array replaced by
    # `()`, `affected_smoke_block_verdict moon.yml` emitted 0 lines against the real, fully
    # wired file. Check 8c never needed this because its table is a verbatim dual copy of
    # RUN_SH_CALL_SITES above and the other copy still asserts the lines; 8e deliberately keeps
    # its set at one site, so the floor is what makes shrinking it a two-file edit across two
    # independently scheduled gates.
    '[ "${#T_AFFECTED_SMOKE_REQUIRED_INPUTS[@]}" -ge 20 ] || infra "check 8e: T_AFFECTED_SMOKE_REQUIRED_INPUTS has ${#T_AFFECTED_SMOKE_REQUIRED_INPUTS[@]} entries, expected at least 20"',
    # ...and the SCRIPT table's arity floor, the same hole one table over — but closing a
    # strictly narrower gap, which is why it is worth its own entry rather than being read as
    # a duplicate of the line above. SELF_SCHEDULED_GATES["affected-smoke"] already asserts
    # the three script lines EXIST, as an unordered set of stripped lines; what it structurally
    # cannot see is their ORDER, and reading them in order is the one thing check 8e was added
    # to contribute. Empty T_AFFECTED_SMOKE_REQUIRED_SCRIPT and 8e's loop iterates nothing, so
    # `set -euo pipefail` moved below the invocations stops being caught by ANY gate — moon
    # takes a script block's status from its LAST command, so the negative control's failure is
    # then swallowed. Without this entry that deletion plus the emptying is a ONE-FILE edit;
    # with it, it is a two-file edit across two independently scheduled gates, which is exactly
    # what the comment above the floors in run.sh claims of BOTH of them.
    '[ "${#T_AFFECTED_SMOKE_REQUIRED_SCRIPT[@]}" -ge 3 ] || infra "check 8e: T_AFFECTED_SMOKE_REQUIRED_SCRIPT has ${#T_AFFECTED_SMOKE_REQUIRED_SCRIPT[@]} entries, expected at least 3"',
    # SMA-579 — check 10's production call site, at run.sh's top level (verified: not nested in
    # a function, if, or loop) — column 0 like every other entry above. Deleting it stops
    # release_guard.py from ever being invoked against the real workflow file.
    'release_guard_py .github/workflows/release.yml > "$RG_OUT"',
    # ...and the fail-closed exit-2 ROUTING that turns the guard's `infra` exit 2 into a hard
    # stop. Task 4 shipped with this read through `done < <(…)`, which discards the subprocess
    # exit status — the guard's exit-2 abort produced no stdout, the read loop saw nothing, and
    # the gate finished rc 0 having asserted nothing. run.sh:2050 documents that exact class for
    # affected_graph_wiring_verdict; this pins it closed here too. Deleting just this `if` line
    # is a one-line edit that silently restores the swallow: the gate keeps running, keeps
    # reporting violations, and stops failing closed.
    'if [ "$rg_rc" -eq 2 ]; then',
    # ...and the CAPTURE of that status (SMA-579 fix round 3, Minor 7). The line above is only as
    # good as the variable it reads. `rg_rc=$?` is not a call site, but replacing it with
    # `rg_rc=0` — a single-token edit — deadens BOTH routing lines below it while leaving their
    # text byte-identical, so every other pin in this registry stays satisfied. That is strictly
    # narrower than the "dead copy in a never-executed block" residual its siblings accept, which
    # is why it is worth its own entry rather than being read as over-pinning.
    "rg_rc=$?",
    # ...and the CATCH-ALL arm (SMA-579 fix round 3, Critical 1). Routing only rc 2 left the gate
    # failing OPEN on every other non-zero status: run.sh is `set -uo pipefail` with NO -e, so an
    # unrouted status leaves $RG_OUT empty, the read loop finds nothing and FAILED stays 0.
    # MEASURED: with the production call replaced by `( exit 127 )` — the status a missing package manager
    # produces from the WRAPPER, which is NOT the guard's own 2 — the full gate exited 0 before
    # this arm existed and exits 2 after it. Deleting this one line restores that fail-open while
    # every other entry here stays green, which is exactly the shape this registry exists to catch.
    'elif [ "$rg_rc" -ne 0 ] && [ "$rg_rc" -ne 1 ]; then',
    # SMA-603 — check 11's production call site, at run.sh's top level (verified: not nested in
    # a function, if, or loop) — column 0 like every other entry above. Deleting it stops
    # ci/release-plan/run.sh from ever being invoked against the real repository.
    "release_plan_sh --assert || rp_rc=$?",
    # SMA-603 fix round 1 (review I1) — check 11's exit-status ROUTING, the same shape as check
    # 10's own `if`/catch-all-`elif` pair pinned above. MEASURED on a copy: deleting the whole
    # `if [ "$rp_rc" -eq 2 ]; then … elif … elif … fi` block leaves every OTHER pin in both
    # tuples satisfied, `repo:affected-smoke` green, and a `release_plan_sh` forced to return 1
    # silently swallowed — the gate exits 0 printing nothing about check 11. With the block
    # intact the same mutation correctly exits 1. `rp_rc=0` needs NO pin of its own: deleting
    # that line leaves `$rp_rc` unbound when `release_plan_sh` is later read under `set -u`,
    # which aborts the script outright — it already fails closed without help, so do not add a
    # fourth pin for it thinking this is an oversight.
    'if [ "$rp_rc" -eq 2 ]; then',
    'elif [ "$rp_rc" -ne 0 ]; then',
    # SMA-603 fix round 2 (re-review, new finding) — check 11's MIDDLE routing branch, the one
    # that calls `fail()` on a real detected violation (rc 1). NOT a repeat of the silent-green
    # shape above: the gate still exits non-zero without this branch, since rc 1 falls through to
    # the `-ne 0` catch-all and that arm calls `infra`. It is a MISCLASSIFICATION gap instead — a
    # genuine "the repository is wrong" verdict gets announced as "infrastructure broke", exactly
    # the split ci/release-plan/run.sh's own header says nothing may collapse. MEASURED: deleting
    # only this branch fires no other pin here.
    'elif [ "$rp_rc" -eq 1 ]; then',
    # SMA-597 — check 12's production call site, at run.sh's top level (verified: not nested in
    # a function, if, or loop) — column 0 like every other entry above. Same shape as checks
    # 8b-8e: `doc_diagnosis_verdict` is also called from inside its own self-test fixtures, so a
    # substring test would be satisfied by those and survive deleting this exact production line,
    # leaving check 7's counter, check 9's battery and SELF_TEST_COUNT all green while the corpus
    # stops being guarded.
    'done < <(doc_diagnosis_verdict "$DD_LIST")',
    # ...and the CORPUS arity floor, the vacuous-pass guard. doc_diagnosis_verdict iterates a
    # corpus, so an empty one emits zero rows and check 12 passes having asserted nothing —
    # `∅ ⊆ allowlist`. Check 12 uses a SUBSET rule deliberately (the corpus should only ever
    # shrink), which removes the strict-equality control that would otherwise catch this, so the
    # floor is the only thing standing in its place. Same reasoning as check 8e's two floors above.
    '[ "$DD_N" -ge 60 ] || infra "check 12: the corpus command found $DD_N files carrying the token, expected at least 60 — it has probably stopped matching, and an empty corpus would pass this check having asserted nothing"',
    # ...and the REQUIRED-LITERALS floor. Assertion B iterates its table too: empty it and the
    # CLAUDE.md block passes on "markers present and non-empty" alone, which a single space
    # satisfies — the likeliest real failure being an unrelated CLAUDE.md trim that leaves the
    # markers behind.
    '[ "${#DOC_DIAGNOSIS_REQUIRED_LITERALS[@]}" -ge 5 ] || infra "check 12: DOC_DIAGNOSIS_REQUIRED_LITERALS has ${#DOC_DIAGNOSIS_REQUIRED_LITERALS[@]} entries, expected at least 5"',
    # ...and the ALLOWLIST arity floor — the third table of the same shape, and the one that
    # shipped without a floor in round 1. MEASURED on bash 3.2.57, the macOS system bash this
    # repo's stated compat target: with CIREPORT_MENTIONS_ALLOWED emptied,
    # `for entry in "${CIREPORT_MENTIONS_ALLOWED[@]}"` is an unbound-variable error under `set -u`.
    # That kills the process substitution below rather than the gate, so doc_diagnosis_verdict
    # emits zero rows, the while loop's unrouted status hides it, and assertion A passes having
    # asserted nothing — the `∅ ⊆ allowlist` shape two entries up, arriving by a second route.
    # bash 4.4+ reds instead (measured at 5.3.15), so the hole is specifically on the platform
    # this gate runs on locally. `-ge 3`, not `-ge 1`: the allowlist is fixed at exactly the three
    # structural rows (this file, its README, CLAUDE.md), so a fourth row is a deliberate
    # re-baseline, the same as the other two floors.
    '[ "${#CIREPORT_MENTIONS_ALLOWED[@]}" -ge 3 ] || infra "check 12: CIREPORT_MENTIONS_ALLOWED has ${#CIREPORT_MENTIONS_ALLOWED[@]} entries, expected at least 3"',
    # ...and Assertion B's OWN production call site (fix-wave Finding 1, review of SMA-597) — a
    # SEPARATE application of doc_diagnosis_verdict's shape one function over:
    # `claude_md_block_verdict` is likewise called from inside its own self-test fixtures, so a
    # substring test would be satisfied by those and survive deleting this exact production line.
    # MEASURED: deleting run.sh's whole Assertion B read loop (the block ending in this line)
    # left `python3 ci/affected-graph/ci_targets.py` at rc 0 and `ci/actionlint/run.sh` at rc 0 —
    # check 7's counter, check 9's battery and SELF_TEST_COUNT=14 all stayed green, because
    # `claude_md_block_verdict` is still exercised from its own fixtures. Without this entry,
    # Assertion B stops being applied to the real CLAUDE.md while every gate in the repo reports
    # PASS, and the moon-diagnosis procedure this check exists to protect could then be deleted
    # from CLAUDE.md with nothing to notice.
    "done < <(claude_md_block_verdict CLAUDE.md)",
    # SMA-647 — check 13's corpus listing, its five corpus-floor lines and its production call
    # site, at run.sh's top level, column 0 like every other entry above. Same reasons as check
    # 12's four: `early_exit_reader_verdict` is also called from its own self-test, so only this
    # exact production line proves the REAL corpus is scanned, and an empty or partial corpus
    # passes having asserted nothing unless its listing and floor are pinned too.
    "git ls-files -- ':(glob)**/*.sh' ':(glob).github/workflows/*.yml' ':(glob).github/workflows/*.yaml' 'moon.yml' ':(glob)**/moon.yml' ':(glob).moon/**/*.yml' 'lefthook.yml' > \"$EE_LIST\"",
    'grep -qxF \'ci/actionlint/run.sh\' "$EE_LIST" || infra "check 13: corpus floor: ci/actionlint/run.sh is not listed, so a pathspec stopped matching"',
    'grep -qxF \'.github/workflows/ci.yml\' "$EE_LIST" || infra "check 13: corpus floor: .github/workflows/ci.yml is not listed, so a pathspec stopped matching"',
    'grep -qxF \'moon.yml\' "$EE_LIST" || infra "check 13: corpus floor: moon.yml is not listed, so a pathspec stopped matching"',
    'grep -qxF \'.moon/tasks.yml\' "$EE_LIST" || infra "check 13: corpus floor: .moon/tasks.yml is not listed, so a pathspec stopped matching"',
    'grep -qxF \'ops/nats/check-subjects.sh\' "$EE_LIST" || infra "check 13: corpus floor: ops/nats/check-subjects.sh is not listed, so a pathspec stopped matching"',
    'done < <(early_exit_reader_verdict "$EE_LIST")',
    *WORKFLOW_STEP_CALL_SITES,  # SMA-1018 — see WORKFLOW_STEP_CALL_SITES above.
    *PIPE_CAPACITY_CALL_SITES,  # SMA-612 — see PIPE_CAPACITY_CALL_SITES above.
)

# SMA-579 — check 10's two remaining call sites, pinned SEPARATELY from ACTIONLINT_SH_CALL_SITES
# above because they cannot be: both sit INSIDE `release_guard_self_test() { ... }`, so they carry
# real, executing leading whitespace, and the column-0 haystack above would report them missing
# even when present. Matched as whole STRIPPED lines instead, the same mechanism
# RELEASE_PARITY_SH_CALL_SITES uses and for the same reason (its lines are indented inside an
# `if` body) — the class of false negative that closes (an indented copy of a WHOLE-TEXT
# substring match) does not apply here since these are compared as complete lines, and the
# residual it does NOT close (a dead copy at the SAME indentation, e.g. wrapped in
# `if false; then … fi`) is the same accepted gap already recorded for
# RELEASE_PARITY_SH_CALL_SITES and SELF_SCHEDULED_GATES.
# SMA-603 adds check 11's own two: both sit INSIDE `run_self_tests() { ... }` or
# `release_plan_self_test() { ... }` for the same reason, and are pinned here rather than above.
ACTIONLINT_SH_INDENTED_CALL_SITES = (
    # check 10's FIXTURE TABLE arity floor. Same shape as the two check-8e floors in
    # ACTIONLINT_SH_CALL_SITES, one language over: release_guard.py's verdict is Python and
    # check 7's definition counter is bash-only, so an emptied FIXTURES table in
    # release_guard.py is invisible to every other check and this gate would pass having
    # asserted nothing.
    #
    # THE NUMBER MUST TRACK THE TABLE (SMA-602 final review, Minor 1). It sat at 20 against an
    # actual 98, so 78 rows — the whole V10 credential control among them — could be deleted with
    # the gate still green. Raise it with the table, to just under the current `--fixture-count`,
    # and re-pin it in all three places in this file.
    '[ "$n" -ge 170 ] || infra "check 10: release_guard.py reports $n fixtures, expected at least 170"',
    # ...and the SELF-TEST invocation. Deleting it leaves the production call (in
    # ACTIONLINT_SH_CALL_SITES above) running against a verdict function nothing has proved
    # correct. This is also the one entry across every registry that is a MID-LINE FRAGMENT, not
    # a complete statement — the actual bash line is a double-quoted string left open across two
    # physical lines — but it is still this file's own complete physical line, so whole-line
    # matching still applies cleanly.
    'release_guard_py --self-test || { fail "check 10: release_guard.py --self-test reported a broken',
    # SMA-603 — check 11's invocation inside run_self_tests. `release_plan_self_test` alone is a
    # PREFIX of its own definition (`release_plan_self_test() {`), so a substring-over-the-whole-
    # text match would be satisfied by the definition line and survive deleting this exact call —
    # the same prefix hazard RUN_SH_CALL_SITES' own comment records for `run_self_tests` and
    # `task_inputs.py`. Whole-line matching, stripped for the leading whitespace this call carries
    # inside run_self_tests(), is what closes it. Deleting this line would still be caught by
    # assert_self_tests_ran (SELF_TESTS_RAN would fall to 12 against SELF_TEST_COUNT=13), but that
    # is a run.sh-internal control; this entry is the INDEPENDENT, cross-file pin the same way
    # every other production call site above is — a single edit to run.sh alone cannot silence
    # both at once.
    "release_plan_self_test",
    # ...and check 11's SELF-TEST invocation, the same shape as check 10's entry immediately
    # above: deleting it leaves the production call (in ACTIONLINT_SH_CALL_SITES above) running
    # against a verdict function nothing has proved correct.
    'release_plan_sh --self-test || { fail "check 11: release_plan.py --self-test reported a broken',
    # SMA-603 fix round 1 (review I2) — check 11's --negative-control invocation. Deleting it
    # reds nothing else: SELF_TESTS_RAN and the definition count are unaffected (the function
    # still runs and still increments once), check 9 mutates only the bare invocations inside
    # run_self_tests, and no other entry in either tuple names this line. This repo pins a
    # negative-control invocation everywhere else one exists (RELEASE_PARITY_SH_CALL_SITES,
    # WORKFLOW_CREDENTIALS_SH_CALL_SITES); this closes the same gap for check 11.
    'release_plan_sh --negative-control || { fail "check 11: ci/release-plan/run.sh',
    # SMA-603 fix wave (C2) — `release_plan_sh`'s one-line BODY. Every entry above pins a CALL to
    # that wrapper; the wrapper itself was pinned by nothing, so replacing its body with `true`
    # (or `:`) disabled ALL of check 11 — the arity floor, both self-test invocations and the
    # --assert run — while every pin here stayed byte-identical and the gate exited 0. Pinned
    # here rather than in ACTIONLINT_SH_CALL_SITES because the line carries real, executing
    # leading whitespace inside the function body, which the column-0 haystack rejects outright.
    'bash ci/release-plan/run.sh "$@"',
    *PIPE_CAPACITY_INDENTED_CALL_SITES,  # SMA-612 — see PIPE_CAPACITY_CALL_SITES above.
)

# SMA-530. The moon.yml pins above prove the CONTROL IS INVOKED; these prove it still DOES
# something. run.sh:14 parses --negative-control into NEGATIVE, the guard at :60 gates the
# control body on it, :63 asserts the harness against a deliberately-wrong expectation, and the
# two report arms at :65-66 report the result — five lines in total, pinned here because a
# review MEASURED that pinning only the "act" block (:60-69) leaves two bypasses that defeat the
# control while every one of these five lines stays byte-identical:
#   (a) neuter the PARSE (`--negative-control) shift ;;`, dropping `NEGATIVE=1`): NEGATIVE stays
#       0 (initialised at :9, so `set -u` is satisfied), `run.sh --negative-control` falls
#       straight through to the real suite and exits 0 — the exact failure this registry exists
#       to close, just one line further up than the act block this used to pin alone.
#   (b) gut the ASSERT (`ec=0; check_case ... || ec=$?` → `ec=1`): the control never invokes the
#       harness at all, yet still prints "negative-control OK: harness reported red as expected"
#       and exits 0 — worse than (a), since the control now actively asserts a lie.
# These are the two bypasses a review MEASURED against pinning only the act block; they are not
# an exhaustive enumeration of ways to defeat the control. A third, measured against the five-line
# pin ITSELF, survives: an inserted `NEGATIVE=0` on its own line immediately before the :60 guard
# (same outcome as (a): falls through to the real suite at rc 0) or all five pinned lines parked
# verbatim inside a never-executed heredoc with the block deleted and the parse neutered. See
# ci/release-parity/README.md's Limitations section L5 for that residual and why closing it
# generally is out of scope.
# SELF_SCHEDULED_GATES cannot see any of this: it pins moon.yml text, not run.sh semantics. Same
# class as ACTIONLINT_SH_CALL_SITES above, and the same lesson SMA-542 I1 and CodeRabbit round 4
# C1 each cost a round to learn — a gate check's own call site is what goes unguarded.
#
# REACHABILITY IS NOT AUTOMATIC. This check only runs when repo:affected-smoke is scheduled,
# so moon.yml lists `ci/release-parity/**/*` among its inputs. Without that entry the PR
# deleting this block is exactly the PR that does not schedule this gate. Do not remove it.
#
# Matched as stripped WHOLE LINES, not substrings: for the two `echo` lines, a message-text
# substring match would survive `exit 0`/`exit 1` being swapped or dropped, since the message
# text does not change. Indentation tolerance is deliberate too (unlike ACTIONLINT_SH_CALL_SITES'
# column-0 rule): the `case` arms and the assert line are conventionally indented inside the `if`,
# so a column-0 requirement would reject the real, executing lines.
#
# TRADEOFF, worth recording: pinning the assert line couples this pin to the fixture case id
# ("neg-fix-bang") and its "0.1.1" wrong-expectation literal. If cases.tsv's contract for that
# case ever changes, this entry must be updated with it, or the pin will fire on a legitimate
# edit.
#
# SMA-716 adds the release-plz-only suite hook (entries 6-10) and the extra negative-control
# hook (entries 11-16). The hook BODIES live in ecosystems/release-plz.sh and
# release-plz-filter.sh, which no haystack here reads: a body replaced with `return 0` still
# passes these pins (ci/release-parity/README.md, L6).
RELEASE_PARITY_SH_CALL_SITES = (
    '--negative-control) NEGATIVE=1; shift ;;',
    'if [ "$NEGATIVE" = 1 ]; then',
    'ec=0; check_case "neg-fix-bang" "fix!: deliberately wrong" "-" "0.1.1" || ec=$?',
    '1) echo "negative-control OK: harness reported red as expected"; exit 0 ;;',
    '0) echo "negative-control FAILED: harness accepted a wrong expectation" >&2; exit 1 ;;',
    # SMA-716 — the release-plz-only suite hook. The first line fails the run when the
    # release-plz module no longer defines the hook; the next two are the call and its "fail"
    # verdict arm. The final line (final whole-branch review, SMA-716) is this block's OWN `*)`
    # infra arm — deleting it left an `xec=2` infrastructure fault matching no case arm at all,
    # so the gate printed "all parity cases passed" instead of aborting. Deleting any one of
    # these five lets the suite be skipped, its failures be dropped, or an infra fault inside
    # the suite hook report as a plain pass.
    '[ "$ECOSYSTEM" != release-plz ] || declare -F ecosystem::extra_suite >/dev/null || { echo "FATAL: release-parity ABORTED: infrastructure error (rc=2): ecosystems/release-plz.sh defines no ecosystem::extra_suite (SMA-716)" >&2; exit 2; }',
    'if declare -F ecosystem::extra_suite >/dev/null; then',
    'xec=0; ecosystem::extra_suite "$REAL_TOML" || xec=$?',
    '1) echo "== extra suite FAILURES (see above) ==" >&2; rc=1 ;;',
    '*) echo "== parity ABORTED: infrastructure error in the extra suite (rc=$xec) ==" >&2; exit 2 ;;',
    # SMA-716 — the extra negative-control hook: its guard, its call and both verdict arms,
    # including this block's OWN infra arm (`*)`, distinct from the older base control's `*)`
    # arm below, which stays unpinned). Deleting the call or either verdict arm lets NC1-NC3
    # stop failing the gate, or lets an infra fault there report as a plain pass.
    '[ "$ECOSYSTEM" != release-plz ] || declare -F ecosystem::extra_negative_control >/dev/null || { echo "FATAL: release-parity ABORTED: infrastructure error (rc=2): ecosystems/release-plz.sh defines no ecosystem::extra_negative_control (SMA-716)" >&2; exit 2; }',
    'if declare -F ecosystem::extra_negative_control >/dev/null; then',
    'xnc=0; ecosystem::extra_negative_control "$REAL_TOML" || xnc=$?',
    '0) echo "negative-control OK: every extra control reported red as expected" ;;',
    '1) echo "negative-control FAILED: an extra control did not report red" >&2; exit 1 ;;',
    '*) echo "negative-control INCONCLUSIVE: extra control infrastructure error (rc=$xnc)" >&2; exit 2 ;;',
)


# SMA-593 — the same class again, for repo:workflow-credentials' --negative-control block, and
# pinned for the same measured reason RELEASE_PARITY_SH_CALL_SITES is: SELF_SCHEDULED_GATES pins
# the moon.yml INVOCATION only, so neutering the flag parse makes `--negative-control` fall
# through to the real check and exit 0 — the control then runs the suite twice and proves nothing —
# while gutting the report arm leaves a control that exits 0 no matter how many rows failed.
# Five discrete lines rather than one span, for the reason recorded above: a span pin is satisfied
# by any single surviving copy, and the three bypasses have different shapes.
#
# The bare `exit 1` inside the report arm is deliberately NOT pinned: it is not distinctive, and a
# pin satisfied by an occurrence the deletion never touched is exactly the substring hazard
# ACTIONLINT_SH_CALL_SITES documents. The `printf` line above it carries the distinctive text, and
# every pinned line was verified to occur EXACTLY ONCE in run.sh before this tuple was written.
#
# REACHABILITY IS NOT AUTOMATIC, same as release-parity: this check only runs when
# repo:affected-smoke is scheduled, so moon.yml lists `ci/workflow-credentials/**/*` among its
# inputs and ci/actionlint/run.sh's T_AFFECTED_SMOKE_REQUIRED_INPUTS floors that entry. Without
# them the PR deleting this block is exactly the PR that does not schedule this gate.
#
# Matched as stripped WHOLE LINES, like the release-parity haystack and for both of its reasons:
# the `case` arms and the `if` are conventionally indented, so a column-0 rule would reject the
# real executing lines, while a substring rule would let a COMMENTED-OUT copy satisfy the pin.
#
# SMA-647 split the one assertion line into three (entries 3-5): the capture of the real run, the
# guard on its exit status, and the match. The old line piped the real run into an early-exit grep
# under `pipefail`, so a failing checker AND a SIGPIPE on the producer both made the release.yml
# row pass (fail-OPEN). Deleting the status guard alone brings that back, so it is pinned too.
# The `subjects_rc=0` default is folded into the capture line (`;`-joined) rather than living on
# its own line: a standalone default line would be unpinned, and the mutation battery only
# deletes lines already in this tuple — an unpinned default that gets deleted lets the guard stop
# firing on a checker failure with nothing to catch it (review round 1 finding).
#
# The fifth entry is an ASSERTION line, added after the first four were measured to be
# insufficient: deleting every `_expect` and `grep` row inside negative_control() left all four
# byte-identical, so the control exited 0 having asserted nothing — the "control that actively
# lies" shape, not a mere no-op. The release.yml subject-set row is the one pinned because it is
# the control's key row: it proves the trigger filter excludes a workflow that genuinely fails the
# credential rules.
WORKFLOW_CREDENTIALS_SH_CALL_SITES = (
    "--negative-control) MODE=negctl;   shift ;;",
    "negctl)   negative_control ;;",
    "subjects_rc=0; subjects_out=\"$(bash \"$0\" 2>/dev/null)\" || subjects_rc=$?",
    'if [ "$subjects_rc" -ne 0 ]; then',
    "if grep -q '^workflow-credentials: subjects:.*release.yml' < <(printf '%s\\n' \"$subjects_out\"); then",
    'if [ "$failures" -gt 0 ]; then',
    "printf 'workflow-credentials negative control: %d row(s) failed\\n' \"$failures\" >&2",
)


# SMA-603 fix wave (C2/2a/2b) — the same class a third time, for ci/release-plan/run.sh. Before
# this tuple, NOTHING pinned a single line inside that file: SELF_SCHEDULED_GATES cannot see it
# (release-plan is not a Moon task at all — it runs as ci/actionlint/run.sh check 11), and
# ACTIONLINT_SH_INDENTED_CALL_SITES pins only the CALLS, in the other file. So every line below
# could be deleted with every existing pin still green.
#
# What each group closes:
#   - The `--github-output` and `--negative-control` flag parses, and the two dispatch arms.
#     `output)   github_output ;;` is a WHOLE line on purpose: putting `require_uv` back on it is
#     the SMA-603 C1 defect, where a runner without the proto toolchain failed the plan job.
#   - SMA-688, the key sources (spec § 4.3): the shape test that both sources pass, the `--keys`
#     capture, its guard, the sed read of ci/images/chains.toml, the guard on that read, its
#     exit-2 verdict write, and the call into the fail-safe branch. Delete the sed read and a
#     runner without the package manager exits 2 again, which is the C1 defect. Delete a guard and an empty key
#     list writes no chain output; every chain then runs with an empty version.
#   - The fail-safe guard for the verdict, and the per-key presence check (two physical lines).
#     Delete one and a partial checker output aborts under pipefail or writes nothing.
#   - The fail-safe WRITE of the verdict and of each key's pair, and the second call into the
#     fail-safe branch. Delete one and an undecidable run leaves an output unset.
#   - The per-key extraction line for skip_. It carries the `=` that separates `skip_iam` from
#     `skip_iam-console`.
#   - The ASSERTION lines of rows 6, 7, 8 and 10 to 13, the shared fail-safe line count, and the
#     control's failure report, for the reason WORKFLOW_CREDENTIALS_SH_CALL_SITES measured:
#     deleting every assertion left the structural pins byte-identical and the control exited 0
#     having asserted nothing. Rows 10 and 12 are pinned by their calls: one proves the sed read,
#     one proves the exit 2.
#
# REACHABILITY IS NOT AUTOMATIC. moon.yml lists `ci/release-plan/**/*` among repo:affected-smoke's
# inputs and ci/actionlint/run.sh's T_AFFECTED_SMOKE_REQUIRED_INPUTS floors that entry. Without
# them the PR deleting these lines is exactly the PR that does not schedule this gate.
#
# Matched as stripped WHOLE LINES, like the release-parity and workflow-credentials haystacks and
# for both of their reasons: the `case` arms and the `if` bodies are indented, so a column-0 rule
# would reject the real executing lines, while a substring rule would let a COMMENTED-OUT copy
# satisfy the pin. Every entry was verified to occur EXACTLY ONCE in run.sh before it was written
# here (re-verified for SMA-688, on the stripped line text).
RELEASE_PLAN_SH_CALL_SITES = (
    "--github-output)     MODE=output; shift ;;",
    "--negative-control)  MODE=negctl; shift ;;",
    "output)   github_output ;;",
    "negctl)   require_uv; negative_control ;;",
    "[ -n \"$1\" ] && ! grep -qvE '^[a-z][a-z0-9-]*$' < <(printf '%s\\n' \"$1\")",
    "keys=\"$(bash \"$REPO_ROOT/ci/python-env/run.sh\" run ci/release-plan python3 \"$HERE/release_plan.py\" --keys \"$REPO_ROOT\")\" || keys_rc=$?",
    'if [ "$keys_rc" -ne 0 ] || ! keys_are_valid "$keys"; then',
    "keys=\"$(sed -n 's/^\\[chain\\.\\([a-z][a-z0-9-]*\\)\\]$/\\1/p' \"$REPO_ROOT/ci/images/chains.toml\" 2>/dev/null)\" || keys=",
    'if ! keys_are_valid "$keys"; then',
    "printf 'nothing_to_release=%s\\n' false >> \"${GITHUB_OUTPUT:-/dev/stdout}\"",
    'write_failsafe "$keys_rc" "$keys"',
    "if [ \"$rc\" -ne 0 ] || ! grep -qE '^nothing_to_release=(true|false)$' < <(printf '%s\\n' \"$out\"); then",
    "if ! grep -qE \"^skip_${key}=(true|false)\\$\" < <(printf '%s\\n' \"$out\") \\",
    "|| ! grep -qE \"^version_${key}=\" < <(printf '%s\\n' \"$out\"); then",
    'write_failsafe "$rc" "$keys"',
    # The push range. Without --event-path every untagged chain runs on every push. Row 14 of the
    # negative control proves the effect, and its second call is pinned so that it stays.
    "\"$HERE/release_plan.py\" --event-name \"${GITHUB_EVENT_NAME:-}\" --event-path \"${GITHUB_EVENT_PATH:-}\" \"$REPO_ROOT\" 2>&1)\" || rc=$?",
    '_push_range_expect "$push_sha1" "skip_iam=true"',
    'if ! grep -qx "$2" "$push_out"; then',
    "printf 'nothing_to_release=false\\n' >> \"${GITHUB_OUTPUT:-/dev/stdout}\"",
    "printf 'skip_%s=false\\nversion_%s=\\n' \"$key\" \"$key\" >> \"${GITHUB_OUTPUT:-/dev/stdout}\"",
    "printf '%s\\n' \"$out\" | grep -E \"^skip_${key}=(true|false)\\$\" | tail -n 1 \\",
    'if [ "$n" != "13" ]; then',
    'if [ "$rc6" -ne 0 ]; then',
    "if ! grep -qx 'nothing_to_release=false' \"$nouv_out\"; then",
    '_expect_failsafe_outputs "row 6 (package manager unreachable)" "$nouv_out"',
    'if [ "$mut_rc" != "3" ]; then',
    "printf 'release-plan negative control: %d row(s) failed\\n' \"$failures\" >&2",
    'if [ "$mut8_rc" != "3" ]; then',
    "if ! grep -q \"a non-table \\[workspace\\] is inconclusive\" < <(printf '%s\\n' \"$mut8_out\"); then",
    'if [ "$rc" -ne "$want" ]; then',
    "_keys_branch_row 10 \"''\" 0 copy",
    "_keys_branch_row 12 \"''\" 3 missing",
)


# SMA-539. Seven discrete lines rather than one span, for the reason CLAUDE.md records against
# ci/release-parity/run.sh: neutering the flag parse alone lets --negative-control fall through
# to the real suite (which then just runs twice and proves nothing), and gutting the assertion
# body alone leaves a control that prints "passed" having called nothing. The corpus-derivation
# and real-invocation lines are pinned too, because a control that survives while the thing it
# controls has been rewritten is worth nothing.
#
# The fixture-invocation line and the comparison GUARD (entries 5 and 6 below) were added after
# a review measured the gap the first five left open: pinning only the diagnostic `printf`
# (entry 7) does not pin the `if` that decides whether it ever fires. Changing
# `if [ "$negctl_rc" != 1 ]; then` to an always-false comparison (e.g.
# `if [ "$negctl_rc" != "$negctl_rc" ]; then`) leaves the printf byte-identical, and
# negative_control() unconditionally reports "passed" — the same "control that actively lies"
# shape WORKFLOW_CREDENTIALS_SH_CALL_SITES' own comment names, closed there by pinning its
# report-arm `if` and here by pinning this one.
#
# PR 206 fix. negative_control() no longer re-enters a COPY of this script inside its fixture —
# that re-entry called resolve_ruff() a second time from a foreign root reached through an
# absolute `py` symlink, and `run py` there mutated the ONE SHARED
# project environment of py that every other py Moon task depends on, invisible until a concurrent `moon ci` raced
# it (measured in CI: `contracts:generate`, `py:typecheck`, `py:test`,
# `paigasus-kernel-py:test` and `repo:release-parity-py` all failed). ruff is now resolved
# EXACTLY ONCE, in the real repo, before the fixture is built; the fixture carries no `py`, `rs`
# or `.prototools`, and entry 5 below is now the DIRECT invocation of that already-resolved
# binary against the fixture's own corpus, run with CWD=$tmp (ruff resolves its file ARGUMENTS
# relative to CWD, so this cd is load-bearing — without it every invocation reports E902 file-
# not-found at rc 1, the same exit code a real RUF005 finding produces, and the control would
# "pass" without ever having linted anything, which is exactly what MEASURING this fix caught).
#
# The guard is pinnable at all only because ci/ruff/run.sh renamed negative_control()'s local
# from `rc` to `negctl_rc`: self_test() has its own, unrelated `if [ "$rc" != 1 ]; then` for its
# empty-corpus check, so the un-renamed guard line would have been satisfied by THAT copy even
# with negative_control()'s own guard neutered — a pin that looks present and asserts nothing,
# one level down from the bug it exists to close. `ci/release-plan/run.sh`'s `mut_rc` (kept
# distinct from that file's own unrelated `rc` uses) is the precedent for this same rename.
# The fixture-invocation line needed no rename to become unique — self_test()'s twin invokes
# `bash "$empty/ci/ruff/run.sh"`, a subshell over a SCRIPT, not this line's direct binary
# invocation over `$tmp`.
#
# REACHABILITY IS NOT AUTOMATIC, same as the three tuples above: this check only runs when
# repo:affected-smoke is scheduled, so moon.yml lists `ci/ruff/**/*` among its inputs and
# ci/actionlint/run.sh's T_AFFECTED_SMOKE_REQUIRED_INPUTS floors that entry (added by the task
# that scheduled repo:ruff-ci itself, not this one).
#
# Matched as stripped WHOLE LINES, like the release-parity, workflow-credentials and
# release-plan haystacks and for both of their reasons: the `case` arms and `if` bodies are
# indented, so a column-0 rule would reject the real executing lines, while a substring rule
# would let a COMMENTED-OUT copy satisfy the pin. Every entry was verified to occur EXACTLY ONCE
# in run.sh before this tuple was written.
#
# WHOLE-BRANCH REVIEW ADDITION (I2). The seven entries above pin negative_control() only —
# self_test() itself was entirely unpinned, and a combined edit (neutering _row's comparison,
# replacing the empty-corpus invocation with a bare `rc=1`, and lowering CORPUS_FLOOR to 1) made
# `--self-test` print "passed" at rc 0 with all seven original lines byte-identical — the same
# "control that asserts nothing" shape this whole tuple exists to close, one function over. Three
# more entries close that gap: the floor itself (dropping it below the real corpus size is what
# the self-test's empty-corpus row exists to catch — a lowered floor makes that row pass
# vacuously), the empty-corpus fixture invocation (replacing it with `rc=1` fakes the row's
# result without ever invoking the fixture), and the `if` that decides whether a self-test
# failure is ever reported (the same "neutered guard reports passed regardless" shape closed for
# negative_control() by entry 6 above). Verified unique in run.sh (unlike negative_control()'s
# `rc=$?`/`if [ "$rc" != 1 ]` pair, self_test()'s own copies of those tokens do not collide with
# ANY other line once matched whole — `rc=$?` also appears in run_check() and negative_control(),
# but only self_test()'s invocation targets `$empty`, and only self_test()'s guard reads
# `$failures`, not `$negctl_rc` or `$rc`).
RUFF_SH_CALL_SITES = (
    "--negative-control) MODE=negctl;   shift ;;",
    "negctl)   negative_control ;;",
    "git -C \"$root\" ls-files -- ':(glob)ci/**/*.py' 'ci/*.py' | sort",
    "\"$ruff\" check --config \"$CONFIG\" -- \"${files[@]}\" || rc=$?",
    "( cd \"$tmp\" && \"$ruff\" check --config \"$REPO_ROOT/$CONFIG\" -- \"${files[@]}\" ) "
    ">/dev/null 2>&1 || negctl_rc=$?",
    "if [ \"$negctl_rc\" != 1 ]; then",
    "printf '  FAIL a planted RUF005 did not red the gate: expected rc 1, got %s\\n' \"$negctl_rc\" >&2",
    "CORPUS_FLOOR=10",
    "( cd \"$empty\" && bash \"$empty/ci/ruff/run.sh\" ) >/dev/null 2>&1 || rc=$?",
    "if [ \"$failures\" -gt 0 ]; then",
)


# SMA-502 — ci/next-public/run.sh's load-bearing lines. REACHABILITY IS NOT AUTOMATIC: this check
# only runs when repo:affected-smoke is scheduled, so moon.yml lists `ci/next-public/**/*` among
# its inputs and ci/actionlint/run.sh's T_AFFECTED_SMOKE_REQUIRED_INPUTS floors that entry.
#
# Matched as stripped WHOLE LINES, like the ruff haystack and for both of its reasons: the `case`
# arms and `if` bodies are indented, so a column-0 rule would reject the real executing lines,
# while a substring rule would let a COMMENTED-OUT copy satisfy the pin. Every entry was verified
# to occur EXACTLY ONCE in run.sh before this tuple was written.
#
# The set spans BOTH functions, not the control alone. A self-test over an extracted helper cannot
# see its own production call site being deleted, so the dispatch arms are pinned alongside the
# assertion bodies: the flag parse and both mode arms (a neutered parse falls through to the real
# suite, which then proves nothing), the corpus floor (lowering it makes the collapsed-corpus row
# pass vacuously), the two check invocations that ARE the production call site, and the control's
# guard comparison — whose VALUE, not merely its presence, carries the fix.
#
# APP_CONFIG_FLOOR and APP_CONFIG_GLOB are pinned for the SAME reason CORPUS_FLOOR is, and they
# close the finding that added them: check 2 iterated app configs and printed its success line on
# an EMPTY list, so renaming ts/apps — or adding an app using next.config.mjs, which the old
# `.ts`-only glob did not match — silently dropped that app while CORPUS_FLOOR, which counts ts/
# FILES and not app configs, stayed satisfied. Lowering the floor to 0 or narrowing the glob back
# to `.ts` reinstates that hole, and each mutation is caught by a self-test row (both MEASURED).
NEXT_PUBLIC_FREE_SH_CALL_SITES = (
    "--self-test)        MODE=selftest; shift ;;",
    "--negative-control) MODE=negctl;   shift ;;",
    "selftest) self_test ;;",
    "check)    check_prefix; check_factory ;;",
    "negctl)   negative_control ;;",
    "CORPUS_FLOOR=48",
    "APP_CONFIG_FLOOR=3",
    "APP_CONFIG_GLOB='ts/apps/*/next.config.[tjmc][sj]*'",
    '( cd "$tmp" && check_prefix "$tmp" ) >/dev/null 2>&1 || negctl_rc=$?',
    'if [ "$negctl_rc" != 1 ]; then',
    "printf '  FAIL a planted NEXT_PUBLIC_ did not red the gate: expected rc 1, got %s\\n' \"$negctl_rc\" >&2",
    'if [ "$failures" -gt 0 ]; then',
)


# SMA-513 PR 2b — ci/helm-render/run.sh's load-bearing lines. REACHABILITY IS NOT AUTOMATIC: this
# check only runs when repo:affected-smoke is scheduled, so moon.yml lists `ci/helm-render/**/*`
# among its inputs and ci/actionlint/run.sh's T_AFFECTED_SMOKE_REQUIRED_INPUTS floors that entry.
#
# Matched as stripped WHOLE LINES, like the ruff and next-public-free haystacks and for both of
# their reasons: the `case` arms and `if` bodies are indented, so a column-0 rule would reject the
# real executing lines, while a substring rule would let a COMMENTED-OUT copy satisfy the pin.
# Every entry was verified to occur EXACTLY ONCE in run.sh before this tuple was written.
#
# What the groups close, in order:
#   - the flag parse, the self-test dispatch and its failure guard: a neutered parse or dispatch
#     falls through to a mode that proves nothing;
#   - the NEGATIVE guard, the control's dispatch and exit, and its assertion body (the fixture
#     invocation, the rc arms, the named-row and stay-green greps): with only the structure
#     pinned, deleting every assertion left a control that printed "passed" (the
#     WORKFLOW_CREDENTIALS_SH_CALL_SITES measurement);
#   - both report arms, so a control that counted failures cannot swallow them;
#   - the seven FIXTURE_TABLE rows, so a fixture cannot be dropped with its directory in silence;
#   - the two rc maps, so 3 -> 1 and "anything else -> 2" cannot be rewritten to 0;
#   - the real run: the module call and the chart-script loop (glob, floor, floor guard and
#     invocation). Without these a deleted loop leaves the gate green with no `helm lint` and no
#     golden diff at all (spec § 7 obligation 5).
HELM_RENDER_SH_CALL_SITES = (
    "--self-test)        SELFTEST=1; shift ;;",
    "--negative-control) NEGATIVE=1; shift ;;",
    'if [ "$SELFTEST" = 1 ]; then',
    "st_rc=0; self_test || st_rc=$?",
    'if [ "$st_rc" -ne 0 ]; then',
    'exit "$st_rc"',
    'if [ "$NEGATIVE" = 1 ]; then',
    "nc_rc=0; negative_control || nc_rc=$?",
    'exit "$nc_rc"',
    'fx_rc=0; "$PY" "$HERE/helm_render.py" --chart "$TMP/paigasus" >"$out" 2>&1 || fx_rc=$?',
    'if [ "$fx_rc" != 0 ] && [ "$fx_rc" != 3 ]; then',
    'elif [ "$fx_rc" != 3 ]; then',
    'if ! grep -qF -- "FAIL  [$row]" "$out"; then verdict="FAILED: named row [$row] did not fail"; fi',
    'if grep -qF -- "FAIL  [$row" "$out"; then verdict="FAILED: a row starting [$row must stay green"; fi',
    'if [ "$nc_failed" -gt 0 ]; then',
    "printf 'helm-render negative control: %d fixture(s) FAILED\\n' \"$nc_failed\" >&2",
    'elif [ "$nc_inconclusive" -gt 0 ]; then',
    "printf 'helm-render negative control: %d fixture(s) INCONCLUSIVE\\n' \"$nc_inconclusive\" >&2",
    "'literal-ingress|1.1 iam|'",
    "'zones-omits-enabled|1.1 iam+gateway|'",
    "'leaked-value|2|1.1 '",
    "'template-only-diff|3a;3a-prime|'",
    "'slug-mirror|1a|'",
    "'security-context|4 security-context iam;4 security-context iam+gateway|'",
    "'app-version-unreleased|8c chart-app-version|'",
    'case "$1" in 0) echo 0 ;; 3) echo 1 ;; *) echo 2 ;; esac',
    'case "$1" in 0) echo 0 ;; 1) echo 1 ;; *) echo 2 ;; esac',
    'mod_rc=0; mapped_run_module "$PY" "$HERE/helm_render.py" --chart "$CHART" || mod_rc=$?',
    "all_rc=0; run_chart_scripts || all_rc=$?",
    "real_rc=0; real_run || real_rc=$?",
    'exit "$real_rc"',
    'for s in "$CHART"/tests/*.sh; do',
    "CHART_SCRIPT_FLOOR=7",
    'if [ "${#scripts[@]}" -lt "$CHART_SCRIPT_FLOOR" ]; then',
    'cs_rc=0; run_chart_script "$s" || cs_rc=$?',
    '"$BASH" "$1" --set ingress.host=console.example.test || raw=$?',
)

# SMA-714 — ci/moon-diagnosis/run.sh's load-bearing lines. REACHABILITY IS NOT AUTOMATIC: this
# check only runs when repo:affected-smoke is scheduled, so moon.yml lists `ci/moon-diagnosis/**/*`
# among its inputs and ci/actionlint/run.sh's T_AFFECTED_SMOKE_REQUIRED_INPUTS floors that entry.
#
# Matched as stripped WHOLE LINES, like the helm-render haystack and for both of its reasons: the
# real lines are indented inside functions and `case` arms, and a COMMENTED-OUT copy must not
# satisfy a pin. Every entry occurs EXACTLY ONCE in run.sh. No entry holds the token that check 12
# of repo:actionlint scans for, so this file needs no check-12 marker.
#
# The spec (§6.5) pins every call that carries a check AND its rc guard: the workflow-credentials
# measurement showed that pins on report lines alone let a control assert nothing.
MOON_DIAGNOSIS_SH_CALL_SITES = (
    # The flag parse (both modes and the hidden --claude-md argument) and the three dispatch arms.
    '--self-test)        SELFTEST=1; shift ;;',
    '--negative-control) NEGATIVE=1; shift ;;',
    '--claude-md)        [ $# -ge 2 ] || die_infra "--claude-md needs a path"; CLAUDE_MD="$2"; shift 2 ;;',
    'if [ "$SELFTEST" = 1 ]; then',
    'st_rc=0; self_test || st_rc=$?',
    'exit "$st_rc"',
    'if [ "$NEGATIVE" = 1 ]; then',
    'nc_rc=0; negative_control || nc_rc=$?',
    'exit "$nc_rc"',
    'real_rc=0; real_run || real_rc=$?',
    'exit "$real_rc"',
    # The self-test case count, its assertion and the failure guard.
    'SELF_TEST_CASES=38',
    'local n="$ST_N"',
    'st_expect "self-test case count" "$SELF_TEST_CASES" "$n"',
    'if [ "$ST_FAIL" -ne 0 ]; then',
    # The real path: each unit call and its rc guard, and the row report.
    'v="$(extract_step1_query "$CLAUDE_MD" "$TMP/query")" || die_infra "extract_step1_query crashed"',
    'if [ "$v" != "ok" ]; then emit "extract $v"; return 1; fi',
    'v="$(query_shape_verdict "$TMP/query" "$TMP/prog")" || die_infra "query_shape_verdict crashed"',
    'if [ "$v" != "ok" ]; then emit "$v"; return 1; fi',
    'run_nested_moon "$fx" "$base" "$pin"',
    'run_step1_query "$TMP/prog" "$TMP/prog.flags" "$fx" "$TMP/step1.out" > "$TMP/step1-query.rows" || die_infra "run_step1_query crashed"',
    'emit_file "$TMP/step1-query.rows"',
    'if [ "$ROWS" -eq 0 ]; then',
    'step1_verdict "$TMP/step1.out" > "$TMP/step1.rows" || die_infra "step1_verdict crashed"',
    'emit_file "$TMP/step1.rows"',
    'step2_verdict "$fx" > "$TMP/step2.rows" || die_infra "step2_verdict crashed"',
    'emit_file "$TMP/step2.rows"',
    'if [ "$ROWS" -ne 0 ]; then',
    # Unit 4: the moon --version check, the env -i allowlist lines, the outer report hash compare,
    # the nested rc guard, the report validity check, the --base check and the fixture-run check.
    'got="$(cd "$dir" && env -i HOME="$HOME" PATH="$PATH" TMPDIR="${TMPDIR:-/tmp}" LANG="${LANG:-C}" PROTO_HOME="${PROTO_HOME:-$HOME/.proto}" PROTO_REPORTER=text MOON_WORKSPACE_ROOT="$dir" moon --version 2>&1)" \\',
    '[ "$got" = "moon $pin" ] || die_infra "the fixture moon is \'$got\', expected \'moon $pin\'"',
    'h_before="$(outer_report_hash)"',
    'nm_rc=0; (cd "$dir" && env -i HOME="$HOME" PATH="$PATH" TMPDIR="${TMPDIR:-/tmp}" LANG="${LANG:-C}" PROTO_HOME="${PROTO_HOME:-$HOME/.proto}" PROTO_REPORTER=text MOON_WORKSPACE_ROOT="$dir" moon ci probe:fail3 probe:multi probe:missing probe:slow probe:ok --base "$base") >"$TMP/nested.out" 2>"$TMP/nested.err" || nm_rc=$?',
    'h_after="$(outer_report_hash)"',
    '[ "$h_before" = "$h_after" ] || die_infra "the nested run wrote to the real workspace report ($REPO_ROOT/$REPORT_REL)"',
    '[ "$nm_rc" -ne 0 ] || die_infra "the nested moon ci exited 0; the fixture did not fail, so the report proves nothing"',
    'if ! jq -e . "$dir/$REPORT_REL" >/dev/null 2>&1; then',
    'grep -qF -- "Base revision: $base" "$TMP/nested.out" || die_infra "the nested moon ci did not use --base $base (CI or GITHUB_* variables leaked?)"',
    'fx_rc=0; jq -e "$FIXTURE_RUN_CHECK" "$dir/$REPORT_REL" >/dev/null || fx_rc=$?',
    '[ "$fx_rc" -eq 0 ] || die_infra "the fixture did not run as designed (fixture-run check rc=$fx_rc); see $dir/$REPORT_REL"',
    # Units 5, 6 and 7: the query rc guard, each verdict tool's rc route, and the Step 2a bound.
    'q_rc=0; (cd "$dir" && jq ${flags[@]+"${flags[@]}"} "$(cat "$pf")" "$REPORT_REL") >"$out" 2>"$out.err" || q_rc=$?',
    '[ "$q_rc" -eq 0 ] || echo "query-error rc=$q_rc"',
    'v_rc=0; jq -r -s "$STEP1_VERDICT_JQ" "$out" >"$TMP/step1-verdict.rows" 2>"$TMP/step1-verdict.err" || v_rc=$?',
    'if [ "$v_rc" -ne 0 ]; then echo "verdict-error step1 rc=$v_rc"; return 0; fi',
    'p_rc=0; python3 -c "$STEP2A_PY" "$dir" "$REPORT_REL" $FAILED_TASKS >"$TMP/step2a.rows" 2>"$TMP/step2a.err" || p_rc=$?',
    'if [ "$p_rc" -ne 0 ]; then echo "verdict-error step2 rc=$p_rc"; return 0; fi',
    'if not 0 <= diff_us <= 1000000:',
    # The negative control: the swap, the child call, the row capture, the rc map, the exact
    # row-set compare and the four expected rows.
    'v="$(swap_step1_body "$CLAUDE_MD" "$TMP/old-query" "$ctl_md")"',
    '[ "$v" = "ok" ] || die_infra "negative control: cannot find the Step 1 fence in $CLAUDE_MD ($v)"',
    'nc_rc=0; "$BASH" "$HERE/run.sh" --claude-md "$ctl_md" >"$ctl_out" 2>&1 || nc_rc=$?',
    'sed -n \'s/^ROW //p\' "$ctl_out" | LC_ALL=C sort > "$TMP/ctl.rows"',
    'printf \'%s\\n\' "${NEGATIVE_WANT_ROWS[@]}" | LC_ALL=C sort > "$TMP/ctl.want"',
    "0) printf 'moon-diagnosis-exec negative control: FAILED, the gate passed the pre-SMA-711 query\\n' >&2; return 1 ;;",
    '1) ;;',
    '*) printf \'moon-diagnosis-exec negative control: infrastructure error (rc=2): the child exited %s\\n\' "$nc_rc" >&2; cat "$ctl_out" >&2; return 2 ;;',
    'if ! cmp -s "$TMP/ctl.rows" "$TMP/ctl.want"; then',
    '"bad-exec RunTask(probe:fail3) object"',
    '"bad-exec RunTask(probe:missing) object"',
    '"bad-exec RunTask(probe:multi) object"',
    '"bad-exec RunTask(probe:slow) object"',
)

# SMA-637 — ci/next-env/run.sh's load-bearing lines. REACHABILITY IS NOT AUTOMATIC: this check
# only runs when repo:affected-smoke is scheduled, so moon.yml lists `ci/next-env/**/*` among its
# inputs and ci/actionlint/run.sh's T_AFFECTED_SMOKE_REQUIRED_INPUTS floors that entry.
#
# Matched as stripped WHOLE LINES, like the helm-render and moon-diagnosis haystacks and for both
# of their reasons: the real lines are indented inside functions and `case` arms, and a
# COMMENTED-OUT copy must not satisfy a pin. Every entry occurs EXACTLY ONCE in run.sh.
#
# The pins hold the flag parse and the dispatch arms, the GIT_INDEX_FILE refusal, both child
# runs with their rc guards, the N1 infrastructure arm, the literal checks, the real-index
# post-condition and the failure guard of the control, and the real run's drift assertion,
# aggregation and exit. The pins hold text; the control is what proves behaviour.
NEXT_ENV_SH_CALL_SITES = (
    # The flag parse, the self path and the dispatch arms.
    'SELF="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"',
    '--negative-control) MODE=negctl; shift ;;',
    'check)  real_run ;;',
    'negctl) negative_control ;;',
    '*) echo "next-env gate: unknown mode \'$MODE\'" >&2; exit 2 ;;',
    # The control: the refusal of a caller's index (Sven, 2026-10-01).
    'if [ "${GIT_INDEX_FILE+set}" = set ]; then',
    # N1: the child run, the infrastructure arm, the rc guard and the literal checks.
    'GIT_INDEX_FILE="$idx_drift" TMPDIR="$NEGCTL_TMP/child-tmp" "$BASH" "$SELF" >"$out_drift" 2>&1 || rc_drift=$?',
    'if [ "$rc_drift" -eq 2 ]; then',
    'echo "INFRA [N1] child exited 2 (infrastructure), expected 1" >&2',
    'if [ "$rc_drift" -ne 1 ]; then',
    'n_marker="$(grep -cF -- \'-// SMA-637 negative control\' "$out_drift" || true)"',
    'if [ "$n_marker" != "${#apps[@]}" ]; then',
    'if ! grep -qF -- "the committed $a/next-env.d.ts does not match what Next generates" "$out_drift"; then',
    # N2: the child run, the rc guard and the literal check.
    'GIT_INDEX_FILE="$idx_untracked" TMPDIR="$NEGCTL_TMP/child-tmp" "$BASH" "$SELF" >"$out_untracked" 2>&1 || rc_untracked=$?',
    'if [ "$rc_untracked" -ne 2 ]; then',
    'if ! grep -qF -- "\'$a/next-env.d.ts\' exists but is NOT tracked by git" "$out_untracked"; then',
    # The real-index post-condition and the failure guard.
    'cmp -s "$NEGCTL_TMP/index-before" "$NEGCTL_TMP/index-after" || negctl_infra "the real index entries for next-env.d.ts changed during the control"',
    'cmp -s "$NEGCTL_TMP/worktree-before" "$NEGCTL_TMP/worktree-after" || negctl_infra "the working-tree next-env.d.ts files changed during the control"',
    # The children must not repair the working tree (CodeRabbit, PR 521): the export in the
    # control and the guard around the install in check_app.
    'export NEXT_ENV_NO_INSTALL=1',
    'if [ "${NEXT_ENV_NO_INSTALL-}" = 1 ]; then',
    'if [ "$fails" -ne 0 ]; then',
    # The real run: the drift assertion in check_app, and real_run's aggregation and exit. The
    # assertion is the committed-blob read, the diff of the committed copy with the generated
    # file, its rc guard, the pass guard and the committed-drift arm.
    'if ! git cat-file blob ":$FILE" > "$COMMITTED"; then',
    'diff -u --label "committed $FILE" --label "generated $FILE" "$COMMITTED" "$GEN/next-env.d.ts" || crc=$?',
    'if [ "$crc" -gt 1 ]; then',
    'if [ "$crc" -eq 0 ] && cmp -s "$FILE" "$GEN/next-env.d.ts"; then',
    'if [ "$crc" -eq 1 ]; then',
    'check_app "$APP" || ec=$?',
    'if [ "$ec" -gt "$rc" ]; then',
    'rc="$ec"',
    'exit "$rc"',
)

# SMA-693 — ci/wasm-lockstep/run.sh's load-bearing lines. REACHABILITY IS NOT AUTOMATIC: this check
# only runs when repo:affected-smoke is scheduled, so moon.yml lists `ci/wasm-lockstep/**/*` among
# its inputs and ci/actionlint/run.sh's T_AFFECTED_SMOKE_REQUIRED_INPUTS floors that entry.
#
# Matched as stripped WHOLE LINES, like the next-env and moon-diagnosis haystacks and for both of
# their reasons. Every entry occurs EXACTLY ONCE in run.sh.
#
# The pins hold the proto reporter export, the flag parse and the dispatch arms, the HEAD lock
# read (spec F15), the 3 -> 1 mapping and the line that routes a real child status, and for each
# mode every checker run, its rc aggregation, the failure guard and the exit. The pins hold text;
# the self-test and the control are what prove behaviour.
WASM_LOCKSTEP_SH_CALL_SITES = (
    # The proto reporter, the flag parse and the dispatch arms.
    'export PROTO_REPORTER=text',
    '--self-test)        MODE=selftest; shift ;;',
    '--negative-control) MODE=negctl;   shift ;;',
    'selftest) self_test ;;',
    'negctl)   negative_control ;;',
    'check)    real_run ;;',
    # The lock comes from HEAD, never from the working tree.
    'git -C "$REPO_ROOT" show HEAD:rs/Cargo.lock >"$TMP/head.lock" || die_infra "git show HEAD:rs/Cargo.lock failed"',
    # The 3 -> 1 mapping, and the routing of the real child status.
    'case "$1" in 0) echo 0 ;; 3) echo 1 ;; *) echo 2 ;; esac',
    '"$PY" "$@" || raw=$?',
    'return "$(gate_rc "$raw")"',
    # The real run: both checkers, the aggregation and the exit.
    'pin_rc=0; run_checker "$HERE/pin_check.py" "$WORKFLOW" || pin_rc=$?',
    'if [ "$pin_rc" -gt "$worst" ]; then worst="$pin_rc"; fi',
    'lock_rc=0; run_checker "$HERE/lockstep_check.py" current --lock "$TMP/head.lock" || lock_rc=$?',
    'if [ "$lock_rc" -gt "$worst" ]; then worst="$lock_rc"; fi',
    'exit "$worst"',
    # The self-test: both fixture tables, the real child-status row, the guard and the exit.
    'lst_rc=0; run_checker "$HERE/lockstep_check.py" --self-test || lst_rc=$?',
    'if [ "$lst_rc" -gt "$st_worst" ]; then st_worst="$lst_rc"; fi',
    'pst_rc=0; run_checker "$HERE/pin_check.py" --self-test || pst_rc=$?',
    'if [ "$pst_rc" -gt "$st_worst" ]; then st_worst="$pst_rc"; fi',
    'map_rc=0; run_checker -c "raise SystemExit($raw)" || map_rc=$?',
    'if [ "$st_worst" -ne 0 ]; then',
    'exit "$st_worst"',
    # The control: both controls, the real refusal and its two guards, the guard and the exit.
    'lnc_rc=0; run_checker "$HERE/lockstep_check.py" --negative-control --lock "$TMP/head.lock" || lnc_rc=$?',
    'if [ "$lnc_rc" -gt "$nc_worst" ]; then nc_worst="$lnc_rc"; fi',
    'pnc_rc=0; run_checker "$HERE/pin_check.py" --negative-control "$WORKFLOW" || pnc_rc=$?',
    'if [ "$pnc_rc" -gt "$nc_worst" ]; then nc_worst="$pnc_rc"; fi',
    'nc_map_rc=0; run_checker "$HERE/lockstep_check.py" lock --old "$TMP/head.lock" --new "$TMP/mutated.lock" >"$TMP/map.out" 2>&1 || nc_map_rc=$?',
    'if [ "$nc_map_rc" -ne 1 ]; then',
    "if ! grep -qF -- 'R-NONFAMILY' \"$TMP/map.out\"; then",
    'if [ "$nc_worst" -ne 0 ]; then',
    'exit "$nc_worst"',
)


def read_input(path, label):
    """One of the gate's file inputs, with a MISSING file routed to rc 1 rather than rc 2.

    `OSError` is in INFRA_ERRORS, so an unhandled FileNotFoundError would abort the WHOLE
    affected-graph guard with `exit 2` and destroy every other assertion's diagnostics — for what
    is unambiguously an authorial mistake (someone deleted or renamed a tracked file), and would
    triage as "re-run the job" (D2). Every OTHER OSError — permissions, I/O — stays on the rc-2
    path, because those genuinely are environmental.
    """
    try:
        return path.read_text()
    except FileNotFoundError as exc:
        raise GateAssertionError(
            f"{label} does not exist, so this gate cannot read it. If the file was renamed or "
            "moved deliberately, update the paths in ci/affected-graph/ci_targets.py's main(); "
            "otherwise restore it."
        ) from exc


def parse_t(text):
    """The `T=(...)` array from ci.yml, as BARE task names (no leading colon).

    Bare names because that is what they are compared against: moon's task-name keys (C1/C2) and
    the doc's tokens (C3). Messages that name a `T` entry re-add the colon — at the print site in
    main() — so they name what the reader sees in ci.yml and CLAUDE.md; rows naming a
    REQUIRED_REPO_TASKS or T_EXEMPT key stay bare, because that is how they are written there.
    """
    arrays = T_ARRAY_RE.findall(text)
    if len(arrays) != 1:
        raise GateAssertionError(
            f"expected exactly one `T=(...)` line in .github/workflows/ci.yml, found {len(arrays)}. "
            "This gate parses the array with a single-line regex, so it must stay on one line with "
            "nothing after the closing paren (SMA-541 L1)."
        )
    assignments = T_ASSIGN_RE.findall(text)
    if len(assignments) != 1:
        raise GateAssertionError(
            f"found {len(assignments)} `T=`/`T+=` assignment lines in .github/workflows/ci.yml, "
            "expected exactly one. An appended or conditional second array would leave its entries "
            "unexamined by the reverse check while the forward check still passed."
        )
    targets = []
    for token in arrays[0].split():
        if not token.startswith(":"):
            raise GateAssertionError(
                f"`T` entry {token!r} is not a `:name` shorthand target. A project-scoped entry "
                "such as `repo:promtool` would be silently ignored by this gate — the array would "
                "contain something never examined — so it is rejected rather than skipped "
                "(SMA-541 D10). Use the `:name` form, or extend this parser deliberately."
            )
        targets.append(token[1:])
    if not targets:
        raise GateAssertionError(
            "`T=()` is empty — `moon ci` would run nothing at all."
        )
    return targets


def parse_doc_targets(text):
    """CLAUDE.md's documented full-graph command: (bare task names, normalised region text).

    Deliberately ASYMMETRIC with parse_t: a non-`:` token here is ignored, not fatal. The region
    legitimately contains prose punctuation, backticks, `moon`, `ci` and the flag tail, whereas
    every token of `T` is a target and an unrecognised one there means the array holds something
    unexamined (D10).
    """
    begins, ends = text.count(MARKER_BEGIN), text.count(MARKER_END)
    if begins != 1 or ends != 1:
        raise GateAssertionError(
            f"CLAUDE.md must contain exactly one {MARKER_BEGIN} and one {MARKER_END} "
            f"(found {begins} and {ends}). They delimit the documented full-graph command that this "
            "gate compares against ci.yml's `T=(...)` array (SMA-541 D7)."
        )
    start = text.index(MARKER_BEGIN) + len(MARKER_BEGIN)
    end = text.index(MARKER_END)
    if end < start:
        raise GateAssertionError(
            f"CLAUDE.md's markers are inverted — {MARKER_END} appears before {MARKER_BEGIN}."
        )
    region = " ".join(text[start:end].split())
    if not region:
        raise GateAssertionError(
            "CLAUDE.md's ci-targets region is empty — the documented full-graph command is gone."
        )
    targets = []
    for token in region.split():
        token = token.strip("`.,")
        if token.startswith(":"):
            targets.append(token[1:])
    return targets, region


def _eligibility(projects):
    """moon's parsed `{pid: {task: {...}}}` -> `{pid: {task: CI-eligible}}`.

    A PURE function, split out of the subprocess so `--self-test` can drive both of its
    MoonOutputError raises without a subprocess. The rc-2 paths are the ones a fixture table most
    needs: they are what a moon upgrade trips, and an unexercised raise is indistinguishable from
    an absent one — which is the drift class this whole gate exists to close.

    Eligibility polarity is deliberately `is not False`: an absent `runInCI`, or an absent
    `options` object, means ELIGIBLE. Defaulting toward inclusion means a moon output change
    cannot silently exempt a gate — it can only over-require, which is a loud red.
    """
    # Shape-check every level before walking it. Without these, a moon upgrade that turned any of
    # them into a list or a scalar would raise AttributeError out of this function; `main()` does
    # not catch that, so Python would exit 1 — read as an ASSERTION failure when it is in fact
    # "moon told us something we do not understand", which D2 reserves rc 2 for. The whole point of
    # the split is that a shape change is loud and correctly classified (CodeRabbit, SMA-541).
    if not isinstance(projects, dict):
        raise MoonOutputError(
            f"`moon query tasks` reported `tasks` as {type(projects).__name__}, expected an object"
        )
    if not projects:
        raise MoonOutputError("`moon query tasks` reported no projects at all")
    saw_options = False
    result = {}
    for pid, tasks in projects.items():
        # `None` is rejected too, not tolerated as "no tasks": moon emits neither a null nor an
        # empty task group for any of its 28 projects (measured), so a null is malformed output —
        # and letting it through parsed `repo` to an empty row, which the FLOOR then reported as
        # rc 1 (an assertion failure) instead of rc 2 (CodeRabbit round 2).
        if not isinstance(tasks, dict):
            raise MoonOutputError(
                f"`moon query tasks` reported project {pid!r}'s tasks as "
                f"{type(tasks).__name__}, expected an object"
            )
        row = {}
        for name, task in tasks.items():
            if not isinstance(task, dict):
                raise MoonOutputError(
                    f"`moon query tasks` reported task {pid}:{name} as "
                    f"{type(task).__name__}, expected an object"
                )
            options = task.get("options")
            if options is not None and not isinstance(options, dict):
                raise MoonOutputError(
                    f"`moon query tasks` reported {pid}:{name}'s `options` as "
                    f"{type(options).__name__}, expected an object"
                )
            if options is not None:
                saw_options = True
            row[name] = (options or {}).get("runInCI") is not False
        result[pid] = row
    if not saw_options:
        # Not one task carried `options` — moon's shape changed and runInCI can no longer be read.
        # Escalate rather than treat every task as eligible: a silent shape change is how a gate
        # starts asserting something other than what it claims.
        raise MoonOutputError(
            "no task in `moon query tasks` output carries an `options` key — moon's output shape "
            "changed, so `runInCI` can no longer be read (SMA-541 D8)"
        )
    return result


def moon_payload():
    """The raw `tasks` object from ONE `moon query tasks` call.

    The subprocess is isolated here so main() can feed the SAME payload to two independent PURE
    extractors — _eligibility() for CI-eligibility and _scripts() for resolved task scripts —
    without a second `moon` call and without widening _eligibility's return shape (SMA-553 D10).

    Filtered by project id in Python rather than with `--project repo`: moon's query filters are
    regex-based and unanchored, so a future project named e.g. `paigasus-repo-ts` would silently
    join the "repo task set" and false-red C1 (D8).
    """
    out = subprocess.run(
        ["moon", "query", "tasks"], capture_output=True, text=True, check=True
    ).stdout
    payload = json.loads(out)
    # The one shape check the subprocess boundary keeps out of the fixture table: everything below
    # `tasks` is validated inside _eligibility(), which --self-test drives directly. Guarded anyway
    # so a top-level shape change lands on rc 2 like the rest, rather than as a bare AttributeError.
    if not isinstance(payload, dict):
        raise MoonOutputError(
            f"`moon query tasks` returned {type(payload).__name__}, expected a JSON object"
        )
    return payload.get("tasks") or {}


def check_floor(tasks, floor=REQUIRED_REPO_TASKS):
    """Floor members absent from the parsed CI-eligible `repo` set."""
    repo = tasks.get("repo") or {}
    eligible = {name for name, ok in repo.items() if ok}
    return sorted(set(floor) - eligible)


def check_forward(tasks, t_targets, exempt=None):
    """(missing, unexpected, bad_exempt, stale_exempt) — strict equality over `T`'s repo partition.

    `got` deliberately counts every `T` entry that names ANY `repo` task, eligible or not. That is
    what makes flipping a gate to `runInCI: false` while leaving it in `T` show up as `unexpected`
    instead of passing three green checks (D3).

    `stale_exempt` names exemptions that match no `repo` task at all. A TYPO in the table is
    already loud — the real task shows up as `missing` — but an entry left behind after its task
    was renamed or deleted is silent, and stays dead weight forever.
    """
    exempt = T_EXEMPT if exempt is None else exempt
    repo = tasks.get("repo")
    if repo is None:
        raise MoonOutputError("`moon query tasks` reported no `repo` project")
    eligible = {name for name, ok in repo.items() if ok}
    want = eligible - set(exempt)
    got = {name for name in t_targets if name in repo}
    bad_exempt = sorted(name for name, reason in exempt.items() if not (reason or "").strip())
    stale_exempt = sorted(set(exempt) - set(repo))
    return sorted(want - got), sorted(got - want), bad_exempt, stale_exempt


def check_reverse(tasks, t_targets):
    """`T` entries that resolve to no CI-ELIGIBLE task anywhere in the graph.

    Eligibility, not mere existence: plain resolvability would let `:typecheck` pass while every
    task it names had been turned off. `moon ci` exits 0 on an unresolvable target — including in
    the mixed case — so nothing else in CI reports this (D4).
    """
    live = {name for row in tasks.values() for name, ok in row.items() if ok}
    return sorted(name for name in t_targets if name not in live)


def check_docs(t_targets, doc_targets, region):
    """Problems with CLAUDE.md's documented command: ordered mirror of `T`, plus the flag tail."""
    problems = []
    if doc_targets != t_targets:
        for i, (doc, want) in enumerate(zip_longest(doc_targets, t_targets)):
            if doc != want:
                problems.append(
                    f"first divergence at position {i}: CLAUDE.md has "
                    f"{':' + doc if doc else '<end of list>'}, ci.yml's T has "
                    f"{':' + want if want else '<end of list>'}"
                )
                break
        problems.append("CLAUDE.md: " + " ".join(":" + name for name in doc_targets))
        problems.append("ci.yml  T: " + " ".join(":" + name for name in t_targets))
    for flag in REQUIRED_DOC_FLAGS:
        if flag not in region:
            problems.append(f"the documented command is missing `{flag}`")
    return problems


def _block_anchor(lines):
    """Index of the line where MOON_CI_BRANCH_BLOCK must begin, or None if there is no anchor.

    The anchor is the line immediately AFTER the sole `T=(…)` array line. `parse_t` already
    rejects a file carrying anything other than exactly one `T=(…)` array and exactly one
    `T=`/`T+=` assignment, and it runs first inside main()'s try block — so by the time this is
    reached in production the uniqueness holds. It is re-derived here rather than assumed, because
    check_invocation is also called directly by --self-test on synthetic texts that never went
    through parse_t.

    Anchoring is what closes the DECOY family: without it, A searches the whole file, so a verbatim
    copy of the block pasted into an unrelated step satisfies the pin while the real step is
    rewritten into forms MOON_CI_LINE_RE does not count. A decoy cannot bring its own `T=` anchor
    along — a second one makes parse_t red instead (SMA-554 D7/E7).

    Returns None when the anchor is absent or ambiguous, which check_invocation reports as its own
    row rather than silently passing.
    """
    hits = [i for i, line in enumerate(lines) if T_ARRAY_RE.match(line)]
    if len(hits) != 1:
        return None
    return hits[0] + 1


def check_invocation(ci_yml_text):
    """`ci.yml`'s `moon ci` branch block, pinned as an exact literal at a fixed anchor.

    Two independent assertions, both returned as rows:

      A — the lines of MOON_CI_BRANCH_BLOCK appear as a consecutive, in-order,
          byte-identical run beginning immediately after the sole `T=(…)` line.
      B — the whole file carries exactly EXPECTED_MOON_CI_INVOCATIONS command-position
          `moon ci` or `moon exec` lines.

    B's bound is only meaningful because A's block contributes exactly one matching line; the
    module-scope assertion beside EXPECTED_MOON_CI_INVOCATIONS is what keeps that true (D8).

    THIS REVERSES SMA-541's explicit decision that "argument ORDER is not the property worth
    pinning". Under an exact literal, order, inter-word spacing, trailing comments, trailing
    whitespace and indentation are all pinned. That reversal costs less than it reads: check 8b in
    ci/actionlint/run.sh already matches each line that carries one of its three literals against an
    exact allowlist, so a reordered or multi-space invocation is red in this repository today. What changes here is
    one gate's fixtures, not the repo's behaviour (SMA-554 E3).

    What this does NOT prove is that the block EXECUTES. An `if false; then … fi` wrap leaves all
    lines byte-identical and the count at 1; check 8d (ci/actionlint/run.sh,
    block_execution_verdict) is the control that closes it, by executing the block against
    stubs of `python3` and `moon` on four GitHub event paths. A step-level `if: ${{ false }}` on the step itself
    leaves the block byte-identical too, but 8d does NOT see it: its `extract_moon_step_block`
    skips every step key that is not `run:` while seeking the block, so the extracted text is
    unchanged and 8d reports clean on all four event paths. ci/ci-shards/shards.py closes that case
    (SMA-1018): it rejects any `if:` on this step. Do not delete 8d on the grounds that
    this function pins the same lines; it remains the control for the in-bash wrap.

    Lines are split on "\\n" rather than with .splitlines(), which also splits on \\x0b, \\x0c,
    \\x1c-\\x1e, \\x85, U+2028 and U+2029 — MOON_CI_LINE_RE's re.MULTILINE anchors split only on "\\n", so
    the two halves of this one check would otherwise disagree about what a line is. CRLF needs no
    handling: read_input uses Path.read_text(), whose universal-newline translation has already
    turned "\\r\\n" into "\\n" before any check sees the text (measured, SMA-554 E6).
    """
    rows = []
    lines = ci_yml_text.split("\n")

    # --- A: the anchored block pin ---
    start = _block_anchor(lines)
    if start is None:
        rows.append(
            "could not locate the `T=(...)` anchor line in .github/workflows/ci.yml, so the "
            "`moon ci` block's position could not be checked (expected exactly one such line)"
        )
    else:
        actual = lines[start:start + len(MOON_CI_BRANCH_BLOCK)]
        if actual != list(MOON_CI_BRANCH_BLOCK):
            diff = difflib.unified_diff(
                list(MOON_CI_BRANCH_BLOCK), actual,
                fromfile="MOON_CI_BRANCH_BLOCK (expected)",
                tofile=f".github/workflows/ci.yml line {start + 1}+ (actual)",
                lineterm="",
            )
            rows.append(
                "the `moon ci` branch block does not match MOON_CI_BRANCH_BLOCK verbatim:\n"
                + "\n".join("      " + d for d in diff)
            )

    # --- B: the extras counter ---
    found = len(MOON_CI_LINE_RE.findall(ci_yml_text))
    if found != EXPECTED_MOON_CI_INVOCATIONS:
        rows.append(
            f"found {found} command-position `moon ci`/`moon exec` invocation(s), expected "
            f"{EXPECTED_MOON_CI_INVOCATIONS}. An ADDED invocation is the one thing the block pin "
            f"above cannot see; a deliberate new one means updating EXPECTED_MOON_CI_INVOCATIONS."
        )
    return rows


def _scripts(projects):
    """`{task: resolved script}` for the `repo` project. PURE.

    A SEPARATE extractor rather than a wider _eligibility return: that function's
    `{pid: {task: bool}}` shape is pinned by eight self-test fixtures, including an exact-equality
    polarity check, and reshaping it to carry `script` would break all of them for no gain.

    Non-dict `repo`/task shapes are tolerated here rather than escalated to rc 2, because
    _eligibility() walks the very same payload first and has already raised MoonOutputError on
    those. A malformed `script` FIELD is not something _eligibility looks at, so it is checked
    here: check_self_invocation calls `.splitlines()` on the returned value, and a non-string
    `script` would otherwise surface as a bare AttributeError -> rc 1, misreporting a moon output
    shape change as an authorial mistake (SMA-553 review finding 3).
    """
    repo = projects.get("repo") or {}
    if not isinstance(repo, dict):
        return {}
    scripts = {}
    for name, task in repo.items():
        if not isinstance(task, dict):
            continue
        script = task.get("script")
        if script is not None and not isinstance(script, str):
            raise MoonOutputError(
                f"`moon query tasks` reported repo:{name}'s `script` as "
                f"{type(script).__name__}, expected a string"
            )
        scripts[name] = script or ""
    return scripts


def check_self_invocation(
    run_sh_text, scripts, actionlint_sh_text, release_parity_sh_text,
    workflow_credentials_sh_text, release_plan_sh_text, ruff_sh_text,
    next_public_free_sh_text, helm_render_sh_text, moon_diagnosis_sh_text, next_env_sh_text,
    wasm_lockstep_sh_text,
):
    """Call sites of the affected-graph, actionlint, release-parity, workflow-credentials,
    release-plan, ruff, next-public-free, helm-render, moon-diagnosis-exec, next-env-drift and wasm-lockstep gates missing from
    where they must appear.

    Eleven haystacks, matched THREE different ways. run.sh sites are substrings, because they are
    indented and one is a mid-line fragment, and their `|| RC=1` suffixes already make them
    unambiguous. Everything else is matched as a whole LINE — membership is checked against the
    set of a line's OWN full text, not "does this substring appear anywhere in the file" — and
    that whole-line rule exists for two DIFFERENT reasons, not one shared rationale. For
    task-script and actionlint, a required token is a strict PREFIX of something else in the file
    — `task_inputs.py` of `task_inputs.py --self-test`, and `run_self_tests` of
    `run_self_tests() {` — so a substring-over-the-whole-text match would be satisfied by the
    wrong occurrence. Release-parity, workflow-credentials, release-plan, ruff,
    next-public-free, helm-render, moon-diagnosis, next-env and wasm-lockstep have no such
    prefix hazard; there,
    whole-line matching is what makes a COMMENTED-OUT copy of a pinned line
    (e.g. `# if [ "$NEGATIVE" = 1 ]; then`) report missing rather than silently satisfy the pin —
    a substring version would still find the required text inside the commented line and accept
    it, since commenting a line out does not remove its text, only prefix it.

    The whole-line haystacks split further on WHERE the line may sit, and that distinction is
    load-bearing. ACTIONLINT_SH_CALL_SITES is matched at COLUMN 0 only (rstrip, no lstrip): an
    indented copy — say, wrapped in `if false; then … fi` — must not satisfy those pins.
    ACTIONLINT_SH_INDENTED_CALL_SITES (SMA-579) is stripped on BOTH sides instead, because its
    entries sit inside `release_guard_self_test() { ... }` and carry real, executing leading
    whitespace that a column-0 rule would reject outright. Splitting it into its own tuple, rather
    than loosening the column-0 haystack wholesale, is what keeps the stronger guarantee intact
    for the entries that can hold it. Task-script, release-parity, workflow-credentials,
    release-plan, ruff, next-public-free, helm-render, moon-diagnosis, next-env and wasm-lockstep
    are stripped for the same reason — their real lines are indented inside
    `case` arms and `if` bodies.
    The eleven texts are checked SEPARATELY rather than against one concatenated haystack, so a
    call site living in the wrong file cannot satisfy another's requirement.

    `actionlint_sh_text`, `release_parity_sh_text`, `workflow_credentials_sh_text`,
    `release_plan_sh_text`, `ruff_sh_text`, `next_public_free_sh_text`, `helm_render_sh_text`, `moon_diagnosis_sh_text`, `next_env_sh_text` and `wasm_lockstep_sh_text` are REQUIRED
    positional parameters, deliberately. An optional one defaulting to "" would make every existing
    caller pass vacuously — re-creating the class of hole this check exists to close.
    """
    missing = [site for site in RUN_SH_CALL_SITES if site not in run_sh_text]
    for task, required in sorted(SELF_SCHEDULED_GATES.items()):
        present = {line.strip() for line in scripts.get(task, "").splitlines()}
        missing.extend(f"{task} script: {site}" for site in required if site not in present)
    # COLUMN 0 only (rstrip, no lstrip) — see the comment at ACTIONLINT_SH_CALL_SITES above for why
    # this one haystack, alone of the nine, requires the line to carry NO leading whitespace: an
    # indented copy (e.g. wrapped in `if false; then … fi`) must not satisfy the pin.
    actionlint_lines = {
        line.rstrip() for line in actionlint_sh_text.splitlines() if line == line.lstrip()
    }
    missing.extend(
        f"ci/actionlint/run.sh: {site}"
        for site in ACTIONLINT_SH_CALL_SITES
        if site not in actionlint_lines
    )
    # Stripped both sides, like ACTIONLINT_SH_INDENTED_CALL_SITES' own comment explains: these
    # two sit inside release_guard_self_test(), so column 0 would reject the real, executing
    # lines outright.
    actionlint_lines_stripped = {line.strip() for line in actionlint_sh_text.splitlines()}
    missing.extend(
        f"ci/actionlint/run.sh: {site}"
        for site in ACTIONLINT_SH_INDENTED_CALL_SITES
        if site not in actionlint_lines_stripped
    )
    # Stripped whole lines, like the task-script haystack and unlike the column-0 actionlint
    # one: these three sit inside run.sh at varying indentation (the `case` arms are indented
    # four spaces), so a column-0 rule would reject the real, executing lines.
    release_parity_lines = {line.strip() for line in release_parity_sh_text.splitlines()}
    missing.extend(
        f"ci/release-parity/run.sh: {site}"
        for site in RELEASE_PARITY_SH_CALL_SITES
        if site not in release_parity_lines
    )
    # SMA-593 — stripped whole lines too, for both of the release-parity haystack's reasons: the
    # `case` arms and the `if` sit indented inside run.sh, and a commented-out copy must report
    # missing rather than satisfy the pin.
    workflow_credentials_lines = {
        line.strip() for line in workflow_credentials_sh_text.splitlines()
    }
    missing.extend(
        f"ci/workflow-credentials/run.sh: {site}"
        for site in WORKFLOW_CREDENTIALS_SH_CALL_SITES
        if site not in workflow_credentials_lines
    )
    # SMA-603 fix wave — stripped whole lines too, for both of the release-parity haystack's
    # reasons. See RELEASE_PLAN_SH_CALL_SITES' own comment for what each entry closes.
    release_plan_lines = {line.strip() for line in release_plan_sh_text.splitlines()}
    missing.extend(
        f"ci/release-plan/run.sh: {site}"
        for site in RELEASE_PLAN_SH_CALL_SITES
        if site not in release_plan_lines
    )
    # SMA-539 — stripped whole lines, like the release-parity, workflow-credentials and
    # release-plan haystacks and unlike the column-0 actionlint one: these sit indented inside
    # `case` arms and function bodies, so column 0 would reject the real, executing lines.
    ruff_lines = {line.strip() for line in ruff_sh_text.splitlines()}
    missing.extend(
        f"ci/ruff/run.sh: {site}"
        for site in RUFF_SH_CALL_SITES
        if site not in ruff_lines
    )
    # SMA-502 — stripped whole lines, like the ruff haystack above and for the same two reasons.
    next_public_free_lines = {line.strip() for line in next_public_free_sh_text.splitlines()}
    missing.extend(
        f"ci/next-public/run.sh: {site}"
        for site in NEXT_PUBLIC_FREE_SH_CALL_SITES
        if site not in next_public_free_lines
    )
    # SMA-513 PR 2b — stripped whole lines, like the ruff haystack and for the same two reasons.
    helm_render_lines = {line.strip() for line in helm_render_sh_text.splitlines()}
    missing.extend(
        f"ci/helm-render/run.sh: {site}"
        for site in HELM_RENDER_SH_CALL_SITES
        if site not in helm_render_lines
    )
    # SMA-714 — stripped whole lines, like the helm-render haystack and for the same two reasons.
    moon_diagnosis_lines = {line.strip() for line in moon_diagnosis_sh_text.splitlines()}
    missing.extend(
        f"ci/moon-diagnosis/run.sh: {site}"
        for site in MOON_DIAGNOSIS_SH_CALL_SITES
        if site not in moon_diagnosis_lines
    )
    # SMA-637 — stripped whole lines, like the helm-render haystack and for the same two reasons.
    next_env_lines = {line.strip() for line in next_env_sh_text.splitlines()}
    missing.extend(
        f"ci/next-env/run.sh: {site}"
        for site in NEXT_ENV_SH_CALL_SITES
        if site not in next_env_lines
    )
    # SMA-693 — stripped whole lines, like the next-env haystack and for the same two reasons.
    wasm_lockstep_lines = {line.strip() for line in wasm_lockstep_sh_text.splitlines()}
    missing.extend(
        f"ci/wasm-lockstep/run.sh: {site}"
        for site in WASM_LOCKSTEP_SH_CALL_SITES
        if site not in wasm_lockstep_lines
    )
    return missing


def check_gate_inputs(projects, expected_table=SELF_TASK_EXPECTED_GLOBS):
    """SMA-553 D13, mirrored. Rows for a self-scheduled gate whose own inputs have drifted.

    `expected_table` defaults to the real registry and production never passes it — it exists so
    self_test() can drive a gate declaring BOTH globs and literal files, which no registered gate
    did when this parameter was added (repo:input-liveness glob-only, repo:version-lockstep then file-only) and which is
    therefore the one property of the comparison the live table cannot exercise. The default is
    asserted to still BE that registry, so this parameter cannot quietly point production at a
    stub the way an `actionlint_sh_text=""` default would have (SMA-576).
    """
    # Unlike _scripts(), no isinstance guard: main() runs _eligibility(raw_tasks) on this same
    # payload first, which raises MoonOutputError on any non-dict project value before this is
    # reached. Calling this standalone on malformed input will AttributeError.
    repo = projects.get("repo") or {}
    rows = []
    for task, expected in sorted(expected_table.items()):
        entry = repo.get(task)
        if not isinstance(entry, dict):
            rows.append(f"repo:{task} is absent from the graph, so its inputs cannot be checked")
            continue
        # A present-but-wrong-typed inputGlobs/inputFiles is a moon output shape change, not an
        # authored drift the rows below know how to describe — escalate it loudly to rc 2 instead
        # of letting `sorted(...)` either misread it or raise a bare, misclassified exception
        # (SMA-553 review finding 3). An ABSENT key is fine — it means no globs/files were declared.
        globs_raw, files_raw = entry.get("inputGlobs"), entry.get("inputFiles")
        if globs_raw is not None and not isinstance(globs_raw, dict):
            raise MoonOutputError(
                f"`moon query tasks` reported repo:{task}'s `inputGlobs` as "
                f"{type(globs_raw).__name__}, expected an object"
            )
        if files_raw is not None and not isinstance(files_raw, dict):
            raise MoonOutputError(
                f"`moon query tasks` reported repo:{task}'s `inputFiles` as "
                f"{type(files_raw).__name__}, expected an object"
            )
        # moon injects the workspace-config glob into EVERY task, so it is not authored drift.
        # Hardcoded rather than imported from task_inputs.INJECTED_GLOB, which is the source of
        # truth: these two gates stay independently runnable. Divergence fails SAFE — task_inputs'
        # D4 composition guard raises rc 2 with the accurate message, and the worst this
        # copy can do is red with a misleading "authored inputs changed".
        got = tuple(g for g in sorted(globs_raw or {})
                    if g != ".moon/{extensions,toolchains}.{yml,yaml,jsonc,json,pkl,hcl,toml}")
        # moon resolves a LITERAL path in `inputs:` into inputFiles, not inputGlobs, so the glob
        # tuple alone can still read as wired while the input set has in fact changed. Both buckets
        # are therefore compared, as ONE sequence in a fixed order — globs then files (SMA-576).
        #
        # This used to be `got != expected or files`, i.e. "the globs must match AND there must be
        # no file inputs at all", which was adequate while repo:input-liveness was the only entry
        # in the table and its whole declaration was a single glob. It cannot express a gate whose
        # authored inputs are literal paths: repo:version-lockstep declared sixteen of them and no
        # glob (SMA-576; it now has one glob too, SMA-684), so that form would have reported it as
        # drifted on every run. Comparing the combined
        # sequence keeps every assertion the old form made — for a glob-only gate `files` is empty,
        # so a stray file input still lands in the comparison and still reds — and adds the two the
        # old form could not make: a dropped and an added file input.
        files = tuple(sorted(files_raw or {}))
        if tuple(got) + files != tuple(expected):
            rows.append(
                f"repo:{task}'s authored inputs are {list(got) + list(files)}, "
                f"expected exactly {list(expected)} — changing them makes that gate stop "
                "noticing the drift it exists to catch (SMA-553 D13, SMA-576)"
            )
    return rows


def check_contracts_generate_inputs(projects, expected=CONTRACTS_GENERATE_INPUTS):
    """SMA-592. Rows when contracts:generate's authored inputs have drifted.

    A sibling of check_gate_inputs rather than a generalisation of it. That function hardcodes
    `projects.get("repo")` and carries a default-table assertion plus self-test rows that name
    SELF_TASK_EXPECTED_GLOBS explicitly; widening its signature would put the guard-the-guard
    machinery at risk for no gain. The comparison logic below is deliberately identical — globs
    then files, each sorted, injected glob filtered.
    """
    entry = (projects.get("contracts") or {}).get("generate")
    if not isinstance(entry, dict):
        return ["contracts:generate is absent from the graph, so its inputs cannot be checked"]
    globs_raw, files_raw = entry.get("inputGlobs"), entry.get("inputFiles")
    for name, raw in (("inputGlobs", globs_raw), ("inputFiles", files_raw)):
        if raw is not None and not isinstance(raw, dict):
            raise MoonOutputError(
                f"`moon query tasks` reported contracts:generate's `{name}` as "
                f"{type(raw).__name__}, expected an object"
            )
    got = tuple(g for g in sorted(globs_raw or {})
                if g != ".moon/{extensions,toolchains}.{yml,yaml,jsonc,json,pkl,hcl,toml}")
    files = tuple(sorted(files_raw or {}))
    if got + files == tuple(expected):
        return []
    return [
        f"contracts:generate's authored inputs are {list(got) + list(files)}, "
        f"expected exactly {list(expected)} — dropping one makes ci.yml's codegen-drift gate "
        "compare the committed output against itself and pass vacuously (SMA-592)"
    ]


def check_registry_pairing(scheduled=None, globs=None, exempt=None):
    """SMA-530. The three self-scheduled-gate registries must stay consistent.

    Returns (unpinned, bad_exempt, stale_exempt, both, orphan_globs), all sorted name lists.

    Replaces a bare `set(A) != set(B)` equality. Equality forced every script-pinned gate to
    duplicate its input globs here; a plain subset would have let repo:affected-smoke be
    script-pinned later WITHOUT pinning the inputs that make every pin in this file
    reachable. An exemption with a recorded reason keeps the decision explicit and visible.
    """
    scheduled = SELF_SCHEDULED_GATES if scheduled is None else scheduled
    globs = SELF_TASK_EXPECTED_GLOBS if globs is None else globs
    exempt = SELF_TASK_GLOBS_EXEMPT if exempt is None else exempt
    return (
        sorted(t for t in scheduled if t not in globs and t not in exempt),
        sorted(t for t, reason in exempt.items() if not (reason or "").strip()),
        sorted(set(exempt) - set(scheduled)),
        sorted(set(globs) & set(exempt)),
        sorted(set(globs) - set(scheduled)),
    )


def check_self_scheduled_coverage(scripts, exempt=None):
    """SMA-539. A `repo:*` task whose RESOLVED script runs `--self-test`/`--negative-control`
    but has no SELF_SCHEDULED_GATES entry.

    check_registry_pairing above proves the three registries agree WITH EACH OTHER; nothing
    proved either of them agrees with what moon actually reports running. `repo:ruff-ci` shipped
    (Task 4) correctly wired into moon.yml, ci.yml's `T` and CLAUDE.md, running a `--self-test`
    and a `--negative-control` exactly like every other self-scheduled gate — and
    `repo:affected-smoke` still passed at rc 0, because SELF_SCHEDULED_GATES only validates
    entries already present as KEYS. This derives the "must be a key" set from `scripts` (the
    same {task: resolved script} mapping `_scripts()` builds for check_self_invocation) instead
    of from a second hand-maintained list, so a future gate of this shape reds here rather than
    needing a human to notice a second time.

    Deliberately narrower than a general "every registry is complete" rule — see
    SELF_SCHEDULED_COVERAGE_EXEMPT's own comment for why SELF_TASK_EXPECTED_GLOBS and
    REQUIRED_REPO_TASKS are NOT given the same treatment: both have legitimate,
    already-documented absences (SELF_TASK_GLOBS_EXEMPT's `affected-smoke` delegates to check 8e
    instead of a table entry here; several CI-eligible gates are simply not yet floor-worthy), so
    a strict completeness rule for either would red the real, correctly-configured repository.
    SELF_SCHEDULED_GATES carries no such legitimate absence: a task whose own script runs a
    negative control belongs in the one table that proves the control still propagates.

    Returns (unregistered, bad_exempt, stale_exempt), all sorted name lists — the same shape
    check_forward returns for T_EXEMPT, for the same reasons: a typo'd exemption is already loud
    (the real task shows up under `unregistered`), so `stale_exempt` exists for the silent case,
    an exemption that outlived the thing it exempted.
    """
    exempt = SELF_SCHEDULED_COVERAGE_EXEMPT if exempt is None else exempt
    qualifying = {
        task for task, script in scripts.items()
        if "--self-test" in script or "--negative-control" in script
    }
    unregistered = sorted(
        task for task in qualifying
        if task not in SELF_SCHEDULED_GATES and task not in exempt
    )
    bad_exempt = sorted(task for task, reason in exempt.items() if not (reason or "").strip())
    stale_exempt = sorted(set(exempt) - qualifying)
    return unregistered, bad_exempt, stale_exempt


def check_tailwind_guard_invocations(apps, raw_tasks, registry=None):
    """SMA-512, fix wave. Every ts/apps/* app must invoke the tailwind-source guard for its own
    directory, from its Moon project's RESOLVED `test` script.

    `apps` is the sorted list of ts/apps/* directory names that exist on disk with a
    `package.json` — built by the caller, the same `package.json` test
    `discover_apps` in `ci/next-env/run.sh` applies (finding C: a directory need not have a `moon.yml` to reach
    this check, or it would be silently skipped exactly like the defect this whole branch
    removes). `raw_tasks` is moon's `{project_id: {task_name: task}}` payload — or an equivalent
    plain dict for the self-test — read for the app's own project, id `<dir>-ts` by this repo's
    convention (`moon-project-id-stack-suffix`). PURE, so the self-test drives it with plain
    dicts.

    Returns (unregistered, missing_lines, stale, no_project), all sorted:
      - unregistered: an app with no TAILWIND_GUARD_INVOCATIONS entry.
      - missing_lines: "app: line" for each of `_expected_tailwind_lines(app)` absent from the
        REGISTERED app's resolved `test` script (finding A: the expected lines are derived from
        the name, so a script that copied another app's `--app` line, or a registry that dropped
        one of the three lines, both still red here). Matched against `_scripts`-style resolved
        text, never the raw moon.yml file, so a line parked in some OTHER task, or one that never
        runs, cannot satisfy this (finding B).
      - stale: a registry entry naming an app no longer on disk.
      - no_project: an app (registered or not) whose `<dir>-ts` Moon project does not resolve, or
        whose project has no `test` task at all — reported rather than silently skipped, the same
        reasoning `unregistered`/`stale` already apply to the registry (finding B's sub-case).
    """
    registry = TAILWIND_GUARD_INVOCATIONS if registry is None else registry
    apps_set = set(apps)

    unregistered = sorted(app for app in apps_set if app not in registry)
    stale = sorted(set(registry) - apps_set)

    missing_lines = []
    no_project = []
    for app in sorted(apps_set):
        project = raw_tasks.get(f"{app}-ts")
        test_task = project.get("test") if isinstance(project, dict) else None
        if not isinstance(test_task, dict):
            no_project.append(app)
            continue
        script = test_task.get("script")
        if script is None:
            no_project.append(app)
            continue
        # A present-but-wrong-typed `script` is a moon OUTPUT SHAPE change, not an authorial
        # mistake, and the two have different exit codes. Reporting it as `no_project` would tell
        # the operator to "add a moon.yml with a `test` task" for a task that already exists, and
        # would return rc 1 where rc 2 is correct. `_scripts()` made exactly this distinction for
        # the same field (SMA-553 review finding 3); this mirrors it.
        if not isinstance(script, str):
            raise MoonOutputError(
                f"`moon query tasks` reported {app}-ts's `test` `script` as "
                f"{type(script).__name__}, expected a string"
            )
        if app not in registry:
            continue
        present = {line.strip() for line in script.splitlines()}
        for want in _expected_tailwind_lines(app):
            if want not in present:
                missing_lines.append(f"{app}: {want}")

    return unregistered, sorted(missing_lines), stale, sorted(no_project)


def self_test():
    """Negative control: every assertion must FIRE on a synthetic violation.

    Drives the PARSERS as well as the checks. The parsers are the component this gate cannot
    self-detect a fault in — a total match failure hits the rc-1 path, but a PARTIAL mis-parse is
    silent — and hand-rolled text extraction "is exactly the kind of thing that silently does the
    wrong thing" (ci/actionlint/run.sh:284, which backs that claim with ~35 extractor fixtures).
    """
    failures = []

    def expect_targets(label, text, want):
        try:
            got = parse_t(text)
        except GateAssertionError as exc:
            failures.append(f"parse_t[{label}]: unexpected red: {exc}")
            return
        if got != want:
            failures.append(f"parse_t[{label}]: got {got}, want {want}")

    def expect_red(label, text):
        try:
            parse_t(text)
        except GateAssertionError:
            return
        failures.append(f"parse_t[{label}]: accepted input that should have been rejected")

    expect_targets("canonical", "          T=(:build :test :deny)\n", ["build", "test", "deny"])
    expect_targets(
        "indented-in-yaml",
        "jobs:\n  ci:\n    run: |\n      T=(:a :b)\n      moon ci \"${T[@]}\"\n",
        ["a", "b"],
    )
    expect_targets("hash-comment-is-not-an-assignment", "# T=(:ghost)\nT=(:real)\n", ["real"])
    expect_red("no-array", "moon ci --base origin/main\n")
    expect_red("two-arrays", "T=(:a)\nT=(:b)\n")
    expect_red("append", "T=(:a)\nT+=(:b)\n")
    expect_red("empty-array", "T=()\n")
    expect_red("trailing-comment", "T=(:a :b)  # note\n")
    expect_red("project-scoped-entry", "T=(:a repo:promtool)\n")
    expect_red("bare-token", "T=(:a build)\n")

    def expect_doc(label, text, want_targets, want_region_contains=()):
        try:
            got, region = parse_doc_targets(text)
        except GateAssertionError as exc:
            failures.append(f"parse_doc_targets[{label}]: unexpected red: {exc}")
            return
        if got != want_targets:
            failures.append(f"parse_doc_targets[{label}]: got {got}, want {want_targets}")
        for needle in want_region_contains:
            if needle not in region:
                failures.append(f"parse_doc_targets[{label}]: region lost {needle!r}")

    def expect_doc_red(label, text):
        try:
            parse_doc_targets(text)
        except GateAssertionError:
            return
        failures.append(f"parse_doc_targets[{label}]: accepted input that should have been rejected")

    wrapped = (
        "intro (e.g. `:deny`, `:osv`) prose\n"
        f"  {MARKER_BEGIN}\n"
        "  `moon ci :build :test\n"
        "  :deny :promtool\n"
        "  --base origin/main --include-relations`\n"
        f"  {MARKER_END}\n"
        "trailing prose with `moon ci :other --include-relations`\n"
    )
    expect_doc(
        "wrapped-span",
        wrapped,
        ["build", "test", "deny", "promtool"],
        ("--base origin/main", "--include-relations"),
    )
    expect_doc_red("no-markers", "`moon ci :build --include-relations`\n")
    expect_doc_red("only-begin", f"{MARKER_BEGIN}\n`moon ci :build`\n")
    expect_doc_red("duplicate-begin", f"{MARKER_BEGIN}\n{MARKER_BEGIN}\nx\n{MARKER_END}\n")
    expect_doc_red("inverted", f"{MARKER_END}\n`moon ci :build`\n{MARKER_BEGIN}\n")
    expect_doc_red("empty-region", f"{MARKER_BEGIN}\n\n{MARKER_END}\n")

    def expect_infra(label, call):
        try:
            call()
        except MoonOutputError:
            return
        except Exception as exc:  # any other exception type is itself the failure
            failures.append(
                f"{label}: raised {type(exc).__name__} instead of MoonOutputError: {exc}"
            )
            return
        failures.append(f"{label}: accepted an output shape that must abort as infrastructure")

    # The rc-2 raises, driven directly. moon_payload() holds the subprocess and _eligibility()
    # stays pure precisely so these are reachable from a fixture: an unexercised raise is
    # indistinguishable from an absent one, which is the drift class this gate exists to close.
    expect_infra("_eligibility[no-projects]", lambda: _eligibility({}))
    expect_infra("_eligibility[no-options-anywhere]", lambda: _eligibility({"repo": {"deny": {}}}))
    # ...and every level's SHAPE. Each of these would otherwise raise AttributeError out of
    # _eligibility, which main() does not catch — Python would exit 1, misreporting "moon's output
    # changed" as an assertion failure (CodeRabbit, SMA-541).
    expect_infra("_eligibility[projects-not-a-map]", lambda: _eligibility(["repo"]))
    expect_infra("_eligibility[task-group-not-a-map]", lambda: _eligibility({"repo": ["deny"]}))
    # A NULL task group specifically: it used to parse to an empty row, so the floor reported rc 1
    # rather than this raising rc 2. The sibling project carries `options` so `saw_options` cannot
    # be what fires here.
    expect_infra(
        "_eligibility[task-group-null]",
        lambda: _eligibility({"repo": None, "other": {"build": {"options": {"runInCI": True}}}}),
    )
    expect_infra("_eligibility[task-not-a-map]", lambda: _eligibility({"repo": {"deny": "yes"}}))
    expect_infra(
        "_eligibility[options-not-a-map]",
        lambda: _eligibility({"repo": {"deny": {"options": "runInCI=true"}}}),
    )

    # ...and the POLARITY itself, pinned in both directions so the default-toward-inclusion rule
    # (D8) is asserted rather than assumed: only an explicit `runInCI: false` is ineligible.
    polarity = _eligibility(
        {
            "repo": {
                "install-hooks": {"options": {"runInCI": False}},
                "deny": {"options": {}},
                "promtool": {},
            }
        }
    )
    want_polarity = {"repo": {"install-hooks": False, "deny": True, "promtool": True}}
    if polarity != want_polarity:
        failures.append(f"_eligibility[polarity]: got {polarity}, want {want_polarity}")

    # project id -> task name -> CI-eligible. Mirrors _eligibility()'s return shape.
    tasks_fixture = {
        "repo": {"deny": True, "promtool": True, "affected-smoke": True,
                 "publish-metadata": True, "install-hooks": False,
                 # SMA-530 — floor members, so they must be CI-eligible here too.
                 "release-parity": True, "release-parity-py": True,
                 "release-parity-ts": True,
                 # SMA-593 — a floor member too, for the same reason.
                 "workflow-credentials": True,
                 # SMA-539 — a floor member too, for the same reason.
                 "ruff-ci": True,
                 # SMA-502 — a floor member too, for the same reason.
                 "next-public-free": True,
                 # SMA-513 PR 2b — a floor member too, for the same reason.
                 "helm-render": True,
                 # SMA-714 — a floor member too, for the same reason.
                 "moon-diagnosis-exec": True,
                 # SMA-637 — a floor member too, for the same reason.
                 "next-env-drift": True,
                 # SMA-693 — a floor member too, for the same reason.
                 "wasm-lockstep": True},
        "some-crate-rs": {"build": True, "test": True, "build-release": True},
    }
    aligned_t = ["build", "test", "deny", "promtool", "affected-smoke", "publish-metadata",
                 "release-parity", "release-parity-py", "release-parity-ts",
                 "workflow-credentials", "ruff-ci", "next-public-free", "helm-render",
                 "moon-diagnosis-exec", "next-env-drift", "wasm-lockstep"]

    def forward(label, tasks, t, exempt, want_missing, want_unexpected, want_bad_exempt=(),
                want_stale_exempt=()):
        got = check_forward(tasks, t, exempt)
        want = (list(want_missing), list(want_unexpected), list(want_bad_exempt),
                list(want_stale_exempt))
        if got != want:
            failures.append(f"check_forward[{label}]: got {list(got)}, want {list(want)}")

    forward("aligned", tasks_fixture, aligned_t, {}, [], [])
    # AC #3: a runInCI:false task absent from T must not trip the gate — asserted with SEVERAL of
    # them, so the exclusion is a rule and not an accident of install-hooks happening to be alone.
    # (A fixture identical to "aligned" would restate that case without testing anything new.)
    two_disabled = {**tasks_fixture,
                    "repo": {**tasks_fixture["repo"], "install-hooks": False, "second-hook": False}}
    forward("runInCI-false-absent", two_disabled, aligned_t, {}, [], [])
    # A new repo gate that nobody added to T.
    forward("missing-gate", {**tasks_fixture, "repo": {**tasks_fixture["repo"], "new-gate": True}},
            aligned_t, {}, ["new-gate"], [])
    # THE BLOCKER: a gate flipped to runInCI:false but LEFT in T. A subset test passes this.
    forward("disabled-but-still-in-T",
            {**tasks_fixture, "repo": {**tasks_fixture["repo"], "promtool": False}},
            aligned_t, {}, [], ["promtool"])
    # A task in T_EXEMPT with a reason may be absent from T...
    forward("exempt-absent", tasks_fixture,
            [t for t in aligned_t if t != "promtool"], {"promtool": "runs in its own step"}, [], [])
    # ...but present-AND-exempt is contradictory and must be reported.
    forward("exempt-but-present", tasks_fixture, aligned_t,
            {"promtool": "runs in its own step"}, [], ["promtool"])
    # A bare-membership exemption with no reason is unreviewable — reject it.
    forward("exempt-without-reason", tasks_fixture,
            [t for t in aligned_t if t != "promtool"], {"promtool": "  "}, [], [], ["promtool"])
    # An exemption naming no `repo` task — the entry its task outlived. Reported on its own row: a
    # typo would ALSO show the real task as `missing`, but a leftover after a deletion shows
    # nothing at all.
    forward("exempt-names-no-task", tasks_fixture, aligned_t,
            {"ghost-gate": "kept after the task was deleted"}, [], [], [], ["ghost-gate"])
    # An output with no `repo` project at all is moon telling us nothing -> infra, never a
    # comparison against an empty set.
    expect_infra("check_forward[no-repo-project]",
                 lambda: check_forward({"other-project": {"build": True}}, aligned_t, {}))

    if check_floor(tasks_fixture) != []:
        failures.append("check_floor: fired on a fixture containing every floor member")
    thin = {"repo": {"deny": True}}
    if check_floor(thin) != sorted(REQUIRED_REPO_TASKS):
        failures.append(f"check_floor: did not name every absent floor member: {check_floor(thin)}")

    def reverse(label, tasks, t, want):
        got = check_reverse(tasks, t)
        if got != list(want):
            failures.append(f"check_reverse[{label}]: got {got}, want {list(want)}")

    # A generic target owned by another project resolves — it must NOT be reported.
    reverse("generic-resolves", tasks_fixture, aligned_t, [])
    reverse("dead-entry", tasks_fixture, [*aligned_t, "ghost"], ["ghost"])
    # A name whose every task is runInCI:false is present but would run NOTHING (D4).
    reverse("resolves-only-to-disabled", tasks_fixture, [*aligned_t, "install-hooks"],
            ["install-hooks"])

    def docs(label, t, doc, region, want_empty):
        got = check_docs(t, doc, region)
        if bool(got) == want_empty:
            failures.append(f"check_docs[{label}]: got {got}, want_empty={want_empty}")

    full_flags = "moon ci --base origin/main --include-relations"
    docs("aligned", aligned_t, list(aligned_t), full_flags, True)
    docs("doc-missing-target", aligned_t, aligned_t[:-1], full_flags, False)
    docs("doc-extra-target", aligned_t, [*aligned_t, "extra"], full_flags, False)
    docs("doc-reordered", aligned_t, list(reversed(aligned_t)), full_flags, False)
    docs("doc-missing-include-relations", aligned_t, list(aligned_t),
         "moon ci --base origin/main", False)
    docs("doc-missing-base", aligned_t, list(aligned_t), "moon ci --include-relations", False)

    # The invocation pin (SMA-554). Every fixture text is DERIVED from MOON_CI_BRANCH_BLOCK rather
    # than hand-written: a hand-written near-copy would red under assertion A because the canonical
    # block was never present, so the mutation would assert nothing — the SMA-526 vacuous-fixture
    # class. Each red row below is paired with a `clean()` twin on the UNMUTATED text, which is
    # what proves the mutation is load-bearing.
    anchor_line = "          T=(:build :test)"
    canonical_block = "\n".join(MOON_CI_BRANCH_BLOCK)

    def step(block, prologue="", epilogue=""):
        """A synthetic ci.yml step: prologue, the T= anchor, `block`, then epilogue."""
        return (
            "      - name: moon ci (affected graph)\n"
            "        run: |\n"
            "          set -euo pipefail\n"
            + prologue + anchor_line + "\n" + block + "\n" + epilogue
        )

    def red(label, text):
        if not check_invocation(text):
            failures.append(f"check_invocation[{label}]: reported clean, expected red")

    def clean(label, text):
        got = check_invocation(text)
        if got:
            failures.append(f"check_invocation[{label}]: reported red, expected clean: {got}")

    def block_at_anchor(text):
        """The len(MOON_CI_BRANCH_BLOCK) lines assertion A actually compares, or None."""
        lines = text.split("\n")
        at = _block_anchor(lines)
        if at is None:
            return None
        return lines[at:at + len(MOON_CI_BRANCH_BLOCK)]

    def mutate(label, old, new, prologue="", epilogue=""):
        """Assert `old`->`new` reds, and that the same scaffolding UNMUTATED is clean."""
        if old not in canonical_block:
            failures.append(f"check_invocation[{label}]: fixture anchor {old!r} not in the block")
            return
        red(label, step(canonical_block.replace(old, new), prologue, epilogue))
        clean(f"{label}/twin", step(canonical_block, prologue, epilogue))

    # Literals on purpose: `mutate` reds when one of them is not in the block.
    rm_line = '          rm -f .moon/cache/ciReport.json "$R" "$P"'
    plan_line = '            python3 ci/ci-shards/shards.py --write-plan "$P" --shard "$SHARD" --base origin/main "${T[@]}"'
    moon_line = '            moon exec --plan "$P" --on-failure continue --ci || rc=$?'
    check_line = '          python3 ci/ci-shards/shards.py --check-run "$P" "$R" --moon-exit "$rc" || rc=$((rc ? rc : 1))'

    # 18 — the canonical block at its anchor. A TAUTOLOGY by construction: it is built from the
    # constant the check compares against, so it cannot fail while the check is coherent. Its
    # non-vacuous twin is the production run against the real ci.yml (AC #4), not this row. Kept
    # because it is the baseline every `mutate()` twin above depends on.
    clean("canonical", step(canonical_block))

    # 1-5 — the four bypasses SMA-541's regex was defeated by, each verified real at the time.
    mutate("subsetted", '"${T[@]}"', '"${T[@]:0:5}"')
    mutate("leading-flag", '--shard "$SHARD" --base origin/main "${T[@]}"', '"${T[@]:0:5}" --shard "$SHARD" --base origin/main')
    mutate("echo-prefixed", moon_line, "            echo " + moon_line.strip())
    mutate("echo-prefixed-plan", plan_line, "            echo " + plan_line.strip())
    mutate("multi-space", plan_line, plan_line.replace("python3 ", "python3    ").replace("T[@]", "T[@]:0:5"))
    mutate("trailing-comment", plan_line, plan_line + '  # restore "${T[@]}" later')

    # 6-7 — expansions that leave `T` itself perfectly correct.
    mutate("unquoted-T", '"${T[@]}"', "$T")
    mutate("bypasses-T", '"${T[@]}"', ":build")

    # SMA-1018 — the plan and the run control. Each row removes one property of the block: the split,
    # the base of the filter, the run of all tasks after a failure, the control and its exit code.
    mutate("no-plan", ' --plan "$P"', "")
    mutate("constant-shard", '"$SHARD"', "rest")
    mutate("no-rm-line", rm_line + "\n", "")
    mutate("rm-without-report", ' "$R" "$P"\n', ' "$P"\n')
    mutate("no-write-plan-line", plan_line + "\n", "")
    mutate("no-base", " --base origin/main", "")
    mutate("no-continue", " --on-failure continue", "")
    mutate("no-ci-flag", " --ci ||", " ||")
    mutate("moon-exit-lost", " || rc=$?", " || true")
    mutate("no-check-run-line", check_line + "\n", "")
    mutate("check-run-exit-lost", " || rc=$((rc ? rc : 1))", " || true")
    mutate("exit-0", 'exit "$rc"', "exit 0")
    mutate("inverted-empty-test", "if python3", "if ! python3")

    # 8 — a deleted invocation. Reds under BOTH assertions, which is the point: the issue's sketch
    # believed only the counter could see this, and the block pin sees it too (SMA-554 E2).
    deleted = step(canonical_block.replace(moon_line + "\n", ""))
    red("deleted-invocation", deleted)
    if len(MOON_CI_LINE_RE.findall(deleted)) == EXPECTED_MOON_CI_INVOCATIONS:
        failures.append("check_invocation[deleted-invocation]: the counter did not also see it")

    # 9-10 — what ONLY the counter can see. The block is byte-identical in both, so assertion A is
    # green and B is carrying the whole row. That is asserted directly, against the same lines A
    # compares: calling check_invocation a second time could only show the two calls agree, which
    # is true of any input and would leave these two rows unable to say WHICH assertion fired.
    for label, extra in (
        ("second-invocation", "          " + moon_line.strip()),
        ("dead-branch-subset", '          moon ci "${T[@]:0:5}" --base origin/main'),
    ):
        text = step(canonical_block, epilogue=extra + "\n")
        red(label, text)
        if block_at_anchor(text) != list(MOON_CI_BRANCH_BLOCK):
            failures.append(
                f"check_invocation[{label}]: the block at the anchor is not byte-identical, so the "
                f"row above does not prove the counter fired"
            )
    clean("no-extra/twin", step(canonical_block))

    # 11-12, 14 — properties the old pattern-based check could not hold at all.
    mutate("re-indented", moon_line, "  " + moon_line)
    mutate("trailing-whitespace", moon_line, moon_line + " ")
    red("line-inserted-mid-block",
        step(canonical_block.replace(moon_line, moon_line + "\n            echo interposed")))

    # 13 — E3's three reversals. These asserted CLEAN before SMA-554 and now assert RED. That is
    # deliberate, not a regression: SMA-541 reasoned "argument ORDER is not the property worth
    # pinning", which is true of a shape rule and false of an exact literal. It costs less than it
    # reads — check 8b in ci/actionlint/run.sh matches each such line against an exact allowlist, so
    # all three are ALREADY red in this repository (SMA-554 E3). Kept as
    # inverted fixtures rather than deleted so the reversal cannot be re-litigated as a bug.
    mutate("reordered-canonical", moon_line, '            moon exec --ci --plan "$P" --on-failure continue || rc=$?')
    mutate("multi-space-intact", moon_line, moon_line.replace("moon exec", "moon    exec"))
    mutate("comment-on-correct-line", moon_line, moon_line + "  # the plan")

    # 15-16 — the DECOY family, which is why assertion A is anchored (D7). Both keep a verbatim
    # copy of the block somewhere in the file; neither may satisfy the pin.
    decoy = step(canonical_block.replace('"${T[@]}"', '"${T[@]:0:5}"'),
                 epilogue=canonical_block + "\n")
    red("decoy-copy-elsewhere", decoy)
    # ...and it must be A that fires, not B. The decoy copy pushes the count to 2, so a `red()`
    # alone would be satisfied by the counter and this row would say nothing about anchoring — an
    # UNANCHORED A would find the verbatim copy in the epilogue and pass. Asserted on the message.
    if not any("MOON_CI_BRANCH_BLOCK verbatim" in row for row in check_invocation(decoy)):
        failures.append(
            "check_invocation[decoy-copy-elsewhere]: the block pin stayed clean, so a verbatim copy "
            "elsewhere in the file satisfied it"
        )
    red("detached-from-anchor", step(canonical_block, prologue="", epilogue="").replace(
        anchor_line + "\n", anchor_line + "\n          echo interposed\n"))

    # 17 — the message must name the constant to update, or AC #2 ships unverified.
    msg_rows = check_invocation(step(canonical_block.replace('"${T[@]}"', '"${T[@]:0:5}"')))
    if not any("MOON_CI_BRANCH_BLOCK" in row for row in msg_rows):
        failures.append(
            f"check_invocation: the failure message does not name MOON_CI_BRANCH_BLOCK: {msg_rows}"
        )

    # 19 — prose comments and `name:` fields mentioning `moon ci` must not be counted. The real
    # ci.yml carries many of the former and two of the latter (SMA-601 added two more prose
    # comments; re-verify this count if it drifts again — it is not load-bearing for the regex,
    # which is anchored at command position).
    clean("prose-and-name-fields", step(
        canonical_block,
        prologue="          # `moon ci` is affected-only, so a PR touching no Rust never rebuilds\n",
        epilogue="      - name: moon ci (affected graph)\n",
    ))

    # 20 — documents L1 in the both-directions style this file already uses. `$MOON ci` is NOT at
    # command position for MOON_CI_LINE_RE, so an added invocation spelled that way is invisible
    # here. Check 8d does not catch it either — measured: with `$MOON ci "${T[@]:0:1}"` appended
    # after the block's `fi`, 8d logs exactly one correct invocation and reports clean, since the
    # `set -u` abort on the undefined `$MOON` happens after the real call is already counted. This
    # form is uncaught by any control in the repo, and the fixture says so out loud rather than
    # leaving it to be rediscovered.
    clean("L1-uncounted-indirection",
          step(canonical_block, epilogue='          $MOON ci "${T[@]:0:5}"\n'))

    # The D8 invariant, re-asserted here as well as at module scope: an `assert` statement is
    # stripped under `python -O`, and this battery is the gate's proof-that-it-bites.
    if sum(1 for line in MOON_CI_BRANCH_BLOCK if MOON_CI_LINE_RE.match(line)) != EXPECTED_MOON_CI_INVOCATIONS:
        failures.append("MOON_CI_BRANCH_BLOCK and EXPECTED_MOON_CI_INVOCATIONS disagree")

    # A DELETED input file is an authorial mistake (rc 1), not a broken tool (rc 2). Driven with
    # stubs rather than real paths so the control needs no filesystem state at all.
    class _Raises:
        def __init__(self, exc):
            self.exc = exc

        def read_text(self):
            raise self.exc

    class _Present:
        def read_text(self):
            return "content"

    try:
        read_input(_Raises(FileNotFoundError(2, "No such file or directory")), "CLAUDE.md")
    except GateAssertionError:
        pass
    except OSError as exc:
        failures.append(f"read_input: a missing input stayed on the rc-2 infra path: {exc}")
    else:
        failures.append("read_input: accepted a missing input")
    try:
        read_input(_Raises(PermissionError(13, "Permission denied")), "CLAUDE.md")
    except GateAssertionError:
        failures.append("read_input: routed a PermissionError to rc 1; only a missing file is rc 1")
    except PermissionError:
        pass
    else:
        failures.append("read_input: swallowed a PermissionError instead of propagating it")
    if read_input(_Present(), "CLAUDE.md") != "content":
        failures.append("read_input: did not return the file's text")

    wired = (
        # Load-bearing: with the function DEFINITION present, `no_call` below still contains
        # the bare name `assert_ci_targets`, so a name-only RUN_SH_CALL_SITES entry would
        # survive deleting the call. Dropping this line silently de-fangs that assertion.
        'assert_ci_targets() {\n  :\n}\n'
        '[ "${1-}" = "--negative-control" ] && NEGATIVE=1\n'
        '  assert_ci_targets || SUITE_RC=1\n'
        'if [ "$NEGATIVE" = 1 ]; then\n'
        '  python3 "$HERE/ci_targets.py" --self-test || NEG_RC=1\n'
    )
    def wired_scripts(**overrides):
        """A fully-wired `scripts` dict for EVERY SELF_SCHEDULED_GATES key.

        Every negative fixture below asserts `if not check_self_invocation(...)`, which is
        satisfied by ANY missing entry. A literal one-key dict therefore starts passing for
        the WRONG reason the moment a second gate is registered — the exact vacuity this
        gate exists to prevent, and measured on SMA-530: adding three keys turned ~24 of
        these assertions into no-ops while only the positive control red. Building from the
        registry itself means a future gate cannot reopen it; each fixture then mutates
        exactly ONE gate and leaves the rest wired.
        """
        built = {
            task: "".join(f"{line}\n" for line in lines)
            for task, lines in SELF_SCHEDULED_GATES.items()
        }
        built.update(overrides)
        return built

    def broken_script(task, drop):
        """`task`'s wired script with exactly one required line removed."""
        return "".join(
            f"{line}\n" for line in SELF_SCHEDULED_GATES[task] if line != drop
        )

    wired_script = (
        "set -euo pipefail\n"
        "python3 ci/affected-graph/task_inputs.py --self-test\n"
        "python3 ci/affected-graph/task_inputs.py\n"
    )
    scripts = wired_scripts()
    # The builder must not silently under-cover: a typo'd comprehension that dropped a gate
    # would restore the very vacuity it exists to close, and every fixture below would go
    # green together.
    if set(scripts) != set(SELF_SCHEDULED_GATES):
        failures.append(
            f"wired_scripts: covers {sorted(scripts)}, registry has "
            f"{sorted(SELF_SCHEDULED_GATES)}"
        )
    # ...and the table must still spell repo:input-liveness's script out line for line
    # (SMA-576). `wired_script` is an INDEPENDENT literal, not a slice of the registry, so a
    # typo introduced into SELF_SCHEDULED_GATES reds here rather than silently propagating
    # into every fixture built from it. It is also the haystack the two "swapped texts"
    # fixtures below need in its own right.
    if scripts.get("input-liveness") != wired_script:
        failures.append(
            "check_self_invocation fixture: SELF_SCHEDULED_GATES no longer spells out "
            "repo:input-liveness's wired script line for line"
        )
    wired_actionlint = (
        # Load-bearing, exactly as `assert_ci_targets() {` is above: with the DEFINITION present,
        # `no_actionlint_call` below still contains the bare name `run_self_tests`, so a
        # name-only entry would survive deleting the call. Whole-line matching is what separates
        # them, and dropping this line silently de-fangs that assertion.
        "run_self_tests() {\n  :\n}\n"
        "run_self_tests\n"
        "selftest_mutation_battery\n"
        # Check 8's production call site (SMA-542 fix-wave I1). Also contains `ci_target_floor_verdict`
        # as a substring — the self-test fixtures call it too, as `ci_target_floor_verdict "$tmp"`
        # and `ci_target_floor_verdict /nonexistent/ci.yml` — so this MUST be whole-line matched,
        # exactly like the two entries above.
        "done < <(ci_target_floor_verdict .github/workflows/ci.yml)\n"
        # Check 8b's production call site (SMA-542 CodeRabbit round 4, finding C1) — same shape,
        # same reason: `all_invocation_verdicts` is also called from inside its own self-test
        # fixtures, so this MUST be whole-line matched too.
        'done < <(all_invocation_verdicts .github/workflows/ci.yml "$REPORTED_LINENOS")\n'
        # Check 8c's production call site (SMA-542 residual closure, PR 150 follow-up) — same
        # shape again: `affected_graph_wiring_verdict` is also called from inside its own
        # self-test fixture, so this MUST be whole-line matched too.
        'done < <(affected_graph_wiring_verdict ci/affected-graph/run.sh)\n'
        # Check 8d's production call site (SMA-542 residual closure, PR 150 follow-up — closes
        # README L12) — same shape again: `block_execution_verdict` is also called from inside its
        # own self-test fixtures, so this MUST be whole-line matched too.
        'done < <(block_execution_verdict .github/workflows/ci.yml)\n'
        # Check 8e's production call site and its input-table arity floor (SMA-572) — both
        # whole-line matched at column 0, for the same reason as the four entries above: each
        # appears in substring form elsewhere (the verdict function inside its own fixtures; the
        # array name in its own declaration), so only the whole line proves the PRODUCTION use.
        'done < <(affected_smoke_block_verdict moon.yml)\n'
        '[ "${#T_AFFECTED_SMOKE_REQUIRED_INPUTS[@]}" -ge 20 ] || infra "check 8e: T_AFFECTED_SMOKE_REQUIRED_INPUTS has ${#T_AFFECTED_SMOKE_REQUIRED_INPUTS[@]} entries, expected at least 20"\n'
        '[ "${#T_AFFECTED_SMOKE_REQUIRED_SCRIPT[@]}" -ge 3 ] || infra "check 8e: T_AFFECTED_SMOKE_REQUIRED_SCRIPT has ${#T_AFFECTED_SMOKE_REQUIRED_SCRIPT[@]} entries, expected at least 3"\n'
        # Check 10's production call site and its fail-closed exit-2 routing (SMA-579) — both
        # whole-line matched at column 0, exactly like check 8e's pair above: this sits at
        # run.sh's top level, outside any function.
        'release_guard_py .github/workflows/release.yml > "$RG_OUT"\n'
        'rg_rc=$?\n'
        'if [ "$rg_rc" -eq 2 ]; then\n'
        'elif [ "$rg_rc" -ne 0 ] && [ "$rg_rc" -ne 1 ]; then\n'
        # Check 11's production call site (SMA-603) — same shape: at run.sh's top level, outside
        # any function.
        "release_plan_sh --assert || rp_rc=$?\n"
        # ...and check 11's exit-status routing (SMA-603 fix round 1, I1) — the `if`/catch-all
        # `elif` pair, same shape as check 10's pair immediately above.
        'if [ "$rp_rc" -eq 2 ]; then\n'
        # ...and its MIDDLE branch (SMA-603 fix round 2), the one that calls fail() on a real
        # detected violation rather than misclassifying it as infra.
        'elif [ "$rp_rc" -eq 1 ]; then\n'
        'elif [ "$rp_rc" -ne 0 ]; then\n'
        # ...and check 10's fixture-table arity floor and self-test invocation (SMA-579),
        # matched via ACTIONLINT_SH_INDENTED_CALL_SITES instead: both sit inside
        # release_guard_self_test(), so they carry real, executing leading whitespace.
        '  [ "$n" -ge 170 ] || infra "check 10: release_guard.py reports $n fixtures, expected at least 170"\n'
        '  release_guard_py --self-test || { fail "check 10: release_guard.py --self-test reported a broken\n'
        # ...and check 11's invocation inside run_self_tests, its own self-test invocation, and
        # its negative-control invocation (SMA-603, the last added in fix round 1's I2), matched
        # via ACTIONLINT_SH_INDENTED_CALL_SITES for the same reason: all three carry real,
        # executing leading whitespace inside run_self_tests()/release_plan_self_test().
        "  release_plan_self_test\n"
        '  release_plan_sh --self-test || { fail "check 11: release_plan.py --self-test reported a broken\n'
        '  release_plan_sh --negative-control || { fail "check 11: ci/release-plan/run.sh\n'
        '  bash ci/release-plan/run.sh "$@"\n'
        # SMA-597 — check 12's production call site and its three arity floors, at run.sh's top
        # level, outside any function — column 0 like every other entry above.
        'done < <(doc_diagnosis_verdict "$DD_LIST")\n'
        '[ "$DD_N" -ge 60 ] || infra "check 12: the corpus command found $DD_N files carrying the token, expected at least 60 — it has probably stopped matching, and an empty corpus would pass this check having asserted nothing"\n'
        '[ "${#DOC_DIAGNOSIS_REQUIRED_LITERALS[@]}" -ge 5 ] || infra "check 12: DOC_DIAGNOSIS_REQUIRED_LITERALS has ${#DOC_DIAGNOSIS_REQUIRED_LITERALS[@]} entries, expected at least 5"\n'
        '[ "${#CIREPORT_MENTIONS_ALLOWED[@]}" -ge 3 ] || infra "check 12: CIREPORT_MENTIONS_ALLOWED has ${#CIREPORT_MENTIONS_ALLOWED[@]} entries, expected at least 3"\n'
        # ...and Assertion B's own production call site (fix-wave Finding 1, review of SMA-597).
        'done < <(claude_md_block_verdict CLAUDE.md)\n'
        # SMA-647 — check 13's corpus listing, its five corpus-floor lines and its production call
        # site, at run.sh's top level, outside any function — column 0 like every entry above.
        "git ls-files -- ':(glob)**/*.sh' ':(glob).github/workflows/*.yml' ':(glob).github/workflows/*.yaml' 'moon.yml' ':(glob)**/moon.yml' ':(glob).moon/**/*.yml' 'lefthook.yml' > \"$EE_LIST\"\n"
        'grep -qxF \'ci/actionlint/run.sh\' "$EE_LIST" || infra "check 13: corpus floor: ci/actionlint/run.sh is not listed, so a pathspec stopped matching"\n'
        'grep -qxF \'.github/workflows/ci.yml\' "$EE_LIST" || infra "check 13: corpus floor: .github/workflows/ci.yml is not listed, so a pathspec stopped matching"\n'
        'grep -qxF \'moon.yml\' "$EE_LIST" || infra "check 13: corpus floor: moon.yml is not listed, so a pathspec stopped matching"\n'
        'grep -qxF \'.moon/tasks.yml\' "$EE_LIST" || infra "check 13: corpus floor: .moon/tasks.yml is not listed, so a pathspec stopped matching"\n'
        'grep -qxF \'ops/nats/check-subjects.sh\' "$EE_LIST" || infra "check 13: corpus floor: ops/nats/check-subjects.sh is not listed, so a pathspec stopped matching"\n'
        'done < <(early_exit_reader_verdict "$EE_LIST")\n'
        # SMA-612 — the pipe-capacity preflight: its column-0 call line, then the six lines
        # inside pipe_capacity_preflight(), indented two spaces as the real function body is.
        # Derived from the registry so the fixture cannot drift from the pin it exercises.
        + "".join(f"{site}\n" for site in PIPE_CAPACITY_CALL_SITES)
        # SMA-1018 — checks 8f and 8g, also derived.
        + "".join(f"{site}\n" for site in WORKFLOW_STEP_CALL_SITES)
        + "".join(f"  {site}\n" for site in PIPE_CAPACITY_INDENTED_CALL_SITES)
    )
    wired_release_parity = (
        '    --negative-control) NEGATIVE=1; shift ;;\n'
        'if [ "$NEGATIVE" = 1 ]; then\n'
        '  echo "== negative control ... =="\n'
        '  ec=0; check_case "neg-fix-bang" "fix!: deliberately wrong" "-" "0.1.1" || ec=$?\n'
        '  case "$ec" in\n'
        '    1) echo "negative-control OK: harness reported red as expected"; exit 0 ;;\n'
        '    0) echo "negative-control FAILED: harness accepted a wrong expectation" >&2; exit 1 ;;\n'
        '  esac\n'
        'fi\n'
        # SMA-716 — derived from the registry so the fixture cannot drift from the pins.
        + "".join(f"  {site}\n" for site in RELEASE_PARITY_SH_CALL_SITES[5:])
    )
    # SMA-593 — the same shape for ci/workflow-credentials/run.sh. Indented exactly as the real
    # file indents these lines, so the stripped-whole-line rule is exercised on realistic text
    # rather than on a column-0 idealisation the production file never produces.
    wired_workflow_credentials = (
        # The assertion lines (SMA-593 F1; split into capture, status guard and match by SMA-647).
        # Indented in the real script, so they also exercise the stripped-whole-line matching this
        # haystack uses.
        '  subjects_rc=0; subjects_out="$(bash "$0" 2>/dev/null)" || subjects_rc=$?\n'
        '  if [ "$subjects_rc" -ne 0 ]; then\n'
        "  if grep -q '^workflow-credentials: subjects:.*release.yml' "
        "< <(printf '%s\\n' \"$subjects_out\"); then\n"
        '  if [ "$failures" -gt 0 ]; then\n'
        "    printf 'workflow-credentials negative control: %d row(s) failed\\n' \"$failures\" >&2\n"
        '    exit 1\n'
        '  fi\n'
        'case "$1" in\n'
        '    --self-test)        MODE=selftest; shift ;;\n'
        '    --negative-control) MODE=negctl;   shift ;;\n'
        'esac\n'
        'case "$MODE" in\n'
        '  selftest) run_checker --self-test ;;\n'
        '  check)    run_checker "$REPO_ROOT" ;;\n'
        '  negctl)   negative_control ;;\n'
        'esac\n'
    )
    # SMA-603 fix wave — the same shape again for ci/release-plan/run.sh, built by joining the
    # registry itself with the indentation the real file carries. Deriving it from the tuple keeps
    # the fixture from drifting out of sync with the pin it exercises; the deletion battery below
    # is what proves each individual entry is checked.
    wired_release_plan = "".join(
        f"    {site}\n" for site in RELEASE_PLAN_SH_CALL_SITES
    )
    # SMA-539 — the same shape again for ci/ruff/run.sh, built by joining the registry itself
    # with the indentation the real file carries. Deriving it from the tuple keeps the fixture
    # from drifting out of sync with the pin it exercises; the deletion battery below is what
    # proves each individual entry is checked.
    wired_ruff = "".join(
        f"    {site}\n" for site in RUFF_SH_CALL_SITES
    )
    # SMA-502 — the same shape again for ci/next-public/run.sh, built by joining the registry
    # itself with the indentation the real file carries. Deriving it from the tuple keeps the
    # fixture from drifting out of sync with the pin it exercises; the deletion battery below is
    # what proves each individual entry is checked.
    wired_next_public_free = "".join(
        f"    {site}\n" for site in NEXT_PUBLIC_FREE_SH_CALL_SITES
    )
    # SMA-513 PR 2b — the same shape for ci/helm-render/run.sh, derived from the registry.
    wired_helm_render = "".join(
        f"    {site}\n" for site in HELM_RENDER_SH_CALL_SITES
    )
    # SMA-714 — the same shape for ci/moon-diagnosis/run.sh, derived from the registry.
    wired_moon_diagnosis = "".join(
        f"    {site}\n" for site in MOON_DIAGNOSIS_SH_CALL_SITES
    )
    # SMA-637 — the same shape for ci/next-env/run.sh, derived from the registry.
    wired_next_env = "".join(
        f"    {site}\n" for site in NEXT_ENV_SH_CALL_SITES
    )
    # SMA-693 — the same shape for ci/wasm-lockstep/run.sh, derived from the registry.
    wired_wasm_lockstep = "".join(
        f"    {site}\n" for site in WASM_LOCKSTEP_SH_CALL_SITES
    )
    if check_self_invocation(wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: fired on a wired tree: "
            f"{check_self_invocation(wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep)}"
        )
    no_call = wired.replace("  assert_ci_targets || SUITE_RC=1\n", "")
    if not check_self_invocation(no_call, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append("check_self_invocation: missed a deleted run_suite call")
    no_selftest = wired.replace('  python3 "$HERE/ci_targets.py" --self-test || NEG_RC=1\n', "")
    if not check_self_invocation(no_selftest, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append("check_self_invocation: missed a deleted --self-test call")
    silenced = wired.replace("--self-test || NEG_RC=1", "--self-test || true")
    if not check_self_invocation(silenced, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append("check_self_invocation: missed a --self-test whose failure is swallowed")
    # SMA-638. The two call sites above are reachable ONLY if the flag parse and the branch guard
    # survive. Deleting the flag parse leaves NEGATIVE at its initialised 0, so the whole
    # --negative-control branch is skipped, run.sh falls through to run_suite and the gate exits 0
    # having run the real suite twice and proved nothing. CLAUDE.md records that exact bypass as
    # MEASURED for repo:release-parity, which closed it by pinning its own flag parse.
    no_flag_parse = wired.replace(
        '[ "${1-}" = "--negative-control" ] && NEGATIVE=1\n', ""
    )
    if not check_self_invocation(no_flag_parse, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append("check_self_invocation: missed a deleted --negative-control flag parse")
    no_negative_guard = wired.replace('if [ "$NEGATIVE" = 1 ]; then\n', "")
    if not check_self_invocation(no_negative_guard, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append("check_self_invocation: missed a deleted NEGATIVE branch guard")
    # SMA-553 D10 + review finding 1, generalised (SMA-530). These three named fixtures used
    # to be spelled out for input-liveness only: the deleted REAL RUN (a strict PREFIX of the
    # --self-test line, so a substring test would report the script fully wired while the gate
    # no longer ran at all), the deleted --self-test, and the deleted `set -euo pipefail`
    # (Moon's script: blocks have no errexit, so deleting it leaves both invocations' TEXT
    # untouched while a failing self-test is silently swallowed — SMA-526). Driving the loop
    # from the registry keeps all three properties asserted for EVERY gate, including ones
    # added later, and covers the same prefix hazard in release-parity*, where the real-run
    # line is likewise a strict prefix of the control line.
    for _task, _lines in sorted(SELF_SCHEDULED_GATES.items()):
        for _line in _lines:
            if not check_self_invocation(
                wired, wired_scripts(**{_task: broken_script(_task, _line)}), wired_actionlint,
                wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
            ):
                failures.append(
                    f"check_self_invocation: missed {_line!r} deleted from repo:{_task}'s script"
                )
    if not check_self_invocation(
        wired, wired_scripts(**{"input-liveness": ""}), wired_actionlint, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep
    ):
        failures.append("check_self_invocation: missed an absent input-liveness script entirely")
    # SMA-576, generalised. A registered gate whose script is missing from the payload
    # ALTOGETHER — not merely short a line — must red just as loudly: that is what a gate
    # silently dropped from moon.yml looks like from here. Driven from the registry for the
    # same reason the line-deletion loop above is: the input-liveness-only spelling this
    # replaces went vacuous the moment a second gate was registered.
    for _task in sorted(SELF_SCHEDULED_GATES):
        if not check_self_invocation(
            wired, {k: v for k, v in wired_scripts().items() if k != _task}, wired_actionlint,
            wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
        ):
            failures.append(
                f"check_self_invocation: missed an absent repo:{_task} script entirely"
            )
    # The two texts are checked SEPARATELY: a call site in the wrong file must not satisfy the
    # other's requirement, which a concatenated haystack would allow.
    if not check_self_invocation(
        wired_script, wired_scripts(**{"input-liveness": wired}), wired_actionlint,
        wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append("check_self_invocation: accepted the two texts swapped")
    # ...and the reverse direction, which the swap fixture above does not reach: script text must
    # not satisfy a run.sh requirement either.
    if not check_self_invocation(
        no_call, wired_scripts(**{"input-liveness": wired + wired_script}), wired_actionlint,
        wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append("check_self_invocation: a run.sh call site was satisfied by script text")
    # The "fired on a wired tree" positive control above already covers all four haystacks
    # simultaneously wired, including wired_actionlint — a second, argument-identical repeat here
    # would only ever fire alongside that one and add no coverage (SMA-542 review, smaller
    # correction 2).
    no_actionlint_call = wired_actionlint.replace("\nrun_self_tests\n", "\n")
    if not check_self_invocation(wired, scripts, no_actionlint_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append("check_self_invocation: missed a deleted run_self_tests call")
    no_battery = wired_actionlint.replace("selftest_mutation_battery\n", "")
    if not check_self_invocation(wired, scripts, no_battery, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append("check_self_invocation: missed a deleted mutation-battery call")
    # SMA-542 fix-wave I1 — the reviewer deleted this exact block from run.sh and measured: full
    # gate rc 0, this gate PASS, with check 8's T floor/swallowed/continue-on-error verdicts
    # asserting nothing until the third ACTIONLINT_SH_CALL_SITES entry closed it.
    no_floor_call = wired_actionlint.replace(
        "done < <(ci_target_floor_verdict .github/workflows/ci.yml)\n", ""
    )
    if not check_self_invocation(wired, scripts, no_floor_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: missed a deleted check-8 production call site (fix-wave I1)"
        )
    # CodeRabbit round 4, finding C1 — the SAME defect as fix-wave I1 above, reopened one round
    # later against check 8b: deleting its production call site left the real run.sh at rc 0 and
    # this gate PASSing, because invocation_allowlist_self_test still calls the FUNCTION. Only the
    # production `done < <(...)` line proves it is also applied to the real ci.yml.
    no_check8b_call = wired_actionlint.replace(
        'done < <(all_invocation_verdicts .github/workflows/ci.yml "$REPORTED_LINENOS")\n', ""
    )
    if not check_self_invocation(wired, scripts, no_check8b_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: missed a deleted check-8b production call site "
            "(CodeRabbit round 4, finding C1)"
        )
    # SMA-542 residual closure (PR 150 follow-up) — the SAME defect one level further out, against
    # check 8c: deleting ITS production call site must be caught too, or check 8c would be the sole
    # judge of its own wiring, exactly the problem it exists to close for RUN_SH_CALL_SITES.
    no_check8c_call = wired_actionlint.replace(
        "done < <(affected_graph_wiring_verdict ci/affected-graph/run.sh)\n", ""
    )
    if not check_self_invocation(wired, scripts, no_check8c_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: missed a deleted check-8c production call site "
            "(SMA-542 residual closure)"
        )
    # The SAME defect one level further out again, against check 8d (SMA-542 residual closure, PR
    # 150 follow-up — closes README L12): deleting ITS production call site must be caught too, or
    # check 8d would be the sole judge of its own wiring.
    no_check8d_call = wired_actionlint.replace(
        "done < <(block_execution_verdict .github/workflows/ci.yml)\n", ""
    )
    if not check_self_invocation(wired, scripts, no_check8d_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: missed a deleted check-8d production call site "
            "(SMA-542 residual closure, README L12)"
        )
    # SMA-579 — check 10's four call sites, one row each so a mutant that widens any single
    # match back to "matches anywhere" is caught regardless of which entry it is tested against.
    no_rg_production_call = wired_actionlint.replace(
        'release_guard_py .github/workflows/release.yml > "$RG_OUT"\n', ""
    )
    if not check_self_invocation(wired, scripts, no_rg_production_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: missed a deleted check-10 production call site"
        )
    no_rg_rc_check = wired_actionlint.replace('if [ "$rg_rc" -eq 2 ]; then\n', "")
    if not check_self_invocation(wired, scripts, no_rg_rc_check, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: missed a deleted check-10 fail-closed exit-2 routing "
            "(the done < <(...) swallow class, run.sh:2050)"
        )
    no_rg_arity_call = wired_actionlint.replace(
        '  [ "$n" -ge 170 ] || infra "check 10: release_guard.py reports $n fixtures, '
        'expected at least 170"\n',
        "",
    )
    if not check_self_invocation(wired, scripts, no_rg_arity_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append("check_self_invocation: missed a deleted check-10 fixture arity floor")
    no_rg_selftest_call = wired_actionlint.replace(
        '  release_guard_py --self-test || { fail "check 10: release_guard.py --self-test '
        "reported a broken\n",
        "",
    )
    if not check_self_invocation(wired, scripts, no_rg_selftest_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: missed a deleted check-10 --self-test invocation"
        )
    # CodeRabbit (PR 150) — the column-0 requirement itself. Before this fix, `check_self_invocation`
    # matched actionlint call sites by STRIPPED line (both sides), so a required line was satisfied
    # by that exact text appearing anywhere, including indented inside an `if false; then … fi`
    # block or a heredoc — neither of which ever executes. Wrapping a call in a conditional
    # conventionally INDENTS it, so an indented copy of each of the six required lines must now be
    # reported missing — one row per line, so a mutant that widened the column-0 check back to
    # "matches anywhere" is caught regardless of which entry it is tested against. The "fired on a
    # wired tree" assertion above already proves the real, column-0 tree keeps passing under this
    # tighter rule.
    indented_run_self_tests = wired_actionlint.replace("run_self_tests\n", "  run_self_tests\n", 1)
    if not check_self_invocation(wired, scripts, indented_run_self_tests, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: an INDENTED run_self_tests call satisfied the column-0 pin"
        )
    indented_battery = wired_actionlint.replace(
        "selftest_mutation_battery\n", "  selftest_mutation_battery\n"
    )
    if not check_self_invocation(wired, scripts, indented_battery, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: an INDENTED selftest_mutation_battery call satisfied the "
            "column-0 pin"
        )
    indented_floor_call = wired_actionlint.replace(
        "done < <(ci_target_floor_verdict .github/workflows/ci.yml)\n",
        "  done < <(ci_target_floor_verdict .github/workflows/ci.yml)\n",
    )
    if not check_self_invocation(wired, scripts, indented_floor_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: an INDENTED check-8 call site satisfied the column-0 pin"
        )
    indented_check8b_call = wired_actionlint.replace(
        'done < <(all_invocation_verdicts .github/workflows/ci.yml "$REPORTED_LINENOS")\n',
        '  done < <(all_invocation_verdicts .github/workflows/ci.yml "$REPORTED_LINENOS")\n',
    )
    if not check_self_invocation(wired, scripts, indented_check8b_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: an INDENTED check-8b call site satisfied the column-0 pin"
        )
    indented_check8c_call = wired_actionlint.replace(
        "done < <(affected_graph_wiring_verdict ci/affected-graph/run.sh)\n",
        "  done < <(affected_graph_wiring_verdict ci/affected-graph/run.sh)\n",
    )
    if not check_self_invocation(wired, scripts, indented_check8c_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: an INDENTED check-8c call site satisfied the column-0 pin"
        )
    indented_check8d_call = wired_actionlint.replace(
        "done < <(block_execution_verdict .github/workflows/ci.yml)\n",
        "  done < <(block_execution_verdict .github/workflows/ci.yml)\n",
    )
    if not check_self_invocation(wired, scripts, indented_check8d_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: an INDENTED check-8d call site satisfied the column-0 pin"
        )
    # SMA-579 — the same column-0 strictness, for check 10's two top-level entries.
    indented_rg_production_call = wired_actionlint.replace(
        'release_guard_py .github/workflows/release.yml > "$RG_OUT"\n',
        '  release_guard_py .github/workflows/release.yml > "$RG_OUT"\n',
    )
    if not check_self_invocation(wired, scripts, indented_rg_production_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: an INDENTED check-10 production call site satisfied the "
            "column-0 pin"
        )
    indented_rg_rc_check = wired_actionlint.replace(
        'if [ "$rg_rc" -eq 2 ]; then\n', '  if [ "$rg_rc" -eq 2 ]; then\n'
    )
    if not check_self_invocation(wired, scripts, indented_rg_rc_check, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: an INDENTED check-10 exit-2 routing satisfied the column-0 pin"
        )
    # SMA-647 — check 13's seven column-0 lines, each deleted in turn (the deletion case), and its
    # production call INDENTED (the indentation case), mirroring the check-8d pair above. Derived
    # from the registry by the one token the seven share, with the count asserted, so an entry
    # dropped from ACTIONLINT_SH_CALL_SITES reds here as well.
    _ee_sites = [site for site in ACTIONLINT_SH_CALL_SITES if '"$EE_LIST"' in site]
    if len(_ee_sites) != 7:
        failures.append(
            f"check_self_invocation: expected 7 check-13 entries in ACTIONLINT_SH_CALL_SITES, "
            f"found {len(_ee_sites)}"
        )
    for _ee_site in _ee_sites:
        _ee_broken = wired_actionlint.replace(f"{_ee_site}\n", "")
        if _ee_broken == wired_actionlint:
            failures.append(
                f"check_self_invocation: wired_actionlint lacks the check-13 line {_ee_site!r}"
            )
        elif not check_self_invocation(wired, scripts, _ee_broken, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
            failures.append(
                f"check_self_invocation: missed a deleted check-13 line {_ee_site!r}"
            )
    indented_check13_call = wired_actionlint.replace(
        'done < <(early_exit_reader_verdict "$EE_LIST")\n',
        '  done < <(early_exit_reader_verdict "$EE_LIST")\n',
    )
    if not check_self_invocation(wired, scripts, indented_check13_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: an INDENTED check-13 call site satisfied the column-0 pin"
        )
    # SMA-1018 — the pinned lines of checks 8f and 8g, each deleted and each INDENTED in turn.
    if len(WORKFLOW_STEP_CALL_SITES) != 10 or not set(WORKFLOW_STEP_CALL_SITES) <= set(ACTIONLINT_SH_CALL_SITES):
        failures.append("check_self_invocation: ACTIONLINT_SH_CALL_SITES must hold 10 check-8f/8g entries")
    for _ws_site in WORKFLOW_STEP_CALL_SITES:
        for _ws_how, _ws_new in (("deleted", ""), ("INDENTED", f"  {_ws_site}\n")):
            _ws_broken = wired_actionlint.replace(f"{_ws_site}\n", _ws_new)
            _ws_rows = check_self_invocation(wired, scripts, _ws_broken, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep)
            if not any(_ws_site in row for row in _ws_rows):
                failures.append(f"check_self_invocation: missed a {_ws_how} check-8f/8g line {_ws_site!r}")
    # SMA-612 — the pipe-capacity preflight's seven pinned lines, each deleted in turn, and its
    # column-0 call line INDENTED. Same shape as the check-13 rows above. The count assertions
    # make a line dropped from either registry red here as well.
    if len(PIPE_CAPACITY_CALL_SITES) != 1 or len(PIPE_CAPACITY_INDENTED_CALL_SITES) != 6:
        failures.append(
            "check_self_invocation: expected 1 column-0 and 6 indented SMA-612 pipe-capacity "
            f"entries, found {len(PIPE_CAPACITY_CALL_SITES)} and "
            f"{len(PIPE_CAPACITY_INDENTED_CALL_SITES)}"
        )
    for _pc_line in (
        *(f"{site}\n" for site in PIPE_CAPACITY_CALL_SITES),
        *(f"  {site}\n" for site in PIPE_CAPACITY_INDENTED_CALL_SITES),
    ):
        _pc_broken = wired_actionlint.replace(_pc_line, "")
        if _pc_broken == wired_actionlint:
            failures.append(
                f"check_self_invocation: wired_actionlint lacks the SMA-612 line {_pc_line!r}"
            )
        elif not check_self_invocation(wired, scripts, _pc_broken, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
            failures.append(
                f"check_self_invocation: missed a deleted SMA-612 line {_pc_line!r}"
            )
    for _pc_site in PIPE_CAPACITY_CALL_SITES:
        indented_pc_call = wired_actionlint.replace(f"{_pc_site}\n", f"  {_pc_site}\n")
        if not check_self_invocation(wired, scripts, indented_pc_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
            failures.append(
                "check_self_invocation: an INDENTED SMA-612 preflight call satisfied the "
                "column-0 pin"
            )
    # Contamination cases, THREE of them (SMA-542 review finding I1, plus a round-2 addition). The
    # obvious "swap the two texts wholesale" version tried first passed unconditionally, because it
    # only proves the required site is ABSENT from the wrong haystack — never exercising whether
    # the haystacks are actually checked separately. An 8-mutant battery against
    # check_self_invocation found three survivors of that version: actionlint sites satisfied by
    # run_sh_text, run.sh sites satisfied by actionlint_sh_text, and actionlint sites satisfied by
    # task-script text. Each case below concatenates the WRONG haystack's fully-wired text onto the
    # ALREADY-BROKEN text under test: if the two are ever read as one, the missing site would be
    # masked by the appended text and this would wrongly pass. Round 1 landed only the first two —
    # the task-script pairing is a DISTINCT haystack combination neither of them exercises, so a
    # check that concatenated task-script and actionlint text would have survived undetected.
    if not check_self_invocation(
        wired + wired_actionlint, scripts, no_actionlint_call, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep
    ):
        failures.append("check_self_invocation: an actionlint site was satisfied by run.sh text")
    if not check_self_invocation(no_call, scripts, wired_actionlint + wired, wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append("check_self_invocation: a run.sh site was satisfied by actionlint text")
    if not check_self_invocation(
        wired, wired_scripts(**{"input-liveness": wired_script + wired_actionlint}),
        no_actionlint_call, wired_release_parity, wired_workflow_credentials, wired_release_plan,
        wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: an actionlint site was satisfied by task-script text"
        )
    # The docstring's "REQUIRED positional parameter" claim (SMA-542, extended SMA-530) is
    # otherwise unenforced: every caller above already passes both explicitly, so a future
    # `actionlint_sh_text=""` or `release_parity_sh_text=""` default would make all of them pass
    # vacuously — the exact class of hole these parameters exist to close — while every
    # call-site-shaped assertion above stayed green. Only introspecting the signature itself
    # catches that regression (SMA-542 review, smaller correction 3; looped over both parameter
    # names so the SMA-530 addition gets the same guarantee, not just the pre-existing one).
    for _param_name in (
        "actionlint_sh_text", "release_parity_sh_text", "workflow_credentials_sh_text",
        "release_plan_sh_text", "ruff_sh_text", "next_public_free_sh_text",
        "helm_render_sh_text", "moon_diagnosis_sh_text", "next_env_sh_text",
        "wasm_lockstep_sh_text",
    ):
        _default = inspect.signature(check_self_invocation).parameters[_param_name].default
        if _default is not inspect.Parameter.empty:
            failures.append(
                f"check_self_invocation: {_param_name} must stay a REQUIRED parameter"
            )
    # The task-script haystack strips BOTH sides (:673) — unlike the actionlint haystack's
    # column-0 rule — because Moon task scripts are indented inside YAML. Assert that
    # tolerance directly: a wired-but-indented script must NOT be reported missing.
    indented_task_script = "".join(
        f"  {line}\n" for line in SELF_SCHEDULED_GATES["input-liveness"]
    )
    if check_self_invocation(
        wired, wired_scripts(**{"input-liveness": indented_task_script}), wired_actionlint,
        wired_release_parity, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append("check_self_invocation: an indented but fully wired script was reported missing")

    # SMA-530 — one row per pinned line, so a mutant that widened the match back to
    # "matches anywhere" is caught regardless of which entry it is tested against.
    for _site in RELEASE_PARITY_SH_CALL_SITES:
        _broken = "".join(
            line for line in wired_release_parity.splitlines(keepends=True)
            if line.strip() != _site
        )
        if not check_self_invocation(wired, scripts, wired_actionlint, _broken, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
            failures.append(
                f"check_self_invocation: missed {_site!r} deleted from ci/release-parity/run.sh"
            )
    # Contamination: a release-parity site must not be satisfiable from another haystack.
    if not check_self_invocation(
        wired + wired_release_parity, scripts, wired_actionlint,
        "".join(line for line in wired_release_parity.splitlines(keepends=True)
                if line.strip() != RELEASE_PARITY_SH_CALL_SITES[0]), wired_workflow_credentials, wired_release_plan,
        wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep
    ):
        failures.append(
            "check_self_invocation: a release-parity site was satisfied by run.sh text"
        )
    # The release-parity haystack is whole-LINE, not substring, matched, and this fixture proves
    # that is load-bearing, not decorative: commenting out a pinned line
    # (`# if [ "$NEGATIVE" = 1 ]; then`) changes its stripped text and must be reported missing,
    # but a widened match (`site not in text` as a plain substring over the whole file) would
    # accept a line that never executes. This is the opposite direction from the
    # indentation-tolerance property already exercised by every fixture above (an indented copy of
    # a case arm must still be ACCEPTED, by design) — a commented-out copy must NOT be, and only a
    # whole-line comparison tells the two apart.
    commented_out = wired_release_parity.replace(
        'if [ "$NEGATIVE" = 1 ]; then\n', '# if [ "$NEGATIVE" = 1 ]; then\n'
    )
    if not check_self_invocation(wired, scripts, wired_actionlint, commented_out, wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep):
        failures.append(
            "check_self_invocation: a COMMENTED-OUT release-parity line satisfied the pin "
            "(widened to substring matching)"
        )

    # SMA-593 — the release-parity battery above, repeated for the workflow-credentials haystack.
    # One row per pinned line, so a mutant that widened the match back to "matches anywhere" is
    # caught regardless of which entry it is tested against.
    for _wc_site in WORKFLOW_CREDENTIALS_SH_CALL_SITES:
        _wc_broken = "".join(
            line for line in wired_workflow_credentials.splitlines(keepends=True)
            if line.strip() != _wc_site
        )
        if not check_self_invocation(
            wired, scripts, wired_actionlint, wired_release_parity, _wc_broken, wired_release_plan,
            wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
        ):
            failures.append(
                f"check_self_invocation: missed {_wc_site!r} deleted from "
                "ci/workflow-credentials/run.sh"
            )
    # Contamination, both directions: a workflow-credentials site must not be satisfiable from
    # another haystack, and a release-parity site must not be satisfiable from this one. The
    # second direction is what a naive "append the wired text to the broken text" pairing misses
    # if the two newest haystacks were ever read as one.
    if not check_self_invocation(
        wired + wired_workflow_credentials, scripts, wired_actionlint, wired_release_parity,
        "".join(line for line in wired_workflow_credentials.splitlines(keepends=True)
                if line.strip() != WORKFLOW_CREDENTIALS_SH_CALL_SITES[0]), wired_release_plan,
        wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a workflow-credentials site was satisfied by run.sh text"
        )
    if not check_self_invocation(
        wired, scripts, wired_actionlint,
        "".join(line for line in wired_release_parity.splitlines(keepends=True)
                if line.strip() != RELEASE_PARITY_SH_CALL_SITES[0]),
        wired_workflow_credentials + wired_release_parity, wired_release_plan,
        wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a release-parity site was satisfied by "
            "workflow-credentials text"
        )
    # Whole-LINE, not substring: a commented-out copy of a pinned line must report missing.
    _wc_commented = wired_workflow_credentials.replace(
        '  negctl)   negative_control ;;\n', '  # negctl)   negative_control ;;\n'
    )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity, _wc_commented, wired_release_plan,
        wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a COMMENTED-OUT workflow-credentials line satisfied the pin "
            "(widened to substring matching)"
        )

    # SMA-603 fix wave — the workflow-credentials battery above, repeated for the release-plan
    # haystack. One row per pinned line, so a mutant that widened the match back to "matches
    # anywhere" is caught regardless of which entry it is tested against.
    for _rp_site in RELEASE_PLAN_SH_CALL_SITES:
        _rp_broken = "".join(
            line for line in wired_release_plan.splitlines(keepends=True)
            if line.strip() != _rp_site
        )
        if not check_self_invocation(
            wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
            _rp_broken, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
        ):
            failures.append(
                f"check_self_invocation: missed {_rp_site!r} deleted from ci/release-plan/run.sh"
            )
    # Contamination, both directions, exactly as the workflow-credentials pair does it: a
    # release-plan site must not be satisfiable from another haystack, and a workflow-credentials
    # site must not be satisfiable from this one.
    if not check_self_invocation(
        wired + wired_release_plan, scripts, wired_actionlint, wired_release_parity,
        wired_workflow_credentials,
        "".join(line for line in wired_release_plan.splitlines(keepends=True)
                if line.strip() != RELEASE_PLAN_SH_CALL_SITES[0]),
        wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a release-plan site was satisfied by run.sh text"
        )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity,
        "".join(line for line in wired_workflow_credentials.splitlines(keepends=True)
                if line.strip() != WORKFLOW_CREDENTIALS_SH_CALL_SITES[0]),
        wired_release_plan + wired_workflow_credentials,
        wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a workflow-credentials site was satisfied by release-plan text"
        )
    # Whole-LINE, not substring: a commented-out copy of a pinned line must report missing.
    _rp_commented = wired_release_plan.replace(
        "    output)   github_output ;;\n", "    # output)   github_output ;;\n"
    )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
        _rp_commented, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a COMMENTED-OUT release-plan line satisfied the pin "
            "(widened to substring matching)"
        )
    # The C1 pin, stated as its own row because it is the one entry whose VALUE — not merely its
    # presence — carries the fix. Putting `require_uv` back on the `output)` arm is the SMA-603 C1
    # defect verbatim, and a whole-line comparison is what makes that edit report missing.
    _rp_c1_rearmed = wired_release_plan.replace(
        "    output)   github_output ;;\n", "    output)   require_uv; github_output ;;\n"
    )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
        _rp_c1_rearmed, wired_ruff, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: re-arming the C1 trap (require_uv on the --github-output "
            "arm) did not report the pinned line missing"
        )

    # SMA-539 — the release-plan battery above, repeated for the ruff haystack. One row per
    # pinned line, so a mutant that widened the match back to "matches anywhere" is caught
    # regardless of which entry it is tested against.
    for _ruff_site in RUFF_SH_CALL_SITES:
        _ruff_broken = "".join(
            line for line in wired_ruff.splitlines(keepends=True)
            if line.strip() != _ruff_site
        )
        if not check_self_invocation(
            wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
            wired_release_plan, _ruff_broken, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
        ):
            failures.append(
                f"check_self_invocation: missed {_ruff_site!r} deleted from ci/ruff/run.sh"
            )
    # Contamination: a ruff site must not be satisfiable from another haystack.
    if not check_self_invocation(
        wired + wired_ruff, scripts, wired_actionlint, wired_release_parity,
        wired_workflow_credentials, wired_release_plan,
        "".join(line for line in wired_ruff.splitlines(keepends=True)
                if line.strip() != RUFF_SH_CALL_SITES[0]), wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a ruff site was satisfied by run.sh text"
        )
    # Whole-LINE, not substring: a commented-out copy of a pinned line must report missing.
    _ruff_commented = wired_ruff.replace(
        "negctl)   negative_control ;;\n", "# negctl)   negative_control ;;\n"
    )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
        wired_release_plan, _ruff_commented, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a COMMENTED-OUT ruff line satisfied the pin "
            "(widened to substring matching)"
        )
    # The C1-shaped pin, stated as its own row because it is the one entry whose VALUE — not
    # merely its presence — carries the fix, mirroring RELEASE_PLAN_SH_CALL_SITES' own
    # `_rp_c1_rearmed` row. This reproduces the review-caught bypass verbatim: neutering the
    # guard's comparison to something always-false leaves every OTHER pinned line — the
    # diagnostic printf included — byte-identical, so negative_control() would unconditionally
    # report "passed" while this whole-line comparison is what makes the rewritten `if` report
    # missing.
    _ruff_guard_neutered = wired_ruff.replace(
        'if [ "$negctl_rc" != 1 ]; then\n', 'if [ "$negctl_rc" != "$negctl_rc" ]; then\n'
    )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
        wired_release_plan, _ruff_guard_neutered, wired_next_public_free, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a NEUTERED comparison (always-false guard) satisfied the pin"
        )

    # SMA-502 — the ruff battery above, repeated for the next-public-free haystack.
    for _npf_site in NEXT_PUBLIC_FREE_SH_CALL_SITES:
        _npf_broken = "".join(
            line for line in wired_next_public_free.splitlines(keepends=True)
            if line.strip() != _npf_site
        )
        if not check_self_invocation(
            wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
            wired_release_plan, wired_ruff, _npf_broken, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
        ):
            failures.append(
                f"check_self_invocation: missed {_npf_site!r} deleted from ci/next-public/run.sh"
            )
    # Contamination: a next-public-free site must not be satisfiable from another haystack.
    if not check_self_invocation(
        wired + wired_next_public_free, scripts, wired_actionlint, wired_release_parity,
        wired_workflow_credentials, wired_release_plan, wired_ruff,
        "".join(line for line in wired_next_public_free.splitlines(keepends=True)
                if line.strip() != NEXT_PUBLIC_FREE_SH_CALL_SITES[0]), wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a next-public-free site was satisfied by run.sh text"
        )
    # Whole-LINE, not substring: a commented-out copy of a pinned line must report missing.
    _npf_commented = wired_next_public_free.replace(
        "negctl)   negative_control ;;\n", "# negctl)   negative_control ;;\n"
    )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
        wired_release_plan, wired_ruff, _npf_commented, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a COMMENTED-OUT next-public-free line satisfied the pin "
            "(widened to substring matching)"
        )
    # The entry whose VALUE, not merely its presence, carries the fix. Neutering the control's
    # comparison to something always-false leaves every OTHER pinned line — the diagnostic printf
    # included — byte-identical, so negative_control() would report "passed" unconditionally.
    _npf_guard_neutered = wired_next_public_free.replace(
        'if [ "$negctl_rc" != 1 ]; then\n', 'if [ "$negctl_rc" != "$negctl_rc" ]; then\n'
    )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
        wired_release_plan, wired_ruff, _npf_guard_neutered, wired_helm_render, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a NEUTERED comparison (always-false guard) satisfied the pin"
        )

    # SMA-513 PR 2b — the next-public-free battery above, repeated for the helm-render haystack:
    # a deletion row per pinned line, a contamination row, a commented-out row and a
    # disabled-guard row.
    for _hr_site in HELM_RENDER_SH_CALL_SITES:
        _hr_broken = "".join(
            line for line in wired_helm_render.splitlines(keepends=True)
            if line.strip() != _hr_site
        )
        if not check_self_invocation(
            wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
            wired_release_plan, wired_ruff, wired_next_public_free, _hr_broken, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
        ):
            failures.append(
                f"check_self_invocation: missed {_hr_site!r} deleted from ci/helm-render/run.sh"
            )
    # Contamination: a helm-render site must not be satisfiable from another haystack.
    if not check_self_invocation(
        wired + wired_helm_render, scripts, wired_actionlint, wired_release_parity,
        wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free,
        "".join(line for line in wired_helm_render.splitlines(keepends=True)
                if line.strip() != HELM_RENDER_SH_CALL_SITES[0]), wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a helm-render site was satisfied by run.sh text"
        )
    # Whole-LINE, not substring: a commented-out copy of a pinned line must report missing.
    _hr_commented = wired_helm_render.replace(
        'if [ "$NEGATIVE" = 1 ]; then\n', '# if [ "$NEGATIVE" = 1 ]; then\n'
    )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
        wired_release_plan, wired_ruff, wired_next_public_free, _hr_commented, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a COMMENTED-OUT helm-render line satisfied the pin "
            "(widened to substring matching)"
        )
    # The disabled guard. A mutated chart that makes the module exit 0 must be FAILED; neutering
    # that comparison to something always-false leaves every OTHER pinned line byte-identical, so
    # the control would report OK for a fixture the module passed.
    _hr_guard_neutered = wired_helm_render.replace(
        'elif [ "$fx_rc" != 3 ]; then\n', 'elif [ "$fx_rc" != "$fx_rc" ]; then\n'
    )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
        wired_release_plan, wired_ruff, wired_next_public_free, _hr_guard_neutered, wired_moon_diagnosis, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a NEUTERED helm-render comparison (always-false guard) "
            "satisfied the pin"
        )

    # SMA-714 — the helm-render battery above, repeated for the moon-diagnosis haystack: a deletion
    # row per pinned line, a contamination row, a commented-out row and a disabled-guard row.
    for _md_site in MOON_DIAGNOSIS_SH_CALL_SITES:
        _md_broken = "".join(
            line for line in wired_moon_diagnosis.splitlines(keepends=True)
            if line.strip() != _md_site
        )
        if not check_self_invocation(
            wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
            wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, _md_broken, wired_next_env, wired_wasm_lockstep,
        ):
            failures.append(
                f"check_self_invocation: missed {_md_site!r} deleted from ci/moon-diagnosis/run.sh"
            )
    # Contamination: a moon-diagnosis site must not be satisfiable from another haystack.
    if not check_self_invocation(
        wired + wired_moon_diagnosis, scripts, wired_actionlint, wired_release_parity,
        wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free,
        wired_helm_render,
        "".join(line for line in wired_moon_diagnosis.splitlines(keepends=True)
                if line.strip() != MOON_DIAGNOSIS_SH_CALL_SITES[0]), wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a moon-diagnosis site was satisfied by run.sh text"
        )
    # Whole-LINE, not substring: a commented-out copy of a pinned line must report missing.
    _md_commented = wired_moon_diagnosis.replace(
        'if [ "$NEGATIVE" = 1 ]; then\n', '# if [ "$NEGATIVE" = 1 ]; then\n'
    )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
        wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render, _md_commented, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a COMMENTED-OUT moon-diagnosis line satisfied the pin "
            "(widened to substring matching)"
        )
    # The disabled guard. The negative control's exact row-set compare is what makes it prove
    # anything; comparing the got-rows file with ITSELF leaves every other pinned line
    # byte-identical, so the control would pass whatever rows the old query produced.
    _md_guard_neutered = wired_moon_diagnosis.replace(
        'if ! cmp -s "$TMP/ctl.rows" "$TMP/ctl.want"; then\n',
        'if ! cmp -s "$TMP/ctl.rows" "$TMP/ctl.rows"; then\n',
    )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
        wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render,
        _md_guard_neutered, wired_next_env, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a NEUTERED moon-diagnosis comparison (always-false guard) "
            "satisfied the pin"
        )

    # SMA-637 — the moon-diagnosis battery above, repeated for the next-env haystack: a deletion
    # row per pinned line, a contamination row, a commented-out row and a disabled-guard row.
    for _ne_site in NEXT_ENV_SH_CALL_SITES:
        _ne_broken = "".join(
            line for line in wired_next_env.splitlines(keepends=True)
            if line.strip() != _ne_site
        )
        if not check_self_invocation(
            wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
            wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render,
            wired_moon_diagnosis, _ne_broken, wired_wasm_lockstep,
        ):
            failures.append(
                f"check_self_invocation: missed {_ne_site!r} deleted from ci/next-env/run.sh"
            )
    # Contamination: a next-env site must not be satisfiable from another haystack.
    if not check_self_invocation(
        wired + wired_next_env, scripts, wired_actionlint, wired_release_parity,
        wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free,
        wired_helm_render, wired_moon_diagnosis + wired_next_env,
        "".join(line for line in wired_next_env.splitlines(keepends=True)
                if line.strip() != NEXT_ENV_SH_CALL_SITES[0]), wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a next-env site was satisfied by another haystack's text"
        )
    # Whole-LINE, not substring: a commented-out copy of a pinned line must report missing.
    _ne_commented = wired_next_env.replace(
        "negctl) negative_control ;;\n", "# negctl) negative_control ;;\n"
    )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
        wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render,
        wired_moon_diagnosis, _ne_commented, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a COMMENTED-OUT next-env line satisfied the pin "
            "(widened to substring matching)"
        )
    # The disabled guard. N1's rc comparison is what makes the drift row prove anything;
    # comparing rc_drift with ITSELF leaves every other pinned line byte-identical, so the control
    # would pass whatever rc the child gave.
    _ne_guard_neutered = wired_next_env.replace(
        'if [ "$rc_drift" -ne 1 ]; then\n', 'if [ "$rc_drift" -ne "$rc_drift" ]; then\n'
    )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
        wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render,
        wired_moon_diagnosis, _ne_guard_neutered, wired_wasm_lockstep,
    ):
        failures.append(
            "check_self_invocation: a NEUTERED next-env comparison (always-false guard) "
            "satisfied the pin"
        )

    # SMA-693 — the next-env battery above, repeated for the wasm-lockstep haystack: a deletion
    # row per pinned line, a contamination row, a commented-out row and a disabled-guard row.
    for _wl_site in WASM_LOCKSTEP_SH_CALL_SITES:
        _wl_broken = "".join(
            line for line in wired_wasm_lockstep.splitlines(keepends=True)
            if line.strip() != _wl_site
        )
        if not check_self_invocation(
            wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
            wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render,
            wired_moon_diagnosis, wired_next_env, _wl_broken,
        ):
            failures.append(
                f"check_self_invocation: missed {_wl_site!r} deleted from ci/wasm-lockstep/run.sh"
            )
    # Contamination: a wasm-lockstep site must not be satisfiable from another haystack.
    if not check_self_invocation(
        wired + wired_wasm_lockstep, scripts, wired_actionlint, wired_release_parity,
        wired_workflow_credentials, wired_release_plan, wired_ruff, wired_next_public_free,
        wired_helm_render, wired_moon_diagnosis, wired_next_env + wired_wasm_lockstep,
        "".join(line for line in wired_wasm_lockstep.splitlines(keepends=True)
                if line.strip() != WASM_LOCKSTEP_SH_CALL_SITES[0]),
    ):
        failures.append(
            "check_self_invocation: a wasm-lockstep site was satisfied by another haystack's text"
        )
    # Whole-LINE, not substring: a commented-out copy of a pinned line must report missing.
    _wl_commented = wired_wasm_lockstep.replace(
        "negctl)   negative_control ;;\n", "# negctl)   negative_control ;;\n"
    )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
        wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render,
        wired_moon_diagnosis, wired_next_env, _wl_commented,
    ):
        failures.append(
            "check_self_invocation: a COMMENTED-OUT wasm-lockstep line satisfied the pin "
            "(widened to substring matching)"
        )
    # The disabled guard. The control's rc comparison is what makes the real refusal prove the
    # 3 -> 1 mapping; comparing nc_map_rc with ITSELF leaves every other pinned line
    # byte-identical, so the control would pass whatever rc the wrapper gave.
    _wl_guard_neutered = wired_wasm_lockstep.replace(
        'if [ "$nc_map_rc" -ne 1 ]; then\n', 'if [ "$nc_map_rc" -ne "$nc_map_rc" ]; then\n'
    )
    if not check_self_invocation(
        wired, scripts, wired_actionlint, wired_release_parity, wired_workflow_credentials,
        wired_release_plan, wired_ruff, wired_next_public_free, wired_helm_render,
        wired_moon_diagnosis, wired_next_env, _wl_guard_neutered,
    ):
        failures.append(
            "check_self_invocation: a NEUTERED wasm-lockstep comparison (always-false guard) "
            "satisfied the pin"
        )

    # _scripts (SMA-553 D10) — a second pure extractor, so _eligibility's shape is untouched.
    got_scripts = _scripts({"repo": {"input-liveness": {"script": "hi"}}, "ts": {"lint": {}}})
    if got_scripts != {"input-liveness": "hi"}:
        failures.append(f"_scripts: returned {got_scripts!r}")
    if _scripts({"repo": {"a": {"command": "true"}}}) != {"a": ""}:
        failures.append("_scripts: a task with no script must map to an empty string, not raise")
    # Review finding 3 — a non-string `script` must be routed to rc 2 (MoonOutputError), not left
    # to reach check_self_invocation's `.splitlines()` and raise a bare, misclassified AttributeError.
    expect_infra("_scripts[non-string-script]",
                 lambda: _scripts({"repo": {"input-liveness": {"script": ["not", "a", "string"]}}}))

    # SMA-530 — the three registries, driven with fixtures rather than asserted inline, so
    # each row can be shown to fire.
    def pairing(label, scheduled, globs, exempt, want):
        got = check_registry_pairing(scheduled, globs, exempt)
        if got != want:
            failures.append(f"check_registry_pairing[{label}]: got {got}, want {want}")

    pairing("real-registries", None, None, None, ([], [], [], [], []))
    pairing("unpinned", {"g": ()}, {}, {}, (["g"], [], [], [], []))
    pairing("pinned-by-globs", {"g": ()}, {"g": ("**/*",)}, {}, ([], [], [], [], []))
    pairing("pinned-by-exemption", {"g": ()}, {}, {"g": "reason"}, ([], [], [], [], []))
    pairing("empty-reason", {"g": ()}, {}, {"g": "   "}, ([], ["g"], [], [], []))
    pairing("stale-exemption", {}, {}, {"ghost": "outlived its task"}, ([], [], ["ghost"], [], []))
    pairing("exempt-and-pinned", {"g": ()}, {"g": ("**/*",)}, {"g": "r"}, ([], [], [], ["g"], []))
    pairing("orphan-globs", {}, {"ghost": ("**/*",)}, {}, ([], [], [], [], ["ghost"]))

    # SMA-638. The findings list is what makes "collected but not judged" and "judged but not
    # reported" impossible, and EXPECTED_FINDING_KEYS is what stops the list itself being
    # shrunk. cargo_moon_parity.py:2290-2337 records the measurement that a name-based guard is
    # NOT enough: three deletions from its findings list left --self-test green with a real
    # assertion gone. Arity first, so a shrunk list says so plainly, then the exact sequence.
    if not EXPECTED_FINDING_KEYS:
        failures.append("EXPECTED_FINDING_KEYS is empty — the findings floor would assert nothing")
    _fk_findings = collect_findings(
        {"repo": {}}, [], {}, {}, "", [], "", [], dict.fromkeys(_CALL_SITE_SOURCE_KEYS, ""),
    )
    if len(_fk_findings) != len(EXPECTED_FINDING_KEYS):
        failures.append(
            f"collect_findings returned {len(_fk_findings)} entries, expected "
            f"{len(EXPECTED_FINDING_KEYS)} — a check was added or dropped without updating "
            f"EXPECTED_FINDING_KEYS"
        )
    _fk_keys = tuple(key for key, _, _ in _fk_findings)
    if _fk_keys != EXPECTED_FINDING_KEYS:
        failures.append(
            f"collect_findings reported {_fk_keys}, expected {EXPECTED_FINDING_KEYS} — a check "
            f"was dropped, added or reordered in the findings list"
        )

    # SMA-539. check_self_scheduled_coverage: a `repo:*` task whose resolved script runs
    # --self-test/--negative-control must be a SELF_SCHEDULED_GATES key. `coverage_scripts()`
    # is built from the LIVE registry, for the same reason `wired_scripts()` above is: a literal
    # one-key fixture would start passing for the wrong reason the moment a second gate is
    # registered.
    def coverage_scripts(**overrides):
        built = {
            task: "".join(f"{line}\n" for line in lines)
            for task, lines in SELF_SCHEDULED_GATES.items()
        }
        built.update(overrides)
        return built

    def coverage(label, scripts, exempt, want):
        got = check_self_scheduled_coverage(scripts, exempt)
        if got != want:
            failures.append(f"check_self_scheduled_coverage[{label}]: got {got}, want {want}")

    # A fully-wired tree: every task in `scripts` is already a SELF_SCHEDULED_GATES key, so
    # nothing can be reported unregistered no matter what its script mentions.
    coverage("wired-tree", coverage_scripts(), None, ([], [], []))
    # The SMA-539 shape itself: a task outside the registry whose script runs a negative
    # control. Uses a name that is not a real registry key so this fixture cannot be defeated by
    # `ruff-ci` graduating into SELF_SCHEDULED_GATES later.
    coverage(
        "unregistered-negative-control",
        coverage_scripts(**{"mystery-gate": "bash ci/mystery/run.sh --negative-control\n"}),
        None,
        (["mystery-gate"], [], []),
    )
    # ...and the --self-test spelling alone must qualify it too — the check reads either flag.
    coverage(
        "unregistered-self-test",
        coverage_scripts(**{"mystery-gate": "python3 ci/mystery/check.py --self-test\n"}),
        None,
        (["mystery-gate"], [], []),
    )
    # A qualifying task that IS exempted must not be reported unregistered.
    coverage(
        "exempted",
        coverage_scripts(**{"mystery-gate": "bash ci/mystery/run.sh --negative-control\n"}),
        {"mystery-gate": "reason"},
        ([], [], []),
    )
    # An exemption with a blank reason is itself an assertion failure, mirroring T_EXEMPT.
    coverage(
        "empty-reason",
        coverage_scripts(**{"mystery-gate": "bash ci/mystery/run.sh --negative-control\n"}),
        {"mystery-gate": "   "},
        ([], ["mystery-gate"], []),
    )
    # An exemption naming a task whose script no longer mentions either flag has outlived what
    # it exempted, and must be reported stale rather than silently doing nothing forever.
    coverage(
        "stale-exemption",
        coverage_scripts(**{"mystery-gate": "bash ci/mystery/run.sh\n"}),
        {"mystery-gate": "reason"},
        ([], [], ["mystery-gate"]),
    )
    # ...and a task absent from `scripts` altogether is the same staleness, not a KeyError.
    coverage("stale-exemption-absent-task", coverage_scripts(), {"ghost": "reason"}, ([], [], ["ghost"]))
    # `exempt` OMITTED entirely must still resolve to the LIVE SELF_SCHEDULED_COVERAGE_EXEMPT, the
    # same "default must reach the real table, not a stub" property check_gate_inputs' own
    # signature-default row asserts below — called positionally, the way main() calls it.
    if check_self_scheduled_coverage(
        coverage_scripts(**{"mystery-gate": "bash ci/mystery/run.sh --negative-control\n"})
    ) != (["mystery-gate"], [], []):
        failures.append(
            "check_self_scheduled_coverage: omitting `exempt` did not resolve to the live "
            "SELF_SCHEDULED_COVERAGE_EXEMPT"
        )

    # SMA-512, fix wave. check_tailwind_guard_invocations: every ts/apps/* app with a
    # package.json must invoke the tailwind-source guard for its own directory, in its Moon
    # project's RESOLVED `test` script (self-test, negative control, and the real `--app <dir>`
    # run naming THAT app) — or the parameterization Task 1 added is unguarded, and a new app
    # could never call the script at all with nothing noticing.
    def tw_tasks(**scripts_by_app):
        """{'<app>-ts': {'test': {'script': text}}} — a raw_tasks fixture, one project per app,
        matching moon's real `{project_id: {task_name: task}}` shape closely enough for this
        PURE function."""
        return {
            f"{app}-ts": {"test": {"script": script}} for app, script in scripts_by_app.items()
        }

    def expect_tailwind(label, apps, raw_tasks_fixture, registry, want):
        got = check_tailwind_guard_invocations(apps, raw_tasks_fixture, registry)
        if got != want:
            failures.append(f"check_tailwind_guard_invocations[{label}]: got {got}, want {want}")

    # SMA-512 PR 3. These rows pass an EXPLICIT literal registry, never the live
    # TAILWIND_GUARD_INVOCATIONS. They used to pass the live one while pinning `apps` to a
    # synthetic single-app list, which was fine while the repo had one app and broke the moment it
    # had two: registering `gateway-console` made the live registry name an app absent from every
    # row's `apps`, so four rows started reporting it under `stale` and the "unregistered" row
    # stopped reporting it at all — five failures that say nothing about the function under test.
    # This is the SAME defect the `wired()` helper below already records for check_gate_inputs
    # ("fine while the table had one entry and silently vacuous the moment it had two"), so the
    # fix is the same: a row asserts the FUNCTION's behaviour against a fixture it fully controls.
    # The live registry is asserted in production instead, at the real call site in main(), and
    # the row directly below pins the `registry=None` default to it so this parameter cannot
    # quietly point production at a stub (the SMA-576 reasoning check_gate_inputs documents).
    _tw_reg = {"iam-console"}
    _tw_ok = "\n".join(f"      {line}" for line in _expected_tailwind_lines("iam-console"))
    expect_tailwind(
        "compliant", ["iam-console"], tw_tasks(**{"iam-console": _tw_ok}),
        _tw_reg, ([], [], [], []),
    )
    # The `registry=None` DEFAULT must still resolve to the live registry, which no row above can
    # show now that they all pass an explicit one. Driven with the live registry's own membership
    # as `apps`, so it stays correct as apps are added: a default that resolved to anything else
    # (a stub, an empty set) would report every live entry as unregistered or stale here.
    if check_tailwind_guard_invocations(
        sorted(TAILWIND_GUARD_INVOCATIONS),
        tw_tasks(**{
            app: "\n".join(f"      {line}" for line in _expected_tailwind_lines(app))
            for app in TAILWIND_GUARD_INVOCATIONS
        }),
    ) != ([], [], [], []):
        failures.append(
            "check_tailwind_guard_invocations: omitting `registry` did not resolve to the live "
            "TAILWIND_GUARD_INVOCATIONS"
        )
    expect_tailwind(
        "a dropped real run reds",
        ["iam-console"],
        tw_tasks(**{
            "iam-console": "      node ../../../ci/tailwind-source/run.mjs --self-test\n"
        }),
        _tw_reg,
        (
            [],
            [
                "iam-console: node ../../../ci/tailwind-source/run.mjs --app ts/apps/iam-console",
                "iam-console: node ../../../ci/tailwind-source/run.mjs --negative-control",
            ],
            [],
            [],
        ),
    )
    expect_tailwind(
        "an unregistered app reds",
        ["iam-console", "gateway-console"],
        tw_tasks(**{"iam-console": _tw_ok, "gateway-console": "script: |\n"}),
        _tw_reg,
        (["gateway-console"], [], [], []),
    )
    expect_tailwind(
        "a stale registry entry reds", [], tw_tasks(), _tw_reg,
        ([], [], ["iam-console"], []),
    )
    # Finding A. A registered app's resolved script carries ANOTHER app's `--app` line — the
    # exact shape of the original defect, where a hand-copied per-app entry could read
    # `--app ts/apps/iam-console` under the `gateway-console` key and MEASURE AS PASSING. The
    # expected lines are now DERIVED from the registry key rather than stored, so this reds: no
    # text typed anywhere in the registry can make `gateway-console`'s expected `--app` line be
    # anything other than `--app ts/apps/gateway-console`.
    _wrong_app_script = "\n".join((
        "      node ../../../ci/tailwind-source/run.mjs --self-test",
        "      node ../../../ci/tailwind-source/run.mjs --negative-control",
        "      node ../../../ci/tailwind-source/run.mjs --app ts/apps/iam-console",
    ))
    expect_tailwind(
        "a script naming another app's --app directory reds",
        ["gateway-console"],
        tw_tasks(**{"gateway-console": _wrong_app_script}),
        {"gateway-console"},
        (
            [],
            [
                "gateway-console: node ../../../ci/tailwind-source/run.mjs "
                "--app ts/apps/gateway-console"
            ],
            [],
            [],
        ),
    )
    # Finding B. The three lines exist verbatim, but parked in a task OTHER than `test` (or one
    # that never runs) — the OLD raw-moon.yml-text match found them anywhere in the file; the
    # resolved `test` script must not.
    expect_tailwind(
        "lines present only in a task other than test do not satisfy the pin",
        ["iam-console"],
        {"iam-console-ts": {"never-run": {"script": _tw_ok}, "test": {"script": ""}}},
        _tw_reg,
        (
            [],
            sorted(f"iam-console: {line}" for line in _expected_tailwind_lines("iam-console")),
            [],
            [],
        ),
    )
    # Finding B's sub-case, and finding C. An app with a package.json but no resolvable
    # `<dir>-ts` Moon project — no moon.yml at all, or one whose project has no `test` task — is
    # REPORTED under `no_project` rather than silently dropped, whether or not it is registered.
    expect_tailwind(
        "an app with no matching Moon project is reported, not skipped",
        ["mystery-app"], {}, {"mystery-app"}, ([], [], [], ["mystery-app"]),
    )
    expect_tailwind(
        "a Moon project with no test task is reported the same way",
        ["mystery-app"], {"mystery-app-ts": {"build": {"script": "echo hi"}}}, {"mystery-app"},
        ([], [], [], ["mystery-app"]),
    )
    expect_tailwind(
        "no_project fires even when the app is also unregistered",
        ["mystery-app"], {}, set(), (["mystery-app"], [], [], ["mystery-app"]),
    )

    # SMA-553 D13, mirrored here so repo:input-liveness is not the sole judge of its own inputs.
    # The wired row carries the implicit .moon glob moon injects into every task, which must be
    # tolerated rather than counted as drift.
    #
    # EVERY fixture below is built by `wired()`, which supplies a correctly-wired entry for each
    # gate in SELF_TASK_EXPECTED_GLOBS and then replaces only the one under test (SMA-576). The
    # rows used to hardcode a single-task payload, which was fine while the table had one entry
    # and silently vacuous the moment it had two: check_gate_inputs reports every REGISTERED gate
    # missing from the payload, so the "wired" row would have fired on the absent second gate
    # rather than on what it was testing, and each negative row would have passed for that same
    # wrong reason. Deriving the payload from the table also means it cannot go stale.
    injected = ".moon/{extensions,toolchains}.{yml,yaml,jsonc,json,pkl,hcl,toml}"

    def wired(overrides=None):
        repo = {}
        for gate, want in SELF_TASK_EXPECTED_GLOBS.items():
            globs = [g for g in want if any(c in g for c in "*?[{")]
            repo[gate] = {
                "inputGlobs": {**{g: {} for g in globs}, injected: {}},
                "inputFiles": {f: {} for f in want if f not in globs},
            }
        repo.update(overrides or {})
        return {"repo": repo}

    if check_gate_inputs(wired()):
        failures.append("check_gate_inputs: fired on a wired inputs declaration")
    if not check_gate_inputs(wired({"input-liveness": {"inputGlobs": {"ops/**/*": {}}}})):
        failures.append("check_gate_inputs: missed inputs narrowed away from **/*")
    # ...and WIDENED with an extra glob, which is equally a change to a load-bearing input set.
    # Relaxing the exact `!=` to a subset test keeps every other row here green.
    if not check_gate_inputs(
        wired({"input-liveness": {"inputGlobs": {"**/*": {}, "ops/**/*": {}}}})
    ):
        failures.append("check_gate_inputs: missed an extra glob alongside **/*")
    # ...and a file input on a GLOB-ONLY gate, which nothing but the files half of the comparison
    # can catch: the glob tuple is untouched here, so dropping `files` from it leaves every other
    # row green. (This was the `or files` clause before SMA-576 generalised the comparison.)
    if not check_gate_inputs(wired({"input-liveness": {
            "inputGlobs": {"**/*": {}}, "inputFiles": {".prototools": {}}}})):
        failures.append("check_gate_inputs: missed a file input")
    # ...and both directions on the FILE half of a gate (SMA-576). repo:version-lockstep declares
    # seventeen literal paths beside one glob (SMA-684), so neither of these rows is visible to the glob tuple at
    # all: dropping an input silently shrinks the set of files that re-key the gate — it then
    # reports PASS from cache over a version site it never read — and adding one is equally a
    # change to a set two independently scheduled gates are supposed to agree on.
    files_only = wired()["repo"]["version-lockstep"]
    dropped = dict(files_only, inputFiles=dict(list(files_only["inputFiles"].items())[1:]))
    if not check_gate_inputs(wired({"version-lockstep": dropped})):
        failures.append("check_gate_inputs: missed a dropped file input on a files-only gate")
    added = dict(files_only, inputFiles={**files_only["inputFiles"], "rs/deny.toml": {}})
    if not check_gate_inputs(wired({"version-lockstep": added})):
        failures.append("check_gate_inputs: missed an extra file input on a files-only gate")
    # ...and the ORDER the two buckets are compared in (SMA-576). Every row above is blind to it:
    # when this pair was written, both registered gates declared one kind of input, so "globs then
    # files" and "files then globs" agreed on all of them, and a mutation reversing the two survived the whole battery
    # until this pair. Driven through `expected_table` rather than by adding a fake gate to the
    # live registry, so nothing about the real graph is disturbed.
    mixed_payload = {"repo": {"mixed": {
        "inputGlobs": {"a/**/*": {}, injected: {}}, "inputFiles": {"b.txt": {}}
    }}}
    if check_gate_inputs(mixed_payload, {"mixed": ("a/**/*", "b.txt")}):
        failures.append("check_gate_inputs: fired on a wired globs-and-files declaration")
    if not check_gate_inputs(mixed_payload, {"mixed": ("b.txt", "a/**/*")}):
        failures.append("check_gate_inputs: accepted globs and files in the wrong order")
    # ...and that the parameter above still defaults to the LIVE registry. Without this row a
    # future refactor could hand production an empty or stubbed table and every check here would
    # keep passing while the real gates went unasserted — the same hole the actionlint_sh_text
    # signature row below exists to close.
    gate_default = inspect.signature(check_gate_inputs).parameters["expected_table"].default
    if gate_default is not SELF_TASK_EXPECTED_GLOBS:
        failures.append(
            "check_gate_inputs: expected_table must default to SELF_TASK_EXPECTED_GLOBS"
        )
    # ...and the task vanishing from the graph, which must be a LOUD row rather than a silent
    # `continue`: a task that cannot be found cannot be checked, so skipping it asserts nothing.
    if not check_gate_inputs({"repo": {}}):
        failures.append("check_gate_inputs: missed input-liveness being absent from the graph")
    # Review finding 3 — a present-but-wrong-typed inputGlobs/inputFiles is a moon output shape
    # change, not authored drift; it must be routed to rc 2 (MoonOutputError) rather than silently
    # misread by `sorted(...)` or raising an uncaught, misclassified exception.
    expect_infra(
        "check_gate_inputs[non-dict-inputGlobs]",
        lambda: check_gate_inputs({"repo": {"input-liveness": {"inputGlobs": ["**/*"]}}}),
    )
    expect_infra(
        "check_gate_inputs[non-dict-inputFiles]",
        lambda: check_gate_inputs(
            {"repo": {"input-liveness": {"inputGlobs": {"**/*": {}}, "inputFiles": ["x"]}}}
        ),
    )

    # SMA-592. contracts:generate is not a repo:* gate, so check_gate_inputs cannot reach it —
    # that function hardcodes projects.get("repo"). This pin exists because the ci.yml
    # codegen-drift gate delegates its freshness to this task's cache key: drop an input and the
    # gate goes vacuous while still printing green.
    # The fixture carries the workspace-relative forms `moon query tasks` actually emits — the
    # project-relative entries prefixed with the project source, the `/`-prefixed ones bare.
    # SMA-624 added contracts/buf.gen.googleapis.yaml, the TS-only template that emits the
    # google.rpc.ErrorInfo descriptor. This fixture is a THIRD copy of the expected input set,
    # after the task's own `inputs:` and CONTRACTS_GENERATE_INPUTS — and it is the only one the
    # real-run path cannot catch, because that path reads moon's live output while this one is
    # frozen here. A change to the pin must be made in all three places or this self-test reds.
    cg_ok = {"contracts": {"generate": {
        "inputGlobs": {"contracts/proto/**/*": {},
                       ".moon/{extensions,toolchains}.{yml,yaml,jsonc,json,pkl,hcl,toml}": {}},
        "inputFiles": {"contracts/buf.gen.googleapis.yaml": {}, "contracts/buf.gen.yaml": {},
                       "contracts/buf.lock": {}, "contracts/buf.yaml": {}, ".prototools": {},
                       "ci/python-env/run.sh": {}, "py/uv.lock": {}},
    }}}
    if check_contracts_generate_inputs(cg_ok):
        failures.append("contracts:generate pin reported drift on the clean fixture")

    # The dangerous direction: a dropped input.
    cg_broken = json.loads(json.dumps(cg_ok))
    del cg_broken["contracts"]["generate"]["inputFiles"]["py/uv.lock"]
    if not any("py/uv.lock" in row for row in check_contracts_generate_inputs(cg_broken)):
        failures.append("contracts:generate pin did not fire on a dropped input")

    # ...and an ADDED one, so the pin is equality and not containment.
    cg_broken = json.loads(json.dumps(cg_ok))
    cg_broken["contracts"]["generate"]["inputFiles"]["stray.txt"] = {}
    if not check_contracts_generate_inputs(cg_broken):
        failures.append("contracts:generate pin did not fire on an added input")

    # The whole project going missing must FIRE, never skip — a moon reshape would otherwise
    # turn this pin into a vacuous pass, the exact failure mode it exists to prevent.
    if not check_contracts_generate_inputs({"repo": {}}):
        failures.append("contracts:generate pin did not fire when the project was absent")

    # A wrong-typed bucket is a moon output shape change, not authored drift: rc 2, not rc 1.
    expect_infra(
        "check_contracts_generate_inputs[non-dict-inputGlobs]",
        lambda: check_contracts_generate_inputs(
            {"contracts": {"generate": {"inputGlobs": ["proto/**/*"]}}}
        ),
    )

    if failures:
        print("ci-targets self-test FAILED:", file=sys.stderr)
        for f in failures:
            print(f"  {f}", file=sys.stderr)
        return 1
    print("ci-targets self-test OK")
    return 0


# SMA-638. The membership floor for collect_findings' list. `self_test` asserts BOTH its arity
# and its exact sequence, because the restructure below removes "judged but not reported" as a
# possible state and leaves exactly one: a triple deleted from the list outright. A name-based
# guard cannot close that — cargo_moon_parity.py:2290 measured three such deletions passing —
# so this pins the LIST. Re-baseline it deliberately when a check is genuinely added or removed.
EXPECTED_FINDING_KEYS = (
    "floor", "t-missing", "t-unexpected", "t-exempt-noreason", "t-exempt-stale", "t-dead",
    "docs", "call-sites", "ci-invocation", "gate-inputs", "generate-inputs",
    "selfsched-unregistered", "selfsched-exempt-noreason", "selfsched-exempt-stale",
    "pairing-unpinned", "pairing-exempt-noreason", "pairing-exempt-stale", "pairing-both",
    "pairing-orphan-globs", "tw-unregistered", "tw-missing-lines", "tw-stale", "tw-no-project",
)

# The eleven shell sources check_self_invocation reads (the last one is wasm-lockstep, whose pins
# are whole lines for the same reason as the other non-run.sh sources: a commented-out copy of a
# pinned line must report missing), keyed so collect_findings' signature does
# not grow positional parameters that a caller could silently transpose.
_CALL_SITE_SOURCE_KEYS = (
    "run", "actionlint", "release_parity", "workflow_credentials", "release_plan", "ruff",
    "next_public_free", "helm_render", "moon_diagnosis", "next_env", "wasm_lockstep",
)


def collect_findings(tasks, t_targets, raw_tasks, scripts, ci_yml, doc_targets, region,
                     tailwind_apps, sh):
    """Every assertion's rows, as `(key, rows, title)`, in report order.

    ONE list, used for BOTH the pass/fail verdict and the report. They used to be written
    separately, so a check folded into one and not the other was a green no-op — the defect
    SMA-638 reports for check_tailwind_guard_invocations, which applied to all eleven checks.
    That restructure is necessary but NOT sufficient on its own: what makes the list itself hard
    to shrink is `EXPECTED_FINDING_KEYS` above, asserted by `self_test`. This mirrors
    cargo_moon_parity.py's collect_findings, in this same directory, deliberately.

    Raises GateAssertionError (rc 1) and the INFRA_ERRORS members its checks raise (rc 2), so
    `main` keeps the call inside its try and maps them as it always has.
    """
    floor = check_floor(tasks)
    missing, unexpected, bad_exempt, stale_exempt = check_forward(tasks, t_targets)
    bad_gate_inputs = check_gate_inputs(raw_tasks)
    bad_generate_inputs = check_contracts_generate_inputs(raw_tasks)
    tw_unregistered, tw_missing_lines, tw_stale, tw_no_project = (
        check_tailwind_guard_invocations(tailwind_apps, raw_tasks)
    )
    dead = check_reverse(tasks, t_targets)
    doc_problems = check_docs(t_targets, doc_targets, region)
    missing_sites = check_self_invocation(
        sh["run"], scripts, sh["actionlint"], sh["release_parity"],
        sh["workflow_credentials"], sh["release_plan"], sh["ruff"], sh["next_public_free"], sh["helm_render"],
        sh["moon_diagnosis"], sh["next_env"], sh["wasm_lockstep"],
    )
    bad_invocation = check_invocation(ci_yml)
    unregistered_self_scheduled, bad_coverage_exempt, stale_coverage_exempt = (
        check_self_scheduled_coverage(scripts)
    )
    pairing_unpinned, pairing_bad_exempt, pairing_stale_exempt, pairing_both, pairing_orphan_globs = (
        check_registry_pairing()
    )

    # Rows that name a `T` ENTRY are printed WITH the leading colon, so they read as what the
    # reader sees in ci.yml and CLAUDE.md and as what the fix line tells them to type — a forgotten
    # gate printed bare `new-gate` under "append `:<name>`" made the reader do the translation.
    # `floor` and `bad_exempt`/`stale_exempt` stay BARE deliberately: their fix sites are
    # REQUIRED_REPO_TASKS and T_EXEMPT in this file, where the names are written without a colon.
    # `doc_problems`, `missing_sites` and `bad_invocation` are sentences and command text, not names.
    return [
        ("floor", floor,
         "A task this gate REQUIRES to be present is absent from the parsed `repo` set, so the\n"
         "    comparison below may be between two empty sets and assert nothing.\n"
         "    Fix: if the task was genuinely renamed or removed, update REQUIRED_REPO_TASKS in\n"
         "    ci/affected-graph/ci_targets.py. Otherwise the project filter or moon's output\n"
         "    shape has changed — investigate before touching anything else."),
        ("t-missing", [":" + name for name in missing],
         "A CI-eligible `repo:*` task is NOT in ci.yml's `T=(...)` array, so it does not run in\n"
         "    CI at all — it passes locally and silently does not exist on any PR (SMA-541).\n"
         "    Fix: append `:<name>` to `T` in .github/workflows/ci.yml AND to the command\n"
         "    between the <!-- ci-targets:begin/end --> markers in CLAUDE.md."),
        ("t-unexpected", [":" + name for name in unexpected],
         "`T` contains a `repo` task that is NOT CI-eligible (runInCI: false) or is listed in\n"
         "    T_EXEMPT. `moon ci` will resolve nothing for it and still exit 0, so the gate reads\n"
         "    as running while it is off.\n"
         "    Fix: remove the entry from `T` and from CLAUDE.md, or drop the `runInCI: false` /\n"
         "    the T_EXEMPT entry if the task is meant to run."),
        ("t-exempt-noreason", bad_exempt,
         "A T_EXEMPT entry has no reason string. An exemption is a recorded decision, so the\n"
         "    record is what earns it.\n"
         "    Fix: give it a non-empty reason in ci/affected-graph/ci_targets.py, or delete it."),
        ("t-exempt-stale", stale_exempt,
         "A T_EXEMPT entry names no `repo` task at all — the task it exempted was renamed or\n"
         "    deleted and the exemption outlived it. A typo is loud (the real task shows up under\n"
         "    `missing` above); a leftover is silent, and exempts nothing forever.\n"
         "    Fix: delete the entry from T_EXEMPT in ci/affected-graph/ci_targets.py, or correct\n"
         "    its name."),
        ("t-dead", [":" + name for name in dead],
         "A `T` entry resolves to no CI-eligible task anywhere in the graph — a typo, or a task\n"
         "    that was renamed, deleted or turned off. `moon ci` exits 0 on such a target, even\n"
         "    when real targets surround it, so nothing else in CI reports this.\n"
         "    Fix: correct the entry in .github/workflows/ci.yml and CLAUDE.md, or delete it."),
        ("docs", doc_problems,
         "CLAUDE.md's documented full-graph command no longer mirrors `T`, so the documented way\n"
         "    to reproduce CI locally does not reproduce it.\n"
         "    Fix: copy `T` verbatim between the <!-- ci-targets:begin/end --> markers, keeping\n"
         "    the `--base origin/main --include-relations` tail."),
        ("call-sites", missing_sites,
         "A gate's own call site is missing: this gate's, from\n"
         "    ci/affected-graph/run.sh; a self-scheduled gate's own invocation from inside its\n"
         "    moon.yml task script; or repo:actionlint's, from ci/actionlint/run.sh — so that\n"
         "    gate (or its negative control) would not run at all.\n"
         "    Fix: restore the exact line; see RUN_SH_CALL_SITES, SELF_SCHEDULED_GATES,\n"
         "    ACTIONLINT_SH_CALL_SITES, RELEASE_PARITY_SH_CALL_SITES,\n"
         "    WORKFLOW_CREDENTIALS_SH_CALL_SITES, RELEASE_PLAN_SH_CALL_SITES and\n"
         "    RUFF_SH_CALL_SITES, HELM_RENDER_SH_CALL_SITES, MOON_DIAGNOSIS_SH_CALL_SITES,\n"
         "    NEXT_ENV_SH_CALL_SITES and WASM_LOCKSTEP_SH_CALL_SITES in\n"
         "    ci/affected-graph/ci_targets.py.\n"
         "    A row prefixed `ci/actionlint/run.sh:` means repo:actionlint would run its checks\n"
         "    while asserting nothing — its self-tests or its mutation battery are no longer\n"
         "    invoked.\n"
         "    A row prefixed `ci/release-parity/run.sh:` means one of the pinned lines is\n"
         "    gone from run.sh: a --negative-control line (the flag parse, the NEGATIVE\n"
         "    guard, the check_case assertion, or either report arm) or an SMA-716 hook\n"
         "    line (a hook guard, a hook call, or its verdict arm). Either way the control\n"
         "    can no longer do its job (a missing parse or guard falls straight through to\n"
         "    the real suite and reports nothing; a missing assertion or report arm breaks\n"
         "    or misreports the control's own verdict).\n"
         "    A row prefixed `ci/workflow-credentials/run.sh:` means the same for that gate's\n"
         "    five pinned --negative-control lines — the flag parse, the dispatch arm, the\n"
         "    failure guard, or the report line.\n"
         "    A row prefixed `ci/next-env/run.sh:` means one of the pinned lines of that gate is\n"
         "    gone: the flag parse or a dispatch arm, a line of the negative control (a child\n"
         "    run, an rc guard, a literal check, the GIT_INDEX_FILE refusal, the real-index\n"
         "    check or the failure guard), or a line of the real run (the committed-blob\n"
         "    diff and its guards, the aggregation or the final exit). The control can then\n"
         "    pass while it proves nothing, or the real run can exit 0 on drift.\n"
         "    A row prefixed `ci/wasm-lockstep/run.sh:` means one of the pinned lines of that\n"
         "    gate is gone: the flag parse or a dispatch arm, the HEAD lock read, the 3 -> 1\n"
         "    mapping, a checker run or its rc aggregation, the real refusal of the control or\n"
         "    one of its guards, or an exit. A mode can then exit 0 while it asserts nothing.\n"
         "    A row prefixed `ci/release-plan/run.sh:` means one of the eleven pinned lines in\n"
         "    that wrapper is gone — a flag parse, a mode dispatch arm, the fail-safe guard or\n"
         "    its write, or the negative control's assertions and report arm. The fail-safe\n"
         "    lines are the load-bearing ones: without them an inconclusive decision stops\n"
         "    reporting 'build' and the release path can be skipped silently.\n"
         "    A row prefixed `ci/ruff/run.sh:` means one of the ten pinned lines in run.sh is\n"
         "    gone. Seven are the negative-control set: the flag parse, the dispatch arm, the\n"
         "    corpus-derivation line, the real (run_check) ruff invocation, the negative\n"
         "    control's own direct ruff invocation against its fixture (run with CWD=$tmp so\n"
         "    ruff's file arguments resolve — PR 206 dropped the prior re-entry of a script\n"
         "    copy inside the fixture, which is what corrupted the shared project environment of py under a\n"
         "    concurrent moon ci; skipping the cd instead reports a false rc-1 from a\n"
         "    file-not-found error rather than a real lint verdict), the assertion guard, or\n"
         "    the report line. Losing the flag parse or dispatch arm means the control never\n"
         "    runs at all; losing the corpus-derivation or either ruff-invocation line means\n"
         "    the real check the control validates is no longer doing what was pinned. The\n"
         "    guard is the load-bearing one there: the release-parity\n"
         "    precedent above is a control that prints 'passed' having asserted nothing, and\n"
         "    a neutered guard (e.g. comparing $negctl_rc to itself) reproduces exactly that\n"
         "    here while leaving the report line byte-identical. The guard's variable is\n"
         "    deliberately named negctl_rc, not rc — self_test() has its own unrelated rc\n"
         "    guard, so an un-renamed guard line would not be unique in the file and could\n"
         "    not be pinned at all; do not 'tidy' the name back.\n"
         "    The other three live in self_test(): the corpus floor (CORPUS_FLOOR=10), the\n"
         "    empty-corpus fixture invocation, and that function's own report guard\n"
         "    (`if [ \"$failures\" -gt 0 ]; then`). A whole-branch review found self_test()\n"
         "    entirely unpinned and demonstrated one combined edit — gutting _row's\n"
         "    comparison, faking the empty-corpus row with a bare `rc=1`, and lowering the\n"
         "    floor to 1 — that made `--self-test` report 'passed' at rc 0 with the seven\n"
         "    negative_control() lines untouched; these three close that gap the same way the\n"
         "    seven above close it for negative_control()."),
        ("ci-invocation", bad_invocation,
         "`.github/workflows/ci.yml`'s `moon ci` branch block no longer matches the exact literal\n"
         "    pinned as `MOON_CI_BRANCH_BLOCK` in ci/affected-graph/ci_targets.py, or the file\n"
         "    carries a `moon ci` or `moon exec` invocation outside it. Every other check asserts\n"
         "    what is IN `T`;\n"
         "    this one asserts that `T` goes into the plan and that Moon runs that plan.\n"
         "    If the edit was DELIBERATE, it has FOUR co-update sites and all four must move\n"
         "    together (SMA-554):\n"
         "      1. .github/workflows/ci.yml               — the block itself\n"
         "      2. ci/actionlint/run.sh                   — T_INVOCATION_ALLOWLIST,\n"
         "                                                  PLAN_INVOCATION_ALLOWLIST and\n"
         "                                                  RUN_CONTROL_ALLOWLIST (check 8b)\n"
         "      3. ci/actionlint/run.sh                   — block_execution_verdict (check 8d)\n"
         "      4. ci/affected-graph/ci_targets.py        — MOON_CI_BRANCH_BLOCK\n"
         "    ci/ci-shards/shards.py imports this tuple and needs no edit.\n"
         "    Copy the lines VERBATIM from ci.yml, indentation included; do not hand-format them.\n"
         "    If instead this is an added invocation, `EXPECTED_MOON_CI_INVOCATIONS` is the\n"
         "    constant to review — deliberately, not reflexively."),
        ("gate-inputs", bad_gate_inputs,
         "A self-scheduled gate's own `inputs` no longer match what it needs to see. This is the\n"
         "    second, independently-scheduled copy of an assertion that gate also makes about\n"
         "    itself — it exists so the gate is not the sole judge of its own configuration.\n"
         "    Fix: restore the task's exact `inputs` list in moon.yml, so that it matches the\n"
         "    task's entry in SELF_TASK_EXPECTED_GLOBS in ci/affected-graph/ci_targets.py.\n"
         "    That is `inputs: ['**/*']` for a whole-tree gate, and the literal seven-entry\n"
         "    list for repo:helm-render."),
        ("generate-inputs", bad_generate_inputs,
         "contracts:generate's inputs have drifted, so ci.yml's codegen-drift gate can serve a\n"
         "    cached pass and compare the committed generated code against itself (SMA-592).\n"
         "    Fix: restore the inputs in contracts/moon.yml, or update\n"
         "    CONTRACTS_GENERATE_INPUTS in ci/affected-graph/ci_targets.py if the change is\n"
         "    intended."),
        ("selfsched-unregistered", [":" + name for name in unregistered_self_scheduled],
         "A `repo:*` task's own resolved script runs `--self-test` or `--negative-control`, but\n"
         "    it has no SELF_SCHEDULED_GATES entry (SMA-539) — so nothing here proves that gate's\n"
         "    control can still report red.\n"
         "    Fix: add the task's four (or three) script lines to SELF_SCHEDULED_GATES in\n"
         "    ci/affected-graph/ci_targets.py, or add a reasoned SELF_SCHEDULED_COVERAGE_EXEMPT\n"
         "    entry if it is genuinely not meant to be pinned there."),
        ("selfsched-exempt-noreason", bad_coverage_exempt,
         "A SELF_SCHEDULED_COVERAGE_EXEMPT entry has no reason string. An exemption is a recorded\n"
         "    decision, so the record is what earns it.\n"
         "    Fix: give it a non-empty reason in ci/affected-graph/ci_targets.py, or delete it."),
        ("selfsched-exempt-stale", stale_coverage_exempt,
         "A SELF_SCHEDULED_COVERAGE_EXEMPT entry names a task whose resolved script no longer\n"
         "    mentions --self-test or --negative-control — the exemption has outlived what it\n"
         "    exempted.\n"
         "    Fix: delete the entry from SELF_SCHEDULED_COVERAGE_EXEMPT in\n"
         "    ci/affected-graph/ci_targets.py."),
        ("pairing-unpinned", [":" + name for name in pairing_unpinned],
         "SMA-530. A SELF_SCHEDULED_GATES entry is in neither SELF_TASK_EXPECTED_GLOBS nor\n"
         "    SELF_TASK_GLOBS_EXEMPT, so this gate's own `inputs` are unpinned — they can drift\n"
         "    and nothing here would notice.\n"
         "    Fix: add the task to SELF_TASK_EXPECTED_GLOBS with its exact authored `inputs`, or\n"
         "    to SELF_TASK_GLOBS_EXEMPT with a reasoned waiver, in\n"
         "    ci/affected-graph/ci_targets.py."),
        ("pairing-exempt-noreason", pairing_bad_exempt,
         "SMA-530. A SELF_TASK_GLOBS_EXEMPT entry has no reason string. An exemption is a\n"
         "    recorded decision, so the record is what earns it.\n"
         "    Fix: give it a non-empty reason in ci/affected-graph/ci_targets.py, or delete it."),
        ("pairing-exempt-stale", pairing_stale_exempt,
         "SMA-530. A SELF_TASK_GLOBS_EXEMPT entry names a task that is no longer in\n"
         "    SELF_SCHEDULED_GATES — the waiver has outlived the thing it waived.\n"
         "    Fix: delete the entry from SELF_TASK_GLOBS_EXEMPT in\n"
         "    ci/affected-graph/ci_targets.py."),
        ("pairing-both", [":" + name for name in pairing_both],
         "SMA-530. A task holds BOTH a SELF_TASK_EXPECTED_GLOBS entry and a\n"
         "    SELF_TASK_GLOBS_EXEMPT entry — pinned and waived at the same time, which is\n"
         "    contradictory.\n"
         "    Fix: keep whichever of the two is correct and delete the task's entry from the\n"
         "    other one in ci/affected-graph/ci_targets.py."),
        ("pairing-orphan-globs", [":" + name for name in pairing_orphan_globs],
         "SMA-530. A SELF_TASK_EXPECTED_GLOBS entry names a task with no SELF_SCHEDULED_GATES\n"
         "    entry, so its pinned `inputs` have no gate behind them.\n"
         "    Fix: add the task to SELF_SCHEDULED_GATES with its script's invocation lines, or\n"
         "    delete the stale entry from SELF_TASK_EXPECTED_GLOBS, in\n"
         "    ci/affected-graph/ci_targets.py."),
        ("tw-unregistered", tw_unregistered,
         "SMA-512. A ts/apps/* directory with a package.json has no TAILWIND_GUARD_INVOCATIONS\n"
         "    entry, so nothing proves it ever invokes the tailwind-source guard at all.\n"
         "    Fix: add the app's name to TAILWIND_GUARD_INVOCATIONS in\n"
         "    ci/affected-graph/ci_targets.py, and wire _expected_tailwind_lines(app)'s three\n"
         "    lines into its moon.yml `test` task."),
        ("tw-missing-lines", tw_missing_lines,
         "SMA-512. A line _expected_tailwind_lines derives for that app is missing from its\n"
         "    Moon project's RESOLVED `test` script — the self-test, the negative control, or the\n"
         "    real `--app <dir>` run naming THIS app.\n"
         "    Fix: add the exact line to the app's moon.yml `test` task, so it appears in the\n"
         "    resolved script."),
        ("tw-stale", tw_stale,
         "SMA-512. A TAILWIND_GUARD_INVOCATIONS entry names a ts/apps/* directory that no longer\n"
         "    has a package.json on disk — the entry has outlived the app it named.\n"
         "    Fix: delete the entry from TAILWIND_GUARD_INVOCATIONS in\n"
         "    ci/affected-graph/ci_targets.py."),
        ("tw-no-project", tw_no_project,
         "SMA-512. A ts/apps/* directory has a package.json but its <dir>-ts Moon project does\n"
         "    not resolve, or that project has no `test` task — so nothing can prove it invokes\n"
         "    the tailwind-source guard, and the app would be silently unguarded.\n"
         "    Fix: add a moon.yml declaring project id `<dir>-ts` with a `test` task, or correct\n"
         "    the id if it was typo'd."),
    ]


def main():
    root = Path(__file__).resolve().parents[2]
    try:
        raw_tasks = moon_payload()
        tasks = _eligibility(raw_tasks)
        ci_yml = read_input(root / ".github" / "workflows" / "ci.yml", ".github/workflows/ci.yml")
        t_targets = parse_t(ci_yml)
        doc_targets, region = parse_doc_targets(
            read_input(root / "CLAUDE.md", "CLAUDE.md")
        )
        run_sh = read_input(
            root / "ci" / "affected-graph" / "run.sh", "ci/affected-graph/run.sh"
        )
        actionlint_sh = read_input(
            root / "ci" / "actionlint" / "run.sh", "ci/actionlint/run.sh"
        )
        release_parity_sh = read_input(
            root / "ci" / "release-parity" / "run.sh", "ci/release-parity/run.sh"
        )
        workflow_credentials_sh = read_input(
            root / "ci" / "workflow-credentials" / "run.sh", "ci/workflow-credentials/run.sh"
        )
        release_plan_sh = read_input(
            root / "ci" / "release-plan" / "run.sh", "ci/release-plan/run.sh"
        )
        ruff_sh = read_input(
            root / "ci" / "ruff" / "run.sh", "ci/ruff/run.sh"
        )
        next_public_free_sh = read_input(
            root / "ci" / "next-public" / "run.sh", "ci/next-public/run.sh"
        )
        helm_render_sh = read_input(
            root / "ci" / "helm-render" / "run.sh", "ci/helm-render/run.sh"
        )
        moon_diagnosis_sh = read_input(
            root / "ci" / "moon-diagnosis" / "run.sh", "ci/moon-diagnosis/run.sh"
        )
        next_env_sh = read_input(
            root / "ci" / "next-env" / "run.sh", "ci/next-env/run.sh"
        )
        wasm_lockstep_sh = read_input(
            root / "ci" / "wasm-lockstep" / "run.sh", "ci/wasm-lockstep/run.sh"
        )
        # Fix-wave finding C: a `moon.yml` test filtered out any ts/apps/* directory that lacked
        # one, so such a directory never reached `unregistered` — the exact silent skip this
        # whole branch exists to remove. `package.json` is the test discover_apps in ci/next-env/run.sh
        # already applies (pnpm's own `apps/*` workspace glob), so the two controls now agree on
        # what "an app" is. check_tailwind_guard_invocations reports a `package.json`-bearing
        # directory with no resolvable Moon project under `no_project` rather than dropping it.
        tailwind_apps = sorted(
            d.name for d in (root / "ts" / "apps").iterdir()
            if d.is_dir() and (d / "package.json").is_file()
        )
        # SMA-553 review finding 1 — this extractor also raises MoonOutputError (INFRA_ERRORS), so
        # its call site belongs inside this same try: called from the validation flow below it, a
        # raise would escape main() uncaught and exit 1, misreporting an infrastructure fault (a
        # moon output shape change) as the rc-1 authorial-mistake path. Bound to a local here and
        # handed to collect_findings, so the try block stays the single place it is invoked.
        scripts = _scripts(raw_tasks)
        findings = collect_findings(
            tasks, t_targets, raw_tasks, scripts, ci_yml, doc_targets, region, tailwind_apps,
            {
                "run": run_sh, "actionlint": actionlint_sh,
                "release_parity": release_parity_sh,
                "workflow_credentials": workflow_credentials_sh,
                "release_plan": release_plan_sh, "ruff": ruff_sh,
                "next_public_free": next_public_free_sh,
                "helm_render": helm_render_sh,
                "moon_diagnosis": moon_diagnosis_sh,
                "next_env": next_env_sh,
                "wasm_lockstep": wasm_lockstep_sh,
            },
        )
    except GateAssertionError as exc:
        # An authorial mistake, NOT a broken tool: rc 1 so run.sh records a red suite instead of
        # aborting the whole affected-graph guard and losing every other assertion's output (D2).
        print(f"FAIL  [ci-targets] {exc}", file=sys.stderr)
        return 1
    except INFRA_ERRORS as exc:
        print(f"FATAL [ci-targets] could not read the inputs: {exc}", file=sys.stderr)
        return 2

    if not any(rows for _, rows, _ in findings):
        print(
            f"PASS  {'ci-targets':<18} -> {len(t_targets)} targets: every CI-eligible repo task is "
            "in ci.yml's T, every entry resolves, CLAUDE.md mirrors it"
        )
        return 0

    print("FAIL  [ci-targets] ci.yml's moon ci target array is out of sync", file=sys.stderr)
    for _, rows, title in findings:
        if rows:
            print(f"  {title}", file=sys.stderr)
            for row in rows:
                print(f"      {row}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(self_test() if "--self-test" in sys.argv[1:] else main())
