# IAM gRPC over TLS Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An operator turns on TLS for the IAM gRPC listener with chart values, and the agent host and the consoles of the same chart connect to it with no extra component.

**Architecture:** IAM wraps its bound TCP incoming in its own rustls accept loop, with a certificate resolver that rereads the files every 60 s. The consoles get a CA setting that applies only to their IAM connection. The Helm chart drives both from one values block, and the kind job proves the result with a second throwaway CA.

**Tech Stack:** Rust (tonic 0.14, rustls 0.23, tokio-rustls 0.26, x509-parser 0.18), TypeScript (connect-node, zod 4), Helm 4, bash, Playwright.

**Spec:** `docs/superpowers/specs/2026-12-26-sma-972-iam-grpc-tls-design.md`. ADR-0033.

## Global Constraints

- No values set means no change: every existing file in `charts/paigasus/tests/golden/` stays byte-identical.
- No key material in a log line, an error, a ConfigMap or a console pod. Never print or chain a source error of a PEM or key parse.
- A failed reload never ends the reload task and never stops IAM.
- TLS 1.3 only, ALPN `h2`, no client authentication, no session resumption, `paigasus_tls::provider()`.
- Constants: reload interval 60 s, handshake limit 5 s, at most 512 unfinished handshakes.
- Env names: `IAM_GRPC_TLS__CERT_PATH`, `IAM_GRPC_TLS__KEY_PATH`, `PAIGASUS_IAM_GRPC_CA_PATH`.
- Mount paths: `/etc/paigasus/iam-grpc-tls` (IAM), `/etc/paigasus/iam-grpc-ca` (consoles, agent host). No `subPath`.
- Metrics: `iam_grpc_tls_certificate_expiry_timestamp_seconds`, `iam_grpc_tls_reload_failures_total`, `iam_grpc_tls_handshake_failures_total{reason=failed|timeout|evicted}`.
- Do not change image tags in `values.yaml`, crate versions or app versions. release-plz and the release PR own them.
- SPDX header on each new file. Docs, comments and errors in short plain sentences.
- Commits: `feat(rs): …`, `feat(ts): …`, `feat(repo): …` for chart and CI. The issue key goes last, in parentheses. End with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.
- Shell: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Run cargo from `rs/`. Never `git stash`. Never `--no-verify`.
- Read `rs/CLAUDE.md`, `ts/CLAUDE.md`, `charts/CLAUDE.md` or `ci/CLAUDE.md` before you edit in that directory.

## Review Focus

1. The key file holds an encrypted key (`BEGIN ENCRYPTED PRIVATE KEY`): IAM stops with "no usable private key", not with a panic (Task 1).
2. The certificate file has the intermediate before the leaf: IAM says that the key does not match the first certificate, and that the leaf must come first (Task 1).
3. The CA file holds two certificates, as in a CA rotation: a console trusts a server signed by either one (Tasks 4 and 5).
4. `PAIGASUS_IAM_GRPC_CA_PATH` is set but empty: the config parse fails. It does not mean "no CA" (Task 5).
5. The operator writes the IAM address with a trailing slash or in capitals: the chart still recognizes its own IAM and applies the rules (Task 7).

---

### Task 1: IAM config section and certificate loader

**Files:**
- Modify: `rs/crates/services/paigasus-iam/src/config.rs`, `Cargo.toml`, `iam.toml.example`, `src/adapters/grpc/mod.rs` (`pub mod tls;`), `rs/Cargo.toml`, `rs/Cargo.lock`
- Create: `rs/crates/services/paigasus-iam/src/adapters/grpc/tls/mod.rs`, `src/adapters/grpc/tls/load.rs`

