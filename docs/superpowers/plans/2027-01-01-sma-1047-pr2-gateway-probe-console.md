# SMA-1047 PR 2: Gateway Health Probe and Console Status Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The gateway probes each external agent that the agent host gives to it, and it reports the results. It also reports whether an agent accepted or refused the credential at a real call. `agents-console` shows one status for each agent, with the time of the last check.

**Architecture:** A worker in the gateway claims only as many agents as it has free probe places. It sends one guarded `GET` for each agent. Probe results and call results go through one bounded channel to one report task. The two tasks run outside the server set, so a defect in them does not stop the gateway. The console calculates one status from the two stored facts.

**Tech Stack:** Rust (tokio, reqwest 0.13, tonic, metrics), Next.js App Router, React 19, TypeScript, vitest, Playwright, Moon.

**Spec:** `docs/superpowers/specs/2027-01-01-sma-1047-agent-health-probe-design.md`, sections 6 to 12 (gateway and console rows).

**When to start:** Pull request 2 starts from `main` **after pull request 1 is merged**. This plan was written on 2027-01-01, before pull request 1 was built, from a reading of the code at `25c42ae23`. Nobody ran the code of this plan. The names of the contract come from spec section 5.2, and they agree with the plan of pull request 1. The merged code can differ. **Do Task 1 first.** It corrects this plan.

## Global Constraints

- Make a new worktree and the branch `feature/sma-1047-agent-probe-gateway` from `main`. Provision it as the root `CLAUDE.md` says (`proto install`, `pnpm -C ts install`, `uv sync` in `py/`, `cargo fetch` in `rs/`).
- Put `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"` before each command.
- Each new source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Each commit compiles and passes `cargo clippy --workspace --all-targets -- -D warnings`. Dead code is an error.
- A probe is a `GET` only. It has no credential, no cookie and no header of a caller. It follows no redirect.
- No log line, metric label or error holds a URL, a path, an address or a credential. No metric label holds an org or an agent.
- Values: `max_parallel` 16 (1 to 64); `timeout_ms` 5000 (500 to 30000); tick 15 s; first delay 0 to 15 s; claim size `min(50, free places)`; report at 100 entries or 1 s after the first entry; channel 256; holdback 60 s, keyed by (agent, `route_generation`), at most 10 000 entries; pause 300 s after `UNIMPLEMENTED`; `user-agent` `paigasus-gateway-probe`.
- Commits: conventional, with a workspace scope. Each message ends with `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`.
- Write each text, comment and document in Simplified Technical English.
- Do not plan or change the agent host. A defect there is a separate pull request.

## Review Focus

1. **A fault of the gateway is stored as "not reachable".** "Not ready" and `holds_back` must give no report. Tests: Task 4 `a_gateway_that_is_not_ready_gives_no_result`, Task 10 `a_gateway_that_is_not_ready_makes_no_claim`.
2. **The probe and the call have different address rules.** One function must serve the two. Test: Task 4 `a_probe_is_refused_exactly_when_a_call_is_refused`.
3. **A credential report wakes or ends open streams.** The "route changed" compare must leave the new field out. Test: Task 3 `a_new_credential_result_gives_no_change_signal`.
4. **The worker holds rows that it does not probe, or it probes one at a time.** Tests: Task 7 `a_full_claim_is_followed_when_a_place_is_free`, Task 10 `the_number_of_open_probes_is_exactly_max_parallel`.
5. **The holdback hides a real change.** The sequence accepted, refused, accepted must give a report for each change, also while the cached route is old. Test: Task 8 `a_different_value_goes_out_also_when_the_route_is_old`.

## Decisions of this plan

The spec leaves these points to the builder. They are decided here.

| # | Decision |
|---|---|
| P1 | The probe types and the two ports are in a new file `src/domain/agent_probe.rs`. `CredentialResult` is in `src/domain/agent_routes.rs`, because the route holds it. |
| P2 | The report code is in `src/application/agent_reports.rs`. The worker is in `src/application/agent_probe.rs`. Each file has one job. |
| P3 | `AgentClients` is built one time, in `build_agents`, and is shared as `Arc<AgentClients>`. The proxy and the worker use the same clients. |
| P4 | `reqwest::Error::is_dns()` exists in 0.13.5, and it is also true for a refusal by the resolver. So the order of the checks is: refused, timeout, DNS, TLS, connect. The TLS check looks for a `rustls::Error` in the error chain. |
| P5 | An end of the connect time limit (`connect_timeout_ms`) is `TIMEOUT`, not `CONNECT`. |
| P6 | A probe keeps its place until its report is in the channel. So a full channel slows the worker and loses nothing. |
| P7 | The next tick is 15 s after the start of the last claim. A tick with no free place waits for a place. |
| P8 | A full claim in which no row can be probed waits for the tick. Else a defect of the host makes a loop with no pause. |
| P9 | `claim_secs` has one use: the warning. The worker stops no probe because of it. The fence of the agent host decides about a late result. |
| P10 | `not_ready` and `host_unimplemented` of the pause metric count one time for each start of the state. `task_ended` counts one time for each task. |
| P11 | A probe that panics counts as `skipped`, and its place is free again. |
| P12 | The counters are primed at 0. The histogram is not primed, as the other histograms of the gateway. |
| P13 | A probe result writes a `debug` log line with the agent id and the failure code. A failed claim and a failed report write a `warn` line with a gRPC code. |
| P14 | With `[agents.probe] enabled = false`, the report task still runs, because calls make reports (spec section 9). |
| P15 | An unknown reachability value shows "Not checked" (line 5 of the status rule), not "Unknown" as today. |
| P16 | An unknown reason code shows a fixed sentence. The console never shows the code itself. |

## File map

| File | Change | Task |
|---|---|---|
| `rs/crates/services/paigasus-gateway/src/config.rs`, `gateway.toml.example` | `[agents.probe]` | 2 |
| `…/src/domain/agent_routes.rs` | `CredentialResult`, the field on `AgentRoute`, `same_for_streams` | 3 |
| `…/src/application/agent_routes.rs` | The compare for the signal | 3 |
| `…/src/adapters/agent_host/source.rs` | Decode the field; `agent_id_of` becomes `pub(super)` | 3, 5 |
| `…/src/domain/agent_probe.rs` (new), `src/domain/mod.rs` | Results, work, reports, ports | 4, 5, 7 |
| `…/src/adapters/agent_client.rs` | The shared check, `probe`, `GuardedProber` | 4, 7 |
| `…/src/adapters/agent_host/observations.rs` (new), `mod.rs` | The claim and report client | 5 |
| `…/src/application/agent_reports.rs` (new), `src/application/mod.rs` | The queue, the report task, the holdback | 6, 8 |
| `…/src/application/agent_probe.rs` (new) | The worker | 7 |
| `…/src/test_support.rs` | `FakeObservations` | 6, 7 |
| `…/src/application/agent_run.rs` | The hook after the call | 9 |
| `…/src/runtime.rs`, `src/main.rs` | The observer outside the server set, metric descriptions | 6, 9 |
| `rs/crates/libs/paigasus-observability/src/names.rs`, `docs/ops/RUNBOOK-observability.md` | Five metric families | 6 |
| `…/tests/support/agent_host.rs`, `tests/support/agent_proxy.rs`, `tests/agent_probe.rs` (new) | The fake, the setup, the HTTP tests | 5, 9, 10 |
| `docs/ops/RUNBOOK-external-agents.md` | The operator text | 10 |
| `ts/packages/paigasus-console-core/testing/fake-external-agents.ts` and its unit test | Seeds and resets | 11 |
| `ts/apps/agents-console/lib/external-status.ts` (new), `lib/external-view.ts` | The status rule and the view | 12, 13 |
| `ts/apps/agents-console/app/_components/external-copy.ts`, `external-agent-state.tsx`, `external-agent-table.tsx`, `external-agent-table-definition.tsx`, `external-agent-details.tsx` | Badge, list, detail page | 12, 13 |
| `ts/apps/agents-console/tests/**`, `README.md` | Tests and the "Health" line | 12, 13 |

`…` is `rs/crates/services/paigasus-gateway`. Cargo commands run in `rs/`.

---

### Task 1: Check the contract of pull request 1

**Files:** Modify only this plan, when a name differs.

**Interfaces:** Produces the correct names for each later task.

