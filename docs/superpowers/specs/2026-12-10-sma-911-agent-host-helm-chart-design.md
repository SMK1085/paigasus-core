# SMA-911 — The agent host in the Helm chart, with ServiceMonitor and PrometheusRule

- Linear: [SMA-911](https://linear.app/smaschek/issue/SMA-911/agent-host-in-the-helm-chart-with-servicemonitor-and-prometheusrule)
- Parent: SMA-798. Parent spec: `docs/superpowers/specs/2026-12-07-sma-798-agent-host-observability-design.md`,
  section 6A (approved on 2026-12-08). This document records the facts that the survey of
  2026-12-10 found, and the decisions that section 6A left to the builder. Section 9 lists the
  two places where this document changes section 6A, and why.
- Date: 2026-12-10
- Status: approved on 2026-12-10 (revision 2, after the spec challenge)

## 1. Intent

An operator must be able to deploy the agent host with the Helm chart, and get the agent-host
alerts as a `PrometheusRule`. This is "done when" item 4 of the parent spec. Today no release
chain publishes the agent-host image, and the chart does not know the agent host.

## 2. Goals, non-goals, anti-goals

Goals:

- G1. A release chain `agent-host` publishes `ghcr.io/smk1085/paigasus-agent-host` and
  `docker.io/smaschek/paigasus-agent-host`, with the same gates as the four chains that exist.
- G2. `charts/paigasus` deploys the agent host from a top-level `agentHost` block. The block is
  off by default.
- G3. An optional `ServiceMonitor` and an optional `PrometheusRule`. The rule groups come from a
  chart copy of `agent-host.rules.yml`. A drift check keeps the copy byte-equal to the source.
- G4. A golden case, refusal tests and a runbook section "Deploy with the Helm chart".

Non-goals:

- The kind e2e does not deploy the agent host (parent 6A.4). See 5.6 for the reason and for the
  tests that take its place.
- The chart does not model each agent-host config key. The operator writes the TOML.
- The chart does not deploy Postgres, NATS, the CRDs of the Prometheus Operator, or a Grafana
  dashboard.
- The chart does not give its own IAM a TLS gRPC listener. See 5.8.
- No `.Capabilities.APIVersions` guard. When an operator enables a Prometheus object without the
  CRDs, the install fails with the API server's message. A guard that skips the object in silence
  would hide a missing alert.

Anti-goals (a failure even if it works):

- A1. Any byte change to the five existing goldens.
- A2. A second source of truth for the alert rules.
- A3. A template that sends the rules file through `tpl`. The rules contain
  `{{ $labels.instance }}`, which Helm must not evaluate.
- A4. A chart transport that changes the type of a config value. MEASURED on helm 4.3.2:
  `toToml` writes `4096` from a values file as `4096.0`, and the agent host refuses a float for
  an integer field.
- A5. A secret in a ConfigMap.

## 3. Facts from the survey (2026-12-10)

- The crate is `rs/crates/services/paigasus-agent-host`, version `0.0.0`, `publish = false`.
  `CHANGELOG.md` holds only `## [Unreleased]`. `rs/release-plz.toml` already has a stanza with
  `release = false`. The release tag comes from the `tag-<key>` job in `release.yml`, as for iam
  and gateway. release-plz, `repo:version-lockstep` and `repo:publish-metadata` do not react to a
  version bump of this crate.
- `release_plan.py` reads version `0.0.0` as "skip". Row 8a rejects `0.0.0`.
- The four chains and the chart `appVersion` are all at `0.4.0`. Row 8c requires the tag
  `paigasus-<key>-v<appVersion>` for every chain that is not in `UNRELEASED_CHAINS`.
- `ci/images/run.sh` already knows `agent-host` (`crate_for`, `kind_for_key`, `smoke_agent_host`).
  `build-oci` refuses it on purpose, with the message "no release chain (SMA-786)".
- `images.yml` builds and smokes the agent host in a separate step "no release chain, SMA-786".
- `helm_render.py`:
  - Row 8a maps a chain key to `zones.<key>.backend.image` (`chain_zone_role`). For `agent-host`
    that path does not exist.
  - `UNRELEASED_CHAINS` is empty. The self-test fails when it is not empty.
  - `RENDERED_IMAGES = 3` counts the images of the iam+gateway render.
  - The 8c fallback render covers only iam and gateway (`CLEARED_TAGS`).
- `repo:helm-render` has the four version files as moon inputs. The pin
  `SELF_TASK_EXPECTED_GLOBS["helm-render"]` in `ci/affected-graph/ci_targets.py` mirrors them.
- `release_guard.py`: `CHAIN_APPROVALS` drives V16. The self-test fixture `_OK_CONSOLE_MAIN` holds
  only four chains, and `_v16_registry_agreement.healthy()` loops over `CHAIN_APPROVALS`.
- `ci/release-plan/run.sh` holds hard-coded four-key lists and a line count ("nine lines").
- The agent host reads `agent-host.toml` from its working directory. No env var names another
  path. The final image stage has no `WORKDIR`, so the working directory is `/`. The image runs as
  `65532:65532`.
- The env prefix is `AGENT_HOST_`, with `__` for nesting. Env overrides the file.
- No config field is a float (`config.rs` has no `f32` or `f64`).
- `/healthz`, `/readyz` and `/metrics` are on port 8086. `/metrics` moves to a separate listener
  when `metrics.addr` is set, and is absent when `metrics.enabled` is false.
- The agent-host README requires a `Recreate` rollout across migrations, and a grace period longer
  than the outbox drain (`outbox.send_timeout_secs` + 12 s, 42 s with the defaults).
- `*_file` keys are read once at boot.
- `agent-host.rules.yml` starts with an SPDX comment, then `groups:`. It has one group,
  `agent-host`, with five alerts. No expression names a `job` value. Two `summary` annotations
  contain `{{ $labels.instance }}`. The `runbook_url` values are repo-relative paths.
- The inbox sampler runs only with the worker. So with the worker off, the two sampler alerts
  (`AgentHostInboxOldestPendingAge`, `AgentHostInboxSamplerStale`) cannot fire.
- `repo:observability-drift` is `cargo nextest … -p paigasus-observability --test drift`. Its
  inputs include `ops/observability/prometheus/rules/**/*` but not `charts/`.
- No file in the repository uses `ServiceMonitor`, `PrometheusRule` or `.Files.Get` today.
- MEASURED on helm 4.3.2: `fromToml` parses a TOML string into a map with integer types. On a
  parse error it returns a map with one key, `Error`.
- `release.yml` runs on a push to `main`. `images-build-<key>` runs at once; the publish jobs wait
  for the `release-approval` environment.

## 4. Approaches

The parent spec chose the main approach (6A.2: the agent host is its own block, not a zone).
Three builder questions had real alternatives.

**Config transport.**

- (a) A free map `agentHost.config`, rendered with `toToml`. **Rejected.** It breaks every
  integer key (A4). A regex that removes `.0` depends on "no float field" staying true, and
  inline arrays make it fragile.
- (b) A raw TOML string `agentHost.configToml`, rendered byte for byte. The chart parses it with
  `fromToml` only to validate it. **Chosen.** No type changes. The operator can copy
  `agent-host.toml.example`. The cost: a values overlay cannot merge one key into the TOML; the
  operator replaces the whole string.
- (c) A JSON provider in the agent host's figment chain. Rejected: it changes the binary for a
  chart concern.

**Drift check location.**

- (a) `repo:observability-drift`, a new test in `drift.rs`. **Chosen.** The gate already owns
  the rules files. The check is a few lines of Rust.
- (b) `repo:helm-render`, a new row. It needs a row label, an `EXPECTED_ROW_LABELS` entry, a
  negative control and a new input. More machinery for the same check.

**Config file location.**

- (a) Mount the ConfigMap as a directory at `/etc/paigasus/agent-host`, and set the pod's
  `workingDir` to that directory. **Chosen.** The ConfigMap updates in place.
- (b) A `subPath` mount at `/agent-host.toml`. A `subPath` mount never sees a ConfigMap update.

## 5. Design

### 5.1 Release chain

Follow the `ci/images/chains.toml` header, plus the three steps that the header does not list
(items 7, 8 and 10 below). The header gets those three steps too.

1. `chains.toml`: `[chain.agent-host]`, `kind = "cargo"`, the version file and changelog of the
   crate, `ghcr = "ghcr.io/smk1085/paigasus-agent-host"`,
   `hub = "docker.io/smaschek/paigasus-agent-host"`, and `values_path = "agentHost"` (5.2). The
   header line must be bare.
2. The crate version goes from `0.0.0` to **`0.4.0`**, the same as the four chains and the chart
   `appVersion` (section 9, change C1). `CHANGELOG.md`: the `[Unreleased]` contents move under
   `## [0.4.0] - <date>` (actionlint check 11). `rs/Cargo.lock` follows.
3. `ci/images/run.sh`: remove the `build-oci` refusal and its comment. Add `agent-host` to the
   usage text.
4. `images.yml`: build, load, smoke and SBOM the agent host on the OCI path, as for iam and
   gateway. Remove the separate "no release chain" step, so that the image builds once.
5. `release.yml`: the plan outputs `skip_agent-host` and `version_agent-host`, and four jobs
   copied from the gateway chain: `images-build-agent-host`, `approve-images-agent-host`,
   `publish-images-agent-host`, `tag-agent-host`.
6. `release_guard.py`: `CHAIN_APPROVALS["agent-host"] = "approve-images-agent-host"`.
7. `release_guard.py` self-test: the fixture `_OK_CONSOLE_MAIN` gets the agent-host chain (the
   four jobs, `env.SERVICE`, the two plan outputs). Fix the stale "four chains" comments.
8. `moon.yml` `repo:helm-render` inputs: add `rs/crates/services/paigasus-agent-host/Cargo.toml`.
   `ci_targets.py` `SELF_TASK_EXPECTED_GLOBS["helm-render"]` gets the same line, in the same
   commit.
9. `helm_render.py`: `UNRELEASED_CHAINS["agent-host"]` with a reason, until the first release.
   The self-test assertion "must ship empty" changes to "every listed key is a chain key and has a
   non-empty reason". Row 8c fails when a listed key has a tag. After `paigasus-agent-host-v0.4.0`
   exists, the PR that removes the entry also restores "must ship empty".
10. `ci/release-plan/run.sh`: the hard-coded key lists and the line count get the fifth key.
    `ci/release-plan/README.md` follows.
11. Docs: `.github/CLAUDE.md` (the chain list) and `docs/ops/RUNBOOK-containers.md` (the
    first-release steps).

**Consequence at merge:** `release.yml` plans `paigasus-agent-host-v0.4.0` on the push to `main`.
`images-build-agent-host` runs at once. The publish waits for approval. Before approval, Sven must
create the Docker Hub repository. After the first push, Sven sets the GHCR package to public
(`RUNBOOK-containers.md`). Between the tag and the PR that removes the `UNRELEASED_CHAINS` entry,
row 8c is red for every PR that touches a `repo:helm-render` input. So that PR follows the release
at once. This is the same sequence as the gateway-console chain (SMA-696).

### 5.2 Row 8a for a non-zone image

`chains.toml` gets an optional key `values_path`. When a chain has it, row 8a reads
`<values_path>.image` in `values.yaml` instead of `zones.<zone>.<role>.image`. All other rules of
row 8a stay: one image block with the GHCR repository, and a tag equal to the crate version.
`chains.toml` stays the one registry. The sed fallback reads only the headers, so it is not
affected. The other tomllib readers ignore the extra key; the builder verifies each of the four.

Row 8b does not change, because the iam+gateway render does not render the agent host.
`RENDERED_IMAGES` stays 3. The 8c fallback render gets the agent host (enabled, with its tag
cleared), so that an empty tag is proven to resolve to `<repository>:<appVersion>`. That change is
local to the 8c render.

The self-test gets fixture rows for `values_path`: a good case, a tag that differs from the
version, and a `values_path` that names no image block.

### 5.3 Values

```yaml
agentHost:
  enabled: false
  replicas: 1
  image:
    repository: ghcr.io/smk1085/paigasus-agent-host
    tag: "0.4.0"           # Empty: falls back to the chart appVersion.
  terminationGracePeriodSeconds: 60
  database:
    existingSecret: ""     # REQUIRED when enabled. Key "database-url": the DSN of the agent
                           # host's OWN database. Not postgres.existingSecret.
  gateway:
    apiKeySecret: ""       # Optional. Key "api-key". Mounted read-only; the chart sets
                           # AGENT_HOST_GATEWAY__API_KEY_FILE to its path.
  secretFiles: []          # Optional. [{name, secretName, key}]. Each is mounted read-only at
                           # /etc/paigasus/agent-host-secrets/<name>/<key>. The operator puts the
                           # path in configToml (permissions.iam_api_key_file, outbox.secret_key_file, …).
  secretsVersion: ""       # Bump after an in-place rotation of ANY agent-host Secret, so the pod
                           # rolls. The agent host reads every secret once at boot.
  configToml: ""           # agent-host.toml, verbatim. NO SECRET in it: it goes into a ConfigMap.
  resources: {}
  metrics:
    serviceMonitor:
      enabled: false
      interval: ""         # Empty: the Prometheus default.
      additionalLabels: {}
    prometheusRule:
      enabled: false
      additionalLabels: {}
```

`secretFiles` is an addition to 6A.2. The worker needs `[permissions]`, which needs files for
`iam_api_key_file` and `digest_key_file`. Without `secretFiles`, no Secret can reach these keys.

Every read of an `agentHost` value goes through one helper, built on the `_httproute.tpl` pattern:
`.Values.agentHost | default dict`, a `kindIs "map"` guard, then `dig` with a default. A release
made before this change has no `agentHost` map under `--reuse-values` (`charts/CLAUDE.md`).
`paigasus.agentHostEnabled` holds the `enabled` read.

### 5.4 Templates

New files. Each object template is wrapped in `{{- if include "paigasus.agentHostEnabled" . }}`.
A comment sits inside the `if`, so the default render does not change.

- `templates/_agent-host.tpl`: the helpers (the values reader, `enabled`, the name, the labels,
  the parsed config, the checksum) and `paigasus.validateAgentHost`.
- `agent-host-configmap.yaml`: the key `agent-host.toml` holds `configToml` verbatim, as a YAML
  block scalar (`|` and `nindent`).
- `agent-host-deployment.yaml`:
  - `strategy: Recreate`. The agent-host README requires it across migrations: an old pod must
    not run after a new pod migrated.
  - `terminationGracePeriodSeconds` from the value (default 60). R7 checks it against the
    outbox drain.
  - Pod and container security context equal to the IAM backend's: `runAsUser 65532`,
    `runAsGroup 65532`, `runAsNonRoot true`, `allowPrivilegeEscalation false`.
  - `workingDir: /etc/paigasus/agent-host`. The ConfigMap is mounted there.
  - Secrets are mounted at a sibling path, never inside the ConfigMap mount:
    - the gateway key at `/etc/paigasus/agent-host-secrets/gateway/api-key`;
    - each `secretFiles` entry at `/etc/paigasus/agent-host-secrets/<name>/<key>`.
    Volume names are chart-owned (`config`, `secret-gateway`, `secret-<name>`).
  - Env:
    - `AGENT_HOST_DATABASE_URL` from `secretKeyRef`.
    - `AGENT_HOST_HTTP_ADDR=0.0.0.0:8086`. The chart owns the port, so the probes, the
      Service and the ServiceMonitor agree.
    - `AGENT_HOST_GATEWAY__API_KEY_FILE` when `gateway.apiKeySecret` is set.
  - Port `http` 8086. Probes as the IAM backend: startup `/healthz`, liveness `/healthz`,
    readiness `/readyz`. The startup window must cover `migration.lock_wait_secs`.
  - Annotations: `checksum/agent-host-config` (sha256 of `configToml`) and
    `checksum/agent-host-secrets` (sha256 of `secretsVersion`).
- `agent-host-service.yaml`: ClusterIP, port `http` 8086. Labels include
  `app.kubernetes.io/name: <the agent-host name>`, so that no other Service matches the
  ServiceMonitor selector. (The IAM Service also has a port named `http`.)
- `agent-host-servicemonitor.yaml`: `monitoring.coreos.com/v1`, a selector on the agent-host
  labels, endpoint port `http`, path `/metrics`, the optional interval, the `additionalLabels`.
- `agent-host-prometheusrule.yaml`: `monitoring.coreos.com/v1`, the `additionalLabels`, and
  `spec:` followed by `.Files.Get "files/agent-host.rules.yml" | nindent 2`. The SPDX comment and
  `groups:` land under `spec:`, so `groups` becomes `spec.groups`. No `tpl`, so
  `{{ $labels.instance }}` stays text (A3). The golden case carries both facts.

### 5.5 Validation

`paigasus.validate` in `_helpers.tpl` gets one line: `include "paigasus.validateAgentHost"`. The
refusals themselves live in `_agent-host.tpl`. The edit to `_helpers.tpl` re-syncs the
`slug-mirror` and `zones-omits-enabled` fixtures in the same commit, with each mutation kept
(`charts/CLAUDE.md`).

Always (also when disabled):

- R0. `agentHost` is not a map; or `enabled`, `serviceMonitor.enabled` or
  `prometheusRule.enabled` is not a boolean. (A quoted `"false"` is truthy.)

Only when `agentHost.enabled` is true:

- R1. `database.existingSecret` empty.
- R2. `configToml` empty, not a string, or not valid TOML (`fromToml` returns `Error`).
- R3. `configToml` sets `http_addr` or `database_url`. Env overrides both in silence, and a DSN
  in the ConfigMap leaks its password (A5).
- R4. A URL key in `configToml` holds user info (`://…@`): `nats.url`,
  `permissions.decisions.url`, `gateway.base_url`, `iam.grpc_addr`, `memory.s3.endpoint`. This
  list comes from `config.rs` (revision 3: `iam.endpoint` does not exist).
- R5. The ServiceMonitor is on, and `configToml` sets `metrics.addr` or `metrics.enabled = false`.
  `/metrics` would then not be on the scraped port.
- R6. `gateway.apiKeySecret` is set, and `configToml` also sets `gateway.api_key_file` (a silent
  env override), or has no `gateway.base_url` or no `[[models]]` (a boot error).
- R7. `terminationGracePeriodSeconds` is not larger than `outbox.send_timeout_secs` + 12 (the
  default send timeout is 30 s).
- R8. A `secretFiles` entry without `name`, `secretName` or `key`; a `name` that is not a DNS-1123
  label; or two entries with the same `name` (`gateway` is reserved).

### 5.6 Tests

- `render.sh`: a new golden case `agent-host`. It uses a values FILE (`-f`), not only `--set`,
  because `--set` and a values file give different number types. It sets `agentHost.enabled`,
  the database Secret, the gateway key, one `secretFiles` entry, a `configToml` with
  `[[models]]` integers, the ServiceMonitor and the PrometheusRule. Re-baseline with
  `render.sh --update`. The five existing goldens must not change (A1).
- `refusals.sh`: rows for R0 to R8, and an `expect_render` row for the minimal enabled case.
- `names.sh`: one more render with `agentHost.enabled`, so the new names are checked at every
  release-name length.
- A config parse test: a test in the agent-host crate parses a TOML fixture with the same
  figment chain and `validate()`. The golden's `configToml` is read from that same fixture file,
  so the chart's example config is proven to boot-parse. (The builder decides the file location;
  the chart golden and the crate test must read one file.)
