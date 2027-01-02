# A usage record in the gateway, and the screens Usage, Spend and Logs

- **Date:** 2026-12-29
- **Base:** `main` at `fd334ae6`
- **Status:** all decisions of the owner are made (2026-12-29). Nothing is open for the owner. The ADR
  draft is `2026-12-29-adr-0036-gateway-usage-record-draft.md`.
- **Parent issue:** SMA-988. Linear closes a parent issue on the first pull request that names it. So
  no pull request title, no pull request body and no commit message may name it. Each pull request uses
  only the key of its own sub-issue (see "Delivery").
- This is project 3 of the console work (see "Non-goals" of
  `2026-12-28-sma-1093-console-nav-frame-cards-design.md`).

**(Sven)** marks a decision of the owner. All other decisions are calls of the author, and Sven can
change them.

Path short forms: `GW/` = `rs/crates/services/paigasus-gateway/src/`, `IAM/` =
`rs/crates/services/paigasus-iam/src/`, `GC/` = `ts/apps/gateway-console/`.

## Decisions of the owner (2026-12-29)

| # | Question | Decision **(Sven)** | Section |
|---|---|---|---|
| 1 | Langfuse adapter: when? | The last sub-issue, after the Postgres store | 9, Delivery |
| 2 | Langfuse target | One for each **organization**. The records of one organization never go to the project of another one | 9 |
| 3 | Readers | Administrators read their scope. Each member also reads the records of their own calls | 7 |
| 4 | Retention | 3 months of single records, 25 months of hourly sums, as configuration defaults | 5 |
| 5 | Chat streams with no usage numbers | Estimate by default. A setting for each model asks the server for usage | 3a |
| 6 | Calls of the tool policy judge | They get rows, marked as system calls | 3b |
| 7 | A model with only some prices | The whole call shows "No price" and is not in the sum. The pages show how many calls have no price | 4 |
| 8 | An export of the whole platform to one target | Removed. There is only one target for each organization | 9.7 |
| 9 | The id of a person in the Langfuse export | The export sends the PRN of the person. The settings page says so | 9.5, 9.6 |
| 10 | A price for judge calls | No price now | 3b |
| 11 | The Spend page for a member | Yes, for the cost of their own calls | 10 |

Decisions 8 to 11 were recommendations of the author. The owner accepted each one as recommended.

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
2. The store is a Postgres database of the gateway **(Sven)**. It replaces the direction of the old
   issue text (Parquet on S3 with DuckDB).
3. The backend is pluggable **(Sven)**. Another backend is one adapter. Langfuse is the first one,
   with one target for each organization **(Sven)**.
4. A backend never delays and never fails a model request **(Sven)**.
5. Three pages in the gateway console: Usage, Spend and Logs.
6. Lost records are counted, and the console shows the loss.
7. A member sees their own calls, and never the calls of another person **(Sven)**.

## Non-goals

- An invoice, or a record that is complete by guarantee. Records can be lost **(Sven)**.
- A budget in currency, or a refusal that uses this record. Budgets stay in tokens (ADR-0025).
- Prompt and answer text. A setting that stores them is not part of this design.
- An export to CSV, alerts for each organization, end-user ids and tags.
- A store for each organization. The store is a setting of the operator.
- An export of all organizations to one target **(Sven)**. Section 9.7 gives the reason.
- An export target for a team or a project.
- A gateway deployment in the Helm chart. The chart does not deploy the gateway backend today
  (`charts/paigasus/values.yaml`, `zones.gateway.backend.deploy: false`).
- Rows for MCP calls and external agent calls. The schema reserves a place for them.

## Anti-goals

The work fails if one of these is true, also when all tests pass.

- A model request waits for a backend, or fails because of one.
- With usage on, a request byte or a response byte differs from the bytes with usage off. The one
  exception is a model with the setting of section 3a on.
- The token budget charges a different number than before. The same exception applies.
- A record of one organization goes to the Langfuse project of another organization.
- An organization administrator makes the gateway connect to an internal address.
- A member gets a record of another person, with any parameter.
- A total mixes user calls and system calls, and the page does not say so.
- A missing price shows as $0, or a sum hides that some requests have no price.
- An estimated number looks like a reported number.
- A prompt, an answer, tool arguments, a key, an e-mail address or the text of an upstream error is
  in a record, a log line or an export. The secret key of Langfuse is in none of them either.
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
- **A service account belongs to a node, not to a person.** `ServiceAccount.owner` is an organization,
  a team or a project. `audit` names the person who made it, but that is not ownership.
- **A signed-in person calls at the organization only.** `oidc_org_prn` gives an organization PRN. So
  the record of a person has no team and no project.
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
- `@paigasus/ui` has a chart layer since SMA-1123, at `@paigasus/ui/charts`. Its design is
  [`2026-12-30-ui-chart-layer-design.md`](2026-12-30-ui-chart-layer-design.md).
- **IAM seals vendor keys to the gateway.** `paigasus-model-seal` binds each blob to its row. Its
  rule: a new type of blob must join the proof of `paigasus-gateway model-credentials reseal
  --dry-run`.
- **The gateway drops its IAM caches at each `iam.policy.>` event.** It does not read the payload
  (`GW/adapters/nats/policy_events.rs`). A new event below this subject needs no new NATS right.

## Approaches

### Where the record lives

| Option | For | Against |
|---|---|---|
| **A. Postgres of the gateway (selected, Sven)** | Filters and keyset paging on single rows. Known patterns for migrations, partitions and TLS. No other service in the path | The first database of the gateway. The operator must run and size it |
| B. Events on NATS, a consumer stores them | The producer chain exists for tool decisions | No consumer for gateway data exists. It needs Redis, NATS **and** a database. More parts for the same result |
| C. The gateway reports to IAM | The console can read IAM now | Usage load shares the database with authorization. The chart pins IAM to one replica. ADR-0025 keeps spend logic in the gateway |
| D. Prometheus or Tempo | No new store | No key, model or organization in the labels, and the rule forbids them. No single rows. The console would have to do the tenant isolation |
| E. Parquet on S3 with DuckDB (the old issue text) | Cheap storage for a long time | No service runs the queries. Paging and filters over single rows are hard. Small files need a compaction job with one owner. DuckDB is a new C++ dependency |

Option A is the only one that gives the Logs page with parts that exist. E stays possible later as an
adapter, because the backend is pluggable.

### How the console reads it

- **gRPC `UsageService` on the gateway (selected).** It follows ADR-0018 and gives typed clients. The
  cost is a second listener, as IAM and the agent host have.
- JSON over HTTP, as `GET /v1/decisions/trace`. It needs no listener. But the trace is one file
  download. Four query calls with filters would be a second hand-written HTTP API.
- The console reads Postgres. Rejected: it puts the tenant check into the console.

## Design

### 1. Parts

