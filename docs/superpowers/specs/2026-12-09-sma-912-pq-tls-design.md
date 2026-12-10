# SMA-912: Move rustls to the aws-lc-rs provider for post-quantum TLS

- Linear: SMA-912
- ADR: ADR-0029 (Accepted 2026-12-08), "Use aws-lc-rs as the rustls provider for post-quantum TLS"
- Branch: `feature/sma-912-move-rustls-to-the-aws-lc-rs-provider`
- Revision 2 (2026-12-09): the spec-challenger findings are folded in.
- Approved by Sven on 2026-12-10 with option C (section 6).

## 1. Intent

The Rust services make outbound TLS connections to Postgres, Redis, NATS, S3, SMTP, webhooks,
OIDC/JWKS endpoints and the LLM upstreams. Today every connection uses the rustls `ring`
provider. That provider has no post-quantum key exchange, and rustls 0.23.48 marks it
`#[deprecated]`. PR 587 added `#[allow(deprecated)]` to the call sites to keep the build green.

ADR-0029 chose `aws-lc-rs`. At rustls 0.23.48, `aws_lc_rs::DEFAULT_KX_GROUPS` starts with
`X25519MLKEM768` with no condition (`rustls-0.23.48/src/crypto/aws_lc_rs/mod.rs:254`). A peer that
supports ML-KEM then negotiates a hybrid post-quantum key exchange. A peer that does not support
it falls back to a classical group. This protects recorded traffic against a future quantum
computer ("harvest now, decrypt later").

**Correction to ADR-0029.** The ADR says that the rustls feature `prefer-post-quantum` puts
`X25519MLKEM768` first. At rustls 0.23.48 that feature "is now obsolete and has no effect"
(`rustls-0.23.48/src/lib.rs:302`). The order comes from the rustls version's default list. The
ADR decision does not change, but its text needs this correction. This spec does not turn on
`prefer-post-quantum`.

The probe on 2026-12-08 measured the cost: `aws-lc-rs` builds with gcc only in
`rust:1.100.0-bookworm` (amd64 and arm64) and on the development Mac. The handshake negotiated
`X25519MLKEM768`. Each binary grows by 1.43 to 2.2 MB. A clean build takes about 7 s more.

## 2. Goals

- G1. `aws-lc-rs` is the only rustls `CryptoProvider` backend in the `rs/` workspace.
- G2. No `#[allow(deprecated` for the rustls provider stays in the tree
  (`grep -rnE 'allow\(deprecated' rs/crates` finds no provider use; this pattern also matches
  the `#[allow(deprecated, reason = ...)]` form).
- G3. `ring` leaves the resolved dependency graph. `cargo tree --locked --all-features
  --target all -e all` in `rs/` exits 0, and its output holds no `ring v` line. A non-zero exit
  is a failure, not "absent". `rs/deny.toml` bans `ring` with no exception. `rs/Cargo.lock` can
  still hold a `ring` entry for an optional dependency that no build turns on (today
  `x509-parser`, an optional `rcgen` dependency). The builder measures early (first task)
  whether `cargo deny check bans` flags such an entry. If it does, the builder stops and asks.
- G4. The outbox crypto (`secret_box.rs` AES-256-GCM, `webhook.rs` HMAC-SHA256) moves from
  `ring` to `aws_lc_rs` with a byte-identical format, in both directions (7.4).
- G5. Tests prove that the production TLS paths negotiate `X25519MLKEM768` (7.6). A test also
  runs again when `rs/Cargo.lock` changes, so a rustls bump that changes the default list reds.
- G7. `jsonwebtoken` in `paigasus-iam` moves from `rust_crypto` to `aws_lc_rs` (ADR-0029
  Decision 5; added by Sven on 2026-12-10). `rsa` and `crypto-bigint` then leave the graph of
  `paigasus-iam`, if no other crate pulls them. The existing JWT and JWKS tests must pass
  unchanged.
- G6. No TLS path becomes plaintext. Postgres TLS stays on, with the same trust store (7.2).

## 3. Non-goals

- Inbound TLS. The services do not terminate TLS themselves in production. A proxy or the
  platform terminates it. Post-quantum support there is a deployment item.
