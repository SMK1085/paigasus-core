<!-- moon-diagnosis:ok -->
# SMA-921 Core PR 2: the Egress Proxy Sidecar Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The egress-proxy sidecar registers a run on the control socket, gives the run its own CA and proxy socket, intercepts each `CONNECT`, removes the credential headers of the agent, injects the real credential (static, Basic or OAuth with refresh), and forwards the request over verified TLS to an address that passed the allow rule. Hosts without a credential pass without injection when the operator and the agent both allow them.

**Architecture:** `paigasus-egress-core` (no I/O) gets the address allow rule, the header policy (authority, methods, removal, injection), the masker, and a tower layer that applies them. `paigasus-egress-proxy` gets a Postgres store for the run predicate and the credential rows, a run registry with a CA per run, a 30 s re-check, a per-run HTTP/1.1 `CONNECT` server with TLS termination and an h1/h2 inner server, a checked upstream connector, the OAuth refresh service, metrics, and an image. The agent host changes only the match on the control reply.

**Tech Stack:** Rust 2024 (rust-version 1.95), hyper 1 + hyper-util 0.1 (server and legacy client), tokio-rustls 0.26 and rustls 0.23 with `paigasus_tls::provider()` (aws-lc-rs), rcgen 0.14 (`aws_lc_rs`), rustls-platform-verifier 0.7, tower 0.5, http-body 1, sea-orm raw SQL on Postgres, `metrics`, promtool, Docker (`ci/images/run.sh`).

**Spec:** `docs/superpowers/specs/2026-12-10-sma-794-credential-egress-proxy-design.md` (revision 3). This plan implements spec §12.2 item 3: §7 (registration, control socket, egress policy), §8 (proxy, matching, address checks, interception, OAuth, masking, metrics), §11.2 and §11.5. Read the spec with the plan. The spec decides; where the code differs, the plan follows the code (see "Spec deltas").

**Out of scope (PR 3, SMA-925, and SMA-924):** the Bash tool, `[sandbox]`, the probe, the Helikon bump, the agent-host `RegisterRun` client, `agent_host_sandbox_available` and its alert, the root filesystem image, the §10.2 pod section of the runbook, the §11.3 "done when" test, the §11.4 container test, the Helm sidecar and its release chain. Do not add code for them.

## Global Constraints

- Every new source file starts with `// SPDX-License-Identifier: Apache-2.0` (`#` in YAML and shell).
- No new crate. New files go into `paigasus-egress-core` and `paigasus-egress-proxy`. Edition 2024 and rust-version 1.95 come from the workspace.
- Branch `feature/sma-921-egress-proxy-sidecar-interception-injection`. Commits: conventional with a scope (`feat(rs): … (SMA-921)`, `ci(repo): …`, `docs(rs): …`, `chore(repo): merge …`), every line at most 100 characters, no `#NNN` line in a body, trailer `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never `--no-verify`, `--amend`, `git reset`, `git stash`.
- **The parent issue key must never be in a commit message, the PR title or the PR body** (Linear would close the parent). Only SMA-921 appears there. The spec path may stay in the plan.
- Shell for every `Run:` line: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`; Rust commands run in `rs/`.
- Each task leaves `cargo clippy --workspace --all-targets --features paigasus-agent-host/test-model -- -D warnings` and `cargo fmt --check` clean. `warnings = "deny"`: each task wires what it adds (into `main.rs` or a caller) or keeps it `pub` in a library; no item that only a later task uses.
- Crypto: aws-lc-rs only (ADR-0029). `deny.toml` bans `ring`. Every new dependency uses its aws-lc feature and `default-features = false` where the crate has a `ring` default (`rcgen`, `tokio-rustls`, `hyper-rustls` is not used). After each `Cargo.toml` edit run `cargo tree -i ring` (expect "nothing to print"), `cargo deny check` (in `rs/`) and `cargo machete rs` (repo root). A new advisory ignore, a banned crate or a licence outside the allow list: **stop and ask**. No code installs a process-wide rustls provider; every `ServerConfig`/`ClientConfig` uses `builder_with_provider(paigasus_tls::provider())`.
- Dependencies are added in the task that first uses them, at the version already in `Cargo.lock`: `tower` (workspace), `http-body` 1, `http-body-util` 0.1, `bytes` (workspace), `percent-encoding` 2 (egress-core); `hyper` 1 (`server`, `client`, `http1`, `http2`), `hyper-util` 0.1 (`tokio`, `client-legacy`, `http1`, `http2`), `tokio-rustls` 0.26 (`default-features = false`, `aws-lc-rs`), `rustls` (workspace), `paigasus-tls` (workspace), `rcgen` 0.14 (`default-features = false`, `crypto`, `pem`, `aws_lc_rs`), `rustls-platform-verifier` 0.7, `form_urlencoded` 1, `metrics` (workspace), `chrono`, `uuid` (`v7` only if minted), `ipnet`, `async-trait`, `tokio-util` `rt` (sidecar). Dev: `h2` 0.4 (sidecar, Task 10), `paigasus-agent-host` (sidecar, Task 5).
- A new in-tree `{ workspace = true }` dependency of the sidecar (`paigasus-tls`, dev `paigasus-agent-host`) gets a hand-written `dependsOn` in `rs/crates/services/paigasus-egress-proxy/moon.yml` and its transitive sources in `fileGroups.upstreams`. Prove it with `/bin/bash ci/affected-graph/run.sh` (A6) in the task that adds it.
- Docker tests: run with `PAIGASUS_REQUIRE_DOCKER=1`. Each new Docker-backed test binary of the sidecar goes into the `package(=paigasus-egress-proxy) and (…)` filter in `rs/.config/nextest.toml` (retry policy, `test-group = 'docker-containers'`).
- No log line, error text, `Debug` output, metric label or HTTP body holds a header value, a query string, a request or response body, a token, a secret, a sealed blob, or a key. Metric labels never hold an org, a principal, a host or a credential id (spec §8.9, §8.10).
- Every failure ends the request or the tunnel with an error status; no path sends a request without its checks (spec §8.5). A fixed HTTP error body never spells a code of the error registry. After each task that adds a string literal on an error path, run `moon run repo:error-code-single-site`.
- PR 1 rulings that bind this PR: `allow_domains` limits only the egress domains of an agent, never credential hosts; `client_secret` exists only for `OAuthRefresh`, and the `OAuthClientCredentials` client secret is in `secret.value`; the seal is AES-256-GCM through aws-lc-rs; the starter policy revision (13) does not change here (no IAM change).
- A fence on the lease row follows `rs/CLAUDE.md` "Postgres fences". The `RegisterRun` predicate is one plain `SELECT` with no row lock, so `clock_timestamp()` in its `WHERE` is correct there.

Spec values:

| Key | Value |
|---|---|
| Registration predicate | `run.status = 'running'`, `run.lease_token = $token`, `inbox_lease.token = $token`, `inbox_lease.expires_at > clock_timestamp()`, `inbox_lease.holder` starts with `<HOSTNAME>/` |
| Deadline | clamp to `run.started_at + 3600 s`; CA validity now → deadline + 5 min |
| Run CA | ECDSA P-256; permitted DNS subtrees = active credential hosts + egress intersection (`*.b` gives subtree `b`); none → only `invalid`; excluded `0.0.0.0/0` and `::/0`; `pathLenConstraint 0` |
| Limits | `max_runs` 256; `max_connections_per_run` 64; 256 leaf certificates per run |
| Re-check | every 30 s; two failed DB checks in a row → every run suspended (503) until a check succeeds |
| Metadata list | `169.254.0.0/16`, `100.100.100.200/32`, `168.63.129.16/32`, `fd00:ec2::254/128`, `192.0.0.192/32` |
| Refused, not unwrapped | `::ffff:0:0/96`, `::ffff:0:0:0/96`, `::/96`, `64:ff9b::/96`, `64:ff9b:1::/48`, `2002::/16`, `2001::/32` |
| Stripped always | `authorization`, `proxy-authorization`, `x-api-key`, `api-key`, `x-auth-token`, `private-token`, `x-goog-api-key`, `x-amz-security-token`, the injected header, `strip_headers`, hop-by-hop, `Connection`-named, `host` |
| Methods | `TRACE`, `TRACK`, `CONNECT`, h2 extended `CONNECT` → 405; h1 `Upgrade` only `websocket` |
| h2 server | max 100 concurrent streams, header list 64 KiB, explicit reset-flood limits |
| OAuth | reuse a token valid ≥ 60 s; one refresh per credential; `idle_in_transaction_session_timeout = 15s`; token call total 10 s; back-off 30 s; no `expires_in` → 300 s; 401 refresh only if token older than 60 s or `error="invalid_token"` |
| Outcomes | `injected`, `passed`, `denied_host`, `denied_ip`, `denied_fronting`, `denied_method`, `ambiguous_binding`, `credential_unusable`, `upstream_error`, `refresh_failed`, plus `limited`, `suspended` (delta 2) |
| Denied log lines | at most 10 per second per run; the rest counted |
| Sidecar uid | image `USER 65533`; refuse uid 0 and `worker_uid` (PR 1) |

## Review Focus

1. **A long `runs_dir`.** A Unix socket path holds at most 107 bytes. `<runs_dir>/<uuid>.sock` adds 42 bytes, so a long `runs_dir` fails every registration at `bind`. Expected: the sidecar refuses to start. Test: `a_runs_dir_too_long_for_a_socket_path_is_refused` (Task 5).
2. **`expires_at` precision.** Postgres keeps microseconds. An `expires_at` with nanoseconds gives an access-token AAD that differs after the round trip, so no stored token opens and every request refreshes. Test: `a_stored_access_token_opens_after_the_database_round_trip` (Task 11).
3. **A short-lived token.** An IdP that answers `expires_in: 30` must not cause a refresh loop or a 502. Expected: the new token serves the requests that waited, and the next request refreshes again. Test: `a_token_with_a_short_lifetime_serves_the_waiting_requests` (Task 11).
4. **An upper-case or trailing-dot `CONNECT` host** (`API.Test.:443`) with SNI `api.test`. Expected: it matches its binding and injects. Test: `a_connect_host_in_upper_case_with_a_trailing_dot_matches_its_binding` (Task 10).
5. **A forged binding (R2).** The worker can seal any plaintext. A sealed host `*.com:443`, or a port outside the sidecar `allowed_ports`, must not bind. Expected: the credential is skipped (`invalid_binding`), with no state write, and its display hosts still block the egress path. Test: `a_forged_binding_with_a_public_suffix_wildcard_is_skipped` (Task 7).

