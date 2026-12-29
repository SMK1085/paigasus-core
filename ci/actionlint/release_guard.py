# SPDX-License-Identifier: Apache-2.0
"""Release guard (SMA-579) — assert every job that can reach a registry is gated.

WHY A REAL PARSER, NOT grep. The verdict must tell a JOB-level `if:` from the EIGHT identical
STEP-level ones release.yml already carries, and must walk `needs:` chains. Neither is a
line-oriented question. SMA-593 exists because ci/publish-metadata hand-rolled a partial YAML
scanner and 14 spellings evaded it; a second hand-rolled scanner would recreate that defect class
in a guard whose whole job is structural.

PyYAML is a YAML 1.1 parser and GitHub's schema collides with it in five measured places — see
COERCIONS in the fixture table. The `on:` key parsing as the boolean True is the one that bites
first.

FAIL-CLOSED. Every abnormal condition exits 2 (infra). Never a skip, never a pass.
"""

from __future__ import annotations

import contextlib
import io
import os
import re
import sys
import tempfile
import tomllib
from dataclasses import dataclass
from dataclasses import field as dataclass_field
from pathlib import Path
from typing import NoReturn

try:
    import yaml
except ImportError:  # pragma: no cover - exercised by the missing-interpreter path
    print("release-guard: PyYAML is not importable. This gate needs the pinned pyyaml from "
          "py/pyproject.toml — invoke it through ci/python-env/run.sh (run py).", file=sys.stderr)
    raise SystemExit(2) from None

# --- The pinned vocabulary ---------------------------------------------------------------------

# V2: the gate expression is pinned as a LITERAL, accepted in exactly two forms. A substring test
# would admit `!= 'disabled'` and `== 'true' || github.actor == 'x'`, both of which always run.
GATE_EXPR = "vars.PAIGASUS_RELEASE_ENABLED == 'true'"
ACCEPTED_GATE_FORMS = frozenset({GATE_EXPR, "${{ " + GATE_EXPR + " }}"})

# V1: the subject is EVERY job; the exemption is the pin. Inverted from a detection-derived set,
# which could not see a publish step using an unrecognised mechanism (SMA-579 review).
#
# Fix round 3, Critical 2: an exemption here is an exemption from the GATING rule only. It was an
# exemption from EVERYTHING, and that was measured: a `release-pr` job whose three steps ran
# `cargo publish`, `npm publish` and `pypa/gh-action-pypi-publish` exited 0 with no violations,
# while the identical steps in any other job correctly exited 1. `release-pr` runs on every push
# to `main` with an App installation token, so that hole was live. V7 below now applies the V6
# publish DETECTOR to every member of this set: a member may skip the gate, but must never
# contain a publish step. The exemption's premise ("release-pr cannot reach a registry") is now
# asserted rather than assumed.
#
# SMA-684: V18 (ungated_job_violations) also holds every member to an allowlist of actions,
# command words and command prefixes, because such a job runs with the App private key on the
# runner. A new member inherits V18 too.
UNGATED_JOBS = frozenset({"release-pr"})

# V8: the approval gate is the ONE human checkpoint in release.yml, and everything downstream of
# it is irreversible. Two directions, and BOTH are needed: V8b says nothing upstream may publish,
# V8c says every publisher must be downstream. Without V8c, deleting `approve-release` from the
# `release` job's needs: removes the only gate in the file and passes V1, V3, V4, V7 and V8a/b.
APPROVAL_JOB = "approve-release"
# Fix round 1, Important 3. `_environment_name(gate)` truthy is not enough: `environment:
# whatever` also names an environment, and satisfies the old V8a with no required reviewers at
# all unless GitHub's own project settings happen to protect that name too. Spec § 7.1 pins EVERY
# approval job — the kernel one and each service chain's — to this one, specific environment.
# Case-folded, since GitHub itself treats environment names case-insensitively.
APPROVAL_ENVIRONMENT = "release-approval"

# SMA-658. Each service image chain carries its OWN approval job, separate from the kernel's — this
# is a JOB-GRAPH rule: it governs which approval job a publisher's `needs:` must depend on. A
# kernel approval job must not gate an image push job, and an image approval job must not gate a
# crates.io publish job, so the rule is per chain rather than per file. It does not mean the
# approvals are separate human decisions: every approval job above shares the one
# APPROVAL_ENVIRONMENT ("release-approval"), and GitHub approves a pending deployment by
# environment, not by job, so one human approval releases every chain pending in the same run
# (decision recorded 2026-09-21; measured on the first live release, run 35648073131). A file with no image chain —
# every fixture built on _OK_MAIN — keeps exactly the old behaviour.
CHAIN_APPROVALS: dict[str, str] = {
    "iam": "approve-images-iam",
    "gateway": "approve-images-gateway",
    # SMA-688. The two console chains. `iam` is a string PREFIX of `iam-console`, and `gateway`
    # of `gateway-console`. Every lookup below compares a WHOLE job id, never a prefix, so each
    # key selects its own jobs only. V16 asserts that these keys equal ci/images/chains.toml's.
    "iam-console": "approve-images-iam-console",
    "gateway-console": "approve-images-gateway-console",
    # SMA-911. The agent host. No other key is a prefix of it.
    "agent-host": "approve-images-agent-host",
    # SMA-799. The agents console. No other key is a prefix of it: `agent-host` is not.
    "agents-console": "approve-images-agents-console",
}
# The jobs each service chain owns, by suffix. `publish-images-iam` and `tag-iam` must both sit
# behind `approve-images-iam`, never behind the kernel gate.
_CHAIN_JOB_PREFIXES = ("images-build-", "publish-images-", "tag-")


def approval_for_job(job_id: str) -> str:
    """The approval job that must gate this job. The kernel gate is the default."""
    for service, approval in CHAIN_APPROVALS.items():
        for prefix in _CHAIN_JOB_PREFIXES:
            if job_id == f"{prefix}{service}":
                return approval
    return APPROVAL_JOB

# V9. The plan job decides whether a release happens at all, and it sits upstream of the approval
# gate — so a wrong polarity here fails GREEN, silently dropping every release. The producer side
# is covered by ci/release-plan's fixture table; this pins the WIRING, which no fixture can reach.
PLAN_JOB = "plan"
PLAN_OUTPUT = "nothing_to_release"
PLAN_SCRIPT = "ci/release-plan/run.sh"
# The flag the decision step must pass. `ci/release-plan/run.sh --self-test` in the decision step
# would satisfy a bare "does it invoke the script" test while writing no output at all.
PLAN_SCRIPT_FLAG = "--github-output"
# Literal pinning, exactly as V2 pins GATE_EXPR, and for the same reason: a structural test would
# admit `== 'false'`, which is NOT equivalent — it fails closed on an unset output.
PLAN_GATE_EXPR = f"needs.{PLAN_JOB}.outputs.{PLAN_OUTPUT} != 'true'"
ACCEPTED_PLAN_FORMS = frozenset({PLAN_GATE_EXPR, "${{ " + PLAN_GATE_EXPR + " }}"})
# SMA-658. Each service chain gates on its own skip output, with the same `!=` polarity and the
# same literal pinning: `== 'true'` inverts the decision and `== 'false'` drops the chain on an
# unset output. A chain job must carry ITS OWN service's literal — not the kernel one, and not
# another service's, which would tie two chains together.
# Fix round 1, Minor 7: built from CHAIN_APPROVALS' own keys, not a second hand-maintained
# ("iam", "gateway") tuple. Two lists naming the same services in one file will drift.
SERVICE_PLAN_GATE_EXPRS: dict[str, frozenset[str]] = {
    service: frozenset({
        f"needs.{PLAN_JOB}.outputs.skip_{service} != 'true'",
        "${{ " + f"needs.{PLAN_JOB}.outputs.skip_{service} != 'true'" + " }}",
    })
    for service in CHAIN_APPROVALS
}


def accepted_plan_forms(job_id: str) -> frozenset[str]:
    """The `if:` literals this consumer of `plan` may carry."""
    for service, forms in SERVICE_PLAN_GATE_EXPRS.items():
        for prefix in _CHAIN_JOB_PREFIXES:
            if job_id == f"{prefix}{service}":
                return forms
    return ACCEPTED_PLAN_FORMS
# SMA-603 fix wave, 2d. FULL-MATCH, not `search`. The old regex only had to occur SOMEWHERE in
# the outputs expression, so any expression that merely CONTAINED the step reference passed —
# including ones that resolve to a constant. The measured shape is
# `${{ steps.decide.outputs.nothing_to_release || 'true' }}`: GitHub's `||` yields its right
# operand when the left is the empty string, so an unset step output becomes the literal 'true'
# and EVERY consumer skips. That inverts the branch's central fail-safe property in one edit and
# reds nothing. Literal pinning, exactly as ACCEPTED_PLAN_FORMS pins the consumer `if:` above:
# the expression must be the reference and nothing else. Surrounding whitespace is tolerated
# because YAML and the `${{ }}` syntax both allow it; anything else is not.
_PLAN_STEP_RE = re.compile(
    r"^\$\{\{\s*steps\.([A-Za-z0-9_-]+)\.outputs\." + re.escape(PLAN_OUTPUT) + r"\s*\}\}$")


# SMA-603 fix wave, 2c. V9d used to be `PLAN_SCRIPT not in run_text` — a raw substring test over
# the decision step's whole `run:` block. A COMMENT naming the script satisfied it, so a step
# whose real command hardcodes the answer read as clean:
#     run: |
#       # ci/release-plan/run.sh --github-output decides this
#       echo "nothing_to_release=true" >> "$GITHUB_OUTPUT"
# This tests the COMMAND WORD instead, per command segment, reusing command_segments (which
# strips a trailing `#` comment from each segment, so a comment leaves an empty segment behind).
# It also demands PLAN_SCRIPT_FLAG in the SAME segment: a step running the script with any other
# flag writes no output.
#
# NOT a shell parser, the same deliberate scope limit command_segments records: leading
# `VAR=value` assignments and one `env`/`bash`/`sh` prefix are skipped, and nothing else is
# modelled. A more exotic invocation (`eval`, a variable holding the path) reports missing, which
# fails CLOSED — the gate reds and a human looks.
_ENV_ASSIGN_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*=")
_CMD_PREFIXES = ("env", "bash", "sh", "/bin/bash", "/bin/sh", "/usr/bin/env")



# V3: the real bypass class is any status-check function, not two literal spellings.
# `success() || failure()`, `!failure()` and `${{ ! cancelled() }}` all evade a two-string test.
STATUS_FUNCS = ("always", "cancelled", "success", "failure")

# V6/V7: detection. Used for called workflows (where UNGATED_JOBS has no meaning) and, since fix
# round 3, for UNGATED_JOBS members in the main workflow too.
#
# REGEXES, not substrings, and the first entry is why. `release-plz release` is a strict PREFIX of
# `release-plz release-pr`, which is exactly what the real, correct `release-pr` job runs. Measured:
#
#   'release-plz release' in 'release-plz release-pr --output json'            -> True   (false red)
#   re.search(r'release-plz\s+release(?![-\w])', <the same string>)            -> False  (correct)
#   re.search(r'release-plz\s+release(?![-\w])', 'release-plz release --out')  -> True   (correct)
#
# A naive substring test here would red the real repository on the very PR that added V7. The
# `(?![-\w])` boundary is what keeps `release-pr` distinct from `release`.
#
# Fix round 3, Important 3: `maturin publish`, `maturin upload`, a package-manager publish and `yarn publish`
# were missing, and this repo's own Python publishing IS maturin — `wheels.yml` carries both
# `pull_request` and `push` triggers, and `maturin publish` is a one-word edit from the
# `maturin build` already in it. Spec §8.3 leaves detection as the sole rule for called workflows,
# so a list omitting the repo's own tooling was the weakest point of that rule.
#
# `npm\s+publish` deliberately also matches `pnpm publish` (the substring is contained in it).
# That is a superset in the safe direction: it detects more publish mechanisms, never fewer.
# V8e (SMA-658 fix round 2 review, I1). Split into two classes, not one flat tuple, because a
# CHAIN approval (a service image chain's own gate) must authorise only ITS OWN registry — a
# package-registry marker matching downstream of a chain approval is a crates.io/npm/PyPI publish
# riding on an image approval, which spec § 7.1 and CHAIN_APPROVALS' own comment both say must
# never happen. PACKAGE_PUBLISH_MARKERS is the original V6/V7 vocabulary (pre-SMA-658);
# CONTAINER_PUBLISH_MARKERS is the SMA-658 addition. PUBLISH_MARKERS stays the union, used by every
# existing V6/V7/V8b/V8c consumer that must not care which class matched.
PACKAGE_PUBLISH_MARKERS = (
    r"release-plz\s+release(?![-\w])",
    r"npm\s+publish",
    r"yarn\s+publish",
    r"napi\s+prepublish",
    r"twine\s+upload",
    r"gh-action-pypi-publish",
    r"cargo\s+publish",
    r"maturin\s+publish",
    r"maturin\s+upload",
    r"uv\s+publish",
)
CONTAINER_PUBLISH_MARKERS = (
    # SMA-658. Container registries and the tag API. Bounded ends, like the release-plz marker
    # above: `crane pusher` must not match `crane push`.
    r"docker\s+push(?![-\w])",
    r"docker\s+buildx\s+build[^\n]*--push(?![-\w])",
    r"--output\s+type=registry(?![-\w])",
    r"docker\s+manifest\s+push(?![-\w])",
    r"imagetools\s+create(?![-\w])",
    r"crane\s+(push|copy|cp|tag|index|append)(?![-\w])",
    r"skopeo\s+copy(?![-\w])",
    r"regctl\s+(image\s+(copy|cp)|tag|index\s+create)(?![-\w])",
    r"oras\s+(push|cp|attach)(?![-\w])",
    r"cosign\s+(sign|attest|attach|copy)(?![-\w])",
    # M5 (SMA-658 fix round 1): this also matches a GET read of a ref (`gh api
    # repos/o/r/git/refs/tags/x`), which reaches no registry. That is fail-closed, not a mistake —
    # narrowing it to the tag-CREATING verb needs a method-aware rewrite this guard does not do
    # today, and a false positive here costs a human look, not a missed publish.
    r"git/refs(?![-\w])",
)
PUBLISH_MARKERS = PACKAGE_PUBLISH_MARKERS + CONTAINER_PUBLISH_MARKERS
_PUBLISH_RE = re.compile("|".join(PUBLISH_MARKERS))
# V8e's own regex — package-registry markers ONLY. A chain job may match CONTAINER_PUBLISH_MARKERS
# freely (that is its whole job); matching this one is the violation.
_PACKAGE_PUBLISH_RE = re.compile("|".join(PACKAGE_PUBLISH_MARKERS))

# V5: matches V6's own whitespace tolerance (`napi\s+prepublish` in PUBLISH_MARKERS above). V5 used
# to test the literal substring "napi prepublish", so `napi  prepublish` (two spaces) or a tab
# between the words was recognised as a publish step by V6 while V5's --no-gh-release assertion
# never fired on it — the tagging boundary went unasserted for a command the guard otherwise knew
# about (CodeRabbit round 1 finding 2).
_NAPI_PREPUBLISH_RE = re.compile(r"napi\s+prepublish")

# V10 (SMA-602): no registry publish credential anywhere in the release path. PyPI and npm
# authenticate through OIDC trusted publishing; crates.io already did. A reintroduced token
# publishes SILENTLY — npm's oidc.js never throws (its own doc comment says so), so a failed
# exchange falls through to whatever credential is configured, and the publish succeeds having
# used the token. Nothing else in this repository catches that: ci/workflow-credentials only
# inspects pull_request-triggered workflows, and release.yml is not one.
#
# This bans PUBLISH credentials BY NAME, never the `secrets` context as a whole.
# PAIGASUS_BOT_APP_ID and PAIGASUS_BOT_PRIVATE_KEY are legitimate and must keep working: an App
# installation token cannot come from a registry trusted publisher. A blanket ban would also red
# ci/workflow-credentials/run.sh's control row, which asserts release.yml still reads A secret.
BANNED_PUBLISH_CREDENTIALS = ("PYPI_API_TOKEN", "NPM_TOKEN", "NODE_AUTH_TOKEN")

# An `_authToken` written into any npmrc masks a broken OIDC exchange: npm's oidc.js sets its
# exchanged token at the 'user' config level, and a file token at that level is what publish.js
# falls back to when the exchange fails.
NPMRC_AUTH_TOKEN = "_authToken"

# Final-review Important 1. `_auth` is the OTHER live npm credential key at that same config
# level: `getCredentialsByURI` honours `//registry/:_auth=<base64 user:pass>` exactly as it
# honours `_authToken`, so it masks a failed exchange the same way. MEASURED as a V10 bypass
# before this rule existed.
#
# The lookahead is load-bearing twice over. `_auth` is a PREFIX of `_authToken`, so a bare
# substring test would report both rules on one string; `(?![A-Za-z0-9_])` keeps the two
# messages disjoint. It also excludes `NODE_AUTH_TOKEN` (`_AUTH_` — an underscore follows),
# which BANNED_PUBLISH_CREDENTIALS already covers by name.
#
# Case-insensitive on purpose: npm reads every npmrc key from the environment too, so
# `NPM_CONFIG__AUTH` is the same credential spelled for a step `env:` block — the fourth
# measured bypass.
#
# SMA-602 fix wave, F6. The LEADING boundary `(?<![A-Za-z0-9])` is as load-bearing as the
# trailing one, and it was missing. MEASURED false positives against the bare `_auth(?![A-Za-z0-9_])`
# form: `GIT_AUTH="x"`, `${{ steps.app_auth.outputs.token }}` and `CRATES_AUTH: 1` all matched,
# and release.yml already carries a near-miss at `AUTH_REMOTE=` that escapes only because no
# underscore precedes it. Each would have red this gate with a message about npm credentials on
# a step touching no npm registry — blocking every PR behind a message naming the wrong
# subsystem. The boundary rejects all three, because in every one the character before `_auth`
# is a LETTER.
#
# It must NOT be `(?<![A-Za-z0-9_])`: an underscore is exactly what precedes the key in the
# environment spelling `NPM_CONFIG__AUTH` (npm's own `NPM_CONFIG_` prefix plus the `_auth` key),
# which is the measured bypass this rule was added for. `:` (the npmrc `//registry/:_auth=`
# form) and start-of-string (a bare `_auth=` line in an npmrc) are both admitted too.
#
# Deliberately NOT tightened further with a trailing `[:=]` requirement: `npm config set _auth
# "$X"` is a real credential write and carries neither.
_NPMRC_AUTH_RE = re.compile(r"(?<![A-Za-z0-9])_auth(?![A-Za-z0-9_])", re.IGNORECASE)

# Final-review Important 1, rule 2. A KEY-based rule, not a value-based one: red a `password:`
# inside the `with:` of any pypa/gh-action-pypi-publish step whatever the value is. The two
# measured bypasses were `${{ secrets.PYPI_PROJECT_TOKEN }}` (a NEW secret name — which is
# exactly what design §9's rollback plan would mint) and `${{ env.PY_CRED }}` (no secret
# reference at all). Neither can be caught by a denylist of names; the presence of the key is
# the violation, because under Trusted Publishing there is nothing legitimate to put there.
PYPI_PUBLISH_ACTION = "pypa/gh-action-pypi-publish"

# Final-review Important 1, rule 1. The secret names `release.yml` may reference, pinned by
# STRICT EQUALITY — the same shape, and for the same reason, as
# ci/workflow-credentials/workflow_credentials.py's EXPECTED_PR_SUBJECTS. A denylist can only
# ever ban names someone already thought of; this reds on EVERY new secret name until a human
# adds it here on purpose.
#
# Both members are GitHub App credentials for the per-run installation token. An App token
# cannot come from a registry trusted publisher, so neither is replaceable by OIDC, and
# ci/workflow-credentials/run.sh's control row asserts release.yml still reads A secret.
#
# IF THIS REDS: re-baseline it DELIBERATELY — add the new name here with a comment saying why
# that secret cannot be an OIDC exchange. Do not loosen the comparison to a subset test, and do
# not delete the pin; either turns a strict gate into a decorative one.
EXPECTED_RELEASE_SECRETS = (
    "PAIGASUS_BOT_APP_ID",
    "PAIGASUS_BOT_PRIVATE_KEY",
    # SMA-658 D7. Docker Hub offers OIDC connections only to organizations with a Team, Business
    # or DHI subscription, or in its Sponsored Open Source program. `smaschek` is a personal
    # account, so this token cannot be an OIDC exchange. V13 (Task 6) scopes it to one job.
    "DOCKERHUB_TOKEN",
)

# Matched against PARSED scalars, never the raw file, so the YAML comments in release.yml that
# NAME the removed tokens stay invisible here (the same property publish_credential_violations
# relies on).
#
# SMA-602 fix wave, F1. The old form was `re.compile(r"secrets\.([A-Za-z_][A-Za-z0-9_]*)")`, one
# spelling of four that GitHub Actions accepts. MEASURED against the real release.yml — each of
# these returned `[]`, so each was a live V10 rule-1 bypass at guard exit 0:
#
#     ${{ secrets['PYPI_PROJECT_TOKEN'] }}     ${{ Secrets.PYPI_PROJECT_TOKEN }}
#     ${{ secrets["PYPI_PROJECT_TOKEN"] }}     ${{ SECRETS.PYPI_PROJECT_TOKEN }}
#
# The machinery below is REUSED from ci/workflow-credentials/workflow_credentials.py rather than
# reinvented weaker: EXPR_SPAN / STRING_LITERAL / SECRETS_CTX are transcribed from that file,
# where all four spellings are already pinned as live fixtures. Every comment there applies here
# — the literal-aware span (a `}}` can sit inside a string literal), the possessive `*+` for
# cost, and the `(?<![\w.-])` boundary that rejects `inputs.secrets-file` and
# `steps.x.outputs.secrets`.
#
# WHY SPAN-SCOPED, not a scan of every scalar. release.yml's own `run:` blocks contain the WORD
# "secrets" in prose (`::notice::… App secrets (see release.yml)`), which the bare context regex
# matches. Scanning only inside `${{ }}` — plus a bare `if:`, which GitHub evaluates as an
# expression without the wrapper — is what keeps that prose invisible.
_EXPR_SPAN = re.compile(r"\$\{\{((?:'[^']*'|\"[^\"]*\"|(?!\}\}).)*+)\}\}", re.S)
_STRING_LITERAL = re.compile(r"'[^']*'|\"[^\"]*\"")
_SECRETS_CTX = re.compile(r"(?<![\w.-])secrets(?![\w-])", re.IGNORECASE)
# The bracket-index forms. The NAME sits INSIDE the literal here, so these must be extracted
# BEFORE literals are stripped — the opposite order from workflow_credentials.py, which only
# needs to know THAT the context was read, never which name.
_SECRET_INDEX_RE = re.compile(
    r"(?<![\w.-])secrets(?![\w-])\s*\[\s*(?:'([^']*)'|\"([^\"]*)\")\s*\]", re.IGNORECASE)
# The property form, applied AFTER literals are stripped — which is what stops
# `hashFiles('secrets.txt')` yielding the name "txt".
_SECRET_DOT_RE = re.compile(
    r"(?<![\w.-])secrets(?![\w-])\s*\.\s*([A-Za-z_][A-Za-z0-9_]*)", re.IGNORECASE)


def secret_refs(text: str, *, bare_expression: bool = False) -> tuple[set[str], bool]:
    """Every secret NAME `text` references, and whether some reference resolved to no name.

    The second element is the FAIL-CLOSED half: `${{ toJSON(secrets) }}` or
    `${{ secrets[format('{0}', x)] }}` reads the context without naming anything a
    strict-equality allowlist can compare. Reporting that as a violation is the only honest
    answer — a name-based pin cannot judge a reference whose name does not exist until run time.

    `bare_expression=True` additionally evaluates the text OUTSIDE any `${{ }}` wrapper. GitHub
    evaluates an `if:` value as an expression with or without the wrapper, so
    `if: secrets.TOKEN != ''` references the context with no span to extract.
    """
    spans = list(_EXPR_SPAN.findall(text))
    if bare_expression:
        # The wrapped part is already in `spans`; blank it out so it is not counted twice.
        spans.append(_EXPR_SPAN.sub(" ", text))

    names: set[str] = set()
    unresolved = False
    for span in spans:
        for m in _SECRET_INDEX_RE.finditer(span):
            names.add(m.group(1) if m.group(1) is not None else m.group(2))
        rest = _STRING_LITERAL.sub("", _SECRET_INDEX_RE.sub(" ", span))
        for m in _SECRET_DOT_RE.finditer(rest):
            names.add(m.group(1))
        if _SECRETS_CTX.search(_SECRET_DOT_RE.sub(" ", rest)):
            unresolved = True
    return names, unresolved

# The one workflow EXPECTED_RELEASE_SECRETS is a pin OF. The "unexpected name" half of the rule
# applies to every workflow check_main sees; the "pinned name went missing" half can only apply
# to the real file, because a synthetic fixture legitimately references no secret at all.
RELEASE_WORKFLOW_NAME = "release.yml"

# V11 (SMA-602 fix wave, F2). V10 bans the OLD mechanism; NOTHING asserted the NEW one is still
# wired. `grep -n "id-token" release_guard.py` matched a docstring and nothing else, so deleting
# `id-token: write` from either publish job — or adding a narrower job-level `permissions:` block
# that simply omits it — left every gate in this repository green.
#
# The run-time consequence is the one this branch exists to prevent. With no OIDC grant the
# runner sets no ACTIONS_ID_TOKEN_REQUEST_* variables; npm's lib/utils/oidc.js returns undefined
# WITHOUT throwing (its own doc comment says so), and, the token now being gone too, the publish
# dies ENEEDAUTH — after crates.io has published and the tags are cut, in the one job a fresh
# dispatch cannot repair.
#
# Scoped to RELEASE_WORKFLOW_NAME. A CALLED workflow legitimately declares no `id-token: write`
# (wheels.yml builds, it does not publish), and `repo:workflow-credentials` actively BANS the
# grant in any pull_request-triggered workflow — so applying this rule file-wide would red a
# correct repository.
# SMA-658 correction. The brief's Step 7 text omitted `release`: it holds `id-token: write` for
# the crates.io OIDC exchange since SMA-602 (`# crates.io OIDC exchange`, release.yml:560), the
# same legitimate shape as `publish-pypi` and `publish-npm`. Before S1 below existed, the omission
# was harmless — the (pre-existing) first loop only checked jobs NAMED in this tuple, never
# forbade the grant elsewhere. S1 adds exactly that forbidding direction, so leaving `release` out
# would permanently red the real `release.yml` on its own long-standing, correct grant — measured
# running this guard against the checked-in file (Step 10).
# SMA-688: the image members derive from CHAIN_APPROVALS, like SCOPED_SECRET_JOBS and
# SERVICE_PLAN_GATE_EXPRS. A literal tuple would leave a new chain's publish job outside V11.
OIDC_PUBLISH_JOBS = (
    "release", "publish-pypi", "publish-npm",
    *(f"publish-images-{service}" for service in CHAIN_APPROVALS),
)
ID_TOKEN_SCOPE = "id-token"

# V12 (SMA-602 fix wave, F3). The npm OIDC floor is duplicated across release.yml's `publish-npm`
# job and prebuild.yml's `assemble` job, and NOTHING cross-pinned the two: `grep -rn '11.5.1' ci/`
# found nothing, so deleting both steps — or lowering only ONE copy — kept `moon ci` fully green.
#
# WHY THESE SIX LINES, each verified to occur EXACTLY ONCE in EACH workflow. They are the
# distinct single-edit bypasses, not one span:
#   1. `node_bin=…proto --reporter text bin node` — what RESOLVES the pinned Node. Drop it and
#      the step falls back to the runner image's npm 10.x, which has no OIDC code path at all.
#   2. `echo "$node_dir" >> "$GITHUB_PATH"` — the PATH move itself. Without it the resolution
#      above is computed and discarded, and `napi prepublish` still spawns the runner's npm.
#   3. `if [ ! -x "$node_dir/npm" ]` — the assertion that the pinned Node ships an npm at all.
#   4. `v="$(npm --version)"` — the measurement the floor is compared against.
#   5. `floor=11.5.1` — the floor VALUE. Lowering one copy is F3's exact reported bypass.
#   6. the unparseable-version arm, which is what makes "cannot parse" fail rather than pass.
#   7. the version comparison itself. Delete it and the step prints OK unconditionally.
#
# Matched as STRIPPED WHOLE LINES against the parsed `run:` scalars, the same rule
# T_CARGO_LOCK_SH_CALL_SITES and RELEASE_PARITY_SH_CALL_SITES use, and for both of their
# reasons: the real lines are indented inside a YAML block scalar, so a column-0 rule would
# reject them, while a substring rule would let a COMMENTED-OUT copy satisfy the pin.
#
# WHY HERE AND NOT ci/affected-graph/ci_targets.py. Same reasoning ci/actionlint/run.sh's check 8f
# records for its own choice: `repo:actionlint` carries `inputs: ['**/*']`, so it is scheduled on
# every PR and this pin needs NO new input registration and no `SELF_TASK_EXPECTED_GLOBS` entry.
# release_guard.py additionally already READS both files — check 10 runs it on release.yml, whose
# `prebuild` job carries `uses: ./.github/workflows/prebuild.yml`, so check_called reaches the
# second copy for free. A pin in ci_targets.py would need a seventh haystack parameter threaded
# through check_self_invocation and its whole self-test matrix, for a strictly weaker guarantee.
NPM_OIDC_FLOOR_SUBJECTS = ("release.yml", "prebuild.yml")
NPM_OIDC_FLOOR_LINES = (
    'node_bin="$(proto --reporter text bin node)"',
    'echo "$node_dir" >> "$GITHUB_PATH"',
    'if [ ! -x "$node_dir/npm" ]; then',
    'v="$(npm --version)"',
    "floor=11.5.1",
    "''|*[!0-9.]*|.*|*.|*..*) below ;;",
    'if [ "$vmaj" -lt "$fmaj" ] \\',
)


def infra(msg: str) -> NoReturn:
    print(f"release-guard: {msg}", file=sys.stderr)
    raise SystemExit(2)


# --- Parsing -----------------------------------------------------------------------------------

def load_workflow(path: Path) -> dict:
    """Parse one workflow. Fail-closed on every abnormal condition."""
    if not path.is_file():
        infra(f"{path}: not a readable file")
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        # Fix round 1, Important 5: `path.is_file()` proves the file exists, not that it can be
        # read. A permission-denied or invalid-UTF-8 file used to raise an unhandled traceback
        # that `main()` would report as a Python exit status, blurring the 1-vs-2 distinction
        # spec §8.5 exists to preserve. Both must be infra (2), never treated as "violations found".
        infra(f"{path}: unreadable: {exc}")
    try:
        docs = [d for d in yaml.safe_load_all(text) if d is not None]
    except yaml.YAMLError as exc:
        infra(f"{path}: unparseable YAML: {exc}")
    if len(docs) != 1:
        infra(f"{path}: expected exactly 1 YAML document, found {len(docs)}")
    doc = docs[0]
    if not isinstance(doc, dict):
        infra(f"{path}: top level is {type(doc).__name__}, expected a mapping")
    if not isinstance(doc.get("jobs"), dict):
        infra(f"{path}: 'jobs:' is missing or not a mapping")
    return doc


def triggers_of(doc: dict) -> dict:
    """`on:` parses as the BOOLEAN True under YAML 1.1. Measured on release.yml: top-level keys
    come back as ['name', True, 'concurrency', 'permissions', 'jobs']."""
    raw = doc.get("on", doc.get(True))
    if isinstance(raw, str):
        return {raw: None}
    if isinstance(raw, list):
        return dict.fromkeys(raw)
    if isinstance(raw, dict):
        return raw
    infra("'on:' is missing or of an unexpected type")


def needs_of(job: dict) -> list[str]:
    """`needs:` may be a scalar string. Iterating a str yields CHARACTERS and silently walks
    nothing — which would make the transitive half of V1 vacuous, and that half carries every job
    but `plan`."""
    raw = job.get("needs")
    if raw is None:
        return []
    if isinstance(raw, str):
        return [raw]
    if isinstance(raw, list):
        return [str(x) for x in raw]
    infra(f"'needs:' is {type(raw).__name__}, expected a string or list")


def if_text(job: dict) -> str | None:
    """`if: false` parses to the BOOLEAN False, not the string 'false'."""
    raw = job.get("if")
    if raw is None:
        return None
    if isinstance(raw, bool):
        return "true" if raw else "false"
    return str(raw).strip()


def steps_of(job: dict, where: str) -> list:
    """A job's `steps:`, FAIL-CLOSED on any shape that is not a list (SMA-602 fix wave, F7).

    `for step in job.get("steps") or []` iterates a STRING's CHARACTERS. Each character is not a
    dict, so the `continue` in every step loop fires, and the step `env:`/`run:`/`with:` scans,
    the pypa `password:` rule, the `napi prepublish` rule and the publish DETECTOR all skip
    silently — the job reads clean. MEASURED on `steps: publish`:
    `publish_credential_violations` returned `[]`, `job_publishes` returned False and
    `napi_violations` returned `[]`.

    That is the PyYAML string-iteration pitfall the `needs:` scalar case already documents
    (SMA-579), and it contradicts this file's stated convention: every abnormal condition exits
    2, never a skip and never a pass. `env:`, `container:` and `services:` already fail closed
    the same way in publish_credential_violations.

    `None` (no `steps:` at all) is a legitimate shape — a reusable-workflow-call job carries
    `uses:` instead — so it returns an empty list, not an infra abort.
    """
    raw = job.get("steps")
    if raw is None:
        return []
    if not isinstance(raw, list):
        infra(f"{where} has steps: that is not a list "
              f"(got {type(raw).__name__}: {raw!r}). A non-list steps: makes every step-level "
              f"rule skip in silence, which would read as clean.")
    return raw


def coe_is_false(job_or_step: dict) -> bool:
    """V4. `continue-on-error: false` parses to the BOOLEAN False; `"false"` stays a STRING and
    GitHub treats it as false too. Accept both; reject everything else."""
    raw = job_or_step.get("continue-on-error")
    if raw is None:
        return True
    if isinstance(raw, bool):
        return raw is False
    return str(raw).strip() == "false"


# --- The verdict -------------------------------------------------------------------------------

def is_gated(job_id: str, jobs: dict, seen: frozenset[str] = frozenset()) -> bool:
    """V1. Gated directly, or through an unbroken `needs:` chain from a gated job."""
    if job_id in seen:          # a needs: cycle is not a gate
        return False
    job = jobs.get(job_id)
    if not isinstance(job, dict):
        return False
    if if_text(job) in ACCEPTED_GATE_FORMS:
        return True
    deps = needs_of(job)
    if not deps:
        return False
    # EVERY dependency must be gated: one ungated path is an ungated job.
    return all(is_gated(d, jobs, seen | {job_id}) for d in deps)


def gated_path_jobs(job_id: str, jobs: dict, seen: frozenset[str] = frozenset()) -> set[str]:
    """The job plus every job on its needs: path — the set V3/V4 apply to."""
    if job_id in seen or job_id not in jobs:
        return set()
    out = {job_id}
    for d in needs_of(jobs[job_id]):
        out |= gated_path_jobs(d, jobs, seen | {job_id})
    return out


_COMMAND_SEPS = re.compile(r"&&|\|\||;|\|")


def command_segments(line: str) -> list[str]:
    """Split ONE `run:` line into the shell command segments chained by `&&`, `||`, `;` or `|`,
    then strip a trailing `#` comment from each segment.

    Fix round 2, Important 1: round 1's fix moved from a whole-BLOCK substring test to a
    whole-LINE one, which closed every fixture reported at the time — but "does this line
    contain the flag anywhere" is the same class of test, one granularity narrower, and shell
    chaining on the SAME line defeats it: `napi prepublish --npm-dir npm && echo
    "--no-gh-release"` reads the flag as present even though the real invocation never received
    it. Evaluating the SEGMENT that actually contains the invocation closes that, and a comment
    like `napi prepublish --npm-dir npm  # remember --no-gh-release` must not satisfy the check
    either.

    NOT a shell parser (Ruling 10, fix round 2): this is a bare regex split with no quote/escape
    awareness — a `&&`, `|` or `#` inside a quoted string is mishandled, and there is no
    flag-adjacency analysis. That is a deliberate scope limit: a full tokeniser would close a
    bypass nobody has demonstrated at the cost of new parsing surface in the one file where a bug
    is most expensive. The residual is recorded in the spec's limitations, not chased here.
    """
    return [seg.split("#", 1)[0] for seg in _COMMAND_SEPS.split(line)]


# V8 fix round 4, Important 2. The anchor was `\b`, and `-` is a NON-word character, so
# `--dry-run-x` satisfied `--dry-run\b` and read as an effective dry-run flag. Measured on npm
# 11.11.0: `--dry-run-x` warns `Unknown cli config`, sets `dry-run-x`, leaves `dry-run` UNSET,
# and really publishes. The idiom PUBLISH_MARKERS uses for the same job (`release-plz
# release(?![-\w])`) is not enough here: `.` is neither `-` nor a word character, so
# `--dry-run.x` still matched under it (measured EXEMPT). The anchor is `(?!\S)` — "not
# immediately followed by a Python \S character" — which subsumes `(?![-\w])` and also rejects
# `--dry-run.x`. This is a description of what the code does, not a claim that it matches shell
# word-splitting in general: Python's `\S` is Unicode-aware and excludes some whitespace a shell
# does NOT treat as a token separator. KNOWN LIMITATION: `--dry-run` followed by U+00A0 (a
# non-breaking space) satisfies `(?!\S)` here and reads exempt, but bash does not split on NBSP,
# so the real invocation receives one token, `--dry-run` immediately followed by an NBSP
# and more text, that the underlying tool does not recognize as a dry-run flag: it really
# publishes. Not closed here; see the spec's limitations. The `=` form is NOT reachable here:
# the value scan below returns before this regex is ever applied.
_DRY_RUN_FLAG_RE = re.compile(r"--dry-run(?!\S)")

# V8 fix round 4, Important 1. The general "any `=` value is unverified, so fail closed" rule,
# hoisted out of _dry_run_exempts' per-occurrence loop and applied to the WHOLE tail beside the
# negation scan. Inside the loop it was unreachable behind an earlier bare `--dry-run`, because
# the loop returns True on the first occurrence it accepts. Deliberately NOT `--dry-run\s*=`:
# `--dry-run = $DRY_RUN` is a bare flag followed by an unrelated positional argument, which npm
# resolves to dry-run=true (see _dry_run_exempts' docstring), so a space-tolerant regex here
# would produce a false red on a segment that really is dry.
_DRY_RUN_VALUE_RE = re.compile(r"--dry-run=")

# V8 fix round 2, Important 2 (N2). A negating form ANYWHERE after the publish marker's match end
# — not only immediately after the FIRST `--dry-run` token — since every tool this guard has
# measured (npm 11.11.0, clipanion 4.0.0-rc.4) is last-flag-wins: `--dry-run --no-dry-run` and
# `--dry-run --dry-run=false` both really publish, but a per-occurrence scan that returns on the
# first qualifying `--dry-run` never sees the later negation. Covers `--no-dry-run`,
# `--dry-run=false`, `--dry-run false`, `--dry-run=0`, `--dry-run 0` — the space form needs its
# own alternative here because `\s*=\s*` requires a literal `=`. This is deliberately NOT the
# general `=`-value rule (_DRY_RUN_VALUE_RE below): it only recognises the two LITERAL falsey
# values this guard can prove are unsafe. A bare `=` with any OTHER value (a shell variable, a
# `${{ }}` workflow expression, `no`, `off`, ...) is caught by _DRY_RUN_VALUE_RE, which since fix
# round 4 scans the whole tail alongside this one. Before that hoist the two rules were NOT
# interchangeable: the general rule ran per occurrence, so it saw an `=` value only when no
# earlier bare `--dry-run` had already ended the scan.
_DRY_RUN_NEGATION_RE = re.compile(
    r"--no-dry-run\b|--dry-run\s*=\s*(?:false|0)\b|--dry-run\s+(?:false|0)\b"
)


def _dry_run_exempts(segment: str, after: int) -> bool:
    """True if the text of `segment` AT OR AFTER position `after` (the publish marker's own
    match end) carries an EFFECTIVE `--dry-run` that disables the call.

    V8 fix round 1, Important 2. Two measured false-cleans that genuinely publish:
    `FLAGS=--dry-run cargo publish` (a shell ENVIRONMENT ASSIGNMENT — the flag never reaches
    `cargo`, since it sits BEFORE the marker match, not after it) and `npm publish
    --dry-run=false` / `npm publish --dry-run false` (npm honours either as NOT dry). The
    position check mirrors napi_violations' `--no-gh-release` comparison against the match END,
    applied in the opposite direction; the value check additionally refuses to exempt a
    `--dry-run` immediately followed by `=` or a `false`/`0` argument, since this guard does not
    parse arbitrary flag values and a `--dry-run=true` is rare enough that failing closed on any
    `=` form costs nothing real.

    V8 fix round 2, Important 2 (N2). The round-1 shape scanned occurrences in ORDER and RETURNED
    on the first one that qualified as safe — so a LATER negating token, appended after an
    earlier bare `--dry-run`, was never examined. Measured, both real publishes: `npm publish
    --dry-run --no-dry-run` and `npm publish --dry-run --dry-run=false` (npm 11.11.0 and
    clipanion 4.0.0-rc.4 are both last-flag-wins). This does not attempt true last-token-wins
    ordering for three or more flags (e.g. `--dry-run --no-dry-run --dry-run`, where the final
    token really does mean dry); it fails closed (NOT exempt) on any negation present, which is
    the safe direction and not a shape either measurement covered.

    V8 fix round 3, Critical 1. The round-2 rewrite replaced the whole per-occurrence loop —
    including the round-1 `if tail.startswith("="): continue` fail-closed rule — with only the
    negation scan above, which recognises exactly two LITERAL values (`false`/`0`). Every OTHER
    `=` value — a shell variable (`--dry-run=$DRY_RUN`), a `${{ }}` workflow expression
    (`--dry-run=${{ inputs.dry_run }}`), or a string this guard has no reason to trust (`=no`,
    `=off`, a bare `=`) — fell through to the bare positive check and read as EXEMPT, reopening
    the exact hole fix round 1 closed. Restored: refuse to exempt a `--dry-run` followed by `=`
    (any value, not only `false`/`0`) or by a bare `false`/`0` on the space form — mirroring the
    negation regex's space-form check, since `\\s*=\\s*` only matches an `=`, not whitespace.

    V8 fix round 4, Important 1. Round 3 put that restored rule INSIDE the per-occurrence loop,
    and the loop returns True on the FIRST occurrence it accepts — so one bare `--dry-run` token
    in front of the `=` form ended the scan before the rule was ever applied, and the negation
    scan sees only the two literal falsey values. Measured through main(): `npm publish
    --dry-run=$DRY_RUN` red, but `npm publish --dry-run --dry-run=$DRY_RUN` read EXEMPT, and on
    npm 11.11.0 `--dry-run --dry-run=false` resolves dry-run=false and really publishes. The `=`
    rule is therefore now a WHOLE-TAIL scan (_DRY_RUN_VALUE_RE) beside the negation scan, not a
    per-occurrence one, so the loop below no longer tests for `=` at all. Important 2 of the same
    round narrowed the flag anchor; see _DRY_RUN_FLAG_RE.

    V8 fix round 4, Minor 4 — a behaviour change round 3 shipped as a "restore" without saying
    so. Fix round 1 lstripped the tail before testing `startswith("=")`, so it ALSO failed closed
    on the space-separated `npm publish --dry-run = $DRY_RUN`; round 3 did not lstrip, which
    moved that form from red to exempt. The round-3 behaviour is the CORRECT one and is kept:
    measured on npm 11.11.0, `--dry-run = $DRY_RUN` resolves dry-run=true and the `=` is an
    unrelated positional argument, so round 1's red was a false one. That is why
    _DRY_RUN_VALUE_RE is `--dry-run=` and not `--dry-run\\s*=`.
    """
    tail = segment[after:]
    if _DRY_RUN_NEGATION_RE.search(tail):
        return False
    if _DRY_RUN_VALUE_RE.search(tail):
        return False
    for m in _DRY_RUN_FLAG_RE.finditer(tail):
        if re.match(r"\s+(false|0)\b", tail[m.end() :]):
            continue
        return True
    return False


def job_publishes(job: dict, where: str = "a job", *, pattern: re.Pattern[str] = _PUBLISH_RE) -> bool:
    """V6 detection. Used for called workflows, and (fix round 1, Critical 1) as the shared
    step-level primitive `approval_boundary_violations` and `callee_boundary_violations` both
    build V8 on.

    `pattern` defaults to the full union (_PUBLISH_RE); V8e passes _PACKAGE_PUBLISH_RE to ask the
    narrower question "does this job match a PACKAGE-registry marker", reusing the same
    per-segment, dry-run-aware scan rather than a second hand-rolled loop.

    Fix round 1, Important 3: evaluated per LINE, not per whole `run:` block. A `--dry-run`
    occurrence reaches no registry — `napi prepublish --dry-run --no-gh-release` (prebuild.yml)
    must not trip this, or the gate is unpassable on a correct repository. Checking the whole
    block would let a `--dry-run` anywhere in a multi-line script silence a REAL invocation on
    another line; per-line scoping is the same fix shape as V5's Important 4.

    Fix round 2, Important 1: evaluated per COMMAND SEGMENT (see command_segments), not per whole
    line — `npm publish && echo "not --dry-run"` must still count as registry-reaching, since the
    marker and the `--dry-run` flag are in different chained commands on the same line.

    Fix round 1, Important 2: the `--dry-run` exemption now requires ADJACENCY (see
    _dry_run_exempts) — a bare `"--dry-run" in segment` test accepted a flag that never reached
    the command at all.

    SMA-602 fix wave, F7: `steps:` is read through `steps_of`, which fails closed on a non-list
    shape rather than iterating a string's characters and reporting False.
    """
    for step in steps_of(job, where):
        if not isinstance(step, dict):
            continue
        blob = f"{step.get('run', '')}\n{step.get('uses', '')}"
        for line in blob.splitlines():
            for segment in command_segments(line):
                m = pattern.search(segment)
                if not m:
                    continue
                if _dry_run_exempts(segment, m.end()):
                    continue
                return True
    return False


def napi_violations(job: dict, job_id: str, name: str) -> list[str]:
    """V5: the tagging boundary (spec §2), enforced rather than documented.

    Ruling 8 (fix round 1): applies to EVERY job, including UNGATED_JOBS members — `napi
    prepublish` cuts a git tag regardless of whether the job that ran it was gated, and release-plz
    must own every tag (ADR-0011 S3).

    Fix round 1, Important 4: evaluated per LINE, not per whole `run:` block — a comment or
    unrelated line mentioning the flag must not satisfy a check over the real invocation.

    Fix round 2, Important 1: evaluated per COMMAND SEGMENT (see command_segments), not per whole
    line — `napi prepublish --npm-dir npm && echo "--no-gh-release"` and a trailing
    `# remember --no-gh-release` comment must still red, since the flag never reaches the real
    invocation in either case.

    Fix round 3, Important 4: FACTORED OUT of check_main so check_called can apply it too. It was
    inlined in check_main, and `main()` runs check_main on argv[0] ONLY — every callee got
    check_called, which had no V5 at all. So `prebuild.yml:295`, the invocation whose own comment
    says the flag "IS REQUIRED", was unguarded, while CLAUDE.md claimed V5 asserts *every*
    invocation carries it. Calling this from both sites is what makes that sentence true.

    SMA-602 fix wave, F7: `steps:` is read through `steps_of`, which fails closed on a non-list
    shape — a `steps: publish` string used to make this rule skip in silence.
    """
    out: list[str] = []
    for step in steps_of(job, f"{name}: job '{job_id}'"):
        if not isinstance(step, dict):
            continue
        run = str(step.get("run") or "")
        for line in run.splitlines():
            for segment in command_segments(line):
                # The flag must appear AFTER the invocation, not merely somewhere in the segment.
                # `NOTE=--no-gh-release napi prepublish --npm-dir npm` is a shell ENVIRONMENT
                # ASSIGNMENT followed by the command: the flag never reaches napi, and a plain
                # `in segment` test accepts it. Comparing against the match END is enough here and
                # stops short of tokenising the command line — see Ruling 10 / the module docstring
                # for why this guard deliberately does not embed a shell parser.
                m = _NAPI_PREPUBLISH_RE.search(segment)
                if m and "--no-gh-release" not in segment[m.end() :]:
                    out.append(
                        f"{name}: job '{job_id}' runs `napi prepublish` without "
                        f"--no-gh-release. release-plz owns every CRATE tag (ADR-0011 S3, "
                        f"amended); napi must never cut one."
                    )
    return out


def publish_credential_violations(job: dict, job_id: str, name: str) -> list[str]:
    """V10: no registry publish credential anywhere in the release path.

    Invoked from BOTH check_main and check_called. Scoping it to check_main would repeat the
    SMA-579 V5 mistake, where a check living only in check_main left every CALLED workflow
    unguarded — main() runs check_main on argv[0] alone.

    Scans job env, job container:/services: env (fix round 1, Minor 4), job-level secrets:/with:
    (fix round 1, Minor 5 — the reusable-workflow-call shape, where a credential travels via the
    job itself rather than a step), step env, step run: bodies and step with: blocks. YAML
    comments are not in the parsed doc, so the explanatory comments in release.yml that NAME
    these tokens are invisible here — which is what lets those comments keep explaining the
    history.

    Callers may pass a SYNTHETIC job carrying only an `env` key — check_main/check_called each do
    this once, before their per-job loop, to scan the WORKFLOW-level `env:` block (fix round 1,
    Important 3): that scope is reachable from every step via the `secrets` context, so a
    credential lifted from a step env: to the workflow root would otherwise pass this check clean.

    Fail-closed (fix round 1, Minor 6; refined fix round 2): a present-but-non-mapping env:/
    services:/services.<id>: value is invalid GitHub Actions YAML this guard must not silently
    pass through as clean, or crash on — every such shape calls infra() (SystemExit(2)), the
    file's own convention, rather than raising an uncaught AttributeError from calling .items()
    on a scalar. `container:` is the ONE exception: GitHub Actions permits a bare string there as
    an image-only shorthand (confirmed against the SchemaStore workflow schema, which types
    `container` as `oneOf [string, object]` but types each `services.<id>` entry as an object
    only, no string form) — fix round 2, Important. MEASURED before this fix: a bare-string
    `container:` value aborted the entire guard at exit 2 on a workflow shape GitHub Actions
    accepts. A string carries no `env:` to scan, so it is skipped rather than treated as
    malformed.

    `secrets: inherit` (a STRING, not a mapping) is a genuine GitHub Actions shape for a
    reusable-workflow-call job and is deliberately NOT fail-closed here — a name-based check
    cannot see what it forwards. Documented as a limitation (README L23), not fixed.
    """
    out: list[str] = []

    def mapping_pairs(value: object, desc: str) -> list[tuple[str, object]]:
        if value is None:
            return []
        if not isinstance(value, dict):
            infra(f"{name}: job '{job_id}' has {desc} that is not a mapping "
                  f"(got {type(value).__name__}: {value!r})")
        return list(value.items())

    def scan(text: str, where: str) -> None:
        for banned in BANNED_PUBLISH_CREDENTIALS:
            if banned in text:
                out.append(
                    f"{name}: job '{job_id}' references {banned} in {where}. PyPI and npm "
                    f"publish through OIDC trusted publishing (SMA-602). A token here would "
                    f"silently mask a broken exchange rather than fail. Remove it."
                )
        if NPMRC_AUTH_TOKEN in text:
            out.append(
                f"{name}: job '{job_id}' writes an npm {NPMRC_AUTH_TOKEN} in {where}. npm reads "
                f"that at the 'user' config level, which is exactly what masks a failed OIDC "
                f"exchange (SMA-602). Remove it."
            )
        if _NPMRC_AUTH_RE.search(text):
            out.append(
                f"{name}: job '{job_id}' sets an npm _auth credential in {where}. "
                f"getCredentialsByURI honours `_auth` exactly as it honours {NPMRC_AUTH_TOKEN}, "
                f"so it masks a failed OIDC exchange the same way (SMA-602). Remove it."
            )

    for key, value in mapping_pairs(job.get("env"), "an env:"):
        scan(f"{key}: {value}", "the job env:")

    # fix round 2: `container:` accepts a bare string (image-only shorthand) as well as a
    # mapping — see the docstring above. A string carries no env: to scan; skip it. Only a
    # value that is NEITHER a string NOR a mapping is malformed.
    container = job.get("container")
    if isinstance(container, dict):
        for key, value in mapping_pairs(container.get("env"), "a container env:"):
            scan(f"{key}: {value}", "the job container env:")
    elif container is not None and not isinstance(container, str):
        infra(f"{name}: job '{job_id}' has container: that is not a mapping or a string "
              f"(got {type(container).__name__}: {container!r})")

    # fix round 2: unlike `container:`, a `services.<id>` entry has NO string shorthand — the
    # SchemaStore workflow schema types `services` as an object whose values are ALWAYS the
    # object-only `serviceContainer` definition, never a bare string. A non-mapping value here
    # (or a non-mapping `services:` itself) is therefore genuinely malformed, and stays
    # fail-closed via infra(), unchanged from fix round 1.
    services = job.get("services")
    if services is not None:
        if not isinstance(services, dict):
            infra(f"{name}: job '{job_id}' has services: that is not a mapping "
                  f"(got {type(services).__name__}: {services!r})")
        for svc_id, svc in services.items():
            if not isinstance(svc, dict):
                infra(f"{name}: job '{job_id}' has services.{svc_id} that is not a mapping "
                      f"(got {type(svc).__name__}: {svc!r})")
            for key, value in mapping_pairs(svc.get("env"), f"service '{svc_id}' env:"):
                scan(f"{key}: {value}", f"the job services.{svc_id} env:")

    # Minor 5: a reusable-workflow-call job (`uses: ./...`) passes credentials via its OWN
    # job-level secrets:/with: mapping, not steps: — job_publishes and this scan's step-level
    # code are both blind to that shape (V8d's own docstring names the same job_publishes gap).
    # `secrets: inherit` is excluded deliberately — see the docstring above and README L23.
    job_secrets = job.get("secrets")
    if job_secrets != "inherit":
        for key, value in mapping_pairs(job_secrets, "a secrets:"):
            scan(f"{key}: {value}", "the job secrets:")
    for key, value in mapping_pairs(job.get("with"), "a with:"):
        scan(f"{key}: {value}", "the job with:")

    # SMA-602 fix wave, F7: fail closed on a non-list `steps:`, matching the env:/container:/
    # services: convention above. `steps: publish` iterates the string's characters, every
    # `continue` fires, and this whole scan — plus the pypa `password:` rule below — skips in
    # silence (MEASURED).
    for step in steps_of(job, f"{name}: job '{job_id}'"):
        if not isinstance(step, dict):
            continue
        for key, value in mapping_pairs(step.get("env"), "a step env:"):
            scan(f"{key}: {value}", "a step env:")
        scan(str(step.get("run") or ""), "a step run:")
        step_with = step.get("with")
        for key, value in mapping_pairs(step_with, "a step with:"):
            scan(f"{key}: {value}", "a step with:")

        # Final-review Important 1, rule 2: the KEY, not the value. See PYPI_PUBLISH_ACTION.
        # `startswith` (not equality) because the real steps carry an `@<sha>` pin, and the
        # action may legitimately move to a new ref.
        uses = str(step.get("uses") or "")
        if uses.startswith(PYPI_PUBLISH_ACTION) and isinstance(step_with, dict) \
                and "password" in step_with:
            out.append(
                f"{name}: job '{job_id}' passes a password: to {PYPI_PUBLISH_ACTION}. Under "
                f"PyPI Trusted Publishing there is nothing legitimate to put there, and any "
                f"value — a NEW secret name, an env: reference — masks a broken OIDC exchange "
                f"(SMA-602). Remove the key."
            )

    return out


def secret_reference_violations(doc: dict, name: str) -> list[str]:
    """V10 rule 1 (final-review Important 1): the secret NAMES release.yml may reference,
    pinned by strict equality against EXPECTED_RELEASE_SECRETS.

    Strictly stronger than extending BANNED_PUBLISH_CREDENTIALS. The measured bypass was
    `password: ${{ secrets.PYPI_PROJECT_TOKEN }}` — a name no denylist held, and precisely the
    name design §9's rollback plan would create when it mints a fresh project-scoped token.

    Walks the PARSED document, so YAML comments naming the removed tokens are invisible here.

    THE WHOLE-DOCUMENT WALK IS THE RULE, not an implementation detail (SMA-602 fix wave, F4).
    `publish_credential_violations` enumerates scopes; this one deliberately does not, because a
    `secrets` reference can sit in a job `if:`, a `concurrency: group:`, a `run-name:`, a
    `strategy:` matrix or a `defaults:` block, none of which that enumeration covers. MEASURED
    before the F4 fixtures existed: replacing this walk with one over `jobs[*].env`,
    `jobs[*].steps[*].{env,with,run}` and the workflow-level `env:` left `--self-test` at rc 0
    and the real release.yml at rc 0 — every rule-1 fixture put its secret in a scope the
    enumeration already covered. Three rows now pin the walk-only scopes; narrow it and they red.

    Called from both check_main and check_called (fix round 2). The `missing` half runs only for
    RELEASE_WORKFLOW_NAME: every other document — a check_main self-test fixture, or a real called
    workflow like prebuild.yml or wheels.yml — legitimately references no secret at all. That half
    is a liveness check on the pin itself, not a security rule — ci/workflow-credentials/run.sh's
    control row independently asserts release.yml still reads a secret.
    """
    found: set[str] = set()
    unresolved: list[str] = []

    def walk(node: object, key: object = None) -> None:
        if isinstance(node, dict):
            for k, value in node.items():
                walk(k)
                walk(value, k)
        elif isinstance(node, list):
            for item in node:
                # A list inherits its parent key, so `on.workflow_call.inputs` and a
                # block-sequence `if:` are scanned under the same rule as a scalar one.
                walk(item, key)
        elif node is not None:
            names, bad = secret_refs(str(node), bare_expression=(key == "if"))
            found.update(names)
            if bad:
                unresolved.append(str(node).strip()[:120])

    walk(doc)

    out: list[str] = []
    # FAIL-CLOSED, and it comes first: a reference that names no secret cannot be compared
    # against a strict-equality allowlist at all, so reporting "clean" would be a lie.
    for expr in sorted(set(unresolved)):
        out.append(
            f"{name}: reads the `secrets` context in a form that names no secret: {expr!r}. "
            f"EXPECTED_RELEASE_SECRETS is a strict-equality pin of NAMES, and a dynamic or "
            f"whole-context read (`toJSON(secrets)`, `secrets[format(...)]`) cannot be checked "
            f"against it (SMA-602). Write `secrets.NAME` or `secrets['NAME']` instead."
        )
    for unexpected in sorted(found - set(EXPECTED_RELEASE_SECRETS)):
        out.append(
            f"{name}: references the secret {unexpected}, which is not in "
            f"EXPECTED_RELEASE_SECRETS. PyPI and npm authenticate through OIDC trusted "
            f"publishing (SMA-602); a secret here would mask a broken exchange rather than "
            f"fail. If this credential genuinely cannot be an OIDC exchange, add it to "
            f"EXPECTED_RELEASE_SECRETS deliberately, with a comment saying why."
        )
    if name == RELEASE_WORKFLOW_NAME:
        for missing in sorted(set(EXPECTED_RELEASE_SECRETS) - found):
            out.append(
                f"{name}: no longer references {missing}, which EXPECTED_RELEASE_SECRETS pins. "
                f"The pin has gone stale — re-baseline it deliberately."
            )
    return out


def _grants_scope(block: object, scope: str) -> bool | None:
    """Whether a `permissions:` block grants `scope` at `write`. None means "no block here".

    Three shapes GitHub accepts, and one deliberate omission. `write-all` grants everything.
    `read-all`, or any other string, grants nothing. A mapping grants exactly what it names —
    and, crucially, sets every scope it does NOT name to `none`, which is the whole reason V11
    exists. Anything else (a list, a number) is not a shape GitHub honours, so it grants
    nothing and the caller reds: fail-closed, this file's convention.
    """
    if block is None:
        return None
    if isinstance(block, str):
        return block.strip() == "write-all"
    if isinstance(block, dict):
        return str(block.get(scope, "")).strip() == "write"
    return False


def id_token_violations(doc: dict, name: str) -> list[str]:
    """V11: both OIDC publish jobs must still hold `id-token: write` (SMA-602 fix wave, F2).

    Scoped to RELEASE_WORKFLOW_NAME — see OIDC_PUBLISH_JOBS for why a called workflow must not
    inherit this rule. A job-level `permissions:` block WINS over the workflow-level one and sets
    every scope it omits to `none`, so the job block is consulted first and the workflow block is
    only the fallback for a job that declares none at all.
    """
    if name != RELEASE_WORKFLOW_NAME:
        return []
    out: list[str] = []
    jobs = doc.get("jobs") or {}
    workflow_grant = _grants_scope(doc.get("permissions"), ID_TOKEN_SCOPE)
    for jid in OIDC_PUBLISH_JOBS:
        job = jobs.get(jid)
        if not isinstance(job, dict):
            out.append(
                f"{name}: V11: no job named '{jid}' exists. V11 keys on that literal name, so "
                f"without this floor a rename would leave the OIDC grant unasserted."
            )
            continue
        grant = _grants_scope(job.get("permissions"), ID_TOKEN_SCOPE)
        if grant is None:
            grant = bool(workflow_grant)
        if not grant:
            out.append(
                f"{name}: V11: job '{jid}' does not grant `{ID_TOKEN_SCOPE}: write`. That is the "
                f"credential OIDC trusted publishing runs on (SMA-602). Without it the runner "
                f"sets no ACTIONS_ID_TOKEN_REQUEST_* variables, npm's oidc.js returns undefined "
                f"without throwing, and the publish dies ENEEDAUTH AFTER crates.io has "
                f"published. A job-level permissions: block sets every scope it omits to none, "
                f"so adding a narrower block is the same defect as deleting the grant."
            )
    # SMA-658 S1. The grant is scoped: a job outside OIDC_PUBLISH_JOBS that holds
    # id-token: write can run its own OIDC exchange against a registry or a publisher this rule
    # never audited for it. tag-<svc> only calls the tag API with an App token, so it must never
    # hold this grant.
    for jid, job in jobs.items():
        if jid in OIDC_PUBLISH_JOBS or not isinstance(job, dict):
            continue
        job_grant = _grants_scope(job.get("permissions"), ID_TOKEN_SCOPE)
        if job_grant is None:
            job_grant = bool(workflow_grant)
        if job_grant:
            out.append(
                f"{name}: V11: job '{jid}' grants `{ID_TOKEN_SCOPE}: write` but is not in "
                f"OIDC_PUBLISH_JOBS. Only a job that runs a trusted-publishing exchange may hold "
                f"this scope; add it to OIDC_PUBLISH_JOBS if that is now true, or drop the grant."
            )
    return out


def npm_floor_violations(doc: dict, name: str) -> list[str]:
    """V12: the npm >= 11.5.1 OIDC floor, pinned in BOTH workflows that carry it.

    See NPM_OIDC_FLOOR_LINES for what each pinned line closes and why this pin lives here rather
    than in ci/affected-graph/ci_targets.py. Applies only to NPM_OIDC_FLOOR_SUBJECTS: no other
    workflow provisions npm for a trusted-publishing exchange, and demanding these lines of one
    that does not would red a correct repository.

    Reads every job's step `run:` bodies from the PARSED document, so the pin is on EXECUTING
    text: a copy of a pinned line living only in a YAML comment cannot satisfy it.
    """
    if name not in NPM_OIDC_FLOOR_SUBJECTS:
        return []
    present: set[str] = set()
    for jid, job in (doc.get("jobs") or {}).items():
        if not isinstance(job, dict):
            continue
        for step in steps_of(job, f"{name}: job '{jid}'"):
            if not isinstance(step, dict):
                continue
            for line in str(step.get("run") or "").splitlines():
                present.add(line.strip())
    return [
        f"{name}: V12: the npm OIDC floor line {site!r} is gone. Both {' and '.join(
            NPM_OIDC_FLOOR_SUBJECTS)} carry this provisioning block, and nothing else pins "
        f"them to each other — lowering or deleting one copy alone used to keep `moon ci` "
        f"fully green (SMA-602). npm below 11.5.1 has no lib/utils/oidc.js at all, so the "
        f"publish would die ENEEDAUTH after crates.io has published. Restore the line in BOTH "
        f"workflows, or re-baseline NPM_OIDC_FLOOR_LINES deliberately."
        for site in NPM_OIDC_FLOOR_LINES if site not in present
    ]


def _environment_name(job: dict) -> str | None:
    """The environment's NAME — the field GitHub Actions actually gates on via required
    reviewers. `environment:` may be a plain string (the name itself) or a mapping with `name:`
    and `url:`. V8 fix round 1, Minor 4: a mapping with a `url:` but no `name:` (or an empty one)
    is not a named environment at all — GitHub rejects it outright — so it must not satisfy V8a."""
    env = job.get("environment")
    if isinstance(env, str):
        env = env.strip()
        return env or None
    if isinstance(env, dict):
        raw_name = env.get("name")
        if isinstance(raw_name, str) and raw_name.strip():
            return raw_name.strip()
    return None


# V13 (SMA-658). The Docker Hub token is the one long-lived publish credential in this repository.
# V10 pins WHICH secret names may appear; V13 pins WHERE one may appear. Without it, V10 accepts
# the token in any job of the release file.
SCOPED_SECRET = "DOCKERHUB_TOKEN"
SCOPED_SECRET_ENVIRONMENT = "release-images"
SCOPED_SECRET_JOBS = frozenset(f"publish-images-{service}" for service in CHAIN_APPROVALS)


def _scoped_secret_referenced(names: set[str]) -> bool:
    """SMA-658 Task 8 fix round 1. One casefold comparison, shared by both
    `credential_scope_violations` arms below, so a future edit to how a secret name is matched
    changes it once."""
    return SCOPED_SECRET.casefold() in {n.casefold() for n in names}


def credential_scope_violations(doc: dict, name: str) -> list[str]:
    """V13. DOCKERHUB_TOKEN only in a `release-images` job, and that environment only on a
    publish job.

    Environment names and secret names are both compared CASE-FOLDED, because GitHub treats both
    case-insensitively: a `Release-Images` job reaches the same secrets as `release-images`, and
    `secrets.dockerhub_token` reads the same value as `secrets.DOCKERHUB_TOKEN`. An `environment:`
    built from an expression fails closed — this file cannot resolve it, and an unresolvable
    environment must never satisfy a scoping rule.

    This runs over EVERY workflow file, not only release.yml: any workflow with a `main` trigger
    could name the same environment and read the same secret.
    """
    out: list[str] = []
    # I4 (SMA-658 fix round 1). A WORKFLOW-LEVEL env: block reaches every job through the `env`
    # context — UNGATED_JOBS members included — and nothing can scope a workflow-level env: to
    # one job the way a job's own environment: does. `check_main`'s own workflow-level env: scan
    # (at its `publish_credential_violations({"env": doc.get("env") or {}}, ...)` call) already
    # covers V10 the same way; V13 needs the identical scan, or a secret hoisted from a job's env:
    # up to the workflow root would silently escape this rule.
    names, _ = secret_refs(
        yaml.safe_dump({"env": doc.get("env") or {}}, width=10**9, default_flow_style=False))
    if _scoped_secret_referenced(names):
        out.append(f"{name}: V13: the workflow-level env: reads {SCOPED_SECRET}. That scope "
                   f"reaches every job in the file, including one UNGATED_JOBS exempts from the "
                   f"release gate, and nothing can scope it to a single job from there. Move the "
                   f"reference into one of {sorted(SCOPED_SECRET_JOBS)}'s own env:.")
    jobs = doc.get("jobs")
    if not isinstance(jobs, dict):
        return out
    for jid, job in jobs.items():
        if not isinstance(job, dict):
            continue
        raw_env = job.get("environment")
        raw_text = raw_env if isinstance(raw_env, str) else str(
            raw_env.get("name") if isinstance(raw_env, dict) else "")
        if "${{" in raw_text:
            out.append(f"{name}: V13: job '{jid}' builds its environment: from an expression "
                       f"({raw_text!r}). This guard cannot resolve it, so the scoping rule for "
                       f"{SCOPED_SECRET} cannot be checked. Name the environment literally.")
            continue
        env_name = (_environment_name(job) or "").casefold()
        # S14 (SMA-658): the default 80-column fold can insert a newline inside a `${{ ... }}`
        # span for a long secret name, which `_EXPR_SPAN`'s `re.S` would then misparse. PyYAML
        # only folds at a space, so today's names survive — but the next one might not.
        names, _ = secret_refs(yaml.safe_dump(job, width=10**9, default_flow_style=False))
        if _scoped_secret_referenced(names) and env_name != SCOPED_SECRET_ENVIRONMENT:
            out.append(f"{name}: V13: job '{jid}' reads {SCOPED_SECRET} but its environment is "
                       f"{env_name or '(none)'!r}, not {SCOPED_SECRET_ENVIRONMENT!r}. That "
                       f"environment is the only thing that scopes the token to one job.")
        if env_name == SCOPED_SECRET_ENVIRONMENT and jid not in SCOPED_SECRET_JOBS:
            out.append(f"{name}: V13: job '{jid}' names the {SCOPED_SECRET_ENVIRONMENT!r} "
                       f"environment, but only {sorted(SCOPED_SECRET_JOBS)} may. Every job that "
                       f"names it can read {SCOPED_SECRET}.")
    return out


# V14 (SMA-658). A CAPABILITY rule, not a spelling rule. The marker list can only ever catch a
# command someone already thought of; a job that HOLDS a write capability can publish with a tool
# nobody listed, a `with: push: true`, or a command inside a script. So the capability itself must
# sit behind an approval.
# M2 (SMA-658 fix round 1): "contents" is deliberately NOT a member — the loop below would
# `continue` past it immediately, so listing it here would be decorative. `contents: write` alone
# is not a registry capability; see the App-token arm further down for the one shape where
# `contents: write` DOES matter (minting a token that carries it).
WRITE_SCOPES = ("packages", "id-token", "attestations")
CAPABILITY_ENVIRONMENTS = ("release-images", "release-publish")
_APP_TOKEN_ACTION = "actions/create-github-app-token"


def _holds_write_capability(job: dict, workflow_perms: object = None) -> str | None:
    """The capability this job holds, or None. The reason is returned for the message.

    S13 (SMA-658): a job-level `permissions:` block always wins — and, per GitHub's own semantics,
    sets every scope it does not name to `none` — so the workflow-level block is consulted only
    when the job declares none at all. This is the same fallback `id_token_violations` already
    applies; without it, a workflow-level `packages: write` would grant every job that declares no
    block of its own, invisibly to V14.
    """
    perms = job.get("permissions")
    if perms is None:
        perms = workflow_perms
    if isinstance(perms, dict):
        for scope in WRITE_SCOPES:
            if perms.get(scope) == "write":
                return f"permissions.{scope}: write"
    if isinstance(perms, str) and perms.strip() == "write-all":
        return "permissions: write-all"
    env_name = (_environment_name(job) or "").casefold()
    if env_name in CAPABILITY_ENVIRONMENTS:
        return f"environment: {env_name}"
    for step in steps_of(job, "a job"):
        if not isinstance(step, dict):
            continue
        uses = str(step.get("uses") or "")
        with_block = step.get("with")
        if _APP_TOKEN_ACTION in uses and isinstance(with_block, dict) \
                and with_block.get("permission-contents") == "write":
            return "an App token with contents: write"
    return None


def capability_violations(jobs: dict, workflow_perms: object, name: str) -> list[str]:
    """V14. Every job that holds a publish capability sits behind its chain's approval."""
    out: list[str] = []
    for jid, job in jobs.items():
        if not isinstance(job, dict) or jid in UNGATED_JOBS:
            continue
        reason = _holds_write_capability(job, workflow_perms)
        if reason is None:
            continue
        approval = approval_for_job(jid)
        if approval not in gated_path_jobs(jid, jobs):
            out.append(f"{name}: V14: job '{jid}' holds {reason}, but '{approval}' is not on its "
                       f"needs: path. A job with that capability can reach a registry with a tool "
                       f"no marker list names, so the capability itself must sit behind the gate.")
    return out


def approval_boundary_violations(jobs: dict, name: str) -> list[str]:
    """V8a/b/c. The approval gate is the ONE human checkpoint; everything downstream of it is
    irreversible. V8a is the floor (without it the rest of V8 passes vacuously); V8b asserts
    nothing upstream of the gate may publish; V8c asserts every publisher IS downstream of it —
    the direction V8b alone cannot cover, since deleting `approve-release` from a publishing
    job's needs: satisfies V8b trivially (there is nothing left upstream of the gate to check).

    Both V8b and V8c here are STEPS-shaped only (via job_publishes, which reads `steps:`). A
    job-level `uses:` publisher — the shape `wheels` and `prebuild` already use — is invisible to
    job_publishes and is covered separately by callee_boundary_violations (V8d), which needs the
    filesystem this function deliberately does not touch (fix round 1, Critical 1).

    SMA-658: the rule is now PER CHAIN. Each service image chain carries its own approval job
    (approval_for_job), separate from the kernel's `approve-release`. A kernel approval must not
    authorise an image push, and an image approval must not authorise a crates.io publish, so V8a
    is checked once per approval job this file actually uses, V8b once per approval job's own
    upstream path, and V8c resolves each publisher's OWN chain's approval rather than the single
    kernel one. A file with no image chain — every fixture built on _OK_MAIN — exercises only the
    kernel approval, exactly as before."""
    out: list[str] = []
    # V8a. Every approval job that the file actually uses must exist and must name an environment.
    # A chain's approval job is only required when that chain has a job in this file.
    required = {APPROVAL_JOB}
    for jid in jobs:
        required.add(approval_for_job(jid))
    for approval in sorted(required):
        gate = jobs.get(approval)
        if not isinstance(gate, dict):
            if approval == APPROVAL_JOB:
                return [f"{name}: V8a: no job named '{APPROVAL_JOB}' exists. Every other clause "
                        f"of V8 is defined relative to it, so without it this verdict would pass "
                        f"vacuously."]
            out.append(f"{name}: V8a: no job named '{approval}' exists, but a job of its chain "
                       f"does. Each service chain carries its own approval.")
            continue
        env_name = _environment_name(gate)
        if not env_name:
            out.append(f"{name}: V8a: job '{approval}' declares no NAMED environment:. The pause "
                       f"that makes it a gate comes from that named environment's required "
                       f"reviewers; a missing environment:, or one with no name:, is an ordinary "
                       f"job that always succeeds.")
        elif env_name.casefold() != APPROVAL_ENVIRONMENT.casefold():
            out.append(f"{name}: V8a: job '{approval}' declares environment '{env_name}', not "
                       f"'{APPROVAL_ENVIRONMENT}'. Spec § 7.1 pins every approval job to this "
                       f"one environment; a differently named environment might carry no "
                       f"required reviewers, or a reviewer set the release process never "
                       f"intended.")

    # V8b. Nothing upstream of an approval job may publish.
    for approval in sorted(required):
        if not isinstance(jobs.get(approval), dict):
            continue
        for jid in sorted(gated_path_jobs(approval, jobs)):
            job = jobs.get(jid)
            if not isinstance(job, dict) or not job_publishes(job, f"{name}: job '{jid}'"):
                continue
            if jid == approval:
                out.append(f"{name}: V8b: job '{approval}' IS an approval gate and contains a "
                           f"step that can reach a registry. The gate itself must never publish "
                           f"— move the step to a job downstream of it.")
            else:
                out.append(f"{name}: V8b: job '{jid}' runs upstream of '{approval}' and contains "
                           f"a step that can reach a registry. That publishes before any human "
                           f"approves. Add --dry-run, or move the step downstream of the gate.")

    # V8c. Every publisher must sit downstream of ITS OWN chain's approval job.
    for jid, job in jobs.items():
        if not isinstance(job, dict) or not job_publishes(job, f"{name}: job '{jid}'"):
            continue
        approval = approval_for_job(jid)
        if approval not in gated_path_jobs(jid, jobs):
            out.append(f"{name}: V8c: job '{jid}' can reach a registry, but '{approval}' is "
                       f"not on its needs: path. It would publish without passing the gate that "
                       f"owns its chain.")

    seen: set[str] = set()
    deduped = [v for v in out if not (v in seen or seen.add(v))]
    return deduped


def chain_scope_violations(jobs: dict, name: str) -> list[str]:
    """V8e (SMA-658 fix round 2 review, I1). V8b/V8c prove every publish step sits downstream of
    SOME approval gate; neither asks WHICH gate. MEASURED: inserting `run: cargo publish -p
    paigasus-iam` into `publish-images-iam` left the guard at exit 0 — the job already sits
    downstream of `approve-images-iam`, so V8c is satisfied, but that gate is an IMAGE approval
    and letting it authorise a crates.io publish contradicts the invariant CHAIN_APPROVALS'
    own comment states and spec § 7.1: an image approval must not authorise a crates.io publish.

    A job whose `approval_for_job` resolves to a CHAIN approval (one of CHAIN_APPROVALS' values,
    never the kernel APPROVAL_JOB) may reach a registry only through the container/tag marker
    class. A PACKAGE_PUBLISH_MARKERS match on such a job is a violation regardless of where the
    job sits relative to any gate — V8b/V8c already proved the gate exists; this proves it is the
    RIGHT one.
    """
    out: list[str] = []
    for jid, job in jobs.items():
        if not isinstance(job, dict):
            continue
        approval = approval_for_job(jid)
        if approval == APPROVAL_JOB:
            continue
        if job_publishes(job, f"{name}: job '{jid}'", pattern=_PACKAGE_PUBLISH_RE):
            out.append(
                f"{name}: V8e: job '{jid}' is gated by the chain approval '{approval}', not the "
                f"kernel gate '{APPROVAL_JOB}'. It contains a step matching a package-registry "
                f"publish marker (cargo, npm, yarn, pypi, napi, maturin, a Python package manager or release-plz). A chain "
                f"approval authorises only that chain's own container publish; a package publish "
                f"must sit behind '{APPROVAL_JOB}' instead."
            )
    seen: set[str] = set()
    return [v for v in out if not (v in seen or seen.add(v))]


# V15 (SMA-688). Every publish-images-<key> job must HOLD the three grants its steps use. V14 only
# forbids a write grant upstream of an approval; nothing required the grants to exist. Without
# `packages: write` the GHCR push fails. Without `id-token: write` cosign and both attest steps
# fail. Without `attestations: write` attest-build-provenance fails AFTER the GHCR push, so the
# chain stops with a pushed and unattested image. A job-level permissions: block sets every scope
# it omits to none, so the workflow-level block counts only for a job that declares none.
PUBLISH_JOB_GRANTS = ("packages", "id-token", "attestations")


def publish_grant_violations(doc: dict, name: str) -> list[str]:
    """V15. Applies to every document, so FIXTURES rows can reach it. A missing job is V11's and
    V16's concern, not this rule's."""
    out: list[str] = []
    jobs = doc.get("jobs") or {}
    workflow_perms = doc.get("permissions")
    for service in CHAIN_APPROVALS:
        jid = f"publish-images-{service}"
        job = jobs.get(jid)
        if not isinstance(job, dict):
            continue
        for scope in PUBLISH_JOB_GRANTS:
            grant = _grants_scope(job.get("permissions"), scope)
            if grant is None:
                grant = bool(_grants_scope(workflow_perms, scope))
            if not grant:
                out.append(f"{name}: V15: job '{jid}' does not grant `{scope}: write`. Its steps "
                           f"need it: the GHCR push, cosign or an attest step fails without it, "
                           f"and attest-build-provenance fails only after the image is pushed.")
    return out


# V16 (SMA-688). The registry agreement. ci/images/chains.toml names every image chain once (spec
# D10). This file keeps CHAIN_APPROVALS, and release.yml keeps the chain jobs, the plan outputs
# and the image names. Three hand-written copies drift unless one rule holds them equal.
CHAIN_REGISTRY_PATH = Path("ci/images/chains.toml")


def load_chain_registry(path: Path) -> dict[str, dict[str, str]]:
    """key -> {ghcr, hub}. FAIL-CLOSED, this file's convention: anything unreadable is infra."""
    try:
        with path.open("rb") as fh:
            data = tomllib.load(fh)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        infra(f"cannot read the chain registry {path}: {exc}")
    chains = data.get("chain")
    if not isinstance(chains, dict) or not chains:
        infra(f"{path} has no [chain.<key>] table")
    out: dict[str, dict[str, str]] = {}
    for key, entry in chains.items():
        if not isinstance(entry, dict) or not all(
                isinstance(entry.get(field), str) and entry.get(field) for field in ("ghcr", "hub")):
            infra(f"{path}: [chain.{key}] needs string ghcr and hub values")
        out[key] = {"ghcr": entry["ghcr"], "hub": entry["hub"]}
    return out


def registry_violations(doc: dict, name: str, registry: dict[str, dict[str, str]]) -> list[str]:
    """V16a-c: the keys, the plan outputs, the chain jobs and the image names agree with the
    registry. main() calls it for RELEASE_WORKFLOW_NAME only, with the real registry."""
    out: list[str] = []
    if set(CHAIN_APPROVALS) != set(registry):
        out.append(f"{name}: V16: CHAIN_APPROVALS names {sorted(CHAIN_APPROVALS)}, but "
                   f"{CHAIN_REGISTRY_PATH} names {sorted(registry)}. Add or remove a chain in "
                   f"both, in one commit.")
    jobs = doc.get("jobs") or {}
    plan = jobs.get(PLAN_JOB)
    outs = plan.get("outputs") if isinstance(plan, dict) else None
    outs = outs if isinstance(outs, dict) else {}
    for key, entry in registry.items():
        for output in (f"skip_{key}", f"version_{key}"):
            if output not in outs:
                out.append(f"{name}: V16: job '{PLAN_JOB}' declares no outputs.{output}, but "
                           f"{CHAIN_REGISTRY_PATH} names the chain '{key}'. The chain would read "
                           f"an empty string.")
        for prefix in _CHAIN_JOB_PREFIXES:
            jid = f"{prefix}{key}"
            if not isinstance(jobs.get(jid), dict):
                out.append(f"{name}: V16: no job named '{jid}' exists, but {CHAIN_REGISTRY_PATH} "
                           f"names the chain '{key}'.")
        pub = jobs.get(f"publish-images-{key}")
        env = pub.get("env") if isinstance(pub, dict) else None
        env = env if isinstance(env, dict) else {}
        for var, field in (("GHCR_IMAGE", "ghcr"), ("HUB_IMAGE", "hub")):
            if isinstance(pub, dict) and env.get(var) != entry[field]:
                out.append(f"{name}: V16: job 'publish-images-{key}' sets {var} to "
                           f"{env.get(var)!r}, but {CHAIN_REGISTRY_PATH} names {entry[field]!r}.")
    return out


def chain_service_violations(jobs: dict, name: str) -> list[str]:
    """V16d: each chain job's env.SERVICE equals the key in its job id. Every step of a chain reads
    SERVICE, so a wrong value builds, downloads or tags another chain's image under this chain's
    approval. release.yml must declare SERVICE; another document may omit it (the fixtures)."""
    out: list[str] = []
    for key in CHAIN_APPROVALS:
        for prefix in _CHAIN_JOB_PREFIXES:
            jid = f"{prefix}{key}"
            job = jobs.get(jid)
            if not isinstance(job, dict):
                continue
            env = job.get("env")
            service = env.get("SERVICE") if isinstance(env, dict) else None
            if service is None and name != RELEASE_WORKFLOW_NAME:
                continue
            if service != key:
                out.append(f"{name}: V16: job '{jid}' sets env.SERVICE to {service!r}, not "
                           f"{key!r}. Every step of the chain reads SERVICE, so a wrong value "
                           f"handles another chain's image behind this chain's approval.")
    return out


# V16e (SMA-688). No rule pinned which key each chain job's env.VERSION reads.
# `publish-images-<key>` and `tag-<key>` set env.VERSION from `needs.plan.outputs.version_<key>`.
# V16d checks env.SERVICE. V9c and V9e check that plan wires outputs.version_<key> to the
# decision step. Nothing checked what the CONSUMER reads.
#
# A copy-pasted `version_iam` in `tag-iam-console`'s env: would tag every console release with
# the kernel's version, forever and silently. All four chain versions were 0.1.0 at SMA-688, so
# the wrong key still printed the right number. This rule pins the literal, the same way
# SERVICE_PLAN_GATE_EXPRS does above. It accepts one whitespace variant, an extra space around
# `${{ }}`. It accepts nothing else.
VERSION_ENV_EXPRS: dict[str, frozenset[str]] = {
    service: frozenset({
        f"needs.{PLAN_JOB}.outputs.version_{service}",
        "${{ " + f"needs.{PLAN_JOB}.outputs.version_{service}" + " }}",
    })
    for service in CHAIN_APPROVALS
}


def chain_version_env_violations(jobs: dict, name: str) -> list[str]:
    """V16e. Each chain's publish-images-<key> and tag-<key> jobs must set env.VERSION to their
    own key's plan output, never a sibling's. release.yml must declare VERSION. Another
    document may omit it, such as a fixture; chain_service_violations gives env.SERVICE the
    same tolerance."""
    out: list[str] = []
    for key in CHAIN_APPROVALS:
        accepted = VERSION_ENV_EXPRS[key]
        for prefix in ("publish-images-", "tag-"):
            jid = f"{prefix}{key}"
            job = jobs.get(jid)
            if not isinstance(job, dict):
                continue
            env = job.get("env")
            version = env.get("VERSION") if isinstance(env, dict) else None
            if version is None and name != RELEASE_WORKFLOW_NAME:
                continue
            version_norm = version.strip() if isinstance(version, str) else version
            if version_norm not in accepted:
                out.append(f"{name}: V16: job '{jid}' sets env.VERSION to {version!r}, expected "
                           f"one of {sorted(accepted)!r}. A copy-pasted sibling key here tags or "
                           f"publishes this chain's image with another chain's version, "
                           f"permanently and silently, since every chain's version is identical "
                           f"today.")
    return out


# V17 (SMA-688 D11). A chain job downloads its artifacts by EXACT name. `pattern: image-iam-*`
# also matches `image-iam-console-*`, because `iam` is a string prefix of `iam-console`. A
# download with no `name:` at all fetches every artifact of the run.
_DOWNLOAD_ARTIFACT_ACTION = "actions/download-artifact"


def chain_download_violations(jobs: dict, name: str) -> list[str]:
    out: list[str] = []
    for jid, job in jobs.items():
        if not isinstance(job, dict) or approval_for_job(jid) == APPROVAL_JOB:
            continue
        for step in steps_of(job, f"{name}: job '{jid}'"):
            if not isinstance(step, dict) or _DOWNLOAD_ARTIFACT_ACTION not in str(step.get("uses") or ""):
                continue
            with_block = step.get("with")
            with_block = with_block if isinstance(with_block, dict) else {}
            if "pattern" in with_block:
                out.append(f"{name}: V17: job '{jid}' downloads artifacts with a `pattern:` "
                           f"({with_block['pattern']!r}). A chain key can be a string prefix of "
                           f"another chain's key; download each artifact by its exact `name:`.")
            elif not with_block.get("name"):
                out.append(f"{name}: V17: job '{jid}' downloads artifacts without a `name:`. That "
                           f"fetches every artifact of the run, other chains' archives included.")
    return out


@dataclass(frozen=True)
class StepAllowlist:
    """One row of the step-allowlist engine (SMA-735 D5). A row names its jobs and the actions,
    command words, shell keywords, command prefixes, step keys, env names, working directories
    and `with:` keys that those jobs may use. The engine checks each row on its own and never
    merges the sets of two rows. Every message starts with `<file>: <rule>: ` and ends with
    `hint`. The rules for every row: no workflow-level `defaults:` or `env:`, no job key in
    UNGATED_JOB_BANNED_KEYS (except an `env:` that matches the row's `job_env_values`), no step
    `shell:`. See README L43 and L44."""

    rule: str
    subject: str
    jobs: tuple[str, ...]
    actions: frozenset[str]
    commands: frozenset[str]
    keywords: frozenset[str]
    prefixes: tuple[str, ...]
    step_keys: frozenset[str]
    env_names: frozenset[str]
    workdirs: frozenset[str]
    with_keys: dict[str, frozenset[str]]
    hint: str
    # SMA-735 V20. A segment whose words equal one of these tuples exactly is allowed.
    exact: tuple[tuple[str, ...], ...] = ()
    # SMA-735 V19. ((leading words, flag), ...): a segment that starts with the leading words
    # must carry the flag as one plain word (see _required_flag_verdict).
    required_flags: tuple[tuple[tuple[str, ...], str], ...] = ()
    # SMA-735. Refuse a lone `&`: the step can end before the background command does.
    refuse_background: bool = False
    # SMA-735 final review. None: the row does not check redirections (V18, unchanged). A tuple:
    # a segment with `<` or `>` must end in one of these texts and hold no other `<` or `>`.
    # A write to $GITHUB_ENV or $GITHUB_PATH changes what a later step runs (BASH_ENV, a
    # `cargo` earlier on PATH), and a write to a file such as rs/.cargo/config.toml changes
    # what cargo runs.
    redirects: tuple[str, ...] | None = None
    # The only job-level `env:` that the row permits: each name with its exact value. An empty
    # table bans every job-level `env:`.
    job_env_values: dict[str, str] = dataclass_field(default_factory=dict)


# V18 (SMA-684). Every UNGATED_JOBS member (today only release-pr) can read the App private key:
# the runner receives every secret a job references when the job starts, so code in ANY step of
# the job can read it, not only a step with a token in its env:. So no step of such a job may
# compile, or run a build script, a proc macro, or an npm or Python installer lifecycle or install script
# (spec A1). This is an ALLOWLIST (spec D4): a new tool reds until someone adds it here, with a
# reason, after the job's trust in it is reviewed. The spec's §4.1 lists the tools it trusts.
UNGATED_JOB_ACTIONS = frozenset({
    "actions/create-github-app-token",
    "actions/checkout",
    "moonrepo/setup-toolchain",
})
UNGATED_JOB_COMMANDS = frozenset({"set", "echo", "printf", "[", "exit", "jq", "git"})
# Shell keywords are NOT command words. They are stripped, and the word after them is checked:
# as allowed words, `if cargo build; then` and `then cargo build` passed (plan Review Focus 2).
UNGATED_JOB_KEYWORDS = frozenset({"if", "then", "else", "elif", "fi", "!"})
UNGATED_JOB_PREFIXES = (
    "proto install release-plz",
    "moon setup",
    "release-plz release-pr",
    "bash ci/version-lockstep/run.sh --write",
)
# Job keys that run code (container:, services:) or change how every run: step runs (defaults:).
UNGATED_JOB_BANNED_KEYS = ("container", "services", "defaults", "env", "uses")
V18_HINT = ("The release-pr job can read the App private key, so it may run only the tools on "
            "V18's allowlist (docs/superpowers/specs/2026-10-04-sma-684-release-pr-stamp-token-"
            "isolation-design.md, section 5.6).")


# Bash breaks lines only on \n and treats only space and tab as blanks. Python reads many more
# characters as line breaks or blanks, so V18 refuses any run: block that holds one (T7-R6).
# T7-R7: that is every str.isspace() character other than space, tab and newline (U+3000,
# U+2000-U+200A, U+205F, U+1680 and more). U+FEFF is not isspace() and bash reads it as a word
# character, the same as V18 now does, but it is invisible in a diff, so V18 refuses it too.
# Other non-ASCII text stays allowed: the real job's echo text holds an em dash.
_V18_CONTROL_RE = re.compile("[\x00-\x08\x0b-\x1f\x7f\x85\xa0\\u2028\\u2029\\ufeff]")
_V18_BLANKS = " \t"


def _v18_bad_char(run_text: str) -> str | None:
    """The first character of `run_text` that bash and Python read differently, if any."""
    for c in run_text:
        if _V18_CONTROL_RE.match(c) or (c.isspace() and c not in " \t\n"):
            return c
    return None


def _v18_logical_lines(run_text: str) -> tuple[list[str], str | None]:
    r"""The run: text as V18 reads it, and a reason to refuse it, if any (controller rulings T7-R4
    T7-R6 and T7-R7). The text is split on `\n` only. A control character other than tab and
    newline, every other str.isspace() character, and U+FEFF are refused: bash blanks are only
    space and tab, so bash and Python disagree on them.
    A `#` is allowed only as the first blank-stripped character of a physical line that does NOT
    continue the line before it, and such a comment line must not end in a backslash. Any other
    `#` is refused, quotes included. A comment line is dropped. A line joins the next one only
    when it ends in an ODD number of backslashes, and then the two join with NOTHING between
    them, as in bash (`$\` newline `(x)` is `$(x)`)."""
    bad = _v18_bad_char(run_text)
    if bad is not None:
        return [], (f"the run text holds the character U+{ord(bad):04X}, which bash and Python "
                    f"read differently (bash blanks are only space and tab)")
    out: list[str] = []
    buf = ""
    continued = False
    for raw in run_text.split("\n"):
        if not continued and raw.lstrip(" \t").startswith("#"):
            if raw.rstrip(" \t").endswith("\\"):
                return [], f"the comment line {raw.strip(_V18_BLANKS)!r} ends in a backslash"
            continue
        if "#" in raw:
            return [], (f"the line {raw.strip(_V18_BLANKS)!r} has a `#` that is not the start "
                        f"of a comment line; V18 does not read comments inside a command")
        trailing = len(raw) - len(raw.rstrip("\\"))
        continued = trailing % 2 == 1
        if continued:
            buf += raw[:-1]
            continue
        out.append(buf + raw)
        buf = ""
    if buf:
        out.append(buf)
    return out, None


# A whole line that is exactly `NAME="$(...)"` (controller ruling T7-R6), for example
# `OUT="$(release-plz release-pr --output json)"`. Its inside is checked as a command line.
_V18_WRAP_RE = re.compile(r'[A-Za-z_][A-Za-z0-9_]*="\$\((.*)\)"')
# A leading `NAME=value` word as bash reads it (T7-R7). Bash blanks are only space and tab, so a
# value ends at `[ \t]`, never at `\s`. A backslash may escape a `"` inside double quotes, so the
# double-quoted form skips `\.`; an unquoted value may not hold a backslash at all (`A=x\ echo`
# is ONE word to bash), so that shape does not match and its command word `A=x\` reds.
_V18_ASSIGN_RE = re.compile(
    r"""[A-Za-z_][A-Za-z0-9_]*=("(?:[^"\\]|\\.)*"|'[^']*'|[^ \t"'\\]*)(?=[ \t]|$)""")
_V18_DOLLAR_QUOTES = ("$'", '$"')
# The words `set` may take in an UNGATED_JOBS member: short flags from e, u, o, x and v, and the
# `-o` names that match them. `set -euo pipefail` is what the real job runs.
_V18_SET_WORD_RE = re.compile(r"[-+][euoxv]+|pipefail|errexit|nounset|xtrace|verbose")
_V18_WORD_SPLIT_RE = re.compile(r"[ \t]+")
_V18_SUBST_MARKERS = ("$(", "`", "<(", ">(")


def v18_split(text: str, seps: list[str] | None = None) -> tuple[list[str], str | None]:
    """Split one logical line into command segments on UNQUOTED `;`, `&`, `|`, `&&`, `||` and
    `|&`. Tracks single quotes, double quotes and backslash escapes. An `&` that belongs to a
    redirection (`>&2`, `2>&1`, `<&`, `&>`) does not split. A line with an unterminated quote is
    refused. Not a shell parser: it knows no heredoc, no `$(( ))` and no brace group.
    When seps is a list, each separator found is appended to it (SMA-735 V19 and V20 refuse a lone `&`)."""
    segs: list[str] = []
    cur: list[str] = []
    quote = ""
    i, n = 0, len(text)
    while i < n:
        c = text[i]
        if quote == "'":
            cur.append(c)
            if c == "'":
                quote = ""
            i += 1
            continue
        if c == "\\":
            cur.append(text[i:i + 2])
            i += 2
            continue
        if quote == '"':
            cur.append(c)
            if c == '"':
                quote = ""
            i += 1
            continue
        if c in "'\"":
            quote = c
            cur.append(c)
            i += 1
            continue
        if c in ";|&":
            if c == "&" and ((i > 0 and text[i - 1] in "<>") or text[i + 1:i + 2] == ">"):
                cur.append(c)
                i += 1
                continue
            width = 2 if text[i:i + 2] in ("&&", "||", "|&") else 1
            if seps is not None:
                seps.append(text[i:i + width])
            segs.append("".join(cur))
            cur = []
            i += width
            continue
        cur.append(c)
        i += 1
    if quote:
        return [], "the line has an unterminated quote"
    segs.append("".join(cur))
    return [seg for seg in segs if seg.strip(_V18_BLANKS)], None


def _v18_unquoted_paren(text: str) -> bool:
    """True when `text` holds a `(` or `)` outside single and double quotes. A `)` there could
    close the opening `$(` early, so the last `)` of the line would not be the matching one."""
    quote = ""
    for c in text:
        if quote:
            if c == quote:
                quote = ""
        elif c in "'\"":
            quote = c
        elif c in "()":
            return True
    return False


def v18_line_segments(line: str, seps: list[str] | None = None) -> tuple[list[str], str | None]:
    """The command segments of one logical line for V18, and a reason to refuse the line, if any.
    command_segments is not used (see README L43). A line that is one `NAME="$(...)"` is
    unwrapped first. Then `$(`, a backtick, `<(` and `>(` are refused anywhere, quotes included:
    fail closed, so `echo '$(x)'` reds."""
    text = line.strip(_V18_BLANKS)
    # T7-R8: v18_split does not parse ANSI-C (`$'...'`) or locale (`$"..."`) quoting. Inside
    # `$'...'` bash reads `\'` as a quote character, so a `;` that V18 sees as quoted can be a
    # real separator. Fail closed, like `$(`: refuse both anywhere on the line, quotes included.
    for mark in _V18_DOLLAR_QUOTES:
        if mark in line:
            return [], (f"ANSI-C or locale quoting ({mark!r}), which V18 does not parse, so "
                        f"it refuses it")
    m = _V18_WRAP_RE.fullmatch(text)
    if m:
        text = m.group(1)
        if "\\" in text:
            return [], "a backslash inside a wrapped command substitution"
        if _v18_unquoted_paren(text):
            return [], "an unquoted parenthesis inside a wrapped command substitution"
    for mark in _V18_SUBST_MARKERS:
        if mark in text:
            return [], f"a substitution ({mark!r})"
    return v18_split(text, seps)


def _required_flag_verdict(text: str, tail: list[str], lead: tuple[str, ...], flag: str) -> str | None:
    """SMA-735 V19. The reason a segment that runs `lead` does not pass `flag` as one plain word,
    or None. Fail closed: a quote, a backslash or a `$` anywhere in such a segment can change
    the words that bash passes, so the segment is refused rather than read. A word after `--`
    is not a flag."""
    cmd = " ".join(lead)
    if any(c in text for c in "'\"\\$"):
        return (f"`{cmd}` with a quote, a backslash or a `$` in the same command; write its flags "
                f"as plain words, so the guard can read {flag}")
    if "--" in tail:
        tail = tail[:tail.index("--")]
    if any(w.startswith(flag + "=") for w in tail):
        return f"`{cmd}` with `{flag}=…`; only the plain word {flag} is accepted"
    if flag not in tail:
        return f"`{cmd}` without {flag}"
    return None


# SMA-735 N1. A row with `redirects` refuses every assignment to a GITHUB_* name. An assignment such
# as `GITHUB_OUTPUT=$GITHUB_ENV` makes the allowed `>> "$GITHUB_OUTPUT"` write to another file.
_GITHUB_ASSIGN_WHY = ("an assignment to a GITHUB_* name. It can make a write to $GITHUB_OUTPUT go to "
                      "$GITHUB_ENV, $GITHUB_PATH or a file")


def segment_verdict(segment: str, row: StepAllowlist) -> str | None:
    """None when one command segment may run in a job of `row`, else the reason it may not.
    Leading variable assignments are removed; then the row's shell keywords; then the rest must
    start with one of the row's command prefixes or command words. Substitutions never reach
    here: v18_line_segments refuses them. Not a shell parser: see README L43.

    An assignment before a command word puts the variable into that command's environment, so
    `BASH_ENV=./x.sh bash ci/version-lockstep/run.sh --write` and `GIT_EXTERNAL_DIFF=./x git diff`
    run code. Such a segment is refused; a segment of assignments only stays allowed. `set` may
    use only the flags in _V18_SET_WORD_RE: `-a` (allexport) and `-k` export later assignments."""
    s = segment.strip(_V18_BLANKS)
    assigned = False
    while True:
        m = _V18_ASSIGN_RE.match(s)
        if not m:
            break
        assigned = True
        if row.redirects is not None and s.startswith("GITHUB_"):
            return _GITHUB_ASSIGN_WHY
        s = s[m.end():].lstrip(_V18_BLANKS)
    if row.redirects is not None and any(c in s for c in "<>"):
        tail = next((r for r in row.redirects if s.endswith(r)), "")
        if not tail or any(c in s[:len(s) - len(tail)] for c in "<>"):
            allowed = " or ".join(repr(r) for r in row.redirects) or "none"
            return (f"a redirection; this row allows only {allowed}. A write to $GITHUB_ENV, "
                    f"$GITHUB_PATH or a file can change what a later command runs")
    words = [w for w in _V18_WORD_SPLIT_RE.split(s) if w]
    if assigned and words:
        return (f"an assignment before the command word {words[0]!r} puts the variable into that "
                f"command's environment")
    while words and words[0] in row.keywords:
        words = words[1:]
    if not words:
        return None
    if words[0] == "set":
        for w in words[1:]:
            if not _V18_SET_WORD_RE.fullmatch(w):
                return (f"`set` with {w!r}, which is not on the allowlist (`-a`, `-o allexport` and "
                        f"`-k` export later assignments)")
    for lead, flag in row.required_flags:
        if tuple(words[:len(lead)]) == lead:
            why = _required_flag_verdict(s, words[len(lead):], lead, flag)
            if why:
                return why
    if tuple(words) in row.exact:
        return None
    rest = " ".join(words)
    for prefix in row.prefixes:
        if rest == prefix or rest.startswith(prefix + " "):
            return None
    if words[0] in row.commands:
        return None
    return f"the command word {words[0]!r} is not on the allowlist"


# Step keys, env names and per-action `with:` keys that V18 lets through: derived from the real
# release-pr job (controller ruling T7-R1). Anything else can change what runs (BASH_ENV,
# NODE_OPTIONS, LD_PRELOAD, RUSTC_WRAPPER, a checkout of another repository), so it reds.
UNGATED_JOB_STEP_KEYS = frozenset({"name", "id", "if", "uses", "with", "env", "run", "working-directory"})
UNGATED_JOB_ENV_NAMES = frozenset({"APP_ID_SET", "GIT_TOKEN", "PR_JSON", "GH_TOKEN_FOR_PUSH"})
# `moon setup` loads the built-in moon and proto plugins. moon 2.6.10 has the address
# ghcr.io/moonrepo built in, and that address refuses anonymous access since 2026-12-29. These two
# names select the registry namespace, so another value can load other plugins into a job that can
# read the App private key. The job may set them only with this exact value.
UNGATED_JOB_ENV_VALUES = {
    "MOON_BUILTIN_REGISTRY_NAMESPACE": "titon",
    "PROTO_BUILTIN_REGISTRY_NAMESPACE": "titon",
}
UNGATED_JOB_WORKDIRS = frozenset({"rs"})
UNGATED_JOB_WITH_KEYS = {
    "actions/create-github-app-token": frozenset({"client-id", "private-key", "permission-contents",
                                                  "permission-pull-requests"}),
    "actions/checkout": frozenset({"fetch-depth", "persist-credentials"}),
    "moonrepo/setup-toolchain": frozenset({"cache"}),
}


# V18 as a row of the engine (SMA-735 D5). The _SMA684_V18_CASES table and its count of 147 pin
# what V18 accepts in a step. _sma684_v18_allowlist_bites pins the job-level `env:`.
V18_ROW = StepAllowlist(
    rule="V18",
    subject="an UNGATED_JOBS member",
    jobs=tuple(sorted(UNGATED_JOBS)),
    actions=UNGATED_JOB_ACTIONS,
    commands=UNGATED_JOB_COMMANDS,
    keywords=UNGATED_JOB_KEYWORDS,
    prefixes=UNGATED_JOB_PREFIXES,
    step_keys=UNGATED_JOB_STEP_KEYS,
    env_names=UNGATED_JOB_ENV_NAMES,
    workdirs=UNGATED_JOB_WORKDIRS,
    with_keys=UNGATED_JOB_WITH_KEYS,
    hint=V18_HINT,
    job_env_values=UNGATED_JOB_ENV_VALUES,
)


def step_config_violations(step: dict, action: str | None, row: StepAllowlist) -> list[str]:
    """Reasons (without the location prefix) that a step's keys, env, workdir or `with:` are not
    allowed by `row`. `action` is the step's `uses:` path, or None."""
    out: list[str] = []
    for key in step:
        if key not in row.step_keys and key != "shell":
            out.append(f"sets the step key `{key}:`, which is not on the allowlist")
    env = step.get("env")
    if "env" in step:
        if not isinstance(env, dict):
            out.append("sets an `env:` that is not a mapping")
        else:
            for k in env:
                if k not in row.env_names:
                    out.append(f"sets the env name {k!r}, which is not on the allowlist "
                               f"{sorted(row.env_names)}")
    if "working-directory" in step and step["working-directory"] not in row.workdirs:
        out.append(f"sets `working-directory:` to {step['working-directory']!r}, "
                   f"not one of {sorted(row.workdirs)}")
    if "with" in step:
        with_ = step["with"]
        allowed = row.with_keys.get(action or "")
        if not isinstance(with_, dict):
            out.append("sets a `with:` that is not a mapping")
        elif allowed is None:
            out.append("sets `with:` on a step that is not an allowed action")
        else:
            for k in with_:
                if k not in allowed:
                    out.append(f"sets the `with:` key {k!r} of {action!r}, which is not on the allowlist "
                               f"{sorted(allowed)}")
    if action == "actions/checkout":
        with_ = step.get("with")
        persist = with_.get("persist-credentials") if isinstance(with_, dict) else None
        if str(persist).lower() != "false":
            out.append("does not set `persist-credentials: false` on the checkout")
    return out


def _job_env_permitted(env: object, row: StepAllowlist) -> bool:
    """True if every entry of a job-level `env:` is in the row's table, with the exact value."""
    return isinstance(env, dict) and bool(env) and all(
        k in row.job_env_values and v == row.job_env_values[k] for k, v in env.items())


def allowlist_job_violations(doc: dict, name: str, row: StepAllowlist) -> list[str]:
    """Every step of every job of `row` must match the row's allowlist, plus the rules for every
    row (see StepAllowlist). Does not use the dry-run exemption (_dry_run_exempts): a dry run
    still compiles."""
    out: list[str] = []
    jobs = doc["jobs"]
    for key in ("defaults", "env"):
        if key in doc and any(isinstance(jobs.get(jid), dict) for jid in row.jobs):
            out.append(f"{name}: {row.rule}: the workflow sets `{key}:`, which reaches every step of "
                       f"{row.subject}. {row.hint}")
    for jid in row.jobs:
        job = jobs.get(jid)
        if not isinstance(job, dict):
            continue
        for key in UNGATED_JOB_BANNED_KEYS:
            if key == "env" and key in job and _job_env_permitted(job[key], row):
                continue
            if key in job:
                out.append(f"{name}: {row.rule}: job '{jid}' sets `{key}:`, which runs code or changes how "
                           f"its steps run. {row.hint}")
        for i, step in enumerate(steps_of(job, f"{name}: job '{jid}'")):
            if not isinstance(step, dict):
                out.append(f"{name}: {row.rule}: job '{jid}' step #{i + 1} is not a mapping. {row.hint}")
                continue
            where = f"{name}: {row.rule}: job '{jid}' step '{step.get('name') or f'#{i + 1}'}'"
            if "shell" in step:
                out.append(f"{where} sets `shell:`, so its `run:` text is not read as bash. {row.hint}")
            uses, run = step.get("uses"), step.get("run")
            if uses is None and run is None:
                out.append(f"{where} has neither `uses:` nor `run:`. {row.hint}")
            action = None
            if uses is not None:
                action = str(uses).split("@", 1)[0]
                if action not in row.actions:
                    out.append(f"{where} uses the action {action!r}, which is not on the allowlist "
                               f"{sorted(row.actions)}. {row.hint}")
            for why in step_config_violations(step, action, row):
                out.append(f"{where} {why}. {row.hint}")
            if run is not None:
                # SMA-735: GitHub replaces a `${{ }}` expression in `run:` text BEFORE bash parses
                # it, so `echo "${{ github.event.head_commit.message }}"` lets a commit message
                # inject a command. V18 keeps its rules; V19 and V20 refuse the expression.
                if row.redirects is not None and "${{" in str(run):
                    out.append(f"{where} holds a `${{{{ }}}}` expression in its `run:` text. GitHub "
                               f"puts the value into the script before bash reads it, so the value "
                               f"can add a command. Pass it through `env:` instead. {row.hint}")
                lines, refused = _v18_logical_lines(str(run))
                if refused:
                    out.append(f"{where}: {refused}. {row.hint}")
                for line in lines:
                    seps: list[str] = []
                    if (row.redirects is not None and line.strip(_V18_BLANKS).startswith("GITHUB_")
                            and _V18_WRAP_RE.fullmatch(line.strip(_V18_BLANKS))):
                        out.append(f"{where}: the line {line.strip(_V18_BLANKS)!r} is not allowed: "
                                   f"{_GITHUB_ASSIGN_WHY}. {row.hint}")
                        continue
                    segs, refused = v18_line_segments(line, seps)
                    if refused:
                        out.append(f"{where}: the line {line.strip(_V18_BLANKS)!r} is not "
                                   f"allowed: {refused}. {row.hint}")
                        continue
                    if row.refuse_background and "&" in seps:
                        out.append(f"{where}: the line {line.strip(_V18_BLANKS)!r} is not allowed: "
                                   f"a lone `&` runs the command in the background, so the step "
                                   f"can end before the command does. {row.hint}")
                    for seg in segs:
                        why = segment_verdict(seg, row)
                        if why:
                            out.append(f"{where}: the segment {seg.strip(_V18_BLANKS)!r} is "
                                       f"not allowed: {why}. {row.hint}")
    return out


def ungated_job_violations(doc: dict, name: str) -> list[str]:
    """V18 (SMA-684). Every step of every UNGATED_JOBS member must match the allowlist above.
    Does not use the dry-run exemption (_dry_run_exempts): a dry run still compiles. Since
    SMA-735 this is the V18_ROW of the table-driven engine."""
    return allowlist_job_violations(doc, name, V18_ROW)


# V20 (SMA-735). release.yml's `verify-crates` job builds every publishable crate with
# `cargo publish --dry-run` before `approve-release`, because the `release` job runs
# `release-plz release --no-verify` and so builds nothing. The build runs third-party build
# scripts and proc macros, so the job may hold no secret and no write token, and it may run only
# the verify command. Two parts: the engine row below, and the job rules in
# verify_job_violations. Scoped to RELEASE_WORKFLOW_NAME, the same as V11 (spec D7).
VERIFY_JOB = "verify-crates"
VERIFY_COMMAND = ("bash", "ci/publish-metadata/run.sh", "--verify-publish-groups")
# The one `permissions:` value that V20 accepts (spec D8). actions/checkout gets the job token as
# its default `token` input. With exactly this grant, the token can only read the repository.
V20_PERMISSIONS = {"contents": "read"}
V20_HINT = ("The verify-crates job builds third-party code before the approval, so it may hold no "
            "secret, its `permissions:` must be exactly `contents: read`, and it may run only the "
            "verify command "
            "(docs/superpowers/specs/2026-10-09-sma-735-release-job-no-compile-design.md, "
            "section 5.5).")
V20_ROW = StepAllowlist(
    rule="V20",
    subject="the verify-crates job",
    jobs=(VERIFY_JOB,),
    actions=frozenset({"actions/checkout"}),
    commands=frozenset(),
    keywords=frozenset(),
    prefixes=(),
    step_keys=frozenset({"name", "id", "uses", "with", "run"}),
    env_names=frozenset(),
    workdirs=frozenset(),
    with_keys={"actions/checkout": frozenset({"persist-credentials"})},
    hint=V20_HINT,
    exact=(VERIFY_COMMAND,),
    refuse_background=True,
    redirects=(),
)
# A bare `if:` is an expression without the `${{ }}` wrapper, so `if: github.token != ''`
# reads the github context with no span to find.
_GITHUB_CTX = re.compile(r"(?<![\w.-])github(?![\w-])", re.IGNORECASE)


def _job_strings(node: object, key: object = None) -> list[tuple[str, bool]]:
    """Every string in `node` (keys and values, at any depth), with True when it is the value
    of an `if:` key, which GitHub reads as an expression."""
    out: list[tuple[str, bool]] = []
    if isinstance(node, dict):
        for k, v in node.items():
            out += _job_strings(k)
            out += _job_strings(v, k)
    elif isinstance(node, list):
        for v in node:
            out += _job_strings(v)
    elif isinstance(node, str):
        out.append((node, key == "if"))
    return out


def verify_job_violations(doc: dict, name: str) -> list[str]:
    """V20 (SMA-735): the `verify-crates` job exists, is on the needs: path of the approval job,
    holds no secret, sets `permissions:` to exactly `contents: read`, and runs the verify command
    exactly once and nothing else."""
    if name != RELEASE_WORKFLOW_NAME:
        return []
    jobs = doc["jobs"]
    job = jobs.get(VERIFY_JOB)
    if not isinstance(job, dict):
        return [f"{name}: V20: no job named '{VERIFY_JOB}' exists, so nothing builds the crates "
                f"before the approval. {V20_HINT}"]
    out = allowlist_job_violations(doc, name, V20_ROW)
    where = f"{name}: V20: job '{VERIFY_JOB}'"
    if VERIFY_JOB not in gated_path_jobs(APPROVAL_JOB, jobs):
        out.append(f"{where} is not on the needs: path of '{APPROVAL_JOB}', so a person can "
                   f"approve the release before the verify build passed. {V20_HINT}")
    if "environment" in job:
        out.append(f"{where} sets `environment:`. The job must hold no credential. {V20_HINT}")
    granted = job.get("permissions")
    if granted != V20_PERMISSIONS:
        shown = "no `permissions:` key" if "permissions" not in job else f"`permissions:` {granted!r}"
        out.append(f"{where} has {shown}. It must set exactly `contents: read`, so that the job "
                   f"token, which actions/checkout gets, can only read the repository. {V20_HINT}")
    for text, bare in _job_strings(job):
        names, unresolved = secret_refs(text, bare_expression=bare)
        if names or unresolved:
            out.append(f"{where} reads the secrets context in {text!r}. {V20_HINT}")
        elif "${{" in text or (bare and _GITHUB_CTX.search(_STRING_LITERAL.sub("", text))):
            out.append(f"{where} holds the expression {text!r}. The job may hold none: "
                       f"`github.token` or `toJSON(github)` gives it a token. {V20_HINT}")
    steps = [s for s in steps_of(job, where) if isinstance(s, dict)]
    for step in steps:
        if str(step.get("uses") or "").split("@", 1)[0].lower() == _APP_TOKEN_ACTION:
            out.append(f"{where} mints an App token. {V20_HINT}")
    verify_runs = [s for s in steps if tuple(w for w in _V18_WORD_SPLIT_RE.split(
        str(s.get("run") or "").strip(_V18_BLANKS)) if w) == VERIFY_COMMAND]
    if len(verify_runs) != 1:
        out.append(f"{where} runs `{' '.join(VERIFY_COMMAND)}` in {len(verify_runs)} steps; "
                   f"exactly one step must run it. {V20_HINT}")
    return out


# V19 (SMA-735). The `release` job holds CARGO_REGISTRY_TOKEN, the App installation token and the
# App private key. So it may compile nothing (spec A1): `release-plz release` must carry
# --no-verify, which release-plz passes to every `cargo publish` (spec F1, M2), and every step
# must match the allowlist below. The verify build runs in `verify-crates` (V20) instead.
# Liveness: the job must exist, and no other job may authenticate with crates.io or run
# `release-plz release`, so a rename cannot switch V19 off. Scoped to RELEASE_WORKFLOW_NAME (D7).
RELEASE_JOBS = frozenset({"release"})
V19_HINT = ("The release job holds the crates.io token and the App credentials, so it may run only "
            "the tools on V19's allowlist, and `release-plz release` must carry --no-verify "
            "(docs/superpowers/specs/2026-10-09-sma-735-release-job-no-compile-design.md, "
            "section 5.4).")
V19_ROW = StepAllowlist(
    rule="V19",
    subject="the release job",
    jobs=tuple(sorted(RELEASE_JOBS)),
    actions=frozenset({"rust-lang/crates-io-auth-action", "actions/create-github-app-token",
                       "actions/checkout", "moonrepo/setup-toolchain"}),
    commands=frozenset({"set", "echo"}),
    keywords=frozenset(),
    prefixes=("release-plz release",),
    exact=(("proto", "install", "release-plz"),),
    step_keys=frozenset({"name", "id", "uses", "with", "env", "run", "working-directory"}),
    env_names=frozenset({"CARGO_REGISTRY_TOKEN", "GIT_TOKEN"}),
    workdirs=frozenset({"rs"}),
    with_keys={
        "rust-lang/crates-io-auth-action": frozenset(),
        "actions/create-github-app-token": frozenset({"client-id", "private-key", "permission-contents"}),
        "actions/checkout": frozenset({"fetch-depth", "persist-credentials"}),
        "moonrepo/setup-toolchain": frozenset({"cache"}),
    },
    hint=V19_HINT,
    required_flags=((("release-plz", "release"), "--no-verify"),),
    refuse_background=True,
    redirects=('>> "$GITHUB_OUTPUT"',),
)
_CRATES_IO_AUTH_ACTION = "rust-lang/crates-io-auth-action"
# Fail closed (SMA-735 final review): quotes, `$`, parentheses, backticks and separators become
# blanks, and a backslash-newline joins two lines. A line runs `release-plz release` when a word
# whose last path part is `release-plz` has the word `release` anywhere after it on that line, so
# `release-plz -v release` and `release-plz 'release'` count. The echo text
# `release-plz: no release PR needed` does not count: its word is `release-plz:`.
_LIVENESS_BLANKS_RE = re.compile(r"""['"\\$(){}`;&|<>]""")
_RELEASE_PLZ_ACTION_PREFIXES = ("release-plz/", "marcoieni/release-plz-action")


def _runs_release_plz_release(run_text: str) -> bool:
    for line in run_text.replace("\\\n", " ").split("\n"):
        words = _LIVENESS_BLANKS_RE.sub(" ", line).split()
        for i, word in enumerate(words):
            if word.rsplit("/", 1)[-1] == "release-plz" and "release" in words[i + 1:]:
                return True
    return False


def release_job_violations(doc: dict, name: str) -> list[str]:
    """V19 (SMA-735): liveness, then the V19 row of the engine."""
    if name != RELEASE_WORKFLOW_NAME:
        return []
    jobs = doc["jobs"]
    out: list[str] = []
    for jid in sorted(RELEASE_JOBS):
        if not isinstance(jobs.get(jid), dict):
            out.append(f"{name}: V19: no job named '{jid}' exists. V19 keys on that literal name, "
                       f"so a rename switches it off. {V19_HINT}")
    for jid, job in jobs.items():
        if jid in RELEASE_JOBS or not isinstance(job, dict):
            continue
        for step in steps_of(job, f"{name}: job '{jid}'"):
            if not isinstance(step, dict):
                continue
            live_action = str(step.get("uses") or "").split("@", 1)[0].lower()
            if (live_action == _CRATES_IO_AUTH_ACTION or live_action.startswith(_RELEASE_PLZ_ACTION_PREFIXES)
                    or _runs_release_plz_release(str(step.get("run") or ""))):
                out.append(f"{name}: V19: job '{jid}' authenticates with crates.io or runs "
                           f"`release-plz release` (or uses a release-plz/ action), but it is not in RELEASE_JOBS "
                           f"{sorted(RELEASE_JOBS)}. Only a V19 job may publish to crates.io. {V19_HINT}")
                break
    out += allowlist_job_violations(doc, name, V19_ROW)
    return out


def plan_run_segments(run_text: str) -> list[str]:
    """Every non-empty command segment of a `run:` block, comments already stripped."""
    return [seg.strip()
            for line in run_text.splitlines()
            for seg in command_segments(line)
            if seg.strip()]


def _is_plan_invocation(segment: str) -> bool:
    tokens = segment.split()
    i = 0
    while i < len(tokens) and _ENV_ASSIGN_RE.match(tokens[i]):
        i += 1
    if i < len(tokens) and tokens[i] in _CMD_PREFIXES:
        i += 1
        while i < len(tokens) and _ENV_ASSIGN_RE.match(tokens[i]):
            i += 1
    if i >= len(tokens):
        return False
    word = tokens[i]
    if word != PLAN_SCRIPT and not word.endswith("/" + PLAN_SCRIPT):
        return False
    return PLAN_SCRIPT_FLAG in tokens[i + 1:]


def invokes_plan_script(run_text: str) -> bool:
    """True when some command segment of `run_text` really RUNS PLAN_SCRIPT with its flag."""
    return any(_is_plan_invocation(seg) for seg in plan_run_segments(run_text))

def plan_contract_violations(jobs: dict, name: str) -> list[str]:
    plan = jobs.get(PLAN_JOB)
    if not isinstance(plan, dict):
        return [f"{name}: V9a: no job named '{PLAN_JOB}' exists. V9 keys on that literal name, so "
                f"without this floor a rename would leave it asserting nothing."]
    out: list[str] = []

    # V9b's subject is DIRECT consumers only — jobs naming PLAN_JOB in their OWN needs:. A
    # transitive reader (a job two hops downstream that references needs.plan.outputs... without
    # PLAN_JOB on its own needs: path) is a different bug, and one actionlint itself already
    # catches: a `needs.X...` expression referencing a job X not in that job's own needs: reds
    # actionlint on its own. Widening V9b to walk transitively would duplicate a check another
    # tool already owns — fix round 1 review, SMA-603.
    consumers = [jid for jid, j in jobs.items()
                 if isinstance(j, dict) and PLAN_JOB in needs_of(j)]
    if not consumers:
        out.append(f"{name}: V9a: no job names '{PLAN_JOB}' in needs:. The decision is computed "
                   f"and then read by nothing.")
    for jid in sorted(consumers):
        accepted = accepted_plan_forms(jid)
        if if_text(jobs[jid]) not in accepted:
            out.append(f"{name}: V9b: job '{jid}' needs '{PLAN_JOB}' but its if: is "
                       f"{if_text(jobs[jid])!r}, not one of {sorted(accepted)!r}. Only `!=` "
                       f"fails safe: `== 'true'` inverts the decision and `== 'false'` skips on "
                       f"an unset output. A whitespace variant of an accepted form (an extra "
                       f"space, a different quote style) also reds here — literal pinning, "
                       f"exactly as V2 pins GATE_EXPR.")

    # V9c resolves the DECISION STEP: outputs.nothing_to_release must reference a
    # steps.<id>.outputs... expression naming a step that actually exists in this job. `decision`
    # is set only when every part of that chain resolves — used below by V9d, which must be
    # scoped to THIS step alone (fix round 1, I1: see the comment above V9d).
    outs = plan.get("outputs")
    expr = outs.get(PLAN_OUTPUT) if isinstance(outs, dict) else None
    decision: dict | None = None
    if not isinstance(expr, str):
        out.append(f"{name}: V9c: job '{PLAN_JOB}' declares no outputs.{PLAN_OUTPUT}. A STEP "
                   f"output is not a JOB output, so every consumer would read the empty string.")
    else:
        m = _PLAN_STEP_RE.match(expr.strip())
        if not m:
            out.append(f"{name}: V9c: outputs.{PLAN_OUTPUT} is {expr!r}, which names no "
                       f"steps.<id>.outputs.{PLAN_OUTPUT} — or names one inside a LARGER "
                       f"expression. It must be exactly "
                       f"'${{{{ steps.<id>.outputs.{PLAN_OUTPUT} }}}}': anything else can "
                       f"resolve to a constant, and "
                       f"'${{{{ steps.<id>.outputs.{PLAN_OUTPUT} || \\'true\\' }}}}' resolves "
                       f"to 'true' on an unset output, which SKIPS every consumer.")
        else:
            steps_by_id = {s.get("id"): s
                           for s in steps_of(plan, f"{name}: job '{PLAN_JOB}'")
                           if isinstance(s, dict)}
            if m.group(1) not in steps_by_id:
                out.append(f"{name}: V9c: outputs.{PLAN_OUTPUT} names step id {m.group(1)!r}, "
                           f"which does not exist in '{PLAN_JOB}'. A typo here yields '' "
                           f"forever, silently.")
            else:
                decision = steps_by_id[m.group(1)]

    # V9d, fix round 1 (I1). This used to join every step's `run:` in the job and search THAT for
    # the checker invocation — decoupled from V9c, which resolves a specific step id. Three
    # measured fail-green shapes: (1) the decision step runs an inline echo while an unrelated
    # LATER step happens to invoke the script with an unrelated flag; (2) outputs maps to a
    # DIFFERENT step id that hardcodes the answer, while the decision-looking step still runs the
    # script; (3) the decision step is a `uses:` step with no `run:` at all, and the script runs
    # in some other, anonymous step. All three silently drop every release with no red anywhere —
    # exactly the class this verdict's own message claims to prevent. Scoping to the step V9c
    # just resolved closes all three; when V9c could not resolve a decision step at all, there is
    # nothing here to scope to and that failure is already reported by V9c.
    if decision is not None:
        run_text = str(decision.get("run") or "")
        # SMA-603 fix wave, 2c: a COMMAND-WORD test, not a substring one. See
        # invokes_plan_script's own comment for the comment-satisfies-the-pin shape it closes.
        segments = plan_run_segments(run_text)
        if not invokes_plan_script(run_text):
            out.append(f"{name}: V9d: step {decision.get('id')!r} in job '{PLAN_JOB}' never "
                       f"invokes {PLAN_SCRIPT} {PLAN_SCRIPT_FLAG} as a command. Without this, "
                       f"V9c passes on an inline `echo {PLAN_OUTPUT}=true` — and a COMMENT "
                       f"naming the script does not count.")
        # V9e (SMA-603 fix wave, 2g — the RE-JUDGED parked finding B2). V9d asks whether the
        # decision step invokes the checker; it cannot ask what ELSE the step does. The measured
        # bypass is one appended line:
        #     run: |
        #       ci/release-plan/run.sh --github-output
        #       echo "nothing_to_release=true" > "$GITHUB_OUTPUT"
        # The checker really runs, V9c and V9d both pass, and the second line overwrites the
        # verdict — every release silently dropped. B2 was parked as "out of reach for any
        # structural workflow guard". That was WRONG: the step can be required to be EXACTLY the
        # invocation, which is a strict-equality pin of the same family as ACCEPTED_PLAN_FORMS,
        # and which the real step already satisfies (release.yml's own comment calls it ONE
        # PHYSICAL LINE, for command_segments' sake).
        #
        # SCOPE, stated honestly. This bounds what the DECISION STEP may do; it does not bound
        # the job. A LATER step in `plan` can still overwrite $GITHUB_OUTPUT, and no structural
        # check in this file forbids that — the residual stays recorded, one step narrower than
        # B2 was. The cost of the rule if it is ever wrong is small and visible: a plan job that
        # legitimately needs setup work does it in its OWN steps, which is what the spec asks for
        # anyway.
        elif len(segments) != 1:
            out.append(f"{name}: V9e: step {decision.get('id')!r} in job '{PLAN_JOB}' runs "
                       f"{len(segments)} commands; it must run EXACTLY one, the "
                       f"{PLAN_SCRIPT} {PLAN_SCRIPT_FLAG} invocation. A second command in the "
                       f"same step can overwrite $GITHUB_OUTPUT after the checker wrote it, "
                       f"which passes V9c and V9d and silently drops every release. Move setup "
                       f"work into its own step.")

    # V9c, SMA-658. The service outputs need the same full-match treatment as the kernel verdict:
    # `${{ steps.decide.outputs.skip_iam || 'true' }}` resolves to 'true' on an unset output and
    # silently drops that chain. The step id must be the one V9c already resolved.
    #
    # B4/Fix round 1 Minor 4: the loop is guarded PER SERVICE — it checks only the services that
    # actually own a job in this file, the same way `required` in approval_boundary_violations
    # only demands an approval job a chain uses. `_OK_MAIN` and every fixture built on it declare
    # no chain job at all, so `services_in_use` is empty and the loop body never runs — the old,
    # coarser guard's behaviour for those files is unchanged. But a file carrying only the iam
    # chain no longer reds on the two gateway outputs it has no reason to declare.
    services_in_use = {
        service for service in SERVICE_PLAN_GATE_EXPRS
        if any(jid == f"{prefix}{service}" for jid in jobs for prefix in _CHAIN_JOB_PREFIXES)
    }
    for service in sorted(services_in_use):
        for key in (f"skip_{service}", f"version_{service}"):
            expr = outs.get(key) if isinstance(outs, dict) else None
            if not isinstance(expr, str):
                out.append(f"{name}: V9c: job '{PLAN_JOB}' declares no outputs.{key}. Its "
                           f"chain would read the empty string, which runs the chain but "
                           f"carries no version.")
                continue
            want = "${{ steps." + str(decision.get("id") if decision else "") + f".outputs.{key} }}}}"
            if expr.strip() != want:
                out.append(f"{name}: V9c: outputs.{key} is {expr!r}, not {want!r}. Anything "
                           f"else can resolve to a constant, and a `|| 'true'` tail drops the "
                           f"chain on an unset output.")
    return out


def check_main(doc: dict, name: str) -> list[str]:
    """V1-V5, V7, V8a-c, V8e, V9, V13-V18, V19 and V20 over the release workflow (V16a-c runs
    from main()). V16e is one of the V13-V18 group. V19 (the `release` job) and V20 (the
    `verify-crates` job) run only when `name` is RELEASE_WORKFLOW_NAME. V6 applies to CALLED workflows (see
    check_called) and V8d to every job's local callee (see callee_boundary_violations) — both
    need the filesystem, which this function, driven purely off a parsed doc, deliberately does
    not touch."""
    out: list[str] = []
    jobs = doc["jobs"]

    # V10 fix round 1, Important 3: the WORKFLOW-level env: block, scanned via the same helper
    # with a synthetic job carrying only `env`. That scope reaches every step through the
    # `secrets` context, so a credential lifted from a step env: up to the workflow root would
    # otherwise pass V10 clean.
    out += publish_credential_violations({"env": doc.get("env") or {}}, "<workflow>", name)

    # V10 rule 1 (final-review Important 1): the whole-document secret-name allowlist. Runs on
    # the DOCUMENT, not per job, because a `secrets` reference can sit anywhere — a job `if:`,
    # a `with:`, a `concurrency: group:` — and a per-job walk would have to enumerate scopes the
    # way publish_credential_violations does. This one does not need to: it bans by name.
    out += secret_reference_violations(doc, name)

    # V11/V12 (SMA-602 fix wave, F2/F3). Both are scoped BY WORKFLOW NAME inside the functions
    # themselves — V11 to release.yml, V12 to release.yml and prebuild.yml — so calling them
    # unconditionally here and in check_called is what gives prebuild.yml its V12 coverage,
    # while a fixture (named "fixture") and wheels.yml stay untouched by either.
    out += id_token_violations(doc, name)
    out += npm_floor_violations(doc, name)

    if not jobs:
        # Fix round 1, Minor 9: an empty `jobs: {}` mapping is a valid dict, so it sailed through
        # load_workflow's isinstance check, then the loop below examined zero jobs and returned
        # a false-clean []. A check that asserts nothing must not report success.
        infra(f"{name}: 'jobs:' is empty; nothing to assert")

    for job_id, job in jobs.items():
        if not isinstance(job, dict):
            infra(f"{name}: job '{job_id}' is not a mapping")

        # V5: the tagging boundary. Applies to EVERY job, UNGATED_JOBS members included, so it
        # runs BEFORE the `continue` below. See napi_violations for the full rationale.
        out += napi_violations(job, job_id, name)

        # V10: applies to EVERY job, UNGATED_JOBS members included, so it runs BEFORE the
        # `continue` below. An exempt job with a publish token is the worst case, not an
        # excused one.
        out += publish_credential_violations(job, job_id, name)

        if job_id in UNGATED_JOBS:
            # V7 (fix round 3, Critical 2). The exemption above is from V1 (the gating rule) and
            # nothing else. Assert the premise that justifies it: a job allowed to run ungated on
            # every push to `main` must not be able to reach a registry. Without this, a
            # `release-pr` job carrying `cargo publish` + `npm publish` +
            # `pypa/gh-action-pypi-publish` passed the whole guard clean — measured, exit 0.
            if job_publishes(job, f"{name}: job '{job_id}'"):
                out.append(
                    f"{name}: job '{job_id}' is exempt from the gate (UNGATED_JOBS) but contains a "
                    f"step that can reach a registry. An exempt job runs on every push to main, "
                    f"ungated — it may never publish. Remove the publish step, or remove the job "
                    f"from UNGATED_JOBS and gate it."
                )
            continue

        if not is_gated(job_id, jobs):
            out.append(
                f"{name}: job '{job_id}' is not gated on PAIGASUS_RELEASE_ENABLED, directly or "
                f"through an unbroken needs: chain. Add the gate, extend the chain, or add it to "
                f"UNGATED_JOBS with a stated reason."
            )
            continue

        # V3/V4 apply to the job AND every job on its needs: path — an always() upstream
        # un-gates everything downstream of it. Scoped to gated paths only (Ruling 8): these
        # verdicts are about defeating a GATE, which has no meaning for a job that cannot publish.
        for pid in gated_path_jobs(job_id, jobs):
            pjob = jobs[pid]
            # Fix round 1, Critical 1: GitHub Actions expression function names are
            # case-insensitive (confirmed against the repo's pinned actionlint 1.7.12), so
            # `Always()`, `ALWAYS()` and `!Cancelled()` are all working bypasses. Normalise case
            # AND strip ALL whitespace (not only U+0020, closing Minor 7's tab case for free).
            norm = "".join((if_text(pjob) or "").split()).lower()
            for fn in STATUS_FUNCS:
                if f"{fn}(" in norm:
                    out.append(
                        f"{name}: job '{pid}' (on '{job_id}'s gated path) uses the status "
                        f"function {fn}() in its if:. That defeats the gate for every job "
                        f"downstream of it."
                    )
            if not coe_is_false(pjob):
                out.append(
                    f"{name}: job '{pid}' carries continue-on-error: "
                    f"{pjob.get('continue-on-error')!r}. A failed job then counts as success for "
                    f"needs:, so a failed publish still releases downstream."
                )
            for step in steps_of(pjob, f"{name}: job '{pid}'"):
                if isinstance(step, dict) and not coe_is_false(step):
                    out.append(
                        f"{name}: job '{pid}' has a step with continue-on-error: "
                        f"{step.get('continue-on-error')!r}. That hides a failed publish inside a "
                        f"job that still reports success."
                    )

    # V8: the approval boundary, both directions. Called once, outside the per-job loop above —
    # that loop has `continue` statements that would skip a call placed inside it.
    out += approval_boundary_violations(jobs, name)
    # V8e: a chain approval must not authorise a package-registry publish. Same reason as V8
    # above: called once, outside the per-job loop.
    out += chain_scope_violations(jobs, name)
    # V9: the plan job's output wiring and fail-safe polarity. Same reason as V8: called once,
    # outside the per-job loop, which the loop's `continue` statements would otherwise skip.
    out += plan_contract_violations(jobs, name)
    out += credential_scope_violations(doc, name)
    out += capability_violations(jobs, doc.get("permissions"), name)
    # SMA-688. V15, V16d, V16e and V17: once each, outside the per-job loop, like V8 above.
    out += publish_grant_violations(doc, name)
    out += chain_service_violations(jobs, name)
    out += chain_version_env_violations(jobs, name)
    out += chain_download_violations(jobs, name)
    # SMA-684. V18: once, outside the per-job loop, like V8 above. The loop's `continue` for an
    # UNGATED_JOBS member would otherwise skip it for exactly the job it exists for.
    out += ungated_job_violations(doc, name)
    # SMA-735. V19 and V20: once each, outside the per-job loop, like V18. Both are scoped to
    # RELEASE_WORKFLOW_NAME inside the functions (spec D7), the same as V11.
    out += release_job_violations(doc, name)
    out += verify_job_violations(doc, name)
    return out


def check_called(doc: dict, name: str) -> list[str]:
    """V6. A workflow the release path CALLS may publish only if it is workflow_call-ONLY.

    Revision 1 of the spec claimed such a workflow inherits the caller's gate. It does not:
    wheels.yml and prebuild.yml carry their own push: and pull_request: triggers, so a publish
    step added to one would run ungated on every PR while the caller's gate stayed green.
    """
    out: list[str] = []

    # V10 fix round 1, Important 3: same workflow-level env: scan as check_main, for the same
    # reason V5 and V10's per-job call both apply here — a called workflow escaping check_main
    # must not escape this scan either.
    out += publish_credential_violations({"env": doc.get("env") or {}}, "<workflow>", name)

    # V10 rule 1 (fix round 2, CodeRabbit + independent branch review): the unexpected-secret-name
    # half of secret_reference_violations must reach a called workflow too, for the same reason
    # every other V10 check does — prebuild.yml and wheels.yml are exactly the files a fresh
    # PYPI_PROJECT_TOKEN-shaped credential would land in first. This was the one V10 rule that
    # `check_main` ran and `check_called` did not; it is the same class of gap SMA-579's V5 left
    # once, inlined in `check_main` alone. The `missing`/liveness half of the same function stays
    # inert here: it fires only when `name == RELEASE_WORKFLOW_NAME`, and every called workflow's
    # name is its own filename, never that constant — so a legitimate callee that references no
    # secret at all still passes clean.
    out += secret_reference_violations(doc, name)

    # V11/V12 also apply here, for the same reason V5 and V10 do — a called workflow escaping
    # check_main must not escape them either. V11 is inert on every callee (it keys on
    # RELEASE_WORKFLOW_NAME); V12 is what reaches prebuild.yml's copy of the npm floor, which is
    # the second half of the F3 pin and the only reason the two copies are held to each other.
    out += id_token_violations(doc, name)
    out += npm_floor_violations(doc, name)

    # V5 also applies here (fix round 3, Important 4). It used to be inlined in check_main, which
    # main() runs on argv[0] only, so every CALLED workflow escaped it — including prebuild.yml's
    # own `napi prepublish` invocation, the one whose comment says the flag "IS REQUIRED".
    for jid, j in doc["jobs"].items():
        if isinstance(j, dict):
            out += napi_violations(j, jid, name)
            # V10 also applies here, for the same reason as V5 above: a called workflow that
            # escapes check_main must not escape this check either.
            out += publish_credential_violations(j, jid, name)

    publishing = [jid for jid, j in doc["jobs"].items()
                  if isinstance(j, dict) and job_publishes(j, f"{name}: job '{jid}'")]
    if not publishing:
        return out
    trigs = set(triggers_of(doc))
    if trigs != {"workflow_call"}:
        out.append(
            f"{name}: jobs {sorted(publishing)} can reach a registry, but this workflow's "
            f"triggers are {sorted(str(t) for t in trigs)}. A workflow called from the release "
            f"path may publish only if it is workflow_call-ONLY — otherwise the publish runs "
            f"ungated on its own triggers while the caller's gate stays green."
        )
    return out


# V8d fix round 1, Important 1. `callee_boundary_violations` below resolves exactly ONE level of
# a LOCAL ("./...") `uses:`. A target it cannot resolve that way — a remote `org/repo/path@ref`
# reference, or a second local hop nested inside an already-resolved callee — is reported as
# unverifiable rather than silently treated as clean, fail-closed. An entry here is a reviewed
# exception to that rule; state the reason in a comment beside it. Empty today.
#
# The key for a REMOTE or missing-on-disk target is that `uses:` string verbatim. The key for a
# NESTED (second-level) target is the composite `"{outer uses:} -> {inner uses:}"` form shown in
# the violation message — copy it EXACTLY from that message, not just the inner `uses:` value, or
# the entry will never match.
CALLEE_VERIFICATION_ALLOWLIST: frozenset[str] = frozenset()


def callee_boundary_violations(jobs: dict, name: str) -> list[str]:
    """V8d. `job_publishes` (and therefore V8b/V8c above) reads a job's `steps:` only, so a job
    whose entire body IS a `uses: ./callee.yml` — the exact shape `wheels` and `prebuild` already
    use — is invisible to them. For every job carrying a local `uses:`, resolve the callee and
    apply the SAME boundary a direct publisher must: if anything in the callee can reach a
    registry, the calling job itself must have `APPROVAL_JOB` on its own needs: path.

    Fix round 1, Critical 1. This ONE rule replaces the original V8c/V8d split, and closes the
    critical hole that split left open: a job neither on `APPROVAL_JOB`'s own needs: path (what
    the old V8d walked) NOR carrying a `steps:`-shaped publish (what V8c's job_publishes call
    could see) evaded V8 completely — e.g. a `sneak` job hanging off `build`, gated on V1, never
    needed BY `approve-release` and never needing it either, calling a workflow_call-only local
    callee that runs `cargo publish`. Scanning EVERY job's own `uses:` here, not only ones already
    known to sit on the gate's path, closes that. It also subsumes the pre-approval-only case: a
    caller upstream of the gate can never have the gate on its own needs: path (needs: walks
    upstream, never down), so it still reds under this one rule.

    Fail-closed (Important 1): see CALLEE_VERIFICATION_ALLOWLIST above.
    """
    out: list[str] = []
    seen: set[tuple[str, str]] = set()

    def _unverifiable(jid: str, target: str, reason: str) -> None:
        key = (jid, target)
        if key in seen or target in CALLEE_VERIFICATION_ALLOWLIST:
            return
        seen.add(key)
        out.append(
            f"{name}: V8d: job '{jid}' calls '{target}', {reason} Whether it can reach a "
            f"registry is unknown, so it cannot be proven safe. Add a reviewed "
            f"CALLEE_VERIFICATION_ALLOWLIST entry with a stated reason, or make it verifiable — "
            f"a local './...' workflow, resolved to exactly one level."
        )

    for jid, job in jobs.items():
        if not isinstance(job, dict):
            continue
        uses = str(job.get("uses") or "")
        if not uses:
            continue
        if not uses.startswith("./"):
            _unverifiable(jid, uses, "a reusable workflow this guard cannot read.")
            continue
        local_path = Path(uses.removeprefix("./"))
        if not local_path.is_file():
            _unverifiable(jid, uses, "a local workflow that does not exist on disk.")
            continue

        callee_jobs = load_workflow(local_path).get("jobs") or {}
        publishes = False
        for cjid, cjob in callee_jobs.items():
            if not isinstance(cjob, dict):
                continue
            if job_publishes(cjob, f"{name}: job '{jid}' callee '{uses}' job '{cjid}'"):
                publishes = True
            nested = str(cjob.get("uses") or "")
            if nested:
                _unverifiable(
                    jid, f"{uses} -> {nested}",
                    f"whose own job '{cjid}' calls a second workflow this guard resolves only "
                    f"one level past — never two."
                )
        if not publishes:
            continue
        if jid == APPROVAL_JOB:
            # Fix round 2, Minor 4 (N4): gated_path_jobs(APPROVAL_JOB, jobs) trivially contains
            # APPROVAL_JOB itself, so without this case the gate calling a publishing callee read
            # as clean — symmetric with the M1 case already handled in
            # approval_boundary_violations' V8b loop above.
            out.append(f"{name}: V8d: job '{APPROVAL_JOB}' IS the approval gate and calls a "
                       f"local workflow '{uses}' that can reach a registry. The gate itself must "
                       f"never publish — move the call to a job downstream of it.")
        elif APPROVAL_JOB not in gated_path_jobs(jid, jobs):
            out.append(f"{name}: V8d: job '{jid}' calls local workflow '{uses}', which can reach "
                       f"a registry, but '{APPROVAL_JOB}' is not on its needs: path. It would "
                       f"publish without passing the gate.")
    return out


# --- Fixtures ----------------------------------------------------------------------------------
# Each row: (name, kind, yaml, expected_substring | None). None means "must be clean".
# The arity floor in ci/actionlint/run.sh pins len(FIXTURES) — emptying this table would
# otherwise be invisible to check 7's bash-only definition counter.

_OK_MAIN = """
on:
  push:
    branches:
      - main
jobs:
  release-pr:
    runs-on: ubuntu-latest
    steps: [{run: echo hi}]
  plan:
    if: vars.PAIGASUS_RELEASE_ENABLED == 'true'
    runs-on: ubuntu-latest
    outputs:
      nothing_to_release: ${{ steps.decide.outputs.nothing_to_release }}
    steps:
      - id: decide
        run: ci/release-plan/run.sh --github-output
  build:
    needs: [plan]
    if: needs.plan.outputs.nothing_to_release != 'true'
    runs-on: ubuntu-latest
    steps: [{run: echo build}]
  wheels:
    needs: [plan]
    if: ${{ needs.plan.outputs.nothing_to_release != 'true' }}
    runs-on: ubuntu-latest
    steps: [{run: echo wheels}]
  approve-release:
    needs: [build]
    environment: release-approval
    runs-on: ubuntu-latest
    steps: [{run: echo approved}]
  release:
    needs: [build, approve-release]
    runs-on: ubuntu-latest
    steps: [{run: release-plz release}]
"""

# SMA-658. A second control: the release file with BOTH service chains present (S11 — the row
# below is named "both chains present", so the fixture must actually hold both, not the iam chain
# alone). _OK_MAIN stays as it is, so every existing row keeps its meaning, and the per-chain
# rules must tolerate a file with no image chain at all — which is exactly what _OK_MAIN asserts
# for them.
#
# B3: `_OK_MAIN`'s `plan` job outputs only `nothing_to_release`. The new V9c loop (Step 6) checks
# every service's `skip_*`/`version_*` output, so a fixture built on `_OK_MAIN` without adding
# those four output lines would collect four V9c violations on every row below — including every
# row that expects a clean verdict or an unrelated violation. The control fixture must model the
# file the rule requires.
_OK_IMAGES_MAIN = _OK_MAIN.replace(
    "      nothing_to_release: ${{ steps.decide.outputs.nothing_to_release }}\n",
    "      nothing_to_release: ${{ steps.decide.outputs.nothing_to_release }}\n"
    "      skip_iam: ${{ steps.decide.outputs.skip_iam }}\n"
    "      version_iam: ${{ steps.decide.outputs.version_iam }}\n"
    "      skip_gateway: ${{ steps.decide.outputs.skip_gateway }}\n"
    "      version_gateway: ${{ steps.decide.outputs.version_gateway }}\n"
) + """
  images-build-iam:
    needs: [plan]
    if: needs.plan.outputs.skip_iam != 'true'
    runs-on: ubuntu-latest
    steps: [{run: ci/images/run.sh build-oci paigasus-iam out}]
  approve-images-iam:
    needs: [images-build-iam]
    environment: release-approval
    runs-on: ubuntu-latest
    steps: [{run: echo approved}]
  publish-images-iam:
    needs: [plan, images-build-iam, approve-images-iam]
    if: needs.plan.outputs.skip_iam != 'true'
    environment: release-images
    runs-on: ubuntu-latest
    permissions:
      packages: write
      id-token: write
      attestations: write
    steps: [{run: crane push layout ghcr.io/smk1085/paigasus-iam:x}]
  tag-iam:
    needs: [publish-images-iam]
    environment: release-publish
    runs-on: ubuntu-latest
    steps: [{run: gh api repos/o/r/git/refs}]
  images-build-gateway:
    needs: [plan]
    if: needs.plan.outputs.skip_gateway != 'true'
    runs-on: ubuntu-latest
    steps: [{run: ci/images/run.sh build-oci paigasus-gateway out}]
  approve-images-gateway:
    needs: [images-build-gateway]
    environment: release-approval
    runs-on: ubuntu-latest
    steps: [{run: echo approved}]
  publish-images-gateway:
    needs: [plan, images-build-gateway, approve-images-gateway]
    if: needs.plan.outputs.skip_gateway != 'true'
    environment: release-images
    runs-on: ubuntu-latest
    permissions:
      packages: write
      id-token: write
      attestations: write
    steps: [{run: crane push layout ghcr.io/smk1085/paigasus-gateway:x}]
  tag-gateway:
    needs: [publish-images-gateway]
    environment: release-publish
    runs-on: ubuntu-latest
    steps: [{run: gh api repos/o/r/git/refs}]
"""

# SMA-688. A SEPARATE console template, so the `.replace` edits of the existing _OK_IMAGES_MAIN
# rows keep their meaning (spec § 6.2). It is _OK_IMAGES_MAIN plus the plan outputs and the jobs of
# the three console chains (SMA-799 adds agents-console) and (SMA-911) of the agent-host chain:
# eight plan outputs and sixteen jobs.
# These jobs carry env.SERVICE and an exact-name download, the shape V16 and V17 require; the
# iam and gateway chains inherited from _OK_IMAGES_MAIN carry neither, which V16 accepts for a
# document that is not release.yml.
_OK_CONSOLE_MAIN = _OK_IMAGES_MAIN.replace(
    "      version_gateway: ${{ steps.decide.outputs.version_gateway }}\n",
    "      version_gateway: ${{ steps.decide.outputs.version_gateway }}\n"
    "      skip_iam-console: ${{ steps.decide.outputs.skip_iam-console }}\n"
    "      version_iam-console: ${{ steps.decide.outputs.version_iam-console }}\n"
    "      skip_gateway-console: ${{ steps.decide.outputs.skip_gateway-console }}\n"
    "      version_gateway-console: ${{ steps.decide.outputs.version_gateway-console }}\n"
    "      skip_agent-host: ${{ steps.decide.outputs.skip_agent-host }}\n"
    "      version_agent-host: ${{ steps.decide.outputs.version_agent-host }}\n"
    "      skip_agents-console: ${{ steps.decide.outputs.skip_agents-console }}\n"
    "      version_agents-console: ${{ steps.decide.outputs.version_agents-console }}\n"
) + """
  images-build-iam-console:
    needs: [plan]
    if: needs.plan.outputs.skip_iam-console != 'true'
    runs-on: ubuntu-latest
    env: {SERVICE: iam-console}
    steps: [{run: ci/images/run.sh build-oci iam-console out}]
  approve-images-iam-console:
    needs: [images-build-iam-console]
    environment: release-approval
    runs-on: ubuntu-latest
    steps: [{run: echo approved}]
  publish-images-iam-console:
    needs: [plan, images-build-iam-console, approve-images-iam-console]
    if: needs.plan.outputs.skip_iam-console != 'true'
    environment: release-images
    runs-on: ubuntu-latest
    permissions:
      packages: write
      id-token: write
      attestations: write
    env: {SERVICE: iam-console}
    steps:
      - uses: actions/download-artifact@v8
        with: {name: image-iam-console-amd64, path: in}
      - run: crane push layout ghcr.io/smk1085/paigasus-iam-console:x
  tag-iam-console:
    needs: [publish-images-iam-console]
    environment: release-publish
    runs-on: ubuntu-latest
    env: {SERVICE: iam-console}
    steps: [{run: gh api repos/o/r/git/refs}]
  images-build-gateway-console:
    needs: [plan]
    if: needs.plan.outputs.skip_gateway-console != 'true'
    runs-on: ubuntu-latest
    env: {SERVICE: gateway-console}
    steps: [{run: ci/images/run.sh build-oci gateway-console out}]
  approve-images-gateway-console:
    needs: [images-build-gateway-console]
    environment: release-approval
    runs-on: ubuntu-latest
    steps: [{run: echo approved}]
  publish-images-gateway-console:
    needs: [plan, images-build-gateway-console, approve-images-gateway-console]
    if: needs.plan.outputs.skip_gateway-console != 'true'
    environment: release-images
    runs-on: ubuntu-latest
    permissions:
      packages: write
      id-token: write
      attestations: write
    env: {SERVICE: gateway-console}
    steps:
      - uses: actions/download-artifact@v8
        with: {name: image-gateway-console-amd64, path: in}
      - run: crane push layout ghcr.io/smk1085/paigasus-gateway-console:x
  tag-gateway-console:
    needs: [publish-images-gateway-console]
    environment: release-publish
    runs-on: ubuntu-latest
    env: {SERVICE: gateway-console}
    steps: [{run: gh api repos/o/r/git/refs}]
  images-build-agent-host:
    needs: [plan]
    if: needs.plan.outputs.skip_agent-host != 'true'
    runs-on: ubuntu-latest
    env: {SERVICE: agent-host}
    steps: [{run: ci/images/run.sh build-oci agent-host out}]
  approve-images-agent-host:
    needs: [images-build-agent-host]
    environment: release-approval
    runs-on: ubuntu-latest
    steps: [{run: echo approved}]
  publish-images-agent-host:
    needs: [plan, images-build-agent-host, approve-images-agent-host]
    if: needs.plan.outputs.skip_agent-host != 'true'
    environment: release-images
    runs-on: ubuntu-latest
    permissions:
      packages: write
      id-token: write
      attestations: write
    env: {SERVICE: agent-host}
    steps:
      - uses: actions/download-artifact@v8
        with: {name: image-agent-host-amd64, path: in}
      - run: crane push layout ghcr.io/smk1085/paigasus-agent-host:x
  tag-agent-host:
    needs: [publish-images-agent-host]
    environment: release-publish
    runs-on: ubuntu-latest
    env: {SERVICE: agent-host}
    steps: [{run: gh api repos/o/r/git/refs}]
  images-build-agents-console:
    needs: [plan]
    if: needs.plan.outputs.skip_agents-console != 'true'
    runs-on: ubuntu-latest
    env: {SERVICE: agents-console}
    steps: [{run: ci/images/run.sh build-oci agents-console out}]
  approve-images-agents-console:
    needs: [images-build-agents-console]
    environment: release-approval
    runs-on: ubuntu-latest
    steps: [{run: echo approved}]
  publish-images-agents-console:
    needs: [plan, images-build-agents-console, approve-images-agents-console]
    if: needs.plan.outputs.skip_agents-console != 'true'
    environment: release-images
    runs-on: ubuntu-latest
    permissions:
      packages: write
      id-token: write
      attestations: write
    env: {SERVICE: agents-console}
    steps:
      - uses: actions/download-artifact@v8
        with: {name: image-agents-console-amd64, path: in}
      - run: crane push layout ghcr.io/smk1085/paigasus-agents-console:x
  tag-agents-console:
    needs: [publish-images-agents-console]
    environment: release-publish
    runs-on: ubuntu-latest
    env: {SERVICE: agents-console}
    steps: [{run: gh api repos/o/r/git/refs}]
"""

FIXTURES: list[tuple[str, str, str, str | None]] = [
    ("healthy control", "main", _OK_MAIN, None),
    ("ungated job", "main", _OK_MAIN.replace("    if: vars.PAIGASUS_RELEASE_ENABLED == 'true'\n", ""),
     "is not gated"),
    ("gate expression weakened to !=", "main",
     _OK_MAIN.replace("vars.PAIGASUS_RELEASE_ENABLED == 'true'",
                      "vars.PAIGASUS_RELEASE_ENABLED != 'disabled'"), "is not gated"),
    ("gate expression widened with ||", "main",
     _OK_MAIN.replace("vars.PAIGASUS_RELEASE_ENABLED == 'true'",
                      "vars.PAIGASUS_RELEASE_ENABLED == 'true' || github.actor == 'x'"),
     "is not gated"),
    ("wrapped gate form is accepted", "main",
     _OK_MAIN.replace("if: vars.PAIGASUS_RELEASE_ENABLED == 'true'",
                      "if: ${{ vars.PAIGASUS_RELEASE_ENABLED == 'true' }}"), None),
    ("always() on the gated job", "main",
     _OK_MAIN.replace("    needs: [build, approve-release]",
                      "    needs: [build, approve-release]\n    if: always()"), "status function"),
    ("!cancelled() with spacing", "main",
     _OK_MAIN.replace("    needs: [build, approve-release]",
                      "    needs: [build, approve-release]\n    if: ${{ ! cancelled() }}"),
     "status function"),
    ("success() || failure()", "main",
     _OK_MAIN.replace("    needs: [build, approve-release]",
                      "    needs: [build, approve-release]\n    if: success() || failure()"),
     "status function"),
    ("job-level continue-on-error: true", "main",
     _OK_MAIN.replace("    needs: [build, approve-release]",
                      "    needs: [build, approve-release]\n    continue-on-error: true"),
     "continue-on-error"),
    ("step-level continue-on-error: true", "main",
     _OK_MAIN.replace("steps: [{run: release-plz release}]",
                      "steps: [{run: release-plz release, continue-on-error: true}]"),
     "step with continue-on-error"),
    ("continue-on-error: false (bool) is accepted", "main",
     _OK_MAIN.replace("    needs: [build, approve-release]",
                      "    needs: [build, approve-release]\n    continue-on-error: false"), None),
    ('continue-on-error: "false" (str) is accepted', "main",
     _OK_MAIN.replace("    needs: [build, approve-release]",
                      '    needs: [build, approve-release]\n    continue-on-error: "false"'), None),
    # These two anchor on `build`'s "    needs: [plan]" line (the release job's own needs is now
    # the two-item "[build, approve-release]", which a scalar cannot represent losslessly).
    # `build` still carries a genuine single-item needs list, so retargeting these rows onto
    # `release` would either drop a dependency or require inventing new semantics; leaving them on
    # `build` preserves the original list-to-scalar test exactly, and adding no `if:`/`needs:`
    # collision (build's own `if:` line is untouched by either mutation).
    # Both rows below now name an explicit `1` count: since V9's `wheels` consumer (added below)
    # shares the identical "    needs: [plan]" text with `build`, an unbounded .replace() would
    # rewrite BOTH jobs' needs: here, which is not what either row is testing. `1` pins these back
    # to their original, single-consumer meaning — `build` is always the first occurrence.
    ("needs: as a SCALAR string still walks", "main",
     _OK_MAIN.replace("    needs: [plan]", "    needs: plan", 1), None),
    ("needs: scalar pointing at an ungated job reds", "main",
     _OK_MAIN.replace("    needs: [plan]", "    needs: release-pr", 1), "is not gated"),
    ("napi prepublish without --no-gh-release", "main",
     _OK_MAIN.replace("run: release-plz release", "run: napi prepublish --npm-dir npm"),
     "without --no-gh-release"),
    ("napi prepublish with --no-gh-release is clean", "main",
     _OK_MAIN.replace("run: release-plz release",
                      "run: napi prepublish --no-gh-release --npm-dir npm"), None),
    ("job-level if: false is MORE restrictive, so clean", "main",
     _OK_MAIN.replace("    needs: [build, approve-release]",
                      "    needs: [build, approve-release]\n    if: false"), None),
    ("called workflow that is workflow_call-only may publish", "called",
     "on:\n  workflow_call:\njobs:\n  build:\n    steps: [{run: twine upload dist/*}]\n", None),
    ("called workflow with pull_request may NOT publish", "called",
     ("on:\n  workflow_call:\n  pull_request:\n    branches:\n      - main\n"
      "jobs:\n  build:\n    steps: [{run: twine upload dist/*}]\n"), "workflow_call-ONLY"),
    ("called workflow with no publish step is clean", "called",
     ("on:\n  workflow_call:\n  pull_request:\n    branches:\n      - main\n"
      "jobs:\n  build:\n    steps: [{run: maturin build}]\n"), None),

    # --- Fix round 1 additions -------------------------------------------------------------
    ("Critical 1: case-insensitive Always() bypass", "main",
     _OK_MAIN.replace("    needs: [build, approve-release]",
                      "    needs: [build, approve-release]\n    if: Always()"),
     "status function"),
    ("Critical 1: case-insensitive ALWAYS() wrapped form", "main",
     _OK_MAIN.replace("    needs: [build, approve-release]",
                      "    needs: [build, approve-release]\n    if: ${{ ALWAYS() }}"),
     "status function"),
    ("Critical 1: case-insensitive !Cancelled() bypass", "main",
     _OK_MAIN.replace("    needs: [build, approve-release]",
                      "    needs: [build, approve-release]\n    if: ${{ !Cancelled() }}"),
     "status function"),
    ("Important 3: napi prepublish --dry-run in a called workflow is not a publish", "called",
     ("on:\n  workflow_call:\n  pull_request:\n    branches:\n      - main\n"
      "jobs:\n  build:\n    steps: [{run: pnpm exec napi prepublish --dry-run --no-gh-release "
      "--npm-dir npm}]\n"), None),
    ("Important 4: V5 is not fooled by a decoy --no-gh-release mention on another line", "main",
     _OK_MAIN.replace(
         "steps: [{run: release-plz release}]",
         "steps:\n      - run: |\n          "
         "echo \"decoy mention of --no-gh-release here\"\n          "
         "napi prepublish --npm-dir npm"),
     "without --no-gh-release"),
    ("Important 6: V5 still applies to an UNGATED_JOBS member", "main",
     _OK_MAIN.replace("steps: [{run: echo hi}]", "steps: [{run: napi prepublish --npm-dir npm}]", 1),
     "without --no-gh-release"),
    ("Ruling 8: continue-on-error on an UNGATED_JOBS member is not V3/V4's concern", "main",
     _OK_MAIN.replace(
         "  release-pr:\n    runs-on: ubuntu-latest\n    steps: [{run: echo hi}]",
         "  release-pr:\n    runs-on: ubuntu-latest\n    continue-on-error: true\n"
         "    steps: [{run: echo hi}]"),
     None),
    ("Minor 10: explicit !!str tag on the gate expression parses correctly", "main",
     _OK_MAIN.replace("if: vars.PAIGASUS_RELEASE_ENABLED == 'true'",
                      "if: !!str vars.PAIGASUS_RELEASE_ENABLED == 'true'"), None),
    ("Minor 10: folded >- scalar gate form is accepted", "main",
     _OK_MAIN.replace("    if: vars.PAIGASUS_RELEASE_ENABLED == 'true'",
                      "    if: >-\n      vars.PAIGASUS_RELEASE_ENABLED == 'true'"), None),

    # --- Fix round 2 additions (Important 1: command-segment scoping) ----------------------
    ("R2 Important 1: chained && hides the missing flag from a whole-line test", "main",
     _OK_MAIN.replace(
         "steps: [{run: release-plz release}]",
         "steps:\n      - run: |\n          "
         'napi prepublish --npm-dir npm && echo "always pass --no-gh-release"'),
     "without --no-gh-release"),
    ("R2 Important 1 CONTROL: the flag IS in the invocation's own segment, so this stays clean",
     "main",
     _OK_MAIN.replace(
         "steps: [{run: release-plz release}]",
         "steps:\n      - run: |\n          "
         "napi prepublish --no-gh-release --npm-dir npm && echo done"),
     None),
    ("R2 Important 1: a trailing '# remember --no-gh-release' comment does not count", "main",
     _OK_MAIN.replace(
         "steps: [{run: release-plz release}]",
         "steps:\n      - run: |\n          "
         "napi prepublish --npm-dir npm  # remember --no-gh-release"),
     "without --no-gh-release"),
    ("R2 Important 1: job_publishes sees a real publish chained with a decoy --dry-run", "called",
     ("on:\n  workflow_call:\n  pull_request:\n    branches:\n      - main\n"
      "jobs:\n  build:\n    steps:\n      - run: |\n          "
      'npm publish && echo "not --dry-run"\n'),
     "workflow_call-ONLY"),

    # --- V8 additions (the approval boundary, both directions) -----------------------------
    ("V8a: no approve-release job at all", "main",
     _OK_MAIN.replace("  approve-release:\n    needs: [build]\n"
                      "    environment: release-approval\n    runs-on: ubuntu-latest\n"
                      "    steps: [{run: echo approved}]\n", ""),
     "V8a"),
    ("V8a: approve-release without an environment", "main",
     _OK_MAIN.replace("    environment: release-approval\n", ""), "V8a"),
    ("V8b: a real publish upstream of approval", "main",
     _OK_MAIN.replace("steps: [{run: echo build}]", "steps: [{run: cargo publish}]"), "V8b"),
    ("V8b CONTROL: a --dry-run publish upstream of approval is clean", "main",
     _OK_MAIN.replace("steps: [{run: echo build}]",
                      "steps: [{run: cargo publish --dry-run}]"), None),
    ("V8b: a uses:-shaped publish upstream of approval", "main",
     _OK_MAIN.replace("steps: [{run: echo build}]",
                      "steps: [{uses: pypa/gh-action-pypi-publish@v1}]"), "V8b"),
    ("V8c: approve-release dropped from release's needs", "main",
     _OK_MAIN.replace("    needs: [build, approve-release]", "    needs: [build]"), "V8c"),

    # --- V8 fix round 1 additions (Important 2, Minor 1, Minor 4) --------------------------
    # Important 2: the --dry-run exemption needs adjacency, not a bare substring test. Both
    # measured false-cleans genuinely publish.
    ("V8 fix1 Important 2: FLAGS=--dry-run is a shell assignment, never reaches cargo", "main",
     _OK_MAIN.replace("steps: [{run: echo build}]",
                      "steps: [{run: FLAGS=--dry-run cargo publish}]"), "V8b"),
    ("V8 fix1 Important 2: npm publish --dry-run=false still publishes for real", "main",
     _OK_MAIN.replace("steps: [{run: echo build}]",
                      "steps: [{run: npm publish --dry-run=false}]"), "V8b"),
    # Minor 1: the V8b message for a publish step inside approve-release ITSELF used to read
    # "runs upstream of 'approve-release'" about approve-release, which is nonsense.
    # SMA-658: the wording moved from "IS the approval gate" to "IS an approval gate" when V8
    # became per-chain (a file may now have more than one approval job, so "the" no longer
    # holds). This fixture is updated to match the new, deliberate wording.
    ("V8 fix1 Minor 1: a publish step inside approve-release itself gets its own wording", "main",
     _OK_MAIN.replace("steps: [{run: echo approved}]", "steps: [{run: cargo publish}]"),
     "IS an approval gate"),
    # Minor 4: an environment: mapping with a url: but no name: is not a NAMED environment —
    # GitHub rejects it outright, so it must not satisfy V8a either.
    ("V8 fix1 Minor 4: environment: {url: ...} with no name: is not a named gate", "main",
     _OK_MAIN.replace("environment: release-approval", "environment: {url: 'https://x'}"), "V8a"),
    ("V8 fix1 Minor 4 CONTROL: environment: {name: ..., url: ...} is accepted", "main",
     _OK_MAIN.replace("environment: release-approval",
                      "environment: {name: release-approval, url: 'https://x'}"), None),

    # --- V8 fix round 2 additions (N1, N2) ---------------------------------------------------
    # N1: the SPACE-separated form of the false/0 negation had no dedicated fixture. Measured
    # against real npm 11.11.0: `npm publish --dry-run false` resolves dry-run=false and really
    # publishes.
    ("V8 fix2 N1: npm publish --dry-run false (space form) still publishes for real", "main",
     _OK_MAIN.replace("steps: [{run: echo build}]",
                      "steps: [{run: npm publish --dry-run false}]"), "V8b"),
    # N2: a LATER negating token was never seen — the old code exempted on the FIRST qualifying
    # `--dry-run` and stopped scanning. Both measured against real npm 11.11.0 / clipanion
    # 4.0.0-rc.4 (both last-flag-wins): the tool really publishes in both shapes.
    ("V8 fix2 N2: a later --no-dry-run overrides an earlier --dry-run", "main",
     _OK_MAIN.replace("steps: [{run: echo build}]",
                      "steps: [{run: npm publish --dry-run --no-dry-run}]"), "V8b"),
    ("V8 fix2 N2: a later --dry-run=false overrides an earlier --dry-run", "main",
     _OK_MAIN.replace("steps: [{run: echo build}]",
                      "steps: [{run: npm publish --dry-run --dry-run=false}]"), "V8b"),

    # --- V8 fix round 3 addition (Critical 1) ------------------------------------------------
    # The round-2 rewrite deleted the general `if tail.startswith("="): continue` fail-closed
    # rule along with the per-occurrence loop it lived in, and nothing pinned that rule — the
    # only existing `=`-form row (fix round 1's) uses the literal value `false`, which the
    # negation regex still happens to cover on its own. A NON-LITERAL `=` value — a shell
    # variable, or, worse, a `${{ }}` workflow expression this guard cannot evaluate at scan
    # time — must still fail closed. Without this row, deleting the restored `=`-form check goes
    # undetected exactly as it did the first time.
    ("V8 fix3 C1: --dry-run=$DRY_RUN (a non-literal value) must fail closed, not read exempt",
     "main",
     _OK_MAIN.replace("steps: [{run: echo build}]",
                      "steps: [{run: npm publish --dry-run=$DRY_RUN}]"), "V8b"),

    # --- V8 fix round 4 additions (Important 1, Important 2) ---------------------------------
    # Important 1. The round-3 rule above lived INSIDE the per-occurrence loop, and that loop
    # returns on the FIRST occurrence it accepts. So one bare `--dry-run` token in front of the
    # `=` form made the guard stop scanning before it ever reached the `=` form, and the
    # negation scan sees only the two literal falsey values. Measured on npm 11.11.0:
    # `--dry-run --dry-run=false` resolves dry-run=false, so a `--dry-run=<value>` this guard
    # cannot evaluate must fail closed even when a bare `--dry-run` precedes it. Without this
    # row, hoisting the `=` rule back into the loop goes undetected.
    ("V8 fix4 I1: a bare --dry-run in front of --dry-run=$DRY_RUN must not exempt", "main",
     _OK_MAIN.replace("steps: [{run: echo build}]",
                      "steps: [{run: npm publish --dry-run --dry-run=$DRY_RUN}]"), "V8b"),
    # Important 2. The flag regex used `--dry-run\b`, and `-` is a non-word character, so a
    # SUFFIXED flag satisfied it. Measured on npm 11.11.0: `--dry-run-x` warns `Unknown cli
    # config`, sets `dry-run-x`, leaves `dry-run` UNSET, and really publishes. Nothing pinned the
    # anchor: removing it outright survived the whole self-test.
    ("V8 fix4 I2: --dry-run-x is a different flag and does not exempt", "main",
     _OK_MAIN.replace("steps: [{run: echo build}]",
                      "steps: [{run: npm publish --dry-run-x}]"), "V8b"),

    # --- Fix round 3 additions (Critical 2, Important 3, Important 4) ----------------------
    # Critical 2, both directions. The RED direction is the defect: this exact three-step job was
    # measured passing the whole guard at exit 0 before V7 existed. The two CLEAN directions are
    # the false-red controls that keep V7 usable against the real repository.
    ("R3 Critical 2: an UNGATED_JOBS member containing publish steps reds", "main",
     _OK_MAIN.replace(
         "steps: [{run: echo hi}]",
         "steps:\n      - run: cargo publish -p paigasus-kernel\n"
         "      - run: npm publish --provenance --access public\n"
         "      - uses: pypa/gh-action-pypi-publish@v1", 1),
     "exempt from the gate"),
    ("R3 Critical 2 CONTROL: `release-plz release-pr` in an UNGATED_JOBS member stays clean",
     "main",
     _OK_MAIN.replace("steps: [{run: echo hi}]",
                      "steps: [{run: release-plz release-pr --output json}]", 1),
     None),
    ("R3 Critical 2: the BOUNDED marker still catches a real `release-plz release` when exempt",
     "main",
     _OK_MAIN.replace("steps: [{run: echo hi}]",
                      "steps: [{run: release-plz release --output json}]", 1),
     "exempt from the gate"),

    # Important 3 — the four publish verbs this repo's own tooling uses, which PUBLISH_MARKERS
    # omitted. `wheels.yml` IS a maturin workflow carrying pull_request and push.
    ("R3 Important 3: maturin publish in a non-workflow_call-only callee reds", "called",
     ("on:\n  workflow_call:\n  pull_request:\n    branches:\n      - main\n"
      "jobs:\n  build:\n    steps: [{run: maturin publish --skip-existing}]\n"),
     "workflow_call-ONLY"),
    ("R3 Important 3: maturin upload reds the same way", "called",
     ("on:\n  workflow_call:\n  push:\n    branches:\n      - main\n"
      "jobs:\n  build:\n    steps: [{run: maturin upload dist/*}]\n"),
     "workflow_call-ONLY"),
    ("R3 Important 3: the Python package manager publish reds the same way", "called",
     ("on:\n  workflow_call:\n  pull_request:\n    branches:\n      - main\n"
      "jobs:\n  build:\n    steps: [{run: uv publish --trusted-publishing always}]\n"),
     "workflow_call-ONLY"),
    ("R3 Important 3: yarn publish reds the same way", "called",
     ("on:\n  workflow_call:\n  pull_request:\n    branches:\n      - main\n"
      "jobs:\n  build:\n    steps: [{run: yarn publish --access public}]\n"),
     "workflow_call-ONLY"),

    # Important 4 — V5 on a CALLED workflow. `--dry-run` is present on purpose: it keeps V6/V7
    # silent, so the only thing this row can be reporting is V5 itself.
    ("R3 Important 4: V5 now reaches a CALLED workflow's napi prepublish", "called",
     ("on:\n  workflow_call:\n  pull_request:\n    branches:\n      - main\n"
      "jobs:\n  build:\n    steps: [{run: pnpm exec napi prepublish --dry-run --npm-dir npm}]\n"),
     "without --no-gh-release"),
    ("R3 Important 4 CONTROL: a called workflow carrying the flag stays clean", "called",
     ("on:\n  workflow_call:\n  pull_request:\n    branches:\n      - main\n"
      "jobs:\n  build:\n    steps: [{run: pnpm exec napi prepublish --dry-run --no-gh-release "
      "--npm-dir npm}]\n"),
     None),

    # --- CodeRabbit round 1 additions (finding 2: V5 whitespace tolerance) -----------------
    ("CR1 finding 2: V5 catches a two-space `napi  prepublish` without --no-gh-release", "main",
     _OK_MAIN.replace("run: release-plz release", "run: napi  prepublish --npm-dir npm"),
     "without --no-gh-release"),
    # CR2: a shell ENVIRONMENT ASSIGNMENT is not an argument. The flag never reaches napi here,
    # so the invocation keeps napi's default GitHub-release behaviour and must RED.
    ("CR2: `NOTE=--no-gh-release` before the command does not satisfy V5", "main",
     _OK_MAIN.replace("run: release-plz release",
                      "run: NOTE=--no-gh-release napi prepublish --npm-dir npm"),
     "without --no-gh-release"),
    # ...and the control, so the position check cannot be "fixed" into rejecting every real
    # invocation: the flag AFTER the command is what a correct call looks like.
    ("CR2 control: the flag after the command still passes", "main",
     _OK_MAIN.replace("run: release-plz release",
                      "run: napi prepublish --no-gh-release --npm-dir npm"),
     None),

    # --- V9 additions (the plan job's output wiring and fail-safe polarity) ----------------
    # `_OK_MAIN` now carries TWO consumers of `plan` — `build` (bare `if:` form) and `wheels`
    # (wrapped `${{ }}` form, added deliberately to disambiguate: it keeps every row below from
    # accidentally mutating both consumers at once via a shared anchor string). Real release.yml
    # has three (wheels, prebuild, proto-dist); two is enough to prove "EVERY consumer", not "SOME
    # consumer".
    ("V9a: the plan job renamed out from under V9", "main",
     _OK_MAIN.replace("  plan:\n", "  planning:\n")
             .replace("needs: [plan]", "needs: [planning]")
             .replace("needs.plan.outputs", "needs.planning.outputs"), "V9a"),
    # Fix round 1, I2. V9a is a conjunction — `plan` exists AND at least one job names it in
    # needs: — and only the first conjunct had a row. `plan` stays present and correctly wired
    # here; both consumers are re-gated DIRECTLY on the release flag instead of via needs: [plan],
    # so V1 stays satisfied and this is the ONLY thing that reds.
    ("V9a: plan exists but nothing reads it (every direct consumer re-gated on the flag instead)",
     "main",
     _OK_MAIN.replace(
         "    needs: [plan]\n    if: needs.plan.outputs.nothing_to_release != 'true'\n",
         "    if: vars.PAIGASUS_RELEASE_ENABLED == 'true'\n")
             .replace(
         "    needs: [plan]\n    if: ${{ needs.plan.outputs.nothing_to_release != 'true' }}\n",
         "    if: vars.PAIGASUS_RELEASE_ENABLED == 'true'\n"),
     "V9a: no job names 'plan' in needs:"),
    ("V9b: an INVERTED consumer condition", "main",
     _OK_MAIN.replace("if: needs.plan.outputs.nothing_to_release != 'true'",
                      "if: needs.plan.outputs.nothing_to_release == 'true'"), "V9b"),
    ("V9b: == 'false' fails closed and is not accepted", "main",
     _OK_MAIN.replace("if: needs.plan.outputs.nothing_to_release != 'true'",
                      "if: needs.plan.outputs.nothing_to_release == 'false'"), "V9b"),
    ("V9b: a consumer with no if: at all", "main",
     _OK_MAIN.replace("    if: needs.plan.outputs.nothing_to_release != 'true'\n", ""), "V9b"),
    ("V9b CONTROL: the ${{ }} wrapping is accepted", "main",
     _OK_MAIN.replace("if: needs.plan.outputs.nothing_to_release != 'true'",
                      "if: ${{ needs.plan.outputs.nothing_to_release != 'true' }}"), None),
    # This is the required addition: `build`'s bare-form `if:` is untouched here, and only
    # `wheels`'s wrapped-form `if:` is inverted (the anchor below matches wheels's exact literal
    # text and nothing else in `_OK_MAIN`). A `plan_contract_violations` that stops at the FIRST
    # bad consumer, rather than checking EVERY one, would pass this row for the wrong reason
    # (build's `if:` alone is fine) — it must still red, naming 'wheels'.
    ("V9b: EVERY consumer must be checked, not just one — wheels alone goes bad", "main",
     _OK_MAIN.replace("if: ${{ needs.plan.outputs.nothing_to_release != 'true' }}",
                      "if: ${{ needs.plan.outputs.nothing_to_release == 'true' }}"), "V9b"),
    ("V9c: the outputs mapping is missing", "main",
     _OK_MAIN.replace("    outputs:\n      nothing_to_release: "
                      "${{ steps.decide.outputs.nothing_to_release }}\n", ""), "V9c"),
    ("V9c: the mapping names a step id that does not exist", "main",
     _OK_MAIN.replace("${{ steps.decide.outputs.nothing_to_release }}",
                      "${{ steps.decdie.outputs.nothing_to_release }}"), "V9c"),
    # Fix round 1, I3. The "names no steps.<id>" branch — the one that catches a HARDCODED
    # `outputs:` mapping, the most direct drop-every-release wiring there is — had no dedicated
    # row. `plan` itself is otherwise untouched (still gated, `decide` still runs the real
    # checker); only the mapping value is replaced with a literal.
    ("V9c: outputs.nothing_to_release is a hardcoded literal, not a steps.<id> reference", "main",
     _OK_MAIN.replace(
         "nothing_to_release: ${{ steps.decide.outputs.nothing_to_release }}",
         "nothing_to_release: 'false'"),
     "which names no steps"),
    ("V9d: the decision step no longer invokes the checker", "main",
     _OK_MAIN.replace("run: ci/release-plan/run.sh --github-output",
                      "run: echo nothing_to_release=true >> \"$GITHUB_OUTPUT\""), "V9d"),
    # Fix round 1, I1. V9d used to search the WHOLE job's `run:` text, not just the DECISION
    # step (the one V9c resolves via outputs.nothing_to_release's steps.<id> reference). This row
    # is the measured fail-green: `decide` runs an inline echo (never touches the real checker),
    # and an unrelated LATER step happens to invoke the script with an unrelated flag. A
    # whole-job scan finds the script text somewhere in the job and reports clean; scoped to the
    # decision step alone, it must still red.
    ("V9d fix1: decide runs an inline echo while an unrelated step invokes the checker", "main",
     _OK_MAIN.replace(
         "      - id: decide\n        run: ci/release-plan/run.sh --github-output\n",
         "      - id: decide\n"
         "        run: echo \"nothing_to_release=true\" >> \"$GITHUB_OUTPUT\"\n"
         "      - run: ci/release-plan/run.sh --help\n"),
     "V9d"),
    # SMA-603 fix wave, 2c. V9d was a raw substring test over the decision step's `run:` text, so
    # a COMMENT naming the script satisfied it while the step hardcoded the answer. This is the
    # measured bypass, in the exact shape a reader would write it.
    ("V9d fix-wave: a COMMENT naming the script does not count as invoking it", "main",
     _OK_MAIN.replace(
         "      - id: decide\n        run: ci/release-plan/run.sh --github-output\n",
         "      - id: decide\n"
         "        run: |\n"
         "          # ci/release-plan/run.sh --github-output decides this\n"
         "          echo \"nothing_to_release=true\" >> \"$GITHUB_OUTPUT\"\n"),
     "V9d"),
    # ...and the same class one step further: the script really RUNS, but with a flag that writes
    # no output at all. `--self-test` exits 0 and appends nothing, so the job output stays unset.
    ("V9d fix-wave: the decision step runs the script with the wrong flag", "main",
     _OK_MAIN.replace("run: ci/release-plan/run.sh --github-output",
                      "run: ci/release-plan/run.sh --self-test"), "V9d"),
    # ...and a trailing-comment CONTROL: a real invocation carrying a comment must stay accepted,
    # or the fix above would red the legitimate form it is meant to allow.
    ("V9d fix-wave CONTROL: a real invocation with a trailing comment is accepted", "main",
     _OK_MAIN.replace("run: ci/release-plan/run.sh --github-output",
                      "run: ci/release-plan/run.sh --github-output  # the decision"), None),
    # ...and an env-prefixed CONTROL, the shape a `GITHUB_EVENT_NAME=... ` prefix would take.
    ("V9d fix-wave CONTROL: a leading env assignment and a bash prefix are accepted", "main",
     _OK_MAIN.replace("run: ci/release-plan/run.sh --github-output",
                      "run: GITHUB_EVENT_NAME=push bash ./ci/release-plan/run.sh --github-output"),
     None),
    # SMA-603 fix wave, 2d. V9c used `_PLAN_STEP_RE.search`, so ANY expression merely CONTAINING
    # the step reference passed — including one that resolves to a constant. GitHub's `||` yields
    # its right operand when the left is the empty string, so an unset step output becomes the
    # literal 'true' and every consumer SKIPS. That is the branch's central property, inverted in
    # one edit, and nothing red before this row.
    ("V9c fix-wave: the outputs expression defaults to 'true' via ||", "main",
     _OK_MAIN.replace(
         "nothing_to_release: ${{ steps.decide.outputs.nothing_to_release }}",
         "nothing_to_release: ${{ steps.decide.outputs.nothing_to_release || 'true' }}"),
     "V9c"),
    # ...and the concatenation shape, which the `search` form also accepted.
    ("V9c fix-wave: the outputs expression is a concatenation, not the bare reference", "main",
     _OK_MAIN.replace(
         "nothing_to_release: ${{ steps.decide.outputs.nothing_to_release }}",
         "nothing_to_release: true${{ steps.decide.outputs.nothing_to_release }}"),
     "V9c"),
    # SMA-603 fix wave, 2g — the re-judged parked finding B2, verbatim. The checker really runs;
    # the next line in the SAME step overwrites its verdict. V9c and V9d both pass on this shape.
    ("V9e fix-wave: the decision step overwrites $GITHUB_OUTPUT after running the checker", "main",
     _OK_MAIN.replace(
         "      - id: decide\n        run: ci/release-plan/run.sh --github-output\n",
         "      - id: decide\n"
         "        run: |\n"
         "          ci/release-plan/run.sh --github-output\n"
         "          echo \"nothing_to_release=true\" > \"$GITHUB_OUTPUT\"\n"),
     "V9e"),
    # ...and the same class on ONE line, via a `;` chain, which command_segments splits.
    ("V9e fix-wave: a `;`-chained overwrite in the decision step's one line", "main",
     _OK_MAIN.replace(
         "run: ci/release-plan/run.sh --github-output",
         "run: ci/release-plan/run.sh --github-output; "
         "echo nothing_to_release=true > \"$GITHUB_OUTPUT\""),
     "V9e"),
    # ...and the CONTROL: a block-scalar `run:` holding ONLY the invocation stays clean, so V9e
    # pins the command COUNT rather than the YAML scalar style.
    ("V9e fix-wave CONTROL: a block scalar holding only the invocation is accepted", "main",
     _OK_MAIN.replace(
         "      - id: decide\n        run: ci/release-plan/run.sh --github-output\n",
         "      - id: decide\n"
         "        run: |\n"
         "          # the decision\n"
         "          ci/release-plan/run.sh --github-output\n"),
     None),
    # ...and the CONTROL for the whitespace tolerance the strict form deliberately keeps.
    ("V9c fix-wave CONTROL: extra whitespace inside ${{ }} is accepted", "main",
     _OK_MAIN.replace(
         "nothing_to_release: ${{ steps.decide.outputs.nothing_to_release }}",
         "nothing_to_release: ${{   steps.decide.outputs.nothing_to_release   }}"),
     None),

    # --- V10 (SMA-602): no registry publish credential in the release path -----------------
    ("V10 npm token in a step env", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - env:\n"
         "          NODE_AUTH_TOKEN: ${{ secrets.NPM_TOKEN }}\n"
         "        run: npm publish\n"),
     "references NODE_AUTH_TOKEN"),
    ("V10 pypi token in a step with:", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - uses: pypa/gh-action-pypi-publish@v1\n"
         "        with:\n"
         "          password: ${{ secrets.PYPI_API_TOKEN }}\n"),
     "references PYPI_API_TOKEN"),
    ("V10 npmrc authToken written in a run:", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         '    steps: [{run: \'echo "//registry.npmjs.org/:_authToken=x" > "$HOME/.npmrc"\'}]'),
     "writes an npm _authToken"),
    # NEGATIVE CONTROL, and the most important row here. Without it, a future edit could ban the
    # whole `secrets` context and every other V10 row would still pass — while breaking the App
    # token mint and reding ci/workflow-credentials/run.sh's control row.
    ("V10 App secrets stay clean", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - env:\n"
         "          APP_ID: ${{ secrets.PAIGASUS_BOT_APP_ID }}\n"
         "          KEY: ${{ secrets.PAIGASUS_BOT_PRIVATE_KEY }}\n"
         "        run: release-plz release\n"),
     None),

    # --- V10 fix round 1, Important 1: the check_called call site had no fixture coverage ------
    # (all four original V10 rows were kind "main"), so deleting that call site left --self-test
    # green — the exact SMA-579 V5 failure shape the brief warned about.
    ("V10 called workflow with a step env NPM_TOKEN reds too", "called",
     ("on:\n  workflow_call:\n  pull_request:\n    branches:\n      - main\n"
      "jobs:\n  build:\n    steps:\n      - env:\n"
      "          NPM_TOKEN: ${{ secrets.NPM_TOKEN }}\n        run: echo hi\n"),
     "references NPM_TOKEN"),

    # --- V10 fix round 1, Important 2: NPM_TOKEN was an unasserted member of the ban list -------
    # (the only fixture containing it also contained NODE_AUTH_TOKEN in the same scanned text, so
    # `want` never actually pinned on the NPM_TOKEN verdict). Isolated so NPM_TOKEN is the ONLY
    # banned string present.
    ("V10 npm token alone in a step with:", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - uses: some-org/some-publish-action@v1\n"
         "        with:\n"
         "          token: ${{ secrets.NPM_TOKEN }}\n"),
     "references NPM_TOKEN"),

    # --- V10 fix round 1, Important 3: the WORKFLOW-level env: block was unscanned -------------
    # (the spec, §5.4, is unqualified — "no PYPI_API_TOKEN, NPM_TOKEN or NODE_AUTH_TOKEN
    # reference" — so a credential lifted from a step env: to the workflow root must still red).
    ("V10 workflow-level env: is scanned too", "main",
     _OK_MAIN.replace(
         "      - main\njobs:\n",
         "      - main\nenv:\n  NPM_TOKEN: ${{ secrets.NPM_TOKEN }}\njobs:\n"),
     "references NPM_TOKEN"),
    ("V10 called workflow-level env: is scanned too", "called",
     ("on:\n  workflow_call:\n  pull_request:\n    branches:\n      - main\n"
      "env:\n  NPM_TOKEN: ${{ secrets.NPM_TOKEN }}\n"
      "jobs:\n  build:\n    steps: [{run: echo hi}]\n"),
     "references NPM_TOKEN"),

    # --- V10 fix round 1, Minor 4: job container:/services: env: was unscanned -----------------
    # (both accept the `secrets` context the same way a step env: does).
    ("V10 job container env: is scanned", "main",
     _OK_MAIN.replace(
         "  release:\n    needs: [build, approve-release]\n    runs-on: ubuntu-latest\n"
         "    steps: [{run: release-plz release}]\n",
         "  release:\n    needs: [build, approve-release]\n    runs-on: ubuntu-latest\n"
         "    container:\n      image: node:20\n      env:\n"
         "        NPM_TOKEN: ${{ secrets.NPM_TOKEN }}\n"
         "    steps: [{run: release-plz release}]\n"),
     "references NPM_TOKEN"),
    ("V10 job services.<id>.env: is scanned", "main",
     _OK_MAIN.replace(
         "  release:\n    needs: [build, approve-release]\n    runs-on: ubuntu-latest\n"
         "    steps: [{run: release-plz release}]\n",
         "  release:\n    needs: [build, approve-release]\n    runs-on: ubuntu-latest\n"
         "    services:\n      registry:\n        image: verdaccio/verdaccio\n        env:\n"
         "          NPM_TOKEN: ${{ secrets.NPM_TOKEN }}\n"
         "    steps: [{run: release-plz release}]\n"),
     "references NPM_TOKEN"),

    # --- V10 fix round 1, Minor 5: job-level secrets:/with: on a reusable-workflow-call job -----
    # was unscanned (job_publishes and this scan's step-level code are both blind to that shape —
    # V8d's own docstring names the same job_publishes gap for a different check).
    ("V10 job-level secrets: on a reusable workflow call reds", "main",
     _OK_MAIN.replace(
         "  release:\n    needs: [build, approve-release]\n    runs-on: ubuntu-latest\n"
         "    steps: [{run: release-plz release}]\n",
         "  release:\n    needs: [build, approve-release]\n"
         "    uses: ./.github/workflows/does-not-exist.yml\n"
         "    secrets:\n      PYPI_API_TOKEN: ${{ secrets.PYPI_API_TOKEN }}\n"),
     "references PYPI_API_TOKEN"),
    ("V10 job-level with: on a reusable workflow call reds", "main",
     _OK_MAIN.replace(
         "  release:\n    needs: [build, approve-release]\n    runs-on: ubuntu-latest\n"
         "    steps: [{run: release-plz release}]\n",
         "  release:\n    needs: [build, approve-release]\n"
         "    uses: ./.github/workflows/does-not-exist.yml\n"
         "    with:\n      npm-token: ${{ secrets.NPM_TOKEN }}\n"),
     "references NPM_TOKEN"),
    # CONTROL, and the reason Minor 5 does not try to close `secrets: inherit` too: it is a
    # STRING, not a mapping, and names nothing a name-based check can catch. Documented as a
    # limitation (README L23), not fixed — this row proves it neither crashes nor false-positives.
    ("V10 job-level secrets: inherit stays clean (documented limitation, README L23)", "main",
     _OK_MAIN.replace(
         "  release:\n    needs: [build, approve-release]\n    runs-on: ubuntu-latest\n"
         "    steps: [{run: release-plz release}]\n",
         "  release:\n    needs: [build, approve-release]\n"
         "    uses: ./.github/workflows/does-not-exist.yml\n"
         "    secrets: inherit\n"),
     None),

    # --- V10 fix round 2, Important: `container:` accepts a bare image-reference STRING as a
    # documented GitHub Actions shorthand (SchemaStore schema: oneOf [string, object]) — a string
    # carries no env: to scan, so the scan must SKIP it rather than infra() on it. MEASURED before
    # this fix: `container: <image>` aborted the whole guard at exit 2 on this valid shape.
    ("V10 job-level container: string shorthand is accepted, not aborted", "main",
     _OK_MAIN.replace(
         "  release:\n    needs: [build, approve-release]\n    runs-on: ubuntu-latest\n"
         "    steps: [{run: release-plz release}]\n",
         "  release:\n    needs: [build, approve-release]\n    runs-on: ubuntu-latest\n"
         "    container: postgres:16\n"
         "    steps: [{run: release-plz release}]\n"),
     None),

    # --- V10 final review, Important 1: three rules strictly stronger than the denylist -------
    # Every row below was MEASURED as a V10 bypass (guard exit 0) against the real release.yml
    # before the rule existed.

    # Rule 1 — the secret-name allowlist. This is the rollback shape from design §9: a NEW
    # project-scoped PyPI token gets a NEW secret name and sails past BANNED_PUBLISH_CREDENTIALS.
    ("V10 rule 1: an unpinned secret name reds even though no denylist holds it", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - uses: pypa/gh-action-pypi-publish@v1\n"
         "        with:\n"
         "          packages-dir: dist\n"
         "          password: ${{ secrets.PYPI_PROJECT_TOKEN }}\n"),
     "references the secret PYPI_PROJECT_TOKEN"),
    # Rule 1 reaches scopes publish_credential_violations never walks — here a job-level `if:`.
    # SMA-602 fix wave, F4: this row's LABEL said "job if:" and its BODY inserted a job `env:`,
    # a scope publish_credential_violations already covers — so the walk-only claim it was
    # written to pin was never exercised. It now uses a real job `if:`, in the BARE (unwrapped)
    # form GitHub also evaluates as an expression, which no `${{ }}` span extraction can see.
    ("V10 rule 1: a secret referenced from a bare job if: reds too", "main",
     _OK_MAIN.replace(
         "  release:\n    needs: [build, approve-release]\n",
         "  release:\n    needs: [build, approve-release]\n"
         "    if: secrets.SOME_OTHER_TOKEN != ''\n"),
     "references the secret SOME_OTHER_TOKEN"),
    # ...and a second walk-only scope, so narrowing the walk cannot survive by covering `if:`
    # alone. A job-level `concurrency: group:` is reachable from no scope
    # publish_credential_violations enumerates.
    ("V10 rule 1: a secret in a job concurrency: group: reds (walk-only scope)", "main",
     _OK_MAIN.replace(
         "  release:\n    needs: [build, approve-release]\n",
         "  release:\n    needs: [build, approve-release]\n"
         "    concurrency:\n      group: ${{ secrets.CONCURRENCY_TOKEN }}\n"),
     "references the secret CONCURRENCY_TOKEN"),
    # ...and a third, at the WORKFLOW level rather than inside a job: `run-name:`.
    ("V10 rule 1: a secret in the workflow run-name: reds (walk-only scope)", "main",
     _OK_MAIN.replace(
         "on:\n  push:",
         "run-name: ${{ secrets.RUN_NAME_TOKEN }}\non:\n  push:"),
     "references the secret RUN_NAME_TOKEN"),
    # Rule 2 — the KEY, whatever the value. No secret is referenced at all here, so rule 1
    # cannot see it; this is the second measured bypass.
    ("V10 rule 2: password: from an env: reference on the PyPI action reds", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - uses: pypa/gh-action-pypi-publish@v1\n"
         "        with:\n"
         "          password: ${{ env.PY_CRED }}\n"),
     "passes a password: to pypa/gh-action-pypi-publish"),
    # Rule 2 must survive the `@<sha>` pin the real steps carry, hence startswith, not equality.
    ("V10 rule 2: a sha-pinned PyPI action is matched too", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - uses: pypa/gh-action-pypi-publish"
         "@dc37677b2e1c63e2034f94d8a5b11f265b73ba33\n"
         "        with:\n"
         "          password: hunter2\n"),
     "passes a password: to pypa/gh-action-pypi-publish"),
    # Rule 2 CONTROL: the real shape. A PyPI publish step with NO password: is the whole point
    # of SMA-602 and must stay clean, or the rule would ban trusted publishing itself.
    ("V10 rule 2 control: the PyPI action without a password: stays clean", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - uses: pypa/gh-action-pypi-publish@v1\n"
         "        with:\n"
         "          packages-dir: dist\n"
         "          skip-existing: true\n"),
     None),
    # Rule 3 — `_auth`, the other live npmrc credential key.
    ("V10 rule 3: an npmrc _auth written in a run: reds", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         '    steps: [{run: \'echo "//registry.npmjs.org/:_auth=$LEGACY" > "$HOME/.npmrc"\'}]'),
     "sets an npm _auth credential"),
    # Rule 3, the environment spelling of the same key. Case-insensitive matching is what makes
    # this row work; `${{ secrets.NPM_LEGACY_AUTH }}` additionally trips rule 1, and the `want`
    # substring test is satisfied by either — so assert the _auth message specifically.
    ("V10 rule 3: NPM_CONFIG__AUTH in a step env: reds", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - env:\n"
         "          NPM_CONFIG__AUTH: ${{ secrets.NPM_LEGACY_AUTH }}\n"
         "        run: release-plz release\n"),
     "sets an npm _auth credential"),
    # Rule 3 CONTROL: `_authToken` must keep producing its OWN message and not also trip rule 3,
    # or the two rules would double-report every npmrc token. `_auth` is a prefix of
    # `_authToken`; the negative lookahead is what keeps them disjoint.
    ("V10 rule 3 control: _authToken does not also trip the _auth rule", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         '    steps: [{run: \'echo "//registry.npmjs.org/:_authToken=x" > "$HOME/.npmrc"\'}]'),
     "writes an npm _authToken"),
    # Rule 3 CONTROL: NODE_AUTH_TOKEN keeps its BANNED_PUBLISH_CREDENTIALS message. `_AUTH_` is
    # followed by an underscore, so the lookahead excludes it — one violation, not two.
    ("V10 rule 3 control: NODE_AUTH_TOKEN stays a denylist hit", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - env:\n"
         "          NODE_AUTH_TOKEN: ${{ secrets.PAIGASUS_BOT_APP_ID }}\n"
         "        run: release-plz release\n"),
     "references NODE_AUTH_TOKEN"),
    # THE CLEAN CONTROL for all three rules together. The two legitimate App secrets, referenced
    # exactly as release.yml references them, must still pass. Without this row a future edit
    # could ban the `secrets` context wholesale and every red row above would still pass — while
    # breaking the App token mint and reding ci/workflow-credentials/run.sh's control row.
    ("V10 rules 1-3 control: the two PAIGASUS_BOT_* secrets stay clean", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - uses: actions/create-github-app-token@v2\n"
         "        with:\n"
         "          app-id: ${{ secrets.PAIGASUS_BOT_APP_ID }}\n"
         "          private-key: ${{ secrets.PAIGASUS_BOT_PRIVATE_KEY }}\n"
         "      - uses: pypa/gh-action-pypi-publish@v1\n"
         "        with:\n"
         "          packages-dir: dist\n"
         "          skip-existing: true\n"),
     None),

    # --- V10 rule 1 fix round 2 (CodeRabbit + independent branch review): secret_reference_
    # violations must reach check_called too --------------------------------------------------
    ("V10 rule 1: a called workflow referencing an unpinned secret name reds", "called",
     ("on:\n  workflow_call:\n  pull_request:\n    branches:\n      - main\n"
      "jobs:\n  build:\n    steps:\n      - uses: pypa/gh-action-pypi-publish@v1\n"
      "        with:\n          packages-dir: dist\n"
      "          password: ${{ secrets.PYPI_PROJECT_TOKEN }}\n"),
     "references the secret PYPI_PROJECT_TOKEN"),
    # CONTROL: a legitimate callee that references no secret at all — the shape prebuild.yml and
    # wheels.yml actually have — must stay clean. Without this row, calling
    # secret_reference_violations from check_called with the wrong `name` (RELEASE_WORKFLOW_NAME,
    # say, instead of the callee's own filename) would silently turn on the `missing`/liveness
    # half for every callee and red this file on nothing.
    ("V10 rule 1 control: a called workflow with no secrets stays clean", "called",
     ("on:\n  workflow_call:\n  pull_request:\n    branches:\n      - main\n"
      "jobs:\n  build:\n    steps: [{run: maturin build}]\n"), None),

    # --- SMA-602 fix wave, F1: the secret-name allowlist matched ONE spelling of four ---------
    # Every row below was MEASURED as a live V10 rule-1 bypass (guard exit 0) against a copy of
    # the real release.yml before `secret_refs` replaced the old
    # `re.compile(r"secrets\.([A-Za-z_][A-Za-z0-9_]*)")`. GitHub Actions accepts all four, and
    # ci/workflow-credentials/workflow_credentials.py already pinned the same four as live
    # fixtures — which is why that file's EXPR_SPAN / STRING_LITERAL / SECRETS_CTX machinery is
    # reused here rather than a second, weaker regex being invented.
    ("F1: secrets['NAME'] bracket index reds", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - env:\n"
         "          CRED: ${{ secrets['PYPI_PROJECT_TOKEN'] }}\n"
         "        run: echo hi\n"),
     "references the secret PYPI_PROJECT_TOKEN"),
    ('F1: secrets["NAME"] double-quoted bracket index reds', "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - env:\n"
         '          CRED: ${{ secrets["PYPI_PROJECT_TOKEN"] }}\n'
         "        run: echo hi\n"),
     "references the secret PYPI_PROJECT_TOKEN"),
    ("F1: a capitalised Secrets. context reds (function/context names are case-insensitive)",
     "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - env:\n"
         "          CRED: ${{ Secrets.PYPI_PROJECT_TOKEN }}\n"
         "        run: echo hi\n"),
     "references the secret PYPI_PROJECT_TOKEN"),
    ("F1: an uppercased SECRETS. context reds", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - env:\n"
         "          CRED: ${{ SECRETS.PYPI_PROJECT_TOKEN }}\n"
         "        run: echo hi\n"),
     "references the secret PYPI_PROJECT_TOKEN"),
    # F12 — rule 2 is bound to ONE action name (`uses.startswith(PYPI_PUBLISH_ACTION)`), so a
    # hand-rolled twine upload matches NO rule of its own. Fixing F1 is what closes it in
    # practice: the unexpected secret name reds, whatever tool consumes it. This is the exact
    # shape the reviewer measured passing, and it is NOT a claim that every upload tool is
    # enumerated — see README L24.
    ("F12: a hand-rolled twine upload reds through the NAME, not the action", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - env:\n"
         "          PYPI_CRED: ${{ secrets['PYPI_NEW'] }}\n"
         '        run: twine upload -u __token__ -p "$PYPI_CRED" dist/*\n'),
     "references the secret PYPI_NEW"),
    # FAIL-CLOSED: a read of the whole context names nothing a strict-equality pin can compare,
    # so it must red rather than read clean.
    ("F1: a whole-context toJSON(secrets) read names nothing and fails closed", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - env:\n"
         "          ALL: ${{ toJSON(secrets) }}\n"
         "        run: echo hi\n"),
     "names no secret"),
    # CONTROL for the literal stripping the extraction depends on: the context name in
    # `hashFiles('secrets.txt')` sits INSIDE a string literal and is not a context read at all.
    ("F1 control: hashFiles('secrets.txt') is not a secrets read", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - env:\n"
         "          H: ${{ hashFiles('secrets.txt') }}\n"
         "        run: echo hi\n"),
     None),
    # CONTROL for the context BOUNDARY: `steps.<id>.outputs.secrets` and `inputs.secrets-file`
    # are ordinary expressions, not context reads. Both were measured false positives against a
    # bare \bsecrets\b in ci/workflow-credentials, and the same boundary is reused here.
    ("F1 control: an expression merely ENDING in .secrets is not a context read", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - env:\n"
         "          S: ${{ steps.decide.outputs.secrets }}\n"
         "        run: echo hi\n"),
     None),

    # --- SMA-602 fix wave, F6: _NPMRC_AUTH_RE matched ordinary identifiers -------------------
    # All three below were MEASURED matching the old `_auth(?![A-Za-z0-9_])` form. Each would
    # have red this gate with a message about npm credentials on a step touching no npm
    # registry, blocking every PR behind a message naming the wrong subsystem. release.yml
    # already carries a near-miss (`AUTH_REMOTE=`), included in the first row.
    ("F6: GIT_AUTH / AUTH_REMOTE in a run: are not npm credentials", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         '    steps: [{run: \'GIT_AUTH="x"; AUTH_REMOTE=origin; echo "$GIT_AUTH$AUTH_REMOTE"\'}]'),
     None),
    ("F6: a steps.app_auth.outputs reference is not an npm credential", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - env:\n"
         "          TOKEN: ${{ steps.app_auth.outputs.token }}\n"
         "        run: release-plz release\n"),
     None),
    ("F6: a CRATES_AUTH env key is not an npm credential", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         "    steps:\n"
         "      - env:\n"
         "          CRATES_AUTH: 1\n"
         "        run: release-plz release\n"),
     None),
    # ...and the TRUE positives must survive the tightening. Both spellings, both directions.
    ("F6 control: //registry/:_auth= still reds after the boundary is tightened", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         '    steps: [{run: \'echo "//registry.npmjs.org/:_auth=$LEGACY" >> "$HOME/.npmrc"\'}]'),
     "sets an npm _auth credential"),
    ("F6 control: a bare `npm config set _auth` still reds", "main",
     _OK_MAIN.replace(
         "    steps: [{run: release-plz release}]",
         '    steps: [{run: \'npm config set _auth "$LEGACY"\'}]'),
     "sets an npm _auth credential"),
    ("SMA-658 both chains present is clean", "main", _OK_IMAGES_MAIN, None),
    # S11: a row for each of the three graph shapes spec AC 9 asks for — kernel only (_OK_MAIN
    # itself, already covered by every pre-existing row), image only, and combined (the row
    # above). `build`, `wheels` and `release` are the only _OK_MAIN jobs an image-only file would
    # not have; `approve-release` stays, orphaned but harmless — V8a requires only that an
    # approval a chain actually uses exists and names an environment.
    ("SMA-658 only the image chains are present (no kernel chain)", "main",
     _OK_IMAGES_MAIN
     .replace("  build:\n    needs: [plan]\n    if: needs.plan.outputs.nothing_to_release != 'true'"
              "\n    runs-on: ubuntu-latest\n    steps: [{run: echo build}]\n", "")
     .replace("  wheels:\n    needs: [plan]\n    if: ${{ needs.plan.outputs.nothing_to_release != "
              "'true' }}\n    runs-on: ubuntu-latest\n    steps: [{run: echo wheels}]\n", "")
     .replace("  release:\n    needs: [build, approve-release]\n    runs-on: ubuntu-latest\n"
              "    steps: [{run: release-plz release}]\n", "")
     # Removing `build` above leaves `approve-release`'s `needs: [build]` dangling (a
     # reference to a job that no longer exists), which V1's is_gated() reads as "not gated"
     # — a spurious violation this row does not intend to exercise. Retargeting the `needs:`
     # to `plan` instead trades one spurious violation for another: it makes `approve-release`
     # a DIRECT consumer of `plan` in V9b's terms, and V9b then reds because it carries no
     # `if:` naming one of the accepted `plan` gate forms. So drop `needs:` entirely and gate
     # `approve-release` directly on the same top-level toggle `plan` itself uses — genuinely
     # gated, genuinely orphaned (nothing needs it), and no longer a `plan` consumer. This is
     # the ONLY thing this row tests: a document with no kernel chain is clean. Do not re-add
     # `build`, and do not make `approve-release` a `plan` consumer again — either change
     # reintroduces the spurious violation this comment exists to prevent.
     .replace("  approve-release:\n    needs: [build]\n",
              "  approve-release:\n    if: vars.PAIGASUS_RELEASE_ENABLED == 'true'\n"),
     None),
    # V8c is a TOPOLOGY rule ("a publisher must sit downstream of its own chain's approval"),
    # not a marker-detection rule. `PUBLISH_MARKERS` does not learn `crane push` until Task 6,
    # so these two rows swap the still-unrecognized `crane push` step for `cargo publish`, a
    # marker job_publishes() already detects today — that is enough to exercise the ROUTING
    # V8c checks, without pulling Task 6's markers forward. Task 6 must add the equivalent
    # topology rows using the real container markers once PUBLISH_MARKERS learns them, so the
    # two halves meet.
    # Fix round 1, Important 2: `want` was the bare "V8c", which the OLD, single-gate V8c
    # already produces for `publish-images-iam` (it always names `approve-release`, since that
    # job is never on this publisher's needs: path regardless of what THIS row edits) — so the
    # row passed for a reason unrelated to the rule it targets. Pin the NEW code's per-chain
    # wording instead, which names the SERVICE's own approval and never fires under the old code.
    ("SMA-658 a publisher without its own approval", "main",
     _OK_IMAGES_MAIN.replace("    needs: [plan, images-build-iam, approve-images-iam]",
                             "    needs: [plan, images-build-iam]")
     .replace("steps: [{run: crane push layout ghcr.io/smk1085/paigasus-iam:x}]",
              "steps: [{run: cargo publish}]"), "'approve-images-iam' is not on its needs: path"),
    ("SMA-658 a publisher behind the KERNEL approval only", "main",
     _OK_IMAGES_MAIN.replace("    needs: [plan, images-build-iam, approve-images-iam]",
                             "    needs: [plan, images-build-iam, approve-release]")
     .replace("steps: [{run: crane push layout ghcr.io/smk1085/paigasus-iam:x}]",
              "steps: [{run: cargo publish}]"), "'approve-images-iam' is not on its needs: path"),
    # V8e (SMA-658 fix round 2 review, I1). MEASURED: inserting `run: cargo publish -p
    # paigasus-iam` into `publish-images-iam` left the OLD guard at exit 0 — the job already sits
    # downstream of its own chain's approval, so V8b/V8c see nothing wrong, and nothing else in
    # this file asked WHICH gate authorised it. One row each way: a chain publisher matching only
    # the container/tag marker class stays clean (below swaps `crane push` for `cosign sign`,
    # still container-class, to prove the new code does not overreact to every marker change);
    # the same job additionally matching a package-registry marker reds.
    ("SMA-658 V8e: a chain publisher matching only a container marker stays clean", "main",
     _OK_IMAGES_MAIN.replace(
         "steps: [{run: crane push layout ghcr.io/smk1085/paigasus-iam:x}]",
         "steps: [{run: cosign sign --yes ghcr.io/smk1085/paigasus-iam@sha256:x}]"),
     None),
    ("SMA-658 V8e: a chain publisher also matching a package-registry marker reds", "main",
     _OK_IMAGES_MAIN.replace(
         "steps: [{run: crane push layout ghcr.io/smk1085/paigasus-iam:x}]",
         "steps: [{run: 'crane push layout ghcr.io/smk1085/paigasus-iam:x && "
         "cargo publish -p paigasus-iam'}]"),
     "V8e: job 'publish-images-iam' is gated by the chain approval 'approve-images-iam'"),
    ("SMA-658 the service approval loses its environment", "main",
     _OK_IMAGES_MAIN.replace("    needs: [images-build-iam]\n    environment: release-approval",
                             "    needs: [images-build-iam]"), "V8a"),
    # Fix round 1, Important 3. V8a used to accept ANY named environment. Spec § 7.1 pins every
    # approval job — the kernel one and each service chain's — to the ONE environment
    # `release-approval`; renaming a chain approval's environment must red, distinctly from "no
    # environment at all" (the row above).
    ("SMA-658 a chain approval renamed to a different environment", "main",
     _OK_IMAGES_MAIN.replace(
         "  approve-images-gateway:\n    needs: [images-build-gateway]\n"
         "    environment: release-approval\n",
         "  approve-images-gateway:\n    needs: [images-build-gateway]\n"
         "    environment: images-approval-gateway\n"),
     "job 'approve-images-gateway' declares environment 'images-approval-gateway'"),
    # Fix round 1, Minor 9 (same class as Important 2 above): `want` was the bare "V9b", which
    # already fires on the OTHER three chain jobs in this fixture for an unrelated reason (none
    # of their `if:` literals match the OLD, kernel-only ACCEPTED_PLAN_FORMS either). Pin the
    # per-job text, including the NEW "not one of [...]" wording — the old code's message reads
    # "not <single literal>." instead, so this substring cannot appear under the old code, for
    # this job or any other in the fixture.
    ("SMA-658 a chain job with the wrong gate literal", "main",
     _OK_IMAGES_MAIN.replace("    if: needs.plan.outputs.skip_iam != 'true'\n    runs-on: ubuntu-latest\n    steps: [{run: ci/images/run.sh build-oci",
                             "    if: needs.plan.outputs.skip_iam == 'true'\n    runs-on: ubuntu-latest\n    steps: [{run: ci/images/run.sh build-oci"),
     "job 'images-build-iam' needs 'plan' but its if: is \"needs.plan.outputs.skip_iam == 'true'\", not one of ["),
    # Fix round 1, Important 1. Measured: replacing the whole V9c-for-services loop with
    # `if False:` left all 131 rows (at the time) green — the rule had no fixture at all and
    # could be deleted silently. Three rows below, one per failure shape, each wanting the
    # SPECIFIC message for the key it breaks (not the bare "V9c" rule name, which the two
    # OTHER, still-correct service outputs in the same fixture do not produce, but a careless
    # substring could still coincide with a different key's message).
    ("SMA-658 V9c: skip_iam carries a `|| 'true'` tail", "main",
     _OK_IMAGES_MAIN.replace(
         "      skip_iam: ${{ steps.decide.outputs.skip_iam }}\n",
         "      skip_iam: ${{ steps.decide.outputs.skip_iam || 'true' }}\n"),
     "V9c: outputs.skip_iam is"),
    ("SMA-658 V9c: version_iam resolves to a constant, not a step output", "main",
     _OK_IMAGES_MAIN.replace(
         "      version_iam: ${{ steps.decide.outputs.version_iam }}\n",
         "      version_iam: '1.2.3'\n"),
     "V9c: outputs.version_iam is"),
    ("SMA-658 V9c: skip_gateway is declared nowhere in plan's outputs", "main",
     _OK_IMAGES_MAIN.replace(
         "      skip_gateway: ${{ steps.decide.outputs.skip_gateway }}\n", ""),
     "V9c: job 'plan' declares no outputs.skip_gateway"),
    ("SMA-658 the Docker Hub token outside its environment", "main",
     _OK_IMAGES_MAIN.replace("    steps: [{run: gh api repos/o/r/git/refs}]",
                             "    steps: [{run: echo x, env: {T: '${{ secrets.DOCKERHUB_TOKEN }}'}}]"),
     "V13: job 'tag-iam' reads DOCKERHUB_TOKEN"),
    # SMA-658 Task 8 mutation pass. GitHub reads a secret NAME case-insensitively, so
    # `secrets.dockerhub_token` reaches the exact same value as `secrets.DOCKERHUB_TOKEN` — and
    # `secret_refs` captures the name as written, lowercase included. A bare `SCOPED_SECRET in
    # names` set-membership test never matches a differently-cased spelling.
    ("SMA-658 the Docker Hub token spelled lowercase, outside its environment", "main",
     _OK_IMAGES_MAIN.replace("    steps: [{run: gh api repos/o/r/git/refs}]",
                             "    steps: [{run: echo x, env: {T: '${{ secrets.dockerhub_token }}'}}]"),
     "V13: job 'tag-iam' reads DOCKERHUB_TOKEN"),
    ("SMA-658 the release-images environment on another job", "main",
     _OK_IMAGES_MAIN.replace("  tag-iam:\n    needs: [publish-images-iam]\n    environment: release-publish",
                             "  tag-iam:\n    needs: [publish-images-iam]\n    environment: release-images"),
     "V13: job 'tag-iam' names the 'release-images' environment"),
    # I2 (fix round 1): this row used to put the case-variant on the ALLOWED jobs
    # (publish-images-iam/gateway, via a broad `.replace` over every "environment: release-images"
    # occurrence), so it stayed clean with OR without `.casefold()` — it could not tell the two
    # apart. Kept below as a false-red control (an allowed job spelled differently must NOT red);
    # the real casefold test is the new row directly below it, which puts the variant on tag-iam —
    # a job that must NOT hold the environment regardless of how it is spelled.
    ("SMA-658 an environment name that differs only by case", "main",
     _OK_IMAGES_MAIN.replace("    environment: release-images", "    environment: Release-Images"),
     None),
    ("SMA-658 tag-iam names release-images with different case (V13 casefold)", "main",
     _OK_IMAGES_MAIN.replace("  tag-iam:\n    needs: [publish-images-iam]\n    environment: release-publish",
                             "  tag-iam:\n    needs: [publish-images-iam]\n    environment: Release-Images"),
     "V13: job 'tag-iam' names the"),
    ("SMA-658 an environment name built from an expression", "main",
     _OK_IMAGES_MAIN.replace("    environment: release-images",
                             "    environment: ${{ github.event.inputs.env }}"),
     "V13: job 'publish-images-iam' builds its environment: from an expression"),
    ("SMA-658 a write capability upstream of the approval", "main",
     _OK_IMAGES_MAIN.replace("  images-build-iam:\n    needs: [plan]",
                             "  images-build-iam:\n    permissions: {packages: write}\n    needs: [plan]"),
     "V14: job 'images-build-iam' holds permissions.packages: write"),
    # I1 (fix round 1): the eight behaviours below had no reding row and could each be deleted
    # with the suite green. One row per behaviour, driven off the same `images-build-iam` job the
    # existing V14 row above uses, so each row isolates exactly one arm of
    # `_holds_write_capability`.
    ("SMA-658 V14 attestations: write", "main",
     _OK_IMAGES_MAIN.replace("  images-build-iam:\n    needs: [plan]",
                             "  images-build-iam:\n    permissions: {attestations: write}\n    needs: [plan]"),
     "V14: job 'images-build-iam' holds permissions.attestations: write"),
    ("SMA-658 V14 id-token: write", "main",
     _OK_IMAGES_MAIN.replace("  images-build-iam:\n    needs: [plan]",
                             "  images-build-iam:\n    permissions: {id-token: write}\n    needs: [plan]"),
     "V14: job 'images-build-iam' holds permissions.id-token: write"),
    ("SMA-658 V14 permissions: write-all", "main",
     _OK_IMAGES_MAIN.replace("  images-build-iam:\n    needs: [plan]",
                             "  images-build-iam:\n    permissions: write-all\n    needs: [plan]"),
     "V14: job 'images-build-iam' holds permissions: write-all"),
    # The reviewer's own measured shape (I1): covers the `environment:` arm AND the casefold
    # comparison in `_holds_write_capability` in one row.
    ("SMA-658 V14 environment: arm, cased differently", "main",
     _OK_IMAGES_MAIN.replace("  images-build-iam:\n    needs: [plan]",
                             "  images-build-iam:\n    environment: Release-Publish\n    needs: [plan]"),
     "V14: job 'images-build-iam' holds environment:"),
    ("SMA-658 V14 an App token minted with contents: write", "main",
     _OK_IMAGES_MAIN.replace(
         "    steps: [{run: ci/images/run.sh build-oci paigasus-iam out}]",
         "    steps: [{uses: actions/create-github-app-token@v2, with: {app-id: '1', "
         "private-key: '2', permission-contents: write}}]"),
     "V14: job 'images-build-iam' holds an App token with contents: write"),
    ("SMA-658 V14 workflow-level permissions fallback (S13)", "main",
     _OK_IMAGES_MAIN.replace("jobs:\n  release-pr:", "permissions:\n  packages: write\njobs:\n  release-pr:"),
     "V14: job 'images-build-iam' holds permissions.packages: write"),
    # M2's carve-out, pinned CLEAN: `contents: write` alone is not a registry capability, so it
    # must never trip V14 on its own.
    ("SMA-658 contents: write alone is not a V14 capability", "main",
     _OK_IMAGES_MAIN.replace("  images-build-iam:\n    needs: [plan]",
                             "  images-build-iam:\n    permissions: {contents: write}\n    needs: [plan]"),
     None),
    # I4 (fix round 1): a workflow-level env: reaches every job, UNGATED_JOBS members included,
    # and nothing scopes it back down to one job — V13's per-job loop alone cannot see it.
    ("SMA-658 the Docker Hub token in the workflow-level env:", "main",
     _OK_IMAGES_MAIN.replace(
         "      - main\njobs:\n  release-pr:",
         "      - main\nenv:\n  T: ${{ secrets.DOCKERHUB_TOKEN }}\njobs:\n  release-pr:"),
     "V13: the workflow-level env: reads DOCKERHUB_TOKEN"),
    # I4 negative control (SMA-658 Task 8 mutation pass): the workflow-level scan must be PINNED
    # to SCOPED_SECRET, not to "any secret at all". Widening the check above from
    # `if SCOPED_SECRET in names:` to `if names:` would red this row too, so this is the fixture
    # that tells the two apart.
    # SMA-684: a workflow-level env: reaches release-pr, so V18 now refuses it. This row used to
    # expect a clean file, to show that V13 ignores a non-Docker Hub secret there. A substring
    # match cannot show an ABSENT V13 line, so that half now lives in
    # `_sma684_v18_allowlist_bites`, which calls credential_scope_violations directly.
    ("SMA-658 a different secret in the workflow-level env: V18 refuses it", "main",
     _OK_IMAGES_MAIN.replace(
         "      - main\njobs:\n  release-pr:",
         "      - main\nenv:\n  T: ${{ secrets.PAIGASUS_BOT_APP_ID }}\njobs:\n  release-pr:"),
     "V18: the workflow sets `env:`"),
    ("SMA-658 a publish hidden inside a script", "main",
     _OK_IMAGES_MAIN.replace("    steps: [{run: crane push layout ghcr.io/smk1085/paigasus-iam:x}]",
                             "    steps: [{run: ci/images/run.sh publish}]"),
     None),
    # B7: this row's name used to claim it exercises the `imagetools create` marker; it does not
    # — it reroutes tag-iam past its own chain's publish and approval jobs, and the violation it
    # gets is V8c on the `git/refs` marker. Renamed to say what it actually tests. The real
    # `imagetools\s+create` marker, and the other ten new markers, get their own fixtures in
    # Step 6 below.
    # S1 (V11 spec 7.2, tag-iam gaining id-token: write it does not need) is NOT expressible as a
    # FIXTURES row: self_test() calls check_main with the name "fixture", and id_token_violations
    # fires only for RELEASE_WORKFLOW_NAME. It is asserted instead inside
    # _v11_id_token_write_required, the established location for every other name-scoped V11/V10/
    # V12 case in this file.
    ("SMA-658 tag-iam skips its chain's publish and approval jobs", "main",
     _OK_IMAGES_MAIN.replace("    steps: [{run: crane push layout ghcr.io/smk1085/paigasus-iam:x}]\n  tag-iam:\n    needs: [publish-images-iam]",
                             "    steps: [{run: echo x}]\n  tag-iam:\n    needs: [images-build-iam]"),
     "V8c"),
    # SMA-688. The console chains (spec § 6.2). Each row wants its OWN named message.
    ("SMA-688 the console template is clean", "main", _OK_CONSOLE_MAIN, None),
    ("SMA-688 publish-images-iam-console without its own approval", "main",
     _OK_CONSOLE_MAIN.replace("    needs: [plan, images-build-iam-console, approve-images-iam-console]",
                              "    needs: [plan, images-build-iam-console]"),
     "V8c: job 'publish-images-iam-console' can reach a registry, but 'approve-images-iam-console'"),
    # `iam` is a string prefix of `iam-console`. The approval of the WRONG chain must not satisfy
    # V8c. Under code without the console keys this row names 'approve-release' instead.
    ("SMA-688 publish-images-iam-console behind approve-images-iam", "main",
     _OK_CONSOLE_MAIN.replace("    needs: [plan, images-build-iam-console, approve-images-iam-console]",
                              "    needs: [plan, images-build-iam-console, approve-images-iam]"),
     "V8c: job 'publish-images-iam-console' can reach a registry, but 'approve-images-iam-console'"),
    ("SMA-688 images-build-gateway-console gated on skip_gateway", "main",
     _OK_CONSOLE_MAIN.replace(
         "    if: needs.plan.outputs.skip_gateway-console != 'true'\n    runs-on: ubuntu-latest\n"
         "    env: {SERVICE: gateway-console}\n    steps: [{run: ci/images/run.sh build-oci gateway-console out}]",
         "    if: needs.plan.outputs.skip_gateway != 'true'\n    runs-on: ubuntu-latest\n"
         "    env: {SERVICE: gateway-console}\n    steps: [{run: ci/images/run.sh build-oci gateway-console out}]"),
     "job 'images-build-gateway-console' needs 'plan' but its if: is \"needs.plan.outputs.skip_gateway != 'true'\", not one of ["),
    ("SMA-688 V9c: skip_iam-console is declared nowhere in plan's outputs", "main",
     _OK_CONSOLE_MAIN.replace("      skip_iam-console: ${{ steps.decide.outputs.skip_iam-console }}\n", ""),
     "V9c: job 'plan' declares no outputs.skip_iam-console"),
    ("SMA-688 the Docker Hub token in tag-iam-console", "main",
     _OK_CONSOLE_MAIN.replace(
         "    env: {SERVICE: iam-console}\n    steps: [{run: gh api repos/o/r/git/refs}]",
         "    env: {SERVICE: iam-console, T: '${{ secrets.DOCKERHUB_TOKEN }}'}\n"
         "    steps: [{run: gh api repos/o/r/git/refs}]"),
     "V13: job 'tag-iam-console' reads DOCKERHUB_TOKEN"),
    ("SMA-688 V15 publish-images-iam-console without id-token: write", "main",
     _OK_CONSOLE_MAIN.replace("      id-token: write\n      attestations: write\n    env: {SERVICE: iam-console}",
                              "      attestations: write\n    env: {SERVICE: iam-console}"),
     "V15: job 'publish-images-iam-console' does not grant `id-token: write`"),
    ("SMA-688 V15 publish-images-iam-console without attestations: write", "main",
     _OK_CONSOLE_MAIN.replace("      attestations: write\n    env: {SERVICE: iam-console}",
                              "    env: {SERVICE: iam-console}"),
     "V15: job 'publish-images-iam-console' does not grant `attestations: write`"),
    ("SMA-688 V15 publish-images-iam-console without packages: write", "main",
     _OK_CONSOLE_MAIN.replace(
         "      packages: write\n      id-token: write\n      attestations: write\n    env: {SERVICE: iam-console}",
         "      id-token: write\n      attestations: write\n    env: {SERVICE: iam-console}"),
     "V15: job 'publish-images-iam-console' does not grant `packages: write`"),
    ("SMA-688 V16 SERVICE: iam in publish-images-iam-console", "main",
     _OK_CONSOLE_MAIN.replace(
         "    env: {SERVICE: iam-console}\n    steps:\n      - uses: actions/download-artifact@v8\n"
         "        with: {name: image-iam-console-amd64, path: in}",
         "    env: {SERVICE: iam}\n    steps:\n      - uses: actions/download-artifact@v8\n"
         "        with: {name: image-iam-console-amd64, path: in}"),
     "V16: job 'publish-images-iam-console' sets env.SERVICE to 'iam', not 'iam-console'"),
    # V16e. A copy-pasted sibling key. `tag-iam-console` reads the iam chain's version output,
    # not its own. Every chain's version is 0.1.0 today. This bypass prints the correct number,
    # but tags the wrong release forever.
    ("SMA-688 V16e version_iam in tag-iam-console", "main",
     _OK_CONSOLE_MAIN.replace(
         "    needs: [publish-images-iam-console]\n    environment: release-publish\n"
         "    runs-on: ubuntu-latest\n    env: {SERVICE: iam-console}",
         "    needs: [publish-images-iam-console]\n    environment: release-publish\n"
         "    runs-on: ubuntu-latest\n"
         "    env: {SERVICE: iam-console, VERSION: '${{ needs.plan.outputs.version_iam }}'}"),
     "V16: job 'tag-iam-console' sets env.VERSION to '${{ needs.plan.outputs.version_iam }}', "
     "expected one of"),
    # D11. `pattern: image-iam-*` also matches `image-iam-console-*`.
    ("SMA-688 V17 pattern: image-iam-* in publish-images-iam", "main",
     _OK_CONSOLE_MAIN.replace(
         "    steps: [{run: crane push layout ghcr.io/smk1085/paigasus-iam:x}]",
         "    steps:\n      - uses: actions/download-artifact@v8\n"
         "        with: {pattern: 'image-iam-*', merge-multiple: true, path: in}\n"
         "      - run: crane push layout ghcr.io/smk1085/paigasus-iam:x"),
     "V17: job 'publish-images-iam' downloads artifacts with a `pattern:`"),
    # A download with neither `name:` nor `pattern:` fetches EVERY artifact of the run.
    ("SMA-688 V17 a download with no name in publish-images-iam-console", "main",
     _OK_CONSOLE_MAIN.replace("        with: {name: image-iam-console-amd64, path: in}",
                              "        with: {path: in}"),
     "V17: job 'publish-images-iam-console' downloads artifacts without a `name:`"),
    # SMA-684 V18 (spec V-3): each shape, end to end through check_main, in the release-pr job.
    ("SMA-684 V18 pnpm install in release-pr", "main",
     _OK_MAIN.replace("steps: [{run: echo hi}]",
                      "steps: [{run: pnpm --dir ts install --frozen-lockfile}]", 1),
     "the command word 'pnpm' is not on the allowlist"),
    ("SMA-684 V18 napi build in release-pr", "main",
     _OK_MAIN.replace("steps: [{run: echo hi}]", "steps: [{run: napi build --platform}]", 1),
     "the command word 'napi' is not on the allowlist"),
    ("SMA-684 V18 actions/setup-node in release-pr", "main",
     _OK_MAIN.replace("steps: [{run: echo hi}]", "steps: [{uses: actions/setup-node@v4}]", 1),
     "uses the action 'actions/setup-node'"),
]


def _critical2_end_to_end() -> str | None:
    """Regression test for Critical 2 (fix round 1): drives main() through a real `./`-prefixed
    local `uses:`, so the `uses.removeprefix("./")` fix is exercised end to end.

    self_test()'s FIXTURES loop calls check_main/check_called DIRECTLY and never goes through
    main() at all — that is exactly how the original `str.lstrip("./")` bug survived undetected;
    a (name, kind, yaml, want) row cannot express this, since it never touches the filesystem or
    main()'s callee-resolution loop. The callee directory name starts with a dot (".wf/") on
    purpose: `lstrip("./")` only mis-strips when a second dot follows the leading "./" — a plain
    "./callee.yml" would not have reproduced the original bug.
    """
    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        hidden = tmp_path / ".wf"
        hidden.mkdir()
        (hidden / "callee.yml").write_text(
            "on:\n  workflow_call:\n  pull_request:\n"
            "jobs:\n  build:\n    steps: [{run: twine upload dist/*}]\n"
        )
        main_yaml = _OK_MAIN.replace(
            "steps: [{run: release-plz release}]", "uses: ./.wf/callee.yml"
        )
        (tmp_path / "main.yml").write_text(main_yaml)

        prev_cwd = Path.cwd()
        out_buf, err_buf = io.StringIO(), io.StringIO()
        rc: int
        try:
            os.chdir(tmp_path)
            try:
                with contextlib.redirect_stdout(out_buf), contextlib.redirect_stderr(err_buf):
                    rc = main(["main.yml"])
            except SystemExit as exc:
                rc = exc.code if isinstance(exc.code, int) else 2
        finally:
            os.chdir(prev_cwd)

    out = out_buf.getvalue()
    if rc != 1 or "workflow_call-ONLY" not in out:
        return (f"expected exit 1 with 'workflow_call-ONLY' in output, got exit {rc!r}: "
                f"stdout={out!r} stderr={err_buf.getvalue()!r}")
    return None


def _run_main_in_tempdir(files: dict[str, str], entry: str = "main.yml") -> tuple[int, str, str]:
    """Write `files` (relative-path -> content) into a fresh tempdir, chdir into it, drive
    main([entry]) end to end, and return (rc, stdout, stderr). Shared by every V8d helper below —
    all of them need main()'s filesystem-resolving callee walk, which check_main/check_called
    (and therefore a plain FIXTURES row) never touch."""
    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        for rel, content in files.items():
            # I3 (fix round 1): the sweep test below needs a real `.github/workflows/` tree, the
            # first nested-path caller of this helper. Every earlier caller wrote flat filenames,
            # so `parents=True, exist_ok=True` is a no-op for them (the parent is `tmp_path`
            # itself, which already exists).
            (tmp_path / rel).parent.mkdir(parents=True, exist_ok=True)
            (tmp_path / rel).write_text(content)
        prev_cwd = Path.cwd()
        out_buf, err_buf = io.StringIO(), io.StringIO()
        rc: int
        try:
            os.chdir(tmp_path)
            try:
                with contextlib.redirect_stdout(out_buf), contextlib.redirect_stderr(err_buf):
                    rc = main([entry])
            except SystemExit as exc:
                rc = exc.code if isinstance(exc.code, int) else 2
        finally:
            os.chdir(prev_cwd)
    return rc, out_buf.getvalue(), err_buf.getvalue()


def _v13_cross_workflow_sweep() -> str | None:
    """Regression test for I3 (fix round 1): `main()`'s V13 sweep over EVERY OTHER workflow file
    is untested by the FIXTURES table — `self_test()` calls check_main/check_called DIRECTLY and
    never reaches `main()`'s own `.github/workflows/*.y*ml` glob, the same gap `_critical2_end_to_end`
    closes for the local-callee walk. So deleting the whole sweep loop, or dropping only the
    `*.yaml` half of it, leaves every existing row green.

    Drives `main()` through a real two-file `.github/workflows/` tree: `release.yml` is `_OK_MAIN`
    and `other.yaml` — the `.yaml` extension is deliberate, to catch a dropped `*.yaml` glob
    specifically — names the `release-images` environment on a job that may not (`leaky`, not in
    `SCOPED_SECRET_JOBS`). Only the cross-file sweep can produce that finding; nothing inside
    `check_main(release.yml, ...)` ever reads `other.yaml`.

    SMA-658 Task 8 correction: the check below's `rc != 1` half is VACUOUS, not a second
    assertion. `_OK_MAIN` is not the "healthy control" here — run through `main()`'s own
    end-to-end path (rather than `check_main` directly, as the real "healthy control" FIXTURES
    row does), it is stale against several rules added since (V11, V12, the two App-token names
    in `EXPECTED_RELEASE_SECRETS`), so this tempdir's run always emits about fourteen unrelated
    violations from `release.yml` alone. `rc` is 1 whether or not the sweep finds `other.yaml`'s
    leak. The `want not in out` half is the only thing this regression test actually proves.

    SMA-688: main() runs V16 on a file named release.yml, and V16 reads the registry.
    """
    other = (
        "on:\n  push:\n    branches: [main]\n"
        "jobs:\n  leaky:\n    runs-on: ubuntu-latest\n    environment: release-images\n"
        "    steps: [{run: echo hi}]\n"
    )
    rc, out, err = _run_main_in_tempdir(
        {".github/workflows/release.yml": _OK_MAIN, ".github/workflows/other.yaml": other,
         # SMA-688: main() runs V16 on a file named release.yml, and V16 reads the registry.
         # Without it, load_chain_registry fails closed (exit 2) and this row cannot reach V13.
         "ci/images/chains.toml": "[chain.iam]\nghcr = 'ghcr.io/smk1085/paigasus-iam'\n"
                                  "hub = 'docker.io/smaschek/paigasus-iam'\n"},
        entry=".github/workflows/release.yml",
    )
    want = "other.yaml: V13: job 'leaky' names the 'release-images' environment"
    if rc != 1 or want not in out:
        return (f"expected exit 1 with {want!r} in output, got exit {rc!r}: stdout={out!r} "
                f"stderr={err!r}")
    return None


_PUBLISHING_CALLEE = "on:\n  workflow_call:\njobs:\n  build:\n    steps: [{run: cargo publish}]\n"


def _v8d_pre_approval_callee_publish() -> str | None:
    """Regression test for V8d (retargeted, fix round 1, Critical 1): check_called's V6
    deliberately permits a publish step in a workflow_call-ONLY workflow, but that permission is
    unsafe for a callee invoked from a job that never passes the approval gate. A
    (name, kind, yaml, want) row cannot express this — it needs a two-file tree (a main workflow
    plus a real local callee) driven through main() end to end, the same shape as
    _critical2_end_to_end above.

    Proves BOTH directions, per the fix-round-1 ruling: without the CLEAN direction, the merged
    callee_boundary_violations rule could be wired to always-red and no fixture would notice.
    """
    # Direction 1: `build` sits on approve-release's needs: path (plan -> build ->
    # approve-release -> release), so replacing its steps with a local `uses:` puts the callee
    # squarely upstream of the gate. Must RED.
    pre_yaml = _OK_MAIN.replace("steps: [{run: echo build}]", "uses: ./called.yml")
    rc, out, err = _run_main_in_tempdir({"called.yml": _PUBLISHING_CALLEE, "main.yml": pre_yaml})
    if rc != 1 or "V8d" not in out:
        return (f"pre-approval caller: expected exit 1 with 'V8d' in output, got exit {rc!r}: "
                f"stdout={out!r} stderr={err!r}")

    # Direction 2: a new job whose OWN needs: chain includes approve-release calls the same
    # publishing callee. It IS downstream of the gate, so it must stay CLEAN.
    post_yaml = _OK_MAIN.replace(
        "    steps: [{run: release-plz release}]\n",
        "    steps: [{run: release-plz release}]\n"
        "  post-publish:\n"
        "    needs: [approve-release]\n"
        "    uses: ./called.yml\n",
    )
    rc2, out2, err2 = _run_main_in_tempdir({"called.yml": _PUBLISHING_CALLEE, "main.yml": post_yaml})
    if rc2 != 0 or out2:
        return (f"post-approval caller: expected exit 0 with no output, got exit {rc2!r}: "
                f"stdout={out2!r} stderr={err2!r}")
    return None


def _v8d_sneak_shape() -> str | None:
    """Regression test for C1 (fix round 1, Critical 1) — the exact CRITICAL hole reported
    against the original brief. A job neither on `APPROVAL_JOB`'s own needs: path NOR itself
    needed by it — `sneak`, hanging off `build` but never merging back into the approval-gated
    chain — evaded V8 entirely under the original split: V8b only walked
    `gated_path_jobs(APPROVAL_JOB, jobs)` (the gate's OWN needs: path, which a sibling branch is
    never on), and V8c/V6 never looked at a job-level `uses:` at all. The merged
    callee_boundary_violations rule catches it because it scans EVERY job's own `uses:`, not only
    ones already known to sit on the gate's path.
    """
    main_yaml = _OK_MAIN.replace(
        "  approve-release:\n",
        "  sneak:\n    needs: [build]\n    uses: ./pub.yml\n"
        "  approve-release:\n",
    )
    rc, out, err = _run_main_in_tempdir({"pub.yml": _PUBLISHING_CALLEE, "main.yml": main_yaml})
    if rc != 1 or "V8d" not in out or "'sneak'" not in out:
        return (f"expected exit 1 with a 'sneak'-naming V8d violation, got exit {rc!r}: "
                f"stdout={out!r} stderr={err!r}")
    return None


def _v8d_unverifiable_remote_uses() -> str | None:
    """Regression test for I1 (fix round 1, Important 1): a job-level `uses:` this guard cannot
    read at all — a remote `org/repo/path@ref` reference — must be reported as an unverifiable
    violation, never silently treated as clean. Fail-closed, not a resolver: this guard has no
    network access and must never assume a remote workflow's shape.
    """
    main_yaml = _OK_MAIN.replace(
        "steps: [{run: echo build}]", "uses: acme/evil/.github/workflows/pub.yml@main"
    )
    rc, out, err = _run_main_in_tempdir({"main.yml": main_yaml})
    if rc != 1 or "V8d" not in out or "cannot be proven safe" not in out:
        return (f"expected exit 1 with an unverifiable-remote V8d violation, got exit {rc!r}: "
                f"stdout={out!r} stderr={err!r}")
    return None


def _v8d_unverifiable_nested_local_callee() -> str | None:
    """Regression test for I1 (fix round 1, Important 1): callee_boundary_violations resolves
    exactly ONE level of a LOCAL './' `uses:`. A second local hop nested inside an
    already-resolved callee — main.yml -> ./a.yml -> ./b.yml, where the SECOND level publishes —
    must be reported unverifiable, not silently treated as clean because the FIRST-level callee
    itself contains no publish step. This is closed by DETECTION, not by building a resolver: the
    guard never loads b.yml at all.
    """
    files = {
        "a.yml": "on:\n  workflow_call:\njobs:\n  inner:\n    uses: ./b.yml\n",
        "b.yml": "on:\n  workflow_call:\njobs:\n  deep:\n    steps: [{run: cargo publish}]\n",
        "main.yml": _OK_MAIN.replace("steps: [{run: echo build}]", "uses: ./a.yml"),
    }
    rc, out, err = _run_main_in_tempdir(files)
    if rc != 1 or "V8d" not in out or "resolves only one level" not in out:
        return (f"expected exit 1 with an unverifiable-nested V8d violation, got exit {rc!r}: "
                f"stdout={out!r} stderr={err!r}")
    return None


def _v8d_dedup_shared_callee() -> str | None:
    """Regression test for M2 (fix round 1, Minor 2): two different callers pointing at the SAME
    local callee must not emit the identical line twice. The old `pre_approval_callees` returned
    a flat, unattributed list of callee paths, so two callers of one target callee doubled the
    identical line; callee_boundary_violations instead names the CALLING job in every message, so
    two distinct callers naturally produce two DISTINCT lines rather than one repeated one.
    """
    main_yaml = (
        "on:\n  push:\n    branches: [main]\n"
        "jobs:\n"
        "  caller-a:\n"
        "    if: vars.PAIGASUS_RELEASE_ENABLED == 'true'\n"
        "    uses: ./shared.yml\n"
        "  caller-b:\n"
        "    if: vars.PAIGASUS_RELEASE_ENABLED == 'true'\n"
        "    uses: ./shared.yml\n"
    )
    rc, out, err = _run_main_in_tempdir({"shared.yml": _PUBLISHING_CALLEE, "main.yml": main_yaml})
    lines = [ln for ln in out.splitlines() if ln.strip()]
    a_lines = [ln for ln in lines if "'caller-a'" in ln]
    b_lines = [ln for ln in lines if "'caller-b'" in ln]
    if rc != 1 or len(a_lines) != 1 or len(b_lines) != 1 or a_lines[0] == b_lines[0]:
        return (f"expected exactly one distinct V8d line per caller, got exit {rc!r}: "
                f"stdout={out!r} stderr={err!r}")
    return None


def _v8d_dedup_shared_nested_target() -> str | None:
    """Regression test for the `seen` de-duplication set inside callee_boundary_violations (fix
    round 2, Minor 6). `_v8d_dedup_shared_callee` above proves that naming the CALLING job
    removes a duplicate line across two DIFFERENT calling jobs — that is what actually does the
    work in that case, not `seen`. `seen` earns its keep on a narrower shape: TWO jobs INSIDE THE
    SAME resolved callee ('a.yml') that both nest the IDENTICAL unresolvable second-level target
    ('./b.yml'). Without `seen`, the single outer caller ('build') would get the identical
    unverifiable-nested line twice, once per inner job.
    """
    files = {
        "a.yml": (
            "on:\n  workflow_call:\njobs:\n"
            "  inner-1:\n    uses: ./b.yml\n"
            "  inner-2:\n    uses: ./b.yml\n"
        ),
        "main.yml": _OK_MAIN.replace(
            "    runs-on: ubuntu-latest\n    steps: [{run: echo build}]", "    uses: ./a.yml"
        ),
    }
    rc, out, err = _run_main_in_tempdir(files)
    matching = [ln for ln in out.splitlines() if "resolves only one level" in ln]
    if rc != 1 or len(matching) != 1:
        return (f"expected exactly one de-duplicated unverifiable-nested line, got exit {rc!r}, "
                f"{len(matching)} matching line(s): stdout={out!r} stderr={err!r}")
    return None


def _v8d_approval_gate_self_case() -> str | None:
    """Regression test for N4 (fix round 2, Minor 4): a job literally named APPROVAL_JOB, itself
    carrying `uses: ./pub.yml` where the callee publishes, used to read clean —
    gated_path_jobs(APPROVAL_JOB, jobs) trivially contains APPROVAL_JOB, so the old
    `APPROVAL_JOB not in gated_path_jobs(jid, jobs)` check could never fire for jid ==
    APPROVAL_JOB itself. Symmetric with the Minor 1 case already handled in
    approval_boundary_violations' V8b loop.

    Not a live hole against the real repository — the pinned actionlint rejects `environment:` on
    a `uses:` job, so such a job would red V8a's syntax instead — but V8d's own safety in this
    corner should not rest on a DIFFERENT gate's check. Driven as a DIRECT call to
    callee_boundary_violations (not through main()), since it only needs a `jobs` dict and the
    filesystem for the one callee file — main()'s own `uses.startswith("./")` V6 loop has nothing
    useful to say about a job named `approve-release` and would only add noise.
    """
    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        (tmp_path / "pub.yml").write_text(_PUBLISHING_CALLEE)
        prev_cwd = Path.cwd()
        try:
            os.chdir(tmp_path)
            out = callee_boundary_violations({APPROVAL_JOB: {"uses": "./pub.yml"}}, "fixture")
        finally:
            os.chdir(prev_cwd)
    blob = " | ".join(out)
    if "V8d" not in blob or "IS the approval gate" not in blob:
        return f"expected a self-case V8d violation, got: {blob or '(clean)'}"
    return None


def _v8d_missing_local_callee_direct() -> str | None:
    """Direct-call regression test for the `is_file()` fail-closed arm inside
    callee_boundary_violations (fix round 2, Minor 5). Unreachable through main() end to end:
    main()'s earlier check_called loop already calls load_workflow on every local `./` callee
    first, and load_workflow infra()s at exit 2 on a missing file before
    callee_boundary_violations ever runs at all. Calling callee_boundary_violations directly,
    bypassing that loop, is what actually exercises this arm — chosen over a defence-in-depth
    comment so the arm stays a LIVE, tested rule rather than an assumed one.
    """
    with tempfile.TemporaryDirectory() as tmp:
        prev_cwd = Path.cwd()
        try:
            os.chdir(tmp)
            jobs = {"caller": {"uses": "./does-not-exist.yml"}}
            out = callee_boundary_violations(jobs, "fixture")
        finally:
            os.chdir(prev_cwd)
    blob = " | ".join(out)
    if "V8d" not in blob or "does not exist on disk" not in blob:
        return f"expected a missing-callee V8d violation, got: {blob or '(clean)'}"
    return None


def _v8_fix4_dry_run_boundary_cases() -> str | None:
    """V8 fix round 4. Two properties of _dry_run_exempts that the two new FIXTURES rows do NOT
    pin, kept here rather than as rows so the fixture count stays the reviewed 62. Both were
    MEASURED as mutation survivors before this helper existed: narrowing the flag anchor from
    `(?!\\S)` to PUBLISH_MARKERS' `(?![-\\w])` idiom, and widening the value scan from
    `--dry-run=` to `--dry-run\\s*=`, each left the whole self-test green.

    1. `--dry-run.x` is a DIFFERENT flag, like `--dry-run-x`, and must not exempt. `.` is neither
       `-` nor a word character, so `(?![-\\w])` admits it; only an anchor that ends the token at
       whitespace rejects it.
    2. `--dry-run = $DRY_RUN` IS an effective dry-run and must stay exempt. npm 11.11.0 resolves
       it to dry-run=true, the `=` being an unrelated positional argument. Fix round 1 red it
       (it lstripped before testing for `=`) and round 3 silently stopped doing so; this pins
       the current, correct behaviour so the next reader cannot restore round 1's false red by
       adding `\\s*` to the value scan.
    """
    cases = (
        ("npm publish --dry-run.x", True,
         "a suffixed flag is a different flag and must not exempt"),
        ("npm publish --dry-run = $DRY_RUN", False,
         "a bare flag followed by an unrelated = argument must still exempt"),
    )
    for command, want_publish, why in cases:
        got = job_publishes({"steps": [{"run": command}]})
        if got is not want_publish:
            return (f"job_publishes({command!r}) returned {got}, expected {want_publish}: "
                    f"{why}")
    return None


def _minor9_empty_jobs_floor() -> str | None:
    """Regression test for Minor 9: `jobs: {}` must infra (exit 2 via SystemExit), never return
    a false-clean [] having examined zero jobs. Expressed here, not as a FIXTURES row, because a
    FIXTURES row expects check_main to RETURN a list — this scenario must instead raise.

    infra() always prints to stderr before raising — that's the wanted, correct behaviour for
    every OTHER caller, but here it would make a clean `--self-test` run noisy for a check that
    passed, so stderr is captured and only surfaced on failure.
    """
    err_buf = io.StringIO()
    try:
        with contextlib.redirect_stderr(err_buf):
            check_main({"jobs": {}}, "fixture")
    except SystemExit as exc:
        if exc.code == 2:
            return None
        return f"expected SystemExit(2), got SystemExit({exc.code!r}): {err_buf.getvalue()!r}"
    return f"check_main returned normally on an empty jobs mapping instead of infra(2): {err_buf.getvalue()!r}"


def _v10_minor6_scalar_env_fails_closed() -> str | None:
    """Regression test for V10 fix round 1, Minor 6: a scalar `env:` (job level or step level)
    must infra (exit 2 via SystemExit), never crash with an uncaught AttributeError from calling
    .items() on a str. Expressed here, not as a FIXTURES row, because a FIXTURES row expects
    check_main to RETURN a list — this scenario must instead raise.

    Before this fix, `env: NODE_AUTH_TOKEN` failed safe only by accident, via run.sh's own
    unreadable-file/bad-exit-code handling — not because release_guard.py itself failed closed.
    """
    cases = [
        ("job-level env: scalar",
         {"jobs": {"release": {"env": "NODE_AUTH_TOKEN", "steps": [{"run": "echo hi"}]}}}),
        ("step-level env: scalar",
         {"jobs": {"release": {"steps": [{"env": "NODE_AUTH_TOKEN", "run": "echo hi"}]}}}),
    ]
    for label, doc in cases:
        err_buf = io.StringIO()
        try:
            with contextlib.redirect_stderr(err_buf):
                check_main(doc, "fixture")
        except SystemExit as exc:
            if exc.code != 2:
                return (f"{label}: expected SystemExit(2), got SystemExit({exc.code!r}): "
                        f"{err_buf.getvalue()!r}")
            continue
        return f"{label}: check_main returned normally on a scalar env: instead of infra(2)"
    return None


def _v10_rule1_strict_equality() -> str | None:
    """V10 rule 1, the `missing` half (final-review Important 1): EXPECTED_RELEASE_SECRETS is a
    STRICT-EQUALITY pin, so a pinned name that release.yml stops referencing must red too.

    Expressed here rather than as a FIXTURES row because self_test() calls check_main with the
    name "fixture", and that half of the rule deliberately fires only for
    RELEASE_WORKFLOW_NAME — every synthetic fixture legitimately references no secret at all.
    Without this test the `missing` direction would be unasserted, and the pin could rot into a
    subset test without anything reporting it.
    """
    doc = {"jobs": {"release": {"runs-on": "ubuntu-latest", "steps": [{"run": "echo hi"}]}}}

    found = check_main(doc, RELEASE_WORKFLOW_NAME)
    for pinned in EXPECTED_RELEASE_SECRETS:
        if not any(f"no longer references {pinned}" in line for line in found):
            return (f"a release.yml referencing no secret at all did not red for the pinned "
                    f"{pinned}: {found or '(clean)'}")

    # The same document under any OTHER name must stay clean on this rule — otherwise every
    # fixture and every called workflow would inherit release.yml's pin.
    other = [line for line in check_main(doc, "fixture") if "no longer references" in line]
    if other:
        return f"the missing-name half leaked past RELEASE_WORKFLOW_NAME: {other}"

    # And the real referencing shape must satisfy it exactly.
    # SMA-658 (Task 7): EXPECTED_RELEASE_SECRETS now pins DOCKERHUB_TOKEN too, so this fixture
    # must reference all three or the strict-equality rule fires the same "no longer
    # references" line on ITS OWN control doc. The added step's other shape (no environment:,
    # no chain-job id) trips no OTHER rule that this function's `leftover` filter would see —
    # it keeps only lines mentioning EXPECTED_RELEASE_SECRETS / "no longer references".
    ok = {"jobs": {"release": {"runs-on": "ubuntu-latest", "steps": [{
        "uses": "actions/create-github-app-token@v2",
        "with": {"app-id": "${{ secrets.PAIGASUS_BOT_APP_ID }}",
                 "private-key": "${{ secrets.PAIGASUS_BOT_PRIVATE_KEY }}"},
    }, {
        "env": {"DOCKERHUB_TOKEN": "${{ secrets.DOCKERHUB_TOKEN }}"},
        "run": "echo hi",
    }]}}}
    leftover = [line for line in check_main(ok, RELEASE_WORKFLOW_NAME)
                if "EXPECTED_RELEASE_SECRETS" in line or "no longer references" in line]
    if leftover:
        return f"the exact pinned secret set did not satisfy strict equality: {leftover}"
    return None


def _v11_id_token_write_required() -> str | None:
    """V11 (SMA-602 fix wave, F2): both OIDC publish jobs must still grant `id-token: write`.

    Expressed here rather than as a FIXTURES row because self_test() calls check_main with the
    name "fixture", and V11 fires only for RELEASE_WORKFLOW_NAME — a called workflow legitimately
    declares no OIDC grant, and repo:workflow-credentials actively BANS one in any
    pull_request-triggered workflow. The same reason `_v10_rule1_strict_equality` lives here.

    Both directions, and the NARROWED-block direction as well: a job-level `permissions:` block
    sets every scope it omits to `none`, so ADDING one that names only `contents: read` is the
    same defect as deleting the grant, and a rule that only tested for the literal absence of a
    `permissions:` key would miss it.
    """
    grant = {"id-token": "write", "contents": "read"}
    narrowed = {"contents": "read"}

    def doc_with(pypi_perms, npm_perms, workflow_perms=None):
        out = {"jobs": {
            "publish-pypi": {"permissions": pypi_perms, "steps": [{"run": "echo hi"}]},
            "publish-npm": {"permissions": npm_perms, "steps": [{"run": "echo hi"}]},
            # SMA-658 S1 + correction: OIDC_PUBLISH_JOBS now also names `release` (the pre-existing
            # crates.io OIDC job) and the two image-publish jobs, and the EXISTING (pre-S1) loop
            # above demands every member of that tuple exist and hold the grant. This helper tests
            # the pypi/npm pair only, so the other three always carry the grant here — a stub
            # present purely to keep that loop silent about jobs this helper is not exercising, not
            # a claim that their behaviour needs its own case (that is the tag-iam block below).
            "release": {"permissions": grant, "steps": [{"run": "echo hi"}]},
            # SMA-688: every chain's publish job, derived from CHAIN_APPROVALS like
            # OIDC_PUBLISH_JOBS itself, so a new chain cannot slip past this helper.
            **{f"publish-images-{service}": {"permissions": grant, "steps": [{"run": "echo hi"}]}
               for service in CHAIN_APPROVALS},
        }}
        for jid in ("publish-pypi", "publish-npm"):
            if out["jobs"][jid]["permissions"] is None:
                del out["jobs"][jid]["permissions"]
        if workflow_perms is not None:
            out["permissions"] = workflow_perms
        return out

    def v11(doc):
        return [ln for ln in id_token_violations(doc, RELEASE_WORKFLOW_NAME) if ": V11:" in ln]

    if v11(doc_with(grant, grant)):
        return f"the correct shape red: {v11(doc_with(grant, grant))}"
    for jid, bad in (("publish-pypi", (None, grant)), ("publish-npm", (grant, None))):
        found = v11(doc_with(*bad))
        if not any(f"job '{jid}'" in line for line in found):
            return f"deleting {jid}'s permissions: block did not red: {found or '(clean)'}"
    found = v11(doc_with(narrowed, grant))
    if not any("publish-pypi" in line for line in found):
        return f"a narrower permissions: block omitting id-token did not red: {found or '(clean)'}"
    # A workflow-level grant covers a job that declares no block of its own; a job block always
    # wins over it.
    if v11(doc_with(None, None, workflow_perms=grant)):
        return "a workflow-level id-token: write did not satisfy a job declaring no block"
    if not v11(doc_with(narrowed, None, workflow_perms=grant)):
        return "a job-level block omitting id-token was masked by the workflow-level grant"
    # The floor: a renamed job must red rather than pass vacuously.
    renamed = doc_with(grant, grant)
    renamed["jobs"]["publish-pypi-v2"] = renamed["jobs"].pop("publish-pypi")
    if not any("no job named 'publish-pypi'" in line for line in v11(renamed)):
        return "renaming publish-pypi did not red the V11 floor"
    # SMA-658 S1: a job OUTSIDE OIDC_PUBLISH_JOBS — tag-iam, say — must never hold the grant.
    # tag-<svc> only calls the tag API with an App token, so id-token: write on it is a live
    # OIDC exchange this rule never audited for. Expressed here, not as a FIXTURES row: self_test()
    # calls check_main with the name "fixture", and id_token_violations fires only for
    # RELEASE_WORKFLOW_NAME, so a FIXTURES row built on _OK_IMAGES_MAIN can never produce a V11
    # finding — the same scoping reason every other V11/V10-rule-1/V12 case lives here instead.
    tag_doc = doc_with(grant, grant)
    tag_doc["jobs"]["tag-iam"] = {
        "permissions": grant, "needs": ["publish-images-iam"], "steps": [{"run": "echo hi"}],
    }
    found = v11(tag_doc)
    if not any("job 'tag-iam' grants" in line and "not in OIDC_PUBLISH_JOBS" in line
               for line in found):
        return f"tag-iam holding id-token: write did not red: {found or '(clean)'}"
    # SMA-688: a console publish job without id-token: write reds V11 too.
    console_doc = doc_with(grant, grant)
    console_doc["jobs"]["publish-images-iam-console"]["permissions"] = {
        "packages": "write", "attestations": "write"}
    if not any("job 'publish-images-iam-console' does not grant" in line for line in v11(console_doc)):
        return f"publish-images-iam-console without id-token: write did not red: {v11(console_doc)}"
    # And the scoping: no other document may inherit release.yml's rule.
    if id_token_violations(doc_with(None, None), "fixture"):
        return "V11 leaked past RELEASE_WORKFLOW_NAME onto a fixture document"
    return None


def _sma688_console_approvals() -> str | None:
    """approval_for_job compares WHOLE job ids. `iam` is a string prefix of `iam-console`.

    Mutation: compare with `job_id.startswith(f"{prefix}{service}")`, and the console jobs resolve
    to approve-images-iam. The derived tables must also cover every console key: a hand-written
    tuple would miss them.
    """
    cases = {
        "images-build-iam-console": "approve-images-iam-console",
        "publish-images-iam-console": "approve-images-iam-console",
        "tag-iam-console": "approve-images-iam-console",
        "images-build-gateway-console": "approve-images-gateway-console",
        "publish-images-gateway-console": "approve-images-gateway-console",
        "tag-gateway-console": "approve-images-gateway-console",
        "images-build-agents-console": "approve-images-agents-console",
        "publish-images-agents-console": "approve-images-agents-console",
        "tag-agents-console": "approve-images-agents-console",
        "images-build-iam": "approve-images-iam",
        "publish-images-iam": "approve-images-iam",
        "tag-iam": "approve-images-iam",
        "publish-images-iam-console-x": APPROVAL_JOB,
    }
    for jid, want in cases.items():
        got = approval_for_job(jid)
        if got != want:
            return f"approval_for_job({jid!r}) returned {got!r}, want {want!r}"
    for key in ("iam-console", "gateway-console", "agents-console"):
        if f"publish-images-{key}" not in SCOPED_SECRET_JOBS:
            return f"SCOPED_SECRET_JOBS does not hold publish-images-{key}"
        if f"publish-images-{key}" not in OIDC_PUBLISH_JOBS:
            return f"OIDC_PUBLISH_JOBS does not hold publish-images-{key}"
        if key not in SERVICE_PLAN_GATE_EXPRS:
            return f"SERVICE_PLAN_GATE_EXPRS does not hold {key}"
    return None


def _v16_registry_agreement() -> str | None:
    """V16 (SMA-688): release.yml, CHAIN_APPROVALS and ci/images/chains.toml agree.

    Here rather than as FIXTURES rows for V11's reason: the rule is scoped to RELEASE_WORKFLOW_NAME
    and needs a registry, and self_test() names every FIXTURES document "fixture". The healthy
    document is _OK_CONSOLE_MAIN with the env and image names that release.yml carries.
    """
    registry = {key: {"ghcr": f"ghcr.io/smk1085/paigasus-{key}",
                      "hub": f"docker.io/smaschek/paigasus-{key}"} for key in CHAIN_APPROVALS}

    def healthy() -> dict:
        doc = yaml.safe_load(_OK_CONSOLE_MAIN)
        for key in CHAIN_APPROVALS:
            for prefix in _CHAIN_JOB_PREFIXES:
                job = doc["jobs"][f"{prefix}{key}"]
                job["env"] = {**(job.get("env") or {}), "SERVICE": key}
            doc["jobs"][f"publish-images-{key}"]["env"].update(
                GHCR_IMAGE=registry[key]["ghcr"], HUB_IMAGE=registry[key]["hub"])
        return doc

    def v16(doc: dict, reg: dict) -> list[str]:
        found = registry_violations(doc, RELEASE_WORKFLOW_NAME, reg) \
            + chain_service_violations(doc["jobs"], RELEASE_WORKFLOW_NAME)
        return [ln for ln in found if ": V16:" in ln]

    if v16(healthy(), registry):
        return f"the healthy shape red: {v16(healthy(), registry)}"
    # A key in CHAIN_APPROVALS and not in chains.toml.
    narrower = {k: v for k, v in registry.items() if k != "gateway-console"}
    if not any("V16: CHAIN_APPROVALS names" in ln for ln in v16(healthy(), narrower)):
        return f"a CHAIN_APPROVALS key missing from the registry did not red: {v16(healthy(), narrower)}"
    # A key in chains.toml and nowhere else: the plan outputs and the jobs are missing too.
    wider = {**registry, "billing": {"ghcr": "ghcr.io/smk1085/paigasus-billing",
                                     "hub": "docker.io/smaschek/paigasus-billing"}}
    found = v16(healthy(), wider)
    for want in ("V16: CHAIN_APPROVALS names", "declares no outputs.skip_billing",
                 "no job named 'images-build-billing'"):
        if not any(want in ln for ln in found):
            return f"a registry-only key did not produce {want!r}: {found}"
    doc = healthy()
    doc["jobs"]["publish-images-iam-console"]["env"]["GHCR_IMAGE"] = "ghcr.io/smk1085/paigasus-iam"
    if not any("V16: job 'publish-images-iam-console' sets GHCR_IMAGE" in ln for ln in v16(doc, registry)):
        return "a GHCR_IMAGE of another chain did not red"
    doc = healthy()
    doc["jobs"]["publish-images-gateway-console"]["env"]["HUB_IMAGE"] = "docker.io/smaschek/paigasus-gateway"
    if not any("V16: job 'publish-images-gateway-console' sets HUB_IMAGE" in ln for ln in v16(doc, registry)):
        return "a HUB_IMAGE of another chain did not red"
    doc = healthy()
    del doc["jobs"]["tag-gateway-console"]["env"]["SERVICE"]
    if not any("V16: job 'tag-gateway-console' sets env.SERVICE to None" in ln for ln in v16(doc, registry)):
        return "a release.yml chain job with no SERVICE did not red"
    doc = healthy()
    del doc["jobs"]["plan"]["outputs"]["version_iam-console"]
    if not any("declares no outputs.version_iam-console" in ln for ln in v16(doc, registry)):
        return "a missing version_iam-console plan output did not red"
    # The loader fails closed: a missing file or an entry with no hub is infra (exit 2).
    with tempfile.TemporaryDirectory() as tmp:
        for label, text in (("missing", None), ("no hub", "[chain.iam]\nghcr = 'g'\n")):
            path = Path(tmp) / f"{label}.toml"
            if text is not None:
                path.write_text(text)
            try:
                with contextlib.redirect_stderr(io.StringIO()):
                    load_chain_registry(path)
            except SystemExit as exc:
                if exc.code != 2:
                    return f"load_chain_registry ({label}) exited {exc.code!r}, want 2"
                continue
            return f"load_chain_registry ({label}) returned instead of infra(2)"
    return None


def _main_v16_call_site() -> str | None:
    """Regression test (SMA-688, review fix round 1): the V16a-c call site in main() — the `if
    main_path.name == RELEASE_WORKFLOW_NAME: violations += registry_violations(...)` block — is
    reachable by NOTHING else. `_v16_registry_agreement` calls `registry_violations` DIRECTLY, and
    the only main()-level release.yml case, `_v13_cross_workflow_sweep`, asserts a V13 line only.
    MEASURED: deleting those three lines left `--self-test` green (rc 0, 0 FAIL) — once Task 7
    makes the real release.yml pass, that deletion would silently turn off all V16 checking with
    every gate green.

    Drives main() through `_run_main_in_tempdir`, entry `.github/workflows/release.yml`, the same
    shape `_v13_cross_workflow_sweep` uses. Direction 1: a `ci/images/chains.toml` holding one key
    MORE than CHAIN_APPROVALS. `release.yml` here is `_OK_CONSOLE_MAIN`, whose chain jobs and plan
    outputs already match every CHAIN_APPROVALS key, so the ONLY way this tree can print the
    key-set message is through a live call to `registry_violations` inside main() itself — nothing
    else in check_main can produce it. Direction 2 (fail-closed): a release.yml with NO
    chains.toml anywhere in the tree must exit 2 (load_chain_registry's infra path), never 0 or 1.
    """
    registry_lines = "".join(
        f"[chain.{key}]\nghcr = 'ghcr.io/smk1085/paigasus-{key}'\n"
        f"hub = 'docker.io/smaschek/paigasus-{key}'\n"
        for key in CHAIN_APPROVALS
    )
    wider = registry_lines + (
        "[chain.billing]\nghcr = 'ghcr.io/smk1085/paigasus-billing'\n"
        "hub = 'docker.io/smaschek/paigasus-billing'\n"
    )
    rc, out, err = _run_main_in_tempdir(
        {".github/workflows/release.yml": _OK_CONSOLE_MAIN, "ci/images/chains.toml": wider},
        entry=".github/workflows/release.yml",
    )
    want = "V16: CHAIN_APPROVALS names"
    if rc != 1 or want not in out:
        return (f"a registry with one extra key did not reach V16 through main(): expected exit "
                f"1 with {want!r} in output, got exit {rc!r}: stdout={out!r} stderr={err!r}")

    rc2, out2, err2 = _run_main_in_tempdir(
        {".github/workflows/release.yml": _OK_CONSOLE_MAIN}, entry=".github/workflows/release.yml")
    if rc2 != 2:
        return (f"release.yml with no ci/images/chains.toml in the tree did not fail closed: "
                f"expected exit 2, got exit {rc2!r}: stdout={out2!r} stderr={err2!r}")
    return None


def _v12_npm_floor_pinned() -> str | None:
    """V12 (SMA-602 fix wave, F3): every NPM_OIDC_FLOOR_LINES entry, in BOTH subjects.

    Here rather than in FIXTURES for the same reason as V11: the rule is scoped by workflow NAME,
    and self_test() names every fixture "fixture". Driven against a synthetic document holding
    exactly the pinned lines, so this asserts the RULE; the real two-file proof is check 10
    running the guard on release.yml, which follows `uses: ./.github/workflows/prebuild.yml` into
    the second copy.
    """
    def doc_with(lines):
        return {"jobs": {"publish-npm": {"steps": [{"run": "\n".join(lines) + "\n"}]}}}

    all_lines = list(NPM_OIDC_FLOOR_LINES)
    for subject in NPM_OIDC_FLOOR_SUBJECTS:
        found = npm_floor_violations(doc_with(all_lines), subject)
        if found:
            return f"{subject}: the complete floor block red: {found}"
        for site in all_lines:
            missing = [ln for ln in all_lines if ln != site]
            found = npm_floor_violations(doc_with(missing), subject)
            if not any(repr(site) in line for line in found):
                return f"{subject}: deleting {site!r} did not red: {found or '(clean)'}"
    # Indented lines must still satisfy the pin: the real ones sit inside a YAML block scalar.
    if npm_floor_violations(doc_with([f"          {ln}" for ln in all_lines]),
                            NPM_OIDC_FLOOR_SUBJECTS[0]):
        return "an indented but complete floor block was reported missing"
    # A workflow that is not a subject must not inherit the requirement.
    if npm_floor_violations({"jobs": {"build": {"steps": [{"run": "echo hi"}]}}}, "wheels.yml"):
        return "V12 leaked onto a workflow that is not in NPM_OIDC_FLOOR_SUBJECTS"
    return None


def _non_list_steps_fails_closed() -> str | None:
    """SMA-602 fix wave, F7: a non-list `steps:` must infra (exit 2), never read as clean.

    Here rather than as a FIXTURES row because a row expects check_main to RETURN a list; this
    scenario must raise, exactly like `_v10_minor6_scalar_env_fails_closed`.

    MEASURED before `steps_of` existed, on `steps: publish`: `publish_credential_violations`
    returned `[]`, `job_publishes` returned False and `napi_violations` returned `[]` — the
    string's characters were iterated, every `continue` fired, and the job read clean. That is
    the PyYAML string-iteration pitfall the `needs:` scalar case already documents (SMA-579),
    and it contradicts this file's own fail-closed convention.
    """
    for label, raw in (("string", "publish"), ("mapping", {"run": "echo hi"}), ("int", 3)):
        err_buf = io.StringIO()
        try:
            with contextlib.redirect_stderr(err_buf):
                check_main({"jobs": {"release": {"steps": raw}}}, "fixture")
        except SystemExit as exc:
            if exc.code != 2:
                return (f"{label} steps:: expected SystemExit(2), got SystemExit({exc.code!r}): "
                        f"{err_buf.getvalue()!r}")
            continue
        return f"{label} steps:: check_main returned normally instead of infra(2)"
    # The two shapes that are NOT malformed must still be accepted: a real list, and a job with
    # no `steps:` at all (a reusable-workflow-call job carries `uses:` instead).
    if steps_of({"uses": "./x.yml"}, "fixture") != []:
        return "a job with no steps: did not yield an empty list"
    if steps_of({"steps": [{"run": "echo hi"}]}, "fixture") != [{"run": "echo hi"}]:
        return "a genuine list steps: was not returned unchanged"
    return None


def _ungated_jobs_pinned() -> str | None:
    """I4 (PR 2 review). Nothing pinned `UNGATED_JOBS`'s membership. MEASURED: adding an id to
    that frozenset switches off V1 (the gating rule) AND V7 (the publish detector V7 applies to
    every member) for it, with the whole suite still green — an exemption this file's own comment
    at UNGATED_JOBS says must be paired with a publish-detector check would otherwise be
    extendable to any job by a one-line edit nothing here notices.

    Strict equality, the same shape as EXPECTED_RELEASE_SECRETS above: a superset is exactly as
    dangerous as an unpinned set, since either lets a new ungated, unchecked job through silently.
    If this reds: re-baseline it DELIBERATELY, with a comment saying why the new job cannot reach
    a registry (V7 still applies to it and will catch a publish step that contradicts that claim).
    """
    expected_ungated_jobs = {"release-pr"}
    if expected_ungated_jobs != UNGATED_JOBS:
        return f"UNGATED_JOBS is {sorted(UNGATED_JOBS)!r}, expected exactly ['release-pr']"
    return None


def _important5_regressions() -> list[str]:
    """Regression tests for Important 5: a file that IS a readable path (`is_file()` True) but
    cannot actually be read must still infra (exit 2), never surface an unhandled traceback that
    `main()`'s caller would otherwise see as a bare nonzero exit indistinguishable from exit 1.
    Stderr is captured per call for the same reason as `_minor9_empty_jobs_floor`."""
    errs: list[str] = []
    with tempfile.TemporaryDirectory() as tmp:
        p1 = Path(tmp) / "noperm.yml"
        p1.write_text("on: push\njobs:\n  a:\n    steps: [{run: echo hi}]\n")
        p1.chmod(0o000)
        try:
            err_buf = io.StringIO()
            try:
                with contextlib.redirect_stderr(err_buf):
                    rc = main([str(p1)])
            except SystemExit as exc:
                rc = exc.code if isinstance(exc.code, int) else 2
            if rc != 2:
                if os.access(p1, os.R_OK):
                    # Running as root (or similar): permission bits don't block the read, so this
                    # scenario cannot be reproduced here. Not a guard defect — note and move on.
                    print("NOTE: mode-000 fixture unreadable-file check skipped — the read "
                          "succeeded anyway (likely running as root/uid 0)", file=sys.stderr)
                else:
                    errs.append(f"unreadable-file (mode 000): expected exit 2, got {rc!r}: "
                                f"{err_buf.getvalue()!r}")
        finally:
            p1.chmod(0o644)

        p2 = Path(tmp) / "badutf8.yml"
        p2.write_bytes(b"on: push\njobs:\n  a:\n    steps: [{run: \xff\xfe bad}]\n")
        err_buf2 = io.StringIO()
        try:
            with contextlib.redirect_stderr(err_buf2):
                rc = main([str(p2)])
        except SystemExit as exc:
            rc = exc.code if isinstance(exc.code, int) else 2
        if rc != 2:
            errs.append(f"invalid UTF-8: expected exit 2, got {rc!r}: {err_buf2.getvalue()!r}")
    return errs


# SMA-658 B7. One case per new PUBLISH_MARKERS entry, plus a release-pr `git push` negative
# control (S10) so the widened marker list does not red the real repository's own branch push.
# Driven straight at job_publishes(), at the granularity the markers were written for: a FIXTURES
# row would bury a deleted marker under whatever OTHER violation the same synthetic file happens
# to produce (see the renamed row in Step 1 above), where this helper reds on that one marker
# alone.
_SMA658_MARKER_CASES: tuple[tuple[str, bool], ...] = (
    ("docker push ghcr.io/smk1085/paigasus-iam:latest", True),
    ("docker buildx build --push -t ghcr.io/smk1085/paigasus-iam:latest .", True),
    ("docker buildx build --output type=registry -t ghcr.io/smk1085/paigasus-iam:latest .", True),
    ("docker manifest push ghcr.io/smk1085/paigasus-iam:latest", True),
    ("docker buildx imagetools create --tag ghcr.io/smk1085/paigasus-iam:latest "
     "x@sha256:" + "0" * 64, True),
    ("crane push /tmp/layout ghcr.io/smk1085/paigasus-iam:latest", True),
    ("crane copy ghcr.io/smk1085/paigasus-iam:latest docker.io/smaschek/paigasus-iam:latest", True),
    ("crane tag ghcr.io/smk1085/paigasus-iam@sha256:" + "0" * 64 + " latest", True),
    ("skopeo copy oci:layout docker://ghcr.io/smk1085/paigasus-iam:latest", True),
    ("regctl image copy ghcr.io/smk1085/paigasus-iam:latest docker.io/smaschek/paigasus-iam:latest",
     True),
    ("oras push ghcr.io/smk1085/paigasus-iam:latest ./file", True),
    ("cosign sign --yes ghcr.io/smk1085/paigasus-iam@sha256:" + "0" * 64, True),
    ('gh api --method POST "repos/o/r/git/refs" -f "ref=refs/tags/x"', True),
    # S10: release-pr's own branch push must stay green against the widened marker list.
    ('git push "$AUTH_REMOTE" "HEAD:$BRANCH"', False),
)


def _sma658_new_publish_markers_bite() -> str | None:
    for cmd, want in _SMA658_MARKER_CASES:
        got = job_publishes({"steps": [{"run": cmd}]}, "fixture")
        if got != want:
            return f"{cmd!r}: expected job_publishes()={want}, got {got}"
    return None


# SMA-684 V18. One case per step shape, driven straight at ungated_job_violations(), the way
# _SMA658_MARKER_CASES drives job_publishes(): a FIXTURES row buries one rejected shape under every
# other violation the same file produces, where this table reds on that one shape alone. Rows are
# (label, step, want_red): first the spec's rejected shapes (§5.6), then the shapes the plan's
# Review Focus added, then the clean controls. A step may be a non-mapping on purpose.
SHA_CO = "3d3c42e5aac5ba805825da76410c181273ba90b1"
_SMA684_V18_CASES: tuple[tuple[str, object, bool], ...] = (
    ("pnpm install", {"run": "pnpm --dir ts install --frozen-lockfile"}, True),
    ("napi build", {"run": "napi build"}, True),
    ("node", {"run": "node x.js"}, True),
    ("cargo build", {"run": "cargo build"}, True),
    ("cargo b", {"run": "cargo b"}, True),
    ("cargo with a toolchain", {"run": "cargo +1.95.0 build"}, True),
    ("cargo publish --dry-run", {"run": "cargo publish --dry-run"}, True),
    ("uvx", {"run": "uvx foo"}, True),
    ("make", {"run": "make"}, True),
    ("bash other.sh", {"run": "bash other.sh"}, True),
    ("a chain after the allowed write", {"run": "bash ci/version-lockstep/run.sh --write && bash other.sh"}, True),
    ("cargo update -w as a direct step", {"run": "cargo update -w"}, True),
    ("uses setup-node", {"uses": "actions/setup-node@v4"}, True),
    ("uses maturin-action", {"uses": "PyO3/maturin-action@v1"}, True),
    ("uses pnpm action-setup", {"uses": "pnpm/action-setup@v4"}, True),
    ("uses a local action", {"uses": "./local-action"}, True),
    ("if as a prefix", {"run": "if cargo build; then\n  echo ok\nfi"}, True),
    ("then as a prefix", {"run": 'if [ -n "$X" ]; then cargo build; fi'}, True),
    ("a substitution after an allowed word", {"run": 'echo "$(cargo build)"'}, True),
    ("a backtick substitution after an allowed word", {"run": "echo `cargo build`"}, True),
    ("a substitution inside an assignment value", {"run": 'X="a$(cargo build)"'}, True),
    ("an assignment and then a command", {"run": "X=1 cargo build"}, True),
    ("a shell override", {"run": "echo hi", "shell": "python {0}"}, True),
    ("neither uses nor run", {"name": "empty"}, True),
    ("a docker action", {"uses": "docker://rust:1.95"}, True),
    ("a longer flag than the allowed prefix", {"run": "bash ci/version-lockstep/run.sh --writex"}, True),
    ("a pipe inside a quoted jq program (the splitter reads quotes now)", {"run": "PR_COUNT=\"$(printf '%s' \"$PR_JSON\" | jq '.prs | length')\""}, False),
    ("elif as a prefix", {"run": 'if [ -n "$X" ]; then\n  echo a\nelif cargo build; then\n  echo b\nfi'}, True),
    ("a negation as a prefix", {"run": "! cargo build"}, True),
    ("a near-prefix of checkout", {"uses": "actions/checkout-evil@3d3c42e5aac5ba805825da76410c181273ba90b1"}, True),
    ("a near-prefix of setup-toolchain", {"uses": "moonrepo/setup-toolchain-x@261c62cb5b0f580c7be7c8cd0f023a2e96756095"}, True),
    ("a step that is not a mapping", "cargo build", True),
    ("fix1: text after a leading substitution", {"run": "$(echo cargo) build"}, True),
    ("fix1: a quoted substitution then a command", {"run": 'X="$(echo hi)" cargo build'}, True),
    ("fix1: a captured release-plz call then a command", {"run": 'OUT="$(release-plz release-pr)" cargo build'}, True),
    ("fix1: a substitution closed in a later pipeline segment", {"run": 'X="$(echo hi | jq .)" cargo build'}, True),
    ("fix1: a mid-word hash hides a substitution", {"run": "echo x#$(cargo build)"}, True),
    ("fix1: a mid-word hash hides a backtick", {"run": "echo x#`cargo build`"}, True),
    ("fix1: a quote hides the start of a comment", {"run": 'echo "a #b" $(cargo build)'}, True),
    ("fix1: a single ampersand", {"run": "echo hi & cargo build"}, True),
    ("fix1: a process substitution <(", {"run": "echo <(cargo build)"}, True),
    ("fix1: a process substitution >(", {"run": "echo hi > >(sh)"}, True),
    ("fix1: a comment that ends in a backslash", {"run": "# note \\\ncargo build"}, True),
    ("fix1: an escaped backslash at the line end", {"run": "echo a\\\\\ncargo build"}, True),
    ("fix1: a step env BASH_ENV", {"run": "echo hi", "env": {"BASH_ENV": "evil.sh"}}, True),
    ("fix1: a step env NODE_OPTIONS", {"uses": "actions/create-github-app-token@bcd2ba49218906704ab6c1aa796996da409d3eb1", "env": {"NODE_OPTIONS": "--require ./x.js"}}, True),
    ("fix1: a step env LD_PRELOAD", {"run": "echo hi", "env": {"LD_PRELOAD": "./x.so"}}, True),
    ("fix1: a step env RUSTC_WRAPPER", {"run": "release-plz release-pr", "env": {"RUSTC_WRAPPER": "./x"}}, True),
    ("fix1: an env that is not a mapping", {"run": "echo hi", "env": "BASH_ENV=x"}, True),
    ("fix1: a working-directory outside rs", {"run": "bash ci/version-lockstep/run.sh --write", "working-directory": "evil"}, True),
    ("fix1: an unlisted step key", {"run": "echo hi", "continue-on-error": True}, True),
    ("fix1: a checkout of another repository", {"uses": "actions/checkout@" + SHA_CO, "with": {"repository": "evil/repo", "persist-credentials": False}}, True),
    ("fix1: a checkout that keeps credentials", {"uses": "actions/checkout@" + SHA_CO, "with": {"persist-credentials": True}}, True),
    ("fix1: a checkout without persist-credentials", {"uses": "actions/checkout@" + SHA_CO}, True),
    ("fix1: an unlisted with key on the app token", {"uses": "actions/create-github-app-token@bcd2ba49218906704ab6c1aa796996da409d3eb1", "with": {"owner": "evil"}}, True),
    ("fix1: an unlisted with key on setup-toolchain", {"uses": "moonrepo/setup-toolchain@261c62cb5b0f580c7be7c8cd0f023a2e96756095", "with": {"auto-install": True}}, True),
    ("fix1: with on a run step", {"run": "echo hi", "with": {"a": "b"}}, True),
    ("fix1: a with that is not a mapping", {"uses": "actions/checkout@" + SHA_CO, "with": "x"}, True),
    ("fix1: working-directory rs", {"run": "echo hi", "working-directory": "rs"}, False),
    ("fix1: the allowed env names", {"run": "echo hi", "env": {"APP_ID_SET": "x", "GIT_TOKEN": "x", "PR_JSON": "x", "GH_TOKEN_FOR_PUSH": "x"}}, False),
    ("fix1: a checkout with the string false", {"uses": "actions/checkout@" + SHA_CO, "with": {"persist-credentials": "false"}}, False),
    ("fix1: a substitution closed in a later segment", {"run": 'X="$(echo hi | jq .)"'}, False),
    ("fix2: a quoted hash hides a separator", {"run": 'echo "a #b"; cargo build'}, True),
    ("fix2: a single-quoted hash hides a separator", {"run": "echo 'a #b' && cargo build"}, True),
    ("fix2: an escaped space before a hash", {"run": "echo a\\ #b; cargo build"}, True),
    ("fix2: a comment line ending in a backslash inside a continued line", {"run": "echo a \\\n# c \\\ncargo build"}, True),
    ("fix2: a comment line ending in a backslash that is not continued", {"run": "# c \\\necho ok"}, True),
    ("fix2: an unterminated double quote", {"run": 'echo "a; cargo build'}, True),
    ("fix2: an unterminated single quote", {"run": "echo 'a; cargo build"}, True),
    ("fix2: a quoted word then a hash comment", {"run": "echo ok # fine"}, True),
    ("fix2: a separator after a redirection", {"run": "echo x >&2 && cargo build"}, True),
    ("fix2: an ampersand between redirections", {"run": "echo x 2>&1 & cargo build"}, True),
    ("fix2: a pipe in a wrapped substitution", {"run": 'X="$(echo hi | cargo build)"'}, True),
    ("fix2: a redirect to stderr", {"run": "echo x >&2"}, False),
    ("fix2: stderr to stdout", {"run": "echo x 2>&1"}, False),
    ("fix2: a quoted separator", {"run": 'echo "a;b"'}, False),
    ("fix2: an escaped separator", {"run": "echo a\\;b"}, False),
    ("fix2: a quoted pipe and ampersand", {"run": "echo 'a | b && c'"}, False),
    ("fix2: a comment line before a command", {"run": "# a note\necho ok"}, False),
    ("fix2: a wrapped substitution with a pipeline", {"run": 'X="$(echo hi | jq .)"'}, False),
    ("fix3: a carriage return before a hash", {"run": "echo ok\r# x; cargo build"}, True),
    ("fix3: a vertical tab before a hash", {"run": "echo ok\x0b# x; cargo build"}, True),
    ("fix3: a form feed before a hash", {"run": "echo ok\x0c# x; cargo build"}, True),
    ("fix3: a file separator before a hash", {"run": "echo ok\x1c# x; cargo build"}, True),
    ("fix3: U+0085 before a hash", {"run": "echo ok\x85# x; cargo build"}, True),
    ("fix3: U+2028 before a hash", {"run": "echo ok\u2028# x; cargo build"}, True),
    ("fix3: U+2029 before a hash", {"run": "echo ok\u2029# x; cargo build"}, True),
    ("fix3: a no-break space before a hash", {"run": "\xa0# x || cargo build"}, True),
    ("fix3: a vertical tab as the first blank", {"run": "\x0b# x || cargo build"}, True),
    ("fix3: a NUL byte", {"run": "echo ok\x00"}, True),
    ("fix3: a substitution closed early by a backslash paren", {"run": "$(echo cargo) build\\)"}, True),
    ("fix3: a substitution closed early with a quoted argument", {"run": "$(echo bash) -c 'cargo build' \\)"}, True),
    ("fix3: text after a wrapped substitution", {"run": 'NAME="$(a)" b'}, True),
    ("fix3: a substitution with no NAME", {"run": '"$(echo a)"'}, True),
    ("fix3: an unquoted wrapped substitution", {"run": "NAME=$(echo a)"}, True),
    ("fix3: two substitutions in one wrapped value", {"run": 'NAME="$(echo a) $(echo b)"'}, True),
    ("fix3: a backslash inside a wrapped substitution", {"run": 'NAME="$(echo \\) )"'}, True),
    ("fix3: an unquoted paren inside a wrapped substitution", {"run": 'NAME="$(echo a) ; (echo b)"'}, True),
    ("fix3: a join that makes a substitution", {"run": "echo $\\\n(cargo build)"}, True),
    ("fix3: a trailing space after a backslash is not a join", {"run": "echo a\\ \ncargo build"}, True),
    ("fix3: a parameter expansion with a hash", {"run": 'echo "${#X}"'}, True),
    ("fix3: a wrapped substitution with a quoted paren", {"run": 'NAME="$(echo \'a)\')"'}, False),
    ("fix3: a wrapped substitution", {"run": 'NAME="$(echo a)"'}, False),
    ("fix3: a continued echo joins with nothing between", {"run": "echo a\\\nb"}, False),
    ("fix3: a quote hides the true close of the substitution", {"run": 'NAME="$(echo a)"; cargo build; echo "x)"'}, True),
    ("fix3: a backslash inside a wrapped substitution, no paren", {"run": 'NAME="$(echo a\\b)"'}, True),
    # T7-R7: bash blanks are only space and tab. Each row below read CLEAN before, and bash ran
    # cargo for each one (measured with a stub cargo under bash 3.2).
    ("fix4: U+3000 inside an assignment value", {"run": "A=x\u3000echo cargo build"}, True),
    ("fix4: U+3000 after a quoted assignment value", {"run": 'A="x"\u3000echo cargo build'}, True),
    ("fix4: U+2003 inside an assignment value", {"run": "A=x\u2003echo cargo build"}, True),
    ("fix4: U+2009 inside an assignment value", {"run": "A=x\u2009echo cargo build"}, True),
    ("fix4: U+205F inside an assignment value", {"run": "A=x\u205fecho cargo build"}, True),
    ("fix4: U+3000 inside a wrapped substitution", {"run": 'NAME="$(A=x\u3000echo cargo build)"'}, True),
    ("fix4: U+1680 inside an assignment value", {"run": "A=x\u1680echo cargo build"}, True),
    ("fix4: U+FEFF inside an assignment value", {"run": "A=x\ufeffecho cargo build"}, True),
    ("fix4: an escaped space inside an assignment value", {"run": "A=x\\ echo cargo build"}, True),
    ("fix4: an escaped tab inside an assignment value", {"run": "A=x\\\techo cargo build"}, True),
    ("fix4: an escaped quote inside a double-quoted value", {"run": 'A="x\\" echo " cargo build'}, True),
    ("fix4: an em dash inside an echo string", {"run": 'echo "Release PR \u2014 no changes"'}, False),
    ("fix4: a tab between two assignments", {"run": "A=x\tB=y"}, False),
    ("fix4: an escaped quote inside a double-quoted value", {"run": 'A="x\\"y"'}, False),
    # Final review M1: an assignment before an allowed command word reaches its environment.
    ("final: BASH_ENV before the allowed write", {"run": "BASH_ENV=./x.sh bash ci/version-lockstep/run.sh --write"}, True),
    ("final: GIT_EXTERNAL_DIFF before git diff", {"run": "GIT_EXTERNAL_DIFF=./x.sh git diff"}, True),
    ("final: an assignment before echo", {"run": "A=x echo ok"}, True),
    ("final: set -a", {"run": "set -a"}, True),
    ("final: set -o allexport", {"run": "set -o allexport"}, True),
    ("final: set -k", {"run": "set -k"}, True),
    ("final: set -ea in a cluster", {"run": "set -euoa pipefail"}, True),
    ("final: set -euo pipefail", {"run": "set -euo pipefail"}, False),
    ("final: two standalone assignments", {"run": 'A=1 B="two words"'}, False),
    # T7-R8: ANSI-C and locale quoting. The first row read CLEAN before, and bash ran cargo.
    ("fix5: an escaped quote inside ANSI-C quoting", {"run": "echo $'\\'' ; cargo build ; echo \\'"}, True),
    ("fix5: ANSI-C quoting", {"run": "echo $'a'"}, True),
    ("fix5: locale quoting", {"run": 'echo $"a"'}, True),
    ("fix5: ANSI-C quoting inside a wrapped substitution", {"run": "NAME=\"$(echo $'a')\""}, True),
    ("fix5: a plain parameter expansion", {"run": "echo $HOME"}, False),
    ("moon setup", {"run": "moon setup"}, False),
    ("proto install release-plz", {"run": "proto install release-plz"}, False),
    ("release-plz release-pr", {"run": "release-plz release-pr --output json"}, False),
    ("the branch push", {"run": 'git push "$AUTH_REMOTE" "HEAD:$BRANCH"'}, False),
    ("a captured release-plz call", {"run": 'OUT="$(release-plz release-pr --output json)"'}, False),
    ("a continued echo", {"run": 'echo "a" \\\n     "b (c) d"'}, False),
    ("pinned checkout", {"uses": "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1", "with": {"fetch-depth": 0, "persist-credentials": False}}, False),
    ("pinned setup-toolchain", {"uses": "moonrepo/setup-toolchain@261c62cb5b0f580c7be7c8cd0f023a2e96756095"}, False),
    ("pinned app token", {"uses": "actions/create-github-app-token@bcd2ba49218906704ab6c1aa796996da409d3eb1"}, False),
    ("two jq calls", {"run": "PR_COUNT=\"$(printf '%s' \"$PR_JSON\" | jq '.prs' | jq 'length')\""}, False),
    ("a plain assignment", {"run": 'AUTH_REMOTE="https://x-access-token:${GH_TOKEN_FOR_PUSH}@github.com/${GITHUB_REPOSITORY}.git"'}, False),
    ("if, exit and fi", {"run": 'if [ "$PR_COUNT" -eq 0 ]; then\n  exit 0\nfi'}, False),
    ("a comment line with separators", {"run": "# a | b; c && d\necho ok"}, False),
)
# Deleting a row must red: the table is the only pin on each shape.
_SMA684_V18_CASE_COUNT = 147


def _sma684_v18_allowlist_bites() -> str | None:
    if len(_SMA684_V18_CASES) != _SMA684_V18_CASE_COUNT:
        return f"_SMA684_V18_CASES holds {len(_SMA684_V18_CASES)} rows, expected {_SMA684_V18_CASE_COUNT}"
    for label, step, want_red in _SMA684_V18_CASES:
        found = ungated_job_violations({"jobs": {"release-pr": {"steps": [step]}}}, "fixture")
        if bool(found) != want_red:
            return f"{label}: expected {'a V18 violation' if want_red else 'clean'}, got {found or '(clean)'}"
        if not all(": V18: " in v for v in found):
            return f"{label}: a violation does not name V18: {found}"
    # The keys that run code or change how every step of the job runs.
    for key, value in (("container", "ubuntu:24.04"), ("services", {"db": {"image": "postgres"}}),
                       ("defaults", {"run": {"shell": "python {0}"}}),
                       ("env", {"BASH_ENV": "evil.sh"}), ("uses", "./.github/workflows/x.yml")):
        if not ungated_job_violations({"jobs": {"release-pr": {key: value, "steps": [{"run": "echo hi"}]}}}, "fixture"):
            return f"a job-level `{key}:` on release-pr read clean"
    # The two plugin registry names pass at job level with the exact value, and in no other way.
    registry = {"MOON_BUILTIN_REGISTRY_NAMESPACE": "titon", "PROTO_BUILTIN_REGISTRY_NAMESPACE": "titon"}
    echo = [{"run": "echo hi"}]
    found = ungated_job_violations({"jobs": {"release-pr": {"env": registry, "steps": echo}}}, "fixture")
    if found:
        return f"the job-level plugin registry names on release-pr red: {found}"
    for label, env in (
        ("another moon namespace", {**registry, "MOON_BUILTIN_REGISTRY_NAMESPACE": "moonrepo"}),
        ("another proto namespace", {**registry, "PROTO_BUILTIN_REGISTRY_NAMESPACE": "evil"}),
        ("an expression", {**registry, "MOON_BUILTIN_REGISTRY_NAMESPACE": "${{ vars.X }}"}),
        ("a value with a suffix", {**registry, "PROTO_BUILTIN_REGISTRY_NAMESPACE": "titon/x"}),
        ("a third name", {**registry, "BASH_ENV": "evil.sh"}),
        ("a third name with a permitted value", {**registry, "MOON_HOME": "titon"}),
        ("an `env:` that is an expression", "${{ fromJSON(vars.X) }}"),
        ("an empty `env:`", None),
    ):
        found = ungated_job_violations({"jobs": {"release-pr": {"env": env, "steps": echo}}}, "fixture")
        if not any(": V18: job 'release-pr' sets `env:`" in v for v in found):
            return f"a job-level `env:` on release-pr with {label} read clean"
    if not ungated_job_violations({"env": registry, "jobs": {"release-pr": {"steps": echo}}}, "fixture"):
        return "the plugin registry names in a workflow-level `env:` read clean"
    if not ungated_job_violations(
            {"jobs": {"release-pr": {"steps": [{"run": "echo hi", "env": registry}]}}}, "fixture"):
        return "the plugin registry names in a step `env:` read clean"
    # V19 permits no job-level `env:`: the release job holds the publish credentials.
    if not any(": V19: job 'release' sets `env:`" in v for v in allowlist_job_violations(
            {"jobs": {"release": {"env": registry, "steps": echo}}}, "fixture", V19_ROW)):
        return "the plugin registry names in a job-level `env:` on release read clean"
    if not ungated_job_violations({"defaults": {"run": {"shell": "python {0}"}},
                                   "jobs": {"release-pr": {"steps": [{"run": "echo hi"}]}}}, "fixture"):
        return "a workflow-level `defaults:` read clean"
    if not ungated_job_violations({"env": {"BASH_ENV": "evil.sh"},
                                   "jobs": {"release-pr": {"steps": [{"run": "echo hi"}]}}}, "fixture"):
        return "a workflow-level `env:` read clean"
    # A reusable-workflow call has no steps: it must still red.
    if not ungated_job_violations({"jobs": {"release-pr": {"uses": "./.github/workflows/x.yml"}}}, "fixture"):
        return "a job-level `uses:` with no steps read clean"
    # T7-R6: a control character reaches V18 through a YAML double-quoted scalar, so prove the
    # refusal through yaml.safe_load, not only through a Python string.
    for esc in ("\\r", "\\x0b", "\\x0c", "\\x85", "\\u2028"):
        loaded = yaml.safe_load(
            'jobs:\n  release-pr:\n    steps:\n      - run: "echo ok' + esc + '# x; cargo build"\n')
        if not ungated_job_violations(loaded, "fixture"):
            return f"a YAML-loaded run: with {esc} before a hash read clean"
    # T7-R7: raw UTF-8 U+3000 in a literal block scalar needs no escape, so prove that path too.
    loaded = yaml.safe_load("jobs:\n  release-pr:\n    steps:\n      - run: |\n"
                            "          A=x\u3000echo cargo build\n")
    if "\u3000" not in loaded["jobs"]["release-pr"]["steps"][0]["run"]:
        return "the YAML literal block scalar lost its U+3000"
    if not ungated_job_violations(loaded, "fixture"):
        return "a YAML-loaded literal block with a raw U+3000 read clean"
    # T7-R5: V13's workflow-level silence for a different secret, pinned where a substring match
    # cannot hide it. The SMA-658 FIXTURES row for this shape now expects V18's refusal instead.
    other = {"env": {"T": "${{ secrets.PAIGASUS_BOT_APP_ID }}"}, "jobs": {}}
    if credential_scope_violations(other, "f") != []:
        return "V13 fired on a workflow-level env: that reads a secret other than DOCKERHUB_TOKEN"
    scoped = {"env": {"T": "${{ secrets.DOCKERHUB_TOKEN }}"}, "jobs": {}}
    if not credential_scope_violations(scoped, "f"):
        return "V13 stayed silent on a workflow-level env: that reads DOCKERHUB_TOKEN"
    # Scope: V18 applies to UNGATED_JOBS members only.
    if ungated_job_violations({"jobs": {"build": {"steps": [{"run": "cargo build"}]}}}, "fixture"):
        return "V18 fired on a job outside UNGATED_JOBS"
    # The real job is the clean control the spec names (§5.6). check 10 runs this from the root.
    real = Path(".github/workflows/release.yml")
    if not real.is_file():
        return f"{real} is not readable from {Path.cwd()}; run the self-test from the repository root"
    found = ungated_job_violations(load_workflow(real), real.name)
    if found:
        return f"the real release-pr job fails V18: {found}"
    return None


# SMA-735. The target shape of the release path, used by V19, V20 and the cross-row tests. It
# copies the real `release` job and the new `verify-crates` job (spec §5.1, §5.2, measured M1).
_SMA735_DOC_YAML = """
on:
  push:
    branches:
      - main
permissions:
  contents: read
jobs:
  plan:
    if: vars.PAIGASUS_RELEASE_ENABLED == 'true'
    runs-on: ubuntu-latest
    steps:
      - run: echo plan
  release-pr:
    if: github.event_name == 'push'
    runs-on: ubuntu-latest
    steps:
      - run: echo propose
  verify-crates:
    needs: [plan]
    if: needs.plan.outputs.nothing_to_release != 'true'
    runs-on: ubuntu-latest
    permissions:
      contents: read
    timeout-minutes: 30
    steps:
      - name: Checkout
        uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1
        with:
          persist-credentials: false
      - name: Verify every publish group
        run: bash ci/publish-metadata/run.sh --verify-publish-groups
  approve-release:
    needs: [verify-crates]
    runs-on: ubuntu-latest
    environment: release-approval
    steps:
      - run: echo approved
  release:
    needs: [verify-crates, approve-release]
    runs-on: ubuntu-latest
    environment: release-publish
    permissions:
      id-token: write
      contents: read
    steps:
      - name: Authenticate with crates.io
        id: cratesio
        uses: rust-lang/crates-io-auth-action@c6f97d42243bad5fab37ca0427f495c86d5b1a18
      - name: Mint the App installation token
        id: app_token
        uses: actions/create-github-app-token@bcd2ba49218906704ab6c1aa796996da409d3eb1
        with:
          client-id: ${{ secrets.PAIGASUS_BOT_APP_ID }}
          private-key: ${{ secrets.PAIGASUS_BOT_PRIVATE_KEY }}
          permission-contents: write
      - name: Checkout
        uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1
        with:
          fetch-depth: 0
          persist-credentials: false
      - name: Set up proto + Moon
        uses: moonrepo/setup-toolchain@261c62cb5b0f580c7be7c8cd0f023a2e96756095
        with:
          cache: false
      - name: Install pinned release-plz CLI
        run: proto install release-plz
      - name: Release
        id: rel
        working-directory: rs
        env:
          CARGO_REGISTRY_TOKEN: ${{ steps.cratesio.outputs.token }}
          GIT_TOKEN: ${{ steps.app_token.outputs.token }}
        run: |
          set -euo pipefail
          OUT="$(release-plz release --output json --no-verify)"
          echo "$OUT"
          echo "json=$OUT" >> "$GITHUB_OUTPUT"
"""


def _sma735_doc() -> dict:
    return yaml.safe_load(_SMA735_DOC_YAML)


def _sma735_step(job: dict, step_name: str) -> dict:
    hits = [s for s in job["steps"] if isinstance(s, dict) and s.get("name") == step_name]
    if len(hits) != 1:
        raise AssertionError(f"the SMA-735 fixture has {len(hits)} steps named {step_name!r}")
    return hits[0]


def _sma735_apply(doc: dict, job_id: str, op: str, arg: object) -> dict:
    """Apply one SMA-735 test change to `doc` and return it. `job_id` names the job the change
    is about (for `add-job`, the new job's id)."""
    jobs = doc["jobs"]
    if op == "none":
        pass
    elif op == "doc-key":
        key, value = arg
        doc[key] = value
    elif op == "add-job":
        jobs[job_id] = arg
    elif op in ("drop", "rename"):
        job = jobs.pop(job_id)
        if op == "rename":
            jobs[arg] = job
        for other in jobs.values():
            if isinstance(other.get("needs"), list):
                other["needs"] = [arg if (op == "rename" and n == job_id) else n
                                  for n in other["needs"] if op == "rename" or n != job_id]
    elif op == "job-key":
        key, value = arg
        if value is None:
            jobs[job_id].pop(key, None)
        else:
            jobs[job_id][key] = value
    elif op == "step":
        jobs[job_id]["steps"].append(arg)
    elif op == "steps":
        jobs[job_id]["steps"] = arg
    elif op == "run":
        step_name, text = arg
        _sma735_step(jobs[job_id], step_name)["run"] = text
    elif op == "step-key":
        step_name, key, value = arg
        step = _sma735_step(jobs[job_id], step_name)
        if value is None:
            step.pop(key, None)
        else:
            step[key] = value
    else:
        raise AssertionError(f"unknown SMA-735 test op {op!r}")
    return doc


def _sma735_cases_bite(cases: tuple, count: int, fn, rule: str) -> str | None:
    """Every row of `cases` reds `fn` or reads clean as its last field says, and every message
    names `rule`. Deleting a row must red: the strict count is the only pin on each shape."""
    if len(cases) != count:
        return f"the {rule} case table holds {len(cases)} rows, expected {count}"
    for label, job_id, op, arg, want_red in cases:
        found = fn(_sma735_apply(_sma735_doc(), job_id, op, arg), RELEASE_WORKFLOW_NAME)
        if bool(found) != want_red:
            return f"{label}: expected {'a ' + rule + ' violation' if want_red else 'clean'}, got {found or '(clean)'}"
        if not all(f": {rule}: " in v for v in found):
            return f"{label}: a violation does not name {rule}: {found}"
    return None


_V20_STEP = "Verify every publish group"
_SMA735_V20_CASES: tuple[tuple[str, str, str, object, bool], ...] = (
    ("the job is missing", "verify-crates", "drop", None, True),
    ("the path to approve-release is removed", "approve-release", "job-key", ("needs", ["plan"]), True),
    ("no permissions key", "verify-crates", "job-key", ("permissions", None), True),
    ("permissions id-token write in place of contents read", "verify-crates", "job-key", ("permissions", {"id-token": "write"}), True),
    ("permissions contents write", "verify-crates", "job-key", ("permissions", {"contents": "write"}), True),
    ("permissions contents read plus id-token write", "verify-crates", "job-key", ("permissions", {"contents": "read", "id-token": "write"}), True),
    ("permissions contents read plus actions read", "verify-crates", "job-key", ("permissions", {"contents": "read", "actions": "read"}), True),
    ("an empty permissions mapping", "verify-crates", "job-key", ("permissions", {}), True),
    ("permissions read-all", "verify-crates", "job-key", ("permissions", "read-all"), True),
    ("permissions write-all", "verify-crates", "job-key", ("permissions", "write-all"), True),
    ("permissions as a string, not a mapping", "verify-crates", "job-key", ("permissions", "contents: read"), True),
    ("environment release-publish", "verify-crates", "job-key", ("environment", "release-publish"), True),
    ("an App mint with no permission input", "verify-crates", "step",
     {"uses": "actions/create-github-app-token@bcd2ba49218906704ab6c1aa796996da409d3eb1",
      "with": {"client-id": "${{ secrets.PAIGASUS_BOT_APP_ID }}",
               "private-key": "${{ secrets.PAIGASUS_BOT_PRIVATE_KEY }}"}}, True),
    ("a step env that names secrets.X", "verify-crates", "step-key", (_V20_STEP, "env", {"T": "${{ secrets.X }}"}), True),
    ("a github.token reference", "verify-crates", "step-key", (_V20_STEP, "env", {"T": "${{ github.token }}"}), True),
    ("toJSON(github) in a step name", "verify-crates", "step-key", ("Checkout", "name", "${{ toJSON(github) }}"), True),
    ("github.token in a bare job if", "verify-crates", "job-key", ("if", "github.token != ''"), True),
    ("a checkout without with", "verify-crates", "step-key", ("Checkout", "with", None), True),
    ("a checkout with persist-credentials true", "verify-crates", "step-key", ("Checkout", "with", {"persist-credentials": True}), True),
    ("a checkout of another ref", "verify-crates", "step-key", ("Checkout", "with", {"persist-credentials": False, "ref": "other"}), True),
    ("the verify step with &", "verify-crates", "run", (_V20_STEP, "bash ci/publish-metadata/run.sh --verify-publish-groups &"), True),
    ("the verify step with a second command", "verify-crates", "run", (_V20_STEP, "bash ci/publish-metadata/run.sh --verify-publish-groups; echo done"), True),
    ("the verify step with a second line", "verify-crates", "run", (_V20_STEP, "bash ci/publish-metadata/run.sh --verify-publish-groups\necho done"), True),
    ("the verify command twice", "verify-crates", "run", (_V20_STEP, "bash ci/publish-metadata/run.sh --verify-publish-groups; bash ci/publish-metadata/run.sh --verify-publish-groups"), True),
    ("the verify step with an extra argument", "verify-crates", "run", (_V20_STEP, "bash ci/publish-metadata/run.sh --verify-publish-groups --negative-control"), True),
    ("the negative control before the mode", "verify-crates", "run", (_V20_STEP, "bash ci/publish-metadata/run.sh --negative-control --verify-publish-groups"), True),
    ("a quoted script path", "verify-crates", "run", (_V20_STEP, 'bash "ci/publish-metadata/run.sh" --verify-publish-groups'), True),
    ("sh in place of bash", "verify-crates", "run", (_V20_STEP, "sh ci/publish-metadata/run.sh --verify-publish-groups"), True),
    ("the verify step replaced by echo", "verify-crates", "run", (_V20_STEP, "echo skipped"), True),
    ("a step if false", "verify-crates", "step-key", (_V20_STEP, "if", False), True),
    ("a step shell", "verify-crates", "step-key", (_V20_STEP, "shell", "bash"), True),
    ("a step env BASH_ENV", "verify-crates", "step-key", (_V20_STEP, "env", {"BASH_ENV": "evil.sh"}), True),
    ("a step working-directory", "verify-crates", "step-key", (_V20_STEP, "working-directory", "rs"), True),
    ("a step continue-on-error", "verify-crates", "step-key", (_V20_STEP, "continue-on-error", True), True),
    ("the verify step is removed", "verify-crates", "steps",
     [{"name": "Checkout", "uses": "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
       "with": {"persist-credentials": False}}], True),
    ("a cargo build step", "verify-crates", "step", {"run": "cargo build"}, True),
    ("a setup-toolchain step", "verify-crates", "step",
     {"uses": "moonrepo/setup-toolchain@261c62cb5b0f580c7be7c8cd0f023a2e96756095", "with": {"cache": False}}, True),
    ("a moon setup step", "verify-crates", "step", {"run": "moon setup"}, True),
    ("a job container", "verify-crates", "job-key", ("container", "ubuntu:24.04"), True),
    ("a job env", "verify-crates", "job-key", ("env", {"BASH_ENV": "evil.sh"}), True),
    ("a workflow env", "verify-crates", "doc-key", ("env", {"BASH_ENV": "evil.sh"}), True),
    ("the target shape", "verify-crates", "none", None, False),
    ("the verify step with extra blanks", "verify-crates", "run", (_V20_STEP, "  bash ci/publish-metadata/run.sh   --verify-publish-groups  "), False),
)
_SMA735_V20_CASE_COUNT = 43


def _sma735_v20_bites() -> str | None:
    if VERIFY_JOB != "verify-crates" or V20_ROW.jobs != (VERIFY_JOB,):
        return f"V20 checks {V20_ROW.jobs!r} (VERIFY_JOB {VERIFY_JOB!r}), expected exactly ('verify-crates',)"
    table = _sma735_cases_bite(_SMA735_V20_CASES, _SMA735_V20_CASE_COUNT, verify_job_violations, "V20")
    if table is not None:
        return table
    # Transitivity: approve-release reaches verify-crates through a middle job.
    doc = _sma735_doc()
    doc["jobs"]["mid"] = {"needs": ["verify-crates"], "runs-on": "ubuntu-latest", "steps": [{"run": "echo mid"}]}
    doc["jobs"]["approve-release"]["needs"] = ["mid"]
    found = verify_job_violations(doc, RELEASE_WORKFLOW_NAME)
    if found:
        return f"V20 red on a transitive path approve-release -> mid -> verify-crates: {found}"
    return None


_V19_STEP = "Release"
_SMA735_V19_CASES: tuple[tuple[str, str, str, object, bool], ...] = (
    ("no --no-verify", "release", "run", (_V19_STEP, 'set -euo pipefail\nOUT="$(release-plz release --output json)"\necho "$OUT"'), True),
    ("--no-verify=false", "release", "run", (_V19_STEP, 'OUT="$(release-plz release --output json --no-verify=false)"'), True),
    ("--no-verify=true", "release", "run", (_V19_STEP, 'OUT="$(release-plz release --output json --no-verify=true)"'), True),
    ("--no-verify then --no-verify=false", "release", "run", (_V19_STEP, "release-plz release --no-verify --no-verify=false"), True),
    ("--no-verify only in a comment", "release", "run", (_V19_STEP, "# release-plz release --no-verify\nrelease-plz release --output json"), True),
    ("--no-verify inside a single-quoted string", "release", "run", (_V19_STEP, "release-plz release --output 'json --no-verify x'"), True),
    ("--no-verify inside a double-quoted string", "release", "run", (_V19_STEP, 'release-plz release --output "json --no-verify x"'), True),
    ("--no-verify after --", "release", "run", (_V19_STEP, "release-plz release --output json -- --no-verify"), True),
    ("a variable after --no-verify", "release", "run", (_V19_STEP, "release-plz release --no-verify $EXTRA"), True),
    ("a second release-plz release without the flag", "release", "run", (_V19_STEP, "release-plz release --no-verify\nrelease-plz release"), True),
    ("cargo publish", "release", "step", {"run": "cargo publish"}, True),
    ("cargo build", "release", "step", {"run": "cargo build"}, True),
    ("cargo package", "release", "step", {"run": "cargo package"}, True),
    ("moon setup", "release", "step", {"run": "moon setup"}, True),
    ("pnpm install", "release", "step", {"run": "pnpm --dir ts install --frozen-lockfile"}, True),
    ("release-plz release --no-verify && cargo build", "release", "run", (_V19_STEP, "release-plz release --no-verify && cargo build"), True),
    ("release-plz release --no-verify &", "release", "run", (_V19_STEP, "release-plz release --no-verify &"), True),
    ("release-plz release-pr in the release job", "release", "run", (_V19_STEP, "release-plz release-pr --output json"), True),
    ("release-plz update", "release", "run", (_V19_STEP, "release-plz update"), True),
    ("an if keyword", "release", "run", (_V19_STEP, "if true; then release-plz release --no-verify; fi"), True),
    ("set -a", "release", "run", (_V19_STEP, "set -a\nrelease-plz release --no-verify"), True),
    ("uses setup-node", "release", "step", {"uses": "actions/setup-node@v4"}, True),
    ("uses a local action", "release", "step", {"uses": "./local-action"}, True),
    ("an env name outside the set", "release", "step-key", (_V19_STEP, "env", {"CARGO_REGISTRY_TOKEN": "x", "RUSTC_WRAPPER": "./x"}), True),
    ("a working-directory outside the set", "release", "step-key", (_V19_STEP, "working-directory", "ts"), True),
    ("a step if", "release", "step-key", (_V19_STEP, "if", "always()"), True),
    ("a step continue-on-error", "release", "step-key", (_V19_STEP, "continue-on-error", True), True),
    ("a step shell", "release", "step-key", (_V19_STEP, "shell", "bash"), True),
    ("a with key on crates-io-auth-action", "release", "step-key", ("Authenticate with crates.io", "with", {"audience": "x"}), True),
    ("a checkout without persist-credentials false", "release", "step-key", ("Checkout", "with", {"fetch-depth": 0}), True),
    ("a job container", "release", "job-key", ("container", "ubuntu:24.04"), True),
    ("a job env", "release", "job-key", ("env", {"RUSTC_WRAPPER": "./x"}), True),
    ("a workflow defaults", "release", "doc-key", ("defaults", {"run": {"shell": "python {0}"}}), True),
    ("the job renamed", "release", "rename", "publish-crates", True),
    ("a second job with crates-io-auth-action", "extra", "add-job",
     {"runs-on": "ubuntu-latest", "steps": [{"uses": "rust-lang/crates-io-auth-action@c6f97d42243bad5fab37ca0427f495c86d5b1a18"}]}, True),
    ("a second job with an upper-case crates-io-auth-action path", "extra", "add-job",
     {"runs-on": "ubuntu-latest", "steps": [{"uses": "Rust-Lang/crates-io-auth-action@c6f97d42243bad5fab37ca0427f495c86d5b1a18"}]}, True),
    ("a second job that runs release-plz release", "extra", "add-job",
     {"runs-on": "ubuntu-latest", "steps": [{"run": "release-plz release --no-verify"}]}, True),
    ("an echo to $GITHUB_ENV", "release", "step", {"run": 'echo "BASH_ENV=$GITHUB_WORKSPACE/x.sh" >> "$GITHUB_ENV"'}, True),
    ("an echo to $GITHUB_PATH", "release", "step", {"run": 'echo "$GITHUB_WORKSPACE/bin" >> "$GITHUB_PATH"'}, True),
    ("an echo to a cargo config file", "release", "step", {"run": "echo x > rs/.cargo/config.toml"}, True),
    ("a second redirection before $GITHUB_OUTPUT", "release", "run", (_V19_STEP, 'OUT="$(release-plz release --output json --no-verify)"\necho "json=$OUT" > x >> "$GITHUB_OUTPUT"'), True),
    ("a second job with a release-plz/ action", "extra", "add-job", {"runs-on": "ubuntu-latest", "steps": [{"uses": "release-plz/action@v0.5", "with": {"command": "release"}}]}, True),
    ("a second job with release-plz -v release", "extra", "add-job", {"runs-on": "ubuntu-latest", "steps": [{"run": "release-plz -v release"}]}, True),
    ("a second job with a quoted release", "extra", "add-job", {"runs-on": "ubuntu-latest", "steps": [{"run": "release-plz 'release'"}]}, True),
    ("proto install release-plz with a version and --pin", "release", "step", {"run": "proto install release-plz 0.0.1 --pin"}, True),
    ("GITHUB_OUTPUT set to $GITHUB_ENV", "release", "run", (_V19_STEP, 'GITHUB_OUTPUT=$GITHUB_ENV\necho "BASH_ENV=/tmp/x" >> "$GITHUB_OUTPUT"'), True),
    ("GITHUB_OUTPUT set to $GITHUB_PATH on one line", "release", "run", (_V19_STEP, 'GITHUB_OUTPUT=$GITHUB_PATH; echo "/tmp/evil" >> "$GITHUB_OUTPUT"'), True),
    ("GITHUB_OUTPUT set to a cargo config file", "release", "run", (_V19_STEP, 'GITHUB_OUTPUT=.cargo/config.toml\necho "[x]" >> "$GITHUB_OUTPUT"'), True),
    ("GITHUB_OUTPUT set in the wrap form", "release", "run", (_V19_STEP, 'GITHUB_OUTPUT="$(echo .cargo/config.toml)"\necho "[x]" >> "$GITHUB_OUTPUT"'), True),
    ("a second job with the old MarcoIeni action", "extra", "add-job", {"runs-on": "ubuntu-latest", "steps": [{"uses": "MarcoIeni/release-plz-action@v0.5", "with": {"command": "release"}}]}, True),
    ("an echo of a commit message expression", "release", "step", {"run": 'echo "${{ github.event.head_commit.message }}"'}, True),
    ("the release-pr echo text in another job", "extra", "add-job", {"runs-on": "ubuntu-latest", "steps": [{"run": 'echo "release-plz: no release PR needed"'}]}, False),
    ("the target shape", "release", "none", None, False),
    ("the flags in another order", "release", "run",
     (_V19_STEP, 'set -euo pipefail\nOUT="$(release-plz release --no-verify --output json)"\necho "$OUT"\necho "json=$OUT" >> "$GITHUB_OUTPUT"'), False),
    ("release-plz release-pr in the release-pr job", "release-pr", "step", {"run": "release-plz release-pr --output json"}, False),
)
_SMA735_V19_CASE_COUNT = 55


def _sma735_v19_bites() -> str | None:
    # RELEASE_JOBS is pinned by strict equality, the same style as _ungated_jobs_pinned: adding
    # a job id would switch the V19 allowlist on for it, removing one switches V19 off.
    if {"release"} != RELEASE_JOBS or V19_ROW.jobs != ("release",):
        return f"RELEASE_JOBS is {sorted(RELEASE_JOBS)!r} (V19 checks {V19_ROW.jobs!r}), expected exactly ['release']"
    table = _sma735_cases_bite(_SMA735_V19_CASES, _SMA735_V19_CASE_COUNT, release_job_violations, "V19")
    if table is not None:
        return table
    # The liveness function itself: two shapes that the table rows do not reach.
    for text in ("release-plz \\\nrelease", "~/.proto/bin/release-plz release"):
        if not _runs_release_plz_release(text):
            return f"V19 liveness missed {text!r}"
    return None


def _sma735_cross_row_and_scope() -> str | None:
    """Each row is silent outside its own jobs (spec §5.6 cross-row cases), and V19 and V20 are
    silent outside the release workflow (D7)."""
    checks = {"V18": ungated_job_violations, "V19": release_job_violations, "V20": verify_job_violations}
    owner = {"release-pr": "V18", "release": "V19", "verify-crates": "V20"}
    for job_id, rule in owner.items():
        doc = _sma735_apply(_sma735_doc(), job_id, "step", {"run": "cargo build"})
        for other, fn in checks.items():
            found = fn(doc, RELEASE_WORKFLOW_NAME)
            if other == rule and not found:
                return f"{rule} stayed silent on `cargo build` in '{job_id}'"
            if other != rule and found:
                return f"{other} fired on '{job_id}', which only {rule} owns: {found}"
    for rule, fn in (("V18", ungated_job_violations), ("V19", release_job_violations), ("V20", verify_job_violations)):
        if fn(_sma735_doc(), RELEASE_WORKFLOW_NAME):
            return f"{rule} fired on the clean target shape"
    broken = _sma735_apply(_sma735_apply(_sma735_doc(), "release", "drop", None), "verify-crates", "drop", None)
    for rule, fn in (("V19", release_job_violations), ("V20", verify_job_violations)):
        if fn(broken, "fixture"):
            return f"{rule} fired on a file that is not {RELEASE_WORKFLOW_NAME}"
        if not fn(broken, RELEASE_WORKFLOW_NAME):
            return f"{rule} stayed silent on {RELEASE_WORKFLOW_NAME} with its job dropped"
    return None


def _sma735_real_workflow() -> str | None:
    """The real release.yml is the clean control for V19 and V20 (spec §5.6), and check_main is
    their production call site: a fixture table proves the verdict functions, not that
    check_main calls them. Run from the repository root, like check 10."""
    real = Path(".github/workflows/release.yml")
    if not real.is_file():
        return f"{real} is not readable from {Path.cwd()}; run the self-test from the repository root"
    for rule, fn in (("V19", release_job_violations), ("V20", verify_job_violations)):
        found = fn(load_workflow(real), real.name)
        if found:
            return f"the real release.yml fails {rule}: {found}"
    bad = [v for v in check_main(load_workflow(real), real.name) if ": V19: " in v or ": V20: " in v]
    if bad:
        return f"check_main reports V19 or V20 on the real release.yml: {bad}"
    doc = load_workflow(real)
    rel = [s for s in doc["jobs"]["release"]["steps"] if isinstance(s, dict) and s.get("name") == "Release"]
    if len(rel) != 1 or " --no-verify" not in str(rel[0].get("run")):
        return "the real release job has no single `Release` step that runs --no-verify"
    rel[0]["run"] = str(rel[0]["run"]).replace(" --no-verify", "")
    if not any(": V19: " in v for v in check_main(doc, real.name)):
        return "check_main did not report V19 when the real Release step lost --no-verify"
    doc = load_workflow(real)
    doc["jobs"][APPROVAL_JOB]["needs"] = [n for n in needs_of(doc["jobs"][APPROVAL_JOB]) if n != VERIFY_JOB]
    if not any(": V20: " in v for v in check_main(doc, real.name)):
        return "check_main did not report V20 when approve-release lost verify-crates"
    return None


def self_test() -> int:
    rc = 0
    for name, kind, text, want in FIXTURES:
        docs = [d for d in yaml.safe_load_all(text) if d is not None]
        doc = docs[0]
        if not isinstance(doc.get("jobs"), dict):
            print(f"FIXTURE BROKEN '{name}': no jobs mapping", file=sys.stderr)
            rc = 1
            continue
        found = (check_main if kind == "main" else check_called)(doc, "fixture")
        blob = " | ".join(found)
        if want is None and found:
            print(f"FAIL '{name}': expected clean, got: {blob}", file=sys.stderr)
            rc = 1
        elif want is not None and want not in blob:
            print(f"FAIL '{name}': expected a violation containing {want!r}, got: "
                  f"{blob or '(clean)'}", file=sys.stderr)
            rc = 1

    # Regression tests that cannot be expressed as a (name, kind, yaml, want) row: they drive
    # main() end to end (Critical 2), touch the filesystem (Important 5), or must observe an
    # infra() SystemExit rather than a returned violation list (Minor 9).
    for check_name, fn in (
        ("critical-2 uses: ./ prefix resolution", _critical2_end_to_end),
        ("v8d callee boundary, both directions", _v8d_pre_approval_callee_publish),
        ("v8d C1 sneak shape (job off the gate's own needs: path)", _v8d_sneak_shape),
        ("v8d I1 unverifiable remote uses:", _v8d_unverifiable_remote_uses),
        ("v8d I1 unverifiable nested local callee", _v8d_unverifiable_nested_local_callee),
        ("v8d M2 no duplicate line for a shared callee", _v8d_dedup_shared_callee),
        ("v8d N6 no duplicate line for a shared nested target", _v8d_dedup_shared_nested_target),
        ("v8d N4 approval gate self-case", _v8d_approval_gate_self_case),
        ("v8d N5 missing local callee (direct call)", _v8d_missing_local_callee_direct),
        ("v8 fix4 dry-run anchor and space-form boundary cases",
         _v8_fix4_dry_run_boundary_cases),
        ("minor-9 empty jobs: {} floor", _minor9_empty_jobs_floor),
        ("v10 minor-6 scalar env: fails closed", _v10_minor6_scalar_env_fails_closed),
        ("v10 rule 1 strict equality (the missing-name half)", _v10_rule1_strict_equality),
        ("v11 id-token: write on both OIDC publish jobs", _v11_id_token_write_required),
        ("v12 npm OIDC floor pinned in both workflows", _v12_npm_floor_pinned),
        ("sma-688 approval_for_job and the derived tables cover the console keys",
         _sma688_console_approvals),
        ("sma-688 V16 registry agreement", _v16_registry_agreement),
        ("sma-688 the main() V16a-c call site is pinned", _main_v16_call_site),
        ("sma-658 every new publish marker has a reding fixture", _sma658_new_publish_markers_bite),
        ("sma-658 fix round 1, I3: V13's cross-workflow sweep", _v13_cross_workflow_sweep),
        ("f7 non-list steps: fails closed", _non_list_steps_fails_closed),
        ("pr2 review i4: UNGATED_JOBS is pinned by strict equality", _ungated_jobs_pinned),
        ("sma-684 V18 allowlist: every rejected shape reds, every control is clean",
         _sma684_v18_allowlist_bites),
        ("sma-735 V20 verify-crates: every rejected shape reds, the target shape is clean",
         _sma735_v20_bites),
        ("sma-735 V19 release: every rejected shape reds, the target shape is clean",
         _sma735_v19_bites),
        ("sma-735 cross-row and scope: each row is silent outside its own jobs and files",
         _sma735_cross_row_and_scope),
        ("sma-735 V19 and V20 run on the real release.yml through check_main",
         _sma735_real_workflow),
    ):
        err = fn()
        if err:
            print(f"FAIL '{check_name}': {err}", file=sys.stderr)
            rc = 1

    for err in _important5_regressions():
        print(f"FAIL 'important-5 fail-closed unreadable file': {err}", file=sys.stderr)
        rc = 1

    return rc


def main(argv: list[str]) -> int:
    if argv == ["--fixture-count"]:
        print(len(FIXTURES))
        return 0
    if argv == ["--self-test"]:
        return self_test()
    if not argv:
        infra("usage: release_guard.py <workflow.yml> [...] | --self-test | --fixture-count")

    violations: list[str] = []
    main_path = Path(argv[0])
    main_doc = load_workflow(main_path)
    violations += check_main(main_doc, main_path.name)

    # V16a-c (SMA-688): the chain registry agreement. Scoped to the release workflow by name,
    # like V11. The registry path is relative to the repository root, which is where check 10
    # runs this guard.
    if main_path.name == RELEASE_WORKFLOW_NAME:
        violations += registry_violations(main_doc, main_path.name,
                                          load_chain_registry(CHAIN_REGISTRY_PATH))

    # Follow local reusable-workflow calls out of the MAIN workflow only (one level; a called
    # workflow cannot itself call another local one in this repo, and V6 keeps the callees honest).
    for job in main_doc["jobs"].values():
        uses = str(job.get("uses") or "") if isinstance(job, dict) else ""
        if uses.startswith("./"):
            # Fix round 1, Critical 2: `str.lstrip` strips a CHARACTER SET, not a prefix.
            # "./.github/workflows/wheels.yml".lstrip("./") == "github/workflows/wheels.yml" —
            # it keeps eating '.' and '/' past the intended two-character prefix, so V6 could
            # never run against any callee path with a leading dot in its own directory name.
            # `removeprefix` strips exactly the literal "./" and nothing more.
            p = Path(uses.removeprefix("./"))
            violations += check_called(load_workflow(p), p.name)

    # V8d: every job carrying a `uses:` — not only ones already known to sit on the approval
    # gate's own needs: path — must be checked against the SAME boundary a direct publisher is
    # (fix round 1, Critical 1). Fail-closed on anything it cannot resolve (Important 1).
    violations += callee_boundary_violations(main_doc["jobs"], main_path.name)

    # V13 runs over EVERY workflow file, not only the release path: any workflow with a `main`
    # trigger could name the release-images environment and read the same secret. C6 (SMA-658):
    # glob both suffixes GitHub Actions accepts, so a future `.yaml` workflow is not invisible to
    # this sweep. M6 (fix round 1): `load_workflow` is FAIL-CLOSED (infra, exit 2) on anything it
    # cannot parse as one YAML mapping with a `jobs:` mapping — deliberately, since this sweep now
    # reads every `.github/workflows/*.y*ml` file on disk, so a malformed or non-workflow file
    # dropped in that directory aborts the whole run rather than being silently skipped.
    workflow_paths = sorted(Path(".github/workflows").glob("*.yml")) \
        + sorted(Path(".github/workflows").glob("*.yaml"))
    for path in workflow_paths:
        if path.resolve() == main_path.resolve():
            continue
        violations += credential_scope_violations(load_workflow(path), path.name)

    for v in violations:
        print(v)
    return 1 if violations else 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
