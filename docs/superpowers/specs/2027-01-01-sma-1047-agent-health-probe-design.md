# SMA-1047: a health probe of external agents by the gateway

- **Date:** 2027-01-01
- **Issue:** SMA-1047
- **Decided by:** ADR-0034, and `2026-12-28-sma-1038-external-agents-design.md` ("part 1"), sections
  5.2, 5.3, 6.1 to 6.3, 7.3, 8.6, 10.1, 10.2, 12 and 16
- **Pattern:** the claim of the delivery queue (`delivery_queue.rs`), the route cache of SMA-1063,
  the agent client of SMA-1040
- **State of the code:** read at `94e01e4de`
- **Delivery:** two pull requests. Section 11 has the boundary.
- **Approved:** by the owner on 2027-01-01, with the seven decisions that have the mark [Sven]

Marks: **[ADR]** is decided in ADR-0034 or part 1. **[Read]** is a fact read in the source; nobody
ran the code. **[Call]** is a decision of this document, open for correction. **[Sven]** is a
decision of the owner of 2027-01-01.

## 1. Problem and intent

`agents-console` lists a registered external agent, but it cannot tell if the agent answers. A
developer sees a wrong URL or a stopped service only when a call fails. ADR-0020 says that a service
that is deployed but not reachable must stay visible with its state.

The agent host stores the registry. It cannot make the probe: it has a different network position
than the gateway, and it has no egress path with the address rules of the calls. So the gateway
probes, and the agent host stores the result **[ADR]** (decisions 5 and 13).

## 2. Goals, non-goals, anti-goals

**Goals**

- Each active external agent has a stored reachability, at most two probe periods old.
- The record also holds the credential result of the last real call.
- `agents-console` shows one status for each agent, with the time of the last check.
- The probe work and the report RPC can carry a second probe kind (detection, SMA-1052) with no
  change of the existing fields.

**Non-goals:** a circuit breaker (the gateway refuses no call because of the status), framework
detection, a notification when a status changes, a probe by the agent host, a probe for the protocol
A2A (it comes with SMA-1056), a queue for reports, a history of the status.

**Anti-goals** (the work is a failure if one of these occurs)

- A probe sends a POST, sends the credential of an agent, follows a redirect, or calls an address
  that the egress guard refuses.
- A report changes `version`, `updated_at` or `route_generation`, writes a change record, or ends an
  open stream.
- A late result for an old URL or an old health path sets the state of the new one.
- A fault of the gateway (deny list not ready, agent host address not known) is stored as "not
  reachable".
- A probe result "reachable" removes the credential result "refused".

## 3. What exists today

- **[Read]** The IAM action `ReportAgentObservations` exists, and the role `agent_gateway` holds it
  at Root (`paigasus-iam-core/src/authz/roles.rs:352`). SMA-1039 added them. So this part adds no
  action, no role and no change of `STARTER_POLICY_REVISION`. The issue says "the agent host with the
  IAM action first": the IAM work of pull request 1 is only tests.
- **[Read]** `agent_observation` exists with `reachability`, `reachability_reason`, `last_check_at`
  and `last_success_at` (`m0016_create_external_agent.rs`). It has no due time, no claim and no
  credential result. Nothing writes it except the reset at a change of the URL or of the health path
  (`external_agents.rs:94`, `:475`).
- **[Read]** `ExternalAgentObservation` in `agents.proto:1279` has the four fields of that table.
  `AgentRouteService` has only `ListAgentRoutes`. `AgentRoute` has no credential result.
- **[Read]** `health_path` exists in the table, in the contract, in the rules
  (`application/external_agents/rules.rs`, `checked_health_path`) and in the form of the console.
  The rule refuses `//other.host/x`.
- **[Read]** The gateway has the guarded agent client (`adapters/agent_client.rs`,
  `adapters/egress_guard.rs`): no proxy, no redirect, a resolver that filters each address, the deny
  list, and the private targets of an org. It sends only a POST today.
- **[Read]** The gateway sees the status of a call in `agent_client.rs`: 401 and 403 give
  `AgentCallError::Credential`, a 200 answer that is not an event stream gives `NotSse`.
- **[Read]** `agents-console` has a column "Health" as plain text and a line "Last check" on the
  detail page (SMA-1041). The list has no "Last check", no badge and no reason text.
- **[Read]** A Helikon agent answers `GET /healthz` with 200 and no credential check (SMA-1046).

## 4. Decisions