```text
pipeline ─ RequestMeter ┐
judge ──── JudgeDraft ──┴ UsageRecord
                              │  UsageSink port (domain): never blocks, never fails
                              ▼
                         UsageFanout
             ┌────────────────┴──────────────────┐
       queue + worker                 organization export router
             ▼                         (one buffer for each organization)
     store "postgres"                            ▼
             ▲                        Langfuse of organization A, B, …
     UsageReader port
             ▲
     gRPC UsageService ◄── gateway console
```

Three interfaces separate the parts:

- **`UsageSink`** (`GW/domain/usage.rs`): `record(UsageRecord)`. It takes one record. It never blocks
  and never fails, as `DecisionLog::record` does. The pipeline and the judge know only this port.
- **`UsageBackend`** (write side of one backend): an async `write` of one batch. For an export, the
  call also gets the target. The error says *retry*, *rejected* or *refused* (bad credentials). The
  shared code owns the buffers, the retries and the metrics. So an adapter holds only the format.
- **`UsageReader`** (read side): the four reads of section 7. Only a store implements it.

### 2. Backends

There are two kinds of backend:

- The **store** receives all records and answers queries. The operator configures exactly one.
  Postgres is the only one. Two stores could give two answers to one question.
- An **organization export** only receives records, and only those of its own organization. The
  organization administrator configures it. Langfuse is the first one.

Usage needs the store. An export with no store is not supported. The settings page, its status and
its test use the read API, and the read API starts only with a store.

**Isolation.** The store and the export router have separate queues and separate workers. When one is
slow or down, only its queue fills. The other one and the request path see nothing. The record is
shared (`Arc`), so the second queue costs little memory.

**What the console shows.** The gateway advertises two new capabilities, in the pattern of
`gateway.decision.trace` (`GW/service_info.rs`):

| Configuration | `gateway.usage` | `gateway.usage.export` | Console |
|---|---|---|---|
| usage off | absent | absent | No menu entries. A direct URL shows "Usage is not available on this deployment." |
| store | present | absent | The three pages |
| store and organization exports on | present | present | The three pages and the export settings |
| store configured, database down | present | as configured | The pages show the section error. The menu stays |
| store configured, no `grpc_addr` | absent | as configured | No menu entries. |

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

**A chat stream without `include_usage`** is `estimated`. That is the default **(Sven)**. Section 3a
has the setting that asks for the real numbers.

**Which events get a row**

| Event | Row | Reason |
|---|---|---|
| 2xx answer | yes, `succeeded` | |
| Non-2xx, connect failure, timeout, error in the stream | yes, `upstream_error` | An organization must see that its vendor fails |
| The gateway cannot deliver a 2xx (answer too large, malformed tool call) | yes, `gateway_error` | The vendor still bills the tokens |
| The client disconnects | yes, `cancelled`. After the final usage of a stream: `succeeded` | The same. A client can close after the last record, and the answer was complete then |
| Refused after the model name is read: limits (429), model route, tool policy, vendor key | yes, `refused`, no tokens | "Why does my key not work?" is a first use of the Logs page |
| 401, or 403 of the `InvokeModel` check | no | There is no trusted caller, or IAM refused the right. The metrics count them |
| A body that cannot be read, two `model` keys, a stream while streams are off | no | No model name to trust, or an operator setting. The gateway refuses these before it looks for a route |
| `count_tokens` | no | The vendor does not bill it. Coding tools call it often |
| MCP relay | no | No model tokens. The value `mcp` of `kind` is reserved |
| Judge calls | yes, as system calls **(Sven)** | Section 3b |
| External agent run (`/agents/{label}/ag-ui`) | no | See below |
| Vendor key test, model list | no | They use no model tokens |
| A caller scope that names no organization (403 of the model route) | no | `org_id` is required, and no organization administrator could read the row |

**External agent calls get no row.** The route is on `main` since SMA-1040. Three reasons:

- The gateway does not see the model call of the agent. An AG-UI event can hold token counts, but the
  agent wrote them. They are a claim, and not a number of a vendor.
- An agent that calls its model through the gateway makes normal model rows with its own key. A second
  row for the run would count the same tokens twice.
- SMA-1044 plans a call record for these runs, with its own stream. The status and the time belong
  there. The Usage page must not become a second, different list of agent runs.

The value `agent` of `kind` stays reserved.

**Refusals and system calls cannot push out user calls.** A client in a retry loop can make many 429
answers. One request can cause several judge calls. A refusal or a judge record enters a queue only
while the queue is less than half full. Such a drop has its own reason (`refusal_shed`,
`system_shed`).

**Attribution.** The record needs facts that the gateway does not have now. Two additive IAM changes
give them, with no new call on the request path:

- `IntrospectApiKeyResponse` gets `principal_name` (the service account name) and `key_prefix`. A key
  has no name, so each page shows the service account name and the prefix.
- `GetScopeModelRoutesResponse` gets `team_id`, `team_name` and `project_name` of the scope that was
  asked. This gives the team of a project key. IAM reads the parent of a project to resolve the
  routes. The gateway caches the answer.

An older IAM sends none of them. The record then has null in these places. The scope of a team key or
of a project key still gives its own id. For a signed-in user the
scope is only the organization, so team and project are null. The record holds the user's PRN, and
never a name or an e-mail address.

### 3a. The setting "Ask for usage" of a model

**(Sven)** By default the gateway estimates. An administrator can turn on a setting for one model.
Then the gateway asks the server for the real numbers.

**The field in IAM.** `ask_stream_usage`, a boolean, default false. It is additive in proto, on the
pattern of `api_support`:

- `Model` and `RouteModel` get `bool ask_stream_usage`. `PutModelRequest` gets it as `optional`. An
  absent value keeps the stored value on an update and gives false on a create. So an older console
  cannot reset it.
- One column on `model`, `boolean NOT NULL DEFAULT false`, in the next free migration.
- IAM refuses `true` with an `anthropic` credential (`model-field-invalid`, field `ask_stream_usage`).
- A holder of `ManageModels` at the owner scope of the model sets it: the administrator of the
  organization, the team or the project. A grant does not change it. It applies to each caller of the
  model.

**The form.** The model form is in the gateway console (`GC/app/_components/model-form.tsx`). The
IAM console has no model form. A checkbox below "Supported API", only for an OpenAI-family key: "Ask
for usage in chat streams". Help text: "The gateway adds `stream_options.include_usage` to each chat
stream. If streams of this model then fail, turn it off. Not all servers accept the option." The
playground always sends the option. So a playground test shows if the server accepts it.

**When the gateway acts.** All of these must be true: the endpoint is chat completions, `stream` is
true, the setting of the model is on, and a meter exists (usage or `[limits]`).

**The request edit**

| `stream_options` in the request | The gateway |
|---|---|
| absent | adds `"stream_options":{"include_usage":true}` |
| `null`, or a value of another type | replaces the value with `{"include_usage":true}` |
| an object without `include_usage` | adds `"include_usage":true` to the object |
| an object with `include_usage: true` | **changes nothing, in the request and in the answer** |
| an object with another `include_usage` value, `false` included | replaces the value with `true` |
| `stream`, `stream_options` or `include_usage` twice, or in another letter case | 400 `invalid-request-body`, before the limits |

