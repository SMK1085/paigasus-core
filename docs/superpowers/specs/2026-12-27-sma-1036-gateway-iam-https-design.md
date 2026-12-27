# SMA-1036: the gateway refuses a plain-text IAM address in TLS mode

Status: draft for approval. Issue: SMA-1036. Related: SMA-972 (merged, PR 731).

## 1. Problem

`iam.tls` of the gateway has the mode `tls` by default. The gateway accepts `iam.grpc_addr = "http://…"`
in that mode. tonic 0.14.11 takes the transport from the URI scheme
(`transport/channel/service/connector.rs`: `is_https`). For `http` it ignores the TLS config and
connects in plain text. The link carries raw API keys and user OIDC tokens. The gateway gives no error
and no warning.

This comes from reading the code. Nobody reproduced it in a running gateway.

## 2. Goal

The gateway does not start when `iam.tls` has the mode `tls` and `iam.grpc_addr` does not start with
`https://`. The error tells the operator what to change.

## 3. Not in scope

- A new mode for plain text on a host that is not loopback (for example, inside a service mesh). The
  gateway refuses such a setup after this change. The agent host refuses it today.
- `https://` with `loopback_insecure`. tonic refuses that connection, so nothing goes out in plain text.
- The agent host. It has the check (`ConfigError::IamTlsNeedsHttps`).
- A shared crate for the two checks. The two services have separate config types.
- The chart templates. The chart does not deploy the gateway backend.

## 4. Approaches

| Approach | Trade-off |
| -- | -- |
| **A. A check in `GatewayConfig::validate` (chosen)** | The gateway stops at start, before it opens a listener or a connection. It is next to the `loopback_insecure` check and equals the agent host |
| B. A check in `build_channel` | It covers a caller that skips `validate`. But `serve` is the only production path to `build_channel`, and it validates first. The error comes later in the boot, and `IamError` is not a config error |
| C. A warning only | An existing gateway still starts, but the keys still go out in plain text. The issue asks for a refusal |

## 5. Design

### 5.1 The check

In `rs/crates/services/paigasus-gateway/src/config.rs`, directly after the `loopback_insecure` check:

- Condition: the mode is `Tls`, and the first 8 bytes of `grpc_addr` are not `https://`, compared
  without case. Use `get(..8)`, as the agent host does. It cannot panic on a short or non-ASCII value.
- It applies to loopback addresses too. A local plain-text IAM needs `loopback_insecure`.
- It refuses an address with no scheme (`iam.internal:9090`), an empty value, and a value with leading
  white space.
- An accepted upper-case scheme does use TLS: `http::Uri` parses `HTTPS://` as the scheme `https`.

The error text:

> iam.tls mode = "tls" requires iam.grpc_addr to start with https:// — with any other scheme the link
> carries raw API keys in the clear (D8). Use an https:// address, or set iam.tls mode =
> "loopback_insecure" when IAM is on a loopback host

The message does not repeat the address, because the address can hold user info.

Update the doc comments of `validate` and `IamTlsConfig`, so that they name both rules.

### 5.2 Tests

Unit tests in `config.rs`. Each test reads TOML through `GatewayConfig::figment()`, so it also covers the
default mode.

| `grpc_addr` | mode | Result |
| -- | -- | -- |
| `http://iam.internal:9090`, `HTTP://iam.internal:9090`, `iam.internal:9090`, empty, ` https://iam.internal:9090` | `tls` | refused |
| `http://127.0.0.1:9090`, `http://localhost:9090` | `tls` | refused |
| `http://iam.internal:9090` | no `[iam.tls]` section | refused |
| `https://iam.internal:9090`, `HTTPS://iam.internal:9090`, `https://127.0.0.1:9090` | `tls` | accepted |
| `http://127.0.0.1:9090`, `http://localhost:9090` | `loopback_insecure` | accepted (tests exist) |

A refused row asserts that the error names `iam.tls` and `iam.grpc_addr`, and that it is not another
error of `validate`. One row has user info in the address and asserts that the message does not contain
it. The accepted rows use a config that is otherwise complete, so `validate` returns `Ok`.

### 5.3 Configs and fixtures (checked)

| Place | Result |
| -- | -- |
| `gateway.toml.example` | The default is `https://127.0.0.1:9090`. No wrong value. Add the new rule to the comment of `[iam.tls]` |
| Gateway integration tests, `auth.rs`, `http/mod.rs`, `iam/client.rs` | `http://` only with `LoopbackInsecure`. No change |
| `ts/apps/gateway-console/tests/e2e/support/gateway-process.ts` | `loopback_insecure`. No change |
| `ci/images/run.sh` (gateway) | Sets no address, so it uses the `https` default. No change |
| `charts/paigasus`, `ci/kind` | They configure no gateway backend. No change |

### 5.4 Documents

- `docs/ops/RUNBOOK-chart.md`, step 3 item 3: replace the warning. New text: from the first gateway
  version after 0.8.0, the gateway does not start with another scheme in the mode `tls`. Version 0.8.0
  and older versions accept `http://` and send the credentials in plain text.
- The table "If a check fails" of the same runbook: a new row for a gateway that exits at start with
  this error.
- `rs/crates/services/paigasus-gateway/CHANGELOG.md`: a new `## [Unreleased]` section, with
  `### Changed`, a **Breaking** entry, and the correction for the operator.

## 6. Compatibility

A gateway with this combination does not start after the upgrade. In a rolling update the new pod
fails and the old pod continues, so the plain-text link stays until the operator corrects it. Three
corrections exist:

1. IAM serves TLS (SMA-972) or has a TLS proxy: use the `https://` address.
2. IAM is on the same host: set `mode = "loopback_insecure"`.
3. IAM is plain text on another host: turn TLS on in IAM first.

The commit and the PR title use `fix(rs)!:`, as PR 691 did for a breaking gateway change. The version
bump is part of the next release PR, not of this one. The homelab gateway needs a check of its
`iam.grpc_addr` before that release goes there.

## 7. Verification

- The new tests fail before the check exists and pass after it.
- `cargo nextest run -p paigasus-gateway`, `cargo clippy` and `cargo fmt --check` pass.
- Start the built gateway one time with `http://127.0.0.1:9090` and no `[iam.tls]`: it exits with a
  non-zero code and prints the error.