**Interfaces:**
- Produces (`config.rs`): `IamConfig.grpc_tls: Option<GrpcTlsConfig>` with `#[serde(default)]`; `pub struct GrpcTlsConfig { pub cert_path: PathBuf, pub key_path: PathBuf }` with `#[serde(deny_unknown_fields)]`.
- Produces (`tls/load.rs`):
  - `pub struct LoadedCertificate { pub key: Arc<rustls::sign::CertifiedKey>, pub not_before: DateTime<Utc>, pub not_after: DateTime<Utc>, pub digest: [u8; 32] }`. The digest is SHA-256 over the SHA-256 of each file. No `Debug` derive that reaches the key.
  - `pub fn load(cfg: &GrpcTlsConfig) -> Result<LoadedCertificate, TlsLoadError>` (blocking)
  - `LoadedCertificate::is_valid_at(&self, now: DateTime<Utc>) -> bool`: `not_before <= now && now < not_after`
  - `pub struct TlsLoadError { pub path: PathBuf, pub kind: TlsLoadErrorKind }`, `enum TlsLoadErrorKind { Read(std::io::ErrorKind), NoCertificate, NoPrivateKey, InvalidPem, InvalidCertificate, InvalidKey, KeyMismatch }`. `source()` returns `None` always.

Dependencies: `rustls` and `tokio-rustls` become normal dependencies; `x509-parser = { version = "0.18", default-features = false }`. Its `verify` feature stays off, because it brings `ring`.

- [ ] **Step 1: Write the failing config tests** in the test module of `config.rs`, with the existing helpers `validate_result` and `validate_err` and the env jail:
  - `grpc_tls_is_none_by_default`
  - `grpc_tls_reads_the_env_form_of_the_chart`: both env names give both paths.
  - `grpc_tls_refuses_an_empty_section`, `grpc_tls_refuses_one_key` (the error contains `key_path`), `grpc_tls_refuses_an_unknown_key` (`cert_file`): `IamConfig::load` or extract is `Err`.
  - `grpc_tls_refuses_a_relative_or_empty_path`: the error contains `grpc_tls.cert_path must be an absolute path`.
- [ ] **Step 2: Write the failing loader tests** in `load.rs`, with rcgen:

```rust
const MARKER: &str = "S3CRETKEYMATERIAL";

fn assert_no_leak(e: &TlsLoadError) {
    let mut text = format!("{e} {e:?}");
    let mut src = std::error::Error::source(e);
    while let Some(s) = src { text.push_str(&format!("{s} {s:?}")); src = s.source(); }
    assert!(!text.contains(MARKER), "{text}");
    assert!(text.contains(&e.path.display().to_string()));
}
```

  - `loads_a_matching_pair` for PKCS#8 and SEC1 keys, and `loads_a_chain`: `key.cert.len() == 2`.
  - One test for each kind, each calling `assert_no_leak`: missing file → `Read(NotFound)`; empty certificate file → `NoCertificate`; empty key file → `NoPrivateKey`; `BEGIN ENCRYPTED PRIVATE KEY` → `NoPrivateKey`; a key file with the line `-----BEGIN S3CRETKEYMATERIAL` → `InvalidPem`; damaged base64 with the marker → `InvalidPem`; valid PEM with key bytes that do not parse → `InvalidKey`; a second certificate with damaged DER → `InvalidCertificate`; the key of another certificate, and an intermediate before the leaf → `KeyMismatch`, where the message contains `the leaf must come first`.
  - `an_expired_leaf_loads_and_is_not_valid_now`.
- [ ] **Step 3:** Run `cd rs && cargo nextest run -p paigasus-iam grpc_tls load::` and see the tests fail.
- [ ] **Step 4:** Implement both. Parse every certificate with `x509_parser::parse_x509_certificate`. Treat `InconsistentKeys::Unknown` from `keys_match` as accepted, as rustls does.
- [ ] **Step 5:** Run the same command (PASS), then `cargo clippy -p paigasus-iam --all-targets -- -D warnings`, `cargo fmt --check`, `cargo deny check`.
- [ ] **Step 6:** Add a commented `[grpc_tls]` block to `iam.toml.example`. Commit: `feat(rs): read a TLS certificate for the IAM gRPC listener (SMA-972)`.

### Task 2: Certificate reload and metrics

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/adapters/grpc/tls/reload.rs`
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs` (three constants, `ALL`), `rs/crates/services/paigasus-iam/src/main.rs` (`describe_iam_metrics`, and the family count in its comment), `docs/ops/RUNBOOK-observability.md` (metric table), `ops/observability/prometheus/rules/iam.rules.yml`, `rules/tests/iam.test.yml`