- The setting wins over the client. A client that sends `include_usage: false` gets no usage record,
  as it asked, and the budget charges the reported total (coordinator ruling 2026-12-31, security:
  the token budget).
- The edit changes a byte range, as `rewrite_model` does. It does not parse and write the body again.
  All other bytes stay the same.
- The edit is the last change of the body, after the tool policy and the model rewrite. So the tool
  policy and the decision log see the request of the client.

**The answer edit.** Only when the gateway made the request edit:

- The gateway removes a stream record when its `choices` is an empty list **and** its `usage` is an
  object. A record with choices always passes, also when it holds usage. A record with an empty
  `choices` and no usage passes too (some servers send one at the start).
- The meter reads the record before the removal.
- To find a record, the filter holds the bytes of one incomplete record, at most 64 KiB. A larger
  record passes unchanged. At the end or at an error of the stream, held bytes go out first. A client
  acts on a record only at its blank line, so the hold adds no visible delay.
- **What stays visible:** a server that gets the option also sends `"usage":null` in each other
  record. The gateway does not remove it, because that would change each record. The OpenAI schema
  allows it.

**The rule of SMA-677.** SMA-677 A5 says that the gateway does not change the bytes. This setting is
an explicit exception to it. It is off by default, for one model, and an administrator of the owner
turns it on. With the setting off, the rule holds as before. The builder adds this to the SMA-677
rule text in `GW/lib.rs`.

**When the server refuses the option.** The caller gets the error of the server, usually a 400, as
for each other vendor error. The record is `upstream_error`, and its field `usage_asked` is true.
The record page then shows: "The gateway asked for usage numbers. If the server refuses the option,
turn it off in Models." There is no automatic retry without the option:

- A 400 has many reasons, and the gateway cannot know this one without reading the vendor text.
- A retry sends the prompt a second time and doubles the time of each failed call.
- It would hide a wrong setting for ever.

**Interception and limits**

- Order in the stream: usage scanner, then the filter, then the tool interception. So the interception
  sees the same stream as without the setting.
- When the interception ends the client stream early, the existing code reads the rest of the vendor
  stream for the charge. The usage record arrives there.
- The token budget charges the reported total instead of the estimate. The charge becomes more exact,
  and it can be higher or lower than before. The help text and the runbook say this.
- A client that disconnects still gives an `estimated` record, because the usage comes last.

### 3b. Calls of the tool policy judge

**(Sven)** Each request that the gateway sends to the judge model gets one row with `kind` = `judge`.

**What the code gives.** `Verdict.usage` has the prompt, completion and total tokens
(`GW/adapters/judge/openai.rs`). It has three gaps, and the builder closes them:

- It does not read the cached tokens. The reader of the chat endpoint does, so both use one reader.
- An answer that is not a valid verdict loses its usage, because `JudgeError` holds only the failure.
  The vendor still bills it. The error must carry the usage.
- A deadline can drop the call. So the draft starts when the request is sent, and its `Drop` makes the
  record, as in the pipeline.

**No request, no row:** a cache hit, no text, too large, no free slot, no time left.

**Columns**

| Column | Value |
|---|---|
| `org_id` | The organization whose tool call caused the judge call |
| `team_id`, `project_id`, `api_key_id` | Those of the call that caused it, where known |
| `principal_prn` | **null** |
| `parent_id` | The `id` of the model call that caused it |
| `endpoint`, `provider`, `stream` | `chat_completions`, `openai_compatible`, false |
| `model_name`, `vendor_model` | `judge.model` of the gateway configuration |
| `model_id`, `model_credential_id`, prices | null |
| `outcome` | `succeeded` for a valid verdict, `gateway_error` for an answer that is no verdict, `upstream_error` for a status, transport or time failure, `cancelled` for a dropped call |

- **The principal is null, because no person or service account asked for the call.** A table by
  user must not charge it to a person, and a member must not see it as their own. An administrator
  finds the caller through `parent_id`.
- The agent host asks for a screen with its own route (`/v1/agent-tool-calls/screen`). Then the
  organization and the key of the agent host are known. Team, project and `parent_id` are null. The
  authentication of this route drops the key id today, so it must keep it.
- The MCP path does not run the judge.
- **A judge call has no price (Sven).** The operator pays the vendor with the key in `judge.api_key_env`,
  and IAM has no such model. So `cost_status` is `no_price`, or
  `no_tokens` when no tokens are known. The billing mode does not change this.
  With `billing = "tenant"`, only the token budget is charged.
- An answer with no usage numbers is `estimated`, with the estimate that the charge uses.

**User calls and system calls.** `kind` = `model` is a user call. `kind` = `judge` is a system call.
The read API and the pages have one filter with three values: user calls (**default**), system
calls, all calls. Section 10 has the texts.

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
- `no_price`: at least one number above zero has no price. `cost_usd` is null, and the call is not
  in a sum **(Sven)**. There is no partial cost and no use of the input price for the cache. A
  partial sum looks complete, and it is wrong. Each page with a sum shows how many calls have no
  price.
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
| `kind` | text | `model` (user call) or `judge` (system call). Reserved: `mcp`, `agent` |
| `parent_id` | uuid null | Judge rows: the `id` of the model call |
| `org_id` | uuid | |
| `team_id`, `project_id` | uuid null | |
| `principal_prn` | text null | A service account or a user. null for a judge row |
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
| `usage_asked` | boolean | The gateway added `include_usage` (section 3a) |
| `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens` | bigint null | |
| `price_input`, `price_output`, `price_cache_read`, `price_cache_write` | numeric(18,6) null | As in IAM |
| `cost_usd` | numeric(30,12) null | |
| `cost_status` | text | `priced`, `no_price`, `no_tokens` |
| `duration_ms` | bigint | To the last byte |
| `first_byte_ms` | bigint null | Streams only: to the first forwarded chunk |
| `request_id`, `correlation_id` | uuid null | |

The text columns with a fixed set have a `CHECK`. Indexes: `(org_id, occurred_at DESC, id DESC)`,
`(org_id, project_id, occurred_at DESC, id DESC)`, `(org_id, api_key_id, occurred_at DESC, id
DESC)`, `(org_id, principal_prn, occurred_at DESC, id DESC)` for a member, and `(org_id,
request_id)`. The builder measures the other filters before adding an index.

**`usage_hourly`**, the rollup, partitioned by month. One row for each UTC hour and each combination
of kind, organization, team, project, principal, key, model name, model id and provider. It holds
sums: requests for each outcome, estimated requests, requests with no price, the four token numbers,
the cost, and the cost of estimated requests. The unique key uses `NULLS NOT DISTINCT`, so the
database must be Postgres 15 or later (the repository tests with 16). A record with no `model_id`
goes to the rollup with an empty model name. Otherwise a client could make a new rollup row with
each invented model name. A judge row keeps its name, because the operator sets it.

**`usage_label`**: `(org_id, kind, id)` → the last name that the gateway saw, for a team, a project,
a service account and a key prefix. The reads join it. So no page needs one IAM call for each row,
and an archived team keeps its name.