| # | Question | Decision | Mark |
|---|---|---|---|
| 1 | RPC names and action | `ClaimAgentProbes` and `ReportAgentObservations` on `AgentRouteService`, both with `ReportAgentObservations` on the Root node | [ADR] |
| 2 | Stored state | Two fields: reachability (a probe writes it) and the credential result (a real call writes it) | [ADR] |
| 3 | Fence | A claim id and the `route_generation`. A report with an old value changes nothing | [ADR] |
| 4 | Periods | The agent host owns them: health 60 s with 10 % jitter, claim 60 s. The gateway asks each 15 s for at most 50 rows | [ADR] |
| 4a | Start of the period | The claim sets the next due time, not the report. Part 1, 10.2 says the report (section 5.4) | [Sven] |
| 5 | Disabled agents | Probed. Archived agents are not probed | [ADR] |
| 6 | Probe target | With a health path: `GET` origin and path, 2xx is "reachable". With none: `GET /` on the origin, each HTTP answer is "reachable". No credential | [ADR] |
| 7 | The size of a claim | The gateway claims only as many rows as it has free probe places, at most 50. A claim that returns as many rows as it asked for is followed by a new claim when a place is free (section 7.2) | [Sven] |
| 8 | Reason of a failed probe | A closed list in the contract. The agent host makes the stored code (section 5.4) | [Call] |
| 9 | A change of the credential | A set and a removal of the credential set the credential result back to "not known" (section 5.5) | [Sven] |
| 10 | A change of the health path | It ends the open claim, so that a late result does not apply (section 5.5) | [Call] |
| 11 | Report of a call result | Through a bounded channel and one background task. The call does not wait (section 7.4) | [Call] |
| 12 | The status that the console shows | One status from the two fields. "Not reachable" wins when no HTTP answer came. "Not authorized" wins when an HTTP answer came (section 8) | [Sven] |
| 13 | A status that is old | The console shows the time of the last check and no separate "old" state (section 8) | [Sven] |
| 14 | A2A | No A2A probe in this part. It moves to SMA-1056. The registry accepts only `ag_ui` today | [Sven] |
| 15 | The `user-agent` of a probe | `paigasus-gateway-probe` (section 6.1) | [Sven] |

## 5. The agent host (pull request 1)

### 5.1 Storage

Migration `m0018_add_agent_probe_work` **[Read: `m0017_add_agent_credential` is the last one]**. It
adds these columns to `agent_observation`:

| Column | Rule |
|---|---|
| `credential_result` | `text NOT NULL DEFAULT 'not_known'`, one of `not_known`, `accepted`, `refused` |
| `credential_checked_at` | `timestamptz`, null before the first report of a call |
| `health_due_at` | `timestamptz NOT NULL DEFAULT now()`. Each existing row is due at once |
| `health_claim_expires_at` | `timestamptz`, null when no claim is open |
| `health_claim_seq` | `bigint NOT NULL DEFAULT 0`. It increases with each claim and with each reset |

- An index on `health_due_at` serves the claim query.
- An archive sets `health_due_at = 'infinity'` and `health_claim_expires_at = NULL` in its
  transaction. So archived rows are not at the start of the index. The migration does the same for
  rows that are archived today.
- The names have the prefix `health_`. SMA-1052 adds a second set with the prefix `detection_`
  **[ADR]** (separate due times for the two kinds).
- `REQUIRED_MIGRATION` changes in the two places of `paigasus-egress-core/src/control.rs` (`:25` and
  the literal in the test at `:357`) **[Read]**.
- The registration makes the row, as today. The default makes a new agent due at once.

### 5.2 The contract

In `contracts/proto/paigasus/agents/v1/agents.proto`. Each change adds a field, a message or an
RPC. The `buf` breaking check has the mode `FILE`, and additions pass it.

```proto
enum AgentCredentialResult {
  AGENT_CREDENTIAL_RESULT_UNSPECIFIED = 0;
  AGENT_CREDENTIAL_RESULT_NOT_KNOWN = 1;
  AGENT_CREDENTIAL_RESULT_ACCEPTED = 2;
  AGENT_CREDENTIAL_RESULT_REFUSED = 3;
}

enum AgentProbeKind {
  AGENT_PROBE_KIND_UNSPECIFIED = 0;
  AGENT_PROBE_KIND_HEALTH = 1;   // SMA-1052 adds DETECTION
}

enum AgentProbeFailure {
  AGENT_PROBE_FAILURE_UNSPECIFIED = 0;
  AGENT_PROBE_FAILURE_ADDRESS_REFUSED = 1;
  AGENT_PROBE_FAILURE_DNS = 2;
  AGENT_PROBE_FAILURE_CONNECT = 3;
  AGENT_PROBE_FAILURE_TLS = 4;
  AGENT_PROBE_FAILURE_TIMEOUT = 5;
  AGENT_PROBE_FAILURE_REDIRECT = 6;
  AGENT_PROBE_FAILURE_HTTP_STATUS = 7;
}
```

- `ExternalAgentObservation` gets `credential_result = 5` and `credential_check_time = 6`.
- `AgentRoute` gets `credential_result = 11`. The comment "no health state" stays true: the
  reachability is not in the route answer.
- `ClaimAgentProbesRequest { uint32 max = 1; repeated AgentProbeKind kinds = 2; }`. The agent host
  uses at most 50. `kinds` names the probe kinds that this gateway can run. An empty list means
  health only. The agent host returns no row of a kind that is not in the list. So a gateway of this
  part never takes detection work away from a later gateway (the pattern is
  `accepts_sealed_credentials`, `agents.proto:1533-1539` **[Read]**).
- `ClaimAgentProbesResponse { repeated AgentProbe probes = 1; uint32 claim_secs = 2; }`. The
  second field is the length of the claim, not a time of day. The gateway counts it on its own
  monotonic clock from the moment when it sent the claim. So a difference between the clocks of the
  two services has no effect.
- `AgentProbe`: `agent_prn`, `org_prn`, `kind`, `url`, `health_path` (empty when there is none),
  `protocol`, `protocol_version`, `route_generation`, `claim_id`. It holds no credential and no
  label. `claim_id` is a text that only the agent host reads.
