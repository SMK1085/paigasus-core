# SMA-911 Agent Host in the Helm Chart Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An operator deploys the agent host with `charts/paigasus` from a top-level `agentHost`
block, and gets the agent-host alerts as an optional `PrometheusRule`. A fifth release chain,
`agent-host`, publishes the image that the chart names.

**Architecture:** `ci/images/chains.toml` gets `[chain.agent-host]` with a new optional key
`values_path = "agentHost"`, so `repo:helm-render` row 8a reads `agentHost.image`. The chart takes
the agent-host config as a raw TOML string (`agentHost.configToml`), puts it byte for byte into a
ConfigMap, and parses it with `fromToml` only to validate it. All agent-host helpers and refusals
live in `templates/_agent-host.tpl`. The rule groups come from a byte copy of
`agent-host.rules.yml` under `charts/paigasus/files/`, read with `.Files.Get` and never with `tpl`.
`repo:observability-drift` keeps the copy byte-equal. One TOML fixture feeds both the chart golden
case and a crate unit test.

**Tech Stack:** Helm 4.3.2 (Go templates, Sprig, `fromToml`), Python 3 (`helm_render.py`,
`release_guard.py`), bash, GitHub Actions, Rust 2024 (figment), Moon 2.6.6.

**Spec:** `docs/superpowers/specs/2026-12-10-sma-911-agent-host-helm-chart-design.md` (revision 2,
approved 2026-12-10), and its parent
`docs/superpowers/specs/2026-12-07-sma-798-agent-host-observability-design.md` section 6A.

## Global Constraints

- Work only in `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/sma-911-agent-host-helm-chart`, branch `feature/sma-911-agent-host-helm-chart`.
- Put the proto shims first on `PATH` in every shell: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Every new source file starts with an SPDX header: `{{/* SPDX-License-Identifier: Apache-2.0 */}}` (templates), `# SPDX-License-Identifier: Apache-2.0` (YAML, TOML, shell, Python), `// SPDX-License-Identifier: Apache-2.0` (Rust).
- Rust code uses edition 2024 and rust-version 1.95. `cargo clippy --locked --all-targets -- -D warnings` and `cargo fmt --check` must pass.
- Commit scopes come from `ts/packages/commitlint-config/index.cjs`: `rs`, `py`, `ts`, `contracts`, `ci`, `docs`, `deps`, `release`, `repo`, `claude`, `workspace`. There is NO `charts` scope: use `repo` for `charts/` and `docs/ops/`.
- Use `feat(ci)`, `feat(repo)`, `test(rs)` or `docs(repo)` (types: `ts/packages/commitlint-config/index.cjs` line 41). Do not use `feat(rs)` or `fix(rs)`: the agent host is `publish = false` and `release = false`, so a releasing type gives no benefit.
- The commit header is 100 characters or less. Each body line is 100 characters or less. No body line starts with `#` followed by a number.
- Every commit subject ends with `(SMA-911)`. Every commit ends with the trailer `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Do not use `--no-verify`. Do not use `git commit --amend` followed by `git reset`.
- Bash split for local gate runs (root `CLAUDE.md`): `repo:affected-smoke` needs system `/bin/bash` 3.2. `repo:ruff-ci`, `repo:next-public-free`, `repo:publish-metadata`, `repo:nats-permissions` and `repo:version-lockstep` need `/opt/homebrew/bin/bash`.
- `repo:actionlint` needs `/opt/homebrew/bin/bash` AND a pipe of at least 8192 bytes. Read its preflight line. On a 512-byte pipe, run it in a Linux container (`docker run ubuntu:24.04`), or rely on CI.
- `ci/helm-render/run.sh`, `ci/release-plan/run.sh` and the chart scripts are bash 3.2-safe. Run them with `/bin/bash`.
- Do not install software on the host. Use `docker run ubuntu:24.04` when a tool is missing.
- The five existing goldens under `charts/paigasus/tests/golden/` must not change by one byte (spec A1). Never run `render.sh --update` before a plain `render.sh` run shows that only the new case differs.
- A YAML comment in a template renders into the manifest. Put each comment of an agent-host object INSIDE its `{{- if include "paigasus.agentHostEnabled" . }}` block.
- No template sends the rules file through `tpl` (spec A3). No secret goes into a ConfigMap (spec A5).
- Every read of `.Values.agentHost` goes through `paigasus.agentHostInto` (Task 6). No template reads `.Values.agentHost.<key>` directly.
- An edit to `charts/paigasus/templates/_helpers.tpl` re-syncs `ci/helm-render/fixtures/slug-mirror/templates/_helpers.tpl` and `ci/helm-render/fixtures/zones-omits-enabled/templates/_helpers.tpl` in the same commit. Each fixture keeps its one mutation.
- Each new test must be proven to bite: make the mutation that the step names, run the test, see it fail, then apply the fix again by an edit. Do not restore with `git checkout --`.

## Review Focus

1. **A golden byte change (spec A1).** A comment outside an `if`, or whitespace from the new
   `include` in `paigasus.validate`, changes the five existing goldens. Test: Task 6 Step 4 and
   Task 7 Step 5 run `render.sh` WITHOUT `--update` and require exactly the five `ok` lines.
2. **The 8c fallback passes with no agent-host Deployment.** Row 8c has no count floor, so a typo
   in the fallback args silently drops the agent host from the render. Test: Task 7 adds the 8c
   rule "a `values_path` chain must render its image in the fallback" and the self-test row
   `check8c a values_path chain renders no image in the fallback`.
3. **The ServiceMonitor scrapes a wrong Service, or the port projections disagree.** The IAM
   Service also has a port named `http`. Test: Task 7 and Task 8 add `agent_host_projection` to
   `tests/maps.sh`: the selector matches exactly one Service, that Service selects only the
   agent-host pod, and the probes, the env address and the Service use port 8086.
4. **The config changes on its way into the pod.** `toToml` writes `4096` as `4096.0` (spec A4),
   and a copy of the TOML in a second file drifts from the one the crate test parses. Test: Task 5
   adds `the_chart_golden_config_boots`, which reads the same file as the golden case. Task 7's
   `agent_host_projection` asserts that the ConfigMap key equals that file byte for byte.
5. **`--reuse-values` and quoted booleans.** A release from before this change has no `agentHost`
   map, and a quoted `"false"` is truthy. Test: Task 6 adds the refusals rows
   `agentHost null renders`, `agentHost a string`, `agentHost.enabled a string`, and the two
   `*.enabled a string` rows for the Prometheus objects. Task 7 asserts that the `null` render
   holds no object whose name ends in `-agent-host`.

---

### Task 1: The chart copy of the alert rules, and its drift test

**Files:**
- Create: `charts/paigasus/files/agent-host.rules.yml` (a byte copy of `ops/observability/prometheus/rules/agent-host.rules.yml`)
- Modify: `rs/crates/libs/paigasus-observability/tests/drift.rs` (new test after `every_runbook_url_anchor_is_a_heading_of_its_file`, near line 238)
- Modify: `moon.yml` task `observability-drift` inputs (lines 363-371)

**Interfaces:**
- Consumes: nothing.
- Produces: `charts/paigasus/files/agent-host.rules.yml`, which Task 8 reads with `.Files.Get "files/agent-host.rules.yml"`.

- [ ] **Step 1: Write the failing test.** In `drift.rs`:

```rust
#[test]
fn chart_rules_copy_is_byte_equal_to_the_source() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../..");
    let source = "ops/observability/prometheus/rules/agent-host.rules.yml";
    let copy = "charts/paigasus/files/agent-host.rules.yml";
    let a = std::fs::read(format!("{root}/{source}")).unwrap_or_else(|e| panic!("cannot read {source}: {e}"));
    let b = std::fs::read(format!("{root}/{copy}")).unwrap_or_else(|e| panic!("cannot read {copy}: {e}"));
    assert!(
        a == b,
        "{copy} differs from {source}. The chart PrometheusRule must carry the same rules. Fix: cp {source} {copy}, then re-baseline the agent-host golden (charts/paigasus/tests/render.sh --update)"
    );
}
```

- [ ] **Step 2: Run it and see it fail.**
  `cd rs && cargo nextest run --locked --no-tests=pass -p paigasus-observability --test drift chart_rules_copy`
  Expected: FAIL with `cannot read charts/paigasus/files/agent-host.rules.yml`.

- [ ] **Step 3: Make the copy and add the input.**
  `mkdir -p charts/paigasus/files && cp ops/observability/prometheus/rules/agent-host.rules.yml charts/paigasus/files/agent-host.rules.yml`.
  In `moon.yml` `observability-drift.inputs`, after `'ops/observability/grafana/dashboards/**/*'`, add:

```yaml
      # SMA-911: the chart's PrometheusRule carries a byte copy of agent-host.rules.yml. The
      # drift test compares the two, so a change to the copy alone must run this task.
      - 'charts/paigasus/files/**/*'