**`usage_loss`**: `(org_id, hour, sink, reason)` → the number of lost records. `sink` is `store` or
`langfuse`. See section 6.

**`usage_export_status`**: one row for each organization with a target. It holds the generation of the
target, the last success, and the last error class with its time. See section 9.

**Rollup in the same statement.** The writer inserts a batch with `ON CONFLICT DO NOTHING ...
RETURNING`, and the same statement adds only the returned rows to `usage_hourly`. So a batch that is
sent again after an unclear commit does not count twice. Each replica writes for itself. The group
rows are sorted, so two replicas do not deadlock.

**Retention.** A maintainer task creates the partitions for the next month and drops old ones, under
an advisory lock, in the pattern of IAM. Defaults **(Sven)**: 3 months of records and 25 months of
the rollup. `usage_loss` follows the rollup. 0 means "keep". Size, as a calculation and not a
measurement: 10 requests each second are 26 million records in 30 days. With an assumed 0.5 KB for a
row, and its indexes on top, plan 20 to 30 GB for each month at that rate.

**Archive, revoke and delete.**

- An archived organization, team or project keeps its records until the retention removes them.
  `ReadUsage` is a read, so its administrators can still open the pages.
- A revoked key and a deleted model stay visible with the prefix and the name in the record.
- IAM has no delete, so nothing cascades. The runbook gives the SQL that removes the rows of one
  organization or one principal from the tables. It cannot remove records that an export already sent.

**Content.** No column can hold a prompt or an answer. `model_name` is the only text that a client
controls.

### 6. Writer, losses and database outage

- The queue of the store holds 10 000 records by default. The worker writes 500 records or after 1
  second.
- **Store:** on a connection error the worker keeps its batch and tries again, with a delay of up to
  30 s, without an end. New records then fill the queue and drop when it is full. When the database
  refuses a batch because of its data, the worker writes the rows one by one and drops the bad ones.
- **Export:** section 9 has the rules.
- **Shutdown:** the gateway drains the queues for at most 5 seconds, after the last request ends.
- **Metrics**, all primed at zero. The label `sink` has only the values `store` and `langfuse`. No
  label holds an organization. `gateway_usage_records_total{kind}` (no `sink`),
  `gateway_usage_written_total`, `gateway_usage_dropped_total{reason}` with `queue_full`,
  `refusal_shed`, `system_shed`, `retries_exhausted`, `rejected`, `refused`, `target_changed` and
  `shutdown`, `gateway_usage_queue_depth`, and `gateway_usage_store_up`. One alert watches the drops
  of the store, and one watches a store that is down. The exports have no alert, because a wrong key
  of one organization is not a fault of the operator.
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

**Contract:** `paigasus.gateway.v1.UsageService`, in a new
`contracts/proto/paigasus/gateway/v1/usage.proto`.

| Call | Answer | Source |
|---|---|---|
| `GetUsageReport` | Totals, one series for each hour or day, the requested breakdowns, the losses | `usage_hourly` |
| `ListUsageFacets` | The models, keys, teams and projects that have usage in the range, at most 200 of each | `usage_hourly` |
| `ListUsageRecords` | One page of records | `usage_record` |
| `GetUsageRecord` | One record | `usage_record` |

Two more calls, `GetUsageExportStatus` and `TestUsageExport`, belong to the export settings (section
9.5). They need `ManageUsageExport`. The rules below are for the four reads.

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
- **Filters:** user or system calls (default: user), team, project, key, principal, model, outcome,
  "no price", "estimated", request id.
- Each answer names the call kinds that it includes, and its `visibility` (see below).
- Reads use their own small connection pool with a statement timeout of 5 seconds. A slow report
  cannot stop the writer.

**Authorization.** Decision of the owner: administrators read their scope, and each member reads their
own calls **(Sven)**. Two new Cedar actions in IAM, both reads. The change needs a new
`STARTER_POLICY_REVISION`.

| Action | Asked on | Roles | Gives |
|---|---|---|---|
| `ReadUsage` | an organization, a team or a project | `org_admin`, `team_admin`, `project_admin`. `platform_admin` holds each action | All records of the scope |
| `ReadOwnUsage` | an organization | `org_member` | The records of the caller only |

The second action is a call of the author. Without it, the gateway would need another right as proof
that the caller is still a member. `GetOrganization` has a different meaning, and an administrator
could not turn the own view off with a policy.

**What "own" means.** A record is own when its `principal_prn` is the principal of the person who
asks. That is each call that the person made with their own sign-in: the playground, and a client
that uses an OIDC token.

- **Calls of an API key are not own calls.** A key belongs to a service account, and a service account
  belongs to an organization, a team or a project. IAM has no person as its owner. `audit` names the
  person who made it, but that person can have left, and others can use the key. To see the calls of a
  key, a person needs `ReadUsage` on the node.
- The agent host calls models with its own key. So a member does not see the runs of agents here.
- Judge rows have no principal. They are never own.
- Only a signed-in person gets the own view. For an API key, a denied `ReadUsage` is the end.

**The rule in the gateway.** Each request names one `scope_prn`: an organization, a team or a
project. It has no field that selects the view. For each of the four calls:

1. The gateway authenticates the caller. It takes the principal, and for a signed-in person the
   role grants, from the answer of IAM.
2. IAM writes an audit record for each question that it denies. So for a signed-in person and an
   organization scope, when the person has role grants and each one is of a built-in role with no
   `ReadUsage`, the gateway asks `ReadOwnUsage` first. *Allow* gives `visibility = OWN`. On *deny*,
   it asks `ReadUsage`, because a policy can give that right with no role.
3. Each other caller gets the question `ReadUsage` on `scope_prn` first. *Allow* gives
   `visibility = SCOPE`. On *deny*, when the scope is an organization and the caller is a person, the
   gateway asks `ReadOwnUsage` on the same organization. *Allow* gives `visibility = OWN`.
4. Else `PERMISSION_DENIED`. When IAM does not answer, `UNAVAILABLE`. A failed question never goes to
   the next one.
5. For a team or a project, an allowed `ReadUsage` is not enough, because IAM does not check the
   organization in the PRN. The gateway also reads the node (`GetTeam`, `GetProject`) with the
   credential of the caller. So `ReadUsage` at a team or a project also needs the right to read that
   node. When IAM does not give the node, its usage is readable through the organization scope with
   a filter. The gateway has no credential of its own for this read.

A consequence of step 2: a policy that gives `ReadUsage` with no role grant is not visible to the
gateway. A person with such a policy, with role grants of roles with no `ReadUsage` only, and with
`ReadOwnUsage`, gets the own view. An IAM answer that says "this caller has `ReadUsage` here", with no
audit record for a no, would close this.

The gateway makes one value from this result: the checked scope, and for `OWN` also the principal.
`UsageReader` takes this value as a required argument, so no read can run without it. Each query adds
`org_id`, `team_id` or `project_id` from the checked PRN. For `OWN` it also adds `kind = 'model'` and
`principal_prn = <caller>`. The client filters come on top with AND. So a filter can only make the
result smaller. A filter with another principal gives an empty result. `GetUsageRecord` answers
`NOT_FOUND` for a record outside the scope or of another person.

