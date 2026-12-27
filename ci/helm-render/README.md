<!-- SPDX-License-Identifier: Apache-2.0 -->

# `repo:helm-render`

The static gate over `charts/paigasus` (SMA-513 PR 2b). It renders the chart with the pinned
`helm` and asserts properties that `helm lint` and the golden files cannot see. It also runs
every script under `charts/paigasus/tests/`, which nothing else runs in CI.

Spec: `docs/superpowers/specs/2026-09-22-sma-513-pr2b-helm-render-gate-design.md`, which
replaces § 8 of `docs/superpowers/specs/2026-09-19-sma-513-multi-zone-ingress-helm-design.md`.

## Modes

| Command | Does |
| -- | -- |
| `bash ci/helm-render/run.sh` | Checks 1–4 and 7 (`helm_render.py --chart charts/paigasus`), then every `charts/paigasus/tests/*.sh` (checks 5 and 6) |
| `bash ci/helm-render/run.sh --self-test` | `helm_render.py --self-test` (in-process rows over inline YAML and proto text), then the wrapper's rc rows |
| `bash ci/helm-render/run.sh --negative-control` | Each fixture under `fixtures/` must make the module exit 3 with its own named row failed |

`moon run repo:helm-render` runs all three, the two controls first, under `set -euo pipefail`.

## Checks

Every render is `helm template paigasus <chart> --kube-version 1.31.0` with the stub values in
`helm_render.py`'s `STUB_VALUES`. The valid subsets are `iam` and `iam+gateway`. Row 7 is the one
exception: it renders against the kind job's own values files, not `STUB_VALUES`.

| Row | Check | It fails when |
| -- | -- | -- |
| `1a` | The slug mirror | `paigasus.serviceSlugs` in `_helpers.tpl` is not EQUAL to the slug set derived from `enum Capability` in `service_info.proto`, or a TypeScript derivation line changed |
| `1.1 <subset>` | Coupling (AC 2) | The Ingress zone ids, the `PAIGASUS_ZONES` keys or the `PAIGASUS_SERVICES` keys are not each EQUAL to the enabled set |
| `1.2 <subset>` | Routing | An Ingress path routes to a Service whose Deployment serves another `PAIGASUS_ZONE` |
| `1.3 <subset>` | Membership | An enabled zone id is not in the proto-derived slug set |
| `2` | No trace of a disabled zone | Any string key or value of the iam-only render, or its raw text, contains `gateway`, the sentinel host or a value set under `zones.gateway` (case-insensitive) |
| `3a`, `3a-prime`, `3b`, `3c` | Independent rollout (AC 5) | `spec.template` of a Deployment differs, stays equal or survives against the table in spec § 5 check 3. Row `3b` renders both sides of the `appVersion` bump with every `image.tag` cleared (SMA-688): the "bump `appVersion` to roll every pod" contract holds only when the tags are empty |
| `4 iam-http <subset>` | Ports agree | The IAM `http` containerPort, `IAM_HTTP_ADDR`, the Service's `http` port and target, and `PAIGASUS_SERVICES.iam` disagree |
| `4 iam-grpc <subset>` | Ports and scheme agree | The IAM `grpc` containerPort, `IAM_GRPC_ADDR`, the Service's `grpc` port and target, and `PAIGASUS_IAM_GRPC_URL` disagree; or the scheme of `PAIGASUS_IAM_GRPC_URL` is not `https` while the IAM container has `IAM_GRPC_TLS__CERT_PATH`, or is not `http` while it does not (SMA-972). The stub renders use plain text, so the self-test covers the `https` side |
| `4 console-port <subset>` | Ports agree | A console's containerPort, `PORT` and its Service's resolved target port disagree |
| `4 security-context <subset>` | Security context | A pod lacks `runAsUser: 65532`, `runAsGroup: 65532`, `runAsNonRoot: true`; a container lacks `allowPrivilegeEscalation: false` or sets an identity key to another value; either level carries `readOnlyRootFilesystem` |
| `7 kind-values` | The kind job's values render (SMA-513 PR 3) | `helm template` with `ci/kind/values/a.yaml`, with `a.yaml` plus `b.yaml`, or with `a.yaml` plus `b.yaml` plus `c.yaml` (SMA-972), exits non-zero. A missing values file is rc 2. A render that runs longer than `HELM_TIMEOUT_S` is rc 2, not a failed row (SMA-679) |
| `8a default-image-tags` | The default tags track the image versions (SMA-688) | For a chain of `ci/images/chains.toml`, `values.yaml` does not hold exactly one `image` block with its `ghcr` repository, or that block's `tag` is empty or differs from the version in the chain's version file, or that version is `0.0.0`; or an `image` block names a repository that no chain names |
| `8b default-image-render` | The rendered images use those tags (SMA-688) | `STUB_VALUES` sets an `image` key, or the `iam+gateway` render does not hold exactly three images, each equal to `<repository>:<tag>` of its `values.yaml` block |
| `8c chart-app-version` | The empty-tag fallback names a released image (SMA-696) | `Chart.yaml` `appVersion` is not a non-empty string; or a chain of `ci/images/chains.toml` that is not in `UNRELEASED_CHAINS` has no git tag `paigasus-<key>-v<appVersion>`; or an `UNRELEASED_CHAINS` key has a release tag or is no chain; or a Deployment image in the render with every `image.tag` cleared does not carry the tag `appVersion`; or a console chain or a chain with `values_path` has no image in that render (`FALLBACK_8C_ARGS` enables the agent host, SMA-911, and the agents zone, SMA-799, for it) |
| `6 <script>` | Every chart script | A `charts/paigasus/tests/*.sh` exits non-zero. `render.sh` is check 5 (lint and golden files) |