- `ReportAgentObservationsRequest { repeated AgentObservationReport reports = 1; }`, at most 100
  entries. A longer list is `INVALID_ARGUMENT`. The agent host applies the entries in their order.
- `AgentObservationReport`: `agent_prn`, `route_generation`, and a `oneof`:
  - `health`: `claim_id`, `reachable` (bool), `failure` (`AgentProbeFailure`), `http_status`.
  - `credential`: `result` (`ACCEPTED` or `REFUSED`). It has no claim id **[ADR]**.
  - SMA-1052 adds a third member for a detection result.
- `ReportAgentObservationsResponse { uint32 applied = 1; uint32 ignored = 2; }`. An entry that the
  fence refuses is not an error of the call.

The REST view of an external agent (`adapters/http/external_agents/dto.rs`) gets the two new
observation fields. The two gateway RPCs get no REST route.

### 5.3 Authorization

**[ADR]** The two RPCs call `authorize_root(.., "ReportAgentObservations")` **[Read]**
(`application/auth.rs`). They do not use the key scope rule. A claim changes rows, so it needs the
write action.

- A key without the action gets `PERMISSION_DENIED` on the two RPCs.
- A key with only `agent_gateway` gets `PERMISSION_DENIED` on `UpdateExternalAgent` and
  `SetExternalAgentEnabled`. That is true today, and a test pins it (acceptance criterion 5).

### 5.4 The claim and the report

**Lock first, then check in a new statement.** The rule is in `rs/CLAUDE.md` ("Postgres fences"),
and `external_agents.rs:5-7` states it for this table **[Read]**. A statement that waits for a lock
on `agent_observation` and reads `agent_external` in the same statement sees the old
`agent_external` row after the wait. So an admin change that commits during the wait would not stop
a late report. The first draft of this document had that defect. Each write below is one short
transaction with two steps.

**The claim.** The pattern is `delivery_queue.rs` **[Read]**: candidates with no lock (`:123-131`),
a lock (`:135-138`), a second check under the lock (`:204-216`) and the claim (`:253`).

1. In one transaction, select and lock the due rows of `agent_observation` only
   (`FOR UPDATE OF o SKIP LOCKED`), in the order of `health_due_at`, with the limit `max`. A row is
   due when `health_due_at <= now()` and no claim is open (`health_claim_expires_at` is null or in
   the past). The agent is external and not archived. The `enabled` flag is not a condition. The
   rows are of each org.
2. Update these rows: `health_claim_expires_at = clock_timestamp() + claim_secs`,
   `health_claim_seq + 1`, and `health_due_at = now() + health_period_secs` with a random factor
   from 0.9 to 1.1.
3. In a new statement of the same transaction, read the URL, the health path, the protocol and the
   `route_generation` of these agents. `agent_external` gets no lock. A row whose agent is archived
   at this step is not returned.

`claim_id` holds the new `health_claim_seq`.

**The claim sets the next due time [Sven].** Part 1, 10.2 says "a good result sets the next due
time". This document moves it to the claim. Reason: with the due time at the report, the period of
an agent grows by the time that its probe and its report need. One slow group of agents then moves
each healthy agent past the two periods of acceptance criteria 1 and 2. With the due time at the
claim, an agent is due each 54 s to 66 s, whatever the probe needs. A claim with no report needs no
second rule: the row is due again at its next due time, and not before the claim ended.

**A health report.** One transaction for each entry:

1. Lock the row of `agent_observation` (`FOR UPDATE`).
2. In a new statement, change the row only when each of these is true: the agent is external and
   not archived, `health_claim_seq` is the value of the `claim_id`, and `route_generation` of
   `agent_external` is the value of the entry.

It sets `reachability`, `reachability_reason`, `last_check_at = now()`, `last_success_at = now()`
for a reachable result, and `health_claim_expires_at = NULL`. It does not change
`credential_result` and it does not move the due time. The time is the clock of the agent host.

- When the claim id is equal and only the `route_generation` differs, the result is not stored. The
  statement ends the claim and sets `health_due_at = now()`. Reason: a change of the enabled flag or
  of an entry path during a probe must not delay the status by one period. The entry counts as
  "ignored".
- A claim whose time ended, but which no second claim replaced, still applies. That is the rule of
  the delivery queue **[Read]**.

**The stored reason.** The agent host makes it from the enum: `address-refused`, `dns-failed`,
`connect-failed`, `tls-failed`, `timeout`, `redirect`, and `http-<status>` for `HTTP_STATUS` with a
status from 100 to 599. A reachable result stores an empty reason. An entry with `UNSPECIFIED`, or
with `HTTP_STATUS` and a status outside the range, is ignored. So a holder of the gateway credential
cannot store free text (threat T7 of part 1).

**A credential report.** One transaction: lock the row of `agent_observation`, then, in a new
statement, change it only when the agent is external and not archived and the `route_generation` of
`agent_external` is equal. It sets `credential_result` and `credential_checked_at = now()`. It moves
no due time and it does not change the reachability. This report has no claim id, so the second
statement is its only fence.

**The order of the locks.** An admin write locks `agent` first, then writes `agent_external`, then
resets `agent_observation` **[Read]** (`external_agents.rs:467-476`). A report locks only
`agent_observation`. So a report and an admin write cannot block each other in a circle.

**No other write.** The claim and the two reports write only `agent_observation`. So a report cannot
change `version`, `updated_at` or `route_generation`, and it makes no row in `agent_change`
**[ADR]**.