- No new chart script, so `CHART_SCRIPT_FLOOR` stays 7. No new required value, so the seven value
  lists, `STUB_VALUES` and `ci/kind/values/a.yaml` stay.
- Row 2 (no word `gateway` in the iam-only render) stays clean, because the agent-host templates
  render nothing when disabled.
- `helm_render.py` self-test: the `values_path` fixtures (5.2), the 8c fallback with the agent
  host, and the changed `UNRELEASED_CHAINS` assertion.
- `drift.rs`: the new test, proven by a mutation (one byte changed in the copy reds it).
- Row 4 (security context) does not render the agent host. The golden pins its security context.
  A row 4 scenario would add four row labels for one Deployment; not worth it.
- **No kind install in this issue.** A worker-off install in kind would prove the mount layout and
  the probes in a real cluster. The parent spec deferred kind, and the raw-TOML transport removes
  the type risk that made it urgent. It stays a follow-up (parent section 9).

### 5.7 The rules copy and the drift check

- `charts/paigasus/files/agent-host.rules.yml` is a byte copy of
  `ops/observability/prometheus/rules/agent-host.rules.yml`.
- A new test in `rs/crates/libs/paigasus-observability/tests/drift.rs` compares the two files
  byte for byte. The failure message names both paths and the `cp` command that fixes the drift.