**Interfaces:**
- Consumes: `load`, `LoadedCertificate`, `GrpcTlsConfig` from Task 1.
- Produces:
  - `pub struct ReloadingCertificate`, `impl rustls::server::ResolvesServerCert`
  - `ReloadingCertificate::boot(cfg: GrpcTlsConfig) -> Result<Arc<Self>, TlsLoadError>`: loads once, sets the expiry gauge, primes the counters at 0, and writes an error line when the leaf is not valid now.
  - `async fn reload_once(self: &Arc<Self>) -> ReloadOutcome`, `enum ReloadOutcome { Unchanged, Replaced, Kept }`
  - `pub async fn run(self: Arc<Self>, interval: Duration, shutdown: watch::Receiver<()>)`: returns only on shutdown.
  - `pub const RELOAD_INTERVAL: Duration = Duration::from_secs(60)`

- [ ] **Step 1: Write the failing tests**, on real files in a temporary directory:
  - `an_unchanged_pair_is_not_replaced`; `a_new_pair_is_replaced`: the resolver gives the new leaf DER.
  - `a_bad_pair_keeps_the_old_certificate`: a table over mismatched key, expired leaf, leaf not valid yet, damaged intermediate, garbage, deleted file. Each gives `Kept`, the old leaf DER, and `iam_grpc_tls_reload_failures_total` one higher (`metrics_util::debugging`). A later good pair gives `Replaced`.
  - `run_ends_only_on_shutdown`: with a 10 ms interval and a deleted file, the task is not finished after 100 ms, and finishes after the shutdown signal.
  - `the_expiry_gauge_follows_the_certificate`.
- [ ] **Step 2:** Run `cd rs && cargo nextest run -p paigasus-iam reload::` and see them fail.
- [ ] **Step 3:** Implement. Load through `tokio::task::spawn_blocking`; a `JoinError` counts as `Kept`. Hold the current certificate in `std::sync::RwLock<Arc<…>>` and never hold the guard across an await.
- [ ] **Step 4:** Add the alerts, with `severity: warning` and a runbook entry each:

```yaml
- alert: IamGrpcCertificateReloadFailing
  expr: sum by (job, instance) (increase(iam_grpc_tls_reload_failures_total[3m])) > 0
  for: 15m
- alert: IamGrpcCertificateExpiringSoon
  expr: min by (job, instance) (iam_grpc_tls_certificate_expiry_timestamp_seconds) - time() < 86400
  for: 5m
```

  Rule tests: repeated failures fire; one isolated failure does not; 23 h left fires; 25 h left does not. The runbook entries say that the chart ships no IAM rules, and that a short-lived certificate needs another threshold.
- [ ] **Step 5:** Run the tests again, then `moon run :promtool :observability-drift` (PASS).
- [ ] **Step 6:** Commit: `feat(rs): reload the IAM gRPC certificate without a restart (SMA-972)`.

### Task 3: TLS accept loop, boot wiring and the renewal test

**Files:**
- Create: `rs/crates/services/paigasus-iam/src/adapters/grpc/tls/accept.rs`, `rs/crates/services/paigasus-iam/tests/grpc_tls.rs`
- Modify: `src/main.rs` (after `validate()`, at the bind, and at the `serve_with_incoming_shutdown` task), `Cargo.toml` (tonic feature `tls-connect-info`; `tokio-stream` as a normal dependency)

**Interfaces:**
- Consumes: `ReloadingCertificate`, `RELOAD_INTERVAL`.
- Produces:
  - `pub fn server_config(cert: Arc<ReloadingCertificate>) -> anyhow::Result<Arc<rustls::ServerConfig>>`
  - `pub struct AcceptLimits { pub handshake_timeout: Duration, pub max_pending: usize }`, with `Default` = 5 s and 512
  - `pub fn tls_incoming(incoming: TcpIncoming, config: Arc<ServerConfig>, limits: AcceptLimits, shutdown: watch::Receiver<()>) -> (impl Stream<Item = io::Result<TlsStream<TcpStream>>> + Send + 'static, impl Future<Output = ()> + Send + 'static)`. The future is the driver; `main.rs` spawns it in `servers`.

Driver algorithm (the tests do not determine the eviction order alone):

