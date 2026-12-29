# SMA-988: a usage record in the gateway, and the screens Usage, Spend and Logs

- **Date:** 2026-12-29
- **Base:** `main` at `d6c0cd8b`
- **Status:** design for review. The ADR draft is `2026-12-29-adr-0036-gateway-usage-record-draft.md`.
- This is project 3 of the console work (see "Non-goals" of
  `2026-12-28-sma-1093-console-nav-frame-cards-design.md`).

**(Sven)** marks a decision of the owner. All other decisions are calls of the author, and Sven can
change them. The last section but one lists the calls that need an answer from Sven.

Path short forms: `GW/` = `rs/crates/services/paigasus-gateway/src/`, `IAM/` =
`rs/crates/services/paigasus-iam/src/`, `GC/` = `ts/apps/gateway-console/`.

## Why

An organization cannot see which models it uses, which key uses them, or what the calls cost.

- The gateway stores nothing for each request. It writes one log line (`GW/adapters/http/pipeline.rs`,
  "chat completion proxied") with no tokens.
- It reads the tokens only when `[limits]` is configured, and it keeps only a total.
- The metrics hold no organization, key or model, by a written rule (`paigasus-observability`
  `names.rs`: no unbounded labels).
- The prices exist. IAM stores four prices for each model, and the gateway loads them with the route.

## Goals

1. The gateway makes one usage record for each model request, with tokens, prices, cost and result.
2. The store is a Postgres database of the gateway **(Sven)**. It replaces the direction of SMA-988
   (Parquet on S3 with DuckDB).
3. The backend is pluggable **(Sven)**. Another backend, for example Langfuse, is one adapter.
4. A backend never delays and never fails a model request **(Sven)**.
5. Three pages in the gateway console: Usage, Spend and Logs.
6. Lost records are counted, and the console shows the loss.

## Non-goals

- An invoice, or a record that is complete by guarantee. Records can be lost **(Sven)**.
- A budget in currency, or a refusal that uses this record. Budgets stay in tokens (ADR-0025).
- Prompt and answer text. A setting that stores them is not part of this design.
- An export to CSV, alerts for each organization, end-user ids and tags.
- A backend for each organization. A backend is a setting of the operator.
- A gateway deployment in the Helm chart. The chart does not deploy the gateway backend today
  (`charts/paigasus/values.yaml`, `zones.gateway.backend.deploy: false`).
- Rows for MCP calls, external agent calls and judge calls. The schema reserves a place for them.

## Anti-goals

The work fails if one of these is true, also when all tests pass.

- A model request waits for a backend, or fails because of one.
- With usage on, a request byte or a response byte differs from the bytes with usage off.
- The token budget charges a different number than before.
- A missing price shows as $0, or a sum hides that some requests have no price.
- An estimated number looks like a reported number.
- A prompt, an answer, tool arguments, a key, an e-mail address or the text of an upstream error is
  in a record, a log line or an export.
- A user sees a row of a scope that they cannot read.
- A page makes one call for each row. A menu entry or a card prefetches one of the three pages.
- A page returns 200 where it must return 403 or 404. A page has two `h1` elements.

## Constraints

- **The end of a request.** The tokens of a stream are known only at its end. The one hook today is
  `Drop for ChargeGuard` (`GW/application/charge_guard.rs`). It exists only with `[limits]`. It does
  not know the principal, the key, the model, the status or the latency.
- **Request ids.** `current_ids()` is `None` inside a stream. They must be read before it.
- **The team of a project key is unknown.** The gateway calls `GetScopeModelRoutes`, and its answer
  has no parent of the project. `CallerContext` has only the scope of the key.
- **An API key has no name.** `ApiKey` has an id and a `prefix`. The service account has the name.
- **IAM never deletes an organization, a team or a project.** Its API has only archive and restore.
  A key is revoked. A model row is deleted.
- **Usage semantics differ.** OpenAI counts cached tokens inside the prompt tokens. Anthropic counts
  cache read and cache write beside `input_tokens`.
- **The gateway has no database and no gRPC server.** The console talks to IAM and to the agent host
  with Connect-ES over gRPC (ADR-0018). `./chat` is the only hand-written HTTP client in
  `@paigasus/sdk`, and a test holds that rule.
- The Postgres pattern of the repository: SeaORM, migrations under an advisory lock, monthly
  partitions with a maintainer (`IAM/adapters/persistence/pg_partition_maintainer.rs`), and a direct
  `sqlx` line for aws-lc-rs TLS (ADR-0029).
