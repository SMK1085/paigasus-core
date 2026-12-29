# ADR-0036: The gateway keeps a usage record in its own Postgres, behind a pluggable port

- **Status:** Proposed (draft for Notion)
- **Date:** 2026-12-29
- **Decider:** Sven Maschek
- **Linear:** SMA-988
- **Replaces:** the storage direction in SMA-988 and in the SMA-986 design (Parquet files on S3,
  queries with DuckDB). No accepted ADR is replaced.
- **Related:** ADR-0013 (Cedar), ADR-0018 (Connect-ES), ADR-0020 (capability discovery), ADR-0025
  (limits and token budget), ADR-0029 (aws-lc-rs), ADR-0030 (OTLP trace export), ADR-0033 (gRPC TLS)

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
- SMA-988 planned Parquet files on S3 with DuckDB queries. No service exists that runs such queries.
- The owner wants other backends to be possible, for example Langfuse.
- The record is for analysis. It is not an invoice.

## Decision

1. **Postgres is the default store, and the gateway owns it.** The gateway writes one record for each
   model request after authentication: success, vendor error, disconnect and refusal. The tables have
   monthly partitions, a retention, and an hourly sum table for the dashboards.

2. **The backend is a port in the gateway domain.** There are two kinds:
   - a **store** receives records and answers queries. At most one is active. Postgres is the first.
   - an **export** only receives records. Several can be active. Langfuse is the first candidate.

   The console pages need a store. The gateway advertises the capability `gateway.usage` only when a
   store is configured. With exports only, the console hides the pages.

3. **The request path never waits.** Each backend has its own bounded queue and batch writer. A slow
   or failed backend loses only its own records. An overflow or a crash loses records. The gateway
   counts the losses that it can see, and the console shows them. The gateway serves, and is ready,
   when the database is down.

4. **A record holds facts at the time of the call.** Input, output, cache read and cache write tokens
   are separate. The four prices are copied, and the cost is calculated once. Estimated tokens are
   marked. A missing price gives "no price", never $0.

5. **A record holds no content.** No prompt, answer, tool argument, vendor error text, key or e-mail
   address.

6. **The gateway serves the read API.** It is a gRPC service that the console calls with the token of
   the user. A new Cedar action, `ReadUsage`, protects it, for an organization, a team or a project.

## Consequences

**Good**

- Filters, paging and sums use one known database, with the migration, partition and TLS patterns
  that IAM and the agent host have.
- A new backend is one adapter. The capture and the pages do not change.
- Usage works without Redis and without NATS. Its load does not touch the IAM database.
- A later price change does not change old costs.

**Bad**

- The gateway gets its first database. The operator must run it, back it up and size it.
- The gateway gets a second listener (gRPC), with its own TLS setting.
- The record is not complete by guarantee. It must not become the base of an invoice or of a hard
  budget without a durable step before the store.
- Old single records are removed. A long history of single requests needs an export.
- The cost is a list price. It does not know discounts or vendor price tiers.

**To watch**

- No request rate is known, and no query was measured. The first real load can change the indexes or
  the retention.
- Langfuse calculates its own cost when a record has none. If the agent host and the gateway export
  to the same Langfuse project, agent calls count twice.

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
- **Langfuse as the only backend.** The console pages, and the permission checks on them, would
  depend on another product that many deployments do not have.
- **A synchronous write.** It adds the latency and the failures of the database to each request.