```text
pending: JoinSet of handshakes; order: VecDeque<(task id, AbortHandle)>, oldest first
select (biased): shutdown -> return (drops pending)
  a handshake ends -> remove its id from order; Ok: send to the channel; Err: count failed or timeout
  incoming item Err -> send it to the channel, so tonic handles it as today
  incoming item Ok  -> if pending.len() == max_pending: abort the front of order, count evicted; spawn
the channel receiver is gone, or incoming ends -> return
```

Sending to the channel must not block the loop: use an unbounded channel. The server takes each item at once.

- [ ] **Step 1: Write the failing tests** in `tests/grpc_tls.rs`. No Docker: serve `boot_grpc_routes` over an empty slot, as `boot_deferred.rs` does, and call `grpc.health.v1.Health/Check`.
  - `health_check_works_over_tls`; `the_connection_is_tls13_with_h2`
  - `a_plain_text_client_fails_and_the_next_tls_client_works`
  - `silent_sockets_at_the_limit_do_not_block_a_client`: `max_pending: 4`, eight silent sockets, handshake timeout 30 s; a real client connects in under 5 s, and the `evicted` counter is above 0.
  - `a_silent_socket_times_out`: `handshake_timeout: 100 ms`; the socket closes, and `timeout` is 1.
  - `renewal_over_a_symlink_swap`: files under `..data -> ..2026_a`, `tls.crt -> ..data/tls.crt`; swap `..data` with a rename. Use a fresh `ClientConfig` for each new connection. The new connection sees the new leaf, the channel opened before the swap still answers, a swap to a mismatched pair keeps the new leaf, and a later good swap is served.
  - `boot_fails_on_a_missing_certificate`: run `env!("CARGO_BIN_EXE_paigasus-iam")` with a valid minimal config, an unreachable database URL and a missing `cert_path`. The exit is not 0, stderr contains the path, and it does not mention the database.
- [ ] **Step 2:** Run `cd rs && cargo nextest run -p paigasus-iam --test grpc_tls` and see it fail.
- [ ] **Step 3:** Implement `accept.rs`. `server_config`: `builder_with_provider(paigasus_tls::provider()).with_protocol_versions(&[&TLS13])`, `NoServerSessionStorage`, `send_tls13_tickets = 0`.
- [ ] **Step 4:** Wire `main.rs`. Call `ReloadingCertificate::boot` after the metrics block and before `Database::connect`. Keep `TcpIncoming::bind(…).with_nodelay(Some(true))` as it is. The two server branches share one function that is generic over the incoming stream. Add `grpc_tls = <bool>` to the "listeners bound" line.
- [ ] **Step 5:** Run the new tests, `--test boot_deferred`, `--test grpc_health`, and the clippy, fmt and deny commands of Task 1 (PASS).
- [ ] **Step 6:** Commit: `feat(rs): serve IAM gRPC over TLS (SMA-972)`.

### Task 4: SDK transport option

**Files:**
- Modify: `ts/packages/paigasus-sdk/src/transport.ts`, `ts/packages/paigasus-sdk/tests/transport.test.ts`, `tests/transport-wiring.test.ts`
- Create: `ts/packages/paigasus-sdk/tests/transport-tls.test.ts`

**Interfaces:**
- Produces: `TransportOptions { readonly baseUrl: string; readonly caCertPem?: string }`. `getTransport` calls `new Http2SessionManager(baseUrl, undefined, { ca: caCertPem })` when it is set, and `new Http2SessionManager(baseUrl)` when it is not.

- [ ] **Step 1: Write the failing tests:**
  - Key: two different `caCertPem` values give two transports; the same value gives one; an absent and an `undefined` value give the same key.
  - Refusals, each with a message that names `caCertPem`: an inherited, a non-enumerable and an accessor property; a non-string; an empty or blank string; any value with an `http:` base URL. No message contains the PEM text.
  - `transport-tls.test.ts`, against a local `http2.createSecureServer` that answers one unary call: the right CA works, another CA fails, and a bundle of both CAs works.
