# Gateway usage: the read API (SMA-1156, SMA-1157, SMA-1158, SMA-1159) — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task by task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The gateway serves `paigasus.gateway.v1.UsageService` over gRPC from its usage database. The Usage and Spend pages of the gateway console then show real data. A caller sees only the scope that IAM allows, or only their own calls.

**Architecture:** A port `UsageReader` in the domain has one Postgres adapter with its own small read-only pool. A use case authenticates the caller, asks IAM, and makes a `UsageView`. Each reader method needs that value, so no query can run without a checked scope. A tonic server with optional TLS serves the four calls on its own port. The capability `gateway.usage` follows the configuration.

**Tech Stack:** Rust 2024, tokio, tonic 0.14, sqlx 0.9 (aws-lc-rs), Postgres 15+, `paigasus-tls` (feature `listener`), testcontainers through `paigasus-test-docker`, Helm, Next 16, Connect-ES, Playwright.

**Spec:** the design "A usage record in the gateway, and the screens Usage, Spend and Logs" (2026-12-29). Find it with `ls docs/superpowers/specs/*-gateway-usage-record-design.md`. Read sections 2, 6, 7 and 8, "Tests", and row 10 of the delivery table. The file name holds the key of a parent issue. Do not copy that name into a commit, a branch or a pull request text.

