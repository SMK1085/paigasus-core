<!-- moon-diagnosis:ok -->
# SMA-794 Core PR 1: the Credential Vault Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An admin or a principal stores a credential through a new gRPC `CredentialService`. The agent host validates the credential, a minimal egress-proxy sidecar seals it (with its binding) under a key that the agent host never holds, and the agent host writes the sealed row. Agents get an `egress_domains` list.

**Architecture:** A new I/O-free library `paigasus-egress-core` holds the domain types, the validators (host patterns with the Public Suffix List, header names, placeholders, overlap), the seal format, the control-socket message types, and the `Sealer`/`Unsealer`/`CredentialVault` ports. A new service `paigasus-egress-proxy` loads the key-encryption keys and serves only `Seal` on a Unix control socket that only `worker_uid` may use. The agent host gets migration m0012, a Postgres `CredentialVault` adapter, a `Sealer` client for the control socket, `CredentialAdmin` (admin path and owner path), and the gRPC service. IAM gets two actions.

**Tech Stack:** Rust 2024 (rust-version 1.95), sea-orm raw SQL on Postgres, tonic 0.14 / prost 0.14 (buf remote plugins `neoeinstein-prost` and `neoeinstein-tonic` v0.5.0), `ring` 0.17 AES-256-GCM behind an `Aead` wrapper (swap to `aws-lc-rs` with SMA-912), `zeroize`, `nix` (prctl, setrlimit), tokio Unix sockets, `tokio-util` `LengthDelimitedCodec`, figment, axum, testcontainers through `paigasus-test-docker`.

**Spec:** `docs/superpowers/specs/2026-12-10-sma-794-credential-egress-proxy-design.md` (revision 3). This plan implements only spec §12.2 item 2 ("Core PR 1 — the vault"). Read the spec with the plan. The spec decides. Where the code differs from the spec, the plan follows the code; see "Spec deltas" at the end.

**Out of scope (PR 2 and PR 3):** `RegisterRun`/`UnregisterRun`, the run CA, interception, the header policy, the masker, the address rules, OAuth refresh, the `agent_host_egress_*` metrics, alerts, the sidecar image, the Bash tool, `[sandbox]`, the runbook pod section, the "done when" test. Do not add code for them.

## Global Constraints

- Every new source file starts with `// SPDX-License-Identifier: Apache-2.0` (`#` for TOML/shell is not needed; `.proto` uses `//`).
- Rust crates: `edition.workspace = true`, `rust-version.workspace = true`, `license.workspace = true`, `authors.workspace = true`, `publish = false`, version `0.0.0`.
- Each new crate gets: a literal line in `rs/Cargo.toml` `members` (no glob), a `moon.yml` with a hand-written `dependsOn` for every `{ workspace = true }` in-tree dep and the transitive `fileGroups.upstreams` (two entries per crate: `'/rs/crates/libs/<crate>/src/**/*'` and `'/rs/crates/libs/<crate>/Cargo.toml'`), and a `[[package]]` block in `rs/release-plz.toml` with `release = false`, `publish = false`, `git_release_enable = false`.
- Each new crate also goes into every all-crates expected set in `ci/affected-graph/run.sh` (grep `paigasus-redis-rs:lint`; today two lines near 417 and 423), sorted.
- Branch: `feature/sma-XXX-1-credential-vault`. `SMA-XXX-1` is the PR 1 sub-issue of SMA-794. **The coordinator fills in the real key.** The branch name, the PR title and every commit name only that sub-issue, never `SMA-794` (spec §12.2), so the merge does not close the parent.
- Commits: conventional with a workspace scope (`feat(rs): … (SMA-XXX-1)`, `feat(contracts): …`, `chore(repo): merge …`). End each message with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never `--no-verify`. No `#NNN` line in a commit body.
- Shell for every `Run:` line: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`; Rust commands run in `rs/`.
- Each task leaves `cargo clippy --workspace --all-targets --features paigasus-agent-host/test-model -- -D warnings` and `cargo fmt --check` clean. `warnings = "deny"`: do not add an item that only a later task uses.
- After each new dependency: `cargo deny check` (in `rs/`) and `cargo machete rs` (repo root). A new advisory ignore, a banned crate or a licence outside the allow list: **stop and ask** (spec B1).
- No code installs a process-wide rustls provider (spec §6.3). PR 1 builds no TLS client.
- No log line, error text, `Debug` output or API answer holds a secret, a sealed blob, a key, or a request value. Validation errors name the field only (spec §6.6).
- Docker tests: run a filtered Docker test with `PAIGASUS_REQUIRE_DOCKER=1`. Each new Docker-backed test binary goes into the nextest filter of its crate in `rs/.config/nextest.toml`.
- A `.proto` edit: `buf format -w` in `contracts/`, then `moon run contracts:generate --force`, then commit the `.proto` with the generated Rust, Python and TypeScript files. Never run `buf generate` by hand.

Spec values:

| Key | Value |
|---|---|
| Credential name | `^[a-z0-9][a-z0-9-]{0,62}$`, unique per (org, principal) |
| Limits | `max_credentials_per_principal` default 32; at most 16 host patterns per credential |
| Minimum injected value | 16 bytes |
| Host pattern | lower case, no trailing dot, valid DNS labels, never an IP literal; `*.base` only when `allow_wildcard`; single label; port in `allowed_ports` (default `[443]`) |
| Wildcard refusal | base is a public suffix in the ICANN **or** PRIVATE section; or the PSL has any rule below the base |
| `Raw` header refused | not an RFC 9110 token; `host`, `content-length`, `transfer-encoding`, `connection`, `keep-alive`, `te`, `trailer`, `upgrade`, `expect`, `forwarded`, `proxy-*`, `x-forwarded-*`, any name that starts with `:` |
| `placeholder_env` | `^[A-Z_][A-Z0-9_]{0,63}$`; unique per principal; not `PATH`, `HOME`, `ENV`, `BASH_ENV`, `NO_PROXY`; not `*_PROXY`, `SSL_*`, `*_CA_*`, `LD_*`, `GIT_*`, `NODE_*`, `PYTHON*`, `CURL_*`, `REQUESTS_*`; value in the sandbox `paigasus-egress-placeholder` |
| `client_auth` | `client_secret_basic` (default) or `client_secret_post` |
| States | `active`, `disabled`, `needs_reauthorization`, `unreadable` |
| KEK | 32 raw bytes per file; key id = hex of the first 8 bytes of SHA-256 of the key (16 hex chars) |
| Seal | random 32-byte DEK; data AES-256-GCM under the DEK; DEK AES-256-GCM under the primary KEK; same AAD for both; random 96-bit nonces |
| Blob layout | `version (1 byte, = 1) ‖ key_id (8 raw bytes) ‖ wrapped DEK (48) ‖ KEK nonce (12) ‖ data nonce (12) ‖ ciphertext+tag` |
| AAD labels | `paigasus.egress.credential.v1` (id, org, principal, generation); `paigasus.egress.access_token.v1` (credential id, credential generation, expires_at) |
| Control frame | 4-byte big-endian length, then JSON; max 1 MiB (1 048 576 bytes) |
| Sidecar uid rules | refuse uid 0 and uid == `worker_uid` (default 65532); refuse an empty or unset `HOSTNAME` |
| Sidecar process | `PR_SET_DUMPABLE 0` (Linux), `RLIMIT_CORE 0` |
| New IAM actions | `ManageCredentials` (write), `ReadCredentials` (read); `agent_admin` gets both; `org_admin` gets `ReadCredentials`; `STARTER_POLICY_REVISION` 11 → 12 |

## Review Focus

1. **An IDN or punycode wildcard base** (`*.xn--…`): the PSL file lists IDN rules in Unicode. A lookup with the ASCII form must still find them. Test: `a_punycode_public_suffix_is_refused_as_a_wildcard_base` (Task 2).
2. **A caller that is both owner and admin and sets `allow_private_cidrs`**: the owner path must not refuse a request that the admin path allows, and must never accept the field. Test: `an_admin_owner_with_private_cidrs_uses_the_admin_path` (Task 9).
3. **A Root-scoped API key on the owner path**: `may_act_in_org` is true for every org with a Root key. Test: `a_root_scoped_key_never_uses_the_owner_path` (Task 9).
4. **Two concurrent creates with overlapping hosts, or a concurrent replace and disable**: the advisory lock and the generation guard must stop both from passing. Tests: `concurrent_overlapping_creates_store_one`, `a_replace_with_a_stale_generation_is_refused` and `a_disable_between_read_and_replace_stays_disabled` (Task 7). A disable does not bump `generation`, so only the SQL-computed state in the replace `UPDATE` stops the third race.
5. **A slow or dead sidecar**: a `Seal` call must not hang the RPC or hold a transaction open. Test: `a_silent_sidecar_times_out_as_vault_unavailable` (Task 8).

---

### Task 0: Preflight

**Files:** none changed, except the merge commit.

- [ ] **Step 1: Branch.** Rename the branch to `feature/sma-XXX-1-credential-vault` (the coordinator gives the key). The two spec commits stay on it.
- [ ] **Step 2: Merge `origin/main`.** It has three commits that this branch lacks, among them SMA-911 (the agent-host Helm chart and a new test `the_chart_golden_config_boots` in `config.rs`). Run `git fetch origin && git merge origin/main`, commit as `chore(repo): merge origin/main into the SMA-XXX-1 branch`.
- [ ] **Step 3: SMA-912 check.** Run `git log origin/main --oneline -i --grep=SMA-912` and `grep -n 'aws-lc' rs/deny.toml`.
  - Empty log and `aws-lc-rs` still in `[bans] deny` (the state on 2026-12-10): use `ring` 0.17 in the `Aead` wrapper (Task 4) and put the line `// SMA-912: swap to aws_lc_rs::aead / aws_lc_rs::digest / aws_lc_rs::rand.` at the top of `aead.rs`.
  - SMA-912 merged: use `aws-lc-rs` with the same API (`aws_lc_rs::aead::{LessSafeKey, UnboundKey, AES_256_GCM}`) and no marker.
- [ ] **Step 4: Dependency check (spec B1).** In a scratch copy of `rs/Cargo.toml` only if needed; else in Task 2 and Task 5 run `cargo deny check` right after each `Cargo.toml` edit. New direct deps: `idna` 1 (egress-core, Task 2), `ipnet` 2 and `zeroize` 1 (egress-core, Task 3; each task adds the `[workspace.dependencies]` entry with the dep); `nix` 0.31 with `process`, `resource`, `user` (sidecar, Task 5; a new `[workspace.dependencies]` entry); the `codec` feature of `tokio-util` (sidecar, agent host). All are in `Cargo.lock` today. The PSL is a vendored data file (MPL-2.0, which `deny.toml` allows), not a crate.

### Task 1: IAM actions `ManageCredentials` and `ReadCredentials`