- `@paigasus/ui` has no chart component, and `ts/` has no chart library.

## Approaches

### Where the record lives

| Option | For | Against |
|---|---|---|
| **A. Postgres of the gateway (selected, Sven)** | Filters and keyset paging on single rows. Known patterns for migrations, partitions and TLS. No other service in the path | The first database of the gateway. The operator must run and size it |
| B. Events on NATS, a consumer stores them | The producer chain exists for tool decisions | No consumer for gateway data exists. It needs Redis, NATS **and** a database. More parts for the same result |
| C. The gateway reports to IAM | The console can read IAM now | Usage load shares the database with authorization. The chart pins IAM to one replica. ADR-0025 keeps spend logic in the gateway |
| D. Prometheus or Tempo | No new store | No key, model or organization in the labels, and the rule forbids them. No single rows. The console would have to do the tenant isolation |
| E. Parquet on S3 with DuckDB (the old text of SMA-988) | Cheap storage for a long time | No service runs the queries. Paging and filters over single rows are hard. Small files need a compaction job with one owner. DuckDB is a new C++ dependency |

Option A is the only one that gives the Logs page with parts that exist. E stays possible later as an
export backend, because the backend is pluggable.

### How the console reads it

- **gRPC `UsageService` on the gateway (selected).** It follows ADR-0018 and gives typed clients. The
  cost is a second listener, as IAM and the agent host have.
- JSON over HTTP, as `GET /v1/decisions/trace`. It needs no listener. But the trace is one file
  download. Four query calls with filters would be a second hand-written HTTP API.
- The console reads Postgres. Rejected: it puts the tenant check into the console.

## Design

### 1. Parts

```text
pipeline ─ RequestMeter ─ (end of request) ─ UsageRecord
                                               │  UsageSink port (domain): never blocks, never fails
                                               ▼
                                          UsageFanout
                          ┌────────────────────┴─────────────────────┐
                    queue + worker                              queue + worker
                          ▼                                           ▼
               store "postgres" ◄── UsageReader port          export "langfuse", …
                                          ▲
                              gRPC UsageService ◄── gateway console
```

Three interfaces separate the parts:

- **`UsageSink`** (`GW/domain/usage.rs`): `record(UsageRecord)`. It takes one record. It never blocks
  and never fails, as `DecisionLog::record` does. The pipeline knows only this port.
- **`UsageBackend`** (write side of one backend): an async `write` of one batch. The error says
  *retry* or *rejected*. One shared worker owns the queue, the batches, the retries and the metrics,
  so an adapter holds only the format of its backend.
- **`UsageReader`** (read side): the four reads of section 7. Only a store implements it.

### 2. Backends

**Several at the same time.** The configuration has at most one **store** and any number of
**exports** (at most 8):

- A **store** receives records and can answer queries. The console needs it. Postgres is the only one.
- An **export** only receives records. Langfuse is the first one. An OTLP or a webhook export fits.

One store only, because two stores could give two answers to one question. Fan-out is necessary,
because a Langfuse user also wants the console pages.

**Isolation.** Each backend has its own bounded queue and its own worker. The record is shared
(`Arc`), so a second backend costs little memory. When one backend is slow or down, only its queue
fills, and only its records drop. The others and the request path see nothing.

**What the console shows.** The gateway advertises a new capability, `gateway.usage`, only when a
store is configured. This is the pattern of `gateway.decision.trace` (`GW/service_info.rs`).

| Configuration | Capability | Console |
|---|---|---|
| usage off | absent | No menu entries. A direct URL shows "Usage is not available on this deployment." |
| exports only | absent | The same. The records are in the other tool |
| store, with or without exports | present | The three pages |
| store configured, database down | present | The pages show the section error. The menu stays |

The capability follows the configuration, not the health of the database. Otherwise the menu would
change at each short outage.

**A read adapter for Langfuse** is not planned. It would make the pages depend on the query API and
the rate limits of another product, and it could not check a scope.

### 3. Capture

**One meter for each request.** `RequestMeter` holds the charge guard (optional, as now) and the
usage draft (optional). The pipeline, the relay and the interception stream carry the meter where
they carry the guard now. The usage scanner runs when at least one of the two exists. With both
absent, nothing is parsed, as now. The rules of the charge guard do not change.

The draft makes the record in its `Drop`. So each request gives at most one record: on a clean end,
an upstream error, and a client that disconnects. `Drop` never panics.

**The token split.** Each reader gives four separate numbers that do not overlap. A number that the
vendor did not report is null.