- [ ] **Step 2:** Run `pnpm -C ts/packages/paigasus-sdk exec vitest run tests/transport` and see them fail.
- [ ] **Step 3:** Implement. Extend `TRANSPORT_OPTION_KEYS` and the comment above it.
- [ ] **Step 4:** Run `moon run paigasus-sdk-ts:test paigasus-sdk-ts:typecheck paigasus-sdk-ts:lint` (PASS; read the project id in its `moon.yml`).
- [ ] **Step 5:** Commit: `feat(ts): let the SDK transport trust a given CA (SMA-972)`.

### Task 5: Console setting

**Files:**
- Create: `ts/packages/paigasus-console-core/src/iam-ca.ts`, `tests/unit/iam-ca.test.ts`
- Modify: `ts/packages/paigasus-console-core/src/{index.ts,config-shape.ts,runtime.ts,iam-clients.ts}`, `ts/apps/{iam,gateway,agents}-console/lib/config.ts`, each app's `tests/unit/config.test.ts`, `README.md` and `.env.local.example`

**Interfaces:**
- Consumes: `TransportOptions.caCertPem`.
- Produces:
  - `iamGrpcCaShape = { PAIGASUS_IAM_GRPC_CA_PATH: <zod string, optional, transformed to { path: string; pem: string }> }`, spread into each app's `defineRuntimeConfig` call
  - `ConsoleCoreConfig.PAIGASUS_IAM_GRPC_CA_PATH?: { readonly path: string; readonly pem: string } | undefined`
  - `createIamClients(opts: { baseUrl; token; correlationId?; caCertPem?: string })`

- [ ] **Step 1: Write the failing tests:** unset gives `undefined`; a file with one and with two certificates is accepted, with `pem` equal to its text; refused are an empty value, a relative path, a missing file, an empty file, a file with no valid certificate, and a file with any `PRIVATE KEY` block. One runtime test: `iamClientsForToken` passes the PEM to the transport of all ten IAM clients. One gateway-console test and one agents-console test: the transport to `PAIGASUS_AGENTS_GRPC_URL` gets no CA.
- [ ] **Step 2:** Run `pnpm -C ts/packages/paigasus-console-core exec vitest run tests/unit/iam-ca.test.ts` and see it fail.
- [ ] **Step 3:** Implement with `readFileSync` and `node:crypto` `X509Certificate` on each certificate block, in one transform. Search `ts/apps` for other direct uses of `PAIGASUS_IAM_GRPC_URL` in an SDK call, and pass the CA there too.
- [ ] **Step 4:** Run `moon run :test :typecheck :lint` for console-core and the three apps (PASS).
- [ ] **Step 5:** Commit: `feat(ts): add a CA setting for the IAM connection of the consoles (SMA-972)`.

### Task 6: Chart values and rendering

**Files:**
- Create: `charts/paigasus/templates/_iam-grpc-tls.tpl`, `charts/paigasus/tests/agent-host/agent-host-iam-tls.toml`, `charts/paigasus/tests/golden/iam-grpc-tls.yaml`
- Modify: `charts/paigasus/values.yaml`, `templates/{backend-deployment.yaml,console-deployment.yaml,console-env-configmap.yaml,agent-host-deployment.yaml,_iam-backend.tpl}`, `tests/{render.sh,env.sh,ca-bundle.sh}`, the fixture copies under `ci/helm-render/fixtures/`

**Interfaces:**
- Produces the values block of spec § 6.1, and these helpers, each with the root context: `paigasus.iamGrpcTlsSecret`, `paigasus.iamGrpcScheme` (`http` or `https`), `paigasus.iamGrpcCaKind` (`configMap`, `secret` or empty), `paigasus.iamGrpcCaName`, `paigasus.iamGrpcCaKey` (default `ca.crt`), `paigasus.iamGrpcCaVersion`, `paigasus.iamGrpcTlsMountPath`, `paigasus.iamGrpcCaMountPath`. A nil map at either level counts as not set.

- [ ] **Step 1: Write the failing tests:**
  - `render.sh`: `render_one "iam-grpc-tls"` with the agent-host values file, the gateway zone and the agents zone on, `agentHost.grpcPort=9096`, `grpcTls.existingSecret=iam-grpc-tls`, `caBundle.existingSecret=iam-grpc-tls`, `caBundle.version=1`, and the new TOML. That TOML has `grpc_addr = "0.0.0.0:9096"` and the `[iam]` block of spec § 6.3 for the release name that `render.sh` uses.
  - `ca-bundle.sh` rows: each console and the agent host mount exactly the one CA key; no console mounts `tls.key`; `oidc.caBundle` and this bundle together give two volumes and both env names; a `version` change alters the consoles and the agent host, and not IAM; `grpcTls: null` and `caBundle: null` render plain text.
  - `env.sh`: turn `grpcTls` on in `check_boot_reserved` (row B6).