- [ ] **Step 1:** Make sure that pull request 1 is merged. `git log origin/main --oneline | grep -i 1047` must show it. Stop if it does not.
- [ ] **Step 2:** Read `contracts/proto/paigasus/agents/v1/agents.proto` and the section "Contract that PR 2 relies on" of `docs/superpowers/plans/2027-01-01-sma-1047-pr1-agent-host-probe-work.md`. Compare each name below. When the two sources differ, the merged `.proto` file is correct.

  | Name in this plan | Where |
  |---|---|
  | `ClaimAgentProbes`, `ReportAgentObservations` | RPCs of `AgentRouteService` |
  | `ClaimAgentProbesRequest { max, kinds }`, `ClaimAgentProbesResponse { probes, claim_secs }` | Task 5 |
  | `AgentProbe { agent_prn, org_prn, kind, url, health_path, protocol, protocol_version, route_generation, claim_id }` | Task 5 |
  | `ReportAgentObservationsRequest { reports }`, `ReportAgentObservationsResponse { applied, ignored }` | Task 5 |
  | `AgentObservationReport { agent_prn, route_generation, oneof: health { claim_id, reachable, failure, http_status }, credential { result } }` | Task 5 |
  | `AgentProbeKind::Health`, each value of `AgentProbeFailure`, each value of `AgentCredentialResult` | Tasks 3, 5 |
  | `AgentRoute.credential_result` | Task 3 |
  | `ExternalAgentObservation.credential_result`, `.credential_check_time` | Tasks 11 to 13 |

- [ ] **Step 3:** Find the Rust names of the `oneof` (`observation`) and of its messages (`AgentHealthObservation`, `AgentCredentialObservation`). `claim_id` is a text that only the agent host reads. Make sure that it is still a text.
- [ ] **Step 4:** Make sure that `ts/packages/paigasus-sdk/src/agents.ts` exports `AgentCredentialResult`. If not, add it in Task 12.
- [ ] **Step 5:** Make sure that `tests/support/agent_host.rs` of the gateway answers `UNIMPLEMENTED` for the two RPCs.
- [ ] **Step 6:** Read `src/application/agent_run.rs` and `names.rs` again. An audit record for each external agent call can change them before this work starts. Find the place where the result of `self.clients.start(...)` is known, and count the parameters of `AgentProxy::new`. Task 9 uses the two facts.
- [ ] **Step 7:** Correct this plan. Commit only when it changed: `docs(repo): correct the contract names in the plan of the gateway probe (SMA-1047)`.

---

### Task 2: The settings `[agents.probe]`

**Files:** Modify `src/config.rs` (`AgentsConfig`, its `Default`, its `validate`) and `gateway.toml.example`. Test: the tests "SMA-1063: `[agents]`" in `src/config.rs`.

**Interfaces:** Produces:

```rust
/// `[agents.probe]` (SMA-1047): the health probe of the external agents. A misspelt key fails extraction.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentProbeConfig { pub enabled: bool, pub max_parallel: u32, pub timeout_ms: u64 }
// AgentsConfig gets: pub probe: AgentProbeConfig
```

- [ ] **Step 1: Write the failing tests** with the helper `agents(..)` of that module.

```rust
#[test]
fn the_probe_settings_have_the_defaults_and_the_limits_of_the_spec() {
    let probe = agents("").expect("a config with no table").probe;
    assert_eq!((probe.enabled, probe.max_parallel, probe.timeout_ms), (true, 16, 5_000));
    for good in ["max_parallel = 1", "max_parallel = 64", "timeout_ms = 500", "timeout_ms = 30000", "enabled = false"] {
        agents(&format!("[agents.probe]\n{good}\n")).expect(good);
    }
    for (bad, key) in [
        ("max_parallel = 0", "agents.probe.max_parallel"),
        ("max_parallel = 65", "agents.probe.max_parallel"),
        ("timeout_ms = 499", "agents.probe.timeout_ms"),
        ("timeout_ms = 30001", "agents.probe.timeout_ms"),
        ("max_paralel = 4", "max_paralel"),
    ] {
        let err = agents(&format!("[agents.probe]\n{bad}\n")).expect_err(bad);
        assert!(err.contains(key), "{bad}: {err}");
    }
}
```

  Add `the_example_probe_block_parses`. Follow `the_example_webhook_block_parses`: find `# [agents.probe]` in the example, remove the comment signs, and assert the values `(true, 16, 5_000)`.

- [ ] **Step 2: See it fail.** `cargo nextest run --locked -p paigasus-gateway --lib the_probe_settings`. Expected: a compile error, no field `probe`.
- [ ] **Step 3: Implement.** The range check is in `AgentsConfig::validate`. It holds also with `enabled = false`, as the other values. The error text is `agents.probe.max_parallel must be between 1 and 64 (got N)`, and the same form for `timeout_ms`. The example block is after `[agents.host.tls]`. It says: the probe is a `GET` with no credential, the value counts for each replica, and the environment variable is `GATEWAY_AGENTS__PROBE__ENABLED`.
- [ ] **Step 4: See it pass.** `cargo nextest run --locked -p paigasus-gateway --lib config::`.
- [ ] **Step 5: Commit.** `feat(rs): settings for the health probe of external agents (SMA-1047)`

---

### Task 3: The credential result on the route

**Files:** Modify `src/domain/agent_routes.rs`, `src/application/agent_routes.rs` (the `changed` compare in `run_load`), `src/adapters/agent_host/source.rs`. Each test literal of `AgentRoute` gets the new field: `application/agent_run.rs` (`bot`), `application/agent_credential.rs`, `application/agent_routes.rs`.

**Interfaces:** Produces:

```rust
/// What a real call showed about the credential of an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CredentialResult { #[default] NotKnown, Accepted, Refused }

// AgentRoute gets: pub credential_result: CredentialResult
impl OrgAgentRoutes {
    /// Equal for an open stream: each field of each route, but not the credential result.
    #[must_use]
    pub fn same_for_streams(&self, other: &Self) -> bool;
}
```

- [ ] **Step 1: Write the failing tests.**
  - `source.rs`: in `each_field_of_a_route_is_read`, set `credential_result: pb::AgentCredentialResult::Refused as i32` and expect `CredentialResult::Refused`. Keep the `==` on the complete route.
  - `source.rs`, `a_missing_or_unknown_credential_result_is_not_known`: the values 0, 1 and 99 give `NotKnown`, 2 gives `Accepted`, and the answer stays good.
  - `application/agent_routes.rs`. `FakeSource` gets a mode that serves one complete route.

```rust
#[tokio::test(start_paused = true)]
async fn a_new_credential_result_gives_no_change_signal() {
    // The source serves `bot` with NotKnown.
    let mut changes = cache.inner.changes.subscribe();
    // The source now serves `bot` with Refused.
    cache.inner.refresh_pass().await;
    assert!(!changes.has_changed().unwrap(), "a credential result wakes no stream");
    let route = cache.route(ORG, "bot").await.unwrap().unwrap();
    assert_eq!(route.credential_result, CredentialResult::Refused, "the cache has the new value");
    // The source now serves `bot` with generation 2.
    cache.inner.refresh_pass().await;
    assert!(changes.has_changed().unwrap(), "a new generation still wakes the streams");
}
```

  - `application/agent_run.rs`, `a_new_credential_result_does_not_end_the_stream`: copy the form of `a_reseal_does_not_end_the_stream`. The registry changes only `credential_result` at 100 s and the generation at 200 s. The stream ends at 210 s with `route_changed`.

- [ ] **Step 2: See them fail.** `cargo nextest run --locked -p paigasus-gateway --lib agent`. Expected: compile errors for the new names.
- [ ] **Step 3: Implement.** `AgentRoute` keeps its derived `PartialEq`. Write the compare of one route with a complete destructuring pattern (`let AgentRoute { agent_id, label, .., credential_result: _ } = self` with each field named and no `..`). A later field is then a compile error, and its author must decide. `run_load` uses `!e.routes.same_for_streams(&routes)`. A new sealed blob still gives the signal, as today.
- [ ] **Step 4: See them pass.** Same command.
- [ ] **Step 5: Mutation (AC 4, 13).** Put `e.routes != routes` back. `a_new_credential_result_gives_no_change_signal` must fail. Undo it.
- [ ] **Step 6: Commit.** `feat(rs): the agent route holds the credential result and wakes no stream with it (SMA-1047)`

---

### Task 4: The shared check and the probe request

**Files:** Modify `src/adapters/agent_client.rs`, `src/domain/mod.rs`. Create `src/domain/agent_probe.rs`. Test: the module `tests` of `agent_client.rs`.