**Row 8a and `values_path`.** A chain entry in `ci/images/chains.toml` may carry `values_path`, a
dotted path of map keys (a non-empty string). Row 8a then reads that chain's image block at
`<values_path>.image`, for example `agentHost.image`. Without `values_path` the block sits at
`zones.<zone>.<role>.image`, as before. Every other rule of the row stays the same: exactly one block
with the chain's `ghcr` repository, the block at its own position, and a tag equal to the version.
An empty or non-string `values_path` is rc 2.

**Why equality for the slug mirror (spec A2).** The safety property is "chart ⊆ proto".
Equality is stronger on purpose: the contracts PR that registers the first capability of a new
service must also edit `charts/`. That is the only moment anyone thinks about a new zone.

**The `readOnlyRootFilesystem` pin.** `docs/ops/RUNBOOK-containers.md` § 7 says that posture is
untested for every image in this repo. A hardening PR must change this row and that runbook
section together.

## Exit codes

| Code | Meaning |
| -- | -- |
| 0 | pass |
| 1 | an assertion failed (the module's 3, or a chart script's 1) |
| 2 | infrastructure error (a failed render, an unparseable source, a missing tool, a chart script's 127 or 141, fewer than seven chart scripts; a `helm` call inside `helm_render.py` that runs longer than `HELM_TIMEOUT_S` (30 s) or cannot start (`OSError`); the `git for-each-ref` tag listing when it runs longer than `GIT_TIMEOUT_S` (30 s)) |

`helm_render.py` exits 3, not 1, for an assertion, because a Python traceback exits 1. Do not
"normalize" it. Every row runs after a failure; the gate's rc is the worst one seen.

## The negative control

Each fixture holds only the files it changes. `run.sh` builds the fixture chart as
`cp -R charts/paigasus <tmp>/paigasus`, then `cp -R <fixture>/. <tmp>/paigasus/`. Per fixture,
the module must exit 3 with the named row failed. Other rows may also fail. Measured one fixture
at a time on 2026-09-22; `app-version-unreleased` on 2026-09-26:

| Fixture | Mutation | Named row | Must stay green | Rows that failed |
| -- | -- | -- | -- | -- |
| `literal-ingress` | both Ingress rules written literally | `1.1 iam` | — | `1.1 iam`, `1.2 iam`, `2` |
| `zones-omits-enabled` | `PAIGASUS_ZONES` skips an enabled `gateway` | `1.1 iam+gateway` | — | `1.1 iam+gateway` |
| `leaked-value` | a `console-env` entry carries `zones.gateway.backend.url` | `2` | `1.1 …` | `2` |
| `template-only-diff` | every console reads `zones.iam`'s image tag | `3a`, `3a-prime` | — | `3a`, `3a-prime` |
| `slug-mirror` | `paigasus.serviceSlugs` lists `billing` too | `1a` | — | `1a` |
| `security-context` | the console pod drops `runAsNonRoot` | `4 security-context iam`, `4 security-context iam+gateway` | — | the two named rows |
| `app-version-unreleased` | `appVersion` is `0.1.0-helm-render-unreleased`, which the pipeline never tags | `8c chart-app-version` | — | `8c chart-app-version` |

`literal-ingress` also fails `1.2 iam` and `2` by construction: a literal `/gateway` rule both
names the disabled zone and routes to a Service that does not exist.

Verdicts: the expected result is `OK`; rc 0, or rc 3 without a named row, is
`negative-control FAILED`; any other rc is `negative-control INCONCLUSIVE: infrastructure error
(rc=N)`. Any FAILED gives 1, else any INCONCLUSIVE gives 2, else 0. Measured: deleting check 2's
body makes `leaked-value` report FAILED (rc 1); a table row with no fixture directory reports
INCONCLUSIVE (rc 2).

**Refreshing a stale fixture.** A fixture is a whole-file copy of one live template. A template
refactor can make it stale, and the control then reports FAILED or INCONCLUSIVE. Rebuild it from
the live file: copy the file, then re-apply the one mutation in the table above.

## Delete-the-feature record (spec § 8)

For the rows no fixture covers, each assertion body was removed in turn and the module
self-test went red (rc 3): check 1.2 routing (2 rows red), check 3 case b (1), check 3 case c
(3), `4 iam-http` (3), `4 iam-grpc` (2), `4 console-port` (3). The wrapper's rc maps were broken
in turn (3 to 3, any to 1, any to 0) and `--self-test` exited 1 each time. Deleting any one of
the 36 `HELM_RENDER_SH_CALL_SITES` lines from `run.sh` makes `ci_targets.py` report it.

Row 7 (SMA-513 PR 3), both measured on 2026-09-23: deleting `rows.append(check7(chart))` from
`run_checks` and running `helm_render.py --chart charts/paigasus` directly (the module, as
`run.sh` calls it, not the full wrapper) exits `rc=2` and prints exactly `INFRA  helm-render:
helm-render row inventory does not match EXPECTED_ROW_LABELS: missing ['7 kind-values']`. A
straight delete of the `problems.append(...)` line inside `check7`'s body is a Python syntax
error (an empty `if` block), so the mutation was `pass` in its place; `bash
ci/helm-render/run.sh --self-test` then exits `rc=1`, not `rc=2`, because `check7` still returns
(the row FAILS, module rc 3), and the wrapper maps rc 3 to 1. The two rows that go red are `check7
a.yaml fails to render` and `check7 only the overlay fails to render`, and the summary line reads
`FAIL helm_render.py --self-test passes: expected 0, got 1`.

Row 8c (SMA-696) was measured on 2026-09-26. Deleting `rows.append(check8c(app_version, registry,
tags, fallback_docs))` from `run_checks` and running `bash ci/helm-render/run.sh` exits `rc=2`. It
prints `helm-render row inventory does not match EXPECTED_ROW_LABELS: missing ['8c
chart-app-version']`. Changing `check8c`'s return to `_row(APP_VERSION_ROW, lambda: [])` makes
`--self-test` exit `rc=1` with ten red `check8c` rows. It also makes `--negative-control` exit
`rc=1` and report `negative-control FAILED: the module passed a mutated chart (rc=0)` for
`app-version-unreleased`. Changing `run_checks`'s `app_version = chart_app_version(chart)` to read
`charts/paigasus` directly, alone, still gives `negative-control OK [app-version-unreleased]`. The
fallback render still uses the fixture chart, so spec § 3.2 item 4's render assertion catches the
wrong tag. Spec § 4.3 item 3 first expected `FAILED`. Commit aa818caf corrected it. Item 4 is a
second guard for the same mistake. Adding mutation 4 on top of this change gives `negative-control
FAILED: the module passed a mutated chart (rc=0)` and exits `rc=1`. This happens because spec
§ 3.2 item 2 alone then reads the repository chart's released `0.1.0`. Replacing the `for dep in
_of_kind(fallback_docs, "Deployment"):` loop body's `problems.append(...)` line with `pass`,
alone, makes `--self-test` exit `rc=1`. The row `check8c the rendered fallback differs` goes red.

The helm and git timeouts (SMA-679) were measured on 2026-09-28. Each mutation imports, and makes
`helm_render.py --self-test` exit `rc=3` and `bash ci/helm-render/run.sh --self-test` exit
`rc=1`, with no traceback. All rows below are `helm timeout: …` or `git timeout: …` rows. M1 (no
`timeout=` in `_run_helm`): `helm_template passes timeout=HELM_TIMEOUT_S`, `check7 passes
timeout=HELM_TIMEOUT_S on the three renders` and `every subprocess call goes through _run_helm or
release_tags [the real module]`. The real-subprocess row stays green, because its stub sets its
own timeout. M2 (`_run_helm` catches `CalledProcessError`, not `TimeoutExpired`): each with
`expected InfraError, got TimeoutExpired`, `_run_helm maps TimeoutExpired to InfraError`, `the
InfraError names the render, the command, the limit and the stderr` (and its five needle rows), `a
TimeoutExpired with no stderr still gives InfraError`, `a real subprocess over the limit is killed
and gives InfraError`, `helm_template raises InfraError` and `check7 raises InfraError, not a
failed row`. M3 (`helm_template` calls `run` directly): `helm_template raises InfraError` (got
`TimeoutExpired`), `helm_template passes timeout=HELM_TIMEOUT_S` and the `[the real module]` row,
which names `helm_template`. M4 (`check7` calls `run` directly): `check7 raises InfraError, not a
failed row` (got `TimeoutExpired`), `check7 passes timeout=HELM_TIMEOUT_S on the three renders` and
the `[the real module]` row, which names `body`. M5 (`HELM_TIMEOUT_S = 120`): `8 module runs fit
far inside the job limit`. M6 (no `timeout=` in `release_tags`): `release_tags passes
timeout=GIT_TIMEOUT_S` and the `[the real module]` row. M7 (`release_tags` catches
`CalledProcessError`): `release_tags maps TimeoutExpired to InfraError` (got `TimeoutExpired`), and
its three needle rows. A stub `helm` that sleeps, with `HELM_TIMEOUT_S = 1` set in the process,
made `main(["--chart", "charts/paigasus"])` return 2 after about 1 s with `INFRA  helm-render:
helm did not finish in 1 s (HELM_TIMEOUT_S) for subset iam: <stub dir>/helm template paigasus
<repo>/charts/paigasus --kube-version 1.31.0 --set ingress.host=console.example.test --set …`.

## Tool resolution

- `helm` resolves once through `proto --reporter text bin helm` from the repo root, and must be
  an executable file whose `helm version --short` starts with `v` plus the `.prototools` pin.
  No fallback: the golden files are a byte pin of that helm.
- Python resolves once through `uv run --locked --project ci/helm-render`, and must be a file
  under `ci/helm-render/.venv`. After that no `uv` runs.
- The module and the chart scripts run with the venv's `bin` and the helm directory first on
  `PATH`. Chart scripts run as `"$BASH" <script>`, so the bash that runs `run.sh` runs them too.
- `git` is not pinned. Row 8c runs `git for-each-ref` for the `paigasus-*` tags. The tags are an
  input that Moon does not hash, so a cached PASS survives a deleted tag. A checkout with no
  `paigasus-*` tag is rc 2. CI checks out with `fetch-depth: 0`.

## Read-only rule

The gate writes only under one `mktemp -d` directory, removed by a `trap`. `TMPDIR` and the
`HELM_*_HOME` variables point into it, so check 3 case b's `Chart.yaml` copy lands there. The one
exception is `ci/helm-render/.venv`, which `.gitignore` ignores. The gate never writes into
`charts/`, never calls `render.sh --update`, and never runs `uv` inside a fixture directory.
Nothing in the repository enforces this rule; review does.

## Task timeout

`moon.yml` sets `options.timeout: 900` (seconds) on `repo:helm-render` (SMA-722). It bounds the
whole task, also the helm calls that have no limit of their own: `resolve_helm` in `run.sh`, and the
chart scripts. No gate pins the option.

Sizing, measured on five CI runs on 2026-12-23:

| Run | Task time |
|---|---|
| 51361830453 | 2 min 15 s |
| 51362657732 | 2 min 32 s |
| 51402228848 | 3 min 24 s |
| 51385873416 | 3 min 30 s |
| 51403058646 | 4 min 10 s |

- The slowest green run (250 s) plus the most that the limits inside `helm_render.py` can add
  (240 s, residual risk 7) is 490 s. The task timeout must stay above this sum. If it does not, it
  can hide the error that names the render.
- 900 s is 1.8 times that sum, and one eighth of the 120-minute limit of the CI job.
- When a green CI run takes more than 450 s, measure again and raise the value. Look at the time
  when you add a chart script or change the helm version.

### Diagnose a `timed-out` task

Measured on moon 2.6.6 with a helm that hangs on `version`, and with one that hangs in `env.sh`.

1. `timed-out` with a `null` exit code means that moon stopped the task. The two state logs are
   empty (0 bytes). Read the task output in the job log or on the console.
2. Slow or hung? Compare the time of recent green runs with the table. If they are near the limit,
   the task is probably slow. That does not rule out a hang in this run, so do step 3 also. On a
   development machine, a `helm` process that is minutes old is a hang.
3. Find the last STDOUT marker. Do not use the last line: stderr lines can come before or after it.
   `traceback stand-in` on stderr is normal in every green run.

   | Last stdout marker | Where the task was |
   |---|---|
   | none | the setup of `--self-test` (`resolve_helm`, `resolve_python`), or the module self-test, which prints only at its end |
   | `== helm-render self-test passed ==` | the setup of `--negative-control`, or its first fixture |
   | `negative-control OK [<fixture>]` | the next fixture in `FIXTURE_TABLE` (`run.sh`) |
   | `== helm-render negative control passed …` | the setup of the real run, or the module, which prints its rows only at its end |
   | `--- [6 <script>]`, with or without `  ok [<row>]` lines below it | that chart script, after its last `ok` row |

   A helm call inside the module has its own 30 s limit. So where the table gives the setup or the
   module, a hang is most probably in the setup.
4. On a development machine, stop the processes that the timeout left. Moon does not stop the
   process tree of the task. Start at the top: the process with parent pid 1 that runs
   `ci/helm-render/run.sh`, then its children. If you stop only `helm`, the script continues with
   its next helm call.

## Residual risks (spec § 10)

1. Checks 1 and 2 exist twice. `charts/paigasus/tests/ingress.sh` keeps its weaker copy.
2. Check 1a reads the proto text, not the generated TypeScript. The text pin on the two
   derivation lines catches a change to those lines, not a change elsewhere (for example to
   `PREFIX` in `capability.ts`).
3. Overlay fixtures copy whole files, so a template refactor can make one stale (above).
4. `STUB_VALUES` is an eighth copy of the required values. A new required value must go into all
   eight, and into `ci/kind/values/a.yaml` (row 7); a missing one makes every render fail, which is rc 2.
5. `maps.sh` reads only part of its input in a pipe under `pipefail` (`maps.sh:37-46`). On a
   host whose new pipe holds 512 bytes, its `printf` can get SIGPIPE (141), which this gate
   reports as rc 2. A Linux runner's 64 KiB pipe holds the whole render. Not measured. This PR
   does not change the chart scripts.
6. Only the helm and git calls inside `helm_render.py` have their own timeout (SMA-679). `run.sh`'s
   `resolve_helm` (`helm version --short`) and the helm calls in the seven chart scripts have only
   the task timeout (above). A direct `bash ci/helm-render/run.sh` call has no task timeout, because
   only moon enforces it.
7. The task starts the module 8 times (7 negative-control fixtures and the real run). Each module
   run can lose at most one timeout, so 8 × 30 s = 240 s is an upper bound for one task. It must fit
   in the task timeout (above). The real maximum is lower: a timeout in the negative control ends
   the task before the real run. The self-test pins
   `8 × max(HELM_TIMEOUT_S, GIT_TIMEOUT_S) <= 300 s`.
8. `subprocess.run` kills only the direct child, not a process group. `helm template` starts no
   child process with no plugin loaded (`run.sh` sets `HELM_DATA_HOME` to an empty directory).
9. The self-test's `ast` walk does not see a subprocess call through an alias
   (`from subprocess import run as r`) or through `os.system`, and it skips `self_test` itself.
10. 30 s is a judgment, not a measurement on a CI runner. One `helm template`
    took 0.05-0.10 s on the development Mac (helm 4.3.2, 2026-12-23).

## Running it locally

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
bash ci/helm-render/run.sh --self-test
bash ci/helm-render/run.sh --negative-control
bash ci/helm-render/run.sh
```

It runs under `/bin/bash` 3.2.57 and under bash 5: it uses no `mapfile`, no `declare -A`, no
here-string and no pipe into an early-exit reader. It passed under both on 2026-09-22, with a host
pipe capacity of 65536 bytes. Measured in sequence on the development Mac on 2026-12-23 (bash
3.2.57): `--self-test` 2 s, `--negative-control` 13 s, the real run 39 s. CI is slower: see
"Task timeout".

Row 8c reads the LOCAL tags. A local-only tag gives a green that CI does not give, and a tag
that is not fetched gives a red. Run `git fetch --tags` first. CI is the authority. Run the gate
on the host under `/bin/bash`, not in the Docker workaround: a worktree's `.git` links to a
directory on the host, so git fails in the container and the module exits rc 2.
