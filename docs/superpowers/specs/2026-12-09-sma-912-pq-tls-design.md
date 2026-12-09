# SMA-912: Move rustls to the aws-lc-rs provider for post-quantum TLS

- Linear: SMA-912
- ADR: ADR-0029 (Accepted 2026-12-08), "Use aws-lc-rs as the rustls provider for post-quantum TLS"
- Branch: `feature/sma-912-move-rustls-to-the-aws-lc-rs-provider`

## 1. Intent

The Rust services make outbound TLS connections to Postgres, Redis, NATS, S3, SMTP, webhooks,
OIDC/JWKS endpoints and the LLM upstreams. Today every connection uses the rustls `ring`
provider. That provider has no post-quantum key exchange, and rustls 0.23.48 marks it
`#[deprecated]`. PR 587 added `#[allow(deprecated)]` on 34 call sites to keep the build green.

ADR-0029 chose `aws-lc-rs` with the rustls feature `prefer-post-quantum`. With that feature,
`X25519MLKEM768` is the first group that rustls offers. A peer that supports ML-KEM then
negotiates a hybrid post-quantum key exchange. A peer that does not support it falls back to
X25519. This protects recorded traffic against a future quantum computer
("harvest now, decrypt later").

The probe on 2026-12-08 measured the cost: `aws-lc-rs` builds with gcc only in
`rust:1.100.0-bookworm` (amd64 and arm64) and on the development Mac. The handshake negotiated
`X25519MLKEM768`. Each binary grows by 1.43 to 2.2 MB. A clean build takes about 7 s more.

## 2. Goals

- G1. `aws-lc-rs` is the only rustls `CryptoProvider` in the `rs/` workspace, with
  `prefer-post-quantum` on.
- G2. One function selects and installs the provider. All 34 call sites use it. No
  `#[allow(deprecated)]` for the rustls provider stays in the tree.
- G3. `ring` leaves the resolved dependency graph completely: `cargo tree --locked -i ring
  --target all -e all` prints nothing. `rs/deny.toml` bans `ring` with no exception, so it
  cannot come back unnoticed. Note: `rs/Cargo.lock` can still hold a `ring` entry for an
  optional dependency that no build turns on. Today `x509-parser` (an optional `rcgen`
  dependency) is in the lock with `ring`, but `cargo tree -i x509-parser --all-features
  --target all` prints nothing. The builder checks, after the change, which `ring` lock entries
  remain and why, and records the answer in the PR.
- G4. The outbox crypto (`secret_box.rs` AES-256-GCM, `webhook.rs` HMAC-SHA256) moves from
  `ring` to `aws_lc_rs` with a byte-identical format. A secret that the old code sealed opens
  with the new code.
- G5. A test proves that a client built by the production path offers `X25519MLKEM768` first and
  negotiates it with a peer that supports it.

## 3. Non-goals

- Inbound TLS. The services do not terminate TLS themselves in production. A proxy or the
  platform terminates it. Post-quantum support there is a deployment item.
- The ML-KEM support of each peer (managed Postgres, Redis, NATS, S3, SMTP relays, LLM
  APIs). A peer without ML-KEM falls back to X25519. This change cannot settle that.
- A change of the data crypto algorithms. AES-256-GCM, SHA-256 and HMAC-SHA256 are symmetric.
  Shor's algorithm does not apply, and Grover's algorithm leaves about 128 bits of security
  (ADR-0029, Consequences).
- FIPS mode of `aws-lc-rs`.
- The policy compiler (`rs/tools/paigasus-policy-compiler`). It has its own lock and contains
  no rustls and no `ring`.
- `jsonwebtoken`. It uses the `rust_crypto` backend, which contains no `ring`. No change.

## 4. Anti-goals

- A second provider in the lock, for example `ring` kept "for tests only". Two providers make
  `CryptoProvider::get_default()` depend on the install order. G3 forbids this.
- A changed ciphertext format or HMAC output in the outbox. Stored webhook secrets must stay
  readable, and receivers must not see a signature change.
- A silent fallback. If the provider is not installed, a client build must fail as it does
  today. It must not choose a provider by itself.

## 5. Constraints