| Column | OpenAI chat and Responses | Anthropic Messages |
|---|---|---|
| `input` | prompt (input) tokens minus cached tokens | `input_tokens` |
| `cache_read` | the cached tokens | `cache_read_input_tokens` |
| `cache_write` | null | `cache_creation_input_tokens` |
| `output` | completion (output) tokens, with the reasoning tokens | `output_tokens` |

The charge continues to use the vendor total. A test compares both on the same body.

**Reported or estimated.** `usage_source` is one of:

- `reported`: the final usage of the vendor arrived.
- `estimated`: the request was sent, and the final usage did not arrive. The numbers come from the
  estimate that the charge uses (request bytes and stream records). An Anthropic stream that stops
  before its last usage event is `estimated` too, although its input number is exact.
- `none`: no tokens were used (a refusal, a connect failure, a non-2xx answer).

**A chat stream without `include_usage`** is `estimated`. The gateway does not add the option. If it
did, the client would get one more SSE record that it did not ask for, with an empty `choices` list.
Some clients read `choices[0]` without a check. It also breaks SMA-677 A5. The pages show how many
requests are estimated, and the documentation tells clients to send the option. **Open point 5.**

**Which events get a row**

| Event | Row | Reason |
|---|---|---|
| 2xx answer | yes, `succeeded` | |
| Non-2xx, connect failure, timeout, error in the stream | yes, `upstream_error` | An organization must see that its vendor fails |
| The gateway cannot deliver a 2xx (answer too large, malformed tool call) | yes, `gateway_error` | The vendor still bills the tokens |
| The client disconnects | yes, `cancelled` | The same |
| Refused after the model name is read: limits (429), model route, tool policy, vendor key | yes, `refused`, no tokens | "Why does my key not work?" is a first use of the Logs page |
| 401, or 403 of the `InvokeModel` check | no | There is no trusted caller, or IAM refused the right. The metrics count them |
| A body that cannot be read | no | No model name, so nothing to group |
| `count_tokens` | no | The vendor does not bill it. Coding tools call it often |
| MCP relay | no | No model tokens. The value `mcp` of `kind` is reserved |
| Judge calls | not now | They use the operator's vendor key, and no price exists for them. `kind` = `judge` is reserved. The Usage page says that they are not included. **Open point 6** |
| External agent calls | not now | The route is not on `main`. `kind` = `agent` is reserved |

**Refusals cannot push out real records.** A client in a retry loop can make many 429 answers. A
refusal enters a queue only while the queue is less than half full. A dropped refusal counts with its
own reason (`refusal_shed`).

**Attribution.** The record needs facts that the gateway does not have now. Two additive IAM changes
give them, with no new call on the request path:

- `IntrospectApiKeyResponse` gets `principal_name` (the service account name) and `key_prefix`.
- `GetScopeModelRoutesResponse` gets `team_id`, `team_name` and `project_name` of the scope that was
  asked. IAM reads the parent of a project to resolve the routes. The gateway caches the answer.

An older IAM sends none of them. The record then has null in these places. For a signed-in user the
scope is only the organization, so team and project are null. The record holds the user's PRN, and
never a name or an e-mail address.

### 4. Cost

Prices are USD for 1 million tokens. The record copies the four prices of the route at the time of
the call, because IAM keeps no price history. The route cache can be older than the last change by
its refresh time. That is accepted.

```text
cost = ( input × price_input + output × price_output
       + cache_read × price_cache_read + cache_write × price_cache_write ) / 1 000 000
```

One formula serves all providers, because section 3 makes the four numbers separate. The gateway
calculates it once, with exact integer arithmetic (no floating point), and stores the result.

`cost_status`:

- `priced`: each number above zero has a price. A stored price of 0 is a price, so $0.00 is correct.
- `no_price`: at least one number above zero has no price. `cost_usd` is null. There is no partial
  cost and no use of the input price for the cache. A partial sum looks complete, and it is wrong.
- `no_tokens`: nothing was used. `cost_usd` is null.

An estimated record with prices has a cost, and its `usage_source` marks it.

The cost is the list price that the administrator typed. It does not know a discount, a service tier,
or the higher price of a one-hour Anthropic cache write, because IAM stores one cache write price.
The Spend page says "Calculated from the prices in Models. It is not an invoice."

### 5. Record and tables

The database belongs to the gateway only, as the agent host has its own. A shared database with a
separate schema is not supported.