### 5.5 Resets

- **[ADR]** A change of the URL sets the two fields back to their first values. Today the reset
  covers only the reachability. It gets `credential_result = 'not_known'` and
  `credential_checked_at = NULL`.
- **[Call]** A change of the URL or of the health path also sets `health_due_at = now()`, sets
  `health_claim_expires_at = NULL` and adds one to `health_claim_seq`. Reason: the health path is
  not a route field **[Read]** (`paigasus-agent-host-core/src/external_agent.rs:134-150`), so its
  change does not increase `route_generation`. Without the new sequence value, a late result for the
  old path would apply to the new path.
- **[Sven]** A set and a removal of the credential set only the credential result back to "not
  known". Reason: after an admin corrects a credential, "not authorized" would stay until the next
  real call. The set increases `route_generation` **[Read]**, so a late "refused" report for the old
  credential is ignored. A reseal does not reset: it does not change the value of the credential.
- A change of only the health path keeps the credential result.

### 5.6 Settings

`[external_agents]` in the agent host gets **[ADR]**: `health_period_secs = 60` and `claim_secs = 60`.
The jitter of 10 % is a constant. The smallest permitted value of each setting is 10. The tests use
a constructor with shorter values, not the config file. `detection_period_secs` comes with
SMA-1052.

### 5.7 The route answer

`ListAgentRoutes` returns the stored `credential_result` of each route **[ADR]**. A change of it
does not change `route_generation`.

### 5.8 Metric

- `agent_host_agent_observation_reports_total{kind, result}` with `kind` = `health` or `credential`
  and `result` = `applied` or `ignored`.
- `agent_host_agent_probe_lag_seconds`: at each claim that returns a row, the age of the oldest due
  time of the claimed rows. It shows that the gateways fall behind. A value above one period for
  some minutes needs a larger `max_parallel` or one more replica. The runbook says it.

The names go into `paigasus-observability/src/names.rs`. No label holds an org or an agent.

## 6. The probe (pull request 2)

### 6.1 The request

- The method is `GET`. The gateway has no code path that sends a different method for a probe.
- The target is the origin of the claimed URL, with the health path as its path, or `/` when the
  claim has no health path. The gateway sets the path on the parsed URL, so the path cannot change
  the host **[ADR]**. A query and a fragment are never set.
- The headers are `user-agent: paigasus-gateway-probe` and `accept: */*` **[Sven]**. A separate
  `user-agent` lets the developer of an agent tell a probe from a call in the log. No credential, no
  cookie, no header of a caller.
- The gateway does not read the body.
- The probe has one time limit for the whole request: `[agents.probe] timeout_ms`, default 5000.

### 6.2 The egress guard

The probe uses the guarded clients of the agent calls **[Read]** (`AgentClients`,
`GuardedClients::pick(org, scheme)`), and each check that `AgentClients::start` makes before a POST:

- no user info in the URL;
- the deny list is ready, and it does not hold back the host and port;
- a literal IP address passes the address policy;
- the resolver filters each address of a host name;
- `http` is possible only inside a private target of the org of the agent;
- no proxy, no redirect, no connection reuse, no retry.

The shared checks move to one function that the POST and the probe call. A probe must not have a
second copy of the rules.

**The function has three results: permitted, refused, gateway not ready.** Today
`AgentClients::start` maps "deny list not ready", `holds_back` and a real refusal to one value,
`AgentCallError::Address` **[Read]** (`agent_client.rs:119-133`). `holds_back` is true only while
the gateway cannot resolve one of its own dependencies. So "not ready" and `holds_back` are "gateway
not ready", and only "refused" makes a report. The POST path keeps its error of today for the two
cases.

The worker also checks that the `agent_prn` of a claimed row belongs to its `org_prn`, as the route
source does **[Read]** (`source.rs:165-174`). The org selects the private targets. A row that fails
is dropped with no report.

### 6.3 The result

| Case | Result | Failure |
|---|---|---|
| The guard refuses the URL, the scheme or each address | not reachable | `ADDRESS_REFUSED` |
| The host name does not resolve | not reachable | `DNS` |
| The connection fails | not reachable | `CONNECT` |
| The TLS handshake or the certificate fails | not reachable | `TLS` |
| The time limit ends | not reachable | `TIMEOUT` |
| With a health path: a 2xx status | reachable | |
| With a health path: a 3xx status | not reachable | `REDIRECT` |
| With a health path: each other status | not reachable | `HTTP_STATUS`, with the status |
| With no health path: each HTTP answer, a 3xx status too | reachable | |

- When the client library does not tell a DNS fault from a connection fault, the result is
  `CONNECT`. The builder decides this from the error types.
- **A fault of the gateway gives no report.** When the shared function says "gateway not ready"
  (6.2), the gateway does not probe and does not report. The row is due again at its next due time.
  The agent is not the cause, so the state must not say "not reachable". The worker makes no claim
  at all while the deny list is not ready (7.2).
- A 401 answer on a health path is "not reachable" with `http-401`. The health route must need no
  credential. The runbook says it.
- With no health path, a 401 answer is "reachable". A probe never writes the credential result
  **[ADR]**: a `GET` to a POST endpoint does not show reliably if a credential is correct.

## 7. The probe worker and the reports (pull request 2)

### 7.1 Settings