---

### Task 0: Preflight

**Files:** none changed, except a merge commit if needed.

- [ ] **Step 1: Branch and base.** Confirm the branch name above and `git log --oneline -2` (head is the spec N3 docs commit on `0fd60d02`). Run `git fetch origin` and `git log HEAD..origin/main --oneline`. If `main` moved, `git merge origin/main` and commit `chore(repo): merge origin/main into the SMA-921 branch`.
- [ ] **Step 2: Baseline.** `cargo tree -i ring` (expect "nothing to print"), `cargo deny check`, and `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-egress-core -p paigasus-egress-proxy` pass before any change. Record the test count.
- [ ] **Step 3: API check (B5).** In a scratch crate outside the repo (scratchpad, `cargo new`, path deps are not needed), confirm against the locked versions: `rcgen::NameConstraints`/`GeneralSubtree::{DnsName, IpAddress}` and `IsCa::Ca(BasicConstraints::Constrained(0))`; `rustls_platform_verifier::Verifier::new_with_extra_roots(roots, provider)`; `tokio_rustls::LazyConfigAcceptor`; `hyper::server::conn::http2::Builder::{max_concurrent_streams, max_header_list_size, max_pending_accept_reset_streams, max_local_error_reset_streams, enable_connect_protocol}`. Report a missing item to the coordinator before Task 6; do not change the design.

### Task 1: The address allow rule (`paigasus-egress-core`)

**Files:**
- Create: `rs/crates/libs/paigasus-egress-core/src/address.rs`
- Modify: `src/lib.rs` (`pub mod address;`)

**Interfaces:**
- Produces:
  - `pub fn is_global_unicast(ip: IpAddr) -> bool` — IPv4: longest-prefix match in `IPV4_SPECIAL: &[(&str, bool /* globally reachable */, &str /* RFC */)]`, no match → true; multicast and `240.0.0.0/4` false. IPv6: false outside `2000::/3`; then the same match in `IPV6_SPECIAL`. Encode the IANA IPv4 and IPv6 special-purpose registries as of the commit date; put the registry URL and the retrieval date in the module doc.
  - `pub const METADATA_NETS: [&str; 5]` and `pub const REFUSED_TRANSITION_NETS: [&str; 7]` (values in the table above).
  - `pub enum AddressDenial { Metadata, OperatorDeny, Transition, Loopback, NotGlobal }` (`thiserror`, no address in the text).
  - `pub fn check_address(ip: IpAddr, deny: &[IpNet], private_allow: &[IpNet]) -> Result<(), AddressDenial>` — order: metadata, operator deny, transition, loopback, global → `Ok`, inside `private_allow` → `Ok`, else `NotGlobal`.
  - `pub fn intersect_private(sealed: &[IpNet], operator: &[IpNet]) -> Vec<IpNet>` — keep a sealed range only when one operator range contains it; drop any range that contains a loopback address.