```

- [ ] **Step 4: Run it and see it pass.** The same command. Expected: `PASS` for
  `chart_rules_copy_is_byte_equal_to_the_source`, and every other `drift` test passes.

- [ ] **Step 5: Prove the test bites.** Append one byte (`printf ' ' >> charts/paigasus/files/agent-host.rules.yml`), run the command, and see FAIL with
  `charts/paigasus/files/agent-host.rules.yml differs from ops/observability/prometheus/rules/agent-host.rules.yml`.
  Restore the copy with the `cp` command of Step 3. Run again: PASS.

- [ ] **Step 6: Check the other gates that the new file reaches.**
  `python3 ci/affected-graph/task_inputs.py` (the new input glob matches a tracked file only after `git add`, so run it after `git add`).
  `/bin/bash charts/paigasus/tests/render.sh` — expected: five `ok` lines and `== chart render OK ==` (a file under `files/` renders nothing).

- [ ] **Step 7: Commit.**

```bash
git add charts/paigasus/files/agent-host.rules.yml rs/crates/libs/paigasus-observability/tests/drift.rs moon.yml
git commit -m "test(rs): keep a byte copy of the agent-host rules in the chart (SMA-911)" \
  -m "repo:observability-drift compares charts/paigasus/files/agent-host.rules.yml with the source." \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 2: Row 8a reads a chain image through `values_path`

**Files:**
- Modify: `ci/helm-render/helm_render.py` — `chain_registry` (lines 744-757), `_image_at` (809-816), `check8a` (819-857), the `UNRELEASED_CHAINS` comment (114-117), `self_test` (8a rows near 1373-1395, the `UNRELEASED_CHAINS` assertion at 1459-1460, the `chain_registry` infra rows near 1414)
- Modify: `ci/helm-render/README.md` (the row 8a text)

**Interfaces:**
- Consumes: `ci/images/chains.toml` entries; an entry may now carry `values_path` (a dotted path of map keys, non-empty string).
- Produces: `chain_image_path(key, entry) -> tuple[str, list[str]]` (the display path `$.<a>.<b>.image` and the key list), `_image_at_path(values, keys) -> dict | None`. `check8a` keeps its signature.

- [ ] **Step 1: Write the failing self-test rows.** After the row `check8a position: iam backend and console repositories swapped`:

```python
    reg_vp = {**reg, "agent-host": {"kind": "cargo", "version_file": "rs/a/Cargo.toml",
                                    "ghcr": "repo/agent-host", "values_path": "agentHost"}}
    vers_vp = {**vers, "agent-host": "0.4.0"}

    def vals_vp(tag="0.4.0", where="agentHost"):
        v = vals()
        node = {"image": {"repository": "repo/agent-host", "tag": tag}}
        if where == "agentHost":
            v["agentHost"] = node
        else:  # the zones position that chain_zone_role would read
            v["zones"]["agent-host"] = {"backend": node}
        return v

    expect("check8a values_path good", [check8a(vals_vp(), reg_vp, vers_vp)], passing=r8a)
    expect("check8a values_path a tag that differs from the version",
           [check8a(vals_vp(tag="0.3.0"), reg_vp, vers_vp)], fail=r8a)
    expect_detail("check8a values_path names no image block",
                  check8a(vals_vp(), {**reg_vp, "agent-host": {**reg_vp["agent-host"], "values_path": "agentHostX"}}, vers_vp),
                  "$.agentHostX.image")
    expect("check8a values_path: the block sits at the zones position instead",
           [check8a(vals_vp(where="zones"), reg_vp, vers_vp)], fail=r8a)
```

`expect_detail` is defined later in `self_test` (near line 1428). Move its definition above the 8a
rows. In the `tempfile` block near line 1414 add:

```python
        (root / "vp.toml").write_text('[chain.a]\nkind = "cargo"\nversion_file = "x"\nghcr = "g"\nvalues_path = ""\n')
        expect_infra("chain_registry: an empty values_path", lambda: chain_registry(root / "vp.toml"))
        (root / "vp2.toml").write_text('[chain.a]\nkind = "cargo"\nversion_file = "x"\nghcr = "g"\nvalues_path = 1\n')
        expect_infra("chain_registry: a values_path that is not a string", lambda: chain_registry(root / "vp2.toml"))
```

Replace the assertion `if UNRELEASED_CHAINS != {}:` (1459-1460) with:

```python
    live_keys = set(chain_registry())
    for key, reason in UNRELEASED_CHAINS.items():
        if key not in live_keys:
            failures.append(f"UNRELEASED_CHAINS lists {key!r}, which is no chain in ci/images/chains.toml")
        if not isinstance(reason, str) or not reason.strip():
            failures.append(f"UNRELEASED_CHAINS[{key!r}] needs a non-empty reason")
```

- [ ] **Step 2: Run the self-test and see it fail.**
  `/bin/bash ci/helm-render/run.sh --self-test`
  Expected: rc 1. The module lists `check8a values_path good` (the `agent-host` chain reads `$.zones.agent-host.backend.image` today), `check8a values_path names no image block`, and the two `chain_registry` infra rows.

- [ ] **Step 3: Implement.**
  - `chain_registry`: after the three required fields, if `"values_path" in entry` and it is not a non-empty `str`, raise `InfraError(f"{path}: [chain.{key}] values_path must be a non-empty string")`.
  - `chain_image_path(key, entry)`: with `values_path`, return `(f"$.{vp}.image", vp.split("."))`; else `zone, role = chain_zone_role(key)` and return `(f"$.zones.{zone}.{role}.image", ["zones", zone, role])`.
  - `_image_at_path(values, keys)`: walk `[*keys, "image"]` through dicts; return the final dict or `None`. `_image_at(values, zone, role)` becomes `_image_at_path(values, ["zones", zone, role])` (row 8b keeps calling `_image_at`).
  - `check8a`: use `chain_image_path` for `path` and `_image_at_path` for `node`. Keep every other rule (exactly one block with the GHCR repository, position, tag equal to the version, the `0.0.0` rule, the empty-tag rule).
  - The `UNRELEASED_CHAINS` comment: "It ships with one entry per chain that has no tag yet. The self-test asserts each key is a chain key and each reason is non-empty. The PR that removes the last entry restores the 'must ship empty' assertion."
  - `ci/helm-render/README.md`: one paragraph for `values_path` in row 8a.

- [ ] **Step 4: Run and see it pass.**
  `/bin/bash ci/helm-render/run.sh --self-test` → `== helm-render self-test passed ==`.
  `/bin/bash ci/helm-render/run.sh --negative-control` → `negative control passed (7 fixtures)`.
  `/bin/bash ci/helm-render/run.sh` → `== helm-render: all checks passed ==` (the real registry has no `values_path` yet).
  `/opt/homebrew/bin/bash ci/ruff/run.sh` → passes.

- [ ] **Step 5: Prove a row bites.** Make `chain_image_path` ignore `values_path`. Run `--self-test`: `check8a values_path good` fails. Apply the fix again.

- [ ] **Step 6: Commit.**

```bash
git add ci/helm-render/helm_render.py ci/helm-render/README.md
git commit -m "feat(ci): let helm-render row 8a read a chain image through values_path (SMA-911)" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 3: Register the `agent-host` release chain (one atomic commit)

The registry entry makes rows 8a and 8c, V16, `ci/release-plan/run.sh` and the `repo:helm-render`
input pin fail at once. Every file below goes into ONE commit, so each commit stays green.

**Files:**
- Modify: `ci/images/chains.toml` (new `[chain.agent-host]`; the header lines 17-24 get the three steps the header does not list)
- Modify: `charts/paigasus/values.yaml` (a new top-level `agentHost:` block after `postgres:`, exactly the block of spec 5.3)
- Modify: `rs/crates/services/paigasus-agent-host/Cargo.toml` (`version = "0.4.0"`), `rs/crates/services/paigasus-agent-host/CHANGELOG.md`, `rs/Cargo.lock`
- Modify: `ci/helm-render/helm_render.py` (`UNRELEASED_CHAINS`, line 117)
- Modify: `moon.yml` (`helm-render.inputs`, lines 1159-1169) and `ci/affected-graph/ci_targets.py` (`SELF_TASK_EXPECTED_GLOBS["helm-render"]`, lines 415-428)
- Modify: `.github/workflows/release.yml` (plan outputs at 444-451; four jobs after `tag-gateway`, line 1928)
- Modify: `ci/actionlint/release_guard.py` (`CHAIN_APPROVALS` 82-91; `_OK_CONSOLE_MAIN` 2777-2830; the "four chains" comments)
- Modify: `ci/release-plan/run.sh` (row 5 at 326-327, `_expect_failsafe_outputs` at 337-362, row 9 at 500-534, `_keys_branch_row` at 558), `ci/release-plan/README.md`, and the pin `'if [ "$n" != "9" ]; then'` in `ci/affected-graph/ci_targets.py` `RELEASE_PLAN_SH_CALL_SITES` (line 1343)
- Modify: `.github/CLAUDE.md` (the chain list and "All five approval jobs"), `docs/ops/RUNBOOK-containers.md` (first-release steps)

**Interfaces:**
- Consumes: `values_path` support from Task 2.
- Produces: the chain key `agent-host`; plan outputs `skip_agent-host` and `version_agent-host`; jobs `images-build-agent-host`, `approve-images-agent-host`, `publish-images-agent-host`, `tag-agent-host`; `CHAIN_APPROVALS["agent-host"] = "approve-images-agent-host"`; `UNRELEASED_CHAINS["agent-host"]`; the full `agentHost` values block that Tasks 6 to 8 read.

- [ ] **Step 1: Add the registry entry first, and see the gates fail.**

```toml
[chain.agent-host]
kind = "cargo"
version_file = "rs/crates/services/paigasus-agent-host/Cargo.toml"
changelog = "rs/crates/services/paigasus-agent-host/CHANGELOG.md"
ghcr = "ghcr.io/smk1085/paigasus-agent-host"
hub = "docker.io/smaschek/paigasus-agent-host"
# The agent host is no zone. Row 8a reads its image at agentHost.image in values.yaml.
values_path = "agentHost"
```

  Run `/bin/bash ci/helm-render/run.sh`. Expected: FAIL `[8a default-image-tags]` with `0 image blocks name ghcr.io/smk1085/paigasus-agent-host` and the `0.0.0` problem, and FAIL `[8c chart-app-version]` with `paigasus-agent-host-v0.4.0`.
  Run the V16 self-test after Step 5 (below). Do not commit yet.

- [ ] **Step 2: The chart values and the crate version.**
  - Add the `agentHost:` block of spec 5.3 to `values.yaml`, after the `postgres:` block. Keep every comment of 5.3. `image.tag: "0.4.0"`.
  - `Cargo.toml`: `version = "0.4.0"`. `cd rs && cargo update --workspace --offline`. Expected: `git diff --stat rs/Cargo.lock` shows one changed line pair (the `paigasus-agent-host` version).
  - `CHANGELOG.md`: move every line under `## [Unreleased]` to a new `## [0.4.0] - 2026-12-10` heading below it. Add under `### Added`: `- The first release of the image paigasus-agent-host (SMA-911).` Keep an empty `## [Unreleased]`.
  - `helm_render.py`: `UNRELEASED_CHAINS: dict[str, str] = {"agent-host": "SMA-911 adds the chain; the tag paigasus-agent-host-v0.4.0 comes with its first release. Remove this entry in the PR right after that release."}`