- Edition 2024, rust-version 1.95, `-D warnings` (dead code is a hard error).
- `rs/Cargo.toml` `members` holds literal paths only (A9, A11).
- A new crate needs a `moon.yml` with `fileGroups.upstreams` (A6 strict equality), and every
  dependent project needs a hand-written `dependsOn` edge plus the crate's sources in its
  `upstreams` (ci/CLAUDE.md: Moon does not resolve `workspace = true`).
- `.github/CODEOWNERS` is Moon-generated. Regenerate it; do not edit it by hand.
- `publish = false` crates need a `release = false` / `publish = false` entry in
  `rs/release-plz.toml`.
- The Windows legs (`prebuild`, `wheels`) build only the bindings. The bindings do not
  depend on rustls, so the `aws-lc-sys` C build does not reach Windows. This must stay true.
- `paigasus-wasm` must stay free of `aws-lc-sys` (`repo:wasm-getrandom-free`). The kernel does
  not depend on rustls, so this holds today.

## 6. Approaches

The open question was where the provider choice lives. No shared TLS crate exists.

1. **New library crate `paigasus-tls`.** It holds the install function and the provider
   accessor. The three services and `paigasus-test-docker` depend on it. One owner for the
   provider choice; the next provider change is one edit. Cost: a one-time crate registration
   (members, `moon.yml`, release-plz, CODEOWNERS, affected-graph lists).
2. **Put the helper in `paigasus-observability`.** All three services already use that crate,
   so there is no registration cost. It mixes TLS policy into a metrics and tracing crate.
3. **One helper per service, plus one in `paigasus-test-docker`.** Four copies of the same
   lines. The next provider change needs four edits again, which is the problem ADR-0029
   wants to remove.

**Sven chose option 1 on 2026-12-09.**

## 7. Design

### 7.1 The crate `paigasus-tls`

Path: `rs/crates/libs/paigasus-tls`. `publish = false`, version `0.0.0`, workspace lints.

Public surface (my call, the builder can adjust names):

```rust
// SPDX-License-Identifier: Apache-2.0
/// The workspace's one rustls crypto provider: aws-lc-rs, post-quantum key exchange first.
pub fn provider() -> Arc<rustls::crypto::CryptoProvider>;

/// Installs `provider()` as the process default. Idempotent: a second call, or a call after
/// another thread installed the same provider, is a no-op. Returns an error only if a
/// DIFFERENT provider is already the process default.
pub fn install_default() -> Result<(), TlsProviderError>;
```

- `install_default` wraps `CryptoProvider::install_default`. rustls returns `Err` when any
  provider is already installed. The function then compares the installed provider with
  `provider()` (for example by its cipher suites and key-exchange groups) and returns `Ok` when
  they are the same, `Err` when they are not. With G3 a different provider cannot exist in the
  lock, so the error path is a guard, not a normal case.
- Call sites that today `let _ = ring::default_provider().install_default();` change to
  `paigasus_tls::install_default()`. Production call sites propagate or `expect` the error
  with a clear message (builder decides per site; today they ignore it). Test sites may
  `expect`.
- `tests/support/tls_receiver.rs:74` uses `ServerConfig::builder_with_provider(...)`. It changes
  to `builder_with_provider(paigasus_tls::provider())`.
- Dependencies: `rustls = { workspace = true }` with the workspace features
  `["aws_lc_rs", "prefer-post-quantum", "std"]`, and `thiserror`.

The convention is OOP with dependency injection. Here the state is a process-global
default that rustls owns, so a free function is the honest shape. A wrapper struct would
add a type with no state. This is my call; the builder can change it if a call site needs
to inject a provider (the accessor `provider()` already allows that).

### 7.2 Workspace dependency changes (`rs/Cargo.toml`)