`[agents.probe]` in the gateway config: `enabled` (default true, **[ADR]**), `max_parallel` (default
16, 1 to 64) and `timeout_ms` (default 5000, 500 to 30000). The worker runs only when
`[agents] enabled` and `[agents.probe] enabled` are true. The claim interval of 15 s and the largest
claim of 50 rows are constants, with a test constructor for other values, as `AgentRouteSettings`
has.

### 7.2 The loop

Approaches for the claim:

- **A: claim 50, probe the batch, report it at its end, claim again.** The first draft. A row waits
  in the batch for a probe place, and its result waits for the end of the batch. With 49 agents that
  time out, one healthy agent gets its status more than 150 s after it changed. That breaks
  acceptance criteria 1 and 2. A pair of settings such as `max_parallel = 1` and a long time limit
  also lets claimed rows wait past the end of their claim.
- **B (selected): claim only what can start now.** The worker asks for `min(50, free places)` rows.
  Each claimed row starts its probe at once. Each result goes to the report task when the probe
  ends. No row waits while it is claimed, so one gateway cannot hold work that it does not do.
- **C: one report RPC for each result.** Each report costs two IAM calls in the agent host (part 1,
  6.2). Rejected for this cost. B sends results in groups (7.4).

The loop, one task for each gateway replica:

1. Wait for the tick of 15 s, or, after a full claim, for a free probe place. The first tick has a
   random delay of 0 to 15 s, so that the replicas of one deployment do not ask at the same moment.
2. If the deny list is not ready, make no claim. Write a log line one time for each change of that
   state, count it, and go to step 1. Reason: a replica that cannot probe must not take the work of
   the replicas that can.
3. Call `ClaimAgentProbes(max = min(50, free places), kinds = [HEALTH])`.
4. Start one probe for each row, each on one probe place. Put each result into the report channel
   (7.4) when it is there.
5. A claim is full when it returns as many rows as it asked for. After a full claim, go to step 1
   with no wait for the tick. Else wait for the tick.

- **Acceptance criterion 11 [Sven].** The issue says "a claim that returns 50 rows is followed at
  once by a new claim". In approach B, a claim has 50 rows only when `max_parallel` is 50 or more.
  This document reads the criterion as: a full claim is followed by a new claim as soon as a probe
  place is free, with no wait for the tick. The test uses `max_parallel = 50` for the literal case,
  and a smaller value for the general case.
- **The time until a status changes.** An agent is due again at most 66 s after its last claim. The
  next claim starts at most 15 s later, and its call needs at most `agents.host.call_timeout_ms`
  (3 s). The tick counts from the start of a claim, so only this one claim call adds time. The probe
  needs at most `timeout_ms` (5 s), and the report task sends the result at most 1 s + 3 s later
  (7.4). So the limit is 66 + 15 + 3 + 5 + 1 + 3 = 93 s (owner decision, 2027-01-01), below two
  periods (120 s), while the replicas have free probe places and the report task is not behind.
  With the default values, one replica
  completes at least 192 probes in a minute when each agent times out. Above that load, the rows
  wait in the agent host, in the order of their due time, and the lag metric of 5.8 shows it.
- The answer holds `claim_secs`. When `claim_secs` is not larger than the time limit of a probe plus
  2 s, the worker writes a warning one time: a second replica can then claim an agent while the
  first probe runs. Each duration calculation saturates at zero.
- A failed claim is a log line and a metric, and the loop continues at step 1. The answer
  `UNIMPLEMENTED` of an old agent host makes the loop wait 300 s before the next claim.
- A row with an unknown `kind` or an unknown protocol is dropped with no report.
- **The two tasks are not in the server set [Call].** `AgentRuntime::run` joins its parts with
  `tokio::join!`, and a panic in one part stops the gateway through `supervise` **[Read]**
  (`runtime.rs:164-180`, `:393-462`). A defect in an optional probe must not stop the model traffic
  (part 1, 7.5). So the worker and the report task run as `DecisionLogTasks` does **[Read]**
  (`runtime.rs:464-503`): outside the server set. When one of them ends or panics, the gateway
  writes a log line, counts it and continues with no probe. The two tasks stop with the shutdown
  signal, and they do not wait for open probes.

### 7.3 The route cache

- `AgentRoute` of the gateway gets `credential_result`. A missing value of an old agent host reads
  as "not known".
- **The field is not part of the "route changed" signal.** Today the equality of two route lists
  drives the signal that wakes open streams **[Read]** (`application/agent_routes.rs:189`). The
  compare for that signal becomes a named function that leaves the new field out. Else each report
  of a credential result wakes each open stream of the org. `AgentRoute` keeps its derived
  `PartialEq` with each field, so that a decode test with `==` still proves the new field
  (`source.rs:207-231`).
- A stream ends only on a different `route_generation` **[Read]** (`ended()`), and a report does not
  change it. A test pins it (acceptance criteria 4 and 13).
- The probe worker does not read the route cache and does not load an entry. The cache has entries
  only for an org that had a call. The claim is the source of the probe list (acceptance criterion
  9).

### 7.4 The reports

**One channel and one task.** Health results and call results go into one bounded channel (256
entries). One background task sends them with `ReportAgentObservations`. It sends when it has 100
entries, or 1 s after the first entry that waits. So a batch of probes costs a small number of RPCs.
The report calls run one after the other, because the agent host applies the entries in their order.
An entry that arrives during a slow call also waits for that call, at most
`agents.host.call_timeout_ms` (3 s by default). So a result is at most 1 s + 3 s old when it goes out
(owner decision, 2027-01-01). This holds while the report task is not behind: more than 100 entries that wait
need more than one call.