- [ ] **Step 3: The `repo:helm-render` input and its pin (same commit).**
  `moon.yml` `helm-render.inputs`: add `- 'rs/crates/services/paigasus-agent-host/Cargo.toml'` before the gateway line. Change the comment "Without these five" to "Without these six".
  `ci_targets.py` `SELF_TASK_EXPECTED_GLOBS["helm-render"]`: add `"rs/crates/services/paigasus-agent-host/Cargo.toml",` before `"rs/crates/services/paigasus-gateway/Cargo.toml",` (sorted literal order).

- [ ] **Step 4: `release.yml`.**
  - Plan outputs: add `skip_agent-host: ${{ steps.decide.outputs.skip_agent-host }}` after `skip_gateway-console`, and `version_agent-host: ${{ steps.decide.outputs.version_agent-host }}` after `version_gateway-console`.
  - Copy the four jobs `images-build-gateway` to `tag-gateway` (1846-1928) to the end of the file. Replace each `gateway` with `agent-host` in job ids, names, `needs`, `if`, concurrency groups, `env.SERVICE`, `needs.plan.outputs.*_gateway`, `GHCR_IMAGE: ghcr.io/smk1085/paigasus-agent-host`, `HUB_IMAGE: docker.io/smaschek/paigasus-agent-host`. Keep the aliases `*image-build-steps`, `*image-publish-steps`, `*image-tag-steps`. Comment: `# SMA-911. The agent-host chain. Same shape as the gateway chain; every step list is aliased.`

- [ ] **Step 5: `release_guard.py`.**
  - `CHAIN_APPROVALS["agent-host"] = "approve-images-agent-host"` with a comment `# SMA-911. The agent host. No other key is a prefix of it.`
  - `_OK_CONSOLE_MAIN`: add the two plan outputs after `version_gateway-console` in the `.replace` text, and append the four jobs in the console shape (with `env: {SERVICE: agent-host}`, an exact-name download `image-agent-host-amd64`, and `crane push layout ghcr.io/smk1085/paigasus-agent-host:x`).
  - Fix the comments that say "four chains", "the two console chains" or "All five approval jobs" where they count chains (lines 2777-2780, 4583).
  - Run the self-test BEFORE the fixture edit to see the failure, then after:
    `(cd py && bash ../ci/python-env/run.sh run py bash -c 'cd .. && exec python3 ci/actionlint/release_guard.py "$@"' release_guard --self-test)`
    Expected before: FAIL `V16 ... the healthy shape red` naming `approve-images-agent-host` or `KeyError: 'images-build-agent-host'`. Expected after: exit 0.
  - Real run: `(cd py && bash ../ci/python-env/run.sh run py bash -c 'cd .. && exec python3 ci/actionlint/release_guard.py "$@"' release_guard .github/workflows/release.yml)` → exit 0, no `V16` line.

- [ ] **Step 6: `ci/release-plan/run.sh` (spec 5.1 item 10).**
  - Row 5 key list: add `skip_agent-host version_agent-host`.
  - `_expect_failsafe_outputs`: `9` becomes `11` (the comment "exactly nine lines" becomes "exactly eleven lines", and "the four registry keys" becomes "the five"); the key loop gets `agent-host`.
  - Row 6 comments: "all nine outputs" becomes "all eleven outputs".
  - Row 9 stub `--keys` print: `print("iam\ngateway\niam-console\ngateway-console\nagent-host")`; its output loop gets `skip_agent-host version_agent-host`.
  - `_keys_branch_row` stub: `for k in ("iam", "gateway", "iam-console", "gateway-console", "agent-host"):`.
  - `ci_targets.py` `RELEASE_PLAN_SH_CALL_SITES`: `'if [ "$n" != "9" ]; then',` becomes `'if [ "$n" != "11" ]; then',` (same commit; it is a whole-line pin).
  - `ci/release-plan/README.md`: the counts and the key lists.

- [ ] **Step 7: The header of `chains.toml` and the docs.**
  - `chains.toml` header: add the three steps (spec 5.1 items 7, 8, 10): the `_OK_CONSOLE_MAIN` fixture in `release_guard.py`; the `repo:helm-render` input in `moon.yml` and its `SELF_TASK_EXPECTED_GLOBS` pin; the key lists and the line count in `ci/release-plan/run.sh`. Describe `values_path`. Keep each `[chain.<key>]` header line bare.
  - `.github/CLAUDE.md`: the chain list gets `agent-host`; "All five approval jobs (…)" becomes six and names `approve-images-agent-host`.
  - `docs/ops/RUNBOOK-containers.md`, section "Release a service image": a sub-section "First release of the agent-host chain (SMA-911)": (1) create `docker.io/smaschek/paigasus-agent-host` before the approval; (2) approve `release-approval`; (3) set the GHCR package `paigasus-agent-host` to public; (4) open the PR that removes `UNRELEASED_CHAINS["agent-host"]` and restores "must ship empty" at once, because row 8c is red for every PR that touches a `repo:helm-render` input until then.

- [ ] **Step 8: Run every touched gate and see it pass.**
  - `/bin/bash ci/helm-render/run.sh --self-test`, `--negative-control`, then the real run → all pass. Row 8a reads `$.agentHost.image`; row 8c skips `agent-host`.
  - `/bin/bash ci/release-plan/run.sh --self-test`, `/bin/bash ci/release-plan/run.sh --negative-control`, `/bin/bash ci/release-plan/run.sh --assert` → each exits 0.
  - `GITHUB_OUTPUT=/private/tmp/claude-501/s/324994550253/scratchpad/gh-out.txt GITHUB_EVENT_NAME=push /bin/bash ci/release-plan/run.sh --github-output` (use the session scratchpad) → the file holds `skip_agent-host=false` and `version_agent-host=0.4.0`.
  - The two `release_guard.py` commands of Step 5 → exit 0.
  - `/bin/bash ci/affected-graph/run.sh` → passes (the helm-render glob pin and the release-plan line pin).
  - `python3 ci/affected-graph/task_inputs.py` → passes.
  - `/opt/homebrew/bin/bash ci/actionlint/run.sh` when its preflight reports a pipe of 8192 bytes or more → passes (check 10 V16, check 11, shellcheck of the new jobs). Else run it in `docker run ubuntu:24.04` or record that CI runs it.
  - `/bin/bash charts/paigasus/tests/render.sh` → five `ok` lines (values.yaml is not rendered for the agent host yet).
  - `cd rs && cargo build --locked -p paigasus-agent-host` → builds.

- [ ] **Step 9: Commit.**