| Crate | Today | After |
|---|---|---|
| `rustls` 0.23.48 | `["ring", "std"]` | `["aws_lc_rs", "prefer-post-quantum", "std"]` |
| `reqwest` | `rustls-no-provider` | No change. The installed default is the provider. |
| `object_store` 0.14.2 | `["aws-base","reqwest","ring"]` | `["aws-base","reqwest","aws-lc-rs"]` |
| `ring` 0.17 | workspace dependency | Removed. |
| `lettre` 0.11.25 | `[..., "tokio1-rustls", "ring", "webpki-roots"]` | `ring` → `aws-lc-rs`. Do not use `tokio1-rustls-tls` (it pulls `ring`). |
| `sea-orm` / `sea-orm-migration` 2.0.4 | `runtime-tokio-rustls` | `runtime-tokio`, plus a direct `sqlx = { version = "0.9", default-features = false, features = ["tls-rustls-aws-lc-rs"] }` in each crate that uses sea-orm. sea-orm has no aws-lc runtime feature; Cargo merges the sqlx features. |
| `redis` 1.8.3 | rustls, provider-neutral | No change. |
| `async-nats` 0.53.0 | `[..., "ring", ...]` | `ring` → `aws-lc-rs`. |
| `aws-lc-rs` | banned | New workspace dependency, for the outbox crypto (7.4). |

Service and lib manifests:

| Crate | Change |
|---|---|
| `tonic` 0.14.9 (agent-host, gateway) | `tls-ring` → `tls-aws-lc` |
| `tokio-rustls` 0.26.6 (agent-host dev) | `ring` → `aws-lc-rs` |
| `rcgen` 0.14.10 (dev, all three services) | `ring` → `aws_lc_rs` |
| `testcontainers` 0.27, `testcontainers-modules` 0.15 (`paigasus-test-docker`, agent-host, gateway, iam) | `default-features = false`, add `aws-lc-rs`, keep the other default features the suites need. Do not turn on `host-port-exposure` (it pulls `russh`, which uses `ring`). |
| agent-host `ring` (line 46) | Replaced by `aws-lc-rs`. |

The sqlx direct dependency is used only for feature unification. `cargo-machete` reports it
as unused. Add `[package.metadata.cargo-machete] ignored = ["sqlx"]` with a comment in each
crate that needs it.

The comments in `rs/Cargo.toml` (lines 130-156, 247, 320-323) that explain the `ring`
choice change to explain the `aws-lc-rs` choice and cite ADR-0029.

### 7.3 Call sites

All 34 install lines in 25 files (listed in Appendix A) change to `paigasus_tls`. Each one
loses its `#[allow(deprecated)]`. After the change, `grep -rn "crypto::ring" rs/crates` and
`grep -rn "allow(deprecated)" rs/crates` find no provider use.

### 7.4 Outbox crypto port

`secret_box.rs` changes `ring::{aead, digest, rand}` to `aws_lc_rs::{aead, digest, rand}`. The
types (`LessSafeKey`, `UnboundKey`, `Nonce`, `Aad`, `AES_256_GCM`, `NONCE_LEN`, `SystemRandom`,
`SecureRandom`) have the same names and behaviour. The format stays
`nonce(12) || ciphertext || tag(16)`, the AAD stays the 16 bytes of the channel UUID, and
`key_id` stays the first 4 bytes of SHA-256 of the key as 8 hex characters.

`webhook.rs:69-70` and the tests `outbox_webhook.rs:89-90`, `outbox_e2e_pg.rs:207` change
`ring::hmac` to `aws_lc_rs::hmac`. The RFC 4231 test vector (key `Jefe`) must still pass.

**Compatibility proof (required).** Before the port, with the `ring` code, seal a known
32-byte secret under a known key, channel UUID and nonce, and commit the output as a hex
fixture. After the port, a test opens that fixture with the `aws_lc_rs` code and gets the
original secret back. A test that seals and opens with the new code only proves nothing about
stored data. The seal function takes its nonce from `SystemRandom`, so the fixture generator
needs a seam to pass a fixed nonce (test-only, behind `#[cfg(test)]` or a `pub(crate)` helper).

### 7.5 `rs/deny.toml`

- Remove `aws-lc-rs` and `aws-lc-sys` from `[bans] deny` and remove their "ring-only
  workspace … SMA-786 §3" comment.
- Add `ring` to `[bans] deny` with a comment that cites ADR-0029 and G3.
- Check that the `aws-lc-sys` licence (ISC, Apache-2.0, OpenSSL-style notices) passes
  `[licenses]`. Add an exception or a clarify entry if `cargo deny` needs one.

### 7.6 Post-quantum test (G5)