**Interfaces:** Produces:

```rust
// domain/agent_probe.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeFailure { AddressRefused, Dns, Connect, Tls, Timeout, Redirect, HttpStatus(u16) }
impl ProbeFailure { /// For a log line. It holds no address.
    #[must_use] pub fn code(self) -> &'static str; }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeResult {
    Reachable,
    NotReachable(ProbeFailure),
    /// A fault of the gateway. It gives no report.
    GatewayNotReady,
}

// adapters/agent_client.rs
enum Checked<'a> { Permitted(&'a Guarded), Refused, NotReady }
impl AgentClients {
    fn check(&self, org: Uuid, url: &Url) -> Checked<'_>;
    /// Each refused name that the gateway waits for resolved.
    #[must_use] pub fn ready(&self) -> bool;
    pub async fn probe(&self, org: Uuid, url: &str, health_path: Option<&str>, limit: Duration) -> ProbeResult;
}
```

`check` has the order of today: user info, scheme (`pick`), `ready`, `holds_back`, literal address. `start` maps `Refused` and `NotReady` to `AgentCallError::Address`, so the POST path does not change. A URL that does not parse is `Refused`.

- [ ] **Step 1: Write the failing tests.** Use local listeners and a `Lookup` with a map. Each row asserts the exact value.
  - `a_probe_is_refused_exactly_when_a_call_is_refused`: rows with a private target of `127.0.0.1/32` for org A. URLs: the permitted name, the permitted literal, `https` to a private literal with no private target, `http` with no private target, `http` to a global address, a URL with user info, a name that resolves to a refused address, a literal in the deny list, the URL of org A for org B. For each row, `start(..).err() == Some(AgentCallError::Address)` must equal `probe(..) == NotReachable(AddressRefused)`. Assert the expected boolean too, and assert that the table has the two values.
  - `a_refused_probe_makes_no_connection`: the listener accepts nothing in 100 ms.
  - `a_gateway_that_is_not_ready_gives_no_result`: a deny list with an unresolved name and `wait: true`, and one with `wait: false` on the port of the target. The two give `GatewayNotReady`, and `start` gives `Address`.
  - `a_probe_is_a_plain_get`: the raw request on a listener starts with `GET /ping HTTP/1.1`. Its header names are exactly `accept`, `host`, `user-agent`; the values are `*/*` and `paigasus-gateway-probe`. With no health path, and for the URL `http://…/a/b`, the line is `GET / HTTP/1.1`.
  - `the_health_path_cannot_change_the_host`: the paths `//other.test/x`, `/x?y=1` and `/x#y` reach the listener of the claimed URL, and the request target has no query.
  - `each_answer_gives_the_result_of_the_spec`:

    | Health path | Status | Result |
    |---|---|---|
    | `/ping` | 200, 204 | `Reachable` |
    | `/ping` | 302 | `NotReachable(Redirect)` |
    | `/ping` | 401, 503 | `NotReachable(HttpStatus(401))`, `HttpStatus(503)` |
    | none | 200, 302, 401, 405, 503 | `Reachable` |

  - `each_transport_fault_has_its_own_failure`: an unknown name gives `Dns`. A closed port gives `Connect`. A listener that answers a TLS client with the text `HTTP/1.1 400` gives `Tls`. A server with a self-signed certificate gives `Tls` (`rcgen` and `rustls::ServerConnection` in a thread; the two crates are dependencies already). A listener that accepts and sends nothing gives `Timeout` with a limit of 200 ms.
  - `a_body_that_does_not_end_does_not_hold_the_probe`: the server sends the head of a 200 answer and never the body. The result is `Reachable`.
- [ ] **Step 2: See them fail.** `cargo nextest run --locked -p paigasus-gateway --lib agent_client`. Expected: no method `probe`.
- [ ] **Step 3: Implement.** Set the path with `Url::set_path`, then `set_query(None)` and `set_fragment(None)`. Put `tokio::time::timeout(limit, request.send())` around the request and drop the answer with no read of its body. Classify in the order of P4. For TLS, walk the error chain. `io::Error::source()` skips its inner error, so the walk must also look into `io::Error::get_ref()`, and again into an `io::Error` in an `io::Error`. Share this walk with `refused_by_resolver` of `egress_guard.rs`: `pub(crate) fn chain_holds<T: std::error::Error + 'static>(error: &reqwest::Error) -> bool`.
- [ ] **Step 4: See them pass.** Same command. Then run `--test agent_ag_ui`: the POST path has no change.
- [ ] **Step 5: Mutations (AC 6).** (a) Leave `check` out of `probe`: the first two tests fail. (b) Map `NotReady` to `NotReachable(AddressRefused)`: `a_gateway_that_is_not_ready_gives_no_result` fails. Undo each one.
- [ ] **Step 6: Commit.** `feat(rs): guarded GET probe of an external agent (SMA-1047)`

---

### Task 5: The claim and report client

**Files:** Create `src/adapters/agent_host/observations.rs`. Modify `src/adapters/agent_host/mod.rs`, `source.rs` (`agent_id_of` becomes `pub(super)`), `src/domain/agent_probe.rs`, `tests/support/agent_host.rs`. Create `tests/agent_probe.rs`.

**Interfaces:** Consumes `LinkCredential`, `AgentHostAddress`, `AgentSourceError`. Produces:

```rust
// domain/agent_probe.rs
/// One claimed agent. Its `Debug` does not show the URL or the path.
#[derive(Clone, PartialEq, Eq)]
pub struct ProbeWork { pub org: Uuid, pub agent_id: Uuid, pub url: String, pub health_path: Option<String>, pub generation: i64, pub claim_id: String }
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedWork {
    /// The number of rows in the answer, with the rows that cannot be probed.
    pub returned: usize,
    pub work: Vec<ProbeWork>,
    pub claim: Duration,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observation { Health { claim_id: String, result: Result<(), ProbeFailure> }, Credential(CredentialResult) }
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservationReport { pub org: Uuid, pub agent_id: Uuid, pub generation: i64, pub observation: Observation }

#[async_trait]
pub trait AgentObservations: Send + Sync {
    async fn claim(&self, max: u32) -> Result<ClaimedWork, AgentSourceError>;
    async fn report(&self, reports: &[ObservationReport]) -> Result<(), AgentSourceError>;
}

// adapters/agent_host/observations.rs
pub struct GrpcAgentObservations { /* client, credential, call_timeout, address */ }
impl GrpcAgentObservations { pub fn new(channel: Channel, credential: LinkCredential, call_timeout: Duration, address: Arc<AgentHostAddress>) -> Self; }

// tests/support/agent_host.rs, on FakeAgentHost
pub fn serve_probes(&self, due: Vec<pb::AgentProbe>);      // a claim takes min(max, 50) rows; a later call replaces the list
pub fn fail_probes(&self, status: Status);                 // for the two RPCs; the start value is UNIMPLEMENTED
pub fn claims(&self) -> Vec<ClaimCall>;                    // { max: u32, kinds: Vec<i32>, authorization: Option<String> }
pub fn reports(&self) -> Vec<pb::AgentObservationReport>;  // in the order of arrival
pub fn probe_row(org: Uuid, id: u128, url: &str, health_path: &str) -> pb::AgentProbe; // free function, generation 1, claim_id "c-<id>"
```

- [ ] **Step 1: Write the failing tests.**
  - In `observations.rs`, `a_row_that_cannot_be_probed_is_dropped`: eight rows. One is good. The others have: an `agent_prn` of a different org than `org_prn`, an `org_prn` that is no PRN, an `org_prn` of a team, kind 0, kind 99, protocol 99, an empty URL. Expect `returned == 8` and `work.len() == 1`. One bad row does not fail the answer, unlike the routes.
  - In `observations.rs`, `each_field_of_a_row_is_read` and `each_report_has_its_wire_form`: a table with each `ProbeFailure` and its enum value. Only `HttpStatus(503)` has `http_status == 503`; the others have 0. A reachable result has `reachable == true` and `failure == UNSPECIFIED`. A credential report has `ACCEPTED` or `REFUSED`.
  - In `tests/agent_probe.rs`, `a_claim_and_a_report_use_the_credential_of_the_link`: over the fake. The claim has `max == 7`, `kinds == [HEALTH]` and the bearer of the link. `UNIMPLEMENTED` gives `AgentSourceError::Unsupported` for the two calls. `PERMISSION_DENIED` with the text `canary` gives `Unavailable`, and the text is not in the error.