**`usage_record`**, partitioned by month on `occurred_at`. Primary key `(id, occurred_at)`.

| Column | Type | Note |
|---|---|---|
| `id` | uuid | UUIDv7, made when the request arrives |
| `occurred_at` | timestamptz | The millisecond of `id`. So a read by id finds the partition |
| `kind` | text | `model`. Reserved: `judge`, `mcp`, `agent` |
| `org_id` | uuid | |
| `team_id`, `project_id` | uuid null | |
| `principal_prn` | text | A service account or a user |
| `api_key_id` | uuid null | null for a signed-in user |
| `endpoint` | text | `chat_completions`, `responses`, `messages` |
| `stream` | boolean | |
| `model_name` | text | The name that the client sent, at most 256 characters, with control characters removed |
| `model_id`, `model_credential_id` | uuid null | null when no route was found |
| `credential_generation` | bigint null | |
| `provider`, `vendor_model` | text null | |
| `outcome` | text | `succeeded`, `upstream_error`, `gateway_error`, `cancelled`, `refused` |
| `http_status` | smallint null | The status that the client got. null when it left before an answer |
| `error_code` | text null | A code of the error registry (ADR-0019), never a vendor text |
| `usage_source` | text | `reported`, `estimated`, `none` |
| `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens` | bigint null | |
| `price_input`, `price_output`, `price_cache_read`, `price_cache_write` | numeric(18,6) null | As in IAM |
| `cost_usd` | numeric(30,12) null | |
| `cost_status` | text | `priced`, `no_price`, `no_tokens` |
| `duration_ms` | bigint | To the last byte |
| `first_byte_ms` | bigint null | Streams only: to the first forwarded chunk |
| `request_id`, `correlation_id` | uuid null | |

The text columns with a fixed set have a `CHECK`. Indexes: `(org_id, occurred_at DESC, id DESC)`,
`(org_id, project_id, occurred_at DESC, id DESC)`, `(org_id, api_key_id, occurred_at DESC, id DESC)`,
`(org_id, request_id)`. The builder measures the other filters before adding an index.

**`usage_hourly`**, the rollup, partitioned by month. One row for each UTC hour and each combination
of organization, team, project, principal, key, model name, model id and provider. It holds sums:
requests for each outcome, estimated requests, requests with no price, the four token numbers, the
cost, and the cost of estimated requests. The unique key uses `NULLS NOT DISTINCT`, so the database
must be Postgres 15 or later (the repository tests with 16). A record with no `model_id` goes to the
rollup with an empty model name. Otherwise a client could make a new rollup row with each invented
model name.

**`usage_label`**: `(org_id, kind, id)` → the last name that the gateway saw, for a team, a project,
a service account and a key prefix. The reads join it. So no page needs one IAM call for each row,
and an archived team keeps its name.

**`usage_loss`**: `(org_id, hour, reason)` → the number of lost records. See section 6.

**Rollup in the same statement.** The writer inserts a batch with `ON CONFLICT DO NOTHING ...
RETURNING`, and the same statement adds only the returned rows to `usage_hourly`. So a batch that is
sent again after an unclear commit does not count twice. Each replica writes for itself. The group
rows are sorted, so two replicas do not deadlock.

**Retention.** A maintainer task creates the partitions for the next month and drops old ones, under
an advisory lock, in the pattern of IAM. Defaults: 3 months of records and 25 months of the rollup.
0 means "keep". **Open point 4.** Size, as a calculation and not a measurement: 10 requests each
second are 26 million records in 30 days. With an assumed 0.5 KB for a row, and its indexes on top,
plan 20 to 30 GB for each month at that rate.

**Archive, revoke and delete.**

- An archived organization, team or project keeps its records until the retention removes them.
  `ReadUsage` is a read, so its administrators can still open the pages.
- A revoked key and a deleted model stay visible with the prefix and the name in the record.
- IAM has no delete, so nothing cascades. The runbook gives the SQL that removes the rows of one
  organization or one principal from the four tables.

**Content.** No column can hold a prompt or an answer. `model_name` is the only text that a client
controls.

### 6. Writer, losses and database outage

- Each queue holds 10 000 records by default. The worker writes 500 records or after 1 second.
- **Store:** on a connection error the worker keeps its batch and tries again, with a delay of up to
  30 s, without an end. New records then fill the queue and drop when it is full. When the database
  refuses a batch because of its data, the worker writes the rows one by one and drops the bad ones.
- **Export:** five attempts, then the batch drops. Late analytics data in another tool is not worth
  a blocked queue.