- Facets, breakdowns and the "Other" row use the same condition. A member sees no name of another
  person or key. In the own view, a loss shows as "Some requests can be missing", with no number,
  because the number counts the calls of all people.
- The page token holds a hash of the scope, the visibility, the principal and the filters.
- A record with no team (an organization key or a person) is visible at the organization scope only.
- The caller sends a Bearer token or an API key. DPoP is refused, as on the trace export.
- An allowed read writes no audit row. IAM writes a denied row for a question that it denies. A page
  sends two reads, the report and the filter lists, and each read asks its own questions. On an
  organization page with no team or project filter, these cause no denied question: a person with
  `ReadUsage` there, and a person whose role grants are all of roles with no `ReadUsage` and who has
  `ReadOwnUsage`.
- Each other person with no `ReadUsage` on the scope of the page causes denied questions. A person with
  `ReadOwnUsage` on the organization page (for example a `team_admin`) causes two for one page load. A
  person with neither right there causes four. A member on a team or a project page causes two. The console does not show the tab of a team or a project to a person with no administrator role
  there (SMA-1159), when it knows all the role grants of the person.
  SMA-1160 removes the remaining denied questions.

**Listener.** `grpc_addr` in the gateway configuration. When usage is on and it is not set, the gateway
starts with a warning, writes the records, serves no reads and does not advertise `gateway.usage`
(owner decision 2026-12-31). TLS is the listener
that IAM and the agent host use (`paigasus-tls`, feature `listener`, ADR-0033). The console gets
`PAIGASUS_GATEWAY_GRPC_URL` and `PAIGASUS_GATEWAY_GRPC_CA_PATH`, both optional. The CA file replaces
the default roots, as the IAM one does. When the URL is not set, the pages are not available.

### 8. Configuration

```toml
grpc_addr = "0.0.0.0:8089"      # optional. Without it: records, but no reads and no pages

[usage]
enabled = false                 # default

[usage.store]                   # required when enabled
kind = "postgres"
database_url = "postgres://…"   # GATEWAY_USAGE__STORE__DATABASE_URL, redacted in every output
record_retention_months = 3
rollup_retention_months = 25
migration_lock_wait_secs = 120

[usage.organization_exports]
enabled = false                 # default. true: organizations can set a Langfuse target
max_records = 10000             # all organizations together
max_records_per_org = 1000
workers = 8
denied_targets = []             # as agents.denied_targets

[[usage.organization_exports.private_target]]   # as [[models.private_target]]
org = "<org uuid>"
cidrs = ["10.20.0.0/16"]
```

`enabled = true` with no store stops the boot. An unknown `kind` stops the boot. The key `enabled`
arrives with the capture (sub-issue 2). The store arrives later (sub-issue 5). Until then, `true` always
stops the boot, so nobody can turn on a capture that writes nowhere. The queue size, the
batch size and the flush time of the store have the defaults of section 6. No Langfuse endpoint and no
Langfuse key is in this file.

**Postgres TLS.** The client uses aws-lc-rs through the direct `sqlx` line, with the guard test that
the agent host has. The DSN holds `sslmode` and `sslrootcert`, as for the other services. sqlx uses
`prefer` by default, which can fall back to plain text. So the gateway writes a warning at boot when
the host is not loopback and `sslmode` is weaker than `verify-full`. It does not refuse, because IAM
and the agent host accept the same DSN today.

**The database is a new internal address.** The clients that call addresses of an organization must
refuse it: model, MCP, external agent and export. Its host goes into the background `DenyList`, as
the agent host does (`GW/adapters/deny_list.rs`). It must not go into `dependency_hosts`, because a
name of that list that does not resolve stops the boot.

**Connections.** Each replica opens at most 6: two for the writer and the maintainer, four for reads.

**Helm.** The chart gets only two values for the console: the gRPC address of the gateway and its CA.
The database settings go into the gateway configuration, outside the chart, and into the runbook.

### 9. The Langfuse export of an organization

**(Sven)** Each organization can set its own Langfuse endpoint and keys. The records of one
organization never go to the project of another one.

#### 9.1 Where the settings live

**In IAM, sealed to the gateway, as the vendor keys (SMA-986).** IAM has the organization, the
permission check, the audit log, the sealing and the refresh path. A second secret store in the
gateway would need all of these again. It is a new table, and not a row in `model_credential`. A
Langfuse key is not a vendor key: a model must not use it, and it must not show in the Models page.

> **Amended on 2027-01-02.** A test with own Langfuse servers showed that the form here does not work on v3.
> The column is `public_ref` (the Langfuse public key), not `project_ref`. The gateway does not send
> `langfuse-project-id`. It sends Basic authentication (`public_key:secret`), not a Bearer token.

**`usage_export_target`** (IAM), at most one row for each organization:

| Column | Note |
|---|---|
| `org_id` | Primary key |
| `kind` | `langfuse` |
| `endpoint` | The base URL, for example `https://cloud.langfuse.com`. The adapter adds the path |
| `project_ref` | The Langfuse project id. It is not a secret |
| `state` | `active`, `disabled` |
| `sealed_secret`, `secret_hint` | The secret key, sealed. The last four characters |
| `generation` | Plus 1 for each change of the secret |
| `created_at`, `updated_at`, `created_by`, `updated_by` | |

- `paigasus-model-seal` seals the key, with a new HPKE `info` text. The AAD holds the organization,
  the kind, the endpoint, the project id and the generation. So a blob does not open for another
  organization or another endpoint.
- A change of the endpoint or the project id needs the secret key again, as for a model `base_url`.
- **Key rotation.** The rule of `paigasus-model-seal` says that a new type of blob must join the proof
  before an operator removes an old gateway key. So `model-credentials reseal` also handles these
  blobs, also in `--dry-run`.

**API:** a new `UsageExportService` in IAM.

| RPC | Action | Who |
|---|---|---|
| `GetUsageExportTarget`, `PutUsageExportTarget`, `DeleteUsageExportTarget` | `ManageUsageExport` on the organization | `org_admin` |
| `GetUsageExportRoute` (with the sealed blob) | `ReadUsageExportRoutes` at Root | the gateway role `tool_policy_reader` |

- No answer holds the clear key. Only the last RPC holds the blob.
- `ManageUsageExport` is in `REFUSED_FOR_AGENT_EGRESS`. An agent must not redirect the records.
- Each write makes an audit entry and the event `iam.policy.usage_export.changed`. The audit entry has
  the endpoint as `scheme://host[:port]`, and no key.
- An archived organization has no route.

#### 9.2 How the gateway learns the targets

- A cache with one entry for each organization, on the pattern of `ModelRouteCache`: fresh for 30 s,
  usable for 300 s when IAM fails, dropped after 3 600 s with no use. "No target" is an entry too. A
  policy event drops all entries.