- The ML-KEM support of each peer (managed Postgres, Redis, NATS, S3, SMTP relays, LLM
  APIs). A peer without ML-KEM falls back to a classical group.
- A change of the data crypto algorithms. AES-256-GCM, SHA-256 and HMAC-SHA256 are symmetric.
  Shor's algorithm does not apply, and Grover's algorithm leaves about 128 bits of security
  (ADR-0029, Consequences).
- FIPS mode of `aws-lc-rs`. The rustls `custom-provider` feature (it would break redis and
  async-nats, which build their configs from crate features).
- A runtime switch to turn post-quantum off. sqlx, tonic and lettre hard-code or fall back to
  `aws_lc_rs::default_provider()`, so a config switch could not reach them. A rebuild is the
  mitigation for R4.
- The policy compiler (`rs/tools/paigasus-policy-compiler`). It has its own lock and contains
  no rustls and no `ring`.

## 4. Anti-goals

- A second provider backend in the graph, for example `ring` kept "for tests only". G3 forbids it.
- A changed ciphertext format, `key_id` or HMAC output in the outbox. Stored webhook secrets must
  stay readable in a rolling deploy and after a rollback, and receivers must not see a
  signature change.
- A TLS-capable client that silently connects in plaintext (G6).

## 5. Constraints

- Edition 2024, rust-version 1.95, `-D warnings` (dead code is a hard error, so a test-only
  seam must be `#[cfg(test)]`, not `pub(crate)`).
- `rs/Cargo.toml` `members` holds literal paths only (A9, A11).
- A new crate needs a `moon.yml` with `fileGroups.upstreams` (A6 strict equality). Every
  dependent project needs a hand-written `dependsOn` edge and the crate's sources in its
  `upstreams`.
- `.github/CODEOWNERS` is Moon-generated. Regenerate it; do not edit it by hand.
- The Windows legs (`prebuild`, `wheels`) build only the bindings. The bindings must not depend
  on rustls or `aws-lc-sys`. No gate checks this today: `repo:wasm-getrandom-free` checks only
  getrandom, cedar-policy and `detectors`. This change adds a `rustls`/`aws-lc-sys` check over
  the three binding trees to that gate, because the Windows legs are path-filtered and a leak
  would show first on `main`.

## 6. Approaches

The question is where the provider choice lives and whether the code installs a process default.

Facts from the challenge, checked at the locked versions:

- Crate features choose the provider in about eight manifests (rustls, sqlx, tonic, lettre,
  async-nats, object_store, testcontainers, rcgen). A provider change is never one edit.
- Only reqwest depends on the installed process default, because the workspace uses
  `rustls-no-provider`. sqlx hard-codes `aws_lc_rs::default_provider()`. tonic and lettre use
  the installed default and otherwise fall back to `aws_lc_rs::default_provider()`. redis and
  async-nats auto-install from crate features on the first connect.
- reqwest's `rustls` feature is `rustls-no-provider` plus `__rustls-aws-lc-rs`. With it, reqwest
  falls back to `aws_lc_rs::default_provider()` (`reqwest-0.13.5/src/async_impl/client.rs:2499-2511`).
  So with the `rustls` feature, no code needs to install a provider.
- An install function brings an install-order trap. redis or async-nats can install
  `aws_lc_rs::default_provider()` first. If `provider()` ever differs from that, a later
  `install_default()` fails, and the result depends on connection order.

The options:

- **A. New crate `paigasus-tls` with `install_default()` (Sven's choice of 2026-12-08, on the
  "one edit" premise).** All 33 install lines call it. Costs: about ten registration edits, a
  process-global API, and the install-order trap above. `provider()` must stay exactly
  `aws_lc_rs::default_provider()`.
- **B. No crate, no install.** The workspace `reqwest` switches to `rustls`. The helikon
  Anthropic provider switches to `rustls-aws-lc`. All 33 install lines are deleted.
  `tls_receiver.rs` uses `aws_lc_rs::default_provider()` directly. The post-quantum guard tests
  live in the service test suites. Cost: those suites do not take `rs/Cargo.lock` as an input
  (`.moon/tasks/rust.yml:105-108`, on purpose), so a rustls bump does not re-run them, and a
  changed default list stays a cached PASS until the next service edit.