- [ ] **Step 2:** Run `bash charts/paigasus/tests/render.sh --set ingress.host=console.example.test` and see it fail on the missing golden. Read `ci/helm-render/run.sh` for the exact call of each script.
- [ ] **Step 3:** Implement. IAM pod: `items` for `tls.crt` and `tls.key`, `defaultMode: 0440`, and `fsGroup: 65532`, all only when the Secret is set. Add the two full env names to `paigasus.iamReservedEnv`. Put YAML comments inside the `if`. The `volumeMounts` and `volumes` keys of the console template now depend on either CA.
- [ ] **Step 4:** Sync the fixture copies as `charts/CLAUDE.md` says. Make the new golden. Check that `git status charts/paigasus/tests/golden` shows only the new file.
- [ ] **Step 5:** Extend the crate test `the_chart_golden_config_boots` in the agent host to parse the new TOML too. Run it.
- [ ] **Step 6:** Run `moon run :helm-render` (PASS). Commit: `feat(repo): turn on IAM gRPC TLS with chart values (SMA-972)`.

### Task 7: Chart refusals and the scheme check

**Files:**
- Modify: `charts/paigasus/templates/{_iam-grpc-tls.tpl,_iam-backend.tpl,_agent-host.tpl,_helpers.tpl}`, `charts/paigasus/tests/refusals.sh`, `ci/helm-render/{helm_render.py,README.md}`, the `_helpers.tpl` fixture copies

**Interfaces:**
- Consumes: the helpers of Task 6.
- Produces: `paigasus.validateIamGrpcTls` (called from `paigasus.validate`) and rule R11 in `paigasus.validateAgentHost`.

- [ ] **Step 1: Write the failing rows** in `refusals.sh`: one `expect_fail` for each refusal of spec § 6.4, each with its own message, and `expect_render` for: a numeric `caBundle.version`; an agent host with another IAM (`https://iam.example.test:9090`); the correct in-chart address. For R11, run the address rules on the four Service name forms, and on `HTTP://…` and a trailing slash.
- [ ] **Step 2:** Run the script and see the new rows fail.
- [ ] **Step 3:** Implement. The bare `IAM_GRPC_TLS` in `extraEnv` gets its own check, not an entry in the reserved list. Change the text of the `zones.gateway.backend.deploy` refusal in `_helpers.tpl`: the chart has no values for the settings and secrets of the gateway. Keep the words that existing rows match.
- [ ] **Step 4:** In `helm_render.py`, extend `iam_grpc` of `check4`: the scheme of `PAIGASUS_IAM_GRPC_URL` is `https` if and only if the IAM container has `IAM_GRPC_TLS__CERT_PATH`. Add a self-test for both mismatches.
- [ ] **Step 5:** Run `moon run :helm-render` (PASS, goldens unchanged). Commit: `feat(repo): refuse IAM TLS values that cannot work (SMA-972)`.

### Task 8: Kind job

**Files:**
- Create: `ci/kind/values/c.yaml`, `ts/apps/iam-console/tests/cluster/phase-a/agents-over-tls.spec.ts`, `ts/apps/iam-console/tests/cluster/phase-c/plain-text.spec.ts`
- Modify: `ci/kind/{run.sh,values/a.yaml,values/b.yaml,realm/paigasus-realm.json,README.md}`, `ts/apps/iam-console/tests/cluster/playwright.config.ts`, `.github/workflows/chart.yml`, `ci/helm-render/{helm_render.py,README.md}` (row 7 also renders a+b+c)

**Interfaces:**
- Consumes: the values of Task 6.
- Produces: `run.sh upgrade c`, `run.sh specs c`.

`run.sh` must run under bash 3.2 and 5: no here-strings, here-docs, `mapfile` or associative arrays.