- A probe waits for a place in the channel. A call never waits: when the channel is full, the report
  of a call is dropped and a metric counts it.
- A report RPC that fails is a log line and a metric. Its entries are dropped **[ADR]**. No queue
  keeps them.
- After an `UNIMPLEMENTED` answer, the task drops each entry for 300 s.

**The report of a call result.** After `AgentClients::start` returns, `agent_run.rs` compares the
result with the **known value** (owner decision, 2027-01-01). The known value is the last value that
this replica sent for the same agent and the same `route_generation` in the last 60 s. When there is
none, it is the `credential_result` of the route that the call used:

| Result of the call | Value |
|---|---|
| Status 200, also when the answer is not an event stream (`NotSse`) | accepted |
| Status 401 or 403 (`AgentCallError::Credential`) | refused |
| Each other result | no value, no report |

- When the value differs from the known value, the gateway makes a report with the
  `route_generation` of that route **[ADR]**. The last sent value is first, because the cached route
  can be old: about 1 s with the route event, and a little more than 30 s without it. The limit
  comes from the change feed of SMA-1175, not from a poll: a report that changes the stored value
  gets a change number, and each gateway then loads the routes of the organization again (changed
  on 2027-01-02 with SMA-1175, spec 5.2 of that issue). With a route value "accepted", the sequence
  refused, accepted in that time must give two reports. A compare with the route value only loses
  the second one.
- An agent with no stored credential that answers 200 gets "accepted". The value says that the
  agent accepted the call, with or without a credential.
- **The holdback [ADR].** A replica compares a value with the last value that it sent for the same
  agent and the same `route_generation`. It holds back a value that is equal to that last value for
  60 s. A report with a different value is not held back. The
  state is a map from (agent, `route_generation`) to the last value and its time. It has at most
  10 000 entries, and an entry older than 60 s can go.
  - The `route_generation` is in the key **[Call]**. After a change of the URL or of the credential,
    the stored value is "not known" again. A 200 answer in the 60 s after an older "accepted" must
    give a new report (acceptance criterion 10, and part 1, 10.1).
  - The sequence accepted, refused, accepted in 60 s gives three reports. Each one differs from the
    report before it. This is the reading of acceptance criterion 12 in this document.
- The 60 s start when the report goes into the channel. A report that fails is dropped, and the next
  one for the same value can go after 60 s. So a failing agent host does not get a report for each
  call.
- The open of a credential that fails in the gateway makes no call, so it gives no report.

### 7.5 Metrics and logs

In `names.rs`, with a description in `main.rs`, and each series primed at 0:

- `gateway_agent_probes_total{result}`: `reachable`, `not_reachable`, `skipped`.
- `gateway_agent_probe_worker_pauses_total{reason}`: `not_ready`, `host_unimplemented`,
  `task_ended`.
- `gateway_agent_probe_duration_seconds`.
- `gateway_agent_probe_claims_total{result}`: `ok`, `full`, `failed`.
- `gateway_agent_observation_reports_total{kind, result}`: `kind` is `health` or `credential`;
  `result` is `sent`, `failed`, `held_back`, `dropped`.

No label holds an org, an agent or a URL. A log line of a probe holds the agent id and the failure
code, and never a URL or a path.

## 8. The console (pull request 2)

**One status from the two fields [Sven].** The rule, first match:

1. Reachability "not reachable" with a reason that says that no HTTP answer came (`address-refused`,
   `dns-failed`, `connect-failed`, `tls-failed`, `timeout`): **Not reachable**.
2. Credential result "refused": **Not authorized**.
3. Reachability "not reachable" (an HTTP answer came: `http-<status>` or `redirect`): **Not
   reachable**.
4. Reachability "reachable": **Reachable**.
5. Else: **Not checked**.

Reasons:

- Part 1, 10.1 says that the console shows "not authorized" when the second field is "refused". But
  the probe runs each 60 s, and the credential result changes only with a real call. When an agent
  stops after a refused call, "Not authorized" would stay for an unlimited time, and acceptance
  criterion 1 asks for "not reachable". So a probe with no HTTP answer wins.
- An agent that protects its health path answers 401 to the probe and 401 to the call. The cause is
  the credential, not the network. So "refused" wins over a probe that got an HTTP answer
  (acceptance criterion 3).
- The detail page always shows the two fields, so the rule hides no fact.

- **The list.** The column "Health" becomes "Status", with a `Badge` of `@paigasus/ui`: the tone
  `warning` for "Not reachable" and "Not authorized", `neutral` for "Reachable", `muted` for "Not
  checked". A new column "Last check" uses `DateTime`, with a dash before the first probe.
- **The detail page**, card "Observed state": the status badge; a sentence for the reason code; the
  last check; the last success; the credential result with its time.
- The reason sentences are in `external-copy.ts`: one for each code of 5.4, and one for an unknown
  code. "Not authorized" has two texts: "The agent refused the credential of the gateway at the last
  call", and, when no credential is set, "The agent asks for a credential, and none is set".