- **C. Small crate `paigasus-tls` without install (recommended).** The same as B, plus a small
  library crate that holds: `provider()` (returns `Arc::new(aws_lc_rs::default_provider())`
  with no change), a `describe()` function for one boot log line per service (backend and
  kx-group names), and the cheap in-memory post-quantum guard test. Its `test` task takes
  `/rs/Cargo.lock` and `/rs/Cargo.toml` as inputs, so a rustls or aws-lc-rs bump re-runs it.
  No Docker, so this costs seconds. It keeps the registration cost of A, but it has no
  install-order trap and no global-state API.

**Sven chose C on 2026-12-10.** It removes all install lines and the global state, and it is the only option
where a Dependabot rustls bump re-runs the post-quantum check. The rest of this spec is written
for C. Section 6.1 lists what changes for A or B.

### 6.1 Differences for A and B

- A: `install_default()` is added. It reads `CryptoProvider::get_default()` after a failed
  install and compares cipher-suite and kx-group names (rustls returns the ATTEMPTED provider
  in the `Err`, not the installed one). The install happens once in each `main` (the
  composition root), not in adapter constructors. reqwest keeps `rustls-no-provider`. The
  conflict test (a different provider) lives in its own `tests/*.rs` binary, because it
  changes process-global state.
- B: section 7.1 and 7.7 drop out. The guard test from 7.6 moves into `paigasus-agent-host`
  unit tests. The boot log line uses `aws_lc_rs::default_provider()` in each `main`.

## 7. Design (option C)

### 7.1 The crate `paigasus-tls`

Path: `rs/crates/libs/paigasus-tls`. `publish = false`, version `0.0.0`, workspace lints.

```rust
// SPDX-License-Identifier: Apache-2.0
/// The workspace's one rustls crypto provider. Exactly `aws_lc_rs::default_provider()`:
/// sqlx, tonic, lettre, redis, async-nats and reqwest all fall back to that value, so any
/// customization here would split the process into two providers.
pub fn provider() -> Arc<rustls::crypto::CryptoProvider>;

/// A one-line description for the boot log: the backend and the kx-group names in order.
pub fn describe() -> TlsProviderInfo; // impl Display
```

Each service `main` logs `describe()` once at boot (`tracing::info!`). This lets an operator
see the provider and the group order of a deployed binary.

The convention is OOP with dependency injection. The provider is a value that the libraries
read from crate features, not a service that the code injects. So free functions are the
honest shape. `provider()` lets a call site inject the provider where an API takes one
(`ServerConfig::builder_with_provider`). This is my call.

### 7.2 Dependency changes

Workspace (`rs/Cargo.toml`):

| Crate | Today | After |
|---|---|---|
| `rustls` 0.23.48 | `["ring", "std"]` | `["aws_lc_rs", "std"]` (no `prefer-post-quantum`) |
| `reqwest` 0.13.5 | `rustls-no-provider` | `rustls` |
| `object_store` 0.14.2 | `["aws-base","reqwest","ring"]` | `["aws-base","reqwest","aws-lc-rs"]` |
| `ring` 0.17 | workspace dependency | Removed. |
| `aws-lc-rs` | banned | New workspace dependency, for the outbox crypto (7.4). |
| `lettre` 0.11.25 | `[..., "tokio1-rustls", "ring", "webpki-roots"]` | `ring` → `aws-lc-rs`. Do not use `tokio1-rustls-tls` (it pulls `ring`). |
| `sea-orm` / `sea-orm-migration` 2.0.4 | `runtime-tokio-rustls` | `runtime-tokio`, plus a direct sqlx line (below). |
| `redis` 1.8.3 | rustls, provider-neutral | No change. |
| `async-nats` 0.53.0 | `[..., "ring", ...]` | `ring` → `aws-lc-rs`. |
| `jsonwebtoken` 12 (iam) | `rust_crypto` | `aws_lc_rs` (G7) |
| `paigasus-helikon-providers-anthropic` =0.5.0 | `rustls-no-provider` | `rustls-aws-lc` (builder confirms the name). |