- **Shutdown:** the gateway drains the queues for at most 5 seconds, after the last request ends.
- **Metrics**, all primed at zero, with the label `sink` (the configured name):
  `gateway_usage_records_total` (no `sink`), `gateway_usage_written_total`,
  `gateway_usage_dropped_total{reason}` with `queue_full`, `refusal_shed`, `retries_exhausted`,
  `rejected` and `shutdown`, `gateway_usage_queue_depth`, and `gateway_usage_sink_up`. One alert
  watches the drops, and one watches a store that is down.
- **The note in the console.** The worker of the store keeps the number of drops for each organization
  and hour in memory (at most 1 000 organizations). It writes them to `usage_loss` after the next
  successful batch. The pages then show "About 120 requests are missing in this period, because the
  usage store was not available." This is cheap: one small table and one more field in the answer.
- **What nobody can count:** the records in the queue when the process crashes, and drops that were
  not written before a stop. The documentation says this.

**The gateway serves without its database.**

- A wrong configuration stops the boot. A database that is down does not.
- The migration runs in the background, under the advisory lock. The worker starts to write after it.
  The reads answer `UNAVAILABLE` until then.
- `/readyz` does not change. It depends on IAM only. If it depended on the usage database, an outage
  of an analytics store would stop all model traffic.
- A migration must be additive, because an old and a new replica run at the same time.

### 7. Read API

**Contract:** `paigasus.gateway.v1.UsageService`, in a new `contracts/proto/paigasus/gateway/v1/usage.proto`.

| Call | Answer | Source |
|---|---|---|
| `GetUsageReport` | Totals, one series for each hour or day, the requested breakdowns, the losses | `usage_hourly` |
| `ListUsageFacets` | The models, keys, teams and projects that have usage in the range, at most 200 of each | `usage_hourly` |
| `ListUsageRecords` | One page of records | `usage_record` |
| `GetUsageRecord` | One record | `usage_record` |

- One call gives the whole report. So all numbers of a page come from one snapshot, with one
  permission check.
- A breakdown is by model, key, team, project or principal. It has the top 10 rows by default (at
  most 50) and one "other" row, so its sum equals the total.
- Money is a decimal string, as in `ModelPrices`. Each total has the cost, the number of requests
  with no price, and the number of estimated requests.
- **Range:** `since` (inclusive) and `until` (exclusive), as UTC times. The report has hour buckets up
  to 48 hours and UTC day buckets above that, and at most 366 days. A record list has at most the
  retention of the records.
- **Paging:** keyset on `(occurred_at, id)`, newest first, 50 rows (at most 200). The token is opaque
  and holds a hash of the scope and the filters, so a token with other filters is refused. There is
  no total count.
- **Filters:** team, project, key, principal, model, outcome, "no price", "estimated", request id.
- Reads use their own small connection pool with a statement timeout of 5 seconds. A slow report
  cannot stop the writer.

**Authorization.**

- A new Cedar action **`ReadUsage`**, a read, in IAM. `org_admin`, `team_admin` and `project_admin`
  hold it. `platform_admin` holds each action. The member roles, `gateway_user` and the service roles
  do not: a record shows which person called which model and when. **Open point 3.** The change needs
  a new `STARTER_POLICY_REVISION`.
- Each request names one `scope_prn`: an organization, a team or a project. The gateway
  authenticates the caller and asks IAM `IsAuthorized` for `ReadUsage` on that PRN with the caller's
  own credential, as the auth layer does for `InvokeModel`.
- The gateway takes `org_id`, and `team_id` or `project_id`, from the checked PRN. It adds them to each
  query. A filter can only make the result smaller. `GetUsageRecord` answers `NOT_FOUND` for a
  record outside the scope.
- A record with no team (an organization key or a user) is visible at the organization scope only.
- The caller sends a Bearer token or an API key. DPoP is refused, as on the trace export.
- An allowed read writes no audit row. For a denied read, the existing rules of IAM apply.

**Listener.** `grpc_addr` in the gateway configuration, needed only with a store. TLS is the listener
that IAM and the agent host use (`paigasus-tls`, feature `listener`, ADR-0033). The console gets
`PAIGASUS_GATEWAY_GRPC_URL` and `PAIGASUS_GATEWAY_GRPC_CA_PATH`, both optional. The CA file replaces
the default roots, as the IAM one does. When the URL is not set, the pages are not available.

### 8. Configuration