```bash
git add ci/images/chains.toml charts/paigasus/values.yaml \
  rs/crates/services/paigasus-agent-host/Cargo.toml rs/crates/services/paigasus-agent-host/CHANGELOG.md rs/Cargo.lock \
  ci/helm-render/helm_render.py moon.yml ci/affected-graph/ci_targets.py \
  .github/workflows/release.yml ci/actionlint/release_guard.py \
  ci/release-plan/run.sh ci/release-plan/README.md .github/CLAUDE.md docs/ops/RUNBOOK-containers.md
git commit -m "feat(ci): add the agent-host release chain at 0.4.0 (SMA-911)" \
  -m "chains.toml, release.yml, CHAIN_APPROVALS, release-plan and the chart image tag agree." \
  -m "UNRELEASED_CHAINS holds agent-host until the first release tag exists." \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 4: Build the agent-host image on the OCI path

**Files:**
- Modify: `ci/images/run.sh` (header comment lines 11-22; `USAGE` at 2767; `build-oci` usage at 2817 and the refusal at 2823-2828)
- Modify: `.github/workflows/images.yml` (steps at 154-191)

**Interfaces:**
- Consumes: `[chain.agent-host]` (Task 3), which `release_decision.py sbom-floor --service agent-host` reads for the kind.
- Produces: `ci/images/run.sh build-oci agent-host <outdir>` writes `out/paigasus-agent-host-<arch>.oci.tar` and `chisel-manifest-agent-host-<arch>.txt`, as for iam and gateway.

- [ ] **Step 1: See the refusal.** `ci/images/run.sh build-oci agent-host /private/tmp/claude-501/s/324994550253/scratchpad/oci`
  Expected: exit 1 and `build-oci does not support agent-host`.

- [ ] **Step 2: Implement.**
  - `run.sh`: delete the refusal block and its `SMA-786 spec A7` comment. In both `build-oci` usage strings, `<iam|gateway|iam-console|gateway-console>` becomes `<iam|gateway|agent-host|iam-console|gateway-console>`. Line 22: add `agent-host` to the chain-key list.
  - `images.yml`: keep every step NAME (`ci/images/console-selftest.sh` W1 pins `Smoke each service on its own`).
    - "Build both images as OCI archives": add `ci/images/run.sh build-oci agent-host out`. Rename only its comment, not the step.
    - "Load each archive and check its identity": `for crate in paigasus-iam paigasus-gateway paigasus-agent-host; do`.
    - "Smoke each service on its own": add `ci/images/run.sh smoke agent-host`.
    - Delete the step "Build and smoke the agent host (no release chain, SMA-786)", so the image builds once.
    - "SBOM for each archive": `for key in iam gateway agent-host; do`.

- [ ] **Step 3: Check.**
  - `bash -n ci/images/run.sh` → no output.
  - With Docker: `ci/images/run.sh build-oci agent-host /private/tmp/claude-501/s/324994550253/scratchpad/oci` → the archive exists. Without Docker, record that the PR's `images.yml` run proves it (`ci/images/**` and `rs/Cargo.lock` are in its `pull_request.paths`).
  - `ci/images/console-selftest.sh` W1 rows → pass (step names unchanged).
  - `repo:actionlint` per the bash rule in the Global Constraints → shellcheck and the workflow checks pass.

- [ ] **Step 4: Commit.**

```bash
git add ci/images/run.sh .github/workflows/images.yml
git commit -m "feat(ci): build, smoke and SBOM the agent-host image as an OCI archive (SMA-911)" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 5: The shared agent-host config fixture and its boot-parse test

Location decision (spec section 6): the fixture lives in the chart, at
`charts/paigasus/tests/agent-host/agent-host.toml`. `repo:helm-render` already covers it through
`charts/**/*`. The crate `test` task gets one workspace-relative input for it.

**Files:**
- Create: `charts/paigasus/tests/agent-host/agent-host.toml`
- Modify: `rs/crates/services/paigasus-agent-host/src/config.rs` (`mod tests`, after `the_example_config_has_no_agents_table_and_validates`, line 3348)
- Modify: `rs/crates/services/paigasus-agent-host/moon.yml` (`tasks.test.inputs`)

**Interfaces:**
- Consumes: `Config::load()`, `Config::validate()`, `figment::Jail` (dev-dependency with the `test` feature).
- Produces: the fixture path `charts/paigasus/tests/agent-host/agent-host.toml`, which Task 7 passes with `--set-file agentHost.configToml=…`.

- [ ] **Step 1: Write the failing test.** A unit test (no new test binary, so `tests/docker_inventory.rs` needs no `NON_DOCKER` entry):

```rust
    /// SMA-911: the chart golden case "agent-host" renders this file into its ConfigMap. The env
    /// values are the ones that the chart sets on the container.
    #[test]
    fn the_chart_golden_config_boots() {
        let text = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../charts/paigasus/tests/agent-host/agent-host.toml"));
        assert!(!text.contains("database_url") && !text.contains("http_addr"), "the chart refuses both keys (R3)");
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@db.example.test/agent_host");
            jail.set_env("AGENT_HOST_HTTP_ADDR", "0.0.0.0:8086");
            jail.set_env("AGENT_HOST_GATEWAY__API_KEY_FILE", "/etc/paigasus/agent-host-secrets/gateway/api-key");
            jail.create_file("agent-host.toml", text)?;
            let cfg = Config::load()?;
            assert_eq!(cfg.validate(), Ok(()));
            assert!(!cfg.worker.enabled);
            assert_eq!(cfg.models.len(), 1);
            assert_eq!(cfg.models[0].max_output_tokens, 4096);
            assert_eq!(cfg.models[0].context_window_tokens, 200_000);
            assert_eq!(cfg.outbox.send_timeout_secs, 30);
            Ok(())
        });
    }
```

- [ ] **Step 2: Run it and see it fail.**
  `cd rs && cargo nextest run --locked -p paigasus-agent-host --features test-model --lib the_chart_golden_config_boots`
  Expected: a compile error `couldn't read …/charts/paigasus/tests/agent-host/agent-host.toml`.

- [ ] **Step 3: Write the fixture.**

```toml
# SPDX-License-Identifier: Apache-2.0
#
# SMA-911. The agent-host.toml of the chart golden case "agent-host" (charts/paigasus/tests/render.sh
# passes it with --set-file). The unit test the_chart_golden_config_boots in
# rs/crates/services/paigasus-agent-host/src/config.rs parses this same file. Change both together.
# NO SECRET here: the chart puts this text into a ConfigMap.
log_level = "info"

[worker]
enabled = false

[outbox]
send_timeout_secs = 30

[gateway]
base_url = "https://gateway.example.test"

[[models]]
name = "claude"
provider = "anthropic"
model = "claude-sonnet-5-5"
max_output_tokens = 4096
context_window_tokens = 200000
```

  In the crate `moon.yml` `tasks.test.inputs`, add:

```yaml
      # SMA-911: the_chart_golden_config_boots reads the chart's golden agent-host config with
      # `include_str!`. repo:helm-render covers the same file through charts/**/*.
      - '/charts/paigasus/tests/agent-host/agent-host.toml'
```

- [ ] **Step 4: Run it and see it pass.** The same command → PASS. Then
  `cd rs && cargo clippy --locked -p paigasus-agent-host --all-targets --features test-model -- -D warnings` and `cargo fmt --check` → clean.

- [ ] **Step 5: Prove the test bites.** Change `max_output_tokens = 4096` to `max_output_tokens = 4096.0` in the fixture. Run: FAIL (figment refuses a float for `u32`). Put `4096` back by an edit. Run: PASS.

- [ ] **Step 6: Other gates.** `/bin/bash charts/paigasus/tests/render.sh` → five `ok` lines (a `.toml` file under `tests/` is not a chart script; `CHART_SCRIPT_FLOOR` counts `tests/*.sh` only). `/bin/bash ci/affected-graph/run.sh` → passes.

- [ ] **Step 7: Commit.**