Crate manifests:

| Crate | Change |
|---|---|
| `tonic` 0.14.9 (agent-host, gateway) | `tls-ring` → `tls-aws-lc` |
| `tokio-rustls` 0.26.6 (agent-host dev) | `ring` → `aws-lc-rs` |
| `rcgen` 0.14.10 (dev, all three services) | `ring` → `aws_lc_rs` |
| `testcontainers` 0.27, `testcontainers-modules` 0.15 | `default-features = false` with no TLS feature at all. No test or developer uses Docker over TLS (all use the local socket). Keep the other default features that the suites need. Do not turn on `host-port-exposure` (it pulls `russh` and `ring`). |
| agent-host `ring` | Replaced by `aws-lc-rs`. |
| gateway and iam direct `rustls` | Removed. After the install lines go, nothing uses them, and `repo:machete` would red. agent-host keeps its `rustls` for `pki_types` and `ServerConfig`. |

**Postgres TLS (G6).** sea-orm has no aws-lc runtime feature. The two sea-orm crates
(`paigasus-agent-host`, `paigasus-iam`) each get
`sqlx = { version = "0.9", default-features = false, features = ["tls-rustls-aws-lc-rs"] }`.
This feature keeps the webpki-roots trust store, the same as today's `tls-rustls-ring-webpki`
(`sqlx-core-0.9.1/Cargo.toml:64-68`). The `-native-roots` variant is forbidden, because it
changes Postgres trust.

The danger: without that line, sqlx has no TLS, and with the default `PgSslMode::Prefer`
it returns the plain socket (`sqlx-postgres-0.9.1/src/connection/tls.rs:29-32`). No service sets
`sslmode`. So a missing line compiles, passes every test, and ships plaintext database traffic.
Two guards:

1. Each of the two crates gets a unit test that asserts that sqlx has TLS, for example with
   `sqlx_core::net::tls::available()` (the builder picks the public API at 0.9.1). The test
   fails when the feature is off. The builder proves the test bites by removing
   the feature once (red-first is not enough; see the memory note on deleting the feature).
2. The `[package.metadata.cargo-machete] ignored = ["sqlx"]` entry has a comment that says what
   the line does and names the guard test.

The comments in `rs/Cargo.toml` (lines 130-156, 247, 320-323) that explain the `ring` choice
change to explain the `aws-lc-rs` choice and cite ADR-0029.

### 7.3 Call sites

All 33 `install_default` lines in 24 files (Appendix A) are deleted with their
`#[allow(deprecated…)]` attributes. `tests/support/tls_receiver.rs:74` changes to
`ServerConfig::builder_with_provider(paigasus_tls::provider())`.

### 7.4 Outbox crypto port

`secret_box.rs` changes `ring::{aead, digest, rand}` to `aws_lc_rs::{aead, digest, rand}`. The
types (`LessSafeKey`, `UnboundKey`, `Nonce`, `Aad`, `AES_256_GCM`, `NONCE_LEN`, `SystemRandom`,
`SecureRandom`) have the same names and behaviour. The format stays
`nonce(12) || ciphertext || tag(16)`, the AAD stays the 16 bytes of the channel UUID, and
`key_id` stays the first 4 bytes of SHA-256 of the key as 8 hex characters.

`webhook.rs:69-70` and the tests change `ring::hmac` to `aws_lc_rs::hmac`.

**Compatibility proof, both directions.** In a rolling deploy and on rollback, new pods seal
and old pods open the same `delivery_channel.secret_ciphertext` rows. So:

1. Before the port, with the `ring` code and a fixed key, channel UUID and nonce, seal a known
   32-byte secret. Commit the output as a hex literal. Also commit the `key_id` of the fixed
   key and the full `sign(...)` header for a fixed body and timestamp.
2. After the port, tests assert: the new code opens the fixture to the original secret; the
   new code seals with the fixed nonce to exactly the fixture bytes; `key_id` equals the
   literal; `sign(...)` equals the literal header.
3. The fixed-nonce seam is `#[cfg(test)]` only.