```toml
grpc_addr = "0.0.0.0:8089"      # only with [usage.store]

[usage]
enabled = false                 # default

[usage.store]                   # at most one
kind = "postgres"
database_url = "postgres://…"   # GATEWAY_USAGE__STORE__DATABASE_URL, redacted in every output
record_retention_months = 3
rollup_retention_months = 25
migration_lock_wait_secs = 120

[[usage.exports]]               # zero or more
kind = "langfuse"
name = "langfuse"               # the metric label
endpoint = "https://<host>/api/public/otel/v1/traces"
headers_file = "/run/secrets/langfuse-otlp-headers"
```

`enabled = true` with no store and no export stops the boot. An unknown `kind` stops the boot. The
queue size, the batch size and the flush time have the defaults of section 6.

**Postgres TLS.** The client uses aws-lc-rs through the direct `sqlx` line, with the guard test that
the agent host has. The DSN holds `sslmode` and `sslrootcert`, as for the other services. sqlx uses
`prefer` by default, which can fall back to plain text. So the gateway writes a warning at boot when
the host is not loopback and `sslmode` is weaker than `verify-full`. It does not refuse, because IAM
and the agent host accept the same DSN today.

**Connections.** Each replica opens at most 6: two for the writer and the maintainer, four for reads.

**Helm.** The chart gets only two values for the console: the gRPC address of the gateway and its CA.
The database settings go into the gateway configuration, outside the chart, and into the runbook.

### 9. The Langfuse adapter (boundary only)

- **Wire:** OTLP over HTTP/protobuf to the Langfuse endpoint. Langfuse does not accept gRPC. The
  adapter follows the rules of ADR-0030 for `headers_file`, `extra_ca_bundle_path` (it adds) and
  plain-text endpoints. It builds finished spans from the record. The gateway does not turn on
  tracing for this.
- **Mapping:** one record is one trace with one observation.

| Langfuse | Source |
|---|---|
| trace id | `id` of the record. So a second send has the same id |
| `langfuse.observation.type` | `generation` |
| `langfuse.trace.name` | `gateway.<endpoint>` |
| start and end time | `occurred_at`, plus `duration_ms` |
| `langfuse.observation.model.name` | `vendor_model`, or `model_name` when null |
| `langfuse.observation.usage_details` | JSON: `input`, `output`, `cache_read_input_tokens`, `cache_creation_input_tokens`. Langfuse needs separate buckets, and ours are |
| `langfuse.observation.cost_details` | JSON with `total`. Only for `priced` |
| `langfuse.observation.level` | `ERROR` for the two errors, `WARNING` for `refused` and `cancelled`. The status message is `error_code` |
| `langfuse.user.id` | `principal_prn` |
| `langfuse.session.id` | not set. The gateway knows no session |
| `langfuse.trace.metadata.*` | organization, team, project and key ids, model name, credential id, `usage_source`, `cost_status`, request and correlation id |
| input, output | never set |

The attribute names are from the Langfuse documentation, read on 2026-12-29. Nobody tested them
against a server.

- **Langfuse can invent a cost.** When a generation has no cost, Langfuse calculates one from its own
  model prices. So a `no_price` record can show a cost there. The adapter does not send 0. The
  metadata says `no_price`, and the runbook explains it.
- **Double count with the agent host.** The agent host already exports its own `chat <model>` spans
  with `langfuse.user.id` and `langfuse.session.id` (ADR-0030). It calls the models through the
  gateway. If both export to one Langfuse project, each agent call counts twice. The runbook says:
  use a separate Langfuse project for the gateway. A join of the two traces needs the `traceparent`
  of the agent host on its gateway calls, and that is a later step.
- **Data that leaves.** The export sends ids of all organizations to one Langfuse project. It holds
  no content and no e-mail address. The operator decides this with the configuration.

**Delivery (recommended).** The first delivery has the port, the fan-out and Postgres. The Langfuse
adapter is the last sub-issue. It proves the port with a real second backend. It can start as soon as
the store is merged. **Open point 1.**

### 10. Console

**Side menu.** Three entries in the group "Organization", after "API keys": **Usage** (`/usage`),
**Spend** (`/spend`), **Logs** (`/logs`). Each uses `navStateOf(gateway, 'gateway.usage')` and
`prefetch={false}` (the shell does this for an organization entry). An entry is absent when
`PAIGASUS_GATEWAY_GRPC_URL` is not set.