**Files:**
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/action.rs` (enum, `ALL`, `as_wire`, `is_write`, the `ALL` test match and count)
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/schema.rs` (`SCHEMA_SRC` action list, test)
- Modify: `rs/crates/libs/paigasus-iam-core/src/authz/roles.rs` (`ORG_ADMIN_ACTIONS`, `AGENT_ADMIN_ACTIONS`, `STARTER_POLICY_REVISION`, history doc, `EXPECTED_STARTER_CONTENT_HASH`, test rows)
- Modify: `rs/crates/services/paigasus-iam/CHANGELOG.md` (`[Unreleased]`)

**Interfaces:**
- Produces: `Action::ManageCredentials` (wire `"ManageCredentials"`, `is_write() == true`), `Action::ReadCredentials` (wire `"ReadCredentials"`, `is_write() == false`).

- [ ] **Step 1: Write the failing tests.**
  - `action.rs` test of `ALL`: add both variants to the exhaustive `assert_in_all` match, change `60` to `62`, and add `+ 2 SMA-794 credentials` to the message.
  - `schema.rs`: `credential_actions_are_declared_in_the_schema` — `for name in ["ManageCredentials", "ReadCredentials"]`, `validate_policy(permit … action == Action::"{name}" …)` is `Ok`.
  - `roles.rs` table rows: `"agent_admin allows ManageCredentials on its own org (SMA-794)"`, `"agent_admin allows ReadCredentials on its own org (SMA-794)"`, `"org_admin allows ReadCredentials (SMA-794)"`, `"org_admin denies ManageCredentials (SMA-794)"`, `"org_member denies ReadCredentials (SMA-794)"`, `"forbid-archived-writes denies ManageCredentials on an archived org even for agent_admin (SMA-794)"`.
  - `the_manage_credentials_action_is_in_the_generated_forbid_source` (twin of `the_write_inbox_event_action_is_in_the_generated_forbid_source`).
- [ ] **Step 2: Run, expect FAIL** (`no variant named ManageCredentials`): `cargo nextest run -p paigasus-iam-core`.
- [ ] **Step 3: Implement.** Add the variants with doc comments after `CheckAgentPrincipals`, add them to `ALL` (schema order, last), `as_wire`, and the `is_write` arms. Add `ManageCredentials, ReadCredentials` to the end of `SCHEMA_SRC`'s action list. `AGENT_ADMIN_ACTIONS = &[ManageAgents, ReadAgents, ManageCredentials, ReadCredentials]`; append `ReadCredentials` to `ORG_ADMIN_ACTIONS`. `STARTER_POLICY_REVISION = 12` with the history line ``/// `12`: SMA-794 added `ManageCredentials` (a non-restore write) and `ReadCredentials` to `agent_admin`, and `ReadCredentials` to `org_admin`.``
- [ ] **Step 4: Pin the hash.** Run `cargo nextest run -p paigasus-iam-core starter_policy_content_is_pinned_to_the_declared_revision`; it fails and prints the new hash. Paste it into `EXPECTED_STARTER_CONTENT_HASH`.
- [ ] **Step 5: Run, expect PASS:** `cargo nextest run -p paigasus-iam-core` and `cargo nextest run -p paigasus-iam --profile iam -E 'binary(authz_bootstrap)'` with `PAIGASUS_REQUIRE_DOCKER=1`.
- [ ] **Step 6: CHANGELOG** entry under `[Unreleased]`: the two actions, the role change, revision 12. Commit `feat(rs): add the ManageCredentials and ReadCredentials IAM actions (SMA-XXX-1)`.

### Task 2: `paigasus-egress-core` crate and host patterns

**Files:**
- Create: `rs/crates/libs/paigasus-egress-core/{Cargo.toml,moon.yml,src/lib.rs,src/host.rs,src/psl.rs,src/psl/public_suffix_list.dat,src/psl/README.md}` (the list lives under `src/` so that `fileGroups.upstreams` `src/**/*` covers an `include_str!` input; a refresh must affect the agent-host tests)
- Modify: `rs/Cargo.toml` (members; `idna = "1"` in `[workspace.dependencies]`; Tasks 3 and 4 add the other entries), `rs/release-plz.toml`, `ci/affected-graph/run.sh`

**Interfaces:**
- Produces (in `host.rs`):
  - `pub struct HostPattern { host: String /* "example.com" or "*.example.com" */, port: u16 }` with `pub fn host(&self) -> &str`, `pub fn port(&self) -> u16`, `pub fn is_wildcard(&self) -> bool`, `pub fn matches(&self, host: &str, port: u16) -> bool`, `Display` as `host:port`, `FromStr` from `host:port`. `FromStr` checks syntax only: labels, lower case, no trailing dot, no IP literal, wildcard shape, port parse. It does no PSL check and no port-list check (those run in `parse_host_pattern`, F3). `Serialize`/`Deserialize` as the `host:port` string through `Display`/`FromStr` (the seal format needs it, Task 4).
  - `pub struct HostRules<'a> { pub allow_wildcard: bool, pub allowed_ports: &'a [u16] }`
  - `pub fn parse_host_pattern(host: &str, port: u16, rules: &HostRules<'_>) -> Result<HostPattern, HostError>`
  - `pub fn parse_domain_pattern(entry: &str) -> Result<HostPattern, HostError>` (an egress-domain entry: wildcard allowed, port 443).
  - `pub fn overlaps(a: &HostPattern, b: &HostPattern) -> bool`
  - `pub fn covered_by(entry: &HostPattern, limit: &[HostPattern]) -> bool` (exact entry: equal or matched by a limit pattern; wildcard entry: an equal wildcard in the limit).
  - `pub enum HostError { Empty, NotLowerCase, TrailingDot, InvalidLabel, IpLiteral, WildcardNotAllowed, WildcardNotSingleLabel, PublicSuffixBase, RuleBelowBase, PortNotAllowed }` (`thiserror`, messages without the value).
- Produces (in `psl.rs`): `pub(crate) fn is_public_suffix(name: &str) -> bool`, `pub(crate) fn has_rule_below(base: &str) -> bool`.

- [ ] **Step 1: Scaffold.** `Cargo.toml` deps for this task only: `thiserror`, `serde` (derive), `idna`; dev-dep `serde_json` (the serde test; Task 4 moves it to `[dependencies]`). Do not add `zeroize`, `ipnet`, `http` (Task 3) or `uuid`, `ring`, `async-trait`, `base64` (Task 4): `cargo machete` in Step 6 reports a dep that no code uses yet. `moon.yml`: `id: 'paigasus-egress-core-rs'`, `layer: 'library'`, `language: 'rust'`, `fileGroups: upstreams: []`. Add the members line, the release-plz block, the affected-graph sets.
- [ ] **Step 2: Vendor the PSL.** Download `https://publicsuffix.org/list/public_suffix_list.dat` once to `src/psl/public_suffix_list.dat`; keep its `// VERSION:` and `// COMMIT:` header lines. `src/psl/README.md` names the source, the commit, the licence (MPL-2.0) and the refresh command (`curl -fsSL … -o src/psl/public_suffix_list.dat`, then run the tests). `psl.rs` loads it with `include_str!("psl/public_suffix_list.dat")` into a `LazyLock<HashSet<String>>` of rules converted to ASCII with `idna::domain_to_ascii`. Rule forms: plain, `*.x`, `!x`. `is_public_suffix(base)`: the PSL algorithm gives `base` itself as the suffix (a plain rule equal to `base`, or a `*.parent` rule with `base` one label below `parent` and no `!base` exception). `has_rule_below(base)`: any rule, with `*.`/`!` removed, ends with `"." + base`. Both sections count.
- [ ] **Step 3: Write the failing tests** (`host.rs` `#[cfg(test)]`):
  - `an_exact_pattern_matches_only_its_host_and_port`
  - `a_wildcard_matches_one_label_only`: `*.example.com` matches `a.example.com`; not `a.b.example.com`, not `example.com`.
  - `a_wildcard_needs_allow_wildcard` → `WildcardNotAllowed`.
  - `ip_literals_are_refused` for `10.0.0.1`, `[::1]`, `::1`, `0x7f.1`, `2130706433` → `IpLiteral`.
  - `upper_case_and_a_trailing_dot_are_refused`.
  - `public_suffix_wildcard_bases_are_refused` for `*.com`, `*.co.uk` (ICANN), `*.blob.core.windows.net`, `*.herokuapp.com`, `*.github.io`, `*.cloudfront.net` (PRIVATE) → `PublicSuffixBase`.
  - `a_wildcard_with_a_rule_below_its_base_is_refused`: `*.amazonaws.com` → `RuleBelowBase`.
  - `an_ordinary_wildcard_is_accepted`: `*.api.example.com`.
  - `a_punycode_public_suffix_is_refused_as_a_wildcard_base`: `*.xn--p1ai` (`рф`) → `PublicSuffixBase`.
  - `a_port_outside_the_allowed_list_is_refused`: port 8443 with `[443]` → `PortNotAllowed`.
  - `overlap_cases`: (`a.x.com:443`, `a.x.com:443`) true; (`*.x.com:443`, `a.x.com:443`) true; (`*.x.com:443`, `x.com:443`) false; (`a.x.com:443`, `a.x.com:8443`) false; (`*.x.com`, `*.x.com`) true.
  - `covered_by_cases`: `api.x.com` by `*.x.com` true; `*.x.com` by `*.x.com` true; `*.x.com` by `api.x.com` false; `a.b.x.com` by `*.x.com` false.
  - `from_str_checks_syntax_only`: `"*.com:443"` and `"a.x.com:8443"` parse (`Ok`); `"A.x.com:443"`, `"a.x.com.:443"`, `"10.0.0.1:443"` and `"a.x.com"` (no port) are `Err`.
  - `a_host_pattern_serialises_as_a_host_port_string`: `serde_json::to_string` gives `"\"*.x.com:443\""` and the string round-trips.
  - PSL tests assert the rule, not one PSL snapshot. Check order is `PublicSuffixBase` first, then `RuleBelowBase`. If a listed case gives the other variant with the vendored file, the implementer reports it to the coordinator and does not change the algorithm.
- [ ] **Step 4: Run, expect FAIL:** `cargo nextest run -p paigasus-egress-core`.
- [ ] **Step 5: Implement** `host.rs` and `psl.rs`. In `parse_host_pattern` the wildcard check order is: `allow_wildcard`, single label, `PublicSuffixBase`, then `RuleBelowBase`. Label rule: 1–63 chars of `[a-z0-9-]`, not starting or ending with `-`, at least two labels, total ≤ 253. IP literal: `std::net::IpAddr` parse, a `[`/`:` anywhere, or a last label that is all digits or starts with `0x`.
- [ ] **Step 6: Run, expect PASS.** `cargo deny check`, `cargo machete rs`, clippy, fmt. Commit `feat(rs): add paigasus-egress-core with host patterns and the PSL (SMA-XXX-1)`.

### Task 3: The credential model and its validation