- [ ] **Step 1:** Write the two specs.
  - `agents-over-tls`: log in at `/iam/orgs` as `paigasus-kind-root`, make an organization as `user-search.spec.ts` does, read its id from the URL, open `/agents/orgs/<id>`, and expect `This organization has no agents.` and no unavailable message.
  - `plain-text`: log in at `/iam/orgs` and expect the heading `Your organizations`.
- [ ] **Step 2:** `up`: make a second CA `iam-ca` and a leaf with the SANs `<service>`, `<service>.<ns>.svc` (the name comes from `chart_resource_name iam-backend`). `check_leaf` takes the CA file as its third argument. Create the Secret `paigasus-iam-grpc-tls` with `tls.crt`, `tls.key`, `ca.crt`. Create the database `agent_host` in Postgres and the Secret `paigasus-agent-host-db`. Add the `/agents` redirect and logout URIs to the realm.
- [ ] **Step 3:** `images`: also build and load `agent-host` and the agents console. `a.yaml`: TLS on, CA from the same Secret, the agents zone, and the agent host with `grpcPort: 9096`, `[worker] enabled = false` and the `[iam]` block. `b.yaml`: the gateway zone, the agents zone and the agent host off. `c.yaml`: `grpcTls.existingSecret` and `caBundle.existingSecret` empty.
- [ ] **Step 4:** Add `agents-console` to the pod selector of `settle_iam_service`. `install a` also checks that the IAM log has `grpc_tls=true`, and `upgrade c` that it has `grpc_tls=false`. `upgrade c` ends with the IAM settle.
- [ ] **Step 5:** Workflow: `upgrade c` and `specs c` steps, new step timeouts with their sum in the comment, the job timeout with the same 11-minute room, and the path filter entries `rs/crates/services/paigasus-iam/src/adapters/grpc/tls/**` and `ts/packages/paigasus-sdk/src/transport.ts`. Print `df -h` after the images step.
- [ ] **Step 6:** Run `moon run :helm-render` and actionlint on `chart.yml` by name. If Docker has room, run the full local sequence: `up`, `images`, `install a`, `specs a`, `stub up`, `specs journeys`, `upgrade b`, `specs b`, `upgrade c`, `specs c`, `down`. Record what ran. A local run that is not possible is reported, not skipped in silence.
- [ ] **Step 7:** Commit: `test(repo): prove IAM gRPC TLS in the kind job (SMA-972)`.

### Task 9: Documents

**Files:**
- Modify: `docs/ops/RUNBOOK-chart.md` (sections 1, 2, 5, 12, and a new section 13 "TLS for the IAM gRPC port"), `docs/ops/RUNBOOK-agent-host.md` section 6 (`What the worker needs`, `The agents console`), `charts/paigasus/README.md` (~175-184, ~580, a new section, the golden list), `charts/CLAUDE.md`, `rs/CLAUDE.md` (the CA-knob list: thirteen, REPLACE), comments at `zones.iam.backend` and `zones.gateway.backend` in `charts/paigasus/values.yaml`

- [ ] **Step 1:** Write section 13 from spec §§ 6.5, 6.6, 7 and 8: the certificate and a cert-manager `Certificate` example with both DNS names, reading the rendered Service name first, the `openssl` checks, the five steps, the rollback, the renewal, the order for a CA change and its repair, the limit of the same-Secret form, the causes of a bad `PAIGASUS_IAM_GRPC_CA_PATH`, and the needed image versions.
- [ ] **Step 2:** Run `grep -rn -i "plain-text gRPC\|plaintext gRPC\|TLS design" docs/ops charts rs/crates/services` and correct each statement that is now false.
- [ ] **Step 3:** Run `moon run :helm-render :affected-smoke` (the second under `/bin/bash`). Commit: `docs(repo): describe TLS for the IAM gRPC port (SMA-972)`.

### Task 10: Full gate graph

- [ ] **Step 1:** Run the full `moon ci` command between the markers in the root `CLAUDE.md`. Run the gates that need another bash directly, as that file says.
- [ ] **Step 2:** Check `git diff --stat origin/main`: no existing golden, no version and no image tag changed.
- [ ] **Step 3:** Fix each finding in the commit scope of its task. Record gates that have no local verdict, for the PR text.
