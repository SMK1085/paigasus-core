# SMA-1064 Agent Host gRPC TLS Implementation Plan

**Goal:** The gRPC listener of the agent host can serve TLS. The default is plain text.

**Architecture:** The TLS listener code of IAM (SMA-972) moves to `paigasus_tls::listener`, behind the Cargo feature `listener`. The code takes the metric names from a marker type. So each service keeps its own metric families. IAM keeps a thin module with the old paths, so its listener tests do not change. The agent host uses the library for the optional `[grpc_tls]` section.

**Tech Stack:** Rust (tonic, rustls, tokio-rustls), Helm, Next.js consoles (zod), Prometheus rules.

**Issue:** SMA-1064. No separate spec. The part 1 spec of the external agents (SMA-1038) needs an `https://` address of the agent host.

## Review focus

1. A `[grpc_tls]` section that is wrong must stop the start. It must never give a plain-text listener.
2. No error and no log line holds the content of a key file or a certificate file.
3. With TLS off, the serve path of the agent host and the render of the chart do not change.
4. A console pod never gets `tls.key`.
5. The marker `paigasus-agent-egress` has the same effect with TLS and without it.

## Tasks

- [ ] **1. The library.** Move `accept.rs`, `load.rs` and `reload.rs` to `rs/crates/libs/paigasus-tls/src/listener/`. Add the trait `ListenerMetrics`. Keep `paigasus-iam/tests/grpc_tls.rs` and `main.rs` of IAM unchanged.
- [ ] **2. The agent host.** `[grpc_tls]` with `cert_path` and `key_path`. The certificate loads before the database connection. Three metric families `agent_host_grpc_tls_*`, two alerts and their rule tests.
- [ ] **3. The consoles.** `PAIGASUS_AGENTS_GRPC_CA_PATH` in gateway-console and agents-console. The end-to-end tests of agents-console run against a TLS agent host.
- [ ] **4. The chart.** `agentHost.grpcTls` with the shape and the refusals of `zones.iam.backend.grpcTls`. The two blocks share `templates/_grpc-tls.tpl`. A golden case, the rows H1 to H10 of `tests/ca-bundle.sh`, and refusal R12. The kind job turns the value on in phase A.
- [ ] **5. The documents.** The READMEs of the agent host, the chart and the two consoles. `RUNBOOK-agent-host.md` and `RUNBOOK-chart.md` § 14.

## The callers of the port

| Caller | With TLS on |
| -- | -- |
| gateway-console, agents-console | `https://` in `PAIGASUS_AGENTS_GRPC_URL`, and the CA in `PAIGASUS_AGENTS_GRPC_CA_PATH` |
| Image smoke, dev stack | They use plain text. No change |
| Health probes, ServiceMonitor, discovery | They use the HTTP port. No change |
| Egress sidecar | It connects only to `https` upstreams. With TLS on, a policy can let an agent reach the port. The marker check still refuses each RPC that is not on the read list |

## Out of scope

mTLS, TLS on the HTTP port of the agent host, and a NetworkPolicy for the agent host.