**HMAC oracle.** Today's HMAC tests compute their expected values with `ring::hmac`
(`webhook.rs:257-261`, `tests/outbox_webhook.rs:89-90`, `tests/outbox_e2e_pg.rs:207`). After a
naive port, code and oracle both use `aws_lc_rs`, so the tests prove nothing. Changes:

- A known-answer test with RFC 4231 test case 2 as literal bytes (key `Jefe`, its published
  HMAC-SHA256 value).
- The integration tests use an independent oracle: RustCrypto `hmac` and `sha2` as
  dev-dependencies (both are already in the lock through the gateway).

**Rollback.** Revert the PR. Stored secrets stay readable because of point 2.

### 7.5 `rs/deny.toml`

- Remove `aws-lc-rs` and `aws-lc-sys` from `[bans] deny` and their "ring-only workspace …
  SMA-786 §3" comment.
- Add `ring` to `[bans] deny` with a comment that cites ADR-0029 and G3.
- The `aws-lc-sys` 0.47.0 licence expression fits the current allow list (checked in the
  challenge). The builder confirms with `cargo deny check licenses`.
- The webpki-roots exception comment names `runtime-tokio-rustls`. Update it.

### 7.6 Post-quantum tests (G5)

1. **Guard test in `paigasus-tls`.** An in-memory rustls client and server, both from
   `provider()`, with an `rcgen` certificate. Asserts: `provider().kx_groups[0]` is
   `X25519MLKEM768`; `negotiated_key_exchange_group()` is `X25519MLKEM768` on both sides.
   Fallback: a server that offers only X25519 completes the handshake. HelloRetryRequest: a
   server that offers only secp256r1 completes the handshake (R4 depends on this path).
   `paigasus-tls`'s `moon.yml` adds `/rs/Cargo.lock` and `/rs/Cargo.toml` to
   `tasks.test.inputs`, so a lock change re-runs it.
2. **Production-path tests.** `tests/support/tls_receiver.rs` records
   `negotiated_key_exchange_group()` of each accepted connection. The webhook tests, which use
   the real `WebhookChannel::new`, assert `X25519MLKEM768`. The IAM mock IdP
   (`tests/support/mod.rs:287`) does the same with the real `HttpJwksFetcher`. These two prove
   the reqwest path end to end.
3. Proof that the tests bite: the builder changes `provider()` once and records that tests 1
   and 2 go red. The change is not committed. Test 1 bites on a provider whose kx list starts
   with X25519. Test 2 needs a provider WITHOUT `X25519MLKEM768`: a rustls 0.23.48 server picks
   the group in the CLIENT's order, so a server that only reorders its groups still negotiates
   `X25519MLKEM768` (corrected during implementation, 2026-12-10).

### 7.7 Registration of the new crate

- `rs/Cargo.toml`: a `members` line and a `paigasus-tls = { path = ..., version = "0.0.0" }`
  workspace dependency.
- `rs/crates/libs/paigasus-tls/moon.yml`: id `paigasus-tls-rs`, layer `library`,
  `fileGroups.upstreams: []`, and the test inputs from 7.6.
- `moon.yml` of agent-host, gateway and iam: a `dependsOn` edge and the two `upstreams` lines.
  `paigasus-test-docker` does NOT depend on `paigasus-tls` (it has no TLS code).
- `ts/apps/gateway-console/moon.yml:446-476`: this file copies the gateway's `upstreams` by hand
  (no gate keeps them equal). Add the two lines there too, or the e2e tier keeps a stale PASS.
- `rs/release-plz.toml`: a `[[package]]` entry with `release = false`, `publish = false`,
  `git_release_enable = false`.
- `ci/affected-graph/run.sh` lines 417 and 423: the expected lists gain `paigasus-tls-rs:lint`
  and `paigasus-tls-rs:test`.
- Root `moon.yml` `repo:nats-permissions` inputs: add the crate's two lines. The iam library
  links `paigasus-tls` (boot log), so the `nats_permissions` binary links it.
- `.github/CODEOWNERS`: regenerate with Moon.

### 7.8 Docs and comments

- `rs/CLAUDE.md`, the CA-bundle paragraph: "installs `ring` explicitly before each `Client`
  build" and "`lettre` with `rustls` and the `ring` provider" change to the new facts (reqwest
  `rustls` feature, aws-lc-rs default provider).