- **The request path never reads this cache.** Only the router does. A load runs in the background,
  and it does not block the records of other organizations.
- The router takes the target at the time of the send, not at the time of the record.

| Event | What the gateway does |
|---|---|
| No target | The record is dropped at once. It is not a loss and it is not counted |
| New target | Records from now on. There is no later export of old records |
| Endpoint or key changed | Waiting records go to the new target. It is the same organization |
| Target disabled or removed | Waiting records are dropped (`target_changed`). A request that runs now can still finish |
| IAM down for more than 300 s | The gateway sends nothing. Records wait in the buffer, up to its limit |
| The blob does not open | As bad credentials (see 9.3). The status says it |

A removed target stops at once with the event, and after 30 s at the latest without it.

#### 9.3 Queue, fairness and loss

One queue and one worker for each organization does not scale. So there is one router with one pool:

- **One buffer for each organization that has a target**, made on the first record and removed when it
  is empty. The limits: 1 000 records for one organization and 10 000 for all.
- **One organization is over its limit:** its new record drops.
- **All together are over the limit:** the oldest record of the *largest* buffer drops. So an
  organization with little traffic does not lose records because of a large one.
- **8 workers.** A batch has at most 100 records of one organization, or what came in 5 s. At most one
  request runs for one organization at a time. Ready organizations take turns.
- **Slow or failing targets use at most half of the workers.** A target is in this group after a
  failed send, or after a send of more than 2 s. A request has a limit of 10 s.
- **Errors:** a time-out, a connection failure, 429 and 5xx get five attempts, with a delay from 1 s
  to 60 s. The delay does not hold a worker. Then the batch drops (`retries_exhausted`).
- **401 and 403** drop the batch (`refused`). For the next 5 minutes, or until the target changes, new
  records of this organization drop too. Then one batch tests the target.
- Each other 4xx drops the batch (`rejected`). An export never changes its records and sends again.
- **Loss:** all these drops count in the metrics with no organization, and in `usage_loss` with
  `sink` = `langfuse`. The settings page shows them to the administrator. A crash loses the buffer.

**The separation of organizations** has three parts. The buffer has the organization as its key. The
adapter gets one batch and one target, and it refuses the batch when a record has another `org_id`.
The AAD binds the key to the organization.

#### 9.4 Rules for the address

An organization administrator types the endpoint. So it gets the rules of a model `base_url`:

- **IAM** checks the text (`validate_url`): `https` or `http`, a host, no user info, no query, no
  fragment, at most 2 048 bytes.
- **The gateway** uses `EgressGuard`. By default only global addresses, and only `https`. No proxy, no
  redirect. The address check runs at each name lookup, so a changed DNS answer cannot pass it.
- A private address, or plain `http`, is possible only when the operator lists the range for this
  organization in `[[usage.organization_exports.private_target]]`. An own Langfuse server in a private
  network needs this.
- The addresses of the gateway's own services are always refused: IAM, Redis, NATS, the usage
  database and the agent host, plus `denied_targets`. No send runs before each of these names
  resolved one time.
- The gateway reads at most 64 KiB of an answer. No text of the answer goes to a log or a page.

#### 9.5 Settings page

- **Where:** `/orgs/[org]/usage/export` in the gateway console. The Usage page has the header action
  "Langfuse export". It shows when the gateway has `gateway.usage.export` and `mayI` allows
  `ManageUsageExport`. There is no menu entry.
- **Who:** `org_admin` and the platform administrator. Each other person gets the 403 view.
- **Form:** endpoint, project id, secret key (write only, with the hint), on or off. The page says
  what leaves the platform: "The gateway sends the ids of teams, projects, keys and people, model
  names, tokens, cost and times. It sends no prompt, no answer, no name and no e-mail address." The id
  of a person is the PRN, an opaque id. The readers of the Langfuse project can follow one person with
  it. The owner accepted this **(Sven)**. There is no switch that leaves it out.
- **Remove** uses `ConfirmDialog`. The text says that the records in Langfuse stay there.
- **Status:** last success, last error class with its time, and the lost records of the last 24
  hours. It comes from `UsageService.GetUsageExportStatus`, which reads the store. So each replica
  gives the same answer. A replica writes the status at most once in a minute for each organization.
- **"Send a test record": yes.** Without it, an administrator sees a wrong key only after real
  traffic. `UsageService.TestUsageExport` follows the vendor key test (SMA-995):
  - It needs a signed-in person with `ManageUsageExport`. It uses only the stored target.
  - It sends one trace with the name `paigasus.test` and the time. It holds no real data.
  - The answer is one class: accepted, key refused, address refused, not reachable, server error, key
    not readable. A private name and a closed port give the same answer, "not reachable".
  - One test at a time for each organization, and a small limit for the process.
  - "Accepted" means that Langfuse took the data. The page says that the trace can need some minutes.

#### 9.6 The adapter

> **Amended on 2027-01-02.** A test with own Langfuse servers showed that the form here does not work on v3.
> The column is `public_ref` (the Langfuse public key), not `project_ref`. The gateway does not send
> `langfuse-project-id`. It sends Basic authentication (`public_key:secret`), not a Bearer token.

- **Wire:** OTLP over HTTP/protobuf to `<endpoint>/api/public/otel/v1/traces`. Langfuse does not
  accept gRPC. The headers, from the Langfuse documentation: `Authorization: Bearer <secret key>`,
  `langfuse-project-id` and `x-langfuse-ingestion-version: 4`. **Not verified:** which versions of
  an own Langfuse server accept this form. The builder tests it with a real server before the form
  is final.
- The adapter builds finished spans from the record. The gateway does not turn on tracing for this.
- **Mapping:** one record is one trace with one observation.

| Langfuse | Source |
|---|---|
| trace id | `id` of the record. So a second send has the same id |
| `langfuse.observation.type` | `generation` for a user call, `guardrail` for a judge call |
| `langfuse.trace.name` | `gateway.<endpoint>`, or `gateway.judge` |
| start and end time | `occurred_at`, plus `duration_ms` |
| `langfuse.observation.model.name` | `vendor_model`, or `model_name` when null |
| `langfuse.observation.usage_details` | JSON: `input`, `output`, `cache_read_input_tokens`, `cache_creation_input_tokens`. Langfuse needs separate buckets, and ours are |
| `langfuse.observation.cost_details` | JSON with `total`. Only for `priced` |
| `langfuse.observation.level` | `ERROR` for the two errors, `WARNING` for `refused` and `cancelled`. The status message is `error_code` |
| `langfuse.user.id` | `principal_prn` **(Sven)**. Not set for a judge call |
| `langfuse.session.id` | not set. The gateway knows no session |
| `langfuse.trace.metadata.*` | team, project and key ids, `kind`, `parent_id`, model name, credential id, `usage_source`, `cost_status`, request and correlation id |
| input, output | never set |

The attribute names are from the Langfuse documentation, read on 2026-12-29. Nobody tested them
against a server.