**Base:** `976b361a8`, the head of the Postgres store branch (SMA-1148, PR #831). It contains `main` at `919210940`. Do not start PR 1 before #831 is on `main`. PR 4 also needs the Spend page (SMA-1150, PR #834). The "ask for usage" work (SMA-1155) is in review. It adds no contract change and no usage column. It shares these files with this plan: `gateway.toml.example`, `tests/support/model_iam.rs`, `docs/ops/RUNBOOK-observability.md`, `docs/ops/RUNBOOK-model-credentials.md`, the console `README.md` and the e2e row list. It also moves the test helpers of the usage capture into `tests/support/usage_world.rs`. Use them if they are on `main`. If a named item is different on your base, use the code and report the difference.

**Paths:** a path that starts with `src/` or `tests/` is below `rs/crates/services/paigasus-gateway/`. The keys of the four pull requests: PR 1 is SMA-1156, PR 2 is SMA-1157, PR 3 is SMA-1158, PR 4 is SMA-1159.

---

## Global Constraints

Process:

- Branches: `feature/sma-1156-gateway-usage-reader`, `feature/sma-1157-gateway-usage-contracts`, `feature/sma-1158-gateway-usage-service`, `feature/sma-1159-gateway-usage-console`, each from `main`.
- Do not write the key of the parent issue in a branch, a commit or a pull request.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0` (`#` for shell, YAML and Python).
- Do not change the version of a service, a console or the chart. The release tooling owns it.
- Add no waiver to an audit configuration. If a gate asks for one, stop and report.
- Do not edit generated files by hand. Take each count (metrics, goldens, e2e rows) from the code.
- No host software installs, no `git stash`, no `--no-verify`. Do not open files that the environment denies, for example `.env*`.
- Commit messages end with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.

Behaviour:

- **This plan adds no migration.** `m0001` of the store has each column and each index that the reads need (see "Is the schema complete?").
- A read never changes the write side: no shared connection, no write to `StoreHealth`, no lock that the writer needs.
- A model call never waits for a read. `/readyz` does not change.
- The scope of a query comes from the checked PRN. A filter of the request can only make the result smaller.
- No error, log line or metric label holds an organization, a principal, a key, a model name, a filter value, a page token, a database URL or a Postgres message.
- Limits: 366 days; breakdown 10 (at most 50); 200 facets of each kind; page 50 (at most 200); 5 s for a statement; 8 s for a call; 4 read connections for each replica.

---

## What is NOT in this step

| Not here | Step of the design |
|---|---|
| The Logs page. The two record calls are served here, but no page uses them. | 11 |
| Judge records ("System calls"). The reader supports the kind, and tests insert rows. | 6 |
| "Ask for usage" in chat streams | 7 |
| Exports to other backends, `usage_export_status` | 9, 12, 13 |
| A gateway deployment in the Helm chart, a usage test in the kind suite (R22) | none |
| Budgets, invoices, alerts on spend | none |

---

## Rulings

Each ruling has its reason and the cost if it is wrong.

| # | Ruling | Reason | Cost if wrong |
|---|---|---|---|
| R1 | **Capability.** `gateway.usage` (20) is present exactly when `usage.enabled = true` and `grpc_addr` is set. Usage on with no `grpc_addr` advertises nothing (R2). It is fixed at boot. It does not follow the health of the database. | Design, section 2: "The capability follows the configuration, not the health of the database." The menu must not change at each short outage. | During an outage the menu entry stays, and the page shows its section error. To change it, `Capabilities` must become dynamic. |
| R2 | **Port. Owner decision 2026-12-31.** `grpc_addr: Option<SocketAddr>` with no default. The documented value is `0.0.0.0:8089`. `usage.enabled = true` with no `grpc_addr`: the gateway starts, writes a warning, writes the usage records, opens no port and does not advertise the capability. `grpc_addr` with usage off gives a warning and opens no port. | A gateway that already writes usage must not stop its model traffic at an upgrade. This departs from the design, which says "needed when usage is on". Task 3.1 corrects the design. Port 8089 has no other use in the repository. | An operator who forgets the setting sees no pages, and only a warning at the start tells why. The runbook names this case. |
| R3 | **TLS.** Optional `[grpc_tls]` with `cert_path` and `key_path`, through `paigasus_tls::listener`: TLS 1.3 only, ALPN `h2`, no client certificate, reload each 60 s. `[grpc_tls]` needs `grpc_addr`. Plain text on an address that is not loopback gives a boot warning. | The same behaviour as IAM and the agent host. The port carries access tokens. The console client supports `http` and `https`. | If plain text must be refused, change the warning to an error. That breaks a deployment behind a TLS proxy or a mesh. |
| R4 | **The view.** `UsageView` has private fields and two constructors. Only the use case calls them, and a test pins this. Each `UsageReader` method takes `&UsageView` as its first argument. | A query without a checked scope then does not compile. | Low. It is one type. |
| R5 | **Two conditions in each query.** At team or project scope, each query has `org_id = $org` AND `team_id = $team` (or `project_id = $project`). Labels are read only with the same `org_id`. | IAM loads a team or a project by its id and **does not check the organization slot** of the PRN (`pg_entity_slice.rs`, the comment at the `Team` branch). So an allow does not prove the organization slot. With both conditions, a forged slot gives an empty result. | A query with only one condition shows data of another tenant. This is the most important check of the review. |
| R6 | **Losses at team and project scope.** `some_missing` is true only when `usage_label` also holds that team or project for that organization. `records` is absent. | `usage_loss` has no team and no project, so a number would count other teams. Without the label check, a forged organization slot (R5) would show one bit of another tenant. | A team with no stored name shows no loss note. The proto comment must change: today it says "absent in the OWN view" only. |
| R7 | **Losses in the own view.** `some_missing` only, no number. No `excluded_system_requests`. | Design, section 7. The number counts the calls of all people. | Low. |
| R8 | **Read pool.** One sqlx `PgPool` from the same `connect_options()`, at most 4 connections, `min_connections = 0`, `connect_lazy`. Session: `TimeZone = 'UTC'`, `statement_timeout = '5s'`, `default_transaction_read_only = on`, `application_name = 'paigasus-gateway-usage-read'`. Acquire timeout 2 s. Statement logging is off. | The design gives four connections and 5 s for reads. The writer keeps its one connection. A defect in a read query cannot write. | The session uses the role that owns the tables, so read-only is a setting and not a right. The owner chose this on 2026-12-31. A second URL can come later with no break. |
| R9 | **One snapshot.** A report runs in one `REPEATABLE READ READ ONLY` transaction. The outer limit of 8 s covers the authorization and all statements. | Totals, series, breakdowns and losses then agree. The writer can commit between two statements. | A transaction holds one connection for the time of the report. |
| R10 | **Rollup only.** Reports and facets read `usage_hourly`. The record calls read `usage_record`. No fallback between them. | Design, section 7. The rollup keeps 25 months, the records 3 months. | Low. |
| R11 | **Hours.** A report and the facets floor `since` to the hour and ceil `until` to the hour. The day buckets are UTC days. The first bucket starts at the floor of `since` in its bucket unit. The record list uses the exact times. | The rollup has no smaller unit. The console sends whole hours or days, so nothing changes for it. | A caller with 10:30 gets data from 10:00. The proto comment says so (Task 2.1). |
| R12 | **Range.** `since < until`, both present, at most 366 days before the rounding. `until` in the future is allowed. Each bucket is in the answer, also a future one. `HOUR` when the rounded range is at most 48 hours. | The console sends the end of the current hour or day, and permits a range that is fully in the future. | Low. |
| R13 | **Old or missing months.** A range before the retention, or a month with no partition, gives empty data and no error. | The `_default` partition takes rows without a month partition, and the query reads the parent table. A dropped month is not a fault. | The page shows zero for a month that the retention removed. The runbook says this. |
| R14 | **Store states.** Usage off: no listener, no capability. Store not migrated (`StoreHealth::migrated()` is false), no connection, pool timeout, statement timeout, missing table: `UNAVAILABLE` with `store-unavailable`. A read never calls `lose_tables()` or `set_ping()`. | The console shows its section error for `UNAVAILABLE`. A read must not change the state that controls the writer. | After a manual `DROP TABLE` with no traffic, only the background task or the next write finds the fault. |
| R15 | **Order of the checks.** Authentication, then the cheap checks of the message, then IAM, then the database. The scope PRN must be canonical and must be an organization, a team or a project. A PRN that is not valid gives `INVALID_ARGUMENT`. A scope that does not exist gives `PERMISSION_DENIED`, because IAM denies it. | A caller without a valid credential learns nothing. No answer shows if a scope exists. | Low. |
| R16 | **API keys.** An API key can call with `ReadUsage` only. The asked scope must be inside the scope of the key: an organization key can ask for each scope with that organization slot, a team key or a project key only for its own PRN. A key with no organization is refused. This check is before the IAM call. `x-api-key` is not read. | IAM decides on principal, action and resource. It does not read the scope of the key (comment in `src/adapters/http/auth.rs`). Without the check, a key for one project could read the whole organization of its service account. | A team key cannot read a project of its team. The gateway cannot prove that relation without one more IAM call. |
| R17 | **DPoP** is refused before an IAM call, with `UNAUTHENTICATED`. | Design, section 7. The console uses Bearer. | A DPoP client needs a new issue. |
| R18 | **Limits on cost.** For each replica: 32 calls at the same time, and 4 for each principal. More give `RESOURCE_EXHAUSTED` with `rate-limited`. Message size 64 KiB, header list 64 KiB, 100 streams for each connection. No Redis and no rate for each minute. | One page render makes two or three calls. The pool of 4 and the 5 s limit already bound the database. A gateway without `[limits]` must have the protection too. | One person with many tabs sees "try again". With N replicas the limit is N times larger. The numbers are constants in one place. |
| R19 | **Deadline.** The use case has its own limit of 8 s, below the 10 s of the console. `Server::timeout(9 s)` is only a backstop, and tonic also obeys a shorter `grpc-timeout`. | A tonic timeout has no `ErrorInfo`. Our own limit gives a good error before the client stops. | Low. |
| R20 | **Page token.** Base64url of a version byte, `occurred_at` in microseconds, the id, and 16 bytes of SHA-256 over scope, visibility, principal, range and all filters. It has no signature. A token that does not fit gives `INVALID_ARGUMENT`. | The view is applied again on each page, so a forged token only moves the start inside the data that the caller can read. | Low. A signature would need a shared key for all replicas. |
| R21 | **Order. Owner decision 2026-12-31.** The optional request field `breakdown_order` applies to all breakdowns of the request. `UNSPECIFIED` and `REQUESTS`: requests descending. `COST`: the sum of the priced calls descending. The Spend page sends `COST`. The rows after the limit are one `other` row, summed in SQL. Facets are always by requests. Records are `(occurred_at, id)` descending. | The Spend page must show the largest costs. An older console sends no field and keeps its behaviour. | Low. |
| R30 | **Ties, and rows with no price.** Ties under `REQUESTS`: `id` ascending, then `name` ascending, both `COLLATE "C"`. Under `COST`: requests descending first, then the same two. A row with **no priced request** sorts after each row that has one, also after a row with a cost of 0. A row with some priced requests sorts by the sum of the priced ones. | A missing price is not zero. A free model has a known cost, and an unknown cost is not a small cost. The other pages keep the same rule: a missing price is never $0. A stable order keeps the page the same between two renders. | A model with many calls and no price can be in "Other" on the Spend page. The column "No price" of that row and the card "Requests with no price" still count it. |
| R31 | **The tab "Usage" of a team and of a project asks for `REQUESTS`.** | The tab shows the usage tables and the spend tables from one report (SMA-1150). One request has one order. A second report would double the database cost of the tab. | On that tab, with more than 10 models, "Spend by model" can have an expensive model in "Other". The Spend page of the organization, with its team or project filter, shows the order by cost. |
| R22 | **No usage test in the kind suite.** The real path is tested with the real binary: a Rust process test (PR 3) and a Playwright test with the real console (PR 4). | The chart does not deploy the gateway, and `ci/kind` has an nginx stub. The design says that this path is not testable there. | The chart wiring is tested only by rendered output. |
| R23 | **All four calls** are served in this step. | The delivery table puts the whole `UsageService` in row 10. The isolation tests of the design cover four calls. | The record calls have no user until step 11. |
| R24 | **No migration.** The team index `usage_record_org_team_time` is in `m0001` (ruling R19 of the store plan). A later need for an index must not become a quick `m0002`. | sea-orm refuses to start on a database with a version that the binary does not have (`sea-orm-migration` 2.0.4, `src/migrator/exec.rs`, tested in the store work). After a rollback, the old gateway would write and read no usage. | If a query needs one more index after #831 merged, the rollback problem comes with it. |
| R25 | **Names are data.** The gateway returns each stored name unchanged. It does not log it. It does not remove control characters or bidirectional characters. | The console already shows hidden characters as codes. A changed name would hide the attack from the reader. | Another client must do its own escape. The proto comment says so. |
| R26 | **Unknown values.** A breakdown row with no value has an empty `id`. A model row with no model id keeps its `name` if it has one. A row of a signed-in person has an empty `name`. `key_prefix` is set only on `API_KEY`. | Proto comments. The gateway has no e-mail address and no name of a person. IAM is the only source. | Low. |
| R27 | **Money and large numbers.** Money is exact decimal text from Postgres (`trim_scale(x)::text`). `cost_usd` and `estimated_cost_usd` are absent when `priced_requests = 0`. Token sums are clamped to `i64::MAX` in SQL. | The rollup stores `0` for a row with no price. The proto says: never `"0"` for a missing price. | Low. |
| R28 | **Metrics of the calls.** Two new gateway families. The gateway does not call `record_grpc`. | `record_grpc` writes the `iam_grpc_*` families, so gateway calls would count as IAM calls. | Low. |
| R29 | **No gRPC health service.** The probes stay on the HTTP port. | A probe of this port must not decide on model traffic. | An operator with a gRPC probe needs a small addition. |

## What a team administrator sees about other people

- A team administrator has `ReadUsage` on the team, so the visibility is `SCOPE` for that team.
- They see each record **of that team**: the principal PRN, the service account name, the key prefix, the model, the times, the tokens, the cost and the error code.
- A call of a signed-in person has no team today. So it is visible at organization scope only. A team administrator does not see it.
- They see no e-mail address and no person name. The gateway has none. The console asks IAM, and IAM decides with its own rights.
- At the organization scope they get `PERMISSION_DENIED`, or their own view if they are also `org_member`.

---

## Differences between the design, the code and the task

1. The task of this plan says that the capability needs a store that is "configured and reachable". The design says "configuration, not health". The plan follows the design (R1).
2. The design puts the chart values in row 8. Ruling D17 of the console plan (SMA-1149) moved them to this step.
3. The design says that `grpc_addr` is needed when usage is on. The owner changed this (R2).
4. Proto: `UsageLosses.records` is "absent in the OWN view". The table has no team, so it is also absent at team and project scope (R6).
5. The console test fake has no server logic. It denies with the reason `forbidden`, which is in the IAM-only range. The real gateway answers `insufficient-permissions`. Both have the code `PERMISSION_DENIED`, and the console shows the same page.
6. The fake answers `UNIMPLEMENTED` for the two record calls, omits `bucket`, `included_kinds` and empty buckets, and sets `key_prefix` on rows that are not keys.
7. The console shows "Unknown model" for each model row with an empty `id`. A judge row has a name and no id. Task 4.2 corrects the console.
8. The doc comments in `src/config.rs` and `src/adapters/http/service_info.rs` say that the gateway has no gRPC server. PR 3 corrects them.

---

## Is the schema complete?

Yes. This table compares each read with `m0001` at `976b361a8`.

| Read | Table | Index in `m0001` |
|---|---|---|
| Report, both orders; facets | `usage_hourly` | `(org_id, hour)`. The order works on the sums, so no index can help it. |
| Losses | `usage_loss` | primary key `(org_id, hour, sink, reason)` |
| Names; the check of R6 | `usage_label` | primary key `(org_id, kind, id)` |
| Record list: organization, team, project, key, principal, request id | `usage_record` | one index each |
| One record | `usage_record` | primary key `(id, occurred_at)` |

Each stored field of the proto message `UsageRecord` has a column. The four names (team, project, principal, key prefix) come from `usage_label`. A filter by model name, outcome, "no price" or "estimated" has no index of its own. It reads along the scope index and stops at 5 s. This is accepted (Task 1.6 measures it).

## Security

| Risk | Control | Test |
|---|---|---|
| A caller reads another tenant | R4, R5, R6 | `isolation_*` (Task 1.3 to 1.5), `a_forged_organization_slot_reads_nothing` (Task 3.5) |
| A member reads the calls of another person | The own view adds `kind = 'model'` and `principal_prn = <caller>` with AND | `no_parameter_shows_another_person` (Task 3.5). It reads the field list from the proto descriptor. |
| An IAM outage becomes a smaller view, or an allow | Only a clear deny goes to the second question. Each other result is `UNAVAILABLE`. | `an_iam_fault_at_read_usage_does_not_ask_for_own_usage` (Task 3.2) |
| A narrow API key reads more than its scope | R16 | `a_project_key_cannot_read_the_organization` (Task 3.2) |
| An expensive query | R8, R12, R18, R19 | `the_fifth_call_of_a_principal_is_refused`, `a_slow_statement_is_unavailable` |
| A secret or tenant text in an error | Fixed texts, `ErrorInfo` with fixed keys | `no_error_holds_the_input_or_the_database_text` (Task 3.3) |
| Injected SQL | Each value is a bind parameter. The text of a query depends only on enums. | `hostile_filter_values_are_data` (Task 1.3) |
| Hidden characters in names | R25: returned unchanged as data, never logged | `a_name_with_hidden_characters_is_returned_unchanged` (Task 1.3) |

A denied `ReadUsage` can write one denied audit row in IAM for each page view of a member. The design accepts this.

---

## Split into pull requests

| PR | Delivers | Lines (estimate, no generated code) | Changes contracts / migration / `Cargo.lock` | Safe to merge alone |
|---|---|---|---|---|
| 1 | `UsageReader`, `UsageView`, the Postgres reader, query plans | about 2 200 | no / no / perhaps | Yes. Nothing calls the reader. |
| 2 | Contracts: `breakdown_order`, three error reasons, comments | about 250 | **yes** / no / no | Yes. Only new values and a new optional field. No service uses them. |
| 3 | Configuration, authorization, `UsageService`, listener, capability, metrics, alerts, runbooks, the correction of the design, process test | about 2 750 | no / no / **yes** | Yes. Usage is off by default. With usage on and no `grpc_addr`, the gateway works as before and writes a warning. |
| 4 | Chart values, the order on the Spend page, the console correction, the real end-to-end test, documents | about 1 250 | no / no / no | Yes. The two chart values are empty by default. |

PR 1 and PR 2 do not need each other, and they can be in review at the same time. PR 3 needs both. PR 4 needs PR 3.

**Merge one after the other:** PR 2 with any other PR that changes `contracts/` or generated code. PR 3 with any other PR that changes `rs/Cargo.lock`, `src/main.rs` or `src/config.rs` of the gateway. No PR of this plan has a migration, so nothing here must wait for another migration. If PR 1 changes `Cargo.lock` (a sqlx feature), the rule of PR 3 applies to it too.

If PR 3 goes over 3 000 lines, move Task 3.6 and the design correction into their own PR. Merge that PR directly after PR 3, because `repo:observability-drift` is red for a new metric with no document: keep the metric tables in PR 3.

**Rollout order:** IAM with `ReadUsage` first (it is released), then the gateway, then the console setting.

---

## Task map

| PR | Task | Result |
|---|---|---|
| 1 | 1.1 | Domain types and the port |
| 1 | 1.2 | The read pool and the error map |
| 1 | 1.3 | `report` |
| 1 | 1.4 | `facets` |
| 1 | 1.5 | `records` and `record` |
| 1 | 1.6 | Query plans and measurement |
| 2 | 2.1 | Contracts: the order, three reasons, comments |
| 3 | 3.1 | Configuration, and the correction of the design |
| 3 | 3.2 | Authentication and the view |
| 3 | 3.3 | Validation, page token, status map |
| 3 | 3.4 | The service, the limits, the metrics |
| 3 | 3.5 | Listener, wiring, capability, process test |
| 3 | 3.6 | Alerts and runbooks |
| 4 | 4.1 | Chart values |
| 4 | 4.2 | The order on the Spend page, and the console correction |
| 4 | 4.3 | The real end-to-end test |

## Review Focus

1. Each SQL text has the two scope conditions (R5), and the own view adds its two conditions. Read each query, not only the tests.
2. Only a clear deny goes from `ReadUsage` to `ReadOwnUsage`.
3. The `other` row and the totals come from the same snapshot, and the sum is exact.
4. No string of a request or of Postgres is in a `Status`, a log or a label.
5. A slow or dead read database does not delay a model call or a write.

---

# PR 1: the reader

### Task 1.1: Domain types and the port

**Files:** Create `src/domain/usage_read.rs`. Modify `src/domain/mod.rs`.

**Interfaces:**

```rust
pub enum UsageScope {
    Organization { org: Uuid },
    Team { org: Uuid, team: Uuid },
    Project { org: Uuid, project: Uuid },
}
impl UsageScope {
    /// `None` when the PRN is not canonical, or is not an organization, a team or a project.
    pub fn parse(prn: &str) -> Option<Self>;
    pub fn org(&self) -> Uuid;
    pub fn prn(&self) -> String;
}

/// A scope that IAM allowed. Private fields. There is no `Default` and no `From`.
pub struct UsageView { /* scope: UsageScope, own: Option<String> */ }
impl UsageView {
    pub fn after_read_usage(scope: UsageScope) -> Self;
    pub fn after_read_own_usage(org: Uuid, principal_prn: String) -> Self;
    pub fn scope(&self) -> &UsageScope;
    pub fn own_principal(&self) -> Option<&str>;
}

pub enum CallsFilter { User, System, All }
pub struct ReadRange { pub since: DateTime<Utc>, pub until: DateTime<Utc> }
pub struct ReadFilter {
    pub calls: CallsFilter,
    pub team_id: Option<Uuid>, pub project_id: Option<Uuid>, pub api_key_id: Option<Uuid>,
    pub principal_prn: Option<String>, pub model_name: Option<String>,
}
pub enum BreakdownOrder { Requests, Cost }
pub enum Dimension { Model, ApiKey, Team, Project, Principal }
pub enum Bucket { Hour, Day }
pub struct ReportQuery { pub range: ReadRange, pub filter: ReadFilter, pub breakdowns: Vec<Dimension>, pub breakdown_limit: u32, pub breakdown_order: BreakdownOrder }
pub struct FacetsQuery { pub range: ReadRange, pub calls: CallsFilter }
pub struct RecordKey { pub occurred_at: DateTime<Utc>, pub id: Uuid }
pub struct RecordsQuery {
    pub range: ReadRange, pub filter: ReadFilter, pub outcome: Option<UsageOutcome>,
    pub only_no_price: bool, pub only_estimated: bool, pub request_id: Option<Uuid>,
    pub page_size: u32, pub before: Option<RecordKey>,
}
// Answers: UsageReport, Totals, Point, Breakdown, BreakdownRow, Facets, Facet, Losses,
// RecordPage { records, next: Option<RecordKey>, losses }, StoredRecord.
// Their fields are the fields of the proto messages, with domain types.

pub enum UsageReadError {
    /// Not migrated, no connection, no free connection, a missing table.
    Unavailable,
    /// The statement timeout stopped the query.
    TooSlow,
    /// The database returned a value that the reader cannot read.
    InvalidData,
}

#[async_trait]
pub trait UsageReader: Send + Sync {
    async fn report(&self, view: &UsageView, query: &ReportQuery) -> Result<UsageReport, UsageReadError>;
    async fn facets(&self, view: &UsageView, query: &FacetsQuery) -> Result<Facets, UsageReadError>;
    async fn records(&self, view: &UsageView, query: &RecordsQuery) -> Result<RecordPage, UsageReadError>;
    /// `Ok(None)`: no such record in this view.
    async fn record(&self, view: &UsageView, id: Uuid) -> Result<Option<StoredRecord>, UsageReadError>;
}
```

`ReadRange` has `rounded(&self) -> ReadRange` (R11), `bucket(&self) -> Bucket` and `starts(&self) -> Vec<DateTime<Utc>>` (R12). The kinds of a query come from one function `kinds(view, calls) -> &'static [UsageKind]`: `User` gives `model`, `System` gives `judge`, `All` gives both. In the own view, `User` and `All` give `model`, and `System` gives an empty list. `included_kinds` of the answer is this list. The kinds `mcp` and `agent` of the table are never read.

- [ ] **Step 1: Write the failing tests** in the module:
  - `a_scope_parses_only_the_canonical_form`: the three PRN forms are accepted. A root PRN, a principal PRN, a PRN with a region, upper-case hex, a team with no organization slot and an empty string give `None`.
  - `the_bucket_is_an_hour_up_to_48_hours`: 48 h gives `Hour`; 48 h and one second gives `Day`.
  - `the_starts_cover_each_bucket`: 24 h gives 24 starts. A range of 366 days gives 366. A range from 10:30 to 11:30 rounds to 10:00–12:00 and gives 2.
  - `the_own_view_reads_only_model_calls`: the table of `kinds` above.
- [ ] **Step 2:** Run `cd rs && cargo nextest run -p paigasus-gateway usage_read`. Expect: does not compile.
- [ ] **Step 3:** Write the types.
- [ ] **Step 4:** Run the command again. Expect: PASS.
- [ ] **Step 5: Commit.** `feat(rs): add the port of the usage reader (SMA-1156)`

### Task 1.2: The read pool and the error map

**Files:** Create `src/adapters/usage_store/reader/mod.rs`, `src/adapters/usage_store/reader/pool.rs`. Modify `src/adapters/usage_store/mod.rs`, `tests/support/usage_pg.rs`, `rs/.config/nextest.toml`. Create `tests/usage_reader_pg.rs`.

**Interfaces:**

```rust
pub const READ_CONNECTIONS: u32 = 4;
pub const READ_STATEMENT_TIMEOUT: Duration = Duration::from_secs(5);
pub const READ_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(2);

pub struct PgUsageReader { /* pool: PgPool, health: Arc<StoreHealth> */ }
impl PgUsageReader {
    /// Opens no connection.
    pub fn new(options: PgConnectOptions, health: Arc<StoreHealth>) -> Self;
    #[doc(hidden)] pub fn with_statement_timeout(options: PgConnectOptions, health: Arc<StoreHealth>, limit: Duration) -> Self;
}
/// One place for the map of sqlx errors.
fn read_error(error: &sqlx::Error) -> UsageReadError;
```

- Set the session values in `after_connect` with `SET`, as the writer does. Do not add them to the URL.
- `read_error`: `57014` gives `TooSlow`. A decode error gives `InvalidData`. All other errors give `Unavailable`. Log only the SQLSTATE and the class, with the existing `classify` and `sqlstate` and a `WarnLimiter`.
- Check `health.migrated()` first in each method. When it is false, return `Unavailable` and open no connection.
- A dropped future must not put a busy connection back into the pool. Test it.

- [ ] **Step 1: Write the failing tests** in `tests/usage_reader_pg.rs`:
  - `a_new_reader_opens_no_connection` (a closed address, `new` returns, no error).
  - `a_store_that_is_not_migrated_is_unavailable`.
  - `a_read_session_cannot_write` (an `INSERT` through the pool gives SQLSTATE `25006`).
  - `a_read_session_is_utc_and_has_the_timeout` (`SHOW TimeZone`, `SHOW statement_timeout`).
  - `a_slow_statement_is_too_slow` (a limit of 100 ms and a lock held on the table by another session).
  - `a_dropped_database_is_unavailable_and_then_works_again` (use `own_empty_postgres`; stop and start).
  - `a_dropped_read_gives_its_connection_back` (cancel 8 reads during a lock, release the lock, then 4 reads pass).
  - `a_read_does_not_change_the_health` (after a failed read, `up()` and `migrated()` are the same).
- [ ] **Step 2:** Add `usage_reader_pg` and `usage_reader_plan_pg` to the Docker override of the gateway in `rs/.config/nextest.toml`. Follow the note about `retries` there: the plan suite has `retries = 0`.
- [ ] **Step 3:** Write the pool. Run `cargo nextest run -p paigasus-gateway --test usage_reader_pg --test server_wide_sql`. Expect: PASS.
- [ ] **Step 4: Commit.** `feat(rs): add a read-only connection pool for usage (SMA-1156)`

### Task 1.3: `report`

**Files:** Create `src/adapters/usage_store/reader/report.rs`, `src/adapters/usage_store/reader/scope.rs`. Modify `tests/usage_reader_pg.rs`, `tests/support/usage_pg.rs`.

**Which table and index**

| Part | Table | Index |
|---|---|---|
| Totals, series, breakdowns, excluded system calls | `usage_hourly` | `usage_hourly_org_hour (org_id, hour)`, and partition pruning on `hour` |
| Names | `usage_label` | primary key `(org_id, kind, id)` |
| Losses | `usage_loss`, `sink = 'store'` | primary key `(org_id, hour, sink, reason)` |

**Decisions:**

- `scope.rs` is the only place that writes the scope conditions. It has one function for `usage_hourly` and `usage_record`: `push_view(query: &mut QueryBuilder<Postgres>, view: &UsageView)`. It adds `org_id`, then the team or project, then for the own view `kind = 'model'` and `principal_prn`. `push_filter` adds the filters after it, always with AND.
- One statement reads the totals, the series and all breakdowns with `GROUPING SETS`. It reads the rows of the range one time. `row_number()` in SQL cuts each breakdown, and the rows after the limit become one sum. So the answer has at most 1 + 366 + 5 × 51 rows.
- The model breakdown groups by `(model_id, model_name)`. The key breakdown groups by `api_key_id` and takes the principal of the key for the service account name.
- The order inside `row_number()` is R21 and R30. For `COST`: `CASE WHEN sum(priced_requests) > 0 THEN sum(cost_usd) END DESC NULLS LAST, sum(requests) DESC`, then the id and the name. Sort the exact sums, and not the text or a float. The text of the order comes from the enum, never from the request.
- Build the empty buckets in Rust from `ReadRange::starts()`.
- Labels are one query after the cut, only for the ids in the answer, and always with the `org_id` of the view. Labels: `team`, `project`, `service_account` (the id is the principal PRN), `api_key` (the name is the key prefix).
- `excluded_system_requests`: only for `CallsFilter::User` in the scope view. It applies the same scope and the same other filters, with the kind `judge`.
- Losses: R6 and R7.

- [ ] **Step 1: Add a fixture** `seed_two_tenants(db)`: two organizations, two teams and two projects in each, two people, two service accounts with keys, records of the kinds `model` and `judge`, priced and not priced and estimated, a loss row for each organization. Write the records with `PgUsageWriter` where possible, so the rollup is the real one. Insert judge rows with SQL.
- [ ] **Step 2: Write the failing tests:**
  - `isolation_report`: for each of the organization, team and project scopes, no number and no name of another scope. Compare with a sum that the test makes from the seed.
  - `a_team_with_a_foreign_organization_slot_is_empty`: `Team { org: B, team: team_of_A }` gives zero totals, no names and `some_missing = false`, while organization B has losses.
  - `the_own_view_has_only_own_model_calls`, and `a_filter_for_another_principal_is_empty_in_the_own_view`.
  - `the_breakdown_and_other_sum_to_the_totals`: 12 models, limit 10, for each field of the totals, also the cost as exact decimal text.
  - `other_is_absent_when_the_rows_are_complete`.
  - `equal_requests_have_a_stable_order`.
  - `the_order_by_cost_puts_the_expensive_model_first`: 12 models, and the most expensive one has one call. With `Cost` it is row 1. With `Requests` it is in `other`.
  - `a_row_with_no_price_is_after_a_row_with_the_cost_zero`, with more requests in the row with no price.
  - `a_row_with_some_priced_requests_sorts_by_its_known_cost`.
  - `equal_costs_sort_by_requests_and_then_by_id`.
  - `both_orders_have_the_same_totals`: rows plus `other` are equal to the totals under both orders.
  - `each_bucket_is_present_also_in_the_future`.
  - `a_day_bucket_is_a_utc_day`: rows at 23:59 and 00:00 UTC.
  - `no_price_gives_no_cost`: only calls with no price give `cost_usd = None`. One call with the price 0 gives `Some("0")`.
  - `a_sum_over_i64_is_clamped`.
  - `an_unknown_model_has_an_empty_id_and_a_judge_model_keeps_its_name`.
  - `system_calls_are_counted_when_they_are_left_out`.
  - `losses_have_a_number_only_at_the_organization`.
  - `a_range_without_a_partition_is_empty`: a range before the first month and a row in `usage_hourly_default`.
  - `one_snapshot`: a writer commits between two statements of the report (use a lock on `usage_label` to stop the report). The totals and the breakdowns still agree.
  - `hostile_filter_values_are_data`: `' OR 1=1 --`, `%`, `_` and a 128-character name as `model_name`.
  - `a_name_with_hidden_characters_is_returned_unchanged` (U+202E, U+200B, `\n`).
- [ ] **Step 3:** Run the suite. Expect: the new tests fail.
- [ ] **Step 4:** Write `scope.rs` and `report.rs`. Run again. Expect: PASS.
- [ ] **Step 5: Prove the isolation tests.** Remove the `team_id` condition, run, and see `isolation_report` fail. Remove the `org_id` condition, run, and see `a_team_with_a_foreign_organization_slot_is_empty` fail. Restore each by an edit, not by git.
- [ ] **Step 6: Commit.** `feat(rs): read the usage report from the hourly sums (SMA-1156)`

### Task 1.4: `facets`

**Files:** Create `src/adapters/usage_store/reader/facets.rs`. Modify `tests/usage_reader_pg.rs`.

- The source is `usage_hourly` with the same view and range. Each list has at most 200 entries, in the order of R21. An entry with no id is not in the lists for keys, teams and projects. A model entry with no id stays when it has a name, because the filter uses the name.
- In the own view, the lists for keys, teams and projects contain only values of the own calls. Today they are empty.

- [ ] **Step 1: Write the failing tests:** `isolation_facets`, `facets_have_at_most_200_entries` (201 models), `the_own_view_lists_no_key_of_another_principal`, `facets_follow_the_calls_filter`, `a_key_facet_has_the_account_name_and_the_prefix`.
- [ ] **Step 2:** Write the query. Run the suite. Expect: PASS.
- [ ] **Step 3: Commit.** `feat(rs): read the usage filter lists (SMA-1156)`

### Task 1.5: `records` and `record`

**Files:** Create `src/adapters/usage_store/reader/records.rs`. Modify `tests/usage_reader_pg.rs`.

| Query | Index |
|---|---|
| Organization scope | `usage_record_org_time` |
| Team scope, or a team filter | `usage_record_org_team_time` |
| Project scope, or a project filter | `usage_record_org_project_time` |
| A key filter | `usage_record_org_key_time` |
| Own view, or a principal filter | `usage_record_org_principal_time` |
| `request_id` | `usage_record_org_request` |
| One record | primary key `(id, occurred_at)` |

- Paging: `(occurred_at, id) < ($at, $id)`, `ORDER BY occurred_at DESC, id DESC`, `LIMIT page_size + 1`. The extra row says if there is a next page.
- `record`: the id must be a UUIDv7. Take the millisecond of the id and add `occurred_at >= ms AND occurred_at < ms + 1 ms`, so Postgres reads one partition. An id of another version gives `Ok(None)` with no query.
- `usage_record` has no column for a team, project or account name, or for a key prefix. All of them come from `usage_label` with the `org_id` of the view, in one query for each page. They are the newest names, and not the names at the time of the call.
- `model_name`, `outcome`, `only_no_price` and `only_estimated` have no index. A filter that matches few rows can read many rows, and the 5 s limit stops it. The answer is then `TooSlow`. Task 1.6 measures it.

- [ ] **Step 1: Write the failing tests:** `isolation_records`; `isolation_record` (a correct id of another organization, team, project or person gives `None`); `pages_with_equal_times_lose_no_record` (30 records in one millisecond, pages of 7); `new_records_between_pages_do_not_move_the_page`; `each_filter_selects` (one case for each field of `RecordsQuery`); `the_last_page_has_no_next_key`; `an_id_that_is_not_version_7_is_not_found`; `a_missing_token_count_is_absent_and_not_zero`; `the_prices_are_exact_text`.
- [ ] **Step 2:** Write the queries. Run the suite. Expect: PASS.
- [ ] **Step 3: Commit.** `feat(rs): read usage records in pages (SMA-1156)`

### Task 1.6: Query plans and measurement

**Files:** Create `tests/usage_reader_plan_pg.rs`. Modify `docs/ops/RUNBOOK-gateway-usage.md`.

- [ ] **Step 1:** Make 200 000 records in 3 months for 20 organizations with SQL `generate_series`. One team has 0.1 % of the rows of its organization. Run `ANALYZE`. Check the plan with `EXPLAIN (FORMAT JSON)` of the real statements. Give the reader a `#[doc(hidden)]` function that returns the text, so that the test cannot use a copy.
- [ ] **Step 2: Write the tests:** `the_report_reads_only_the_months_of_the_range`, `the_report_uses_the_organization_index`, `each_record_list_uses_its_index` (the table of Task 1.5), `one_record_reads_one_partition`. The store already has `a_team_list_uses_the_team_index` with its own SQL. Keep it. Assert on index names and on the number of partitions, not on times.
- [ ] **Step 3: Measure by hand** with 3 million records: a report of 30 days and of 366 days with five breakdowns, facets, the first page of each scope, and a model filter that matches nothing. Write the times, the Postgres version and the machine into the runbook, section "Size". That section already has the sizes (1291 bytes for each record, about 33 GB each month at 10 requests each second), so add only the read times. If the report of 366 days takes more than 2 s, replace the `GROUPING SETS` statement with one statement for each part in the same transaction, and measure again. If the empty model filter needs more than 5 s, write this limit into the runbook. Do not add an index for it in this step.
- [ ] **Step 4:** Run `cargo nextest run -p paigasus-gateway`, `cargo clippy --workspace -- -D warnings`, `cargo fmt --check`, then the full gate command from the root `CLAUDE.md`.
- [ ] **Step 5: Commit.** `test(rs): pin the query plans of the usage reads (SMA-1156)`

---

# PR 2: the contracts

### Task 2.1: The order, three reasons and the comments

**Files:** Modify `contracts/proto/paigasus/common/v1/error.proto`, `contracts/proto/paigasus/common/v1/service_info.proto`, `contracts/proto/paigasus/gateway/v1/usage.proto`, `rs/crates/libs/paigasus-proto/tests/usage_contract.rs`, `ts/packages/paigasus-sdk/src/errors/presentation.ts` and its test. Regenerate the Rust, Python and TypeScript output.

```proto
enum UsageBreakdownOrder {
  // Same as REQUESTS, so a caller that does not know this field keeps its behaviour.
  USAGE_BREAKDOWN_ORDER_UNSPECIFIED = 0;
  USAGE_BREAKDOWN_ORDER_REQUESTS = 1;
  // The cost of the priced requests, largest first. A row with no priced request comes after all rows
  // that have one. Equal costs: most requests first.
  USAGE_BREAKDOWN_ORDER_COST = 2;
}

// in GetUsageReportRequest
UsageBreakdownOrder breakdown_order = 7; // for all breakdowns of this request
```

Add `GetUsageReportRequest.breakdown_order` to `REQUEST_FIELDS` in `usage_contract.rs`. The field selects an order and no view, so the rule of that list holds.

New reasons in the gateway range. The last used number on the base is 337. Take the next free numbers.

| Reason | gRPC code | Metadata | Presentation |
|---|---|---|---|
| `usage-request-invalid` (338) | `INVALID_ARGUMENT` | `field`: the name of a proto field, from a fixed list | `from-transport` |
| `usage-record-not-found` (339) | `NOT_FOUND` | — | `from-transport` |
| `usage-dpop-unsupported` (340) | `UNAUTHENTICATED` | — | `from-transport` |

- Reused: `insufficient-permissions`, `missing-authorization`, `invalid-api-key`, `iam-unavailable`, `rate-limited`, `store-unavailable`, `internal`. Reasons 1 to 299 are for IAM only, so `not-found`, `forbidden` and `invalid-cursor` are not possible here. Change the comment of `store-unavailable`: the gateway emits it too.
- `usage.proto`, comments only: the order of the breakdown rows and the facets (R21); the rounding to hours (R11); `losses.records` is absent also at team and project scope (R6); names are data and can hold control characters (R25); the name of a principal row is set only for a service account; the reasons of each call.
- `service_info.proto`: replace "No service advertises it yet" with "The gateway advertises it when usage is on and its gRPC listener is configured."

- [ ] **Step 1:** Add the path to `REQUEST_FIELDS` first, and see `every_request_field_is_on_the_allow_list` fail. Change the proto files. Run `buf format -w`, then the generate task of `contracts/`. The TypeScript type check fails until `presentation.ts` has the three entries.
- [ ] **Step 2:** Run `moon run contracts:breaking repo:error-code-single-site` and the tests of `paigasus-proto` and `@paigasus/sdk`. Expect: PASS.
- [ ] **Step 3: Commit.** `feat(contracts): add the breakdown order and the error reasons of the usage reads (SMA-1157)`

---

# PR 3: the service

### Task 3.1: Configuration

**Files:** Modify `src/config.rs`, `gateway.toml.example`, `Cargo.toml` (feature `listener` of `paigasus-tls`; `tokio-stream` with `net` and `rustls` as normal dependencies), `src/service_info.rs` (the `GatewayConfig` literal in its tests).

**Interfaces:**

```rust
/// The gRPC listener of `UsageService`. Absent: usage is written, and not served.
pub grpc_addr: Option<SocketAddr>,
/// TLS on `grpc_addr`. Absent: plain text.
pub grpc_tls: Option<paigasus_tls::listener::GrpcTlsConfig>,
```

Variables: `GATEWAY_GRPC_ADDR`, `GATEWAY_GRPC_TLS__CERT_PATH`, `GATEWAY_GRPC_TLS__KEY_PATH`.

| Configuration | Result of `validate()` |
|---|---|
| `usage.enabled = true`, no `grpc_addr` | **Warning** (R2): `usage is on, but grpc_addr is not set: the gateway writes usage records and serves no usage reads, and the console shows no usage pages` |
| `grpc_tls`, no `grpc_addr` | Error: `[grpc_tls] needs grpc_addr` |
| `grpc_addr` has the port of `http_addr` or `metrics.addr` (port 0 excepted) | Error, in the form of the existing metrics check |
| A TLS path that is not absolute | Error, as IAM does |
| `grpc_addr`, usage off | Warning: the listener does not start |
| `grpc_addr` is not loopback, no `grpc_tls` | Warning: the port carries access tokens in plain text |

- [ ] **Step 1: Write the failing tests:** one test for each row, `the_environment_sets_the_grpc_listener`, and extend the test that parses `gateway.toml.example`.
  The test for the first row, `usage_without_a_grpc_address_is_a_warning`, asserts that `validate()` is `Ok` and holds that one warning.
- [ ] **Step 2:** Write the fields and the checks. Correct the doc comment "no gRPC server of its own". Run `cargo nextest run -p paigasus-gateway config`. Expect: PASS.
- [ ] **Step 3:** Run `moon run repo:deny repo:machete`. Commit `Cargo.lock` with this task.
- [ ] **Step 4: Correct the design** (owner decision 2026-12-31). Find the file as the header of this plan says. Change these places and nothing else:
  - Section 7, "Listener": replace "`grpc_addr` in the gateway configuration, needed when usage is on." with "`grpc_addr` in the gateway configuration. When usage is on and it is not set, the gateway starts with a warning, writes the records, serves no reads and does not advertise `gateway.usage` (owner decision 2026-12-31)."
  - Section 8, the configuration example: replace the comment `# needed with usage` with `# optional. Without it: records, but no reads and no pages`.
  - Section 2, the capability table: add the row "store configured, no `grpc_addr` | absent | as configured | No menu entries."
- [ ] **Step 5: Commit** the code and the design in two commits: `feat(rs): configure the gRPC listener of the gateway (SMA-1158)` and `docs(repo): usage works without its gRPC listener (SMA-1158)`. Do not write the file name of the design in the message.

### Task 3.2: Authentication and the view

**Files:** Create `src/application/usage_read/mod.rs`, `src/application/usage_read/access.rs`. Modify `src/adapters/http/auth.rs`, `src/application/mod.rs`.

**Interfaces:**

```rust
// src/adapters/http/auth.rs — shares key_leg, oidc_leg and authorize_self_for
pub struct UsageCaller {
    pub principal_prn: String,
    pub credential: CallerCredential,
    /// `Some` for an API key: the scope PRN of the key.
    pub key_scope: Option<String>,
}
pub async fn authenticate_usage_caller(iam: &dyn Iam, headers: &HeaderMap) -> Result<UsageCaller, GatewayError>;

// src/application/usage_read/access.rs
pub async fn authorize_usage_read(iam: &dyn Iam, caller: &UsageCaller, scope: UsageScope) -> Result<UsageView, GatewayError>;
```

Two new `GatewayError` variants: `UsageDpopUnsupported`, `UsageScopeOutsideKey`. The second has the code `insufficient-permissions`. The existing registry guard of `error.rs` covers both.

**Rules:**

| Step | Result | Next |
|---|---|---|
| No credential, `x-api-key` only | `MissingBearer` | end |
| DPoP scheme, or an authorization value that is not Bearer | `UsageDpopUnsupported` or `MissingBearer`, with no IAM call | end |
| API key, and the scope is outside the key (R16) | `UsageScopeOutsideKey`, with no authorization call | end |
| `ReadUsage` on the scope: allow | `UsageView::after_read_usage` | end |
| `ReadUsage`: a fault of IAM | `IamUnavailable` or `Internal` | end, never the next row |
| `ReadUsage`: deny, and (API key or the scope is not an organization) | `AuthzDenied` | end |
| `ReadUsage`: deny, a person, an organization scope | ask `ReadOwnUsage` on the same PRN | next row |
| `ReadOwnUsage`: allow | `UsageView::after_read_own_usage(org, principal)` | end |
| `ReadOwnUsage`: deny | `AuthzDenied` | end |

The principal always comes from the answer of IAM. The PRN for IAM is `scope.prn()`, never the string of the request.

- [ ] **Step 1: Write the failing tests** with the `FakeIam` of `auth.rs`, which records its calls: one test for each row; `an_iam_fault_at_read_usage_does_not_ask_for_own_usage` for each `IamError` that is not a deny; `a_project_key_cannot_read_the_organization`; `a_team_key_cannot_read_another_team`; `an_organization_key_can_read_its_team`; `a_key_without_an_organization_is_refused`; `an_api_key_never_gets_the_own_view`.
- [ ] **Step 2: Write** `only_the_access_module_makes_a_view`: read `src/**/*.rs` and find `after_read_usage(` and `after_read_own_usage(`. Permit only `domain/usage_read.rs` and `application/usage_read/access.rs`. Prove it with a third call site.
- [ ] **Step 3:** Write the code. Run `cargo nextest run -p paigasus-gateway usage_read auth`. Expect: PASS.
- [ ] **Step 4: Commit.** `feat(rs): authorize usage reads in IAM (SMA-1158)`

### Task 3.3: Validation, page token, status map

**Files:** Create `src/adapters/grpc/mod.rs`, `src/adapters/grpc/usage/request.rs`, `src/adapters/grpc/usage/token.rs`, `src/adapters/grpc/status.rs`. Modify `src/adapters/mod.rs`, `ci/error-registry/check.py` (a MANIFEST row if `status.rs` spells a code).

**Interfaces:**

```rust
/// A field name from a fixed list. It never holds the value.
pub struct InvalidField(pub &'static str);
pub fn report_query(request: &GetUsageReportRequest) -> Result<(UsageScope, ReportQuery), InvalidField>;
pub fn facets_query(request: &ListUsageFacetsRequest) -> Result<(UsageScope, FacetsQuery), InvalidField>;
/// The token stays text until the view is known.
pub fn records_query(request: &ListUsageRecordsRequest) -> Result<(UsageScope, RecordsQuery), InvalidField>;
pub fn record_id(request: &GetUsageRecordRequest) -> Result<(UsageScope, Uuid), InvalidField>;

pub fn encode_token(view: &UsageView, query: &RecordsQuery, key: &RecordKey) -> String;
pub fn decode_token(view: &UsageView, query: &RecordsQuery, token: &str) -> Option<RecordKey>;

pub fn usage_status(reason: ErrorReason, code: Code, field: Option<&'static str>, retryable: bool) -> Status;
pub fn from_gateway_error(error: &GatewayError) -> Status;
pub fn from_read_error(error: &UsageReadError) -> Status;
```

- Invalid: a missing or wrong time; `since >= until`; more than 366 days; a UUID filter that does not parse; an unknown enum number; a dimension of `UNSPECIFIED` or two times in the list; `breakdown_limit` below 0 or over 50; an unknown `breakdown_order` (0 is valid and means requests); `page_size` below 0 or over 200; a `principal_prn` that is not a principal PRN; `model_name` over 128 bytes; a token over 256 bytes.
- `record_id`: a string that is not a UUID gives `usage-record-not-found`, and not an invalid field. The page of step 11 takes the id from a link.
- `UsageReadError::Unavailable` gives `store-unavailable` with `retryable = "true"`. `TooSlow` gives the same code and reason with `retryable = "false"` and the fixed text "The usage query took too long. Use a shorter time range." `InvalidData` gives `internal`.
- `ErrorInfo`: domain `GATEWAY_DOMAIN`, `retryable`, `correlation_id` and `request_id` from the current scope, and `field` when there is one.

- [ ] **Step 1: Write the failing tests:** `each_invalid_field_is_named` (a table with each row above); `an_absent_order_is_by_requests`; `a_range_of_366_days_is_valid_and_one_second_more_is_not`; `a_future_until_is_valid`; `a_token_is_valid_only_for_its_query` (change each input of the hash one at a time); `a_broken_token_is_refused` (empty base64, wrong length, wrong version); `no_error_holds_the_input_or_the_database_text` (a marker string in each request field and in a fake sqlx error; the marker is not in the `Status`, its details or the captured log); `every_usage_reason_is_in_the_registry_and_in_the_gateway_range`.
- [ ] **Step 2:** Write the code. Run the tests and `moon run repo:error-code-single-site`. Expect: PASS.
- [ ] **Step 3: Commit.** `feat(rs): validate usage reads and map their errors (SMA-1158)`

### Task 3.4: The service, the limits, the metrics

**Files:** Create `src/adapters/grpc/usage/mod.rs`, `src/adapters/grpc/usage/convert.rs`, `src/application/usage_read/limits.rs`. Modify `rs/crates/libs/paigasus-observability/src/names.rs`, the function `describe_gateway_metrics`.

**Interfaces:**

```rust
pub const MAX_CALLS: usize = 32;
pub const MAX_CALLS_PER_PRINCIPAL: usize = 4;
pub const CALL_LIMIT: Duration = Duration::from_secs(8);

pub struct ReadLimits { /* … */ }
impl ReadLimits {
    /// Before the authentication. `None`: the replica is full.
    pub fn enter(self: &Arc<Self>) -> Option<CallPermit>;
    /// After the authentication. The drop of the permit gives both places back.
    pub fn principal(self: &Arc<Self>, principal_prn: &str) -> Option<PrincipalPermit>;
}

pub struct UsageGrpc { /* iam: Arc<dyn Iam>, reader: Arc<dyn UsageReader>, limits: Arc<ReadLimits> */ }
impl UsageGrpc { pub fn new(iam: Arc<dyn Iam>, reader: Arc<dyn UsageReader>, limits: ReadLimits) -> Self; }
// implements usage_service_server::UsageService with one common path for all four calls:
// permit → authenticate → principal permit → validate → authorize → read → convert
```

The map of principals must hold no entry with the count zero.

| Metric | Type | Labels |
|---|---|---|
| `gateway_usage_reads_total` | counter | `method` (4 values), `result` (`ok`, `denied`, `invalid`, `limited`, `iam_unavailable`, `store_unavailable`, `too_slow`, `error`) |
| `gateway_usage_read_duration_seconds` | histogram | `method` |
| `gateway_grpc_tls_certificate_expiry_timestamp_seconds` | gauge | — |
| `gateway_grpc_tls_reload_failures_total` | counter | — |
| `gateway_grpc_tls_handshake_failures_total` | counter | `reason` |

`UNAUTHENTICATED` and `NOT_FOUND` count as `denied` and `ok`. Prime each counter series at zero when usage is on. The TLS families exist only with `[grpc_tls]`. A call writes one `info` log line with method, result, duration and visibility, and with no tenant value.

- [ ] **Step 1: Write the failing tests** with a fake `Iam` and a fake `UsageReader`: `the_view_of_iam_reaches_the_reader` for each call; `a_denied_call_does_not_reach_the_reader`; `the_fifth_call_of_a_principal_is_refused`; `a_cancelled_call_gives_its_place_back`; `a_call_over_the_limit_is_unavailable` (paused tokio time); `each_field_of_the_answer_is_converted` (each field has a different value); `the_own_view_has_no_loss_number_and_no_system_count`; `a_missing_record_is_not_found`; `the_series_of_the_metrics_start_at_zero`; `no_tenant_value_is_in_a_metric_or_a_log`.
- [ ] **Step 2:** Write the code. Run `cargo nextest run -p paigasus-gateway` and `moon run repo:observability-drift`. The drift gate stays red until Task 3.6 adds the documents. Do Task 3.6 before the push.
- [ ] **Step 3: Commit.** `feat(rs): serve the usage reads over gRPC (SMA-1158)`

### Task 3.5: Listener, wiring, capability, process test

**Files:** Create `src/adapters/grpc/tls.rs` (copy the shape of `rs/crates/services/paigasus-agent-host/src/adapters/grpc/tls.rs`), `tests/usage_service_pg.rs`, `tests/usage_service_tls.rs`. Modify `src/main.rs`, `src/runtime.rs`, `src/service_info.rs`, `src/adapters/http/service_info.rs`, `tests/support/gateway_process.rs`, `tests/support/model_iam.rs`, `rs/.config/nextest.toml`.

**Interfaces:**

```rust
pub struct UsageRuntime { pub capture: Arc<UsageCapture>, pub tasks: UsageTasks, pub store: UsageStoreTask, pub reader: Arc<dyn UsageReader> }
pub struct Capabilities { /* existing fields */ pub usage: bool }
```

- `build_usage` gives the same `Arc<StoreHealth>` to the writer, the task and the reader. A new backend gives a writer and a reader in its arm.
- With usage on and no `grpc_addr`, the reader exists and opens no connection, and `main.rs` starts no server. The writer and its task do not change.
- `main.rs` binds `grpc_addr` beside the HTTP listener, before a task starts. A port in use stops the boot. Load the certificate after the metrics recorder is installed.
- Server: `CorrelationLayer`, `timeout(9 s)`, `http2_max_header_list_size(64 KiB)`, `max_concurrent_streams(100)`, `max_decoding_message_size(64 KiB)`, HTTP/2 keepalive 30 s. Stop with the shared `watch` channel.
- **Shutdown:** the reads stop with the servers. Limit the graceful stop of this server to 9 s, so that an open client connection cannot hold the drain of the usage queue.
- `Capabilities::from_config`: `usage = config.usage.enabled && config.grpc_addr.is_some()`.

- [ ] **Step 1: Write the failing unit tests:** `usage_is_advertised_only_with_a_listener` (usage off; usage on with no `grpc_addr`; usage on with it), `the_capability_does_not_follow_the_database`.
- [ ] **Step 2: Write the process test** `tests/usage_service_pg.rs`: the real binary, a real Postgres, a fake IAM with OIDC introspection and scripted answers for `IsAuthorized`, a tonic client. The records come from real chat calls through the gateway.
  - `a_chat_call_is_in_the_report`: wait with a deadline, then check requests, tokens and the visibility.
  - `an_administrator_and_a_member_see_different_views`.
  - `a_forged_organization_slot_reads_nothing`: IAM allows the PRN, and the answer is empty.
  - `no_parameter_shows_another_person`: read the fields of the four request messages from the proto descriptor. For each field, a case tries to get the record of another person as a member. A field with no case fails the test.
  - `reads_are_unavailable_until_the_database_is_there_and_then_work`: start with a closed address, then give the database. In both states `gateway.usage` is in the service info and `/readyz` is ready.
  - `usage_off_opens_no_port`.
  - `usage_without_a_grpc_address_still_writes`: the gateway is ready, the log has the warning one time, a chat call makes a row in `usage_record`, and the service info has no `gateway.usage`.
  - `the_order_by_cost_works_over_the_wire`.
  - `a_token_of_20_kib_is_accepted`.
  - `a_blocked_read_does_not_stop_the_writer`: lock `usage_label` for reads, send a chat, and see the record after the lock ends. The chat answer has no delay.
  - `a_stop_with_an_open_client_ends_in_time`.
- [ ] **Step 3: Write** `tests/usage_service_tls.rs` (no Postgres is necessary): a client with the CA connects; a plain-text client and a client with another CA do not; a new certificate is used with no restart; a certificate that does not match its key stops the boot.
- [ ] **Step 4:** Write the wiring. Correct the doc comment in `src/adapters/http/service_info.rs`. Run the two suites and `cargo nextest run -p paigasus-gateway`. Expect: PASS.
- [ ] **Step 5: Commit.** `feat(rs): start the usage service and advertise gateway.usage (SMA-1158)`

### Task 3.6: Alerts and runbooks

**Files:** Modify `ops/observability/prometheus/rules/gateway.rules.yml`, `ops/observability/prometheus/rules/tests/gateway.test.yml`, `docs/ops/RUNBOOK-observability.md`, `docs/ops/RUNBOOK-gateway-usage.md`, `docs/ops/RUNBOOK-containers.md` (port table), `docs/ops/RUNBOOK-model-credentials.md` (the text "No page reads these actions yet").

| Alert | Expression | For | Severity |
|---|---|---|---|
| `GatewayUsageReadsFailing` | more than 20 % of the reads of an instance in 10 m have `store_unavailable`, `too_slow` or `error`, and at least 5 reads failed | 10m | warning |
| `GatewayGrpcCertificateReloadFailing` | `sum by (job, instance) (increase(gateway_grpc_tls_reload_failures_total[3m])) > 0` | 15m | warning |
| `GatewayGrpcCertificateExpiringSoon` | `min by (job, instance) (gateway_grpc_tls_certificate_expiry_timestamp_seconds) - time() < 86400` | 5m | warning |

`GatewayUsageStoreDown` already covers a database that is down. `iam_unavailable` is not in the first alert, because IAM has its own alerts.

Runbook text for `RUNBOOK-gateway-usage.md`, new section "Read usage":

> Set `grpc_addr = "0.0.0.0:8089"` (`GATEWAY_GRPC_ADDR`). Without it, the gateway starts with a warning. It writes the usage records, but it serves no reads, and the console shows no usage pages. You can set it later. The records of the time before are then visible.
>
> The port carries access tokens. Set `[grpc_tls]` with `cert_path` and `key_path`, or put a TLS proxy in front of it. The gateway reads the files again every 60 s. Permit only the gateway console to reach this port.
>
> Set `PAIGASUS_GATEWAY_GRPC_URL` in the gateway console. With a private CA, also set `PAIGASUS_GATEWAY_GRPC_CA_PATH`. This CA replaces the default roots for this connection.
>
> The reads use at most four connections for each replica, and the writer uses at most two. A statement stops after 5 s.
>
> **The menu has the entry, but the page shows an error.** The capability follows the configuration. Look at `gateway_usage_store_up` and at `gateway_usage_reads_total` by `result`. `store_unavailable`: see "When the database is down". `too_slow`: the time range or the filter reads too many rows. `iam_unavailable`: the gateway cannot reach IAM.
>
> **The menu has no entry.** Usage is off, `grpc_addr` is not set (look for the warning at the start of the gateway), `PAIGASUS_GATEWAY_GRPC_URL` is not set, or the console did not read the service info again.
>
> **A person sees only their own calls.** They have no `ReadUsage` on that scope. The roles `org_admin`, `team_admin` and `project_admin` have it.
>
> A month that the retention removed shows zero, and not an error.

- [ ] **Step 1:** Write the promtool tests first: each alert fires, does not fire below its limit, and does not fire when the series does not exist. Run `moon run repo:promtool`. Expect: FAIL.
- [ ] **Step 2:** Write the rules and the documents. Run `moon run repo:promtool repo:observability-drift`. Expect: PASS.
- [ ] **Step 3:** Run the full gate command from the root `CLAUDE.md`. Read the notes there about the bash version on macOS.
- [ ] **Step 4: Commit.** `docs(repo): describe the usage reads and their alerts (SMA-1158)`

---

# PR 4: chart, console, end-to-end

### Task 4.1: Chart values

**Files:** Modify `charts/paigasus/values.yaml`, `charts/paigasus/templates/console-deployment.yaml`, `charts/paigasus/templates/_helpers.tpl`, `docs/ops/RUNBOOK-chart.md`, `charts/paigasus/tests/{maps,refusals,ca-bundle}.sh`, the goldens, the copies in `ci/helm-render/fixtures/`. Create `charts/paigasus/templates/_gateway-grpc-tls.tpl`. Read `charts/CLAUDE.md` first.

```yaml
zones:
  gateway:
    backend:
      # NOT required. The gRPC address of UsageService, for example https://gateway.internal:8089.
      # Empty: the console shows no Usage and no Spend page.
      grpcUrl: ""
      grpcTls:
        # NOT required. The CA of that address. It replaces the default roots for this connection.
        # Set existingConfigMap or existingSecret, not both.
        caBundle: { existingConfigMap: "", existingSecret: "", key: ca.crt, version: "" }
```

- Only the pod of the gateway console gets `PAIGASUS_GATEWAY_GRPC_URL` and `PAIGASUS_GATEWAY_GRPC_CA_PATH` (`/etc/paigasus/gateway-grpc-ca/<key>`). Put both in the pod environment, and not in the shared ConfigMap, because a change there restarts each console.
- Use the helpers of `_grpc-tls.tpl` (`grpcTlsValue`, `grpcTlsCaKind`, `grpcTlsCaName`, `grpcTlsCaKey`, `grpcTlsCaVolume`). Their parent map is `zones.gateway.backend`. Do not use `validateGrpcTls`: it needs a server certificate, and this chart has none for the gateway.
- Read each value nil-safe, because `helm upgrade --reuse-values` gives no such keys.
- There is no value for the database, the port or the certificate of the gateway. They are in the gateway configuration.

Refusals: a `grpcUrl` that does not start with `http://` or `https://`, or that holds `@`, a space or a path; a CA with an empty or an `http://` address; both CA sources; the key `tls.key` or an empty key; an unknown key inside `grpcTls`.

- [ ] **Step 1: Write the failing rows:** `maps.sh`: with the value, only the gateway console has the variable; without it, no object changes. `ca-bundle.sh`: volume, mount, path and the checksum of `version` (update the counts in the script). `refusals.sh`: one row for each refusal, and a `--reuse-values` row with `backend.grpcTls=null`.
- [ ] **Step 2:** Write the templates. Update the goldens with `charts/paigasus/tests/render.sh --update`. The default render must not change. Synchronize the fixtures.
- [ ] **Step 3:** Run `moon run repo:helm-render`. Expect: PASS. Prove one new refusal with a temporary removal.
- [ ] **Step 4: Commit.** `feat(repo): set the gateway gRPC address in the chart (SMA-1159)`

### Task 4.2: The order on the Spend page, and the console correction

**Files:** Modify `ts/apps/gateway-console/app/(console)/usage/load.ts`, `ts/apps/gateway-console/app/(console)/usage/view.ts`, `ts/apps/gateway-console/app/(console)/orgs/[org]/spend/page.tsx`, their tests (`tests/integration/usage-load.test.ts`, `tests/integration/spend-page.test.tsx`, `tests/unit/usage-view.test.ts`), `ts/packages/paigasus-console-core/testing/fake-usage.ts`, `ts/packages/paigasus-console-core/testing/dev-usage.ts`, their tests, `ts/apps/gateway-console/README.md`.

- **The order.** Add the option `order` beside `principals`: `loadUsage(deps, page, raw, { principals?: boolean, order?: UsageBreakdownOrder })`. The default is `UsageBreakdownOrder.REQUESTS`. `loadUsage` sends it as `breakdownOrder`. `spend/page.tsx` sends `{ principals: true, order: UsageBreakdownOrder.COST }`. The Usage page and `node-content.tsx` do not change (R31).
- The number of calls for one render does not change. Under the README table "Calls of one render", add one sentence: the Spend page asks for the rows with the highest cost, and the other pages ask for the rows with the most requests.
- **The name.** In `breakdownRows`, a model row with an empty `id` and a name shows the name. Only an empty `id` with an empty name shows "Unknown model". The other kinds do not change.
- **The fakes.** The fake denies with `insufficient-permissions`. The dev data (`dev-usage.ts`) obeys `breakdown_order` and sets `bucket` and `included_kinds`. So a developer sees the same order as with the real gateway.

- [ ] **Step 1: Write the failing tests:** `the_spend_page_asks_for_the_order_by_cost`; `the_usage_page_and_the_tabs_ask_for_the_order_by_requests`; `the_rows_keep_the_order_of_the_gateway` (a row with no price after a row with $0); `a_model_with_a_name_and_no_id_shows_its_name`; `the_fake_denies_as_the_gateway_does`; `the_dev_data_obeys_the_order`. The existing assertion on the whole request in `usage-load.test.ts` also gets the field.
- [ ] **Step 2:** Run the vitest task of the two packages. Expect: FAIL. Write the code. Run `moon run gateway-console-ts:test gateway-console-ts:typecheck gateway-console-ts:fmt` and the same tasks of `paigasus-console-core-ts`. Expect: PASS.
- [ ] **Step 3: Commit.** `feat(ts): rank the Spend tables by cost (SMA-1159)` and `fix(ts): show the name of a model with no id (SMA-1159)`

### Task 4.3: The real end-to-end test

**Files:** Create `ts/apps/gateway-console/tests/e2e/usage-gateway.spec.ts`, `ts/apps/gateway-console/tests/e2e/support/usage-gateway-harness.ts`. Modify `ts/apps/gateway-console/playwright.config.ts`, `support/gateway-process.ts`, `tests/unit/e2e-rows.test.ts`, `moon.yml` (inputs).

The path under test: browser → standalone console → `@paigasus/sdk` usage client over TLS → **the real gateway binary** → **a real Postgres** → fake IAM. The records come from a real call to `/v1/chat/completions` with the existing mock OpenAI server. The test writes no SQL.

- Add a fourth Playwright project, `usage-gateway`, selected by the file name. Exclude the prefix from `single-zone`, with the basename anchor that the file describes.
- Start Postgres with testcontainers. The two-zone harness already starts a container in this task, so Docker is present in CI. Use the pinned Postgres image of the Rust suites.
- Give the gateway a certificate from `testTls` with its own root, and set `PAIGASUS_GATEWAY_GRPC_CA_PATH`. So the test also proves the CA setting.
- The usage service descriptor must come from the gateway, and not from the fake.

- [ ] **Step 1: Write the rows.** R50 to R52 are the Spend page, and R53 is "ask for usage". Take the next free numbers from `tests/unit/e2e-rows.test.ts` at the time of the work, and add them to its list:
  - A chat call through the gateway is on the Usage page, with its model, its tokens and "Requests 1". The Spend page shows its cost or "no price".
  - Two models: one with many cheap calls and one with one expensive call. The first row of "By model" is the cheap one on the Usage page and the expensive one on the Spend page.
  - A member sees the note of the own view and does not see the call of a service account.
  - The fake IAM denies both rights: the page shows the 403 page.
  - Postgres stops: the menu entry stays, the page shows the section error, and a chat call still answers.
- [ ] **Step 2:** Run `moon run gateway-console-ts:test-e2e`. Expect: PASS. Run it three times to find a race. Wait for a record with a polled assertion, never with a fixed time.
- [ ] **Step 3:** Update `ts/apps/gateway-console/README.md` and the CA text in `rs/CLAUDE.md` if its list of CA settings must change.
- [ ] **Step 4:** Run the full gate command.
- [ ] **Step 5: Commit.** `test(ts): test the usage pages against the real gateway (SMA-1159)`

---

## Coverage of delivery row 10

| Design | Task |
|---|---|
| `UsageReader` | 1.1, 1.2 to 1.5 |
| `UsageService` | 3.3, 3.4 |
| gRPC listener with TLS | 3.1, 3.5 |
| The two views | 3.2, 3.5 |
| The capability | 3.5 |
| Isolation for each call; no parameter shows another person | 1.3 to 1.5, 3.5 |
| An IAM fault is not a smaller view | 3.2 |
| Paging with equal times and new rows | 1.5 |
| `EXPLAIN` with some million rows | 1.6 (plans with 200 000 rows in CI, 3 million by hand) |
| Chart values for the console (ruling D17 of the console plan) | 4.1 |
| The order by cost (owner decision 2026-12-31) | 2.1, 1.3, 3.3, 4.2 |

---

## Owner decisions (2026-12-31)

| Question | Decision | In the plan |
|---|---|---|
| How does the gateway select the ten rows of a breakdown? | An optional field `breakdown_order`. The Spend page asks for `COST`. No value means requests. | R21, R30, R31; Tasks 2.1, 1.3, 3.3, 4.2 |
| Usage is on and `grpc_addr` is not set | Start with a warning, write the records, serve no reads, advertise nothing | R2; Tasks 3.1, 3.5, 3.6 |
| A separate database role for the reads | No. The same URL with read-only sessions. | R8; Task 1.2 |

There is no open question for the owner.