- Stale "ring only" or "NEVER tls-aws-lc" comments: agent-host `Cargo.toml` lines 53-56, 71,
  85, 94-101; gateway lines 46-50, 73-74, 125; iam lines 67-70, 177-180.
- ADR-0029: correct the `prefer-post-quantum` premise (section 1). I do this in Notion after
  Sven approves.
- The R4 deployment note goes in the ADR-0029 Consequences section.
- The auto-memory note `rustls-ring-provider-deprecated.md` becomes obsolete. Delete it and its
  index line after the merge.

## 8. Verification

- The full gate graph from the root `CLAUDE.md` passes in CI.
- G3 check as stated in section 2, and `cargo deny check bans` passes with the `ring` ban.
- The outbox fixture tests (7.4), RFC 4231 case 2 and the independent HMAC oracle pass.
- The post-quantum tests (7.6) pass, and the bite check is recorded in the PR.
- The sqlx TLS guard tests (7.2) pass, and their bite check is recorded in the PR.
- **TLS coverage, stated honestly.** The Docker suites use plain connections for Postgres,
  Redis and NATS. No MinIO test exists. The SMTP tests use `SmtpTls::None`. Only the webhook
  receiver and the IAM mock IdP do a real TLS handshake. So the Postgres, Redis, NATS, S3 and
  SMTP TLS paths are covered only by compilation, the `ring` ban, and the sqlx guard. This
  change does not add TLS servers for those suites.
- The container image build: a `workflow_dispatch` run of `images.yml` with arm64 too (a PR
  runs amd64 only, and the workflow is not a required check). Read its result before merge.

## 9. Risks

- R1. A dependency turns on `ring` through a default feature that the recon missed. The `ring`
  ban makes this a red CI.
- R2. `aws-lc-sys` needs a C toolchain on every build host. The probe covered the Docker
  builder, the ubuntu-24.04 runner and the Mac. The bindings stay free of rustls (section 5).
- R3. Binary size grows by 1.43 to 2.2 MB per service, and clean builds take about 7 s more.
  ADR-0029 accepted this.
- R4. The ClientHello grows from 293 B to 1458 B. A middlebox that drops a ClientHello larger
  than one segment can break a connection. rustls retries without the PQ share only on a
  HelloRetryRequest, not on a dropped packet. The only mitigation is a rebuild (section 3).
- R5. A rustls bump changes the default group order. The guard test (7.6.1) re-runs on a lock
  change and reds.

## 10. Release

The commit type is `feat(rs)`: the TLS key exchange of every outbound connection changes. So
release-plz releases `paigasus-gateway` and `paigasus-iam`. This is my call.

## 11. Left to the builder

- The exact sqlx TLS-availability API at 0.9.1.
- The task split and order. The fixtures (7.4) must be generated BEFORE the `ring` code goes.
  The G3 deny measurement comes first.

## Appendix A: install call sites (33 lines, 24 files, plus one `builder_with_provider`)

- agent-host src: `outbox/webhook.rs:91`, `outbox/email.rs:120`, `memory_s3/client.rs:135`,
  `helikon/gateway_model.rs:118`.
- agent-host tests: `outbox_e2e_pg.rs:131`, `outbox_email.rs:78,97`, `screen_wiring_pg.rs:135`,
  `ingress_latency_pg.rs:78`, `cache_sim_selftest.rs:28,111,411,426`, `worker_sigkill_pg.rs:146`,
  `support/mod.rs:158`, `support/soak.rs:357`, `support/tls_receiver.rs:58` (and `:74`,
  `builder_with_provider`).
- gateway: `upstream.rs:341,595,701,713`, `http/error.rs:783`, `http/chat.rs:251`,
  `tests/responses_proxy.rs:729`, `messages_proxy.rs:408`, `chat_proxy.rs:610,764`,
  `tool_interception.rs:256`, `examples/judge_bench.rs:218`.
- iam: `src/adapters/oidc/jwks.rs:183`, `tests/keycloak_e2e.rs:114`, `zitadel_e2e.rs:641`,
  `boot_lifecycle_pg.rs:112`.