- **Langfuse can invent a cost.** When a generation has no cost, Langfuse calculates one from its own
  model prices. So a `no_price` user call can show a cost there. The adapter does not send 0. The
  metadata says `no_price`, and the runbook explains it. Langfuse tracks cost only for a `generation`
  and an `embedding`. So a judge call, as a `guardrail`, gets no cost.
- **Double count with the agent host.** The agent host exports its own `chat <model>` spans to the
  target of the operator (ADR-0030). It calls the models through the gateway. If an organization
  uses that same Langfuse project here, each agent call counts twice. The runbook says: use another
  project.

#### 9.7 No export of the whole platform

The first version of this design had one target of the operator for all organizations. It stays removed
**(Sven)**:

- The decision is one target for each organization. A second target with all records would put the
  records of all organizations into one project, and an organization would not know it.
- The operator has the store. It holds all records, and SQL can read it.
- It would need a second configuration, a second set of credentials and a second set of loss rules.

The ports permit it later as one more adapter. The same is true for an OTLP or a webhook export.

### 10. Console

**Side menu.** Three entries in the group "Organization", after "API keys": **Usage** (`/usage`),
**Spend** (`/spend`), **Logs** (`/logs`). They show for administrators and members, because both can
open the pages. So the menu needs no permission question. Each uses `navStateOf(gateway,
'gateway.usage')` and `prefetch={false}` (the shell does this for an organization entry). An entry
is absent when `PAIGASUS_GATEWAY_GRPC_URL` is not set.

**Scope.** The three pages are below `/orgs/[org]`. The filters `team` and `project` in the query
select the scope that the page asks for. A team or project administrator has no right on the
organization, so the organization scope gives them 403. They get a tab **Usage** on the team page and
on the project page (`TabNav`). It shows the Usage page and the spend for that scope, with a header
action "Logs" that opens the Logs page with the filter set.

**The view of a member (`visibility = OWN`).** The pages read `visibility` from the answer. They do
not ask IAM which view applies.

- One line below the page head: "You see your own calls. Calls of API keys are not included."
- **Usage:** the cards, the charts and *By model*. No table by key, team, project or user.
- **Spend:** yes **(Sven)**, with the cards, the chart and *By model*. The cost hides nothing new: `org_member`
  holds `ReadModels`, and `ListModels` gives the prices.
- **Logs:** the same table without the column Caller. The filters for team, project, key and system
  calls are absent. The record page works for own records.
- A person with only `gateway_user` gets the 403 view, as on the playground page today. The page head
  needs `GetOrganization`, and that role does not hold it.

**User calls and system calls.** The filter bar has one list, "Calls": *User calls* (default), *System
calls*, *All calls*. The page head always names what the numbers include:

| Choice | Line on Usage and Logs | Spend |
|---|---|---|
| User calls | "User calls. 340 system calls are not included." The number links to the system calls | The sum, with the same line |
| System calls | "Calls of the tool policy judge. No user asked for them." | "No price", with "The operator pays for these calls." |
| All calls | "User calls and system calls." | The sum of the user calls, with "System calls have no price and are not in the sum." |

A member sees no such number, because it counts the calls of all people. The line of the own view stands
in its place.

The number of requests with no price counts only the calls of the choice. So judge calls do not hide a
missing price of an own model.

**Common parts.** Each page uses `ConsolePage`, `PageHeader`, `StatGrid`, `StatCard`, `SectionCard`
and the table components.

- The filter bar is a GET form, so each view has a URL. Presets: last 24 hours, 7 days (default), 30
  days, 90 days, and a custom range with two date fields. All times are UTC and have the label "UTC",
  with `<DateTime>` of the SMA-1107 design. The values for the lists come from `ListUsageFacets`.
- Each page makes the organization head call, one report or list call, and one facets call. Logs and
  a breakdown by user add one `BatchGetUsers`. If it fails, the page shows the id of the user.
- A server-paged list has no sort header (rule of SMA-1107). A breakdown is complete or has the
  "Other" row, and it also gets none.

**Usage** ("Requests and tokens.")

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

- One table: Time, Result, Model (with the mark "system" for a judge call), Caller (service account
  and key prefix, or user; "Tool policy judge" for a judge call), Project (or team), Input tokens
  (with the cache), Output tokens, Cost, Duration. An estimated number has the mark "est.". Cost
  shows "No price", or "–" for `no_tokens`.
- Filters: range, calls, team, project, key, model, result, no price, request id.
- Footer: "Older" and "Newest". There is no page number and no total.
- A row links to `/orgs/[org]/logs/[record]`, with all fields in a `<dl>` inside a `SectionCard`,
  the four prices and the calculation. A judge record links to the call that caused it. A user call
  has a link to its judge calls, through the request id.

**States**

| State | View |
|---|---|
| No records in the range | `EmptyState`: "No requests in this period." |
| `ReadUsage` and `ReadOwnUsage` denied | 403 view. The status stays 403: no `loading.tsx` and no Suspense boundary |
| Bad organization id, unknown record, record outside the scope or of another person | 404 |
| Bad filter or page token | The page with a message at the filter bar, and no data |
| Gateway or database not available | `SectionError` in the cards. The page head and the filters stay |
| Records were lost in the range | One line below the filters, with `role="status"` |

**Charts.** The pages use `StackedBarChart` from `@paigasus/ui/charts`: vertical bars for one or two
stacked series, with a label for each axis. It is a client component with a tooltip and a data table. A
server page can use it. The chart library is TanStack Charts, by the decision of the user on 2026-12-30
(ADR-0037). The colours are the chart tokens of `@paigasus/ui`, and "Failed or refused" uses the
colour of a destructive action. The series also differ by a legend and by their position.

## Tests

**Capture (Rust, no Docker)**

- For each endpoint, stream and non-stream: exactly one record on success, upstream error, timeout,
  disconnect, and each refusal. Usage on and `[limits]` off is one of the cases.
- The bytes to the vendor and to the client are equal with usage on and off, for a model with "Ask for
  usage" off.
- The charges of the token budget are equal before and after the change, on the existing corpus.
- The split for each provider. For OpenAI, the four numbers add up to `total_tokens`.
- Cost: exact values, a price of 0, a missing price with and without tokens of that kind, large
  numbers.
- A canary text in a prompt, a tool argument, a vendor error and a key is not in the record, not in a
  log line and not in an export.
- A backend that never answers does not change the time of a request. A blocked export does not stop
  the store.

**"Ask for usage" (Rust, no Docker)**

- One test for each row of the request table in 3a. Each compares all bytes outside the edit.
- The answer: usage record removed, record with choices and usage kept, record with an empty `choices`
  and no usage kept, each split of the bytes, CRLF, a record above 64 KiB, an end inside a record.
- With interception on, the client gets the same bytes as with the setting off, except `"usage":null`.
- A 400 of the server reaches the caller, there is one upstream request, and the record has
  `usage_asked`.

**Judge rows (Rust, no Docker)**

- One row for a verdict, an answer that is no verdict (with its tokens), a time-out, and a dropped
  call. No row for each case with no request.