- [ ] **Step 2: See them fail.** `cargo nextest run --locked -p paigasus-gateway --lib observations` and `--test agent_probe`. Expected: the module does not exist.
- [ ] **Step 3: Implement.** Follow `GrpcAgentRouteSource::routes`: no call while the address is not resolved, a read of the credential for each call, `with_correlation`, one timeout for the complete call, and the same map of a status to an error. Use `AgentId::from_parts(org, agent).canonical()` for the PRN of a report. An empty `health_path` is `None`.
- [ ] **Step 4: See them pass.** Same commands, and `--test agent_routes`.
- [ ] **Step 5: Mutation.** Leave out the check that `agent_prn` belongs to `org_prn`. `a_row_that_cannot_be_probed_is_dropped` must fail. Undo it.
- [ ] **Step 6: Commit.** `feat(rs): gateway client for the probe claim and the observation report (SMA-1047)`

---

### Task 6: The metric names and the report task

**Files:** Create `src/application/agent_reports.rs`. Modify `src/application/mod.rs`, `src/test_support.rs`, `src/main.rs` (`describe_gateway_metrics` and the family count in its comment), `paigasus-observability/src/names.rs` (constants, `ALL`, a `…_are_registered` test), `docs/ops/RUNBOOK-observability.md` (five rows after `gateway_agent_credential_open_failures_total`).

**Interfaces:** Consumes `AgentObservations`, `ObservationReport`. Produces:

```rust
// names.rs
pub const GATEWAY_AGENT_PROBES_TOTAL: &str = "gateway_agent_probes_total";                                // result: reachable, not_reachable, skipped
pub const GATEWAY_AGENT_PROBE_WORKER_PAUSES_TOTAL: &str = "gateway_agent_probe_worker_pauses_total";      // reason: not_ready, host_unimplemented, task_ended
pub const GATEWAY_AGENT_PROBE_DURATION_SECONDS: &str = "gateway_agent_probe_duration_seconds";
pub const GATEWAY_AGENT_PROBE_CLAIMS_TOTAL: &str = "gateway_agent_probe_claims_total";                    // result: ok, full, failed
pub const GATEWAY_AGENT_OBSERVATION_REPORTS_TOTAL: &str = "gateway_agent_observation_reports_total";      // kind: health, credential; result: sent, failed, held_back, dropped

// application/agent_reports.rs
pub const REPORT_QUEUE: usize = 256;
pub const MAX_REPORT_ENTRIES: usize = 100;
#[derive(Debug, Clone, Copy)]
pub struct ReportTimes { /// 1 s
    pub flush_after: Duration, /// 300 s
    pub host_pause: Duration }
pub struct ReportQueue(mpsc::Receiver<ObservationReport>);
#[derive(Clone)] pub struct ReportSender(mpsc::Sender<ObservationReport>);
#[must_use] pub fn report_queue() -> (ReportSender, ReportQueue);
impl ReportSender {
    /// Wait for a place. `false` when the report task ended.
    pub async fn send(&self, report: ObservationReport) -> bool;
    /// Never waits. `false` when there is no place.
    pub fn try_send(&self, report: ObservationReport) -> bool;
    pub fn is_closed(&self) -> bool;
}
pub async fn run_reports(queue: ReportQueue, source: Arc<dyn AgentObservations>, times: ReportTimes, shutdown: watch::Receiver<()>);
pub fn prime_agent_observation_metrics();
```

- [ ] **Step 1: Write the failing tests**, each with `#[tokio::test(start_paused = true)]` and `FakeObservations` (in `test_support.rs`; it records each report call with its `Instant`, and it has a scripted answer).
  - `a_report_goes_out_1_s_after_the_first_entry`: entries at 0 ms and 900 ms give one call at 1000 ms with 2 entries.
  - `a_full_group_goes_out_at_once`: 150 entries at 0 ms give a call with 100 entries at 0 ms and one with 50 at 1000 ms. The order of the entries is the order of the queue.
  - `a_failed_report_is_dropped_and_the_task_goes_on`: one `Unavailable`, then good. The first group is never sent again. The metric has `failed` for it and `sent` for the next group.
  - `an_old_agent_host_gets_no_report_for_300_s`: `Unsupported` at 1 s. Entries each 10 s. The next call is not before 301 s. The metric has `dropped` for the entries between. The log has one line for the state.
  - `the_task_ends_at_the_shutdown_with_no_wait`: the fake hangs in a call. The task ends at the signal.
  - In `names.rs`: `the_gateway_agent_probe_families_are_registered`, with the five constants in `ALL`.
- [ ] **Step 2: See them fail.** `cargo nextest run --locked -p paigasus-gateway --lib agent_reports`. Expected: the module does not exist.
- [ ] **Step 3: Implement.** One loop: wait for the first entry, set the deadline to now + `flush_after`, collect until 100 entries or the deadline, send. The RPCs run one after the other, because the agent host applies the entries in their order. During the pause, the task still reads the queue and drops each entry. So a probe never waits for an old agent host.
- [ ] **Step 4: See them pass.** Same command. Then `cargo nextest run --locked -p paigasus-observability`.
- [ ] **Step 5: Mutation.** Remove the deadline, so that only 100 entries start a send. The first test must fail. Undo it.
- [ ] **Step 6: Commit.** `feat(rs): report task and metrics for agent observations (SMA-1047)`

---

### Task 7: The probe worker

**Files:** Create `src/application/agent_probe.rs`. Modify `src/application/mod.rs`, `src/domain/agent_probe.rs` (the port), `src/adapters/agent_client.rs` (`GuardedProber`), `src/test_support.rs`.

**Interfaces:** Consumes `AgentObservations`, `ReportSender`. Produces:

```rust
// domain/agent_probe.rs
#[async_trait]
pub trait AgentProber: Send + Sync {
    /// The gateway can probe. While it is `false`, the worker makes no claim.
    fn ready(&self) -> bool;
    async fn probe(&self, work: &ProbeWork) -> ProbeResult;
}
// adapters/agent_client.rs
pub struct GuardedProber { pub clients: Arc<AgentClients>, pub limit: Duration } // implements AgentProber

// application/agent_probe.rs
pub const MAX_CLAIM: usize = 50;
#[derive(Debug, Clone, Copy)]
pub struct ProbeWorkerSettings { pub tick: Duration, pub first_delay_max: Duration, pub host_pause: Duration, pub max_parallel: usize, pub probe_limit: Duration }
pub struct ProbeWorker { /* source, prober, reports, settings, state of the log lines */ }
impl ProbeWorker {
    pub fn new(source: Arc<dyn AgentObservations>, prober: Arc<dyn AgentProber>, reports: ReportSender, settings: ProbeWorkerSettings) -> Self;
    pub async fn run(self, shutdown: watch::Receiver<()>);
}
```

- [ ] **Step 1: Write the failing tests** with a paused clock. `FakeObservations` gets a list of due rows, and it records each claim (`max`, `Instant`, the agents). The fake prober can hold a probe until the test releases it. `first_delay_max` is zero in each test but the last one.

```rust
/// Acceptance criterion 11.
#[tokio::test(start_paused = true)]
async fn a_full_claim_is_followed_when_a_place_is_free() {
    for (max_parallel, due, second_claim_at) in [(50, 50, 2), (50, 49, 15), (8, 8, 2), (8, 7, 15)] {
        // `due` rows are due at 0 s. Each probe waits. The test releases ONE probe at 2 s and runs until 16 s.
        assert_eq!(claims[0].max, max_parallel);
        assert_eq!(claims[1].at.duration_since(start).as_secs(), second_claim_at, "{max_parallel} {due}");
        assert_eq!(claims[1].max as usize, max_parallel as usize - due + 1);
    }
}

/// Acceptance criteria 1 and 2, the gateway half. 50 agents, 16 places. 49 agents time out after 5 s.
#[tokio::test(start_paused = true)]
async fn a_healthy_agent_between_slow_ones_is_reported_in_time() {
    // The healthy agent is the last one in the due list. The fake makes each row due again 60 s after its claim.
    // It answers at once: reachable in round 1, a connect failure in round 2, reachable in round 3.
    assert_eq!(results, [Ok(()), Err(ProbeFailure::Connect), Ok(())]);
    for (claimed, reported) in rounds {
        assert!(reported - claimed <= Duration::from_secs(6), "timeout_ms + 1 s");
    }
    // The real report task runs in this test, with its default times.
}
```

  - `the_claim_size_is_the_number_of_free_places`: `max_parallel = 64` asks for 50. `max_parallel = 8` with 3 held probes asks for 5 at the next tick. With no free place there is no claim, and the claim comes when a place is free.
  - `a_gateway_that_is_not_ready_makes_no_claim_and_logs_one_time`: not ready for 60 s: no claim, one log line, `not_ready` is 1. Then ready: a claim at the next tick.
  - `a_fault_of_the_gateway_gives_no_report`: the prober gives `GatewayNotReady`. No report, `skipped` is 1.
  - `an_old_agent_host_gets_the_next_claim_after_300_s`: `Unsupported`, then a claim at 300 s and not before. `host_unimplemented` is 1.
  - `a_failed_claim_is_tried_again_at_the_next_tick`: `Unavailable`, `failed` is 1, the next claim at 15 s.
  - `a_full_claim_with_no_usable_row_waits_for_the_tick`: `returned == max`, `work` is empty. The next claim is at 15 s (P8).
  - `a_short_claim_time_gives_one_warning`: `claim` 7 s and a limit of 5 s give one line in three claims. `claim` 8 s gives none.
  - `a_probe_that_panics_frees_its_place` and `the_worker_ends_at_the_shutdown_and_drops_open_probes`.
  - `the_log_holds_no_url`: the URL and the path have the text `canary`. The captured log does not hold it.
  - `the_first_claim_comes_in_the_first_15_s`: with the default delay, the first claim is in the first 15 s.