A test in `paigasus-tls` builds an in-memory rustls client and server from `provider()`,
with an `rcgen` certificate, runs the handshake over a pair of in-memory streams (or
`rustls::ConnectionCommon` byte transfer), and asserts:

- the client's offered groups start with `X25519MLKEM768`;
- `negotiated_key_exchange_group()` on both sides is `X25519MLKEM768`.

A second assertion proves the fallback: a server that offers only X25519 still completes the
handshake with the client from `provider()`.

### 7.7 Registration of the new crate

- `rs/Cargo.toml`: a `members` line and a `paigasus-tls = { path = ..., version = "0.0.0" }`
  workspace dependency.
- `rs/crates/libs/paigasus-tls/moon.yml`: id `paigasus-tls-rs`, layer `library`,
  `fileGroups.upstreams: []`.
- Each dependent project's `moon.yml` (agent-host, gateway, iam, and `paigasus-test-docker` if
  it depends on the crate): a `dependsOn` edge and the two `upstreams` lines. Every project
  whose closure now reaches `paigasus-tls` through `paigasus-test-docker` needs the lines too
  (A6 walks the Moon closure).
- `rs/release-plz.toml`: a `[[package]]` entry with `release = false`, `publish = false`,
  `git_release_enable = false`.
- `ci/affected-graph/run.sh` lines 417 and 423: the expected affected lists gain
  `paigasus-tls-rs:lint`.
- Root `moon.yml` `repo:nats-permissions` inputs: add the crate's sources if the
  `nats_permissions` binary now links it.
- `.github/CODEOWNERS`: regenerate with Moon.

### 7.8 Docs and memory

- `rs/CLAUDE.md`, the CA-bundle paragraph: "installs `ring` explicitly before each `Client`
  build" and "`lettre` with `rustls` and the `ring` provider" change to `aws-lc-rs` via
  `paigasus_tls::install_default()`.
- The auto-memory note `rustls-ring-provider-deprecated.md` becomes obsolete. Delete it and its
  index line after the merge.
- `osv-scanner.toml` needs no change unless an advisory appears for `aws-lc-sys`.

## 8. Verification

- The full gate graph from the root `CLAUDE.md` passes in CI (`moon ci`, `repo:deny`,
  `repo:machete`, `repo:affected-smoke`, `repo:publish-metadata`).
- `cargo tree --locked -i ring --target all -e all` in `rs/` prints nothing, and
  `cargo deny check bans` passes with the new `ring` ban. Every `ring` entry left in
  `rs/Cargo.lock` is explained in the PR (see G3).
- The outbox fixture test (7.4) and the RFC 4231 vector pass.
- The post-quantum test (7.6) passes.
- The Docker-backed suites of the three services pass. They cover Postgres (sqlx), Redis,
  NATS, S3 (MinIO), SMTP and webhook TLS.
- The container image build (`images.yml`) passes. Start it with `workflow_dispatch` if the
  path filter does not select it. `rs/Dockerfile` uses `rust:*-bookworm`, which the probe
  showed builds `aws-lc-sys` with gcc only.

## 9. Risks

- R1. A dependency turns on `ring` through a default feature that the recon missed. The
  `deny.toml` ban (G3) makes this a red CI, not a silent second provider.
- R2. `aws-lc-sys` needs a C toolchain on every build host. The probe covered the Docker
  builder, the ubuntu-24.04 runner and the Mac. Windows legs do not compile rustls.
- R3. Binary size grows by 1.43 to 2.2 MB per service, and clean builds take about 7 s more.
  ADR-0029 accepted this.
- R4. The ClientHello grows from 293 B to 1458 B. A middlebox that drops a ClientHello larger
  than one segment can break a connection. rustls retries without the PQ share only on a
  HelloRetryRequest, not on a dropped packet. Not seen in the probe; record it as a
  deployment note.

## 10. Left to the builder

- The exact form of the provider-equality check in `install_default`.
- Per call site: `?`, `expect`, or a logged error for the install result.
- The task split and order. A sensible order: crate and test first, then the workspace
  features and the outbox port with its fixture (the fixture must be generated BEFORE the
  `ring` removal), then the call sites, then `deny.toml`, then registration and docs.

## Appendix A: install call sites (34 lines, 25 files)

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