## Appendix B: spec-challenger findings (2026-12-09)

Verdict: NEEDS REWORK. All findings are folded in except where noted.

| Finding | Severity | Result |
|---|---|---|
| sqlx can go plaintext; section 8 claimed TLS coverage that does not exist | BLOCKER | Folded: G6, 7.2 guard tests, 8 honest coverage. |
| `prefer-post-quantum` has no effect at 0.23.48 | MAJOR | Folded: removed; section 1 corrects the ADR premise. |
| The PQ test does not re-run on a lock change | MAJOR | Folded: 7.6.1 test inputs, 7.7 lists. |
| G5 did not test the production path | MAJOR | Folded: 7.6.2 webhook and JWKS assertions, HRR case. |
| Install-order trap; the anti-goal was wrong | MAJOR | Folded: option C has no install; 6.1 states the rules for A. |
| HMAC proof is self-referential | MAJOR | Folded: RFC literal, RustCrypto oracle, header fixture. |
| Fixture proves one direction only | MAJOR | Folded: both directions, `key_id`, rollback note. |
| gateway-console e2e copies upstreams by hand | MAJOR | Folded: 7.7. |
| A simpler design was not considered | MAJOR | Folded: options B and C; decision back to Sven. |
| gateway/iam direct `rustls` become unused | MINOR | Folded: 7.2. |
| `cargo tree -i ring` cannot tell absent from broken | MINOR | Folded: G3. |
| Grep misses `allow(deprecated, reason…)` | MINOR | Folded: G2; count is 33 plus 1. |
| No gate keeps the bindings free of rustls | MINOR | Folded: section 5 extends `repo:wasm-getrandom-free`. |
| test-docker has no reason to depend | MINOR | Folded: 7.7. |
| Install-conflict test pollutes global state | MINOR | Folded for option A only (6.1). |
| Stale comments | MINOR | Folded: 7.8. |
| Image build arm64 | MINOR | Folded: 8. |
| nats-permissions "if" | MINOR | Folded: 7.7. |
| Boot log line for provider and groups | MINOR | Folded: 7.1. |
| Questions: R4 mitigation, phantom lock entry, commit type, Docker TLS, install site | QUESTION | Answered in 3, G3, 10, 7.2, 6.1. |

## Appendix C: plan-time corrections (2026-12-10)

The plan writer found these gaps. The plan
(`docs/superpowers/plans/2026-12-10-sma-912-pq-tls.md`) implements each one.

- 7.2: `paigasus-test-docker` also uses `testcontainers` and `testcontainers-modules` with
  default features (`ring`). Every such line gets `default-features = false`, or feature
  unification keeps `ring`.
- 7.2 and 7.6.2: iam's direct `rustls` leaves `[dependencies]` and moves to
  `[dev-dependencies]`, because the mock IdP and the JWKS assertion need it.
- 7.6.3: reqwest uses `aws_lc_rs::default_provider()` by itself, so a mutation of `provider()`
  reaches only the test servers. The mock IdP therefore builds its config from
  `paigasus_tls::provider()`, not from axum-server's process default.
- 7.2 guard: sqlx 0.9.1 does not re-export `net::tls`, so the guard tests use a `sqlx-core`
  dev-dependency. The guard also reads the no-dev feature tree, because dev-dependencies can
  turn on sqlx TLS in the test build only.
- 7.4: the fixed-nonce seam is a private `seal_with_nonce` that production `seal` calls. Only
  `mod tests` passes a fixed nonce. No test-only API exists in the production build.
- 7.7: the boot log line is in the iam binary, not the library. The `repo:nats-permissions`
  inputs are still needed, because the nextest run builds the binary.
- 7.7: the comment at `ci/affected-graph/run.sh:405-408` counts the non-lint tasks that key on
  `rs/Cargo.lock`. `paigasus-tls-rs:test` is a new one, so the comment changes.
- G7: the aws-lc RS256 path accepts only 2048 to 8192 bit RSA keys. If `rust_crypto` accepts
  shorter keys, an IdP with a short key fails after the switch. Task 7 measures this and
  records the result. The iam dev-dependency `p256` can keep `crypto-bigint` in the graph.