```bash
git add charts/paigasus/tests/agent-host/agent-host.toml rs/crates/services/paigasus-agent-host/src/config.rs rs/crates/services/paigasus-agent-host/moon.yml
git commit -m "test(rs): prove the chart's golden agent-host config boot-parses (SMA-911)" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 6: The `agentHost` reader and the refusals R0 to R8

**Files:**
- Create: `charts/paigasus/templates/_agent-host.tpl`
- Modify: `charts/paigasus/templates/_helpers.tpl` (one line after line 151: `{{- include "paigasus.validateAgentHost" . -}}`)
- Modify (re-sync, keep the mutation): `ci/helm-render/fixtures/slug-mirror/templates/_helpers.tpl` (mutation: line 9 `iam gateway billing`), `ci/helm-render/fixtures/zones-omits-enabled/templates/_helpers.tpl` (mutation: the two lines in `paigasus.zoneMapJson` that skip the gateway zone)
- Modify: `charts/paigasus/tests/refusals.sh` (new rows before the final `iam only` rows, line 419)

**Interfaces:**
- Consumes: the `agentHost` values block (Task 3).
- Produces (all in `_agent-host.tpl`):
  - `paigasus.agentHostInto` — takes `(list $root $out)`, sets `$out.v` to `.Values.agentHost | default dict` when that is a map, else to `dict`. The one reader.
  - `paigasus.agentHostEnabled` — yields `true` or `""`.
  - `paigasus.agentHostName` — `include "paigasus.name" (list $ "agent-host")`.
  - `paigasus.agentHostLabels` — two lines, `app.kubernetes.io/name: agent-host` and `app.kubernetes.io/instance: <release>`.
  - `paigasus.agentHostConfig` — takes `(list $root $out)`, sets `$out.cfg` to `fromToml` of `configToml`.
  - `paigasus.agentHostServiceMonitorEnabled`, `paigasus.agentHostPrometheusRuleEnabled` — yield `true` or `""`.
  - `paigasus.agentHostConfigMountPath` = `/etc/paigasus/agent-host`; `paigasus.agentHostSecretsMountPath` = `/etc/paigasus/agent-host-secrets`.
  - `paigasus.validateAgentHost`.

- [ ] **Step 1: Write the failing refusal rows.** In `refusals.sh`:

```bash
# SMA-911. agentHost (spec 5.5). AH holds a minimal valid enabled block.
AHT="$HERE/agent-host/agent-host.toml"
AH=(--set agentHost.enabled=true --set agentHost.database.existingSecret=ah-db --set-file "agentHost.configToml=$AHT")
expect_render "agentHost off by default"
expect_render "agentHost null renders" --set agentHost=null
expect_render "agentHost minimal enabled" "${AH[@]}"
expect_fail "agentHost a string" "agentHost must be a map" --set-string agentHost=x
expect_fail "agentHost.enabled a string" "agentHost.enabled must be true or false" --set-string agentHost.enabled=false
expect_fail "serviceMonitor.enabled a string" "agentHost.metrics.serviceMonitor.enabled must be true or false" --set-string agentHost.metrics.serviceMonitor.enabled=false
expect_fail "prometheusRule.enabled a string" "agentHost.metrics.prometheusRule.enabled must be true or false" --set-string agentHost.metrics.prometheusRule.enabled=false
expect_fail "R1 no database secret" "agentHost.database.existingSecret is required" "${AH[@]}" --set agentHost.database.existingSecret=
expect_fail "R2 configToml empty" "agentHost.configToml is required" "${AH[@]}" --set agentHost.configToml=
expect_fail "R2 configToml not a string" "agentHost.configToml must be a string" "${AH[@]}" --set agentHost.configToml=1
expect_fail "R2 configToml not TOML" "agentHost.configToml is not valid TOML" "${AH[@]}" --set-json 'agentHost.configToml="a = = 1"'
expect_fail "R3 http_addr" "agentHost.configToml sets http_addr" "${AH[@]}" --set-json 'agentHost.configToml="http_addr = \"0.0.0.0:9000\"\n"'
expect_fail "R3 database_url" "agentHost.configToml sets database_url" "${AH[@]}" --set-json 'agentHost.configToml="database_url = \"postgres://u:p@h/d\"\n"'
expect_fail "R4 gateway.base_url user info" "agentHost.configToml: gateway.base_url holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[gateway]\nbase_url = \"https://u:p@gw.example.test\"\n"'
expect_fail "R4 nats.url user info" "agentHost.configToml: nats.url holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[nats]\nurl = \"nats://u:p@nats.example.test:4222\"\n"'
expect_fail "R4 permissions.decisions.url user info" "agentHost.configToml: permissions.decisions.url holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[permissions.decisions]\nurl = \"nats://tok@nats.example.test\"\n"'
expect_fail "R4 iam.grpc_addr user info" "agentHost.configToml: iam.grpc_addr holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[iam]\ngrpc_addr = \"https://u@iam.example.test:9090\"\n"'
expect_fail "R4 memory.s3.endpoint user info" "agentHost.configToml: memory.s3.endpoint holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[memory.s3]\nendpoint = \"https://k:s@s3.example.test\"\n"'
expect_render "R4 an at sign in the path is not user info" "${AH[@]}" --set-json 'agentHost.configToml="[gateway]\nbase_url = \"https://gw.example.test/a@b\"\n[[models]]\nname = \"c\"\n"'
expect_fail "R5 metrics.addr with ServiceMonitor" "agentHost.metrics.serviceMonitor.enabled is true, and agentHost.configToml sets metrics.addr" "${AH[@]}" --set agentHost.metrics.serviceMonitor.enabled=true --set-json 'agentHost.configToml="[metrics]\naddr = \"0.0.0.0:9100\"\n"'
expect_fail "R5 metrics off with ServiceMonitor" "agentHost.metrics.serviceMonitor.enabled is true, and agentHost.configToml sets metrics.enabled = false" "${AH[@]}" --set agentHost.metrics.serviceMonitor.enabled=true --set-json 'agentHost.configToml="[metrics]\nenabled = false\n"'
expect_render "R5 metrics.addr without ServiceMonitor" "${AH[@]}" --set-json 'agentHost.configToml="[metrics]\naddr = \"0.0.0.0:9100\"\n"'
expect_fail "R6 api_key_file with apiKeySecret" "also sets gateway.api_key_file" "${AH[@]}" --set agentHost.gateway.apiKeySecret=k --set-json 'agentHost.configToml="[gateway]\nbase_url = \"https://gw.example.test\"\napi_key_file = \"/k\"\n[[models]]\nname = \"c\"\n"'
expect_fail "R6 apiKeySecret without base_url" "has no gateway.base_url" "${AH[@]}" --set agentHost.gateway.apiKeySecret=k --set-json 'agentHost.configToml="log_level = \"info\"\n"'
expect_fail "R6 apiKeySecret without models" "has no [[models]] entry" "${AH[@]}" --set agentHost.gateway.apiKeySecret=k --set-json 'agentHost.configToml="[gateway]\nbase_url = \"https://gw.example.test\"\n"'
expect_render "R6 apiKeySecret with the golden config" "${AH[@]}" --set agentHost.gateway.apiKeySecret=k
expect_fail "R7 grace equal to the floor" "agentHost.terminationGracePeriodSeconds is 42: it must be more than outbox.send_timeout_secs + 12 (42 s)" "${AH[@]}" --set agentHost.terminationGracePeriodSeconds=42
expect_render "R7 grace one over the floor" "${AH[@]}" --set agentHost.terminationGracePeriodSeconds=43
expect_fail "R7 a longer send timeout" "it must be more than outbox.send_timeout_secs + 12 (102 s)" "${AH[@]}" --set-json 'agentHost.configToml="[outbox]\nsend_timeout_secs = 90\n"'
expect_fail "R8 secretFiles not a list" "agentHost.secretFiles must be a list" "${AH[@]}" --set-string agentHost.secretFiles=x
expect_fail "R8 entry without key" "agentHost.secretFiles[0] needs name, secretName and key" "${AH[@]}" --set 'agentHost.secretFiles[0].name=a' --set 'agentHost.secretFiles[0].secretName=s'
expect_fail "R8 name not a DNS label" "agentHost.secretFiles[0].name \"Bad_Name\" is not a DNS-1123 label" "${AH[@]}" --set 'agentHost.secretFiles[0].name=Bad_Name' --set 'agentHost.secretFiles[0].secretName=s' --set 'agentHost.secretFiles[0].key=k'
expect_fail "R8 duplicate name" "agentHost.secretFiles[1].name \"a\" is already used by agentHost.secretFiles[0]" "${AH[@]}" --set 'agentHost.secretFiles[0].name=a' --set 'agentHost.secretFiles[0].secretName=s' --set 'agentHost.secretFiles[0].key=k' --set 'agentHost.secretFiles[1].name=a' --set 'agentHost.secretFiles[1].secretName=t' --set 'agentHost.secretFiles[1].key=k'
expect_fail "R8 reserved name gateway" "agentHost.secretFiles[0].name \"gateway\" is reserved" "${AH[@]}" --set 'agentHost.secretFiles[0].name=gateway' --set 'agentHost.secretFiles[0].secretName=s' --set 'agentHost.secretFiles[0].key=k'
expect_render "R1 to R8 do not run when disabled" --set agentHost.enabled=false --set-json 'agentHost.configToml="http_addr = \"x\"\n"'
```

- [ ] **Step 2: Run and see it fail.**
  `/bin/bash charts/paigasus/tests/refusals.sh --set ingress.host=console.example.test`
  Expected: rc 1; each `expect_fail` row from `agentHost a string` on prints `FAIL [...]: rendered, expected a refusal` (or a Go template error for `agentHost a string`).

- [ ] **Step 3: Implement `_agent-host.tpl`.** Bodies for the non-obvious parts:

```gotemplate
{{- define "paigasus.agentHostInto" -}}
{{- $root := index . 0 -}}
{{- $out := index . 1 -}}
{{- $a := $root.Values.agentHost | default dict -}}
{{- $_ := set $out "v" (ternary $a dict (kindIs "map" $a)) -}}
{{- end -}}

{{- define "paigasus.agentHostEnabled" -}}
{{- $o := dict -}}{{- include "paigasus.agentHostInto" (list . $o) -}}
{{- if dig "enabled" false $o.v -}}true{{- end -}}
{{- end -}}