- The organization, team, project, key and `parent_id` of the causing call, and a null principal. The
  screen route has the key of the agent host.

**Export (Rust, no Docker, local OTLP receivers)**

- Two organizations with two receivers: each receiver gets only its own records, also after a target
  change during traffic. A batch with a foreign record is refused.
- One dead target, then five dead targets: the records of a healthy organization arrive in time. A
  full buffer drops from the largest one.
- Target removed, disabled and changed. IAM down for longer than 300 s. A blob of another
  organization.
- The address rules: private address, loopback, the usage database, a redirect, a DNS answer that
  changes. The same cases for the test action.
- No metric label holds an organization.

**Store (Docker)**

- Migration with two replicas. A new partition and a retention drop. A batch sent twice counts once.
  Two writers on the same rollup rows. The rollup equals the sum of the records.
- Database down at boot, and database stopped during traffic: the gateway serves, `/readyz` is ready,
  the losses are counted and later appear in `usage_loss`.
- Tenant isolation: for each of the four calls, two organizations, two teams and two projects.
- **A member cannot read another person.** Two members and one service account have records in one
  organization. Member A calls each of the four RPCs with each parameter that could widen the
  answer: the principal of B, the key id, a team, a project, system calls, the record id of B, the
  page token of B and of an administrator. No answer holds a row, a name, a facet or a count of
  another person. The test reads the list of request fields from the proto descriptor, so a new
  field without a case fails.
- An IAM failure at `ReadUsage` gives `UNAVAILABLE`, and not the own view.
- Paging with equal timestamps and with new rows between two pages.
- `EXPLAIN` with some million generated rows. The builder writes the numbers into the pull request.

**Console**

- Unit tests and axe cases for `StackedBarChart` and the pages. The exact list of calls for each page, as
  the control on "no fan-out". 403 and 404 for each new page. The view of a member. The text of each
  choice of "Calls". "No price", "est." and "Other".
- Playwright with a fake gRPC `UsageService`, as the suite of the agents console does for the
  agent host.

**Not testable on a developer machine**

- Real vendor usage numbers and a real Langfuse server. Both need an account. The Langfuse test uses
  a local OTLP receiver. A real server is a manual step before the merge of the adapter.
- Which servers accept `include_usage`. The rule about the answer comes from the OpenAI documentation.
- The load of a real deployment. No request rate is known.
- The whole path in the kind suite, because the chart does not deploy the gateway.
- Some gates need a different bash (`CLAUDE.md`). CI gives the verdict. Playwright on the current
  development Mac needs a temporary browser configuration.

## Delivery

Thirteen sub-issues, one pull request each. Before the first one, Sven accepts the ADR. The first
group has Linear keys. The other sub-issues have no key yet.

| # | Key | Pull request | Needs | Testable alone by |
|---|---|---|---|---|
| 1 | SMA-1121 | **Contracts and IAM rights:** `usage.proto`, capability `gateway.usage`, `ReadUsage` and `ReadOwnUsage` with their roles, the additive attribution fields (team of a project key, names, key prefix) | ADR | IAM tests, `buf breaking` |
| 2 | SMA-1122 | **Capture:** record, split readers, cost, meter, `UsageSink` port, fan-out with worker, its metrics, `[usage] enabled` (off by default; `true` stops the boot, because no store exists) | the attribution fields of 1, for its last step only | A memory backend |
| 3 | SMA-1123 | **`StackedBarChart`** in `@paigasus/ui/charts` | – | Unit and axe tests |
| 4 | SMA-1124 | **"Ask for usage" in IAM:** proto field, column, validation, the field in the routes that the gateway loads | 1 | IAM tests, `buf breaking` |
| 5 | – | **Postgres store:** `[usage.store]` configuration, migrations, writer, rollup, losses, maintainer, the store metric, alerts, the deny list entry, runbook | 2 | Docker tests |
| 6 | – | **Judge rows:** the draft in the judge adapter, usage in the error, attribution, the shed rule | 2 | A memory sink and a fake judge server |
| 7 | – | **"Ask for usage" in the gateway and the model form:** request edit, answer filter, `usage_asked`, checkbox | 2, 4 | A fake vendor server, console tests |
| 8 | – | **Usage and Spend pages:** SDK client, configuration, menu, filter bar with "Calls", the view of a member, the team and project tab, the chart values | 1, 3 | Fake `UsageService` |
| 9 | – | **Export targets in IAM:** `UsageExportService`, table, seal, rights, audit, event, reseal command, the proto of status and test, capability `gateway.usage.export` | 1, 4 | IAM tests |
| 10 | – | **Read API:** `UsageReader`, `UsageService`, gRPC listener with TLS, the two views, the capability | 1, 5 | Docker tests, fake IAM |
| 11 | – | **Logs page** and record page | 8 | Fake `UsageService` |
| 12 | – | **Export settings page** | 8, 9 | Fake IAM and `UsageService` |
| 13 | – | **Langfuse export in the gateway:** target cache, router, address rules, adapter, status, test action, the capability | 5, 9, 10 | Local OTLP receivers |

**Order and parallel groups**

- First: 1, 2 and 3 at the same time, then 4 after 1. Numbers 1 and 4 change the same proto file, the
  same generated files and the same IAM mapping. Number 4 can be built at the same time, but it merges
  second, and it generates the files again after the rebase. The last step of 2 (names and team from
  IAM) also waits for 1.
- Then: 5, 6, 7, 8 and 9.
- Then: 10, 11 and 12.
- Last: 13 **(Sven)**.

Numbers 1 and 9 both change `STARTER_POLICY_REVISION`, and 4 and 9 both add an IAM migration. So 9
waits for both. Numbers 5, 6 and 7 all touch the gateway configuration or the pipeline. They can run
at the same time, but the second and the third to merge must rebase.

A page or an action appears only when the gateway advertises its capability. So 8, 11 and 12 can merge
before 10 and 13. Users have value after 8, 10 and 11. Judge rows (6), "Ask for usage" (4, 7) and the
export (9, 12, 13) are separate additions. Each one can move later without a change of the others.

Roll out IAM first, then the gateway, then the console. An older IAM refuses the new actions as
unknown, so the pages show an error and no data. An older gateway ignores `ask_stream_usage`.

## Open decisions for the owner

Nothing is open. The owner closed the last four points on 2026-12-29 (decisions 8 to 11).

## Left to the builder

- Module, type and field names, SQL details, the exact index set after a measurement.
- A copy of the migration lock module, or one shared crate. IAM and the agent host each have a copy.
  A copy is acceptable here. A shared crate changes two more services.
- How the judge draft gets the attribution of the call: beside the token charger in `DetectBatch`,
  or in the charger port.
- If the target cache shares code with `ModelRouteCache` or copies it.
- How the meter goes through `interception.rs`, with the smallest change to the charge guard.
- The port number of `grpc_addr`.
- The wording of the pages, in Simplified Technical English, and the exact widths of the tables.
- Whether `ListUsageFacets` runs in parallel with the report or inside one transaction with it.