- [ ] **Step 1: Write the failing tests** (`address.rs` `#[cfg(test)]`):
  - `every_ipv4_registry_entry_has_its_reachability` and `every_ipv6_registry_entry_has_its_reachability`: for each table row, the first address of the block gives `is_global_unicast == reachable` (a table-driven loop with the row's RFC in the assert message).
  - `ordinary_public_addresses_are_global`: `1.1.1.1`, `8.8.8.8`, `2606:4700::1111`.
  - `transition_forms_are_refused_not_unwrapped`: `::ffff:1.1.1.1`, `::ffff:0:1.1.1.1`, `::1.1.1.1`, `64:ff9b::101:101`, `64:ff9b:1::1`, `2002:101:101::1`, `2001:0:1::1` → `Transition`.
  - `the_metadata_list_is_refused_even_inside_private_allow`: each metadata address with `private_allow = ["0.0.0.0/0", "::/0"]` → `Metadata`.
  - `operator_deny_wins_over_a_global_address`: `1.1.1.1` with `deny = ["1.1.1.0/24"]` → `OperatorDeny`.
  - `loopback_is_never_allowed`: `127.0.0.1` and `::1` with `private_allow = ["127.0.0.0/8", "::1/128"]` → `Loopback`.
  - `a_private_address_needs_private_allow`: `10.1.2.3` → `NotGlobal`; with `["10.0.0.0/8"]` → `Ok`.
  - `intersect_private_keeps_only_contained_ranges`: sealed `["10.1.0.0/16", "192.168.0.0/16", "127.0.0.0/8"]`, operator `["10.0.0.0/8", "127.0.0.0/8"]` → `["10.1.0.0/16"]`; empty operator → empty.
- [ ] **Step 2: Run, expect FAIL:** `cargo nextest run -p paigasus-egress-core address`.
- [ ] **Step 3: Implement** per the Interfaces. Parse the tables once (`LazyLock<Vec<(IpNet, bool)>>`).
- [ ] **Step 4: Run, expect PASS.** Commit `feat(rs): add the egress address allow rule (SMA-921)`.

### Task 2: Authority, methods, header removal and injection (`paigasus-egress-core`)

**Files:**
- Create: `rs/crates/libs/paigasus-egress-core/src/policy.rs`
- Modify: `src/host.rs` (two PR 1 deferred fixes and `check_dns_name`), `src/lib.rs`, `Cargo.toml` (`percent-encoding`; `http` is there)

**Interfaces:**
- Consumes: `CredentialKind`, `CredentialSecret`, `HeaderFormat` (PR 1).
- Produces:
  - `host.rs`: `pub fn check_dns_name(host: &str) -> Result<(), HostError>` — the syntax rule of `check_syntax` with no wildcard allowed. Fix 1 (deferred "port 0"): `parse_host_pattern` returns `InvalidPort` for port 0 before the list check. Fix 2 (deferred "`api.0xlab`"): a last label is a number form only when it is all digits, or `0x` followed by one or more hex digits only.
  - `pub struct Authority { host: String, port: u16 }` with `pub fn parse_connect(target: &str) -> Result<Authority, AuthorityError>` (authority form `host:port`; port required, 1..=65535; host lower-cased, one trailing dot removed, then `check_dns_name`; an IP literal → `AuthorityError::IpLiteral`, anything else → `AuthorityError::Invalid`), `host()`, `port()`, `Display` as `host:port`, and `pub fn same_as(&self, value: &str) -> bool` (normalize `value` the same way; a missing port means 443).
  - `pub enum Denial { Fronting, Method }` with `pub fn status(&self) -> http::StatusCode` (421, 405).
  - `pub fn check_request(connect: &Authority, sni: &str, parts: &http::request::Parts) -> Result<(), Denial>` — SNI, `parts.uri.authority()` (absolute form and `:authority`), each `Host` value; more than one `Host` → `Fronting`; a URI scheme other than `https` → `Fronting`. Method rules of the table. An h2 extended `CONNECT` has the method `CONNECT`, so the method rule covers it (egress-core does not depend on hyper).
  - `pub struct Injection { name: HeaderName, value: HeaderValue /* set_sensitive(true) */, mask_forms: Vec<Zeroizing<Vec<u8>>> }` with a redacted `Debug`, `pub fn name(&self) -> &HeaderName`, `pub fn mask_forms(&self) -> &[Zeroizing<Vec<u8>>]`, and constructors `pub fn for_static(kind: &CredentialKind, secret: &CredentialSecret) -> Result<Injection, InjectionError>` (`StaticHeader` Bearer → `authorization: Bearer <s>`, Raw → `<header>: <s>`, `Basic` → `authorization: Basic base64(user:s)`; an OAuth kind → `InjectionError::NotStatic`) and `pub fn bearer(token: &[u8]) -> Result<Injection, InjectionError>`. `mask_forms` comes from `mask::mask_forms` (Task 3); until Task 3, Task 2 stores the raw secret only, and Task 3 adds the encodings.
  - `pub const ALWAYS_STRIPPED: [&str; 8]`; `pub struct HeaderPolicy { extra: Vec<HeaderName> }` with `pub fn new(extra: Vec<HeaderName>) -> HeaderPolicy` and `pub fn prepare(&self, parts: &mut http::request::Parts, connect: &Authority, injection: Option<&Injection>)`. Always: remove the hop-by-hop names, the names listed in `Connection`, and `host`; set `parts.uri` to `https://<connect><path-and-query>`; for an h1 `Upgrade: websocket` request, put back `connection: upgrade` and `upgrade: websocket` after the removal. Only with an injection: remove every copy of `ALWAYS_STRIPPED`, the injected name and `extra` (case-insensitive by `HeaderName`), insert the injection (overwrite), and set `accept-encoding: identity`. Without an injection (an egress domain) no other header changes (spec §7.4: "It removes no header", so an agent-supplied token still reaches its egress host).

- [ ] **Step 1: Write the failing tests** (`policy.rs`, and `host.rs` for the fixes):
  - `port_0_is_refused_before_the_port_list` (`parse_host_pattern("a.x.com", 0, [0, 443])` → `InvalidPort`).
  - `a_label_that_starts_with_0x_is_a_name_unless_it_is_hex`: `api.0xlab` ok; `0x7f.1`, `a.0x7f`, `a.0x` → `IpLiteral`.
  - `parse_connect_normalizes`: `API.Test.:443` → `api.test:443`; `api.test` (no port), `api.test:0`, `api.test:70000`, `10.0.0.1:443`, `[::1]:443`, `*.x.com:443` → errors (IP forms → `IpLiteral`).
  - `each_authority_source_alone_can_deny` (table): a mismatching SNI; an absolute-form target `https://evil.test/`; a `Host: evil.test`; an h2 `:authority` (`Request::builder().version(HTTP_2).uri("https://evil.test/")`); two `Host` headers that both match; `http://api.test/` (wrong scheme) → `Fronting`. The control row (all match, `Host: API.test:443`) → `Ok`.
  - `methods_and_upgrades`: `TRACE`, `TRACK`, `CONNECT` → `Method`; `Upgrade: h2c` → `Method`; `Upgrade: WebSocket` on HTTP/1.1 → `Ok`.
  - `prepare_strips_every_copy_in_any_case` (with an injection): two `Authorization`, `X-API-KEY`, `x-amz-security-token`, an extra name, `Connection: x-custom` with `X-Custom: 1`, `Keep-Alive`, `TE`, `Host` → none left; `prepare_without_an_injection_keeps_the_agent_headers` (the agent `Authorization` and `X-Api-Key` stay; `Host`, `Keep-Alive` and the `Connection`-named header go; no `accept-encoding` is set); `prepare_injects_by_overwrite` (an agent `Authorization` is replaced by the injected one, exactly one value); `prepare_sets_identity_encoding_and_rebuilds_the_uri` (`/p?q=1` with connect `api.test:8443` → `https://api.test:8443/p?q=1`); `a_websocket_upgrade_keeps_its_two_headers`.
  - `injection_values`: Bearer → `Bearer <s>`; Raw `x-api-key` → `<s>`; Basic `bot` → `Basic Ym90O…`; the value `is_sensitive()`; the `Debug` of `Injection` has no secret.
- [ ] **Step 2: Run, expect FAIL:** `cargo nextest run -p paigasus-egress-core`.
- [ ] **Step 3: Implement.** No new dependency except `percent-encoding` if `Injection` needs it (else Task 3 adds it).
- [ ] **Step 4: Run, expect PASS.** Commit `feat(rs): add the egress header policy and injection (SMA-921)`.

### Task 3: The response masker (`paigasus-egress-core`)

**Files:**
- Create: `rs/crates/libs/paigasus-egress-core/src/mask.rs`
- Modify: `src/lib.rs`, `src/policy.rs` (`Injection` gets its full `mask_forms`), `Cargo.toml` (`bytes`, `http-body`, `percent-encoding`)

**Interfaces:**
- Produces:
  - `pub fn mask_forms(secret: &[u8], basic_user: Option<&str>) -> Vec<Zeroizing<Vec<u8>>>` — the secret; standard base64 (padded); base64url (padded and unpadded); percent encoding of every byte outside RFC 3986 unreserved, upper-case and lower-case hex (only when it differs from the secret); for `Basic`, also `base64(user:secret)`. Duplicates removed.
  - `pub struct Masker` with `pub fn new(forms: &[Zeroizing<Vec<u8>>]) -> Masker`, `pub fn push(&mut self, chunk: &[u8]) -> Bytes` (it returns the bytes that cannot be part of a later match; it keeps at most `longest_form − 1` bytes in a zeroizing carry), `pub fn finish(&mut self) -> Bytes`. Each match becomes the same number of `*` bytes.
  - `pub fn mask_header_value(value: &HeaderValue, forms: &[Zeroizing<Vec<u8>>]) -> HeaderValue`.
  - `pub struct MaskedBody<B> { … }` with `pub fn new(inner: B, forms: Arc<[Zeroizing<Vec<u8>>]>) -> Self`, `impl<B: http_body::Body<Data = Bytes>> http_body::Body for MaskedBody<B>` (trailers pass through masked), and `size_hint` equal to the inner one.

- [ ] **Step 1: Write the failing tests:**
  - `each_form_is_masked_with_the_same_length` (one case per form; output length equals input length; no form left).
  - `a_match_across_chunk_boundaries_is_masked`: split the body at every byte position of a secret occurrence (a loop over 1..len) → masked every time.
  - `overlapping_and_adjacent_occurrences_are_masked`.
  - `bytes_without_a_match_pass_unchanged_and_in_order` (1 MiB of random bytes in 1000-byte chunks equals the input).
  - `the_basic_encoding_is_masked`.
  - `a_header_value_is_masked`.
  - `masked_body_preserves_size_hint_and_trailers` (an `http_body_util::StreamBody` with a trailer frame; dev-dependency `http-body-util`).
- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement.** A naive multi-pattern scan over `carry ‖ chunk` is enough (at most 8 forms of at most 64 KiB × 3).
- [ ] **Step 4: Run, expect PASS.** Commit `feat(rs): add the egress response masker (SMA-921)`.

### Task 4: The egress policy layer and the outcome (`paigasus-egress-core`)

**Files:**
- Create: `rs/crates/libs/paigasus-egress-core/src/layer.rs`, `src/outcome.rs`
- Modify: `src/lib.rs`, `Cargo.toml` (`tower`; `async-trait` is there)

**Interfaces:**
- Consumes: `Authority`, `check_request`, `HeaderPolicy`, `Injection` (Task 2); `MaskedBody`, `mask_header_value` (Task 3).
- Produces:
  - `pub enum Outcome { Injected, Passed, DeniedHost, DeniedIp, DeniedFronting, DeniedMethod, AmbiguousBinding, CredentialUnusable, UpstreamError, RefreshFailed, Limited, Suspended }` with `pub const ALL: [Outcome; 12]` and `pub fn as_str(self) -> &'static str` (snake_case of the table).
  - `#[async_trait] pub trait Injector: Send + Sync { async fn injection(&self) -> Result<Option<Arc<Injection>>, InjectError>; }` with `pub enum InjectError { Unusable, RefreshFailed }` (403 and 502, outcomes `credential_unusable` and `refresh_failed`).
  - `pub struct EgressPolicyLayer { connect: Authority, sni: String, policy: Arc<HeaderPolicy>, injector: Arc<dyn Injector> }` with `new(...)`, and `EgressPolicy<S>` implementing `tower::Service<Request<B>>` for `S: Service<Request<B>, Response = Response<RB>>`, `RB: Body<Data = Bytes> + Default`, with `Response = Response<MaskedBody<RB>>`. Order: `check_request` → denial response (status, empty body, `Outcome` in the response extensions) → `injector.injection()` → `policy.prepare` → inner call → mask the response headers and wrap the body in `MaskedBody` when an injection was made and `content-encoding` is absent or `identity`; else pass the body with an empty form list and put `MaskSkipped` in the extensions. Every response carries an `Outcome` extension (`injected` with an injection, else `passed`). An inner `Err` passes through (the sidecar maps it).

- [ ] **Step 1: Write the failing tests** (`tower::ServiceExt::oneshot` over a `service_fn` that records the request it got):
  - `a_denied_request_never_reaches_the_inner_service` (fronting → 421 and `Outcome::DeniedFronting`; `TRACE` → 405; the inner call count stays 0).
  - `an_unusable_credential_gives_403_and_a_refresh_failure_gives_502`.
  - `the_inner_service_sees_the_injected_header_and_no_agent_credential`.
  - `an_injected_response_is_masked_and_a_compressed_one_is_not` (`content-encoding: gzip` → bytes unchanged, `MaskSkipped` present).
  - `a_passed_request_gets_no_injection_and_no_masking`.
  - `outcome_strings_are_the_metric_labels` (the 12 strings).
- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run, expect PASS.** Commit `feat(rs): add the egress policy tower layer (SMA-921)`.

### Task 5: Sidecar egress config and the Postgres store

**Files:**
- Create: `rs/crates/services/paigasus-egress-proxy/src/store.rs`, `tests/store_pg.rs`, `tests/support/schema.rs` (seed helpers)
- Modify: `src/config.rs`, `src/lib.rs`, `Cargo.toml` (`chrono`, `uuid`, `ipnet`, `async-trait`, `http`; dev `paigasus-agent-host`), `moon.yml` (`dependsOn` `paigasus-agent-host-rs` and its transitive upstreams), `egress-proxy.toml.example` (the new keys), `rs/.config/nextest.toml` (`binary(store_pg)`), `tests/support/mod.rs` (`migrated_postgres()` with `paigasus_agent_host::adapters::persistence::Migrator::up`)

**Interfaces:**
- `Config` gets flat keys (delta 3): `allow_domains: Vec<String>` (`[]`), `allowed_ports: Vec<u16>` (`[443]`), `allow_private_cidrs: Vec<IpNet>` (`[]`), `deny_cidrs: Vec<IpNet>` (`[]`), `strip_headers: Vec<String>` (`[]`), `max_runs: u32` (256, range 1..=4096), `max_connections_per_run: u32` (64, range 1..=1024). `validate` adds: each `allow_domains` entry passes `parse_domain_pattern`; ports non-empty, 1..=65535, no repeat; each `strip_headers` entry is a `HeaderName`; the ranges; `runs_dir` at most 65 bytes (`ConfigError::RunsDirTooLong`). New `ConfigError` variants name the key and the index only. `pub fn limits(&self) -> EgressLimits` with `pub struct EgressLimits { pub allow_domains: Vec<HostPattern>, pub allowed_ports: Vec<u16>, pub allow_private_cidrs: Vec<IpNet>, pub deny_cidrs: Vec<IpNet>, pub strip_headers: Vec<HeaderName>, pub max_runs: usize, pub max_connections_per_run: usize }`.
- `store.rs`:
  - `#[async_trait] pub trait EgressStore: Send + Sync` with `check_run(&self, q: &RunQuery) -> Result<Option<RunContext>, StoreError>`, `load_credentials(&self, org: Uuid, principal: Uuid) -> Result<Vec<CredentialRow>, StoreError>`, `credential_versions(&self, org: Uuid, principal: Uuid) -> Result<Vec<CredentialVersion>, StoreError>`, `mark_state(&self, id: Uuid, seen_generation: i64, to: CredentialState) -> Result<bool, StoreError>`, `count_by_state(&self) -> Result<Vec<(CredentialState, i64)>, StoreError>`.
  - `pub struct RunQuery { pub run_id: Uuid, pub inbox_id: Uuid, pub lease_token: i64, pub holder_prefix: String /* "<HOSTNAME>/" */ }`; `pub struct RunContext { pub org: Uuid, pub principal: Uuid, pub agent: Uuid, pub started_at: DateTime<Utc>, pub egress_domains: Vec<String> }`; `pub struct CredentialRow { pub id: Uuid, pub generation: i64, pub state: CredentialState, pub key_id: String, pub sealed: Zeroizing<Vec<u8>>, pub display_hosts: Vec<String> }`; `pub struct CredentialVersion { pub id: Uuid, pub generation: i64, pub state: CredentialState }`; `pub enum StoreError { Unavailable }` (the database text is logged at `warn` by the adapter, never returned).
  - `PgEgressStore::new(db: DatabaseConnection)`. `check_run` SQL: `SELECT i.org_id, i.principal_id, i.agent_id, r.started_at, a.egress_domains FROM run r JOIN inbox i ON i.id = r.inbox_id JOIN inbox_lease l ON l.inbox_id = r.inbox_id JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id WHERE r.id = $1 AND r.inbox_id = $2 AND r.status = 'running' AND r.lease_token = $3 AND l.token = $3 AND l.expires_at > clock_timestamp() AND starts_with(l.holder, $4)`. `mark_state` SQL: `UPDATE credential SET state = $3, updated_at = now(), updated_by = 'paigasus-egress-proxy' WHERE id = $1 AND generation = $2 AND state = 'active'` (the `state = 'active'` guard is PR 1 local-review deferred item 1; a concurrent disable stays). `to` must be `Unreadable` or `NeedsReauthorization`, else a debug assert and `Ok(false)`.

- [ ] **Step 1: Write the failing tests.**
  - Unit (`config.rs`, `figment::Jail`): `the_egress_keys_load_with_defaults`; `a_public_suffix_wildcard_in_allow_domains_is_refused`; `port_0_and_a_repeated_port_are_refused`; `a_bad_strip_header_is_refused`; `max_runs_and_max_connections_ranges`; `a_runs_dir_too_long_for_a_socket_path_is_refused` (66 bytes refused, 65 accepted).
  - `tests/store_pg.rs` (`migrated_postgres()`; seed `agent`, `inbox`, `thread`, `inbox_lease`, `run` and `credential` rows by SQL in `support/schema.rs`): `a_running_run_with_a_live_lease_passes`; one test per refusal: `a_finished_run_is_refused`, `a_wrong_lease_token_is_refused`, `a_run_token_that_differs_from_the_lease_token_is_refused`, `an_expired_lease_is_refused`, `a_released_lease_is_refused` (the `RELEASE_SQL` shape: `expires_at` in the past), `another_holder_prefix_is_refused` (`podA/1/0` with prefix `podB/`, and `podA2/1/0` with prefix `podA/`); `the_context_comes_from_inbox_and_agent` (org, principal, agent and `egress_domains` from the rows); `load_credentials_returns_every_state`; `mark_state_needs_the_seen_generation_and_active` (a stale generation → false; a `disabled` row → false and stays `disabled`); `count_by_state_groups_the_rows`.
- [ ] **Step 2: Run, expect FAIL:** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-egress-proxy`.
- [ ] **Step 3: Implement.** `Config::validate` keeps the PR 1 checks first.
- [ ] **Step 4: Run, expect PASS.** Also `cargo tree -i ring`, `cargo deny check`, `cargo machete rs`, `/bin/bash ci/affected-graph/run.sh`. Commit `feat(rs): add the egress-proxy egress config and run store (SMA-921)`.

### Task 6: The run CA and the leaf cache

**Files:**
- Create: `rs/crates/services/paigasus-egress-proxy/src/ca.rs`
- Modify: `src/lib.rs`, `Cargo.toml` (`rcgen`, `rustls`, `paigasus-tls`), `moon.yml` (`paigasus-tls-rs` in `dependsOn` and upstreams)

**Interfaces:**
- Produces:
  - `pub struct RunCa` (fields: the CA PEM, the rcgen 0.14 issuer of the CA key, `not_after`, `Mutex<LeafCache>`) with `pub fn new(permitted: &[HostPattern], not_after: DateTime<Utc>) -> Result<RunCa, CaError>`, `pub fn ca_pem(&self) -> &str`, `pub fn leaf(&self, host: &str) -> Result<Arc<rustls::sign::CertifiedKey>, CaError>`. Subtrees: an exact pattern gives its host; `*.b` gives `b`; deduplicated; empty → `invalid`. Excluded: `IpAddress(0.0.0.0/0)` and `IpAddress(::/0)`. `pathLenConstraint 0`; key usage `keyCertSign`, `cRLSign`. A leaf: ECDSA P-256, SAN = the host, `not_after` = the CA's, EKU `serverAuth`, signed key built with `paigasus_tls::provider().key_provider`.
  - `LeafCache` (private): at most `MAX_LEAVES_PER_RUN = 256`; a cached host returns the cached key; a new host at the cap → `CaError::LeafCapReached`.
  - `pub enum CaError { LeafCapReached, Build }`. Key material: the CA key PKCS#8 DER is kept only in a `Zeroizing<Vec<u8>>`. If the locked rcgen `KeyPair` does not zeroize on drop, record that as a residual in the module doc (do not patch rcgen).

- [ ] **Step 1: Write the failing tests** (verification with `rustls::client::WebPkiServerVerifier` built from `paigasus_tls::provider()` and the CA as the only root):
  - `a_leaf_for_a_bound_host_verifies` (exact and `a.x.com` under `*.x.com`).
  - `a_leaf_outside_the_subtrees_fails_name_constraints`: a test-only `#[cfg(test)] fn leaf_unchecked(&self, host)` mints `evil.test` → the verifier refuses it.
  - `a_run_with_no_hosts_permits_only_invalid` (`invalid` verifies; `a.test` fails).
  - `the_ca_has_path_len_0`: a second-level CA signed by the run CA, then its leaf → the verifier refuses.
  - `the_leaf_cache_returns_the_same_key_and_stops_at_256` (256 distinct hosts ok, the 257th → `LeafCapReached`, a cached one still ok).
  - `the_ca_and_leaf_expire_at_not_after`.
- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement.** Use the API that Task 0 Step 3 confirmed.
- [ ] **Step 4: Run, expect PASS,** then `cargo tree -i ring`, `cargo deny check`, `cargo machete rs`, A6. Commit `feat(rs): add the run CA with name constraints (SMA-921)`.

### Task 7: `RegisterRun`, `UnregisterRun` and the run bindings

**Files:**
- Create: `rs/crates/services/paigasus-egress-proxy/src/registry.rs`, `src/bindings.rs`, `src/metrics.rs`, `tests/registration_pg.rs`, `tests/support/control_client.rs`
- Modify: `rs/crates/libs/paigasus-egress-core/src/control.rs` (new messages), `src/lib.rs` (re-exports); `rs/crates/services/paigasus-egress-proxy/src/control.rs` (dispatch, `serve_control` takes `Arc<RunRegistry>`), `src/main.rs` (build the registry; `holder_prefix = format!("{hostname}/")`), `src/lib.rs`, `Cargo.toml` (`metrics`, `tokio-util` `rt`); `rs/crates/libs/paigasus-observability/src/names.rs` (the egress constants in `ALL`, and a `the_agent_host_egress_families_are_registered` test); `rs/crates/services/paigasus-agent-host/src/adapters/egress/sidecar_sealer.rs` (the new reply shape); `rs/.config/nextest.toml` (`binary(registration_pg)`); `ci/error-registry/check.py` (only if the gate reds: an `excluded` row with a reason, like the PR 1 rows)

**Interfaces:**
- `paigasus_egress_core::control` (spec B4, extended; the Seal JSON stays byte-identical):
  - `ControlRequest` gains `RegisterRun { id: String, run_id: Uuid, inbox_id: Uuid, lease_token: i64, deadline: DateTime<Utc> }` (`"op":"register_run"`) and `UnregisterRun { id: String, run_id: Uuid }` (`"op":"unregister_run"`).
  - `ControlResult::Ok(ControlOk)` with `#[serde(rename_all = "snake_case")] pub enum ControlOk { Sealed(SealedReply), Registered(RegisteredReply), Unregistered {} }`, so a seal answer stays `{"id":"r1","ok":{"sealed":{…}}}`. `pub struct RegisteredReply { pub socket_path: String, pub ca_pem: String }`.
  - `ControlErrorCode` gains `Capacity`, `Refused` (the predicate failed: one code for every failed part, so the answer is no oracle), `StoreUnavailable`.
  - The agent host maps `Ok(ControlOk::Sealed(s))` as before and any other `Ok` to `SealerError::Unavailable`; the three new codes map to `Refused("capacity" | "refused" | "store_unavailable")`.
- `bindings.rs`:
  - `pub struct BoundCredential { pub id: Uuid, pub generation: i64, pub kind: CredentialKind, pub binding: Binding /* allow_private_cidrs already intersected */, pub secret: CredentialSecret, pub injection: Option<Arc<Injection>> /* None for OAuth */ }`.
  - `pub enum Skip { UnknownKey, AuthFailed, InvalidBinding }` (`as_str`: `unknown_key`, `auth_failed`, `invalid_binding`).
  - `pub fn bind_credentials(ctx: &RunContext, rows: Vec<CredentialRow>, ring: &KeyRing, limits: &EgressLimits) -> BindResult` with `pub struct BindResult { pub usable: Vec<Arc<BoundCredential>>, pub blocked: Vec<HostPattern>, pub skipped: Vec<(Uuid, i64, Skip)> }`. Rules: open each row's seal with `CredentialAad { id, org: ctx.org, principal: ctx.principal, generation }` in every state; `UnknownKey` or `Malformed` or a plaintext that `from_plaintext` refuses → `UnknownKey` (no write: a newer seal version during a rolling upgrade must not become `unreadable`); `AuthFailed` → `AuthFailed` (the caller writes `unreadable`, only for an `active` row); a sealed host that fails `parse_host_pattern(host, port, {allow_wildcard: sealed flag, allowed_ports: limits.allowed_ports})` → `InvalidBinding`; `blocked` = the display hosts of every row plus the sealed hosts of every opened row; `usable` = opened, valid, `state = active`.
  - `pub struct RunBindings { pub usable: Vec<Arc<BoundCredential>>, pub blocked: Vec<HostPattern>, pub egress: Vec<HostPattern> }` with `pub fn route(&self, host: &str, port: u16) -> Route` and `pub enum Route { Inject(Arc<BoundCredential>), Ambiguous, Unusable, Pass, Deny }`: two usable matches → `Ambiguous`; one → `Inject`; a `blocked` match with no usable match → `Unusable`; else an `egress` match (port 443) → `Pass`; else `Deny`.
  - `pub fn egress_intersection(agent: &[String], limit: &[HostPattern]) -> Vec<HostPattern>` (`parse_domain_pattern`, then `covered_by`; a bad entry is dropped).
- `registry.rs`: `pub struct RunRegistry` with `pub fn new(deps: RegistryDeps) -> Arc<RunRegistry>`, `pub async fn register(&self, req: RegisterRunArgs) -> Result<RegisteredReply, ControlErrorCode>`, `pub async fn unregister(&self, run_id: Uuid)`, `pub fn get(&self, run_id: Uuid) -> Option<Arc<RunEntry>>`, `pub fn len(&self) -> usize`. `pub struct RegisterRunArgs { pub run_id: Uuid, pub inbox_id: Uuid, pub lease_token: i64, pub deadline: DateTime<Utc> }`. `pub struct RegistryDeps { pub store: Arc<dyn EgressStore>, pub ring: Arc<KeyRing>, pub limits: Arc<EgressLimits>, pub runs_dir: PathBuf, pub worker_uid: u32, pub holder_prefix: String }` (Task 8 adds the generation hooks, Task 10 adds `proxy: Arc<ProxyDeps>`). `pub struct RunEntry { pub run_id: Uuid, pub ctx: RunContext, pub ca: RunCa, pub socket_path: PathBuf, pub bindings: RwLock<Arc<RunBindings>>, pub cancel: CancellationToken, listener: Mutex<Option<UnixListener>> }`. Register order: `max_runs` check (an existing `run_id` does not count) → `check_run` (`None` → `Refused`; `Err` → `StoreUnavailable`) → idempotent return of the existing entry → deadline clamp (`min(deadline, started_at + 3600 s)`; already past → `BadRequest`) → `load_credentials` → `bind_credentials` → `mark_state(Unreadable)` for each `AuthFailed` row that is `active` → CA → bind `<runs_dir>/<run_id>.sock` (mode 0660, remove a stale file first) → insert. Unregister: cancel, drop the listener, remove the socket file, remove the entry. Both log one line with the run id only.
- `metrics.rs`: the names from `names.rs` — `AGENT_HOST_EGRESS_REQUESTS_TOTAL` (`outcome`), `AGENT_HOST_EGRESS_CREDENTIALS_SKIPPED_TOTAL` (`reason`), `AGENT_HOST_EGRESS_REFRESHES_TOTAL` (`outcome`), `AGENT_HOST_EGRESS_RUNS_REGISTERED` (gauge), `AGENT_HOST_EGRESS_REGISTRATION_FAILURES_TOTAL` (`reason`: `refused`, `capacity`, `store_unavailable`, `bad_request`, `internal`), `AGENT_HOST_EGRESS_CREDENTIALS` (gauge, `state`), `AGENT_HOST_EGRESS_LOG_LINES_DROPPED_TOTAL` (delta 2). `pub fn prime_all()` sets every counter series to 0 at start (memory: a new counter is invisible to `increase()` until primed). Called from `main.rs`.

- [ ] **Step 1: Write the failing tests.**
  - `paigasus-egress-core` `control.rs`: extend `control_messages_have_the_documented_json_shape` with `{"op":"register_run","id":"r2","run_id":"…","inbox_id":"…","lease_token":7,"deadline":"2026-12-12T10:00:00Z"}`, `{"id":"r2","ok":{"registered":{"socket_path":"/r/x.sock","ca_pem":"…"}}}`, `{"id":"r3","ok":{"unregistered":{}}}`, and the three new error codes; the existing seal JSON assertions stay unchanged.
  - `bindings.rs` unit (rows sealed with a test `KeyRing` in the test): `route_cases` (inject, ambiguous, unusable beats egress, pass, deny, egress only on 443); `a_forged_binding_with_a_public_suffix_wildcard_is_skipped`; `a_sealed_port_outside_allowed_ports_is_skipped`; `an_unknown_key_and_a_newer_seal_version_skip_without_a_write`; `an_auth_failure_is_reported_for_unreadable`; `the_display_hosts_of_a_skipped_credential_still_block`; `private_cidrs_are_intersected_with_the_operator_limit`; `egress_intersection_keeps_only_covered_entries`.
  - `tests/registration_pg.rs` (real control socket in a temp dir; `worker_uid` = own uid; the `support/control_client.rs` helper sends frames): `register_returns_a_socket_and_a_ca_and_is_idempotent` (same path and PEM twice); `register_is_refused_for_a_bad_predicate` (one case each: not running, wrong lease token, expired lease, other holder prefix → `refused`, and no socket file); `the_max_runs_cap_gives_capacity` (cap 1); `a_past_deadline_is_bad_request`; `the_deadline_is_clamped_to_one_hour_after_start` (the CA `not_after` ≤ `started_at + 3600 s + 5 min`); `an_unknown_key_id_skips_the_credential_with_no_state_write`; `a_moved_sealed_blob_does_not_open` (copy the blob of credential A into row B → B skipped `auth_failed` and `unreadable`); `an_old_blob_with_a_newer_generation_column_does_not_open` (set `generation = generation + 1` by SQL → `unreadable`); `a_disabled_row_is_not_marked_unreadable`; `a_tampered_hosts_column_does_not_change_the_binding` (`UPDATE credential SET hosts = '{evil.test:443}'` → the run CA does not permit `evil.test`, and `route("evil.test", 443)` is `Unusable` (blocked by the display host) — never `Inject`); `unregister_removes_the_socket_and_is_idempotent`; `the_skip_and_failure_counters_move` (a `metrics_util::debugging::DebuggingRecorder`, dev-dependency `metrics-util = { version = "0.21", default-features = false, features = ["debugging"] }` as in `paigasus-redis`; assert the parsed value, not a `# TYPE` line).
  - agent host `sidecar_sealer.rs`: `a_registered_reply_to_a_seal_is_unavailable` and the three new codes in the code table test.
- [ ] **Step 2: Run, expect FAIL:** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-egress-core -p paigasus-egress-proxy`, and `cargo nextest run -p paigasus-agent-host --features test-model -E 'test(sealer)'`.
- [ ] **Step 3: Implement.** The run socket listener is stored in `RunEntry` and served in Task 10; until then `register` binds it and nothing accepts (a test asserts the file exists).
- [ ] **Step 4: Run, expect PASS,** plus `moon run repo:error-code-single-site` and `cargo nextest run -p paigasus-observability`. Commit `feat(rs): register runs with a CA and bindings in the egress proxy (SMA-921)`.

### Task 8: The 30-second re-check and the outage rule

**Files:**
- Create: `rs/crates/services/paigasus-egress-proxy/src/recheck.rs`, `tests/recheck_pg.rs`
- Modify: `src/registry.rs` (`recheck_all`, `suspended` flag), `src/main.rs` (spawn the loop), `rs/.config/nextest.toml` (`binary(recheck_pg)`)

**Interfaces:**
- Consumes: `EgressStore::{check_run, credential_versions, load_credentials}`, `bind_credentials` (Tasks 5, 7).
- Produces: `pub const RECHECK_INTERVAL: Duration = Duration::from_secs(30)`; `pub async fn recheck_loop(registry: Arc<RunRegistry>, interval: Duration, cancel: CancellationToken)`; `impl RunRegistry { pub async fn recheck_all(&self) -> RecheckReport; pub fn is_suspended(&self) -> bool; }` with `pub struct RecheckReport { pub removed: usize, pub reloaded: usize, pub store_failed: bool }`. Rules: for each run, `check_run` again; `None` → unregister. Then `credential_versions`; when any `(id, generation, state)` of the run's principal differs from the last seen set, run `load_credentials` and `bind_credentials` again and swap the bindings, keeping `egress` as it is. A new usable credential that the CA does not permit stays out of `usable` (spec §7.3: it applies from the next run). A `StoreError` counts one failed check; two failed checks in a row set `suspended` (every new `CONNECT` and every inner request gets 503, outcome `suspended`); the first good check clears it. The reload also calls a hook `on_generation_change(credential_id)` that Task 11 uses to drop a cached token (a `Vec<Box<dyn Fn(Uuid) + Send + Sync>>` in `RegistryDeps`, empty until Task 11).

- [ ] **Step 1: Write the failing tests.**
  - Unit (`registry.rs`, a scripted fake `EgressStore`): `one_failed_check_keeps_the_bindings`; `two_failed_checks_suspend_every_run`; `a_good_check_lifts_the_suspension`; `a_run_whose_predicate_fails_is_removed`.
  - `tests/recheck_pg.rs`: `a_disabled_credential_stops_within_one_check` (disable by SQL, `recheck_all`, `route` → `Unusable`); `a_deleted_credential_stops_within_one_check`; `a_replaced_binding_with_other_hosts_moves_the_route` (re-seal with another host and `generation + 1` → the old host is `Unusable` or `Deny`, the new host is not `Inject` because the CA does not permit it); `a_credential_created_during_the_run_applies_from_the_next_run`; `a_finished_run_is_removed_and_its_socket_deleted`.
- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run, expect PASS.** Commit `feat(rs): re-check registered egress runs every 30 seconds (SMA-921)`.

### Task 9: The checked upstream connector

**Files:**
- Create: `rs/crates/services/paigasus-egress-proxy/src/net.rs`, `src/upstream.rs`, `tests/support/https_server.rs` (the HTTPS test server: rcgen CA + leaf, hyper h1/h2, routes `/whoami`, `/echo`, `/redirect`, `/token`; it records the requests it got)
- Modify: `src/lib.rs`, `Cargo.toml` (`hyper`, `hyper-util`, `http-body-util`, `tokio-rustls`, `rustls-platform-verifier`)

**Interfaces:**
- `net.rs`: `#[async_trait] pub trait Resolver: Send + Sync { async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>>; }` with `SystemResolver` (`tokio::net::lookup_host((format!("{host}."), port))`, the absolute name); `pub trait AddressPolicy: Send + Sync { fn check(&self, ip: IpAddr, private_allow: &[IpNet]) -> Result<(), AddressDenial>; }` with `IanaAddressPolicy { deny: Vec<IpNet> }` (calls `check_address`). Tests inject both (spec §8.3: no config switch).
- `upstream.rs`:
  - `pub fn client_tls(extra_ca_pem: Option<&str>, alpn: &[&[u8]]) -> Result<Arc<rustls::ClientConfig>, UpstreamError>` — `ClientConfig::builder_with_provider(paigasus_tls::provider())`, the platform verifier with the extra roots (ADD semantics), no client auth.
  - `#[derive(Clone)] pub struct CheckedConnector { resolver, policy, private_allow: Arc<[IpNet]>, tls: Arc<ClientConfig> }` implementing `tower::Service<Uri>` for the hyper-util legacy client: resolve → `check` each address → connect only to a passing address (in order, 10 s connect timeout each) → TLS with SNI = the URI host (10 s handshake timeout) → `Connected::new().negotiated_h2()` when ALPN gave `h2`. `pub enum ConnectError { AddressDenied, Resolve, Connect, Tls, Timeout }` (reachable from the hyper-util error through `source()` downcast).
  - `pub struct UpstreamPool` with `pub fn client(&self, key: PoolKey, make: impl FnOnce() -> CheckedConnector) -> UpstreamClient`; `pub enum PoolKey { Credential(Uuid), Egress }` (one pool per run, so the key is (run, credential) or (run, egress), and the hyper-util client keys by authority inside: spec §8.4 item 4). `UpstreamClient` = `hyper_util::client::legacy::Client<CheckedConnector, BoxBody>` built with no proxy and no redirect following (hyper-util follows none).
  - `pub async fn websocket_handshake(connector: &CheckedConnector, req: Request<BoxBody>) -> Result<(Response<Incoming>, Upgraded), UpstreamError>` — one `hyper::client::conn::http1` connection with ALPN `http/1.1` only, not pooled.

- [ ] **Step 1: Write the failing tests** (no Docker; the HTTPS test server on 127.0.0.1; a test resolver maps `api.test` to it; a test policy allows loopback):
  - `the_extra_ca_is_trusted_and_the_name_is_verified` (`api.test` ok; the server cert for another name → `Tls`).
  - `without_the_extra_ca_the_test_server_is_refused`.
  - `a_denied_address_is_never_connected` (the real `IanaAddressPolicy` with the loopback address → `AddressDenied`, and the server saw no TCP accept).
  - `only_a_passing_address_is_used` (resolver gives `[10.0.0.1, 127.0.0.1]`, policy allows only 127.0.0.1 → connects to 127.0.0.1).
  - `the_system_resolver_asks_for_the_absolute_name` (a unit test of the name it builds).
  - `a_redirect_is_returned_not_followed` (`/redirect` → 302 to the caller, one request on the server).
  - `h2_is_used_when_alpn_offers_it`.
- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run, expect PASS,** then `cargo tree -i ring`, `cargo deny check`, `cargo machete rs`. Commit `feat(rs): add the checked upstream connector of the egress proxy (SMA-921)`.

### Task 10: The run proxy — `CONNECT`, interception and forwarding

**Files:**
- Create: `rs/crates/services/paigasus-egress-proxy/src/proxy.rs` (accept loop and `CONNECT`), `src/tunnel.rs` (TLS termination and the inner server), `src/forward.rs` (the inner service), `src/audit.rs` (log lines and the denied-line limiter), `tests/proxy_pg.rs`, `tests/support/sandbox_client.rs`
- Modify: `src/registry.rs` (spawn `serve_run` on register; deps gain `resolver`, `addresses`), `src/main.rs` (`SystemResolver`, `IanaAddressPolicy`), `rs/.config/nextest.toml` (`binary(proxy_pg)`), `Cargo.toml` (dev `h2`)

**Interfaces:**
- Consumes: `RunEntry`, `RunBindings::route`, `Route` (Task 7); `RunCa::leaf` (Task 6); `EgressPolicyLayer`, `Injector`, `Outcome` (Task 4); `UpstreamPool`, `CheckedConnector`, `websocket_handshake` (Task 9).
- Produces:
  - `pub struct ProxyDeps { pub resolver: Arc<dyn Resolver>, pub addresses: Arc<dyn AddressPolicy>, pub limits: Arc<EgressLimits>, pub worker_uid: u32, pub policy: Arc<HeaderPolicy> }` (Task 11 adds `pub refresh: Arc<RefreshService>`). `RegistryDeps` gains `pub proxy: Arc<ProxyDeps>`, and `register` spawns `serve_run` for the new entry.
  - `pub async fn serve_run(entry: Arc<RunEntry>, deps: Arc<ProxyDeps>)` — a `Semaphore` of `max_connections_per_run` permits, acquired **before** `accept` (at the cap it does not accept); peer uid must equal `worker_uid` (else drop, one `warn`); each connection served by `hyper::server::conn::http1::Builder` (`header_read_timeout` 30 s) `.serve_connection(io, svc).with_upgrades()`. Ends on `entry.cancel`.
  - Outer service: not `CONNECT` → 405 `denied_method`; `Authority::parse_connect` error → 400 `denied_host`; suspended → 503 `suspended`; `route`: `Deny` → 403 `denied_host` (no resolve), `Ambiguous` → 403 `ambiguous_binding`, `Unusable` → 403 `credential_unusable`, `Pass`/`Inject` → `RunCa::leaf` (`LeafCapReached` → 503 `limited`) → 200 → `hyper::upgrade::on` → `tunnel::serve`.
  - `tunnel::serve(upgraded, connect: Authority, route, leaf, deps)` — `LazyConfigAcceptor` (10 s): no SNI or an SNI that is not `connect.host()` after normalization → close, `denied_fronting`; ALPN `h2` and `http/1.1`; h2 by `hyper::server::conn::http2::Builder` with `max_concurrent_streams(100)`, `max_header_list_size(65_536)`, `max_pending_accept_reset_streams(Some(20))`, `max_local_error_reset_streams(Some(1024))`, `enable_connect_protocol()` (so an extended `CONNECT` reaches the layer and gets 405); h1 with `with_upgrades()`. The service is `EgressPolicyLayer` over `forward::Forward`.
  - `forward::Forward` — maps the policy-prepared request to the run's `UpstreamClient` (pool key by route); a websocket upgrade goes through `websocket_handshake` and the two upgraded streams are copied both ways (frames not masked, spec §8.6); `ConnectError::AddressDenied` → 403 `denied_ip`; any other upstream error → 502 `upstream_error`. A `StaticInjector(Option<Arc<Injection>>)` implements `Injector` for static kinds and egress domains (`None`). Task 11 adds the OAuth injector.
  - `audit.rs`: `pub fn log_connect(run: Uuid, credential: Option<Uuid>, host: &str, outcome: Outcome)` and `pub fn log_request(run, credential, host, method: &Method, path: &str /* no query */, status: u16, outcome: Outcome, mask_skipped: bool)`; host cut to 253 chars; a denied outcome goes through a per-run limiter of 10 lines per second (the rest increment `AGENT_HOST_EGRESS_LOG_LINES_DROPPED_TOTAL`). Every request and every refused `CONNECT` increments `agent_host_egress_requests_total{outcome}` once.

- [ ] **Step 1: Write the failing tests** (`tests/proxy_pg.rs`; Postgres for registration, the Task 9 HTTPS server as `api.test`, `echo.test`, `pass.test`; the injected resolver and a loopback-allowing policy; `support/sandbox_client.rs` connects to the run socket, sends `CONNECT`, does TLS with the run CA as the only root, and speaks h1 or h2):
  - `injection_works_over_http1_and_http2` (`/whoami` answers 200 only with the credential; StaticHeader Bearer, Raw and Basic rows).
  - `the_agent_authorization_is_replaced` (the server sees exactly one `Authorization`, the injected one).
  - `each_authority_mismatch_gets_421`: `Host` mismatch, absolute-form target, h2 `:authority` mismatch, two `Host` headers; and `a_wrong_sni_closes_the_tunnel` (SNI `evil.test` after `CONNECT api.test:443`) and `no_sni_closes_the_tunnel`.
  - `trace_gets_405` and `an_h2_extended_connect_gets_405` (the `h2` crate client with `:protocol`).
  - `a_host_with_no_binding_gets_403_and_no_dns_query` (the resolver call count stays 0).
  - `an_ip_literal_connect_gets_400`.
  - `an_egress_domain_passes_without_injection` (the server sees the agent's own `Authorization` unchanged and no injected value; outcome `passed`) and `a_fronting_attempt_on_an_egress_domain_gets_421`.
  - `a_websocket_handshake_gets_the_credential` (an h1 `Upgrade: websocket` to `/ws`; the server sees the injected header; one frame goes each way).
  - `a_disabled_credential_host_that_is_also_an_egress_domain_is_refused`.
  - `a_302_to_another_host_is_returned_and_the_next_connect_has_no_credential`.
  - `an_echo_endpoint_gets_the_value_masked_with_the_same_length` (all five forms; `Content-Length` unchanged).
  - `a_compressed_response_passes_unmasked_and_is_logged`.
  - `a_connect_host_in_upper_case_with_a_trailing_dot_matches_its_binding`.
  - `the_leaf_cap_gives_503_limited` (a wildcard credential; 257 distinct hosts; the cap set low through a test constructor if 257 handshakes are slow).
  - `the_connection_cap_stops_accepting` (cap 2: a third `connect` gets no `CONNECT` answer until one closes).
  - `the_h2_server_advertises_its_limits` (`h2` client: `max_concurrent_send_streams() == 100`; a 70 KiB header list fails).
  - `a_run_socket_peer_with_another_uid_is_dropped` (`worker_uid = own + 1`).
  - `an_address_check_failure_gets_403_denied_ip` and `a_tampered_private_cidr_outside_the_operator_limit_has_no_effect` (the real `IanaAddressPolicy`; a credential sealed with `10.0.0.0/8`, the operator limit `192.168.0.0/16`, the resolver maps the host to `10.1.2.3` → 403 `denied_ip`, no connect).
  - `suspended_runs_answer_503`.
  - `log_lines_hold_no_secret_and_no_query` (`paigasus_logging::test_support` capture at TRACE; a request with `?token=<secret>` and the secret in a header; the capture holds neither, nor their base64).
- [ ] **Step 2: Run, expect FAIL:** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-egress-proxy -E 'binary(proxy_pg)'`.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run, expect PASS,** then `moon run repo:error-code-single-site`. Commit `feat(rs): intercept and forward egress requests per run (SMA-921)`.

### Task 11: OAuth refresh

**Files:**
- Create: `rs/crates/services/paigasus-egress-proxy/src/oauth/{mod.rs,token_client.rs,refresh.rs}`, `tests/oauth_pg.rs`
- Modify: `src/forward.rs` (the OAuth injector and the 401 hook), `src/registry.rs` (bind OAuth credentials; the `on_generation_change` hook drops the cached token), `src/main.rs`, `src/lib.rs`, `Cargo.toml` (`form_urlencoded`), `rs/.config/nextest.toml` (`binary(oauth_pg)`)

**Interfaces:**
- `token_client.rs`: `pub struct TokenClient { client: UpstreamClient, token_url: Uri }` built per credential from the opened seal: `https` only (else `TokenError::Invalid`), a `CheckedConnector` with the credential's intersected `allow_private_cidrs` and `upstream_ca_pem`. `pub async fn request(&self, kind: &CredentialKind, secret: &CredentialSecret) -> Result<TokenResponse, TokenError>` under a 10 s total timeout. Form: `grant_type=refresh_token&refresh_token=…` or `grant_type=client_credentials`, plus `scope` (space-joined, when not empty) and `audience` (client credentials, when set). Client auth: `client_secret_basic` → `Authorization: Basic base64(urlenc(client_id):urlenc(secret))`; `client_secret_post` → `client_id` and `client_secret` in the form; an `OAuthRefresh` with no `client_secret` → `client_id` in the form and no auth header. The client secret is `secret.client_secret` for `OAuthRefresh` and `secret.value` for `OAuthClientCredentials` (PR 1 ruling). The answer body is read up to 64 KiB. `pub struct TokenResponse { pub access_token: Zeroizing<Vec<u8>>, pub lifetime: Duration, pub refresh_token: Option<Zeroizing<Vec<u8>>> }` (redacted `Debug`); `token_type` must be absent or `bearer` in any case; the access token must be 16 bytes or more and a valid header value; no `expires_in` → 300 s; `expires_in` is capped at 24 h. `pub enum TokenError { InvalidGrant, Status, Invalid, Unreachable, AddressDenied, Timeout, UnsupportedTokenType }` with `pub fn code(&self) -> &'static str` (the fixed `last_error` strings: `invalid_grant`, `token_endpoint_status`, `token_response_invalid`, `token_endpoint_unreachable`, `address_denied`, `timeout`, `unsupported_token_type`).
- `refresh.rs`: `pub struct RefreshService` with `pub fn new(db: DatabaseConnection, ring: Arc<KeyRing>, resolver: Arc<dyn Resolver>, addresses: Arc<dyn AddressPolicy>) -> Arc<Self>` (so `ProxyDeps` can hold it with no cycle), `pub async fn access_token(&self, cred: &BoundCredential) -> Result<Arc<Injection>, RefreshError>`, `pub fn on_unauthorized(self: &Arc<Self>, cred: Arc<BoundCredential>, used: TokenStamp, invalid_token: bool)`, `pub fn forget(&self, credential_id: Uuid)`. `pub struct TokenStamp { pub refreshed_at: DateTime<Utc> }`; `pub enum RefreshError { Unusable, Failed }` (403 and 502). State per credential: `tokio::sync::Mutex<TokenState { cached: Option<(Arc<Injection>, DateTime<Utc> /* expires */, TokenStamp)>, backoff_until: Option<Instant> }>` in a map (single flight: the lock holder refreshes, the others wait for it). One `TokenClient` per credential, cached by `(id, generation)`.
- Refresh algorithm (spec §8.7; the exact statement order matters):
  1. A cached token with ≥ 60 s left → use it. In back-off → `Failed`.
  2. `BEGIN`; `SET LOCAL idle_in_transaction_session_timeout = '15s'`; `SELECT org_id, principal_id, generation, state, sealed FROM credential WHERE id = $1 FOR UPDATE`; no row or `state <> 'active'` → `Unusable`.
  3. `SELECT generation, sealed, expires_at, refreshed_at, expires_at > clock_timestamp() + interval '60 seconds' AS fresh FROM credential_token WHERE credential_id = $1` (a new statement after the lock, `rs/CLAUDE.md`). Row with the credential's generation, `fresh`, and (when `force`) `refreshed_at` other than the stamp that got the 401 → open it with `AccessTokenAad { credential_id, generation, expires_at_unix_micros }` → commit → use it (refresh outcome `reused`).
  4. Else open `credential.sealed` with `CredentialAad` (the row's org, principal, generation); its `kind` and `binding` must equal the run's `BoundCredential` (else rollback, `Unusable`, and a recheck of that run). Call the token endpoint with the opened secret only.
  5. `final = G + 1` when the answer has a refresh token (only for `OAuthRefresh`), else `G`. `expires_at` = now + lifetime, truncated to whole microseconds. When rotated: `seal` a `SealedCredential` with the new refresh token and the opened kind and binding under `CredentialAad { …, generation: final }`, and `UPDATE credential SET sealed, key_id, generation = $final, updated_at = now(), updated_by = 'paigasus-egress-proxy' WHERE id = $1 AND generation = $G`. Seal the access token under `AccessTokenAad { id, final, expires_at }`, and upsert `credential_token` (generation `final`, `refreshed_at = now()`, `last_error = NULL`). Commit. Outcome `ok`.
  6. `InvalidGrant` → rollback; `mark_state(NeedsReauthorization)` with the seen generation; outcome `invalid_grant`; `Unusable`. Any other `TokenError` → rollback; `UPDATE credential_token SET last_error = $code WHERE credential_id = $1` (no row: nothing written, delta 5); 30 s back-off; outcome `error`; `Failed`.
  7. A failed commit after a rotation (spec R5) → `mark_state(NeedsReauthorization)` best effort, outcome `commit_failed`, `Failed`; without a rotation → back-off, outcome `error`.
- 401 rule (in `forward.rs`): after an upstream 401 on a request that used a cached token, call `on_unauthorized` only when the token is older than 60 s or `WWW-Authenticate` holds `error="invalid_token"`, and only outside the back-off. It runs in the background with `force = true`. The request is not replayed.

- [ ] **Step 1: Write the failing tests** (`tests/oauth_pg.rs`; the `/token` route of the test server counts calls and can rotate, answer `invalid_grant`, answer slowly, or answer `expires_in: 30`):
  - `refresh_with_rotation_makes_one_call_for_ten_requests_on_two_sidecars` (two `RefreshService` instances on one database; 5 concurrent requests each; exactly 1 token call; both inject the same access token; the credential `generation` is G + 1 and its seal opens with the new refresh token).
  - `after_a_rotation_a_second_sidecar_uses_the_stored_token` (sidecar B with an empty cache → 0 new token calls).
  - `client_credentials_never_change_the_generation`.
  - `invalid_grant_sets_needs_reauthorization` (and a `disabled` row stays `disabled`).
  - `an_error_sets_last_error_and_a_30_second_back_off` (a second request inside the back-off makes no call and gets 502 `refresh_failed`; the `last_error` text is a fixed code and holds no body text).
  - `replace_credential_secret_removes_the_cached_token` (a new seal with `generation + 1` and the token row deleted by SQL → after `recheck_all` the next request calls the token endpoint).
  - `a_stored_access_token_opens_after_the_database_round_trip`.
  - `a_token_with_a_short_lifetime_serves_the_waiting_requests`.
  - `a_401_with_a_young_token_does_not_refresh` and `a_401_with_invalid_token_refreshes_once_without_replay`.
  - `the_token_call_times_out_after_10_seconds` (a slow `/token`; result `Failed` in under 12 s).
  - `the_token_endpoint_address_is_checked` (the real policy; the token host resolves to `10.0.0.1` with no private range → `address_denied`, no connect).
  - `a_long_token_call_holds_the_row_lock_for_less_than_the_idle_timeout` (a second transaction's `FOR UPDATE NOWAIT` fails during the call and succeeds after it).
  - `client_authentication_forms` (unit, `token_client.rs`: basic encodes `client_id:secret` url-encoded; post puts both in the form; a public client sends `client_id` only; the client-credentials secret comes from `value`).
- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run, expect PASS.** Commit `feat(rs): refresh OAuth credentials in the egress proxy (SMA-921)`.

### Task 12: The credentials gauge, alert rules and their runbook entries

**Files:**
- Create: `rs/crates/services/paigasus-egress-proxy/src/sampler.rs`
- Modify: `src/main.rs` (spawn the sampler, every 60 s), `ops/observability/prometheus/rules/agent-host.rules.yml`, `ops/observability/prometheus/rules/tests/agent-host.test.yml`, `charts/paigasus/files/agent-host.rules.yml` (byte copy), `charts/paigasus/tests/golden/agent-host.yaml` (re-baseline with `charts/paigasus/tests/render.sh --update`), `docs/ops/RUNBOOK-agent-host.md` (a `### 2.9 Egress proxy` metric catalog and one `###` entry per new alert under section 4)

**Interfaces:**
- `pub async fn sample_credentials(store: Arc<dyn EgressStore>, interval: Duration, cancel: CancellationToken)` — sets `agent_host_egress_credentials{state}` for all four states (0 when absent) after each good `count_by_state`; a failed read keeps the last values.
- Alerts (names fixed here; each with `runbook_url: "docs/ops/RUNBOOK-agent-host.md#<lower-case name>"`):
  - `AgentHostEgressRegistrationFailures`: `sum by (job) (increase(agent_host_egress_registration_failures_total[15m])) > 0`, `for: 0m`, warning.
  - `AgentHostEgressRefreshFailures`: `sum by (job) (increase(agent_host_egress_refreshes_total{outcome=~"invalid_grant|error|commit_failed"}[15m])) > 0`, `for: 0m`, warning.
  - `AgentHostEgressCredentialsNeedAttention`: `max by (job) (agent_host_egress_credentials{state=~"needs_reauthorization|unreadable"}) > 0`, `for: 15m`, warning.
- The sandbox alert of spec §8.10 is PR 3 (delta 1).

- [ ] **Step 1: Write the failing tests.** `sampler.rs` unit (fake store): `every_state_gets_a_value`, `a_failed_read_keeps_the_last_values`. Promtool cases in `agent-host.test.yml`: for each alert, one series that fires and one control series that must not fire (a label outside the matcher, or a flat counter). Memory "promtool gate semantics": a case that `exp_alerts: []` alone proves nothing, so each alert has a firing case.
- [ ] **Step 2: Run, expect FAIL:** `moon run repo:promtool repo:observability-drift` (the drift test fails on the missing runbook anchors and the chart copy until Step 3 is complete).
- [ ] **Step 3: Implement** the sampler, the rules, the copy (`cp`), the golden update and the runbook sections (STE; what the alert means; the first checks: `last_error`, the state of the credential, the sidecar log line with the run id).
- [ ] **Step 4: Run, expect PASS:** `moon run repo:promtool repo:observability-drift repo:helm-render` and `cargo nextest run -p paigasus-egress-proxy sampler`. Commit `feat(rs): add egress proxy alerts and the credentials gauge (SMA-921)`.

### Task 13: The sidecar image

**Files:**
- Modify: `rs/crates/services/paigasus-egress-proxy/src/main.rs` (a `healthcheck` mode through `paigasus_observability::health::dispatch`, the agent-host pattern), `rs/Dockerfile` (`ARG RUN_UID=65532` in the final stage and `USER ${RUN_UID}:${RUN_UID}`), `ci/images/run.sh` (`crate_for egress-proxy`, the build argument `RUN_UID=65533` for that key only, `assert_uid <container> <uid>`, `smoke_egress_proxy`, usage text), `.github/workflows/images.yml` (build and smoke the sidecar; path filter `rs/crates/services/paigasus-egress-proxy/**` is not added, per `rs/CLAUDE.md`), `rs/CLAUDE.md` (the container-images list names the sidecar)

**Interfaces:**
- `ci/images/run.sh build egress-proxy` and `ci/images/run.sh smoke egress-proxy`. **Not** `build-oci`: that command needs a key of `ci/images/chains.toml`, and the sidecar has no release chain (spec N3). No SBOM floor row (it reads `chains.toml` too).
- `smoke_egress_proxy` rows: (1) with a Postgres container (the pinned digest) where the agent-host image applied its migrations (reuse the agent-host smoke steps), a mounted 32-byte key file, `HOSTNAME` set, it runs as uid 65533 (`assert_uid`), the in-image `healthcheck --path /readyz` exits 0; (2) `--user 65532` → the container exits non-zero and its log holds the uid refusal; (3) before the migration (an empty Postgres) `/readyz` is 503 and the healthcheck exits 1.

- [ ] **Step 1: Write the failing test** (`main.rs` unit): `healthcheck_dispatch_is_wired` (the dispatch result for `["healthcheck", "--path", "/readyz"]` is `Healthcheck`).
- [ ] **Step 2: Implement** the mode, the Dockerfile argument and the script changes. Read `.github/CLAUDE.md` before the workflow edit.
- [ ] **Step 3: Run:** `ci/images/run.sh build egress-proxy && ci/images/run.sh smoke egress-proxy` (Docker on this Mac), then `ci/images/run.sh build agent-host && ci/images/run.sh smoke agent-host` (the `USER` change must not move the agent host off 65532), and `moon run repo:actionlint` (bash 5 with a pipe of at least 8192 bytes, root `CLAUDE.md`; else the Linux-container workaround of memory "small pipe").
- [ ] **Step 4: Commit** `ci(repo): build and smoke the egress-proxy image as uid 65533 (SMA-921)`.

### Task 14: Documentation

**Files:**
- Modify: `rs/crates/services/paigasus-egress-proxy/README.md` (the run registration, the proxy, the egress keys and their defaults, the address rule, the metrics, the image; the residuals: masking is best effort, R3, R4, R8; the "use without reading" rule R1), `egress-proxy.toml.example` (comments; Task 5 owns the keys), `rs/crates/services/paigasus-agent-host/README.md` (remove "PR 2" qualifiers about the sidecar keys; the control reply shape), `rs/crates/services/paigasus-agent-host/CHANGELOG.md` (`[Unreleased]`: the control reply mapping)

- [ ] **Step 1: Write the docs** in STE. Every key and default matches `config.rs` (grep each one).
- [ ] **Step 2: Run** `moon run repo:observability-drift` (runbook anchors) and commit `docs(rs): document the egress-proxy interception and refresh (SMA-921)`.

### Task 15: Negative controls (spec §11.5)

**Files:** none committed. The results go into the PR description.

Each control: insert a marked mutation (`// NEGATIVE-CONTROL`), confirm that it **compiles** (memory: a mutation that rustc refuses proves nothing; use `--no-fail-fast`), run the named test, confirm that it FAILS, then delete only the marked lines (memory: `git checkout --` would also revert a fix) and confirm the test passes again.

- [ ] **Step 1:** Remove the header removal in `HeaderPolicy::prepare` → `the_agent_authorization_is_replaced` (Task 10) fails.
- [ ] **Step 2:** Make `check_request` return `Ok(())` → the four `each_authority_mismatch_gets_421` cases and `a_fronting_attempt_on_an_egress_domain_gets_421` fail.
- [ ] **Step 3:** Let `bind_credentials` take hosts from `display_hosts` → `a_tampered_hosts_column_does_not_change_the_binding` (Task 7) fails.
- [ ] **Step 4:** Drop `generation` from `CredentialAad::encode` → `an_old_blob_with_a_newer_generation_column_does_not_open` (Task 7) fails.
- [ ] **Step 5:** Skip `intersect_private` in `bind_credentials` → `a_tampered_private_cidr_outside_the_operator_limit_has_no_effect` (Task 10) fails.
- [ ] **Step 6:** Seal the access token with the old generation `G` in step 5 of the refresh → `after_a_rotation_a_second_sidecar_uses_the_stored_token` (Task 11) fails.
- [ ] **Step 7:** Re-run the whole battery after any fix (memory "re-run a mutation battery whole"). Record each control, its test, and FAIL/PASS in the coordinator ledger. The `umount2` control is PR 3.

### Task 16: The full gate graph

- [ ] **Step 1: Run the CI target list** of the root `CLAUDE.md` `ci-targets` block from the repo root with the proto shims first in `PATH` (`--base origin/main --include-relations`). Expected: every task passes.
- [ ] **Step 2: Bash-version caveat (this Mac only).** Run `moon ci` with system `/bin/bash` 3.2 first in `PATH` (a bash-only shim dir). Re-run the bash-4+ gates with `/opt/homebrew/bin/bash`: `ci/ruff/run.sh`, `ci/next-public/run.sh`, `ci/publish-metadata/run.sh`, `ci/version-lockstep/run.sh`, and both halves of `repo:nats-permissions`. `repo:actionlint` needs its pipe preflight at 8192 bytes or more. A `mapfile`/`declare -A`/`local -n` failure under 3.2 is a bash artifact.
- [ ] **Step 3: Diagnose** a red with the root `CLAUDE.md` procedure (Step 0: copy `.moon/cache/ciReport.json` and the task state directory first).
- [ ] **Step 4:** `cargo tree -i ring` is empty; `/bin/bash ci/affected-graph/run.sh` passes; `git log origin/main..HEAD --format=%B | grep -ciE 'sma-79[4]'` prints `0` (the parent key in no commit message).

---

## Spec deltas

1. **The sandbox alert moves to PR 3.** Spec §8.10 lists "the sandbox is configured but not available". Its metric `agent_host_sandbox_available` is set by the worker (§9.6), which PR 3 builds. PR 2 adds the other three alerts.
2. **Two outcome labels and one counter.** §8.10 has no label for a refused new leaf at the 256 cap or for a request during a database outage, and does not name the counter of dropped log lines. The plan adds `limited`, `suspended` and `agent_host_egress_log_lines_dropped_total`. It also adds the skip reason `invalid_binding` (a forged binding, R2) and the refresh outcomes `ok`, `reused`, `invalid_grant`, `error`, `commit_failed`.
3. **Flat sidecar keys.** The spec text writes `egress.max_runs` and similar; §9.5 lists the keys flat, and PR 1 shipped `worker_uid` flat. The new keys are flat.
4. **The runbook and the chart change here.** `repo:observability-drift` requires a runbook heading for each `runbook_url` and a byte copy of the rules in `charts/paigasus/files/`. So PR 2 adds the alert sections and a metric catalog to `RUNBOOK-agent-host.md`, the chart copy and its golden. The §10.2 pod section stays in PR 3; the chart deployment of the sidecar stays in SMA-924.
5. **`last_error` before the first token.** §6.5 puts `last_error` on `credential_token`, which has no row before the first good refresh (its `sealed` is `NOT NULL`). A failure then writes nothing; the metric and the log line record it.
6. **Hop-by-hop headers on the pass path.** §7.4 says that an egress domain "removes no header". The plan keeps every end-to-end header there, but it still removes the hop-by-hop headers, the `Connection`-named headers and `Host`, because a proxy must (RFC 9110 §7.6.1) and §8.4 rebuilds the authority from the `CONNECT` target.
7. **`Malformed` seals are skipped with no write.** §7.2 names only "unknown key" (no write) and "authentication failure" (`unreadable`). A blob with another version byte, or a plaintext that does not parse, is treated as an unknown key, so a rolling upgrade to a newer seal version never marks rows `unreadable`.
8. **Run sockets check `SO_PEERCRED` too.** §7.1 names the check for the control socket only. The run sockets apply the same `worker_uid` rule.
9. **The image uses `build`, not `build-oci`.** `build-oci` and the SBOM floor read `ci/images/chains.toml`, and N3 gives the sidecar no chain.

## Decisions the spec did not fix

- D1. Sidecar tests apply the real agent-host migrations through a dev-dependency on `paigasus-agent-host` (`Migrator`). Cost if wrong: the sidecar test build compiles the agent host, and every agent-host change re-runs the sidecar tests (the moon edge). The cheaper option, a hand-written schema, would not see a schema change that breaks the sidecar SQL.
- D2. The upstream and token clients use hyper-util with one `CheckedConnector`, not reqwest. Cost if wrong: more code; the gain is one address-check path and one TLS path for both clients.
- D3. DNS is the system resolver through `tokio::net::lookup_host` with a trailing dot (no new resolver crate). Cost if wrong: a platform whose resolver ignores the dot uses the pod search domains.
- D4. `RegisterRun` answers one code `refused` for every failed part of the predicate. Cost if wrong: harder diagnosis; the log line has the run id only.
- D5. `store_unavailable` is a new control code. PR 3 decides whether it is a host fault (recommended) or deterministic (spec §9.3 names only `capacity` and an unreachable sidecar).
- D6. A refresh compares the opened kind and binding with the run's binding and refuses on a difference. Cost if wrong: a request between a replace and the next re-check gets 403 instead of a token.
- D7. An access token shorter than 16 bytes, or a `token_type` other than `bearer`, is a refresh error. Cost if wrong: an IdP with short opaque tokens cannot be used.
- D8. Private ranges intersect by containment (a sealed range must be inside one operator range). Cost if wrong: a sealed range that spans two operator ranges is dropped.
- D9. Websocket handshakes use an unpooled HTTP/1.1 upstream connection.

## PR 1 deferred items

| Item | Decision |
|---|---|
| Port 0 before the `HostPattern` build (`host.rs`) | Fixed in Task 2 (`InvalidPort`). |
| `api.0xlab` classed as an IP literal (`host.rs`) | Fixed in Task 2 (`0x` plus hex digits only). PR 2 parses `CONNECT` hosts, so a false refusal would now block traffic. |
| Partial control frames not wiped (`control.rs:129`) | Left. Only `worker_uid` sends frames, `PR_SET_DUMPABLE 0` protects the memory, and the new `RegisterRun` frames hold no secret. Same class as PR 1 Task 5 #1. |
| Non-zeroized buffers | The `validate.rs` copies were fixed in PR 1 (CodeRabbit round 1). PR 2 keeps secrets and tokens in `Zeroizing`; the `HeaderValue` copy per request and the rcgen/aws-lc key copies are residuals, written in the README (Task 14). The DEK stack copy in `format.rs` is left (PR 1 code, best effort). |
| Failure-state writes need `state = 'active'` (local review pass 1 item 1) | Fixed in Task 5 (`mark_state`). |
| No timeout on the control response write | Closed in PR 1 (30 s write timeout). |