- [ ] **Step 2: See them fail.** `cargo nextest run --locked -p paigasus-gateway --lib agent_probe`. Expected: the module does not exist.
- [ ] **Step 3: Implement.** The order of the checks in the loop is a decision:

```rust
loop {
    while let Some(done) = probes.try_join_next() { self.ended(done); }
    if self.reports.is_closed() { return; }
    let free = self.settings.max_parallel - probes.len();
    if free > 0 && (full || Instant::now() >= next) {
        let claim = tokio::select! { _ = shutdown.changed() => return, c = self.claim(free) => c };
        (full, next) = self.start(claim, &mut probes); // `next` counts from the start of the claim
        continue;
    }
    tokio::select! {
        _ = shutdown.changed() => return,
        Some(done) = probes.join_next(), if !probes.is_empty() => self.ended(done),
        () = tokio::time::sleep_until(next), if free > 0 => {}
    }
}
```

  `probes` is a `JoinSet<()>`, so a return of `run` stops the open probes. A probe task runs the probe, records the duration and the result, and then waits for a place in the report queue (P6). A claim is full when `returned >= max` and `work` is not empty. The worker starts at most `max` rows of an answer. The rows that the client dropped count as `skipped`. The warning condition is `claim <= probe_limit + 2 s`, with `saturating_add`.
- [ ] **Step 4: See them pass.** Same command.
- [ ] **Step 5: Mutations.** Undo each one.

  | AC | Mutation | Test that must fail |
  |---|---|---|
  | 11 | Set `full` to `false` always | `a_full_claim_…`, rows (50, 50) and (8, 8) |
  | 11 | Set `full` to `returned > 0` | the same test, rows (50, 49) and (8, 7) |
  | 1, 2 | Hold the result of a probe until `probes` is empty | `a_healthy_agent_…` |
  | 7 | Ask for `MAX_CLAIM` in place of the free places | `the_claim_size_…` |
  | – | Remove the `ready` check | `a_gateway_that_is_not_ready_makes_no_claim_…` |

- [ ] **Step 6: Commit.** `feat(rs): health probe worker of the gateway (SMA-1047)`

If the third mutation does not fail the test, make the test harder: let the 49 slow agents start at different times, so that `probes` is never empty while one agent is due. Do not weaken the limit of 6 s.

---

### Task 8: The holdback of the call reports

**Files:** Modify `src/application/agent_reports.rs`.

**Interfaces:** Consumes `ReportSender`, `CredentialResult`, `AgentRoute`. Produces:

```rust
/// Sends what a real call showed about the credential. A call never waits for it.
#[derive(Clone)]
pub struct CallReports { /* sender, holdback time, Arc<Mutex<map (Uuid, i64) -> (CredentialResult, Instant)>> */ }
impl CallReports {
    #[must_use] pub fn new(sender: ReportSender, holdback: Duration) -> Self;
    /// `value` is `Accepted` or `Refused`.
    pub fn observe(&self, org: Uuid, route: &AgentRoute, value: CredentialResult);
}
```

The rule, for the key (agent, `route_generation`): the **known value** is the last value that this replica sent in the last 60 s, or else the value of the route. When `value` is the known value, there is no report. The metric counts `held_back` only when the route has a different value. Else the report goes into the queue, and the map gets the value and the time. A report that finds no place counts as `dropped`, and the map does not change.

- [ ] **Step 1: Write the failing tests** with a paused clock. `N`, `A`, `R` are the three values. `observe` gets the route value and the call value.
  - `the_first_result_goes_out_and_the_same_result_is_held_back` (AC 10, 12): (N, A) sends. (N, A) at 59 s is held back. (N, A) at 61 s sends. (R, A) as the first call sends. (A, A) as the first call sends nothing and counts nothing.
  - `accepted_refused_accepted_gives_three_reports`: (N, A), (N, R), (N, A) in 60 s give `[A, R, A]`.
  - `a_different_value_goes_out_also_when_the_route_is_old`: (A, R), (A, A) in 60 s give `[R, A]`.
  - `a_new_route_generation_starts_again`: (N, A) with generation 1 and (N, A) with generation 2 in 60 s give two reports, with generations 1 and 2.
  - `two_agents_have_their_own_holdback`.
  - `a_full_queue_drops_the_report_and_starts_no_holdback`: 256 entries wait. `observe` returns at once, `dropped` is 1. After one place is free, the same call sends.
  - `the_map_has_a_maximum`: 10 001 agents leave 10 000 entries, and the oldest one is gone. Entries older than 60 s go first.
- [ ] **Step 2: See them fail.** `cargo nextest run --locked -p paigasus-gateway --lib agent_reports`. Expected: no type `CallReports`.
- [ ] **Step 3: Implement.** Hold the lock for the check, the `try_send` and the insert, so that two calls at the same time give one report. No `await` is in the lock.
- [ ] **Step 4: See them pass.** Same command.
- [ ] **Step 5: Mutations (AC 10, 12).** (a) Remove the generation from the key: `a_new_route_generation_starts_again` fails. (b) Compare only with the route value: `a_different_value_…` and `the_first_result_…` fail. (c) Hold back each value for 60 s: `accepted_refused_accepted_…` fails. Undo each one.
- [ ] **Step 6: Commit.** `feat(rs): holdback for the credential reports of agent calls (SMA-1047)`

---

### Task 9: The hook in the call and the two tasks

**Files:** Modify `src/runtime.rs` (`AgentRuntime`, `build_agents`, `proxy`), `src/main.rs`, `src/application/agent_run.rs`, `tests/support/agent_proxy.rs`. Test: `tests/agent_probe.rs` and the module `tests` of `runtime.rs`.

**Interfaces:** Consumes each type of Tasks 4 to 8. Produces:

```rust
// runtime.rs
/// The times of the probe and of the reports. They are constants in the first version.
#[derive(Debug, Clone, Copy)]
pub struct ObserverTimes { pub tick: Duration, pub first_delay_max: Duration, pub host_pause: Duration, pub flush_after: Duration, pub holdback: Duration }
// Default: 15 s, 15 s, 300 s, 1 s, 60 s
// AgentRuntime gets: pub clients: Arc<AgentClients>, and the private field observations: Arc<dyn AgentObservations>
impl AgentRuntime {
    /// The reports of the calls, and the two tasks that are not started yet.
    #[must_use] pub fn observer(&self, config: &AgentsConfig, times: ObserverTimes) -> (CallReports, AgentObserver);
    pub fn proxy(&self, config: &GatewayConfig, authz: Arc<dyn AgentAuthz>, credentials: Arc<dyn AgentCredentialOpener>, reports: CallReports) -> anyhow::Result<Arc<AgentProxy>>;
}
pub struct AgentObserver { /* worker: Option<ProbeWorker>, queue, source, times */ }
impl AgentObserver {
    /// Start the tasks outside the server set: the end of one of them never stops the gateway.
    pub fn spawn(self, shutdown: &watch::Receiver<()>);
}
// tests/support/agent_proxy.rs: Setup gets `observe: Option<ObserverTimes>`. `None` (the default) starts no task.
```