**Files:**
- Create: `rs/crates/libs/paigasus-egress-core/src/credential.rs`, `src/validate.rs`
- Modify: `rs/crates/libs/paigasus-egress-core/src/lib.rs` (`mod credential; mod validate;` and re-exports), `rs/crates/libs/paigasus-egress-core/Cargo.toml` (`http`, `ipnet` with feature `serde`, `zeroize`), `rs/Cargo.toml` (`ipnet = { version = "2", features = ["serde"] }`, `zeroize = "1"` in `[workspace.dependencies]`)

**Interfaces:**
- Consumes: `HostPattern` (with its serde), `parse_host_pattern`, `HostRules`, `HostError`, `overlaps` (Task 2).
- Serde: `Binding`, `CredentialKind`, `HeaderFormat`, `ClientAuth` derive `Serialize`/`Deserialize` (`HostPattern` as its `host:port` string, `IpNet` through `ipnet`'s `serde` feature). `CredentialSecret` serde stays manual and lives in Task 4 (base64).
- Produces:
  - `pub enum HeaderFormat { Bearer, Raw }`; `pub enum ClientAuth { ClientSecretBasic, ClientSecretPost }` (`Default` = basic).
  - `pub enum CredentialKind { StaticHeader { header: String, format: HeaderFormat }, Basic { username: String }, OAuthRefresh { token_url: String, client_id: String, scopes: Vec<String>, client_auth: ClientAuth }, OAuthClientCredentials { token_url: String, client_id: String, scopes: Vec<String>, audience: Option<String>, client_auth: ClientAuth } }` with `pub fn as_str(&self) -> &'static str` (`static_header`, `basic`, `oauth_refresh`, `oauth_client_credentials`). All serde with `#[serde(tag = "type", rename_all = "snake_case")]`.
  - `pub struct Binding { pub hosts: Vec<HostPattern>, pub allow_wildcard: bool, pub allow_private_cidrs: Vec<ipnet::IpNet>, pub upstream_ca_pem: Option<String>, pub placeholder_env: Option<String> }`
  - `pub struct CredentialSecret { pub value: Zeroizing<Vec<u8>>, pub client_secret: Option<Zeroizing<Vec<u8>>> }` — manual `Debug` prints `CredentialSecret([REDACTED])`.
  - `pub enum CredentialState { Active, Disabled, NeedsReauthorization, Unreadable }` with `as_str`/`parse` (`active`, `disabled`, `needs_reauthorization`, `unreadable`).
  - `pub struct OperatorLimits { pub allowed_ports: Vec<u16>, pub allow_private_cidrs: Vec<ipnet::IpNet>, pub max_credentials_per_principal: u32 }`
  - `pub struct CredentialDraft { pub name: String, pub kind: CredentialKind, pub binding: Binding, pub secret: CredentialSecret }`
  - `pub fn validate_draft(draft: &CredentialDraft, limits: &OperatorLimits) -> Result<(), FieldError>`
  - `pub fn validate_name(name: &str) -> Result<(), FieldError>`
  - `pub fn find_overlap(new: &[HostPattern], existing: &[HostPattern]) -> bool`
  - `pub struct FieldError(pub &'static str)` — the field name only: `name`, `hosts`, `header`, `secret`, `token_url`, `client_id`, `scopes`, `username`, `audience`, `allow_private_cidrs`, `upstream_ca_pem`, `placeholder_env`.
  - Constants: `MAX_HOSTS_PER_CREDENTIAL = 16`, `MIN_SECRET_LEN = 16`, `PLACEHOLDER_VALUE = "paigasus-egress-placeholder"`, `DEFAULT_TOKEN_LIFETIME_SECS = 300`.

- [ ] **Step 1: Write the failing tests** (`validate.rs`):
  - `name_rules`: `gh`, `a-1` ok; `""`, `-a`, `A`, `a_b`, 64 chars → `FieldError("name")`.
  - `raw_header_rules`: `x-api-key` ok; each refused name of the table, in mixed case (`Host`, `TRANSFER-ENCODING`, `Proxy-Authorization`, `X-Forwarded-For`, `:authority`, `bad header`) → `FieldError("header")`.
  - `the_injected_value_must_be_a_header_value`: `Bearer` secret with `\n` → `FieldError("secret")`; `Basic` uses `base64(username:secret)` so only the length rule applies to its secret.
  - `a_secret_below_16_bytes_is_refused` (15 bytes refused, 16 ok).
  - `hosts_rules`: empty → `hosts`; 17 patterns → `hosts`; duplicate overlapping patterns inside one credential → `hosts`.
  - `validate_draft_reruns_the_host_rules`: a draft whose hosts hold `*.com:443` (public suffix) → `FieldError("hosts")`; a host `a.x.com:8443` with `allowed_ports = [443]` → `FieldError("hosts")`; a wildcard host with `binding.allow_wildcard = false` → `FieldError("hosts")`. Each host is a `HostPattern` built through `FromStr` (syntax only), so only the `validate_draft` re-run can refuse these.
  - `basic_username_rules`: `Basic { username: "bot" }` ok; `""` and `"a:b"` → `FieldError("username")`.
  - `binding_and_kinds_round_trip_through_serde_json`: a `Binding` with an exact host, a wildcard host and an `IpNet`, and each `CredentialKind`, round-trip.
  - `oauth_token_url_must_be_https_and_a_valid_host`: `http://…` and `https://10.0.0.1/` → `token_url`.
  - `placeholder_rules`: `GITHUB_TOKEN` ok; `PATH`, `HTTPS_PROXY`, `SSL_CERT_FILE`, `MY_CA_BUNDLE`, `LD_PRELOAD`, `GIT_ASKPASS`, `NODE_OPTIONS`, `PYTHONPATH`, `CURL_HOME`, `REQUESTS_CA_BUNDLE`, `lower`, 65 chars → `placeholder_env`.
  - `private_cidrs_must_be_inside_the_operator_limit`: `10.1.0.0/16` inside `10.0.0.0/8` ok; `192.168.0.0/16` → `allow_private_cidrs`; any range with an empty limit → `allow_private_cidrs`.
  - `upstream_ca_pem_must_parse_as_pem_certificates` (a PEM with a `CERTIFICATE` block ok; garbage → `upstream_ca_pem`). Use a minimal PEM block parse (header, base64 body), no X.509 parse.
  - `the_secret_debug_is_redacted`: `format!("{:?}", secret)` contains `[REDACTED]` and not the bytes.
- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement.** `validate_draft` re-runs `parse_host_pattern(host.host(), host.port(), &HostRules { allow_wildcard: binding.allow_wildcard, allowed_ports: &limits.allowed_ports })` on every host; any `HostError` → `FieldError("hosts")`. Header token check: `http::HeaderName::from_bytes` plus the deny list (`proxy-` and `x-forwarded-` prefixes). Header value check: `http::HeaderValue::from_bytes` on the exact value that PR 2 injects (`Bearer <s>` or `<s>`). CIDR containment with `ipnet::IpNet::contains(&net)`.
- [ ] **Step 4: Run, expect PASS.** Commit `feat(rs): add the credential model and its validation (SMA-XXX-1)`.

### Task 4: Seal format, ports and control messages

**Files:**
- Create: `rs/crates/libs/paigasus-egress-core/src/seal/{mod.rs,aead.rs,aad.rs,format.rs,keyring.rs}`, `src/ports.rs`, `src/control.rs`
- Modify: `rs/crates/libs/paigasus-egress-core/Cargo.toml` (`ring`, `async-trait`, `base64`, `uuid`; `serde_json` moves from dev-dependencies to `[dependencies]`), `rs/crates/libs/paigasus-egress-core/src/lib.rs` (`pub mod seal; pub mod ports; pub mod control;` and re-exports)

**Interfaces:**
- `aead.rs` (the only file that names the crypto crate): `pub(crate) fn seal_in_place(key: &[u8; 32], nonce: [u8; 12], aad: &[u8], buf: &mut Vec<u8>) -> Result<(), SealError>`, `pub(crate) fn open_in_place<'a>(key: &[u8; 32], nonce: [u8; 12], aad: &[u8], buf: &'a mut [u8]) -> Result<&'a [u8], ()>`, `pub(crate) fn fill_random(buf: &mut [u8]) -> Result<(), SealError>`, `pub(crate) fn sha256(data: &[u8]) -> [u8; 32]`. It builds a `LessSafeKey` per call from the zeroizing key bytes.
- `aad.rs`: `pub struct CredentialAad { pub id: Uuid, pub org: Uuid, pub principal: Uuid, pub generation: i64 }`, `pub struct AccessTokenAad { pub credential_id: Uuid, pub generation: i64, pub expires_at_unix_micros: i64 }`, both with `pub fn encode(&self) -> Vec<u8>`. Encoding: for each field in order, `u32` big-endian length then the bytes; the label first; UUIDs as 16 raw bytes; integers as 8 bytes big-endian. Both are `Serialize`/`Deserialize` (the control protocol carries `CredentialAad`).
- `keyring.rs`: `pub struct KeyId([u8; 8])` with `pub fn of(key: &[u8; 32]) -> KeyId`, `to_hex()`, `from_hex()`; `pub struct KeyRing { primary: KeyId, keys: Vec<(KeyId, Zeroizing<[u8; 32]>)> }`, `pub fn new(keys: Vec<Zeroizing<[u8; 32]>>, primary: &str) -> Result<KeyRing, KeyRingError>` (errors: `Empty`, `DuplicateKey`, `UnknownPrimary`); `Debug` prints key ids only.
- `format.rs`: `pub const SEAL_VERSION: u8 = 1`; `pub struct SealedBlob { pub key_id: String, pub bytes: Vec<u8> }`; `pub fn seal(ring: &KeyRing, aad: &[u8], plaintext: &[u8]) -> Result<SealedBlob, SealError>`; `pub fn open(ring: &KeyRing, aad: &[u8], blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, OpenError>`; `pub fn blob_key_id(blob: &[u8]) -> Option<KeyId>` (reads the id inside the blob, for spec §12.3). `OpenError { UnknownKey, AuthFailed, Malformed }`; `SealError { Random, Crypto }`.
- `mod.rs`: `pub struct SealedCredential { pub v: u8 /* 1 */, pub kind: CredentialKind, pub binding: Binding, pub secret: CredentialSecret }` with `pub fn to_plaintext(&self) -> Zeroizing<Vec<u8>>` (serde_json; secret bytes as base64) and `pub fn from_plaintext(bytes: &[u8]) -> Result<SealedCredential, OpenError>`.
- `ports.rs`:
  - `#[async_trait] pub trait Sealer: Send + Sync { async fn seal(&self, aad: &CredentialAad, plaintext: Zeroizing<Vec<u8>>) -> Result<SealedBlob, SealerError>; }` with `SealerError { Unavailable, Refused(&'static str) }`.
  - `pub trait Unsealer: Send + Sync { fn open(&self, aad: &CredentialAad, blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, OpenError>; }`; `impl Unsealer for KeyRing`.
  - `CredentialVault` is not defined here. Task 7 adds it to this file together with its row types and its first implementation, so no unused item exists between the tasks.
- `control.rs` (spec B4, the JSON shape):
  - `pub const MAX_FRAME_BYTES: usize = 1 << 20;` and `pub const FRAME_LENGTH_BYTES: usize = 4;` (big endian). The sidecar server (Task 5) and the agent-host client (Task 8) both build their `LengthDelimitedCodec` from these two constants, so the two sides cannot disagree.
  - `#[serde(tag = "op", rename_all = "snake_case")] pub enum ControlRequest { Seal { id: String, aad: CredentialAad, plaintext_b64: String } }` (PR 2 adds `register_run`, `unregister_run`).
  - `pub struct ControlResponse { pub id: String, #[serde(flatten)] pub result: ControlResult }`, `#[serde(rename_all = "snake_case")] pub enum ControlResult { Ok { sealed: SealedReply }, Error { code: ControlErrorCode } }`, `pub struct SealedReply { pub key_id: String, pub sealed_b64: String }`, `pub enum ControlErrorCode { BadRequest, SealFailed, Internal }` (snake_case). The plaintext field is in a `Zeroizing<String>` newtype with a redacted `Debug`.
  - `pub const REQUIRED_MIGRATION: &str = "m0012_create_credential";`

- [ ] **Step 1: Write the failing tests:**
  - `seal_round_trip_opens` (seal then open gives the same bytes).
  - `aad_mismatch_does_not_open` — one case each for another id, org, principal, generation, and the access-token label with the same bytes → `AuthFailed`.
  - `a_blob_under_an_unknown_key_reports_unknown_key` (sealed by ring A, opened by ring B without A's key).
  - `a_rotated_ring_opens_old_blobs_and_seals_with_the_new_primary` (`blob_key_id` equals the new primary).
  - `a_flipped_byte_anywhere_fails_authentication` (each byte position from 9 on → `AuthFailed`; position 0 → `Malformed`; positions 1–8 → `UnknownKey`).
  - `a_short_blob_is_malformed`.
  - `the_key_id_is_the_first_8_bytes_of_sha256_in_hex` (the key `[0u8; 32]` gives `66687aadf862bd77`).
  - `the_aad_encoding_is_length_prefixed` (a fixed vector: label length `00 00 00 1d` for the credential label, then 29 label bytes, …).
  - `keyring_refuses_an_unknown_primary_and_duplicate_keys`.
  - `the_keyring_debug_shows_ids_only`.
  - `sealed_credential_plaintext_round_trips_every_kind`.
  - `control_messages_have_the_documented_json_shape`: `serde_json::to_value` of a seal request and of an ok and an error response equals fixed JSON (`{"op":"seal","id":"r1","aad":{…},"plaintext_b64":"…"}`, `{"id":"r1","ok":{"sealed":{"key_id":"…","sealed_b64":"…"}}}`, `{"id":"r1","error":{"code":"bad_request"}}`).
  - `the_seal_request_debug_hides_the_plaintext`.
  - `the_frame_constants_are_4_bytes_and_1_mib`: `FRAME_LENGTH_BYTES == 4` and `MAX_FRAME_BYTES == 1_048_576`.
- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement.** Add `uuid` (with `serde`, `v4`/`v7` only if used here), `base64`, `ring` and `async-trait` to the crate in this task, not earlier; run `cargo deny check` and `cargo machete rs`. Seal order: DEK random; data nonce random; data = AES-GCM(DEK, data nonce, aad); KEK nonce random; wrapped DEK = AES-GCM(primary KEK, KEK nonce, aad, DEK). The DEK is `Zeroizing<[u8; 32]>`.
- [ ] **Step 4: Run, expect PASS.** Commit `feat(rs): add the egress seal format, ports and control messages (SMA-XXX-1)`.

### Task 5: The minimal `paigasus-egress-proxy` sidecar

**Files:**
- Create: `rs/crates/services/paigasus-egress-proxy/{Cargo.toml,moon.yml,egress-proxy.toml.example,src/main.rs,src/lib.rs,src/config.rs,src/hardening.rs,src/keys.rs,src/control.rs,src/migrations.rs,src/http.rs,tests/control_socket.rs,tests/migration_wait_pg.rs,tests/docker_preflight.rs}`
- Modify: `rs/Cargo.toml` (members; `nix = { version = "0.31", features = ["process", "resource", "user"] }` in `[workspace.dependencies]`; use the existing workspace entry for `metrics-exporter-prometheus`, or add one at the version in `Cargo.lock` if none exists), `rs/release-plz.toml`, `ci/affected-graph/run.sh`, `rs/.config/nextest.toml` (a filter for `package(=paigasus-egress-proxy) and (binary(docker_preflight) or binary(migration_wait_pg))` with the Docker retry policy and `test-group = 'docker-containers'`)

**Interfaces:**
- Consumes: `KeyRing`, `seal::format::seal`, `ControlRequest`/`ControlResponse`, `MAX_FRAME_BYTES`, `FRAME_LENGTH_BYTES`, `REQUIRED_MIGRATION` (Task 4).
- Produces:
  - `config.rs`: `pub struct Config { pub database_url: RedactedUrl-like String with redacted Debug, pub vault: VaultConfig { pub key_files: Vec<PathBuf>, pub primary_key_id: String }, pub control_socket: PathBuf, pub runs_dir: PathBuf, pub worker_uid: u32 /* 65532 */, pub http_addr: SocketAddr /* 0.0.0.0:8087 */, pub log_level: String /* info */ }`; `Config::load() -> Result<Config, figment::Error>` = defaults, then `Toml::file("egress-proxy.toml")`, then `Env::prefixed("EGRESS_PROXY_").split("__")`; `Config::validate(&self) -> Result<(), ConfigError>` (non-empty `key_files`, `control_socket` and `runs_dir` absolute, `control_socket` not inside `runs_dir`). `#[serde(deny_unknown_fields)]`.
  - `hardening.rs`: `pub fn check_identity(uid: u32, worker_uid: u32, hostname: Option<&str>) -> Result<(), StartupError>` (`StartupError::{RunsAsRoot, RunsAsWorker, NoHostname}`); `pub fn harden_process() -> anyhow::Result<()>` (`nix::sys::prctl::set_dumpable(false)` under `cfg(target_os = "linux")`; `nix::sys::resource::setrlimit(Resource::RLIMIT_CORE, 0, 0)` on all Unix).
  - `keys.rs`: `pub fn load_keyring(cfg: &VaultConfig) -> anyhow::Result<KeyRing>` (each file exactly 32 bytes, read into `Zeroizing`; the error names the path, never bytes).
  - `control.rs`: `pub async fn serve_control(listener: UnixListener, worker_uid: u32, ring: Arc<KeyRing>, shutdown: watch::Receiver<bool>)`; `pub fn bind_control_socket(path: &Path) -> io::Result<UnixListener>` (removes a stale file, binds, `chmod 0660`); `pub fn clear_runs_dir(dir: &Path) -> io::Result<()>` (deletes every `*.sock` in it, creates it if missing, mode `0750`).
  - `migrations.rs`: `pub async fn wait_for_migrations(db: &DatabaseConnection, poll: Duration)` — loops until `SELECT 1 FROM agent_host_migrations WHERE version = $1` with `REQUIRED_MIGRATION` returns a row (a missing table counts as "not yet").
  - `http.rs`: `pub fn router(ready: Arc<AtomicBool>, metrics: Option<PrometheusHandle>) -> axum::Router` with `/healthz` (200), `/readyz` (200 only after migrations and the control socket bind, else 503), `/metrics` through `paigasus_observability::metrics_router`.
- `main.rs` order: `paigasus_logging::init` (service `paigasus-egress-proxy`) → `Config::load` + `validate` → `check_identity(nix::unistd::getuid(), cfg.worker_uid, env HOSTNAME)` → `harden_process` → `load_keyring` → start HTTP → connect DB → `wait_for_migrations` (poll 2 s) → `clear_runs_dir` → `bind_control_socket` → ready → `serve_control` until SIGTERM.
- Per connection in `serve_control`: `stream.peer_cred()?.uid() == worker_uid`, else drop the connection with no answer and one `warn` line with the peer uid. Frames through `tokio_util::codec::LengthDelimitedCodec::builder().length_field_length(FRAME_LENGTH_BYTES).big_endian().max_frame_length(MAX_FRAME_BYTES)`. Bad JSON in a frame: answer `{"id":"","error":{"code":"bad_request"}}` (the request id is unknown, so it is the empty string), then close. An oversized frame: the codec refuses it at its header, so no frame is read. Close the connection with no answer. A read idle timeout of 30 s. The `PrometheusHandle` type in `http.rs` comes from `metrics-exporter-prometheus` (`paigasus-observability` does not re-export it).
- Dependencies: `paigasus-egress-core`, `paigasus-logging`, `paigasus-observability`, `tokio` (`rt-multi-thread`, `macros`, `net`, `signal`, `sync`, `time`, `io-util`), `tokio-util` (`codec`), `futures`, `serde`, `serde_json`, `figment`, `axum`, `sea-orm`, `metrics-exporter-prometheus`, `nix` (`process`, `resource`, `user`), `zeroize`, `base64`, `anyhow`, `thiserror`, `tracing`. Dev: `paigasus-test-docker`, `testcontainers`, `testcontainers-modules` (`postgres`), `tempfile`, `figment` (`test`). `moon.yml`: `id: 'paigasus-egress-proxy-rs'`, `layer: 'application'`, `dependsOn` the three in-tree `-rs` ids plus `paigasus-test-docker-rs`, `upstreams` = their transitive closure (find it with `cargo metadata`; A6 of `repo:affected-smoke` checks it), `build: deps ['^:build']`, `test: deps ['^:build']`, `options: mutex: 'heavy-integration'`.

- [ ] **Step 1: Write the failing tests.**
  - Unit (`hardening.rs`): `uid_0_is_refused`, `the_worker_uid_is_refused`, `an_empty_or_missing_hostname_is_refused`, `another_uid_with_a_hostname_passes`.
  - Unit (`config.rs`, `figment::Jail`): `the_defaults_and_env_load` (`EGRESS_PROXY_VAULT__PRIMARY_KEY_ID`), `an_unknown_key_is_refused`, `a_relative_socket_path_is_refused`, `the_config_debug_hides_the_database_password`.
  - Unit (`keys.rs`): `a_key_file_of_31_or_33_bytes_is_refused`, `the_error_names_the_path_only`.
  - `tests/control_socket.rs` (real socket in a `tempfile` dir, `worker_uid` = the test's own uid): `a_seal_request_returns_a_blob_that_opens_with_the_ring`; `a_peer_with_another_uid_gets_no_answer` (server with `worker_uid = own_uid + 1`; the client read returns EOF); `a_frame_over_1_mib_is_refused_and_closed` (the client read returns EOF with no answer); `bad_json_gets_bad_request_with_an_empty_id` (the answer equals `{"id":"","error":{"code":"bad_request"}}`, then EOF); `two_requests_on_one_connection_both_answer`; `clear_runs_dir_deletes_old_sockets`.
  - `tests/migration_wait_pg.rs`: `the_wait_ends_when_the_migration_row_exists` (create `agent_host_migrations (version varchar PRIMARY KEY, applied_at bigint)`, start the wait with a 50 ms poll, insert the row, the wait ends within 2 s); `a_missing_table_does_not_end_the_wait`.
  - `tests/docker_preflight.rs`: the canary (copy the agent host's file).
- [ ] **Step 2: Run, expect FAIL:** `cargo nextest run -p paigasus-egress-proxy` (with `PAIGASUS_REQUIRE_DOCKER=1`).
- [ ] **Step 3: Implement** the modules and `main.rs` per the Interfaces.
- [ ] **Step 4: Run, expect PASS.** Also `cargo build -p paigasus-egress-proxy`, `cargo deny check`, `cargo machete rs`, `moon run repo:affected-smoke` (system `/bin/bash`, see Task 12).
- [ ] **Step 5: Write `egress-proxy.toml.example`** with the PR 1 keys only and a comment that PR 2 adds the egress keys. Commit `feat(rs): add a minimal egress-proxy sidecar that serves Seal (SMA-XXX-1)`.

### Task 6: Contracts — `CredentialService`, `egress_domains`, error reasons

**Files:**
- Modify: `contracts/proto/paigasus/agents/v1/agents.proto`, `contracts/proto/paigasus/common/v1/error.proto`, `contracts/buf.gen.yaml`
- Modify: `rs/crates/libs/paigasus-proto/src/error.rs` (the wire-reason list near line 286), `rs/crates/libs/paigasus-proto/src/lib.rs` (a hand-written `Debug` for `CredentialSecret`)
- Modify: `ts/packages/paigasus-sdk/src/errors/presentation.ts` (`PRESENTATION` is an exhaustive `Record`; `tsc` fails without the new reasons)
- Generated: `rs/crates/libs/paigasus-proto/src/generated/**`, `py/packages/paigasus-proto/src/paigasus_proto/generated/**`, `ts/packages/paigasus-proto/src/generated/**`
- Test: `rs/crates/libs/paigasus-proto/tests/agents_smoke.rs`

**Interfaces (proto, package `paigasus.agents.v1`):**
```proto
service CredentialService {
  rpc CreateCredential(CreateCredentialRequest) returns (CreateCredentialResponse);
  rpc GetCredential(GetCredentialRequest) returns (GetCredentialResponse);
  rpc ListCredentials(ListCredentialsRequest) returns (ListCredentialsResponse);
  rpc UpdateCredential(UpdateCredentialRequest) returns (UpdateCredentialResponse);
  rpc ReplaceCredentialSecret(ReplaceCredentialSecretRequest) returns (ReplaceCredentialSecretResponse);
  rpc DeleteCredential(DeleteCredentialRequest) returns (DeleteCredentialResponse);
}
message CredentialSecret { bytes value = 1; bytes client_secret = 2; }   // never returned
message HostPattern { string host = 1; uint32 port = 2; }
message CredentialBinding { repeated HostPattern hosts = 1; bool allow_wildcard = 2;
  repeated string allow_private_cidrs = 3; string upstream_ca_pem = 4; string placeholder_env = 5; }
enum HeaderFormat { HEADER_FORMAT_UNSPECIFIED = 0; HEADER_FORMAT_BEARER = 1; HEADER_FORMAT_RAW = 2; }
enum ClientAuth { CLIENT_AUTH_UNSPECIFIED = 0; CLIENT_AUTH_CLIENT_SECRET_BASIC = 1; CLIENT_AUTH_CLIENT_SECRET_POST = 2; }
message CredentialKind { oneof kind { StaticHeaderKind static_header = 1; BasicKind basic = 2;
  OAuthRefreshKind oauth_refresh = 3; OAuthClientCredentialsKind oauth_client_credentials = 4; } }
// StaticHeaderKind{header, format}; BasicKind{username}; OAuthRefreshKind{token_url, client_id,
// repeated scopes, client_auth}; OAuthClientCredentialsKind{… , optional string audience}
enum CredentialState { CREDENTIAL_STATE_UNSPECIFIED = 0; ACTIVE = 1; DISABLED = 2; NEEDS_REAUTHORIZATION = 3; UNREADABLE = 4; }  // prefixed CREDENTIAL_STATE_
message Credential { string credential_id = 1; string org_prn = 2; string principal_prn = 3; string name = 4;
  CredentialKind kind = 5; CredentialBinding binding = 6; CredentialState state = 7; int64 generation = 8;
  google.protobuf.Timestamp create_time = 9; string created_by = 10; google.protobuf.Timestamp update_time = 11; string updated_by = 12; }
CreateCredentialRequest { org_prn, principal_prn, name, kind, binding, secret }
GetCredentialRequest { credential_id }   ListCredentialsRequest { org_prn, optional string principal_prn, page_size, page_token }
UpdateCredentialRequest { credential_id, optional string name, optional CredentialState state }
ReplaceCredentialSecretRequest { credential_id, kind, binding, secret }   DeleteCredentialRequest { credential_id }
// Each response but Delete holds `Credential credential` (List: repeated + next_page_token).
message EgressDomains { repeated string domains = 1; }
// CreateAgentRequest: EgressDomains egress_domains = 7;  UpdateAgentRequest: EgressDomains egress_domains = 8;
// Agent: repeated string egress_domains = 12;
```
Error reasons (`error.proto`, shared range, "Emitted by the agent host (SMA-794)"):
| Enum | Wire | HTTP / gRPC |
|---|---|---|
| `ERROR_REASON_CREDENTIAL_CONFLICT = 921` | `credential-conflict` | 409 / `ALREADY_EXISTS`; metadata `field` = `name`, `hosts` or `placeholder_env` |
| `ERROR_REASON_CREDENTIAL_LIMIT_REACHED = 922` | `credential-limit-reached` | 409 / `FAILED_PRECONDITION` |
| `ERROR_REASON_INVALID_CREDENTIAL_FIELD = 923` | `invalid-credential-field` | 400 / `INVALID_ARGUMENT`; metadata `field` |
| `ERROR_REASON_CREDENTIAL_CHANGED = 924` | `credential-changed` | 409 / `ABORTED` |
| `ERROR_REASON_VAULT_UNAVAILABLE = 925` | `vault-unavailable` | 503 / `UNAVAILABLE` |

`buf.gen.yaml`, prost plugin `opt`: add `'skip_debug=.paigasus.agents.v1.CredentialSecret'` (no comma).

- [ ] **Step 1: Write the failing tests** in `tests/agents_smoke.rs`: `credential_secret_debug_is_redacted` — the `Debug` of `CredentialSecret`, `CreateCredentialRequest` and `ReplaceCredentialSecretRequest` with `value = b"s3cr3t-s3cr3t-s3cr3t"` contains `[REDACTED]` and not `s3cr3t` (bytes, base64 and the debug byte-list form `115, 51`). `every_new_reason_round_trips` for the five wire strings through `ErrorReason::from_wire_reason`.
- [ ] **Step 2: Edit the protos and `buf.gen.yaml`.** `buf format -w`, `buf lint` (in `contracts/`), then `moon run contracts:generate --force`.
- [ ] **Step 3: Verify `skip_debug`.** The generated `CredentialSecret` carries `#[prost(skip_debug)]` and no derived `Debug`. If the plugin v0.5.0 ignores the option: **stop and report to the coordinator** (a decision for the human; do not hand-edit generated code).
- [ ] **Step 4: Implement** `impl fmt::Debug for paigasus::agents::v1::CredentialSecret` in `lib.rs` (prints `CredentialSecret([REDACTED])`); add the five wire strings to `error.rs`; add the five reasons to `presentation.ts` (`'from-transport'` like `TARGET_NOT_ALLOWED`).
- [ ] **Step 5: Run, expect PASS:** `cargo nextest run -p paigasus-proto`, `moon run contracts:lint contracts:fmt contracts:breaking paigasus-sdk-ts:typecheck` (use the real project id from `ts/packages/paigasus-sdk/moon.yml`), `moon run ts:fmt`.
- [ ] **Step 6: Commit** the `.proto` files, `buf.gen.yaml`, the generated Rust, Python and TypeScript, and the hand edits: `feat(contracts): add the CredentialService and agent egress domains (SMA-XXX-1)`.

### Task 7: Migration m0012 and the Postgres credential store

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/persistence/migration/m0012_create_credential.rs`, `src/adapters/persistence/credential_store.rs`, `tests/credential_store_pg.rs`
- Modify: `src/adapters/persistence/migration/mod.rs`, `src/adapters/persistence/mod.rs`, `src/adapters/persistence/agent_registry.rs` (`egress_domains` in `agent_columns!`, `INSERT_AGENT_SQL`, `UPDATE_AGENT_SQL`, `row_to_agent`), `rs/crates/libs/paigasus-agent-host-core/src/registry.rs` (`AgentWrite.egress_domains: Option<Vec<String>>`, `AgentFields.egress_domains: Vec<String>`; `resolve` also receives the stored egress list, for example `resolve(self, base: &AgentFields)`, and keeps the stored value when `None`), every `AgentWrite { … }` literal site with `egress_domains: None` (38 literals): `src/adapters/grpc/agent_service.rs`, `src/adapters/http/agents/dto.rs`, `src/application/agents/tests.rs`, `tests/agent_registry_pg.rs`, `tests/worker_pool_pg.rs`, `tests/schema_pg.rs` (also the down-step counts), `tests/memory_pg.rs` and `tests/outbox_schema_pg.rs` (down-step counts), `rs/crates/libs/paigasus-egress-core/src/ports.rs`, `rs/crates/libs/paigasus-egress-core/src/lib.rs` (re-exports), `rs/crates/libs/paigasus-egress-core/Cargo.toml` (`chrono` for the record timestamps), `rs/.config/nextest.toml` (add `binary(credential_store_pg)` to the agent-host filter), agent-host `Cargo.toml` and `moon.yml` (`paigasus-egress-core` dep, `dependsOn`, upstreams). This task owns the field and every literal site, so clippy and the tests stay green; Task 10 only maps the proto and REST field into the existing slot.

**Interfaces:**
- `#[async_trait] pub trait CredentialVault: Send + Sync` — add it, and the row types below, to `paigasus-egress-core/src/ports.rs` in this task. Implement it as `PgCredentialStore::new(db: DatabaseConnection)`:
  - `async fn has_inbox(&self, org: Uuid, principal: Uuid) -> Result<bool, VaultError>`
  - `async fn create(&self, row: NewCredentialRow, max_per_principal: u32) -> Result<CredentialRecord, VaultError>`
  - `async fn get(&self, id: Uuid) -> Result<Option<CredentialRecord>, VaultError>`
  - `async fn list(&self, org: Uuid, principal: Option<Uuid>, after: Option<Uuid>, limit: u32) -> Result<Vec<CredentialRecord>, VaultError>` (order by `id`)
  - `async fn update(&self, id: Uuid, name: Option<&str>, state: Option<StateChange>, actor: &str) -> Result<CredentialRecord, VaultError>` with `pub struct StateChange { pub from: CredentialState, pub to: CredentialState }`. The `UPDATE` carries `AND state = $from`; no row → `VaultError::Changed`.
  - `async fn replace(&self, row: ReplaceCredentialRow, seen_generation: i64) -> Result<CredentialRecord, VaultError>`
  - `async fn delete(&self, id: Uuid) -> Result<bool, VaultError>`
  - `pub struct NewCredentialRow { pub id, org, principal: Uuid, pub name: String, pub kind: &'static str, pub display: DisplayColumns, pub sealed: SealedBlob, pub actor: String }` (generation 1); `ReplaceCredentialRow { id, display, sealed, actor }` (writes `generation = seen + 1`); `pub struct DisplayColumns { hosts: Vec<HostPattern>, allow_wildcard, token_url: Option<String>, scopes: Vec<String>, placeholder_env: Option<String>, allow_private_cidrs: Vec<IpNet> }`; `pub struct CredentialRecord { id, org, principal, name, kind: String, generation: i64, display: DisplayColumns, state: CredentialState, created_at, created_by, updated_at, updated_by }` (no blob); `pub enum VaultError { NameTaken, HostsOverlap, PlaceholderTaken, LimitReached, Changed, NotFound, Store(String) }`.
- SQL rules: `create` and `replace` run in one transaction: `SELECT pg_advisory_xact_lock(hashtextextended('credential:' || $1::text || ':' || $2::text, 0))` on (org, principal); then load `hosts`, `placeholder_env` of every credential of (org, principal) **in any state** (excluding `id` itself on replace); `paigasus_egress_core::find_overlap` → `HostsOverlap`; placeholder equal → `PlaceholderTaken`; on create a count ≥ limit → `LimitReached`; then the write. `replace`: `UPDATE … SET sealed, key_id, display columns, kind, state = CASE WHEN state = 'disabled' THEN 'disabled' ELSE 'active' END, generation = generation + 1, updated_* WHERE id = $1 AND generation = $seen` (no row → `Changed`; the state is computed in SQL, never from an earlier read, because a disable does not bump `generation`), and `DELETE FROM credential_token WHERE credential_id = $1` in the same transaction. `hosts` are stored as `host:port` text; `allow_private_cidrs` binds as `$n::text[]::cidr[]` and reads back `allow_private_cidrs::text[]`. A unique violation on `credential_org_principal_name` → `NameTaken`.
- m0012 DDL (sea-orm-migration with raw `UP`/`DOWN` arrays, as m0009):
  - `credential (id uuid PRIMARY KEY, org_id uuid NOT NULL, principal_id uuid NOT NULL, name text NOT NULL, kind text NOT NULL CHECK (kind IN ('static_header','basic','oauth_refresh','oauth_client_credentials')), generation bigint NOT NULL CHECK (generation >= 1), hosts text[] NOT NULL, allow_wildcard boolean NOT NULL, token_url text, scopes text[] NOT NULL DEFAULT '{}', placeholder_env text, allow_private_cidrs cidr[] NOT NULL DEFAULT '{}', state text NOT NULL CHECK (state IN ('active','disabled','needs_reauthorization','unreadable')), sealed bytea NOT NULL, key_id text NOT NULL, created_at timestamptz NOT NULL DEFAULT now(), created_by text NOT NULL, updated_at timestamptz NOT NULL DEFAULT now(), updated_by text NOT NULL, CONSTRAINT credential_org_principal_name UNIQUE (org_id, principal_id, name))`
  - `CREATE INDEX credential_org_principal ON credential (org_id, principal_id)`
  - `credential_token (credential_id uuid PRIMARY KEY REFERENCES credential(id) ON DELETE CASCADE, generation bigint NOT NULL, sealed bytea NOT NULL, key_id text NOT NULL, expires_at timestamptz NOT NULL, refreshed_at timestamptz NOT NULL, last_error text)`
  - `ALTER TABLE agent ADD COLUMN egress_domains text[] NOT NULL DEFAULT '{}'`
  - `DOWN`: drop the column, drop `credential_token`, drop `credential`.

- [ ] **Step 1: Write the failing tests** (`tests/credential_store_pg.rs`, `migrated_postgres()`, `insert_agent`/`insert_inbox` seeds): `create_get_list_round_trip`; `the_record_has_no_blob_and_the_display_columns`; `a_duplicate_name_is_name_taken`; `overlapping_hosts_in_any_state_are_refused` (the existing one `disabled`); `concurrent_overlapping_creates_store_one` (two `tokio::spawn` creates, exactly one `Ok`); `the_33rd_credential_is_refused` (limit 32); `a_duplicate_placeholder_is_refused`; `replace_increments_generation_and_deletes_the_token_row` (seed a `credential_token` row by SQL); `a_replace_with_a_stale_generation_is_refused` (`Changed`); `replace_keeps_a_disabled_state` (state stays `disabled`); `a_disable_between_read_and_replace_stays_disabled` (read the record `active`; `update` to `disabled`; then `replace` with the earlier `seen_generation`, which is still current because a disable does not bump it; the state after is `disabled`); `an_update_from_a_stale_state_is_changed` (`StateChange { from: active, … }` on a `disabled` row → `Changed`); `replace_resets_needs_reauthorization_to_active`; `delete_cascades_the_token_row`; `has_inbox_cases`. In `tests/agent_registry_pg.rs`: `egress_domains_default_to_empty_and_an_absent_update_keeps_them`. In `tests/schema_pg.rs`: `m0012_down_drops_the_tables_and_the_column` (after `down` of one step, `credential` and `credential_token` are gone and `agent.egress_domains` does not exist). In `migration/mod.rs` tests (or a new unit test in the crate): `the_sidecar_waits_for_the_last_migration` asserts `Migrator::migrations().last().map(|m| m.name()) == Some(paigasus_egress_core::control::REQUIRED_MIGRATION)` (a name list that merely contains it passes after a later m0013).
- [ ] **Step 1b: Fix the existing down tests.** With m0012 at the tip, add 1 to every hard-coded `Migrator::down(&db, Some(n))` step count and to its `expect` text: `tests/memory_pg.rs:405`, `tests/schema_pg.rs:167,320,356,436,515,598,762`, `tests/outbox_schema_pg.rs:151`. Find any other with `grep -rn 'Migrator::down' rs/crates/services/paigasus-agent-host/tests`.
- [ ] **Step 2: Run, expect FAIL:** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model -E 'binary(credential_store_pg) or binary(agent_registry_pg)'`.
- [ ] **Step 3: Implement** the migration, the store, the registry column. `replace` computes the state in SQL (`CASE`, see the SQL rules; spec §6.1), and `update` guards on `AND state = $from`.
- [ ] **Step 4: Run, expect PASS,** including the existing down tests from Step 1b and `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model -E 'binary(schema_pg) or binary(memory_pg) or binary(outbox_schema_pg) or binary(worker_pool_pg)'`, plus `cargo nextest run -p paigasus-agent-host --features test-model -E 'binary(docker_inventory)'`. Commit `feat(rs): add migration m0012 and the Postgres credential store (SMA-XXX-1)`.

### Task 8: Agent-host `[egress]` config and the sidecar `Sealer` client

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/src/config.rs` (`#[serde(default)] pub egress: Option<EgressConfig>`, `ConfigError` variants, `validate`), `agent-host.toml.example` (this task owns the commented `[egress]` block with every key and its default; Task 11 only edits its comments), agent-host `Cargo.toml` (`tokio-util` with `codec`), `src/adapters/mod.rs` (`pub mod egress;`), `tests/support/mod.rs` (`pub mod fake_sealer;`)
- Create: `src/adapters/egress/{mod.rs,sidecar_sealer.rs}`, `tests/support/fake_sealer.rs` (each item carries `#[allow(dead_code, reason = "…")]`, as the other helpers do, or every test binary that does not use it fails under `-D warnings`)

**Interfaces:**
- `pub struct EgressConfig { pub control_socket: PathBuf, #[serde(default)] pub allow_domains: Vec<String>, #[serde(default = "default_ports")] pub allowed_ports: Vec<u16> /* [443] */, #[serde(default)] pub allow_private_cidrs: Vec<String>, #[serde(default = "default_max")] pub max_credentials_per_principal: u32 /* 32, range 1..=1024 */, #[serde(default = "default_seal_timeout")] pub seal_timeout_secs: u64 /* 10, range 1..=60 */ }` with `pub fn limits(&self) -> OperatorLimits` and `pub fn domain_limit(&self) -> Vec<HostPattern>` (both after `validate`).
- `validate` errors: `EgressControlSocketRelative`, `EgressDomain(usize)` (index only), `EgressPorts`, `EgressPrivateCidr(usize)`, `EgressMaxCredentials`, `EgressSealTimeout`.
- `pub struct SidecarSealer { socket: PathBuf, timeout: Duration }`, `impl Sealer`. One connection per call; request id = a new UUID v4; the whole call (connect, write, read) runs under `tokio::time::timeout`. Connect error or timeout → `SealerError::Unavailable`; `error` reply → `SealerError::Refused("bad_request" | "seal_failed" | "internal")`; a reply with another id → `Unavailable`.
- `tests/support/fake_sealer.rs`: `pub struct FakeSealer { ring: KeyRing, pub calls: Mutex<Vec<CredentialAad>>, pub fail: AtomicBool }` implementing `Sealer` and `Unsealer` (tests open the stored blob to prove the binding).

- [ ] **Step 1: Write the failing tests.** `config.rs` (every name starts with `egress_`, so the run filter selects it): `egress_section_loads_with_defaults`, `egress_public_suffix_wildcard_in_allow_domains_is_refused`, `egress_empty_port_list_is_refused`, `egress_bad_private_cidr_is_refused`. `sidecar_sealer.rs` (the codec comes from `FRAME_LENGTH_BYTES` and `MAX_FRAME_BYTES` of `paigasus_egress_core::control`) unit tests with a `UnixListener` in a temp dir playing the sidecar: `a_seal_reply_maps_to_a_blob`; `an_error_reply_maps_to_refused`; `a_missing_socket_is_unavailable`; `a_silent_sidecar_times_out_as_vault_unavailable` (listener accepts and never answers; timeout 1 s; result `Unavailable` in under 2 s); `a_reply_with_another_id_is_unavailable`. Optional: one test that runs the client against `paigasus_egress_proxy::control::serve_control` (a dev-dependency), only if moon `dependsOn` and the A6 upstreams of `repo:affected-smoke` accept it; otherwise accept the residual (the shared constants cover the framing).
- [ ] **Step 2: Run, expect FAIL:** `cargo nextest run -p paigasus-agent-host --features test-model -E 'test(egress) or test(sealer)'`. The filter must select all nine new tests (list them with `--list`).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run, expect PASS** (also the merged `the_chart_golden_config_boots`). Commit `feat(rs): add the [egress] config and the sidecar Sealer client (SMA-XXX-1)`.

### Task 9: `CredentialAdmin` — validation, sealing and both authorization paths

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/application/credentials/{mod.rs,tests.rs}`
- Modify: `src/application/mod.rs`, `src/application/auth.rs` (`pub const MANAGE_CREDENTIALS_ACTION: &str = "ManageCredentials"; pub const READ_CREDENTIALS_ACTION: &str = "ReadCredentials";`, `pub(crate) fn is_root_scoped(caller: &Caller) -> bool`), `src/application/agents/error.rs` (`AdminError` variants), `src/adapters/http/agents/error.rs` (`AgentApiError::parts` for the new variants; extend `every_agent_api_code_is_in_the_registry`), `src/adapters/grpc/status.rs` (`code_of` arms per the Task 6 table)

**Interfaces:**
- Consumes: `CredentialVault`, `Sealer`, `validate_draft`, `validate_name`, `SealedCredential`, `CredentialAad` (Tasks 3, 4, 7); `authorize_org`, `check_bind`, `may_act_in_org`, `Caller` (`application/auth.rs`).
- Produces: `pub struct CredentialAdmin { iam: Arc<dyn Iam>, vault: Arc<dyn CredentialVault>, sealer: Arc<dyn Sealer>, limits: OperatorLimits }` with `new(...)` and:
  - `create(&self, caller: &Caller, org: Uuid, principal: PrincipalId, draft: CredentialDraft) -> Result<CredentialRecord, AdminError>`
  - `get(&self, caller: &Caller, id: Uuid) -> Result<CredentialRecord, AdminError>`
  - `list(&self, caller: &Caller, org: Uuid, principal: Option<PrincipalId>, page: PageRequest) -> Result<Page<CredentialRecord>, AdminError>`
  - `update(&self, caller: &Caller, id: Uuid, name: Option<String>, state: Option<CredentialState>) -> Result<CredentialRecord, AdminError>`
  - `replace(&self, caller: &Caller, id: Uuid, draft: ReplaceDraft) -> Result<CredentialRecord, AdminError>` with `pub struct ReplaceDraft { pub kind: CredentialKind, pub binding: Binding, pub secret: CredentialSecret }` (validated as a `CredentialDraft` with the stored name)
  - `delete(&self, caller: &Caller, id: Uuid) -> Result<(), AdminError>`
- New `AdminError` variants: `CredentialConflict(&'static str)`, `CredentialLimit`, `InvalidCredentialField(&'static str)`, `CredentialChanged`, `VaultUnavailable`.
- Access rule (`fn access(&self, caller, org, principal, op: Op, sets_private_cidrs: bool) -> Result<Path, AdminError>`):
  1. **Owner path** when all hold: `!sets_private_cidrs`, `!is_root_scoped(caller)`, `caller.principal == principal`, `may_act_in_org(caller, org)`, `vault.has_inbox(org, principal)`. It allows every op.
  2. Else **admin path**: reads → `authorize_org(READ_CREDENTIALS_ACTION)`; writes → `authorize_org(MANAGE_CREDENTIALS_ACTION)`, then `check_bind(caller, org, principal)` for create, replace, delete, and update to `active`. Update to `disabled` (and a rename) needs `ManageCredentials` only.
  3. `sets_private_cidrs` on the owner-only caller → `Forbidden`.
- Write order (spec §6.6): authorize → `validate_draft` (→ `InvalidCredentialField`) → id = UUID v7, generation (1, or `record.generation + 1`) → `sealer.seal(CredentialAad{…}, SealedCredential{…}.to_plaintext())` (no transaction open) → `vault.create`/`replace`. `SealerError::Unavailable` → `VaultUnavailable`; `Refused` → `Internal` (logged with the code only). `VaultError` maps: `NameTaken` → `CredentialConflict("name")`, `HostsOverlap` → `CredentialConflict("hosts")`, `PlaceholderTaken` → `CredentialConflict("placeholder_env")`, `LimitReached` → `CredentialLimit`, `Changed` → `CredentialChanged`, `NotFound` → `NotFound`, `Store` → `StoreUnavailable`.
- State rule for `update` (spec §6.1, §6.6): only `active` ↔ `disabled`. Target `disabled` only from `active`; target `active` only from `disabled`; every other source or target → `InvalidCredentialField("state")`. `needs_reauthorization` and `unreadable` leave only through `replace` ("use ReplaceCredentialSecret"). `update` loads the record, checks the transition against `record.state`, and passes `StateChange { from: record.state, to }` to the vault; `VaultError::Changed` → `CredentialChanged`.
- By-id ops load the record first. No row → `deny_unknown(iam, caller, READ_CREDENTIALS_ACTION)` for `get`, `deny_unknown(iam, caller, MANAGE_CREDENTIALS_ACTION)` for `update`, `replace` and `delete` (the house rule of `application/agents/mod.rs`, so a missing id and a refused id look the same and no caller can learn which ids exist). `NotFound` stays only for a row that disappears after the access check (for example a delete that races).

- [ ] **Step 1: Write the failing tests** (`tests.rs`, with `FakeIam`-style in-crate fakes like `application/delivery/tests.rs`, an in-memory `CredentialVault` fake, and an in-crate `KeyRing`-backed fake `Sealer`):
  - `the_owner_creates_its_own_credential_without_iam_actions`
  - `the_owner_cannot_set_private_cidrs` (`Forbidden`)
  - `an_admin_owner_with_private_cidrs_uses_the_admin_path` (IAM allows `ManageCredentials` and the bind → `Ok`). Preconditions: the caller's principal equals the target, `may_act_in_org` is true and the fake vault has the inbox, so only `sets_private_cidrs` keeps the caller off the owner path.
  - `a_root_scoped_key_never_uses_the_owner_path` (the admin path runs; IAM refuses → `Forbidden`). Preconditions: the caller's principal equals the target, `may_act_in_org` is true, the fake vault has the inbox and `sets_private_cidrs` is false, so only `is_root_scoped` keeps the caller off the owner path. Negative control: remove the `is_root_scoped` call and this test must fail.
  - `the_owner_path_needs_an_inbox_in_the_org`
  - `an_admin_create_needs_the_bind_check` (bind `false` → `Forbidden`)
  - `an_admin_disable_needs_only_manage_credentials` (bind not called)
  - `an_admin_enable_needs_the_bind_check`
  - `org_admin_reads_but_cannot_write` (IAM allows only `ReadCredentials`)
  - `the_sealed_blob_holds_the_whole_binding_and_opens_only_with_its_aad` (open with the fake ring: `hosts`, `allow_wildcard`, `placeholder_env` equal the request; another generation → `AuthFailed`)
  - `replace_seals_with_the_next_generation`
  - `validation_errors_name_the_field_only` (the error text has no request value)
  - `a_sealer_outage_is_vault_unavailable_and_writes_nothing`
  - `state_transitions`: the full 4×4 table of (stored state → target state) through `update`. Only `active → disabled` and `disabled → active` give `Ok`; the other 14 cells (including the 4 same-state cells) give `InvalidCredentialField("state")` and write nothing.
  - `an_unknown_id_is_permission_denied_like_a_refused_id`: for `get`, `update`, `replace` and `delete`, an id with no row gives the same `AdminError::Forbidden` as an id whose access the IAM refuses. The fake IAM records the action asked: `ReadCredentials` for `get`, `ManageCredentials` for the others.
  - `an_update_from_a_stale_state_is_credential_changed` (the fake vault returns `Changed` → `CredentialChanged`).
- [ ] **Step 2: Run, expect FAIL:** `cargo nextest run -p paigasus-agent-host --features test-model -E 'test(credentials::)'`.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run, expect PASS** (also `every_agent_api_code_is_in_the_registry`, `moon run repo:error-code-single-site`). Commit `feat(rs): add CredentialAdmin with the owner and admin paths (SMA-XXX-1)`.

### Task 10: gRPC `CredentialService`, boot wiring, and `egress_domains` on agents

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/grpc/credential_service.rs`, `tests/credentials_grpc.rs`
- Modify: `src/adapters/grpc/mod.rs`, `src/main.rs` (build `SidecarSealer`, `PgCredentialStore`, `CredentialAdmin` only when `config.egress` is `Some`; `Server::builder()….add_optional_service(credential_service)`), `src/adapters/grpc/agent_service.rs` (map the proto `egress_domains` into the `AgentWrite.egress_domains` slot that Task 7 added, on create and update, and into the `Agent` answer), `src/adapters/http/agents/dto.rs` (`#[serde(default)] pub egress_domains: Option<Vec<String>>` on `CreateBody` and `UpdateBody`, mapped into the same slot; the REST agent answer gets `egress_domains`), `src/application/agents/mod.rs` (validate `egress_domains` against `[egress].allow_domains`), `tests/agents_grpc.rs`, `tests/agents_http.rs`, `rs/.config/nextest.toml` (add `binary(credentials_grpc)` to the agent-host Docker filter; `docker_inventory` checks it)

**Interfaces:**
- `pub type CredentialGrpcSlot = GrpcSlot<CredentialAdmin>;` with `impl GrpcAdmin for CredentialAdmin { const SERVICE: &'static str = "CredentialService"; fn iam(&self) -> &Arc<dyn Iam> }` and `#[tonic::async_trait] impl CredentialService for CredentialGrpcSlot`, each RPC through `self.call("<Rpc>", request, …)`.
- Conversion: `fn draft_from_pb(kind, binding, secret) -> Result<(CredentialKind, Binding, CredentialSecret), AdminError>` (a missing `kind`/`binding`/`secret`, an `UNSPECIFIED` enum, a bad CIDR, a bad port → `InvalidCredentialField(<field>)`). `draft_from_pb` has no `OperatorLimits`: it builds each host with `parse_host_pattern(host, port, &HostRules { allow_wildcard: true, allowed_ports: &[port] })` (syntax only, any `HostError` → `InvalidCredentialField("hosts")`), and `CredentialAdmin` re-checks PSL, `allow_wildcard` and `allowed_ports` in `validate_draft` (Task 3); the `CredentialSecret` bytes move into `Zeroizing` at once. `fn credential_to_pb(&CredentialRecord) -> pb::Credential` (no secret field exists).
- `AgentAdmin` gets `egress: Option<Vec<HostPattern>>` (the `[egress].allow_domains` limit). Rule: each entry → `parse_domain_pattern` and `covered_by(limit)`; any entry with `egress` `None` → `InvalidField("egress_domains")` (`INVALID_AGENT_FIELD`, metadata `field=egress_domains`); at most 64 entries; duplicates refused.

- [ ] **Step 1: Write the failing tests.**
  - `tests/credentials_grpc.rs` (Postgres, `FakeIam`, the Task 8 `FakeSealer`, a tonic server on `127.0.0.1:0` like `tests/delivery_grpc.rs`): `create_then_get_returns_metadata_and_no_secret` (the response `Debug` has no secret bytes, and the prost-encoded bytes of the Create, Get and List responses contain neither the secret bytes nor their base64; this guards a future field that carries a secret); `list_filters_by_principal`; `replace_changes_the_generation`; `delete_then_get_is_permission_denied` (`Code::PermissionDenied`); `an_id_that_never_existed_is_permission_denied` (the same code as the deleted id, so no caller can learn which ids exist); `a_public_suffix_wildcard_host_is_invalid_argument_with_field_hosts` (`*.com` with `allow_wildcard = true`); `a_bad_header_name_is_invalid_argument_with_field_header`; `the_service_is_unimplemented_without_an_egress_section` (`Code::Unimplemented`).
  - `tests/agents_grpc.rs`: `egress_domains_round_trip_and_an_absent_update_keeps_them`; `an_egress_domain_outside_the_operator_list_is_invalid_argument`.
  - `tests/agents_http.rs`: `update_body_egress_domains_presence_semantics` (absent keeps, `[]` clears).
- [ ] **Step 2: Run, expect FAIL:** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model -E 'binary(credentials_grpc) or binary(agents_grpc) or binary(agents_http)'`.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run, expect PASS,** then the whole crate: `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model`. Commit `feat(rs): serve the CredentialService and agent egress domains (SMA-XXX-1)`.

### Task 11: Documentation

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/README.md` (a `## Credentials` section: the RPCs, the two paths, the actions, `[egress]` keys, "TLS at a mesh or an ingress before `CredentialService` is exposed outside the pod", the API rule that every name under a wildcard base must belong to the credential issuer, and the spec §10.4 rule "every future HTTP tool or MCP client uses the sidecar and never reads a credential"; a `#### m0012` rollback subsection under `### Rollback`; `egress_domains` under `## Agent API`)
- Modify: `rs/crates/services/paigasus-agent-host/CHANGELOG.md`, `agent-host.toml.example` (comments only; Task 8 owns the `[egress]` block and its keys)
- Modify: the Docker test file that holds the m0008, m0009 and m0011 README rollback tests (find it with `grep -rn 'the_manual_rollback_of_m0011' rs/crates/services/paigasus-agent-host/tests`; add `the_manual_rollback_of_m0012_in_the_readme_works` there)
- Create: `rs/crates/services/paigasus-egress-proxy/README.md` (purpose, PR 1 scope, config keys, the uid rules, `head -c 32 /dev/urandom > kek.bin`, the key id command `sha256sum kek.bin | cut -c1-16`)

- [ ] **Step 1: Write the docs.** STE style: short sentences, active voice. First write the failing test `the_manual_rollback_of_m0012_in_the_readme_works`: it extracts the SQL of the `#### m0012` subsection from the README, runs it against a migrated Postgres, and asserts that `credential`, `credential_token` and `agent.egress_domains` are gone (copy the m0011 test).
- [ ] **Step 2: Run** `PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run -p paigasus-agent-host --profile agent-host --features test-model -E 'test(the_manual_rollback_of_m0012_in_the_readme_works)'`, and `moon run repo:actionlint` only if a workflow changed (it did not). Commit `docs(rs): document the credential vault and the egress-proxy sidecar (SMA-XXX-1)`.

### Task 12: The full gate graph

- [ ] **Step 1: Run the CI target list** from the root `CLAUDE.md` `ci-targets` block, from the repo root, with the proto shims first in `PATH`:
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
  Expected: every task passes.
- [ ] **Step 2: Bash-version caveat (this development Mac only).** No single local bash runs every gate. Run `moon ci` with system `/bin/bash` 3.2 first in `PATH` (a bash-only shim dir, see memory "affected-smoke hang"). Then re-run the bash-4+ gates directly with `/opt/homebrew/bin/bash`: `ci/ruff/run.sh`, `ci/next-public/run.sh`, `ci/publish-metadata/run.sh`, `ci/version-lockstep/run.sh`, and both halves of `repo:nats-permissions` (`/opt/homebrew/bin/bash ops/nats/check-subjects.sh`, then its nextest half). `repo:actionlint` gives a local verdict only when its pipe preflight reports at least 8192 bytes; otherwise run the bash-5 gates in a Linux container (memory "small pipe"). Read a `mapfile`/`declare -A`/`local -n` failure under 3.2 as a bash artifact, not a finding.
- [ ] **Step 3: Diagnose** any red with the root `CLAUDE.md` procedure (Step 0: copy `.moon/cache/ciReport.json` and the task state dir before a re-run).
- [ ] **Step 4: Codegen drift.** `moon run contracts:generate --force && git status --porcelain` is empty.

---

## Spec deltas

1. **Origin/main moved.** SMA-911 (on `origin/main`, not on this branch) deploys the agent host with the Helm chart. Spec N3 says the chart does not. PR 1 needs no chart change (`[egress]` is optional and `configToml` is raw TOML), but PR 3's pod section must use the chart. Task 0 merges `origin/main`.
2. **Presence semantics.** Spec §7.4 says "a wrapper message … the same as `context`". `context` is a message field (`ContextPolicy`, `agents.proto:141`) with `optional` members, not a wrapper. `egress_domains` gets a real wrapper, `EgressDomains`, because a `repeated` field has no presence.
3. **Line references.** `UpdateAgentRequest` is near `agents.proto:190`, not 197-207. `UpdateBody` is at `dto.rs:33-48`, not 44-57. The owner rule is `DeliveryAdmin::access`, `application/delivery/mod.rs:260-271`. `holder_prefix` is `pool.rs:35-39`.
4. **Root-scoped keys.** The delivery owner path does **not** exclude a Root-scoped key; `may_act_in_org` returns true for it in every org. The spec requires the exclusion for credentials, so Task 9 adds `is_root_scoped`. The delivery path keeps its behaviour.
5. **`max_credentials_per_principal`.** The spec names it `vault.max_credentials_per_principal` (a sidecar key), but only the API enforces it. The plan puts it in the agent host's `[egress]`. Name this delta in the PR description (F19).
6. **Sidecar env prefix.** The spec writes `EGRESS_PROXY__…`. The agent host uses `Env::prefixed("AGENT_HOST_").split("__")`, so the sidecar uses `EGRESS_PROXY_` with `__` as the nesting separator (`EGRESS_PROXY_VAULT__PRIMARY_KEY_ID`). Name this delta in the PR description (F19).
7. **`skip_debug`.** No prost option other than `message_attribute` is in use today, and nobody has checked that `neoeinstein-prost` v0.5.0 honours `skip_debug`. Task 6 Step 3 verifies it and stops if it does not.
8. **Error reasons.** The spec names no reasons. The plan adds five (921-925). Each touches `error.proto`, `paigasus-proto/src/error.rs`, the exhaustive TS `PRESENTATION` record, and the generated code.
9. **PSL source (B3).** A vendored `public_suffix_list.dat` (MPL-2.0) with `include_str!`, not a crate. No crate in the lock gives "any rule below a base".
10. **Control JSON shape (B4)** is fixed in Task 4. Request ids are strings.
11. **No PR 1 metrics.** Spec §8.10 has no `Seal` metric. The sidecar `/metrics` serves the recorder only; `names.rs` does not change.
12. **No agent-host `paigasus-test-docker` Postgres helper exists** in that crate; Postgres comes from `testcontainers-modules` through `tests/support/inbox.rs::migrated_postgres()`.

## Decisions for the human

- D1. Removed. Spec §6.1 and §6.6 decide the `UpdateCredential` state rule: only `active` ↔ `disabled` (Task 9). The numbers D2-D6 stay.
- D2. The owner who sets `allow_private_cidrs` goes to the admin path (not a refusal), so an `agent_admin` can set it on its own credential (Task 9).
- D3. At most 64 `egress_domains` per agent (the spec has no limit).
- D4. Credential ids are UUID strings (`credential_id`), not PRNs; agents use PRNs.
- D5. The sidecar gets one Docker-backed test (`migration_wait_pg`) and its own `docker_preflight` canary in PR 1.
- D6. If `skip_debug` does not work with the pinned plugin: a plugin bump, a `message_attribute` workaround, or a domain-only secret type.

## Pre-flight rulings

The pre-flight scan found 19 findings. The coordinator accepted all of them. Each ruling is now in the task that owns it.

- F1: each dependency is added in the task that first uses it. Tasks 0, 2, 3, 4. (`serde` is in Task 2 because `HostPattern` needs serde, F4. `uuid` and `serde_json` move to Task 4, their first use.)
- F2: a by-id operation with no row returns `deny_unknown`, so an unknown id gives `PermissionDenied`. Tasks 9, 10.
- F3: `FromStr` checks syntax only; `validate_draft` re-runs the host rules; `draft_from_pb` builds hosts with `parse_host_pattern`. Tasks 2, 3, 10.
- F4: serde for `HostPattern`, `Binding`, the kinds and `IpNet`. Tasks 2, 3, 4.
- F5: Task 7 owns `egress_domains` on `AgentWrite`, every literal site and `resolve`. Tasks 7, 10.
- F6: `UpdateCredential` moves only `active` ↔ `disabled`; D1 is removed. Tasks 9, Decisions.
- F7: the replace state is computed in SQL; the update guards on `state = $from`; Review Focus 4 names the new test. Tasks 7, 9, Review Focus.
- F8: down-step counts plus 1; the m0012 down test; the README rollback test. Tasks 7, 11.
- F9: the migration guard test asserts the last migration. Task 7.
- F10: the config tests are named `egress_…` so the run filter selects them. Task 8.
- F11: the frame constants live in `paigasus-egress-core::control`, and both sides use them. Tasks 4, 5, 8.
- F12: file lists and dependencies completed. Tasks 3, 5, 7, 8, and Task 0 (`nix` `user` feature).
- F13: Task 8 owns the `[egress]` block in `agent-host.toml.example`; Task 11 edits comments only. Tasks 8, 11.
- F14: the owner-path bypass tests state their preconditions and a negative control. Task 9.
- F15: the PSL file lives at `src/psl/public_suffix_list.dat`, inside the upstream glob. Task 2.
- F16: the PSL check order is `PublicSuffixBase`, then `RuleBelowBase`; the implementer reports a mismatch. Task 2.
- F17: bad JSON gets `bad_request` with an empty id; an oversized frame closes with no answer. Task 5.
- F18: the gRPC test also asserts that the encoded responses hold no secret bytes. Task 10.
- F19: spec deltas 5 and 6 are accepted and named in the PR description. Spec deltas.