- **No "old" state [Sven].** When no gateway probes, the last status stays. The time of the last
  check is next to the status in the list and on the detail page. A rule such as "older than 5
  minutes is old" needs the period of the agent host in the console, and it is not in this part.
- Each value of an agent shows as plain text. The reason code is a code of Paigasus, not text of the
  agent.
- The shared test double `paigasus-console-core/testing/fake-external-agents.ts` gets seed fields
  for the last check, the reason and the credential result. It emits no `lastCheckTime` today
  **[Read]**. It also gets the reset rules of 5.5: today it resets only the reachability (`:229`).
- `ts/packages/paigasus-sdk/src/agents.ts` exports the enums by name **[Read]** (`:12-31`).
  `AgentCredentialResult` joins that list.
- The credential result on the detail page has a text for "accepted" with no stored credential:
  the agent accepted the call, and no credential is set.
- `tests/unit/console-tables.test.tsx` pins the exact headers and row fields **[Read]**. It changes
  with the columns.

## 9. Rollout and version skew

| Agent host | Gateway | Result |
|---|---|---|
| new | old | No probe and no report. Each status is "Not checked". The route answer has one more field that the old gateway ignores. |
| old | new | The claim gets `UNIMPLEMENTED`. The worker waits 300 s and tries again. The credential result of each route is "not known", so a call makes a report, which is dropped. |
| new | new, `probe.enabled = false` | No reachability. The credential result still comes from real calls. |

The order is: the agent host first (pull request 1), then the gateway and the console. A rollback of
the agent host after `m0018` uses a manual SQL block in the README of the agent host, with a test
that runs it, as `m0017` has **[Read]** (`paigasus-agent-host/README.md:1017-1043`,
`tests/schema_pg.rs:1725`). It needs no database restore.

The console of pull request 2 reads two new observation fields. With an old agent host they are
absent, and the status comes from the reachability alone.

## 10. Threats

- **T1 of part 1 (SSRF through the probe).** The probe has the address rules of a call, in one
  shared function (6.2). The health path cannot change the host. With no health path, the result
  tells only "an HTTP answer came" for an address that the guard permits.
- **T7 of part 1 (a stolen gateway credential for the agent host).** The holder can write false
  states and can claim work so that no probe runs. The closed failure list limits the stored values
  (5.4). The holder cannot change the registry.
- **A probe as a load on an agent.** One `GET` for each agent and period, with no body read. The
  claim gives one replica the work (acceptance criterion 8).
- **The status as an oracle for a tenant admin.** An admin with a private target can register an
  address in that range and read if it answers. Part 1, 8.6 accepts this with `denied_targets` as
  the control.

## 11. Delivery: two pull requests

The spec and the two plans are on the branch of pull request 1.

**Pull request 1: the agent host and the contract.** Branch `feature/sma-1047-agent-health-probe`.

- `agents.proto` and the generated code for Rust, Python and TypeScript (sections 5.2).
- `m0018`, the claim and report statements, the resets, the two RPC handlers, the settings, the
  route answer, the REST view, the metric (section 5).
- `REQUIRED_MIGRATION`, and the other places that name the last migration **[Read]**: the README of
  the agent host (a block `#### m0018` with its test, the order text near `:1064` and `:1103`, the
  sidecar text near `:2427`), `tests/schema_pg.rs` (the `down` counts and the stand-in name
  `m0018_unknown` near `:633`), `tests/memory_pg.rs:401`, `tests/outbox_schema_pg.rs:151`,
  `paigasus-egress-proxy/README.md:11` and `egress-proxy.toml.example:6`. The builder searches for
  `m0017` to find each place.
- The export of `AgentCredentialResult` in `ts/packages/paigasus-sdk/src/agents.ts`.
- Tests of the IAM decision for the two RPCs. No new action.
- The fake agent host of the gateway tests (`tests/support/agent_host.rs`) compiles with the new
  service trait. It answers `UNIMPLEMENTED` for the two RPCs until pull request 2.
- After this pull request, nothing calls the two RPCs. The status of each agent stays "Not checked".

**Pull request 2: the gateway and the console.** A second branch with `sma-1047` in its name, made
from `main` after pull request 1 is merged.

- The probe, the worker, the reports, the settings, the metrics (sections 6 and 7).
- `agents-console` (section 8), the runbook `docs/ops/RUNBOOK-external-agents.md`, the README line
  of the console, `gateway.toml.example`.

A note for the owner: Linear moved an issue with two pull requests to Done at the merge of the first
one in earlier work. Check the state of SMA-1047 after pull request 1 is merged.

**Gateway files that pull request 2 changes** (for the work that runs in parallel on the call path):

| File | Change |
|---|---|
| `src/application/agent_run.rs` | Compare the call result with the route value, and put a report into the channel (7.4). SMA-1044 changes this file too. |
| `src/adapters/agent_client.rs` | The shared guard function with three results, and the `GET` probe (6.1, 6.2) |
| `src/application/agent_probe.rs` (new) | The worker, the holdback, the report task |
| `src/domain/agent_routes.rs` | `credential_result` on the route, the probe and report types, the ports |
| `src/application/agent_routes.rs` | The "route changed" compare without the new field (7.3) |
| `src/adapters/agent_host/source.rs` (or a new file next to it) | Decode the new field; the claim and report client |
| `src/runtime.rs`, `src/main.rs` | The two tasks outside the server set (7.2), the metric descriptions |
| `src/config.rs`, `gateway.toml.example` | `[agents.probe]` |
| `paigasus-observability/src/names.rs` | The metric names. SMA-1044 and the usage work can add names here too. |
| `tests/support/agent_host.rs`, `tests/support/agent_proxy.rs`, new test files | The two RPCs in the fake, a `GET` handler in the test agent |