{{- define "paigasus.agentHostConfig" -}}
{{- $root := index . 0 -}}{{- $out := index . 1 -}}
{{- $o := dict -}}{{- include "paigasus.agentHostInto" (list $root $o) -}}
{{- $raw := dig "configToml" "" $o.v -}}
{{- $_ := set $out "raw" $raw -}}
{{- $_ := set $out "cfg" (ternary (fromToml $raw) dict (kindIs "string" $raw)) -}}
{{- end -}}
```

  `paigasus.validateAgentHost` order:
  - R0 (always): `.Values.agentHost` is neither nil nor a map → `agentHost must be a map`. Each of `enabled`, `metrics.serviceMonitor.enabled`, `metrics.prometheusRule.enabled` read with `dig` must be `kindIs "bool"` or `kindIs "invalid"` → `<path> must be true or false (a boolean), got <kind> <value>; a quoted "false" is a string and is true`.
  - Stop here when `paigasus.agentHostEnabled` is empty.
  - R1: `dig "database" "existingSecret" "" $a` empty → `agentHost.database.existingSecret is required when agentHost.enabled is true; it must hold key "database-url", the DSN of the agent host's OWN database (not postgres.existingSecret)`.
  - R2: not `kindIs "string"` → `agentHost.configToml must be a string`; empty after `trim` → `agentHost.configToml is required when agentHost.enabled is true`; `hasKey $cfg "Error"` → `agentHost.configToml is not valid TOML: <the Error value>`.
  - R3: `hasKey $cfg "http_addr"` → `agentHost.configToml sets http_addr; the chart sets AGENT_HOST_HTTP_ADDR, which overrides it in silence. Remove the key`. The same for `database_url`, with `… and a DSN in a ConfigMap leaks its password. Use agentHost.database.existingSecret`.
  - R4: for each pair in `(list (list "nats" "url") (list "permissions" "decisions" "url") (list "gateway" "base_url") (list "iam" "grpc_addr") (list "memory" "s3" "endpoint"))`, walk `$cfg` with a `range` over the keys (each step requires `kindIs "map"`). When the value matches the regex below → `agentHost.configToml: <dotted key> holds a user name or a password. A ConfigMap is no place for a secret: use a *_file key and agentHost.secretFiles`.

```gotemplate
{{- if regexMatch "^[A-Za-z][A-Za-z0-9+.-]*://[^/?#]*@" ($v | toString) -}}
```

  - R5: `include "paigasus.agentHostServiceMonitorEnabled"` and (`dig "metrics" "addr" "" $cfg` non-empty → `… sets metrics.addr; /metrics then leaves port 8086, so the ServiceMonitor scrapes nothing`), or (`dig "metrics" "enabled" true $cfg` is `false` → `… sets metrics.enabled = false; …`).
  - R6: when `dig "gateway" "apiKeySecret" "" $a` is set: `dig "gateway" "api_key_file" "" $cfg` non-empty → `agentHost.gateway.apiKeySecret is set, and agentHost.configToml also sets gateway.api_key_file; the chart's AGENT_HOST_GATEWAY__API_KEY_FILE overrides it in silence`; no `gateway.base_url` → `… and agentHost.configToml has no gateway.base_url; the agent host refuses a key with no gateway`; `index $cfg "models"` not a non-empty slice → `… and agentHost.configToml has no [[models]] entry; the agent host refuses [gateway] with no model`.
  - R7 arithmetic (the value from a values file is `float64`, from `--set` `int64`, from `fromToml` `int64`; `int` normalizes all three):

```gotemplate
{{- $send := int (dig "outbox" "send_timeout_secs" 30 $cfg) -}}
{{- $grace := int (dig "terminationGracePeriodSeconds" 60 $a) -}}
{{- $floor := add $send 12 -}}
{{- if le $grace $floor -}}
{{- fail (printf "agentHost.terminationGracePeriodSeconds is %d: it must be more than outbox.send_timeout_secs + 12 (%d s), or a pod stop cuts off the outbox drain" $grace $floor) -}}
{{- end -}}
```

  - R8: `secretFiles` (default `list`) not `kindIs "slice"` → `agentHost.secretFiles must be a list`. For each entry `$i`: not a map, or any of `name`, `secretName`, `key` empty → `agentHost.secretFiles[<i>] needs name, secretName and key`; `name` fails `^[a-z0-9]([-a-z0-9]*[a-z0-9])?$` or is longer than 56 characters (the volume name `secret-<name>` must fit 63) → `agentHost.secretFiles[<i>].name "<name>" is not a DNS-1123 label of at most 56 characters`; `name` is `gateway` → `… is reserved for agentHost.gateway.apiKeySecret`; a seen name → `agentHost.secretFiles[<i>].name "<name>" is already used by agentHost.secretFiles[<j>]`.
  - The `dig` defaults in every helper equal the `values.yaml` defaults (60, 1, `false`, `""`), so an `agentHost: null` release reads the same values as a fresh one.

  `_helpers.tpl`: after `{{- include "paigasus.validateHttpRoute" . -}}` add `{{- include "paigasus.validateAgentHost" . -}}`. Re-sync both fixtures:
  `cp charts/paigasus/templates/_helpers.tpl ci/helm-render/fixtures/slug-mirror/templates/_helpers.tpl`, then apply its mutation again (line 9 `iam gateway billing`).
  `cp charts/paigasus/templates/_helpers.tpl ci/helm-render/fixtures/zones-omits-enabled/templates/_helpers.tpl`, then apply its two-line mutation again in `paigasus.zoneMapJson`.
  Verify: `diff charts/paigasus/templates/_helpers.tpl ci/helm-render/fixtures/slug-mirror/templates/_helpers.tpl` shows only line 9; the other diff shows only the `zoneMapJson` lines.

- [ ] **Step 4: Run and see it pass.**
  - `/bin/bash charts/paigasus/tests/refusals.sh --set ingress.host=console.example.test` → `== chart refusals OK ==`.
  - `/bin/bash charts/paigasus/tests/render.sh` WITHOUT `--update` → exactly five `ok` lines (Review Focus 1).
  - `/bin/bash ci/helm-render/run.sh --negative-control` → seven `negative-control OK` lines, none `INCONCLUSIVE`.
  - `/bin/bash ci/helm-render/run.sh` → all checks pass (all chart scripts included).

- [ ] **Step 5: Prove two rows bite.** (a) Delete the R7 `fail` line: the row `R7 grace equal to the floor` fails. (b) Change `ternary $a dict (kindIs "map" $a)` to `$a`: the row `agentHost a string` fails with a Go error, not the refusal text. Apply each fix again.

- [ ] **Step 6: Commit.**

```bash
git add charts/paigasus/templates/_agent-host.tpl charts/paigasus/templates/_helpers.tpl \
  ci/helm-render/fixtures/slug-mirror/templates/_helpers.tpl \
  ci/helm-render/fixtures/zones-omits-enabled/templates/_helpers.tpl charts/paigasus/tests/refusals.sh
git commit -m "feat(repo): read agentHost safely and refuse its unsafe values (SMA-911)" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 7: The ConfigMap, the Deployment and the Service; the golden case; the 8c fallback

**Files:**
- Create: `charts/paigasus/templates/agent-host-configmap.yaml`, `agent-host-deployment.yaml`, `agent-host-service.yaml`
- Create: `charts/paigasus/tests/agent-host/values.yaml` (the golden values FILE), `charts/paigasus/tests/golden/agent-host.yaml` (by `render.sh --update`)
- Modify: `charts/paigasus/tests/render.sh` (a new `render_one "agent-host"` after line 82)
- Modify: `charts/paigasus/tests/names.sh` (the four `check` lines), `charts/paigasus/tests/maps.sh` (a new `agent_host_projection` function and its calls)
- Modify: `ci/helm-render/helm_render.py` (a new `FALLBACK_8C_ARGS` after `CLEARED_TAGS`; `check8c` 946-980; `run_checks` line 1046; `self_test` 8c rows near 1430-1458), and the row 8c line of `ci/helm-render/README.md` (line 43)

**Interfaces:**
- Consumes: the Task 6 helpers; the fixture of Task 5.
- Produces: the objects `Deployment`, `Service`, `ConfigMap` named `<paigasus.name (list $ "agent-host")>` (ConfigMap: suffix `agent-host-config`); pod labels from `paigasus.agentHostLabels`; port `http` 8086; `FALLBACK_8C_ARGS`.

- [ ] **Step 1: Write the failing tests.**
  - `tests/agent-host/values.yaml` (SPDX header): `zones.gateway.enabled: false`; `agentHost.enabled: true`; `database.existingSecret: paigasus-agent-host-db`; `gateway.apiKeySecret: paigasus-agent-host-gateway-key`; `secretFiles: [{name: outbox-key, secretName: paigasus-agent-host-outbox, key: secret-key}]`; `secretsVersion: "1"`; `resources.requests: {cpu: 100m, memory: 128Mi}`; `metrics.serviceMonitor: {enabled: true, interval: 30s, additionalLabels: {release: prom}}`; `metrics.prometheusRule: {enabled: true, additionalLabels: {release: prom}}`.
  - `render.sh`:

```bash
# SMA-911. A byte pin of the agent host. A values FILE, not --set only: a values file gives
# float64 numbers and --set gives int64 (spec 5.6). configToml is the file that the crate test
# the_chart_golden_config_boots parses.
render_one "agent-host" -f "$HERE/agent-host/values.yaml" \
  --set-file "agentHost.configToml=$HERE/agent-host/agent-host.toml"