**Scope.** The three pages are below `/orgs/[org]`. The filters `team` and `project` in the query
select the scope that the page asks for. A team or project administrator has no right on the
organization, so the organization scope gives them 403. They get a tab **Usage** on the team page and
on the project page (`TabNav`). It shows the Usage page and the spend for that scope, with a header
action "Logs" that opens the Logs page with the filter set.

**Common parts.** Each page uses `ConsolePage`, `PageHeader`, `StatGrid`, `StatCard`, `SectionCard`
and the table components.

- The filter bar is a GET form, so each view has a URL. Presets: last 24 hours, 7 days (default), 30
  days, 90 days, and a custom range with two date fields. All times are UTC and have the label "UTC",
  with `<DateTime>` of the SMA-1107 design. The values for the lists come from `ListUsageFacets`.
- Each page makes the organization head call, one report or list call, and one facets call. Logs and
  a breakdown by user add one `BatchGetUsers`. If it fails, the page shows the id of the user.
- A server-paged list has no sort header (rule of SMA-1107). A breakdown is complete or has the
  "Other" row, and it also gets none.

**Usage** ("Requests and tokens. Calls of the tool policy judge are not included.")

- Stat cards: Requests, Failed, Refused, Tokens. The Tokens card has the note "12% of the requests
  are estimated" when there are any.
- Charts: "Requests" (succeeded, and failed or refused) and "Tokens".
- Tables, each in a `SectionCard`: *By model* (Model, Requests, Failed, Refused, Input, Output, Cache
  read, Cache write, Estimated), *By API key* (Service account, Key prefix, Requests, Tokens,
  Estimated), *By team* and *By project* (Name, Requests, Tokens). "Failed" is `upstream_error` and
  `gateway_error`. A cancelled request counts only in Requests.

**Spend** ("Calculated from the prices in Models. It is not an invoice.")

- Stat cards: Spend, Average for each priced request, Requests with no price (it links to Logs with
  that filter), Spend from estimates.
- Chart: "Spend".
- Tables: *By model* (Model, Spend, Requests, No price), *By API key*, *By team*, *By project*, *By
  user* (Name, Spend, Requests, No price).
- **No price:** a value is a sum of priced requests only. When some requests have no price, the note
  says "42 requests have no price". When no request is priced, the value is null with the note "No
  price". It is never $0. A cost below one cent shows as "< $0.01", with the exact value on the
  record page.

**Logs**

- One table: Time, Result, Model, Caller (service account and key prefix, or user), Project (or
  team), Input tokens (with the cache), Output tokens, Cost, Duration. An estimated number has the
  mark "est.". Cost shows "No price", or "–" for `no_tokens`.
- Filters: range, team, project, key, model, result, no price, request id.
- Footer: "Older" and "Newest". There is no page number and no total.
- A row links to `/orgs/[org]/logs/[record]`, with all fields in a `<dl>` inside a
  `SectionCard`, the four prices and the calculation.

**States**

| State | View |
|---|---|
| No records in the range | `EmptyState`: "No requests in this period." |
| `ReadUsage` denied | 403 view. The status stays 403: no `loading.tsx` and no Suspense boundary |
| Bad organization id, unknown record, record outside the scope | 404 |
| Bad filter or page token | The page with a message at the filter bar, and no data |
| Gateway or database not available | `SectionError` in the cards. The page head and the filters stay |
| Records were lost in the range | One line below the filters, with `role="status"` |

**Charts.** One new hand-written component, `BarChart`, in `@paigasus/ui`: vertical bars in SVG, one
or two stacked series, a label for each axis, and a data table for screen readers. It renders on the
server and needs no client code. It uses the tokens `primary`, `destructive` and `muted-foreground`,
so no new colour token is necessary. The series also differ by a legend and by their position. A
library such as Recharts adds D3 packages and client code for three simple charts, so it is not used.

## Tests

**Capture (Rust, no Docker)**

- For each endpoint, stream and non-stream: exactly one record on success, upstream error, timeout,
  disconnect, and each refusal. Usage on and `[limits]` off is one of the cases.
- The bytes to the vendor and to the client are equal with usage on and off.
- The charges of the token budget are equal before and after the change, on the existing corpus.
- The split for each provider. For OpenAI, the four numbers add up to `total_tokens`.
- Cost: exact values, a price of 0, a missing price with and without tokens of that kind, large
  numbers.
- A canary text in a prompt, a tool argument, a vendor error and a key is not in the record, not in a
  log line and not in an export.
- A backend that never answers does not change the time of a request. One blocked backend does not
  stop the other one.

**Store (Docker)**