`proxy` loses the parameter `lookup`, because `build_agents` builds the clients (P3). `AgentProxy::new` gets `Arc<AgentClients>` and `CallReports`, and it loses `denied`: `self.clients.ready()` replaces `self.denied.ready()`. So it keeps seven parameters, which is the limit of clippy. If the audit work added a parameter, put the parts into one struct `AgentProxyParts`.

- [ ] **Step 1: Write the failing tests.** The times of the HTTP tests are `tick` 50 ms, `first_delay_max` 0, `flush_after` 20 ms and the defaults for the others.
  - `tests/agent_probe.rs`, `a_call_reports_the_credential_result_one_time` (AC 10, 12):

```rust
// The agent answers 200, 200, 401, 200. The route of the fake has the value NOT_KNOWN and generation 1.
// Run four calls, wait for 3 reports, then wait 200 ms more.
assert_eq!(results, [ACCEPTED, REFUSED, ACCEPTED]);
assert!(reports.iter().all(|r| r.route_generation == 1 && r.agent_prn == agent_prn(ORG, 1)));
```

  - `tests/agent_probe.rs`, `only_an_answer_about_the_credential_gives_a_report`:

    | Answer of the agent | Report |
    |---|---|
    | 200, `text/event-stream` | `ACCEPTED` |
    | 200, `application/json` | `ACCEPTED` |
    | 401, 403 | `REFUSED` |
    | 302, 404, 500, a closed port, a refused address | none |
    | a sealed blob that does not open | none |

  - `tests/agent_probe.rs`, `a_call_does_not_wait_for_a_report`: the fake agent host hangs in `ReportAgentObservations`. Two calls complete in less than 2 s.
  - `runtime.rs`, `a_panic_in_the_probe_worker_does_not_stop_the_gateway`: an `AgentObservations` that panics in `claim`, and a server set with one server that waits for the shutdown. Call `observer.spawn(&rx)` and run `supervise`. After the counter `gateway_agent_probe_worker_pauses_total{reason="task_ended"}` is 1, `supervise` still runs. The log has one error line with the name of the task, and it does not hold the text of the panic. Then send the shutdown: `supervise` gives `Ok(())`, and the counter stays 1.
  - `runtime.rs`, `with_the_probe_off_only_the_report_task_runs` (P14): no claim in 60 s (paused clock), and a call report goes out.
- [ ] **Step 2: See them fail.** `cargo nextest run --locked -p paigasus-gateway --test agent_probe`. Expected: no field `observe`.
- [ ] **Step 3: Implement the hook.** In `AgentProxy::run`, find the statement that holds the result of `self.clients.start(...)` (today `let started = …`). Directly after it, before the `match` that gives the refusal, call `self.reports.observe(org, route, value)` when this function gives a value. Do not move or change the outcome of the run record or an audit record.

```rust
/// What the answer says about the credential: a 200 answer accepted it, also when it is no event stream.
fn credential_result(started: &Result<AgentStream, AgentCallError>) -> Option<CredentialResult>;
// Ok | Err(NotSse) => Accepted; Err(Credential) => Refused; each other error => None (name each variant, no `_`)
```

- [ ] **Step 4: Implement the tasks.** `spawn` starts an outer task for each inner task. The outer task awaits the `JoinHandle` of the inner one. When the shutdown signal did not come (`has_changed()` is `Ok(false)`), it writes an error line with the task name and `is_panic`, and it counts `task_ended`. It never writes the `JoinError`, because its text can hold the panic text. In `main.rs`, call `agents.observer(&config.agents, ObserverTimes::default())` before `agents.proxy(..)`. Call `observer.spawn(&rx)` next to `servers.spawn(agents.run(..))`, and never put it into `servers`. `observer` calls `prime_agent_observation_metrics`, which is after the metrics recorder is installed.
- [ ] **Step 5: See them pass.** `cargo nextest run --locked -p paigasus-gateway --test agent_probe --test agent_ag_ui --test agent_routes` and `cargo nextest run --locked -p paigasus-gateway --lib runtime`.
- [ ] **Step 6: Mutations.** (a) Move `NotSse` to `None`: the table test fails. (b) Await the inner future in the outer task with no inner `tokio::spawn`: the panic test fails, because nothing counts `task_ended`. Undo each one.
- [ ] **Step 7: Commit.** `feat(rs): the gateway probes external agents and reports call results (SMA-1047)`

---

### Task 10: The acceptance tests over HTTP and the operator runbook

**Files:** Modify `tests/agent_probe.rs`, `tests/support/agent_proxy.rs`, `docs/ops/RUNBOOK-external-agents.md`.

**Interfaces:** Consumes `TestGateway`, `FakeAgentHost::{serve_probes, claims, reports, calls}`, `probe_row`. Produces in the support module `HoldingAgent { addr, peak() -> usize, open() -> usize, served() -> usize, release(n) }`. It holds each request before the answer, because the script of `TestAgent` cannot wait. `TestAgent` records each method and header already, so it needs no change.

- [ ] **Step 1: Write the tests.** They prove code that exists, so each one needs its mutation of Step 3.
  - `the_number_of_open_probes_is_exactly_max_parallel` (AC 7):

```rust
// 50 due rows, `probe = { max_parallel = 8 }` in `Setup.agents`. The agent holds each request.
wait_until(|| agent.open() == 8).await;
tokio::time::sleep(Duration::from_millis(300)).await;
assert_eq!(agent.open(), 8);
agent.release(50);
wait_until(|| gateway.host.reports().len() == 50).await;
assert_eq!((agent.peak(), agent.served()), (8, 50));
assert!(gateway.host.claims().iter().all(|c| (1..=8).contains(&c.max)));
```

  - `an_agent_that_stops_and_starts_again_changes_its_result` (AC 1, 2): three rows one after the other for one URL. The server runs, is closed, and runs again on the same port. The reports are reachable, `CONNECT`, reachable.
  - `a_refused_call_and_a_good_probe_do_not_mix` (AC 3): a call gets a 401. A probe of `/ping` gets 200. The reports are exactly one `credential` with `REFUSED` and one `health` with `reachable`. A second probe with no health path gets a 401: it is `reachable`, and no new credential report comes in 200 ms.
  - `a_probe_of_a_refused_address_makes_no_connection` (AC 6): rows with a private literal and with a URL outside the private target. Each report is `ADDRESS_REFUSED`, and the agent saw no request.
  - `a_redirect_of_a_probe_is_not_followed` (AC 6): `/ping` answers 302 to a second server. The report is `REDIRECT`, and the second server saw 0 requests.
  - `the_claim_is_the_source_of_the_probes` (AC 9): a row of `ORG` while no call ran. The probe runs, and `host.calls()` (the `ListAgentRoutes` calls) is empty before and after it.
  - `a_probe_has_no_credential_and_is_a_get`: the agent has a sealed credential in its route, and a call ran first. Each request with the `user-agent` `paigasus-gateway-probe` has the method `GET` and no `authorization`, no `cookie` and an empty body.
  - `a_gateway_that_is_not_ready_makes_no_claim`: `denied_targets = ["never.example.test"]`, `ready: false`. No claim in 10 ticks. Set the name. Then a claim comes.
  - `a_host_that_the_deny_list_holds_back_gives_no_report`: a config with a usage store name that does not resolve, and a row on the store port. The claim runs, no report comes in 10 ticks, and the agent saw no request. Use the setup of `a_store_name_that_does_not_resolve_holds_no_agent_route` in `tests/agent_routes.rs`.
  - `a_row_of_another_org_gets_no_probe`: `org_prn` of `ORG` and `agent_prn` of `OTHER_ORG`. No request and no report.
- [ ] **Step 2: See them pass.** `cargo nextest run --locked -p paigasus-gateway --test agent_probe`. Run it five times. No test may be flaky.
- [ ] **Step 3: Run the mutations.** Undo each one.

  | AC | Mutation | Test that must fail |
  |---|---|---|
  | 1, 2 | Report `reachable` for each result | `an_agent_that_stops_…` |
  | 3 | Send a credential report for a 401 of a probe | `a_refused_call_and_a_good_probe_…` |
  | 6 | Leave `check` out of `probe` | `a_probe_of_a_refused_address_…` |
  | 6 | Count a 3xx on a health path as `HttpStatus` | `a_redirect_of_a_probe_…` |
  | 7 | Use `max_parallel` in place of the free places | `the_number_of_open_probes_…` (the peak is above 8) |
  | 7 | Await each probe in the worker before the next one | the same test (the peak is 1) |
  | 9 | Drop a row whose org has no entry in the route cache | `the_claim_is_the_source_…` |
  | – | Add the bearer of the agent to a probe | `a_probe_has_no_credential_…` |