## 12. Tests for the acceptance criteria

| AC | Test | Place |
|---|---|---|
| 1, 2 | The test agent stops: the next claimed probe reports "not reachable", and the stored state changes. It starts again: "reachable". The limit is the formula of 7.2 (93 s). One gateway test with a paused clock has 50 agents, 49 of them time out, and one stops and starts again: the report of that one leaves the gateway at most `timeout_ms` + 1 s after its claim. One agent host test proves that the next due time counts from the claim and is at most 66 s later. | Gateway test with the fake agent host; agent host test |
| 3 | A call with a 401 answer stores "refused", and the reachability does not change. A later probe result "reachable" keeps "refused". | Gateway, agent host |
| 4, 13 | A report of each kind changes no `version`, `updated_at`, `route_generation` and no row of `agent_change`. A reload of the routes that shows only a new credential result sends no "route changed" signal and ends no stream (SMA-1175, 2027-01-02: a reload after the change number of the report, in place of the refresh of the poll). | Agent host, gateway |
| 5 | A key without the action gets `PERMISSION_DENIED` on the two RPCs. A key with only `agent_gateway` cannot update or disable an agent. | Agent host, `paigasus-iam/tests/agent_gateway_authz.rs` |
| 6 | A probe of a refused address makes no connection and reports `ADDRESS_REFUSED`. A 3xx answer is not followed: the test agent counts the requests on the redirect target. The probe of a URL is refused exactly when a call to it is refused. | Gateway |
| 7 | 50 agents that hold each request: the largest number of open requests that the test agent sees is exactly `max_parallel`. A value below it fails the test too, so a worker with one probe at a time does not pass. | Gateway |
| 8 | Two connections: the first claim transaction stays open while the second claim runs. The second one does not wait and returns no row of the first one. A second claim in the claim time returns no row of the first one. | Agent host, with a real database |
| 9 | The claim returns an agent of an org for which the gateway has no cache entry, and the probe runs. | Gateway |
| 10, 12 | After "not known" or "refused", a 200 answer gives one report "accepted". A second call with the same result in 60 s gives none. A call with the other result in 60 s gives one. | Gateway |
| 11 | With `max_parallel = 50`: a claim that returns 50 rows is followed by a new claim before the next tick, when a place is free. A claim with 49 rows is not. The same with `max_parallel = 8` and 8 rows. | Gateway, with a paused clock |

More tests, from part 1, section 16, and from this document:

- A report with an old claim id or an old `route_generation` changes nothing, for the two kinds.
- A change of the health path makes a late result for the old path change nothing (5.5).
- A change of the URL sets the two fields back, and the agent is due at once.
- A set and a removal of the credential set only the credential result back.
- A disabled agent is claimed. An archived agent is not.
- A probe sends no `authorization` header, also for an agent with a credential. No request of the
  worker has a method other than `GET`.
- A report entry with an unknown failure value or a status outside 100 to 599 is ignored.
- A gateway whose deny list is not ready sends no `ClaimAgentProbes`. A probe whose host the deny
  list holds back (`holds_back`) gives no report.
- Two connections, for the fence of 5.4: an admin transaction that changes the credential stays open
  after its writes, a "refused" report with the old `route_generation` starts, the admin commits:
  the credential result is "not known". The same for a claim and a change of the health path: the
  claim returns the new path, or a late result for the old path changes nothing.
- A health report with the right claim id and an old `route_generation` stores nothing and makes the
  agent due at once.
- The holdback: accepted, a change of `route_generation`, accepted in 60 s gives two reports.
- A panic in the probe worker does not stop the gateway.
- A claim with `kinds = [HEALTH]`, and one with an empty list, return only health rows.
- A claimed row whose `agent_prn` is not below its `org_prn` gets no probe.
- The console: an agent with `http-401` and "refused" shows "Not authorized"; with `timeout` and
  "refused" it shows "Not reachable".
- The console: each line of the rule of section 8, and the two texts of "Not authorized".

Each test must fail when the code that it proves is removed. The plan names the mutation for each
acceptance criterion.

## 13. Not verified

- No test runs a real agent host, a real gateway and a real agent together. The kind suite uses a
  gateway stub **[Read]**. Acceptance criteria 1 and 2 are proved in two halves (section 12). An
  end-to-end test is a follow-up.
- The facts marked **[Read]** come from three search agents and from direct reads of
  `agents.proto`, `external_agents.rs`, `m0016` and `external_agent.rs`. Nobody ran the code.
- That `reqwest` gives separate error types for DNS, connection, TLS and time limit (6.3).
- That a Helikon agent with its `AuthLayer` answers 401 to `GET /`. It was inferred from the axum
  source, not measured. The probe result is "reachable" in each case.
- The chart: whether the new settings of the agent host need a value in a chart projection. The
  builder reads `charts/CLAUDE.md`.

## 14. Left to the builder

The exact names of columns, messages, fields, metrics and error texts; the encoding of `claim_id`;
the ranges of the settings; the split into commits; the form of the shared guard function; the size
of the holdback map; the wording of the console texts.