- `moon.yml`: `repo:observability-drift` gets the input `charts/paigasus/files/**/*`.
- A rule change now touches three files: the source, the chart copy and the `agent-host` golden.

### 5.8 What a chart deployment gives

- **Worker off** (`[worker] enabled = false`): the HTTP surface, the migration, the database
  metrics and three of the five alerts. The two sampler alerts cannot fire.
- **Worker on** needs, outside this chart: the agent host's own Postgres database; NATS with the
  agent-host identities; an IAM gRPC endpoint over TLS; and a gateway over `https`. The chart's
  own IAM backend has a plain-text gRPC listener, and the agent host accepts plain text only for
  a loopback host. So the worker cannot use the chart's own IAM today. This is a follow-up, not
  part of SMA-911 (section 9).

### 5.9 Docs

- `docs/ops/RUNBOOK-agent-host.md`: a new section "Deploy with the Helm chart", after the
  existing sections, so no alert anchor changes. It covers the values, the database Secret, the
  secret files, the "no secret in `configToml`" rule, the worker prerequisites (5.8), the two
  Prometheus objects and the CRDs that they need, one release per cluster for the
  PrometheusRule (the rules aggregate `by (job)` with no namespace), the repo-relative
  `runbook_url`, and a rollback (`helm rollback`; a migration does not roll back).