- [ ] **Step 4: Write the runbook section** "The health probe" in `docs/ops/RUNBOOK-external-agents.md`, before "Know these points". Number the later sections again, and correct each "section N" and each link to them. It says:
  - what the probe sends, and that a disabled agent is probed and an archived one is not;
  - the target with and with no health path, and that **the health route must need no credential** (a 401 gives `http-401`);
  - the three settings, that each replica has its own places, and that a lag of the agent host metric `agent_host_agent_probe_lag_seconds` above one period needs a larger `max_parallel` or one more replica;
  - a table with each reason code and its cause;
  - the time until a status changes, and that **an old status stays** when no gateway probes: read the time of the last check;
  - the rollout order (agent host first), and the pause of 300 s with an older agent host.
- [ ] **Step 5: Commit.** `test(rs): acceptance tests and runbook for the agent health probe (SMA-1047)`

---

### Task 11: The fake registry of the console

**Files:** Modify `ts/packages/paigasus-console-core/testing/fake-external-agents.ts`. Test: `ts/packages/paigasus-console-core/tests/unit/fake-external-agents.test.ts`.

**Interfaces:** Produces these optional fields of `FakeExternalAgentSeed`:

```ts
readonly reachabilityReason?: string;                 // default ''
readonly lastCheckTime?: bigint;                      // seconds; absent: no check
readonly lastSuccessTime?: bigint;
readonly credentialResult?: AgentCredentialResult;    // default NOT_KNOWN
readonly credentialCheckTime?: bigint;
```

- [ ] **Step 1: Write the failing tests.** `it('gives each field of the observation, and no time before the first check')`, and a table for the resets of spec section 5.5. The seed has each observation field and a stored credential.

  | Change | Reachability, reason, two times | Credential result and its time |
  |---|---|---|
  | `description` | stay | stay |
  | `healthPath` | reset | stay |
  | `url`, with a credential decision | reset | reset |
  | `setExternalAgentCredential` | stay | reset |
  | `clearExternalAgentCredential` with a stored credential | stay | reset |
  | `setExternalAgentEnabled` | stay | stay |

- [ ] **Step 2: See them fail.** In `ts/packages/paigasus-console-core`: `pnpm exec vitest run tests/unit/fake-external-agents.test.ts`. Expected: the new fields are absent.
- [ ] **Step 3: Implement.** Keep the observation as one object in `Stored`. `apply` does the resets. Compare the table with the merged agent host code. When they differ, the host is correct: change the table and write the difference in the pull request.
- [ ] **Step 4: See them pass.** Same command, and `moon run paigasus-console-core-ts:typecheck`.
- [ ] **Step 5: Commit.** `test(ts): the fake registry holds the probe and credential results (SMA-1047)`

---

### Task 12: The status rule and the list

**Files:** Create `ts/apps/agents-console/lib/external-status.ts` and `tests/unit/external-status.test.ts`. Modify `lib/external-view.ts`, `app/_components/external-copy.ts`, `external-agent-state.tsx`, `external-agent-table.tsx`, `external-agent-table-definition.tsx`, `external-agent-details.tsx` (only `health` to the badge), `tests/unit/console-tables.test.tsx`, `tests/integration/external-agents.test.tsx`.

**Interfaces:** Produces:

```ts
// lib/external-status.ts — client-safe, with no import
export type Reachability = 'not-checked' | 'reachable' | 'not-reachable';
export type CredentialOutcome = 'not-known' | 'accepted' | 'refused';
export type ExternalStatus = 'not-checked' | 'reachable' | 'not-reachable' | 'not-authorized';
export function externalStatusOf(reachability: Reachability, reason: string, credential: CredentialOutcome): ExternalStatus;
// external-view.ts: ExternalAgentRow loses `health`, and gets
//   readonly status: ExternalStatus; readonly checked: string | null;
// external-copy.ts
export const EXTERNAL_STATUS_COPY: Readonly<Record<ExternalStatus, { readonly text: string; readonly tone: BadgeTone }>>;
// external-agent-state.tsx
export function ExternalAgentStatus({ status }: { readonly status: ExternalStatus }): ReactElement;
```

Texts and tones: `Not checked` / `muted`, `Reachable` / `neutral`, `Not reachable` / `warning`, `Not authorized` / `warning`.

- [ ] **Step 1: Write the failing tests.**

```ts
it.each([
  // Line 1: no HTTP answer came.
  ['not-reachable', 'timeout', 'refused', 'not-reachable'],
  ['not-reachable', 'address-refused', 'refused', 'not-reachable'],
  ['not-reachable', 'dns-failed', 'refused', 'not-reachable'],
  ['not-reachable', 'connect-failed', 'refused', 'not-reachable'],
  ['not-reachable', 'tls-failed', 'refused', 'not-reachable'],
  // Line 2: the agent refused the credential.
  ['not-reachable', 'http-401', 'refused', 'not-authorized'],
  ['reachable', '', 'refused', 'not-authorized'],
  ['not-checked', '', 'refused', 'not-authorized'],
  ['not-reachable', 'redirect', 'refused', 'not-authorized'],
  // Line 3: an HTTP answer came.
  ['not-reachable', 'http-503', 'accepted', 'not-reachable'],
  ['not-reachable', 'redirect', 'not-known', 'not-reachable'],
  // Line 4 and line 5.
  ['reachable', '', 'accepted', 'reachable'],
  ['not-checked', '', 'not-known', 'not-checked'],
  ['not-checked', '', 'accepted', 'not-checked'],
] as const)('%s, %s and %s show %s', (reachability, reason, credential, status) => {
  expect(externalStatusOf(reachability, reason, credential)).toBe(status);
});
```

  - `console-tables.test.tsx`: the row fields are `status: 'not-checked'` and `checked: null` in place of `health`. The headers are `['Label', 'URL', 'Protocol', 'State', 'Framework', 'Status', 'Last check']`. A row with `checked: '2026-12-31T08:00:00Z'` has a `<time dateTime="2026-12-31T08:00:00Z"`. A row with `null` has `—`. The badge of `not-authorized` has `data-tone="warning"`. The row holds no reason code and no credential result.
  - `external-agents.test.tsx`: an agent with `http-401` and `REFUSED` shows `Not authorized` in the list. With `timeout` and `REFUSED` it shows `Not reachable`. An observation with no credential fields (an old agent host) and `REACHABLE` shows `Reachable`.
- [ ] **Step 2: See them fail.** In `ts/apps/agents-console`: `pnpm exec vitest run tests/unit/external-status.test.ts tests/unit/console-tables.test.tsx tests/integration/external-agents.test.tsx`. Expected: the module does not exist.
- [ ] **Step 3: Implement.** `external-view.ts` maps the enums of `@paigasus/sdk/agents` to the text types. An unknown or absent value is `not-checked` or `not-known`. The table file copies each field by name, as today, so no more data goes to the browser.
- [ ] **Step 4: See them pass.** Same command, and `moon run agents-console-ts:typecheck`.
- [ ] **Step 5: Mutations.** (a) Put line 2 before line 1: the five rows of line 1 fail. (b) Remove line 2: its four rows fail. (c) Add `redirect` to the codes of line 1: the row with `redirect` and `refused` fails. Undo each one.
- [ ] **Step 6: Commit.** `feat(ts): the agents console shows one status for an external agent (SMA-1047)`

---

### Task 13: The detail page, the end-to-end test and the README

**Files:** Modify `lib/external-view.ts`, `app/_components/external-copy.ts`, `app/_components/external-agent-details.tsx`, `tests/integration/external-agents.test.tsx`, `tests/e2e/support/world.ts`, `tests/e2e/external-agents.spec.ts`, `README.md` (the "Health" line).

**Interfaces:** Consumes Task 12. Produces:

```ts
// ExternalAgentView gets:
readonly reason: string; readonly lastSuccess: string | null;
readonly credentialResult: CredentialOutcome; readonly credentialChecked: string | null;
// external-copy.ts
export function externalReasonText(code: string): string | null;  // null for an empty code
export function externalCredentialResultText(result: CredentialOutcome, credentialSet: boolean): string;
// WorldOptions gets:
readonly externalObservation?: Pick<FakeExternalAgentSeed, 'reachability' | 'reachabilityReason' | 'lastCheckTime' | 'lastSuccessTime' | 'credentialResult' | 'credentialCheckTime'>;
```