```

  - `names.sh`: `AH=(-f "$HERE/agent-host/values.yaml" --set-file "agentHost.configToml=$HERE/agent-host/agent-host.toml")`, and append `"${AH[@]}"` to each of the four `check` lines. Their own `--set zones.gateway.enabled=true` wins over the values file, because `--set` always overrides `-f`.
  - `maps.sh`: `agent_host_projection <label> <args…>` renders and runs one Python block that asserts:
    1. exactly one `Deployment`, one `Service` and one `ConfigMap` whose name ends in `-agent-host` / `-agent-host-config`;
    2. the Service selector equals the Deployment's pod labels `{app.kubernetes.io/name: agent-host, app.kubernetes.io/instance: t}`, and no other Deployment's pod labels contain that selector;
    3. the container port `http` is 8086, the Service port `http` targets `http`, `AGENT_HOST_HTTP_ADDR` is `0.0.0.0:8086`, and the three probes use port `http`;
    4. `data["agent-host.toml"]` equals the bytes of `$HERE/agent-host/agent-host.toml` (read in Python);
    5. `workingDir` equals the ConfigMap mount path, and no secret mount path starts with the workingDir;
    6. `strategy.type == "Recreate"`, `terminationGracePeriodSeconds == 60` (an int, not 60.0), and pod `securityContext` holds `runAsUser 65532`, `runAsGroup 65532`, `runAsNonRoot true`;
    7. a second render with `--set agentHost=null` holds no object whose name contains `agent-host`.
    Call it as `agent_host_projection "agent host" -f "$HERE/agent-host/values.yaml" --set-file "agentHost.configToml=$HERE/agent-host/agent-host.toml"`.
  - `helm_render.py` self-test, next to the 8c rows:

```python
    reg8c_vp = {**reg, "agent-host": {"kind": "cargo", "version_file": "a", "ghcr": "repo/agent-host",
                                      "values_path": "agentHost"}}
    tags_vp = tags8c | {"paigasus-agent-host-v0.1.0"}
    fallback_vp = copy.deepcopy(fallback)
    fallback_vp.append({"kind": "Deployment", "metadata": {"name": "r-agent-host"},
                        "spec": {"template": {"spec": {"containers": [{"name": "agent-host", "image": "repo/agent-host:0.1.0"}]}}}})
    expect("check8c a values_path chain renders in the fallback", [check8c("0.1.0", reg8c_vp, tags_vp, fallback_vp)], passing=r8c)
    expect_detail("check8c a values_path chain renders no image in the fallback",
                  check8c("0.1.0", reg8c_vp, tags_vp, fallback), "agent-host")
```

- [ ] **Step 2: Run and see it fail.**
  - `/bin/bash charts/paigasus/tests/render.sh` → `FAIL [agent-host]: no golden file`, and the five other rows `ok`.
  - `/bin/bash charts/paigasus/tests/maps.sh --set ingress.host=console.example.test` → `FAIL [agent host]` (no Deployment).
  - `/bin/bash ci/helm-render/run.sh --self-test` → `check8c a values_path chain renders no image in the fallback` fails (no rule yet).

- [ ] **Step 3: Implement the templates.** Each file: line 1 the SPDX comment, line 2 `{{- include "paigasus.validate" . -}}`, then `{{- if include "paigasus.agentHostEnabled" . }}` with every comment inside it.
  - ConfigMap: `data:` → `agent-host.toml: |` then `{{- $c.raw | nindent 4 }}` (`$c` from `paigasus.agentHostConfig`). Never `toToml`, never `tpl`.
  - Deployment: `replicas` (`int`, default 1); `strategy: {type: Recreate}`; `selector.matchLabels` and pod labels from `paigasus.agentHostLabels`; pod annotations `checksum/agent-host-config: {{ $c.raw | sha256sum }}` and `checksum/agent-host-secrets: {{ toString (dig "secretsVersion" "" $a) | sha256sum }}`; `terminationGracePeriodSeconds: {{ int (dig "terminationGracePeriodSeconds" 60 $a) }}`; pod `securityContext` `runAsUser: 65532`, `runAsGroup: 65532`, `runAsNonRoot: true`; container `securityContext.allowPrivilegeEscalation: false`; `image: "{{ repository }}:{{ tag | default .Chart.AppVersion }}"`; `workingDir: /etc/paigasus/agent-host`; env `AGENT_HOST_DATABASE_URL` (`secretKeyRef` name = `database.existingSecret`, key `database-url`), `AGENT_HOST_HTTP_ADDR: "0.0.0.0:8086"`, and, only with `gateway.apiKeySecret`, `AGENT_HOST_GATEWAY__API_KEY_FILE: /etc/paigasus/agent-host-secrets/gateway/api-key`; port `http` 8086; probes on port `http`: startup `/healthz` (`periodSeconds: 5`, `failureThreshold: 30`, so 150 s cover the default `migration.lock_wait_secs` of 120 s), liveness `/healthz` (`periodSeconds: 20`), readiness `/readyz` (`periodSeconds: 10`, `failureThreshold: 3`); `resources` with `toYaml` when non-empty; volumes `config` (the ConfigMap), `secret-gateway` (Secret, `items: [{key: api-key, path: api-key}]`), `secret-<name>` per `secretFiles` entry (`items: [{key: <key>, path: <key>}]`); mounts `config` at `/etc/paigasus/agent-host` read-only, `secret-gateway` at `/etc/paigasus/agent-host-secrets/gateway`, `secret-<name>` at `/etc/paigasus/agent-host-secrets/<name>`, all read-only.
  - Service: `metadata.labels` from `paigasus.agentHostLabels`; `type: ClusterIP`; selector = the same labels; port `http` 8086 `targetPort: http`.
  - `helm_render.py`:

```python
# Row 8c (SMA-911): the fallback render also enables the agent host with its tag cleared, so an
# empty agentHost.image.tag is proven to resolve to <repository>:<appVersion>. Local to row 8c:
# row 3b keeps CLEARED_TAGS.
FALLBACK_8C_ARGS = (*CLEARED_TAGS,
    "--set", "agentHost.enabled=true",
    "--set", "agentHost.database.existingSecret=paigasus-agent-host-db",
    "--set-json", 'agentHost.configToml="log_level = \\"info\\"\\n"',
    "--set", "agentHost.image.tag=")
```

    `run_checks`: the 8c fallback render uses `FALLBACK_8C_ARGS`. `check8c`: after the tag loop, for each registry key whose entry has `values_path`, require one container image in `fallback_docs` that starts with `f"{entry['ghcr']}:"`; else the problem `f"chain {key}: the empty-tag render holds no {entry['ghcr']} image. Enable it in FALLBACK_8C_ARGS"`.

- [ ] **Step 4: Run and see the new case only.** `/bin/bash charts/paigasus/tests/render.sh` (no `--update`) → five `ok` rows and only `FAIL [agent-host]: no golden file`. Then `/bin/bash charts/paigasus/tests/render.sh --update` and read `golden/agent-host.yaml` by eye: `max_output_tokens = 4096` (not `4096.0`), `terminationGracePeriodSeconds: 60`, `strategy` `Recreate`, the two checksums, no Secret value, and no object for the ServiceMonitor or the PrometheusRule yet.

- [ ] **Step 5: Run and see every check pass.**
  - `/bin/bash charts/paigasus/tests/render.sh` → six `ok` lines. `git diff --stat charts/paigasus/tests/golden/` lists only the new file (Review Focus 1).
  - `/bin/bash charts/paigasus/tests/names.sh --set ingress.host=console.example.test` → four `ok` rows; the 53-char row stays within 63 characters.
  - `/bin/bash charts/paigasus/tests/maps.sh --set ingress.host=console.example.test` → the agent-host rows `ok`.
  - `/bin/bash charts/paigasus/tests/refusals.sh --set ingress.host=console.example.test` → OK.
  - `/bin/bash ci/helm-render/run.sh --self-test`, `--negative-control`, and the real run → all pass. Row 8c now renders `ghcr.io/smk1085/paigasus-agent-host:0.4.0` in the fallback. Rows 2 and 8b are unchanged (the agent host is off in their renders; `RENDERED_IMAGES` stays 3).
  - `/opt/homebrew/bin/bash ci/ruff/run.sh` → passes.

- [ ] **Step 6: Prove two tests bite.** (a) Change `int (dig "terminationGracePeriodSeconds" …)` to a plain `dig`: `render.sh` reports a golden diff `60.0`, and `maps.sh` item 6 fails. (b) Remove the `"--set", "agentHost.enabled=true",` pair from `FALLBACK_8C_ARGS`: the real run fails `[8c chart-app-version]` with `holds no ghcr.io/smk1085/paigasus-agent-host image`. Apply each fix again.

- [ ] **Step 7: Commit.**

```bash
git add charts/paigasus/templates/agent-host-configmap.yaml charts/paigasus/templates/agent-host-deployment.yaml \
  charts/paigasus/templates/agent-host-service.yaml charts/paigasus/tests/agent-host/values.yaml \
  charts/paigasus/tests/golden/agent-host.yaml charts/paigasus/tests/render.sh charts/paigasus/tests/names.sh \
  charts/paigasus/tests/maps.sh ci/helm-render/helm_render.py ci/helm-render/README.md
git commit -m "feat(repo): deploy the agent host from the chart's agentHost block (SMA-911)" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 8: The ServiceMonitor and the PrometheusRule

**Files:**
- Create: `charts/paigasus/templates/agent-host-servicemonitor.yaml`, `charts/paigasus/templates/agent-host-prometheusrule.yaml`
- Modify: `charts/paigasus/tests/golden/agent-host.yaml` (re-baseline), `charts/paigasus/tests/maps.sh` (`agent_host_projection` items 8 and 9), `charts/paigasus/tests/refusals.sh` (two rows)

**Interfaces:**
- Consumes: `paigasus.agentHostServiceMonitorEnabled`, `paigasus.agentHostPrometheusRuleEnabled`, `paigasus.agentHostLabels`, `charts/paigasus/files/agent-host.rules.yml` (Task 1).
- Produces: `ServiceMonitor` and `PrometheusRule` (`monitoring.coreos.com/v1`), both named `<paigasus.name (list $ "agent-host")>`.

