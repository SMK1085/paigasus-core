# ADR-0036: The gateway keeps a usage record in its own Postgres, behind a pluggable port

- **Status:** Proposed (draft for Notion). Points marked **(Sven)** are decided by the owner
- **Date:** 2026-12-29
- **Decider:** Sven Maschek
- **Linear:** the header of the design names the parent issue. The sub-issues of the first group are
  SMA-1121, SMA-1122, SMA-1123 and SMA-1124
- **Replaces:** the storage direction in the old issue text and in the SMA-986 design (Parquet files on
  S3, queries with DuckDB). No accepted ADR is replaced.
- **Changes:** the rule of SMA-677 A5, "the gateway does not change the bytes", gets one exception
- **Related:** SMA-986 (sealed vendor keys), ADR-0013 (Cedar), ADR-0018 (Connect-ES), ADR-0020
  (capability discovery), ADR-0025 (limits and token budget), ADR-0029 (aws-lc-rs), ADR-0030 (OTLP
  trace export), ADR-0033 (gRPC TLS)

## Context

The AI Gateway sends model requests to vendors with the keys of each organization. It stores nothing
for a request. An organization cannot see its usage, its cost or a failed call. The gateway console
needs three pages: Usage, Spend and Logs. The Logs page shows single requests, with filters and
paging.

The facts that shape the decision:

- The gateway has no database. It uses Redis for counters and NATS for tool decisions.
- Metrics cannot answer the question. The repository forbids an organization, a key or a model as a
  metric label.
- IAM stores the model prices and keeps no price history.
- The old issue text planned Parquet files on S3 with DuckDB queries. No service exists that runs such queries.
- The owner wants other backends to be possible. Langfuse is the first, with one target for each
  organization.
- The record is for analysis. It is not an invoice.

## Decision

1. **Postgres is the store, and the gateway owns it (Sven).** The gateway writes one record for each
   model request after authentication: success, vendor error, disconnect and refusal. The tables have
   monthly partitions. Defaults: 3 months of records and 25 months of hourly sums **(Sven)**.

2. **The backend is a port in the gateway domain (Sven).** The one **store** receives all records and
   answers queries. An **organization export** only receives the records of its organization.

3. **Each organization has its own Langfuse target (Sven).** An organization administrator sets it.
   IAM stores the key sealed to the gateway, as a vendor key. The endpoint gets the address rules of
   a model base URL. One worker pool serves all targets, with a limit for each organization. The adapter is
   the last step of the delivery **(Sven)**. There is no export of the whole platform
   **(Sven)**. The export sends the PRN of the person who made the call, and no name and no e-mail
   address **(Sven)**.

4. **The request path never waits (Sven).** The store and the exports have separate bounded queues. An
   overflow or a crash loses records. The gateway counts the losses that it can see, and the console
   shows them. The gateway serves, and is ready, when the database is down.

5. **A record holds facts at the time of the call.** Input, output, cache read and cache write
   tokens are separate. The four prices are copied, and the cost is calculated once. When a used
   token kind has no price, the whole call has "no price" and is in no sum **(Sven)**.

6. **Tokens of a chat stream are estimated by default. A setting of one model asks for usage
   (Sven).** Then the gateway adds `stream_options.include_usage` to the request, and removes the
   extra record from the answer. It changes nothing when the client set the option. The setting is
   off by default. A server that refuses the option gives a visible error, with no automatic retry.

7. **Calls of the tool policy judge are records of the kind "system" (Sven).** They belong to the
   organization whose tool call caused them, and they have no principal. They have no price now **(Sven)**. The pages show
   user calls by default and say what they include. MCP and external agent calls get no record.

8. **A record holds no content.** No prompt, answer, tool argument, vendor error text, key or e-mail
   address.

9. **The gateway serves the read API over gRPC.** Administrators read their scope with `ReadUsage`.
   Each member reads the records of their own calls with `ReadOwnUsage` **(Sven)**. The gateway
   forces the principal filter. No request field selects it. Calls of an API key are not own calls,
   because a service account belongs to a node and not to a person. A member also gets the Spend page, for
   the cost of their own calls **(Sven)**.

## Consequences

**Good**

- Filters, paging and sums use one known database, with the migration, partition and TLS patterns
  that IAM and the agent host have.
- A new backend is one adapter. The capture and the pages do not change.
- An organization keeps control of its records: its own Langfuse project, its own key.
- Usage works without Redis and without NATS. Its load does not touch the IAM database.
- A later price change does not change old costs.

**Bad**

- The gateway gets its first database. The operator must run it, back it up and size it.
- The gateway gets a second listener (gRPC), with its own TLS setting.
- IAM stores one more kind of secret. The rotation of the gateway key must include it.
- The gateway gets one more client for addresses that a tenant types.
- With "Ask for usage" on, the gateway changes the request and the answer of a chat stream.
- The record is not complete by guarantee. It must not become the base of an invoice or of a hard
  budget without a durable step before the store.
- Old single records are removed. A long history of single requests needs an export.
- The cost is a list price. It does not know discounts or vendor price tiers.

**To watch**

- No request rate is known, and no query was measured. The first real load can change the indexes or
  the retention.
- Langfuse calculates its own cost when a generation has none. If the agent host and the gateway
  export to the same Langfuse project, agent calls count twice.
- Nobody tested the Langfuse headers and attributes against a server, or the option against the
  servers that customers use.

## Alternatives rejected

- **Parquet on S3 with DuckDB** (the former plan). Storage is cheap. But no query service exists,
  paging and filters over single rows are hard, small files need a compaction job, and DuckDB is a
  new C++ dependency. An export can write Parquet later.
- **Events on NATS with a consumer.** Losses are fewer. But it needs Redis, NATS, a new consumer and
  still a database. If the record must become complete, this is the first option to read again.
- **Records in IAM.** The console can already read IAM. But usage load would share a database and a
  single replica with authorization. ADR-0025 keeps spend logic in the gateway.
- **Prometheus or Tempo.** No tenant data in metrics by rule, no single requests, and traces are
  sampled.
- **One Langfuse target of the operator for all organizations.** It is simpler. But it puts the
  records of all organizations into one project.
- **Langfuse as the only backend.** The console pages, and the permission checks on them, would
  depend on another product that many deployments do not have.
- **A synchronous write.** It adds the latency and the failures of the database to each request.