| Input | Text |
|---|---|
| `address-refused` | The gateway does not permit the address of this agent. |
| `dns-failed` | The host name of the agent does not resolve. |
| `connect-failed` | The gateway could not connect to the agent. |
| `tls-failed` | The TLS connection to the agent failed. Check its certificate. |
| `timeout` | The agent did not answer in time. |
| `redirect` | The health path answered with a redirect. The gateway does not follow it. |
| `http-<100 to 599>` | The health path answered with the HTTP status `<status>`. |
| each other code | The health check failed. This console does not know the cause. |
| `refused`, a credential is set | The agent refused the credential of the gateway at the last call |
| `refused`, none is set | The agent asks for a credential, and none is set |
| `accepted`, a credential is set | The agent accepted the credential of the gateway at the last call |
| `accepted`, none is set | The agent accepted the last call, and no credential is set |
| `not-known` | Not known |

- [ ] **Step 1: Write the failing integration tests.** The card `external-agent-observed` has the rows Status (`external-agent-status`), Cause (`external-agent-reason`, only with a code), Last check, Last success, Credential result (`external-agent-credential-result`, with its time) and Framework.
  - `it.each` over the table above. Assert the exact sentence in its row. For the unknown code, use `<b>x</b>` and assert that the page does not hold `<b>x`. Also test `http-999` and `http-4010`: each one gives the sentence for an unknown code.
  - `it('shows the two facts, also when the status shows only one')`: `timeout` and `REFUSED`: the status is `Not reachable`, and the page also has the sentence for the refused credential.
  - `it('shows a dash for each time before the first check')`.
  - A caller with only `ReadAgents` sees the same card.
- [ ] **Step 2: See them fail.** `pnpm exec vitest run tests/integration/external-agents.test.tsx`. Expected: no `external-agent-status`.
- [ ] **Step 3: Implement.** Use `DateTime` with its default fallback. Keep the title "Observed state".
- [ ] **Step 4: See them pass.** Same command.
- [ ] **Step 5: Add one end-to-end test**, `'the list and the page show the status and the last check'`, in `external-agents.spec.ts`. The world has `http-401`, `REFUSED`, a check time and a stored credential. The list row has `Not authorized` and a `time` element. The page has the two sentences. Then the admin replaces the credential in the card: the credential result changes to `Not known`, and the status to `Not reachable`. Run `moon run agents-console-ts:test-e2e`.
- [ ] **Step 6: README.** Replace the sentence about "Health" with the rule of the status, the meaning of "Last check", and the fact that an old status stays.
- [ ] **Step 7: Mutation.** Ignore `credentialSet` in `externalCredentialResultText`. Two rows of the table must fail. Undo it.
- [ ] **Step 8: Commit.** `feat(ts): the page of an external agent shows the probe and the credential result (SMA-1047)`

---

### Task 14: The gate run before the push

**Files:** None, or the corrections that a gate asks for.

- [ ] **Step 1: Focused Rust checks**, in `rs/`:

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
cargo fmt --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo nextest run --locked -p paigasus-gateway -p paigasus-observability   # the gateway needs Docker for some suites
```

- [ ] **Step 2: Focused TypeScript checks.** Use the Moon targets. `pnpm --filter <package> test` can run nothing and exit 0.

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
moon run ts:lint ts:fmt
moon run paigasus-console-core-ts:typecheck paigasus-console-core-ts:test
moon run agents-console-ts:typecheck agents-console-ts:test agents-console-ts:test-e2e
```

  If a target name does not exist, find it with `moon query tasks`. Do not leave the check out.
- [ ] **Step 3: The full graph.** Commit, run `git fetch origin main`, and run the command between the `ci-targets` markers of the root `CLAUDE.md`. For a failure, follow "Diagnosing an unattributed `moon ci` failure" in that file. Copy the report before a new run.
- [ ] **Step 4: The bash versions of this Mac.** One bash cannot run each gate. Run these again with the other bash, and read those results:

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
/bin/bash ci/affected-graph/run.sh
/opt/homebrew/bin/bash ci/ruff/run.sh
/opt/homebrew/bin/bash ci/next-public/run.sh
/opt/homebrew/bin/bash ci/publish-metadata/run.sh
/opt/homebrew/bin/bash ci/version-lockstep/run.sh
/opt/homebrew/bin/bash ops/nats/check-subjects.sh
( cd rs && cargo nextest run --locked --no-tests=pass -p paigasus-iam --test nats_permissions --test docker_preflight --profile iam-nats )
```

  `ci/actionlint/run.sh` needs bash 5 and a healthy pipe: read its preflight line first.
- [ ] **Step 5: Check the anti-goals** in the diff. No probe sends a POST or a credential. No log line or label has a URL. `git grep -n "AgentCallError::Address"` shows that the POST path has its error of today.
- [ ] **Step 6: Open the pull request.** Do not merge it. The description names the spec deviations below and the limits of spec section 13.

---

## Where each criterion is proved

| Criterion (gateway and console half) | Test | Mutation |
|---|---|---|
| AC 1, 2 | Task 7 `a_healthy_agent_between_slow_ones_is_reported_in_time`; Task 10 `an_agent_that_stops_and_starts_again_changes_its_result` | Tasks 7, 10 |
| AC 3 | Task 10 `a_refused_call_and_a_good_probe_do_not_mix`; Task 9 table of answers | Tasks 9, 10 |
| AC 4, 13 | Task 3 `a_new_credential_result_gives_no_change_signal`, `…_does_not_end_the_stream` | Task 3 |
| AC 6 | Task 4 parity test; Task 10 refused address and redirect | Tasks 4, 10 |
| AC 7 | Task 10 `the_number_of_open_probes_is_exactly_max_parallel` | Task 10 |
| AC 9 | Task 10 `the_claim_is_the_source_of_the_probes` | Task 10 |
| AC 10, 12 | Task 8 holdback tests; Task 9 `a_call_reports_the_credential_result_one_time` | Task 8 |
| AC 11 | Task 7 `a_full_claim_is_followed_when_a_place_is_free` | Task 7 |
| No credential, only `GET` | Task 4 `a_probe_is_a_plain_get`; Task 10 `a_probe_has_no_credential_and_is_a_get` | Task 10 |
| Deny list not ready; `holds_back` | Tasks 4, 7, 10 | Tasks 4, 7 |
| Holdback and a new generation | Task 8 `a_new_route_generation_starts_again` | Task 8 |
| A panic does not stop the gateway | Task 9 | Task 9 |
| A row outside its org | Task 5 `a_row_that_cannot_be_probed_is_dropped`; Task 10 | Task 5 |
| Console status rule, two texts | Tasks 12, 13 | Tasks 12, 13 |

## Spec deviations

1. **The compare for a call report (section 7.4).** The spec compares the call result with the value of the route only. The cached route can be 30 s old. With a route value "accepted", the sequence refused, accepted in that time sends "refused" and then nothing, because the second value is equal to the old route value. The agent host keeps "refused" until the next call after a refresh. That breaks the reading of AC 12 in the same section. **Handling:** the last sent value of the last 60 s wins over the route value (Task 8).
2. **"At most 1 s old" (section 7.4) is not exact.** The report calls run one after the other, because the order of the entries counts. An entry that arrives during a slow call also waits for that call, at most `agents.host.call_timeout_ms` (3 s by default). The claim call that gives the agent also adds at most that time. The limit of 7.2 is then 93 s, not 87 s (owner decisions, 2027-01-01). It stays below 120 s. **Handling:** accept it, and use 93 s in the runbook.
3. **The use of `claim_secs` (sections 5.2 and 7.2).** Section 5.2 says that the gateway counts the time on its clock. Section 7.2 uses the value only for a warning. **Handling:** only the warning (P9).
4. **A full claim with no usable row (section 7.2).** The spec says that a full claim is followed with no wait. **Handling:** when no row can be probed, the worker waits for the tick (P8).
5. **New files (section 11).** The spec puts the worker, the holdback and the report task into one file, and the types into `agent_routes.rs`. **Handling:** P1 and P2.
6. **The test agent (section 11).** The spec asks for a `GET` handler. `TestAgent` answers each method already. It cannot hold a request, which AC 7 needs. **Handling:** `HoldingAgent` (Task 10).
7. **The priming of each series (section 7.5).** **Handling:** the counters only (P12).