- `charts/paigasus/README.md`: the `agentHost` block. `docs/ops/RUNBOOK-chart.md`: a pointer.
- `charts/CLAUDE.md`: the rules copy must stay byte-equal (`repo:observability-drift`), and a rule
  change touches three files. `agentHost` is not a zone; row 8a reads its image through
  `values_path`. The agent-host refusals live in `_agent-host.tpl`.

## 6. Left to the builder

- The exact helper names and the order of the YAML keys in the templates.
- The probe timings, within the rule in 5.4.
- The wording of the refusal messages. Each names the value and the fix.
- The location of the shared config fixture (5.6).

## 7. Challenge triage (revision 2)

Folded in: the `toToml` integer defect (measured), the `0.4.0` version, the `release_guard.py`
fixture, the `repo:helm-render` input and its pin, the worker prerequisites, `Recreate` and the
grace period, the secret-leak refusals, the `_httproute.tpl` reader pattern, the `_helpers.tpl`
fixture re-sync, R5 to R8, `secretsVersion`, the sibling secret path, the ServiceMonitor selector,
the 8c fallback, `values_path` in place of a second registry, the SPDX fact, and the runbook
notes.

Not acted on:

- A kind install: deferred by the parent spec; the config parse test covers the type risk (5.6).
- A row 4 scenario for the agent host: the golden pins it (5.6).
- `imagePullSecrets` and `extraEnv`: the chart has neither for any workload today.
- Exposing the gRPC port: the AgentService needs `[iam]`, which needs the TLS follow-up (5.8).

## 8. Open questions for Sven

- Q1. **Answered (2026-12-10):** yes. A deployable agent host whose worker needs an external TLS
  IAM endpoint meets "done when" item 4. A TLS gRPC listener for the chart's IAM is a follow-up.

## 9. Changes to the parent section 6A

- C1. The version is `0.4.0`, not a new `0.1.0`. Row 8c needs the tag
  `paigasus-agent-host-v<appVersion>` after the first release, and `appVersion` is `0.4.0`.
- C2. `agentHost.configToml` (a raw TOML string) replaces `agentHost.config` (a free map with
  `toToml`), because of A4. `agentHost.database.secretVersion` becomes `agentHost.secretsVersion`,
  which covers every agent-host Secret.
- New follow-ups for parent section 9: the agent host in the kind e2e (already listed), and a TLS
  gRPC listener for the chart's IAM backend.