- [ ] **Step 1: Write the failing tests.**
  - `maps.sh` `agent_host_projection` item 8: exactly one `ServiceMonitor`; its `spec.selector.matchLabels` is a subset of the labels of exactly ONE rendered Service, and that Service's name ends in `-agent-host`; `endpoints == [{"port": "http", "path": "/metrics", "interval": "30s"}]`; `metadata.labels.release == "prom"`.
  - Item 9: exactly one `PrometheusRule`; `spec.groups[0].name == "agent-host"`; five rules; the alert names equal the five `alert:` names of `ops/observability/prometheus/rules/agent-host.rules.yml` (parsed in Python); at least one `summary` holds the literal text `{{ $labels.instance }}` (spec A3); `metadata.labels.release == "prom"`.
  - `refusals.sh`: `expect_render "ServiceMonitor and PrometheusRule on" "${AH[@]}" --set agentHost.metrics.serviceMonitor.enabled=true --set agentHost.metrics.prometheusRule.enabled=true`, and `expect_render "PrometheusRule on, agent host off" --set agentHost.metrics.prometheusRule.enabled=true` (it renders nothing: every object needs `agentHost.enabled`).

- [ ] **Step 2: Run and see it fail.** `/bin/bash charts/paigasus/tests/maps.sh --set ingress.host=console.example.test` → items 8 and 9 fail (no such objects).

- [ ] **Step 3: Implement.** Both templates open with `{{- if and (include "paigasus.agentHostEnabled" .) (include "paigasus.agentHost<X>Enabled" .) }}`.
  - ServiceMonitor: `metadata.labels` = the agent-host labels merged with `additionalLabels` (`toYaml`); `spec.selector.matchLabels` = the agent-host labels; `endpoints: - port: http`, `path: /metrics`, and `interval:` only when the value is non-empty.
  - PrometheusRule: `metadata.labels` = the agent-host labels merged with `additionalLabels`; then exactly:

```gotemplate
spec:
{{- .Files.Get "files/agent-host.rules.yml" | nindent 2 }}
```

    No `tpl`. The SPDX comment and `groups:` of the file land under `spec:`. Measured on helm 4.3.2 in a scratch chart: the output keeps `{{ $labels.instance }}` as text.

- [ ] **Step 4: Run and re-baseline.** `/bin/bash charts/paigasus/tests/render.sh` → only `FAIL [agent-host]` differs, and the diff adds only the two new objects. Then `render.sh --update`. Then:
  - `/bin/bash charts/paigasus/tests/render.sh` → six `ok`; `git diff --stat charts/paigasus/tests/golden/` lists only `agent-host.yaml`.
  - `maps.sh`, `names.sh`, `refusals.sh` (each with `--set ingress.host=console.example.test`) → OK.
  - `/bin/bash ci/helm-render/run.sh` → all checks pass.
  - `cd rs && cargo nextest run --locked --no-tests=pass -p paigasus-observability --test drift` → passes.

- [ ] **Step 5: Prove item 8 bites.** Change the Service template's `app.kubernetes.io/name` label to `agent-hostx`: item 8 fails (`matches 0 Services`). Apply the fix again.

- [ ] **Step 6: Commit.**

```bash
git add charts/paigasus/templates/agent-host-servicemonitor.yaml charts/paigasus/templates/agent-host-prometheusrule.yaml \
  charts/paigasus/tests/golden/agent-host.yaml charts/paigasus/tests/maps.sh charts/paigasus/tests/refusals.sh
git commit -m "feat(repo): add the agent-host ServiceMonitor and PrometheusRule to the chart (SMA-911)" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 9: Docs and the full verification

**Files:**
- Modify: `docs/ops/RUNBOOK-agent-host.md` (a new `## 6. Deploy with the Helm chart` after `## 5. Traces`; no existing heading changes, so no alert anchor moves)
- Modify: `charts/paigasus/README.md` (a new `## The agent host (agentHost)` before `## The default image tags`; the refusals list gets R0 to R8; `## The golden files` gets the sixth case)
- Modify: `docs/ops/RUNBOOK-chart.md` (section 1 and section 2: a pointer to the runbook section and the chart README)
- Modify: `charts/CLAUDE.md` (three rules)
- Modify: `docs/superpowers/specs/2026-12-07-sma-798-agent-host-observability-design.md` section 9 (the follow-ups)

**Interfaces:**
- Consumes: everything above.
- Produces: no code.

- [ ] **Step 1: The runbook section** covers, in STE: the values of spec 5.3; the database Secret (key `database-url`, the agent host's OWN database); `gateway.apiKeySecret` and `secretFiles` with their mount paths; "no secret in `configToml`" and the refusals R3 and R4; the worker prerequisites of spec 5.8 (own Postgres, NATS identities, an IAM gRPC endpoint over TLS, a gateway over `https`; the chart's own IAM has no TLS gRPC listener); worker off gives three of the five alerts; the two Prometheus objects need the Prometheus Operator CRDs, and an install without them fails with the API server's message; one release per cluster for the PrometheusRule (the rules aggregate `by (job)` with no namespace); `runbook_url` is a repo-relative path; `secretsVersion` after an in-place Secret rotation; rollback with `helm rollback`, and a migration does not roll back (see "Rollback" in the crate README).
- [ ] **Step 2: `charts/CLAUDE.md`** gets: (1) `files/agent-host.rules.yml` must stay byte-equal to `ops/observability/prometheus/rules/agent-host.rules.yml` (`repo:observability-drift`); a rule change touches three files: the source, the copy and `tests/golden/agent-host.yaml`. (2) `agentHost` is not a zone; row 8a reads its image through `values_path` in `ci/images/chains.toml`. (3) The agent-host refusals live in `templates/_agent-host.tpl`; read `agentHost` only through `paigasus.agentHostInto`; `configToml` is raw TOML, never `toToml` (it writes `4096` as `4096.0`).
- [ ] **Step 3: Parent spec section 9** gets two follow-ups: the agent host in the kind e2e (keep the existing line), and a TLS gRPC listener for the chart's IAM backend (SMA-911 spec 5.8).
- [ ] **Step 4: Check the docs gates.**
  `cd rs && cargo nextest run --locked --no-tests=pass -p paigasus-observability --test drift` → passes (the anchor test reads every `RUNBOOK-*.md`; `## 6. Deploy with the Helm chart` adds a heading and moves none). No new file names the moon CI report file, so `repo:actionlint` check 12 needs no marker.
- [ ] **Step 5: Commit.**

```bash
git add docs/ops/RUNBOOK-agent-host.md charts/paigasus/README.md docs/ops/RUNBOOK-chart.md charts/CLAUDE.md \
  docs/superpowers/specs/2026-12-07-sma-798-agent-host-observability-design.md
git commit -m "docs(repo): document the agent host in the Helm chart (SMA-911)" \
  -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```
- [ ] **Step 6: The full gate graph.** Run the command between the `ci-targets` markers of the root `CLAUDE.md`, with system bash first on `PATH` for `repo:affected-smoke` (use a shim directory that holds only a `bash` link to `/bin/bash`; do not prepend `/bin`):

```bash
moon ci :build :test :lint :fmt :deny :osv :machete :actionlint :typecheck :breaking \
  :affected-smoke :parity-corpus-drift :next-env-drift :wasm-getrandom-free \
  :redis-connect-single-site :iam-docker-policy-single-site :error-code-single-site \
  :http-extractor-envelope :input-liveness :promtool :observability-drift \
  :nats-permissions :release-parity :release-parity-py :release-parity-ts \
  :publish-metadata :version-lockstep :workflow-credentials :pyo3-stub-drift :ruff-ci \
  :next-public-free :helm-render :moon-diagnosis-exec :wasm-lockstep :test-e2e \
  --base origin/main --include-relations
```

  Then re-run the gates that need the other bash directly, and read those results instead of the `moon ci` verdict for them:
  `/opt/homebrew/bin/bash ci/ruff/run.sh`, `/opt/homebrew/bin/bash ci/next-public/run.sh`, `/opt/homebrew/bin/bash ci/publish-metadata/run.sh`, `/opt/homebrew/bin/bash ci/version-lockstep/run.sh`, `/opt/homebrew/bin/bash ops/nats/check-subjects.sh`.
  `repo:actionlint`: `/opt/homebrew/bin/bash ci/actionlint/run.sh` only when its preflight reports a pipe of 8192 bytes or more; else run it in `docker run ubuntu:24.04` or leave the verdict to CI.
  Expected: every target passes. `repo:helm-render` row 8c passes because `UNRELEASED_CHAINS` lists `agent-host`. If a target fails, follow the root `CLAUDE.md` diagnosis procedure, Step 0 first.

- [ ] **Step 7: Record the post-merge sequence** in the PR description (spec 5.1 "Consequence at merge"): `release.yml` plans `paigasus-agent-host-v0.4.0`; Sven creates the Docker Hub repository before the approval; after the first push, Sven sets the GHCR package public; the next PR removes `UNRELEASED_CHAINS["agent-host"]` and restores the "must ship empty" self-test assertion at once.