- Migration with two replicas. A new partition and a retention drop. A batch sent twice counts once.
  Two writers on the same rollup rows. The rollup equals the sum of the records.
- Database down at boot, and database stopped during traffic: the gateway serves, `/readyz` is ready,
  the losses are counted and later appear in `usage_loss`.
- Tenant isolation: for each of the four calls, two organizations, two teams and two projects.
- Paging with equal timestamps and with new rows between two pages.
- `EXPLAIN` with some million generated rows. The builder writes the numbers into the pull request.

**Console**

- Unit tests and axe cases for `BarChart` and the pages. The exact list of calls for each page, as
  the control on "no fan-out". 403 and 404 for each new page. "No price", "est." and "Other".
- Playwright with a fake gRPC `UsageService`, as the suite of the agents console does for the
  agent host.

**Not testable on a developer machine**

- Real vendor usage numbers and a real Langfuse server. Both need an account. The Langfuse test uses
  a local OTLP receiver.
- The load of a real deployment. No request rate is known.
- The whole path in the kind suite, because the chart does not deploy the gateway.
- Some gates need a different bash (`CLAUDE.md`). CI gives the verdict. Playwright on the current
  development Mac needs a temporary browser configuration.

## Delivery

Eight sub-issues, one pull request each. Before the first one, Sven accepts the ADR.

| # | Pull request | Needs | Testable alone by |
|---|---|---|---|
| 1 | **Contracts and IAM:** `usage.proto`, capability key `gateway.usage`, `ReadUsage` with its roles, the additive attribution fields | ADR | IAM tests, `buf breaking` |
| 2 | **Capture:** record, split readers, cost, meter, `UsageSink` port, fan-out with worker. No configuration switch yet, so nothing runs in production | – | A memory sink in tests |
| 3 | **Postgres store:** `[usage]` configuration (off by default), migrations, writer, rollup, losses, maintainer, metrics, alerts, runbook | 2 | Docker tests |
| 4 | **Read API:** `UsageReader`, `UsageService`, gRPC listener with TLS, the capability | 1, 3 | Docker tests, fake IAM |
| 5 | **`BarChart`** in `@paigasus/ui` | – | Unit and axe tests |
| 6 | **Usage and Spend pages:** SDK client, configuration, menu, filter bar, the team and project tab, the chart values | 1, 5 | Fake `UsageService` |
| 7 | **Logs page** and record page | 6 | Fake `UsageService` |
| 8 | **Langfuse adapter** | 3 | Local OTLP receiver |

In parallel: 1, 2 and 5 at once. Then 3 and 6. Then 4, 7 and 8. The menu entries appear only when the
gateway advertises the capability, so 6 can merge before 4.

Roll out IAM first, then the gateway, then the console. An older IAM refuses
`ReadUsage` as an unknown action, so the pages show an error and no data.

SMA-988 must not be in the title, the body or the commits of pull requests 1 to 7, because Linear
closes an issue on the first pull request that names it. Each pull request uses its own key.

## Open decisions for the owner

1. **Langfuse adapter: when?** Recommendation: not in the first delivery. Port, fan-out and Postgres
   first. The adapter is sub-issue 8, directly after the store.
2. **Langfuse: one project for the deployment, or one for each organization?** Recommendation: one,
   set by the operator. One for each organization needs stored secrets and a settings page.
3. **Who can read usage?** Recommendation: the administrators of the organization, team or project,
   and the platform administrator. Members cannot, because the records show who called what and when.
4. **Retention.** Recommendation: 3 months for single records, 25 months for the hourly sums.
5. **Chat streams without `include_usage`.** Recommendation: estimate, and mark it. The alternative is
   that the gateway adds the option, which is more exact but changes the answer that the client gets.
6. **Judge calls.** Recommendation: no rows now. The Usage page says so. With `billing = "tenant"`,
   the token budget is then higher than the tokens on the page.
7. **A model with only some prices.** Recommendation: the request has "no price" when a used token
   kind has none. The alternative is the input price for the cache, which gives a wrong number.

## Left to the builder

- Module, type and field names, SQL details, the exact index set after a measurement.
- A copy of the migration lock module, or one shared crate. IAM and the agent host each have a copy.
  A copy is acceptable here. A shared crate changes two more services.
- How the meter goes through `interception.rs`, with the smallest change to the charge guard.
- The port number of `grpc_addr`.
- The wording of the pages, in Simplified Technical English, and the exact widths of the tables.
- Whether `ListUsageFacets` runs in parallel with the report or inside one transaction with it.
