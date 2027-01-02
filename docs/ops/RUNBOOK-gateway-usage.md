# Gateway usage store runbook

The gateway can write one usage record for each model request into a Postgres database (SMA-1148).
This runbook describes how to turn it on, what to expect, and how to erase data. The metrics and the
alerts are in [`RUNBOOK-observability.md`](./RUNBOOK-observability.md).

## Turn usage on

```toml
[usage]
enabled = true

[usage.store]
kind = "postgres"
# record_retention_months  = 3
# rollup_retention_months  = 25
# migration_lock_wait_secs = 120
```

| Key | Environment variable | Meaning |
|---|---|---|
| `usage.enabled` | `GATEWAY_USAGE__ENABLED` | `false` by default. `true` needs `[usage.store]`. |
| `usage.store.kind` | `GATEWAY_USAGE__STORE__KIND` | `postgres` is the only value. |
| `usage.store.database_url` | `GATEWAY_USAGE__STORE__DATABASE_URL` | The URL holds credentials. Set it in the environment, not in the file. |
| `usage.store.record_retention_months` | `GATEWAY_USAGE__STORE__RECORD_RETENTION_MONTHS` | Default 3. `0` keeps each record. At most 1200. |
| `usage.store.rollup_retention_months` | `GATEWAY_USAGE__STORE__ROLLUP_RETENTION_MONTHS` | Default 25. The hourly sums and the losses. `0` keeps them. It must not be shorter than the record retention. |
| `usage.store.migration_lock_wait_secs` | `GATEWAY_USAGE__STORE__MIGRATION_LOCK_WAIT_SECS` | Default 120. From 1 to 3600. |

The boot stops for each of these:

- `usage.enabled = true` with no `[usage.store]`.
- A missing URL, a URL that is not a Postgres URL, or an unknown URL parameter.
- A URL with a `#`, or with an `@` after the host part. In a user or a password, write `/` as `%2F`,
  `#` as `%23`, `@` as `%40`, `:` as `%3A` and `?` as `%3F`. In a database name, write `@` as `%40`.
- A value of the wrong type in `[usage]` or `[usage.store]`. The error names the key, not the value.
- A value outside its range, or a rollup retention shorter than the record retention.
- A `kind` that is not `postgres`.

The gateway checks `[usage.store]` also when `enabled = false`. A database that is down does not
stop the boot.

## The database

- Postgres 15 or newer.
- A database that belongs to the gateway only.
- A role that owns the tables. The gateway makes and drops tables.
- A direct connection, or a pooler in session mode. The gateway uses session settings and advisory
  locks, so a pooler in transaction mode does not work.
- Plan for at most 6 connections for each replica: 2 for the writes and the maintenance, and 4 for
  the reads.

A database that an earlier build of this change made (before the release) does not have all tables
and indexes. The gateway does not report a missing index. Drop the usage tables and
`gateway_usage_migrations` in such a database. This erases its usage data.

### TLS

Use `sslmode=verify-full` and `sslrootcert=<path>` in the URL. If the server is not on loopback and
`sslmode` is not `verify-full`, the gateway writes a warning at boot.

### The store address is a refused address

The gateway refuses the address of the store as a target of models, MCP servers and external agents.
If the store is on loopback, the gateway also refuses the loopback targets of organizations.

The gateway resolves the store name in the background. The name stops no start and no call. Until it
resolved one time after a start, the gateway does not know the address. In that time, an external
agent URL is refused when it has the port of the store, or the host name of the store (the case and
a dot at the end do not count). This applies only with `[agents] enabled = true`. After the name
resolved, the address rule applies: the address is refused on each port, and the port of the store
is free for other servers.

Until the name resolved, the gateway does not refuse these targets:

- another port of the database server,
- an IP address of that server, or another DNS name of it, with another port.

Models and MCP servers do not wait and have no port or name rule. The gateway refuses the address for
them after the name resolved.

The gateway writes `a name in the list of refused addresses does not resolve` with the key
`usage.store.database_url`. Repair the name.

## Size

Plan about 33 GB of records each month at 10 requests each second. The default record retention
keeps 3 full months and the current month. So plan about 100 GB for the 3 full months, and up to
about 135 GB at the end of a month.

A test on 2026-12-31 wrote 3 000 000 records over 3 months into Postgres 16 (20 organizations,
200 projects, 2 000 principals, 50 models):

| Table | Bytes for each record | Of this, indexes |
|---|---|---|
| `usage_record` | 1291 | 860 |
| `usage_hourly`, worst case | 537 | 234 |

The worst case is one hourly row for each record. Traffic that repeats one principal and one model
in an hour makes fewer rows. The hourly rows stay for 25 months by default.

To use less disk, make the retention shorter. Set `usage.store.record_retention_months`
(`GATEWAY_USAGE__STORE__RECORD_RETENTION_MONTHS`) to a smaller number, at least 1, and restart the
gateway. The hourly sums have their own key, `usage.store.rollup_retention_months`. It must not be
shorter than the record retention. The gateway then drops the old months when it starts, and you
cannot get them back. See "Retention".

### Read times

The reader of the usage data uses its own pool of at most 4 connections for each replica
(SMA-1156). The server stops a statement after 5 seconds. `UsageService` calls the reader, see
"Read usage" (SMA-1158).

The gateway console calls the reader through `UsageService`:

| Console page | Calls for one render |
|---|---|
| Usage, Spend, and the Usage tab of a team or a project | `GetUsageReport` and `ListUsageFacets` |
| Logs | `ListUsageRecords` and `ListUsageFacets` |
| One request | `GetUsageRecord` |

A test on 2026-12-31 measured the reads on PostgreSQL 16.15 (arm64) in Docker (8 CPUs, 8 GB, 1 GB
of shared memory, default server settings) on an Apple M5 Max. The data was 3 000 000 records over 3
months and 20 organizations, and 11 900 000 hourly rows over 12 months (about one for each record).
One organization had 150 000 records in the 3 months and 600 000 hourly rows in the year. Each time
is the median of 5 reads with a warm cache.

| Read | Organization | Team or project | Own calls |
|---|---|---|---|
| Report of 30 days, 5 breakdowns | 102 ms | 20 ms | 10 ms |
| Report of 366 days, 5 breakdowns | 1486 ms | 779 to 793 ms | 110 ms |
| First page of the record list | 6 ms | 3 to 4 ms | 3 ms |

The filter lists of an organization took 27 ms for 30 days and 509 ms for 366 days. One record took
1 ms. A record list with a model filter that matches nothing took 69 ms for 1 month and 134 ms for
3 months (360 ms at the first read).

The time of a report grows with the number of hourly rows of the organization in the range. From
these numbers, a report of about 2 000 000 hourly rows takes 5 seconds, and the read then fails as
too slow. This is an estimate, not a measurement. A record list with a filter on
the model, the outcome, "no price" or "estimated" has no index of its own. It reads along the index
of the scope, and it can also pass 5 seconds when very many records match nothing. A shorter range
helps in both cases.

A test on 2027-01-02 measured the first page of the "System calls" list on PostgreSQL 16.15 (arm64)
in Docker (1 GB of shared memory, default server settings) on the same machine. The data was
3 000 000 records over 3 months. Each time is the median of 5 reads with a warm cache. The first
read is in brackets.

| Organization | Judge records | 30 days | 90 days |
|---|---|---|---|
| 150 000 records | 1 500 | 4 ms (25 ms) | 4 ms (5 ms) |
| 150 000 records | none | 49 ms (39 ms) | 142 ms (157 ms) |
| 1 500 000 records | 15 000 | 3 ms (23 ms) | 3 ms (4 ms) |
| 1 500 000 records | none | 77 ms (205 ms) | 228 ms (600 ms) |

The database reads records of the organization and drops those of the other kind. So the time grows
when the organization has many records and few judge records. No case came near the limit of
5 seconds, so there is no index for the kind.

Time limits of one read:

- A read waits at most 2 seconds for a connection. It then fails as not available.
- All statements of one read together have 5 seconds. The server stops a statement at the end of
  that time, and the read fails as too slow.
- A read that gets no answer at all ends 1 second later and fails as not available. The gateway
  closes its connection. The log line is `a read of the usage store got no answer in time`.
- Two checks have a limit of 1 second, and the read goes on when they pass it. A team or a project
  view then shows no "records are missing" note. A report with a model filter that no hourly sum
  matches then answers 0. Without the limit it says that it cannot filter by that name. This
  happens in an organization with very many rows.

Sessions of the reader on the server:

- The server ends a session that stays 10 seconds in a transaction, and a session that is idle for
  120 seconds.
- The server probes a silent TCP path after 30 seconds, then each 10 seconds, and ends the session
  after 3 lost probes. It also ends a connection whose data is not acknowledged in 15 seconds.
- A session whose network path drops during a statement ends at the statement limit, and then as a
  session that stays in a transaction.

## Judge calls

The tool policy judge is a model that the gateway asks about some tool calls
([`RUNBOOK-tool-policies.md`](./RUNBOOK-tool-policies.md) section 12). With usage on, the gateway
writes one record for each judge request that left the gateway. The console and `UsageService` call
these records "system calls". There is no key to turn them off, and they have the same retention as
the other records.

**Growth.** One judge call each second adds about 3.3 GB of records each month (1291 bytes for each
record, see "Size"). The hourly sums add to this. The numbers in "Size" count records of both kinds
together. The accepted store size did not count judge records. The judge runs only for an
organization that turns it on.

**No request, no record.** There is no record for a verdict from the judge cache, for a call with no
message text, for arguments that are too large, when no request slot is free, when no time is left,
for a connect failure, or for a call that ended before the request left.

**The fields of a judge record:**

- The organization, team, project, API key, request ID and correlation ID are those of the request
  that caused the call. "Parent call" names the record of that request. In the console, the record of
  that request has the link "Show the judge calls of this request".
- There is no person. So a member who reads only their own calls sees no system call. See "Erase
  one principal" for what this means for an erase.
- The model is `judge.model`, with no control character. A name above 128 bytes is recorded cut to
  128 bytes, between two characters. This is the limit of the model filter. The judge itself gets
  the full name. The provider is `openai_compatible`.
- There is no price and no cost. The price status is "no price", or "no tokens".
- The result is `succeeded` for a verdict, and also for a block verdict. It is `gateway_error` for
  an answer that is no verdict or a refusal. It is `upstream_error` for a time limit, a transport
  failure or an HTTP status that is not 200. It is `cancelled` when the gateway stopped the call.
- The record has no error code and no HTTP status. The metric
  `gateway_tool_policy_judge_calls_total` has the reason.
- The duration starts when the request leaves the gateway. The connect time is not in it. The
  duration of a model call starts when the request arrives, so do not compare the two.
- The tokens are those of the answer. When the vendor gave no numbers, they are an estimate, and the
  record says so. An estimate is the prompt bytes / 4. It adds `max_output_tokens` only when an
  answer arrived. A status that is not 200 gives no tokens.

**A record can show tokens that nobody paid for in the token budget.** A failed judge call charges
nothing, but its record has its tokens or their estimate.

**Calls of the agent host.** A screen of the agent host has no model call. So the record has no
"Parent call", no team and no project. It has the API key of the agent host.

**"Request not found".** The link "Parent call" can give this page. The record of the request is
written when the request ends, so it comes after the judge record. It can also be lost, or the
retention can remove it before the judge record, at the end of a month.

**Lost judge records.** A queue that is at least half full drops a judge record (`system_shed`).
This loss does not make a note on a page that shows no system calls, and not in the own view.
`usage_loss` has no kind. So a judge record that is lost for another reason, for example
`queue_full` or `shutdown`, counts as a missing request on each page.

**The first call after an idle time.** The judge client keeps an idle connection for 90 seconds. A
judge server with a shorter idle limit can close it first, and then the next call can fail. Such a
call has a record with the estimated prompt tokens. To prevent this, set the idle limit of the
server above 90 seconds.

## Read usage

The gateway serves the usage reads with `UsageService`, on a gRPC port of its own. Set
`grpc_addr = "0.0.0.0:8089"` (`GATEWAY_GRPC_ADDR`). Without it, the gateway starts with a warning.
It writes the usage records, but it serves no reads, and the console shows no usage pages. You can
set it later. The records of the time before are then visible.

The port carries access tokens. Set `[grpc_tls]` with `cert_path` and `key_path`, or put a TLS proxy
in front of it. The two paths must be absolute. The gateway reads the files again every 60 s. Permit
only the gateway console to reach this port.

**A bad `[grpc_tls]` file stops the start of the whole gateway.** With usage on and `grpc_addr` set,
the gateway reads the two files at the start. It exits when it cannot read or parse a file, or when
the key does not match the certificate. Then it serves no chat, not only no reads. Its error output
has `cannot use the certificate of grpc_tls` and the configuration key of the file. A certificate that is not
valid now does not stop the start. The gateway logs an error, and clients refuse the certificate.

A running gateway does not stop for a bad file. It keeps the old certificate, and the alert
`GatewayGrpcCertificateReloadFailing` fires. Do not restart it to repair the files.

The Helm chart does not deploy the gateway, so your own deployment controls a rollout. A new pod with
a bad pair exits and does not become ready. The old pods stay only if the rollout strategy does not
remove them before a new pod is ready. For a Kubernetes Deployment, `maxUnavailable: 0` does this.
The strategy `Recreate` does not. An old pod that restarts reads the same bad files and does not
start.

In an emergency, remove `grpc_addr` and `[grpc_tls]`, and then start the gateway. Also remove
`GATEWAY_GRPC_ADDR`, `GATEWAY_GRPC_TLS__CERT_PATH` and `GATEWAY_GRPC_TLS__KEY_PATH`. Remove both
settings: `[grpc_tls]` without `grpc_addr` also stops the start. The gateway then serves chat and
writes the usage records, but it serves no reads. Set the two settings again after you repair the
files.

Set `PAIGASUS_GATEWAY_GRPC_URL` in the gateway console. With a private CA, also set
`PAIGASUS_GATEWAY_GRPC_CA_PATH`. This CA replaces the default roots for this connection.

The reads use at most four connections for each replica. The writes and the maintenance use at most
two. A statement stops after 5 s.

**Bounds of one replica.** A read above a bound of the calls gets `rate-limited`, and the caller can
try again. The result is `limited` in `gateway_usage_reads_total`.

| What | Bound |
|---|---|
| Connections | 256, and 64 for one peer address |
| Calls that authenticate | 64, and 16 for one peer address |
| Calls of one person or API key | 4 |
| Calls after the authentication | 32 |
| Reads at the database | 3, and 2 for one person or API key. A read waits at most 2 s |
| Calls of one connection | 32 |

A read keeps its place at the database until it ends, also when its caller went away. A token above
32 KiB is refused.

**Connections.** The gateway limits the time of each connection. A new connection that sends no call
for 10 s is closed. A connection that has no call for 5 minutes is also closed. These two closes send
no `GOAWAY`. A client can lose a call that it sends at the same moment.

At 10 minutes the gateway sends a `GOAWAY`. A client opens no new call on that connection after the
`GOAWAY`. The calls in flight go on, and the console sends its next call on a new connection. A
connection that is still open 15.5 s after that time is closed. A call ends after at most 14 s, so
this close does not cut a call that started before the `GOAWAY`. These closes are usual traffic.

Some clients report `cancelled` one time for a call that they make while the old connection ends. A
retry works. The Rust client of `tonic` did this in a test. The client of the console did not.

The gateway also sends a ping each 30 s, and it closes a connection that does not answer in 20 s.

**Accept errors.** An error such as "no free file descriptor" pauses the accept for 100 ms. With no
TLS, the log has the warning `cannot accept a usage connection`, at most one each 60 s. Look at the
open files of the process and at its limit.

**Time.** The IAM steps of one read have 4 s together: the authentication, the rights questions and
the node read. Then the result is `iam_unavailable`. A read waits at most 2 s for a place at the
database. The read at the database ends after at most 8 s: 2 s for a connection, 5 s for its
statements and 1 s of margin. So one call can take 14 s. The server ends a call after 14.5 s. A client of the usage reads must wait 15 s, as the console does.

**What the bounds do not stop.** The peer address is the address of the connection. Behind a proxy,
or for a client that shares the address of the console, the bound of a peer does not separate them.
Clients from four addresses can use all connections or all authentications. The TLS handshake has a
bound of its own, of 512, before the peer bound. Many `limited` results with few reads in the
console can show this. Permit only the gateway console to reach the port.

**Who sees what.** `ReadUsage` on a scope gives all records of that scope. `ReadOwnUsage` on an
organization gives a person the records of their own calls only. An API key reads only inside the
scope of the key. For a team or a project, the gateway also reads the node from IAM with the
credential of the caller. So `ReadUsage` on a team or a project also needs the right to read that
node. When IAM does not give the node, read the usage at the organization scope with a team or a
project filter. The log of the gateway has this line for a refused node read:
`IAM allows ReadUsage, but does not give the team or the project to this caller`.

**Denied questions in the IAM audit.** IAM writes an audit record for each question that it denies.
On an organization scope, the gateway asks `ReadOwnUsage` first for a person whose role grants all
give no `ReadUsage`: `org_member`, `team_member`, `project_member`, `gateway_user`,
`tool_policy_reader`, `agent_event_writer`, `agent_admin`, `agent_host`, `mcp_user`,
`model_credential_resealer`, `external_agent_registrar`, `agent_gateway`, `agent_user`,
`agent_credential_resealer` and `usage_export_resealer`. Each other caller gets the question
`ReadUsage` first. On a team or a project scope, each caller gets the question `ReadUsage` first,
because no own view exists there.

A Usage page or a Spend page of the console sends two usage reads: the report and the filter lists.
Each read asks its own questions. So one page load makes these records:

| Person and page | Denied records of one page load |
|---|---|
| A person with `ReadUsage` on the scope | 0 |
| An organization page, a person with `ReadOwnUsage` there whose grants are all in the list above | 0 |
| An organization page, a person with `ReadOwnUsage` there, no `ReadUsage` there and a `team_admin` or `project_admin` grant, or an `org_admin` grant of another organization | 2 |
| An organization page, a person with `ReadOwnUsage` there, no `ReadUsage` there and a role that the gateway does not know, or no role grant | 2 |
| An organization page, a person with no `ReadUsage` and no `ReadOwnUsage` there | 4, and the page shows 403 |
| A team page or a project page, a person with no `ReadUsage` there | 2, and the page shows 403 |
| An organization page with a team or a project filter in the URL, a member with no `ReadUsage` there | 1, and the page shows 403 |

The console does not show the tab "Usage" of a team or a project to a person with no administrator
role there (SMA-1159). It shows the tab when it cannot list all the role grants of the person. So the
team case and the project case of a member usually need a direct URL. SMA-1160 is the issue that
removes the other records.

**A person sees only their own calls, but must see all calls.** Look for a static policy that gives
this person `ReadUsage` with no role grant (`PutPolicy`). The gateway cannot see such a policy. The
person gets the own view when all their role grants are in the list above, they have at least one
grant, and they have `ReadOwnUsage`. To correct it, give the person a role with `ReadUsage` on the
organization, for example `org_admin`.

**The menu has the entry, but the page shows an error.** The capability follows the configuration,
and not the database. Look at `gateway_usage_reads_total` by `result`. The table in
[`RUNBOOK-observability.md`](./RUNBOOK-observability.md), section "GatewayUsageReadsFailing", gives
the cause of each result.

**The menu has no entry.** Usage is off, `grpc_addr` is not set (look for the warning at the start of
the gateway), `PAIGASUS_GATEWAY_GRPC_URL` is not set, or the console did not read the service info
again.

**A person sees only their own calls.** They have no `ReadUsage` on that scope. The roles
`platform_admin`, `org_admin`, `team_admin` and `project_admin` have it.

A month that the retention removed shows zero, and not an error.

## The Logs pages

The gateway console shows single requests: `/gateway/orgs/<org>/logs`, and `…/logs` of a team or a
project. `ts/apps/gateway-console/README.md` says what each page shows.

Who sees what:

- A caller with `ReadUsage` on the scope sees each request of the scope.
  For a team or a project, the caller also needs the right to read the node in IAM (see "Read
  usage"). The console reads a team or project filter of an organization page at the scope of the
  node. So it does not use the organization scope with a filter for a caller who cannot read the node.
- A caller with only `ReadOwnUsage` on the organization sees their own requests on the organization
  pages. Calls of API keys are not included.
- A caller with no right gets the 403 view. A member who opens the logs of a team or a project gets
  it too.
- IAM cannot delete a team or a project. It can only archive one. The usage rows, the links and the
  lists of an archived team or project work as before.
- A team or project ID in the URL that IAM does not know gets the 403 view. IAM does not say if the
  ID exists.
- A request that does not exist, that is not in the view of the caller, or that the retention
  removed gets the same 404 view, "Request not found".
- A team or project list holds calls of API keys only, because a call of a signed-in person has no
  team and no project.

Limits of the list:

- A page holds at most 50 requests. "Older" goes one page back in time. "Newest" goes to the first
  page. A list of one page is not the full range.
- An "Older" link holds the end of the range and a token of the gateway. A changed link, or a token
  with another range, scope or filter, shows "This page link is not valid any more."
- A range is at most 366 days. The record retention limits how old a request can be (see
  "Retention"). The page shows no retention date. It shows one general line when the range starts
  more than 31 days ago.
- The Usage and Spend totals come from the hourly sums, which the gateway keeps for longer. So a
  report can count requests that the list does not have.
- The list says when requests of the range are missing because the store was not available. The
  page of one request has no such note.
- "System calls" lists the calls of the tool policy judge (see "Judge calls"). No index holds the
  kind of a record, so this list reads along the index of the scope.
- The filters "Model", "Result", "No price" and "Estimated" have no index of their own. Each one
  reads along the index of the scope, so its time grows with the records of the range.

The links of the Usage and Spend tables open this list with the same range, calls and filters. The
table "By model" has no link when it has the row "Other", that is, when the report has more than 10
models. The list filters by the model name, and "Other" can hold a second model with the name of a
row. The list can differ from a linked row in these cases:

- The retention removed single requests of the range (see above).
- Requests arrived after the report page was made.
- A model row: the list filters by the model name. The hourly sums hold no name for a refused call
  that reached no model, so the row does not count it. The list shows it.

When a person sees `The usage query took too long`:

1. Ask for a shorter time range. The Logs page also accepts a team, a project or an API key filter,
   which uses an index.
2. Look at `gateway_usage_reads_total{result="too_slow"}` for the method.
3. The page of one request has no range. There the person tries again.

## Set an export target

An organization can have one export target (SMA-1178). It is a Langfuse server that receives the
usage records of the organization. IAM stores the target, with its secret sealed to the key of the
gateway.

**Nothing is sent yet.** The gateway does not send records to a target in this release. A later
release adds the export. Until then, the two gateway calls `GetUsageExportStatus` and
`TestUsageExport` answer `capability-disabled`.

**IAM needs the recipient public key** (`RUNBOOK-model-credentials.md`, section 3.1). Without it,
each call of the target answers `capability-disabled` with `capability = iam.models`, also Delete.

### Who has the right

| Call of `UsageExportService` | Right | Roles |
|---|---|---|
| `GetUsageExportTarget`, `PutUsageExportTarget`, `DeleteUsageExportTarget` | `ManageUsageExport` at the organization | `org_admin`, `platform_admin` |
| `GetUsageExportRoute` | `ReadUsageExportRoutes` at Root | `tool_policy_reader` (the gateway), `platform_admin` |
| `ListUsageExportResealCandidates`, `ResealUsageExportTarget` | `ResealUsageExportTargets` at Root | `usage_export_resealer`, `platform_admin` |

IAM refuses each of these for a request of an agent. The three calls of the target are refused for an
archived organization, also for `platform_admin`.

### The address rules

- `https` or `http`, with a host. No user name or password, no query and no fragment. At most 2048
  bytes. IAM stores the normal form: a lower-case host, and `/` for an empty path.
- The path must not end in `/api/public/otel` or `/v1/traces`. The gateway adds that path.
- IAM does not resolve the host. The gateway will apply its address rules when it sends. It refuses
  `http` for a target that is not a private target of the gateway.
- The public key has 1 to 200 bytes of visible ASCII with no space. The secret key has 1 to 8192.
- The lowest supported own Langfuse server is **v3.24.0**.
- **Use a project API key.** A key for several projects is not supported.

### The calls

The request with the secret comes from stdin. Never put a secret key into an argument. The file
`admin-header` holds the line `Authorization: Bearer <token>` with mode 0600. `<IAM gRPC URL>` is, for
example, `http://127.0.0.1:50051` for a port forward.

```bash
ORG_PRN="prn:pgs:iam:::organization/<organization id>"
IAM_GRPC="<IAM gRPC URL>"

# Read the target.
buf curl --schema contracts --protocol grpc --http2-prior-knowledge -H @admin-header \
  -d "{\"orgPrn\": \"$ORG_PRN\"}" \
  "$IAM_GRPC/paigasus.iam.v1.UsageExportService/GetUsageExportTarget"

# Set the target. Paste the secret key at the prompt. jq makes the request, and buf reads it from stdin.
stty -icanon && printf 'Secret key: ' && IFS= read -rs LF_SECRET && stty icanon && echo
printf '%s' "$LF_SECRET" | jq -Rsc --arg org "$ORG_PRN" '{
    orgPrn: $org,
    settings: {endpoint: "https://<langfuse host>", langfuse: {publicKey: "<public key>"}},
    state: "USAGE_EXPORT_STATE_ACTIVE",
    secret: {value: .}
  }' |
  buf curl --schema contracts --protocol grpc --http2-prior-knowledge -H @admin-header -d @- \
    "$IAM_GRPC/paigasus.iam.v1.UsageExportService/PutUsageExportTarget"
unset LF_SECRET

# Remove the target and its secret.
buf curl --schema contracts --protocol grpc --http2-prior-knowledge -H @admin-header \
  -d "{\"orgPrn\": \"$ORG_PRN\"}" \
  "$IAM_GRPC/paigasus.iam.v1.UsageExportService/DeleteUsageExportTarget"
```

- Run these commands in the repository root, because `--schema contracts` reads the proto files.
- For an `https` address, remove `--http2-prior-knowledge`.
- A Put with no `secret` keeps the stored secret. Then only the state can change. Another endpoint,
  public key or kind needs the secret again.
- The answers never hold the secret. They show the last four characters of a secret of at least 8.

### What leaves the platform

Nothing leaves the platform until the gateway supports the export. The planned export sends the ids of
teams, projects, keys and people, the model names, tokens, cost and times. It sends no prompt,
no answer, no name and no e-mail address. Check the release notes of that gateway version for the exact
fields.

### Good to know

- A restore of an archived organization starts the export again. The target stays through an archive.
- To make a key useless, **revoke it in Langfuse.** Delete only removes it from Paigasus.
- Known limit: a Put from an old form can turn a disabled target on again.
- Known limit: with no recipient public key file in IAM, Delete does not work.
- A rotation of the gateway key reseals the stored secrets (`RUNBOOK-model-credentials.md`,
  section 5).

## When the database is down

Requests are not affected, except as in "The store address is a refused address" above. The gateway
tries again in the background, and no restart is necessary.
The records wait in a queue of 10 000 records. A full queue loses records.
`gateway_usage_dropped_total` counts them, and the gateway writes the number for each organization
and hour into `usage_loss` after the database is back. It tries that after each good batch and each
30 seconds.

`usage_loss` cannot be complete in these cases:

- More than 1 000 organizations or 10 000 rows of losses wait at the same time. The metric still
  counts each loss.
- The records in the queue when the process stops hard.
- The losses that the gateway did not write into `usage_loss` before it stopped. The metric has
  them until the last scrape.
- The database rejects a batch of numbers, for example because an operator added a constraint to
  `usage_loss`. The gateway drops that batch, and it does not try it again. The log says
  `the usage store rejected a batch of loss numbers`, and `gateway_usage_dropped_total` counts the
  records of the batch with `reason="loss_rejected"`. One bad row drops the full batch.

## The connections to the database

The gateway keeps one connection for its writes. It does not use that connection again after 60 s
with no write, because a NAT gateway or a load balancer can forget an idle connection. If a kept
connection is lost, the gateway opens a new one and tries the write one time more, before the
`COMMIT` only. The log says `the kept connection to the usage store was lost`. This is not a fault
of the store. A proxy or a server limit that ends idle connections in less than 60 s is also
permitted.

## Lost sessions

A network path can drop with no reset. The server then does not know that the gateway is gone, and
it keeps the session with its locks. With the Linux defaults, this can continue for more than 2
hours. So the gateway sets these limits on its sessions. The server applies them.

| Session | Limit between two statements of a transaction | What a lost session holds until then |
|---|---|---|
| Writes | 10 s | Row locks of one batch. The next try of that batch waits for them. |
| Maintenance, one change | 10 s | The partition lock and exclusive table locks. Writes and ticks wait. |
| Migration | 30 s | The migration lock and the locks of the tables that the migration changes. |
| Reads | 10 s | A snapshot and read locks. No partition can be dropped. |

Each limit counts only idle time. It does not end a long statement, for example a month move.

The writes, the maintenance, the migration, the ping and the reads also set the TCP checks:
`tcp_keepalives_idle = 30`, `tcp_keepalives_interval = 10`, `tcp_keepalives_count = 3` and
`tcp_user_timeout = 15s`. The first three find a dead peer on a silent connection, in about 60
seconds or less. `tcp_user_timeout` limits the time for which sent data stays with no
acknowledgement. It does not count the time of a statement. A server on a Unix socket ignores these
four settings. Between the gateway and a proxy, these settings apply to the path from the server to
the proxy only. Then only the idle limits protect against a lost path behind the proxy.

When the server ends a write session, the gateway tries the batch again. When it ends a maintenance
session, the next tick makes the change. When it ends the migration session, the migration rolls
back completely, and the gateway starts it again.

## Retention

The gateway keeps the current month and the N full months before it. `0` keeps all. If you make the
value shorter, the gateway deletes the data at the first maintenance tick, which runs when the
gateway starts. You cannot get the data back.

The months and the retention use the clock of the database, so all replicas use one clock. A tick
deletes nothing when the clock of its replica differs from the database clock by more than 1 hour.
This holds for the months, the rows of the default partitions, the losses and the loss batch ids. The
month partitions are still made. This check cannot see two clocks that are wrong by the same amount,
for example a gateway and a database on one host. So monitor the time synchronization of these hosts.

## Faults

| What you see | Cause | What to do |
|---|---|---|
| `the usage store is not ready` with `needs Postgres 15 or newer` | The server is too old. | Use Postgres 15 or newer. |
| `the usage store is not ready` with `the lock is held by another replica` | Another replica runs the migration, or a session holds the advisory lock 5581148. | Wait. If it does not end, find the session in `pg_locks` and stop it. |
| `the usage store is not ready` with `the migration failed` | The role cannot make tables, or the tables were changed by hand. | Read the SQLSTATE of the line. Repair the rights or the tables. |
| `a change of the usage partitions failed` | A lock or a right stops the maintenance. | Read the SQLSTATE of the line. The next tick tries again. |
| `the clock of the gateway and the clock of the usage database differ`, and `gateway_usage_retention_blocked_total` increases | One of the two clocks is wrong. The retention does not run on this replica. | Repair the time synchronization of the gateway host and of the database host. The next tick deletes again. The alert `GatewayUsageRetentionBlocked` fires after 3 hours. |
| Records are gone soon after the write, or stay in `usage_record_default` | The clock of one gateway replica is wrong. It stamps the time of each record. A time in a future month goes into the default partition and stays until that month. A time before the record retention goes into the default partition, and the next tick of a healthy replica deletes it. | Repair the clock of that replica. The hourly sums of a deleted record stay, if their hour is inside the rollup retention. |
| `a table of the usage store does not exist` | The database lost its tables: a drop and a new create, or a failover to an empty server. | No action is necessary. The gateway runs the migration again, and the records in the queue wait. The data of the old tables does not come back. |
| `the usage store is not ready` with `a table of the store is missing` | Some tables are gone, and `gateway_usage_migrations` says that the migration ran. The gateway does not change them. | Restore the table from a backup. Or drop all usage tables and `gateway_usage_migrations`; this erases the usage data. The gateway then makes them again. |
| Rows in `usage_record_default` or `usage_hourly_default` | The month partition did not exist at the time of the write. The gateway writes from the start, also before its first tick made the months. | No action is necessary for the current and the next month: the next tick moves the rows. The writes of that month wait during the move. A failed tick goes again after 60 seconds. Rows of other months stay until the retention removes them. |
| `a change of the usage partitions failed` with SQLSTATE `57014` again and again | The default partition holds too many rows to move them in 60 seconds. | See "Move many rows by hand". |

## Move many rows by hand

The gateway moves the rows of a month in one transaction with a time limit of 60 seconds. A test
moved 1 000 000 records in 11 seconds (Postgres 16, one laptop, an emulated image). So the limit
needs some millions of rows, which is some days of traffic at 10 requests each second. This occurs
only when each tick failed for that long while the writes succeeded. Repair the cause of the first
failures, then run the move without a time limit. It is shown for `usage_record` and December 2026.
For `usage_hourly`, use the column `hour`. The writes of the current month wait during the move and
stay in the queue of the gateway, so do it at a time with little traffic.

```sql
BEGIN;
SET LOCAL statement_timeout = 0;
SELECT pg_advisory_xact_lock(5581149);
LOCK TABLE usage_record_default IN ACCESS EXCLUSIVE MODE;
CREATE TABLE usage_record_2026_12 (LIKE usage_record INCLUDING DEFAULTS INCLUDING CONSTRAINTS);
WITH moved AS (
    DELETE FROM usage_record_default
    WHERE occurred_at >= '2026-12-01 00:00:00+00' AND occurred_at < '2027-01-01 00:00:00+00'
    RETURNING *
) INSERT INTO usage_record_2026_12 SELECT * FROM moved;
ALTER TABLE usage_record ATTACH PARTITION usage_record_2026_12
    FOR VALUES FROM ('2026-12-01 00:00:00+00') TO ('2027-01-01 00:00:00+00');
COMMIT;
```

## Erase data

Run the SQL with the role of the gateway, in the usage database. Records that are still in the queue
of a gateway can arrive after you erase. Run the SQL again after some minutes, or erase after the
traffic of that subject stopped. This SQL cannot remove records that were already exported or that
are in a backup.

### Erase one organization

```sql
\set org '00000000-0000-0000-0000-000000000000'
BEGIN;
DELETE FROM usage_record WHERE org_id = :'org';
DELETE FROM usage_hourly WHERE org_id = :'org';
DELETE FROM usage_label  WHERE org_id = :'org';
DELETE FROM usage_loss   WHERE org_id = :'org';
COMMIT;
```

### Erase one principal

A principal is a person or a service account. A judge record holds no principal. The procedure finds
the judge records of a principal in two ways:

- by "Parent call": the model records of the principal. So it reads them before it deletes them.
- by API key: the keys of a service account. This also finds the calls of the agent host, which have
  no parent call, and the judge records whose parent call is not in the store.

**Before you run it:**

1. Stop the calls of the principal, and then wait some minutes. A judge record is written before the
   record of the request that caused it. A judge record that arrives after the erase of its parent
   call cannot be found again by "Parent call".
2. For a service account, list its keys in IAM: `ServiceAccountService/ListApiKeys`, or
   `GET /v1/service-accounts/{sa}/api-keys`. Read each page of the list. It holds revoked keys too.
   Put the `id` of each key into `keys`, with commas: `'{<id>,<id>}'`. The records alone do not name
   each key. A key that only screens calls of the agent host has no model record.
3. For a person, keep `keys` as `'{}'`. A person has no API key.

Give only keys of this principal. The procedure removes all records and sums of each key.

```sql
\set org '00000000-0000-0000-0000-000000000000'
\set principal 'prn:pgs:iam:::principal/00000000-0000-0000-0000-000000000000'
\set keys '{}'
BEGIN;
CREATE TEMPORARY TABLE erased_key ON COMMIT DROP AS
    SELECT unnest(:'keys'::uuid[]) AS id
    UNION
    SELECT api_key_id FROM usage_record WHERE org_id = :'org' AND principal_prn = :'principal' AND api_key_id IS NOT NULL
    UNION
    SELECT api_key_id FROM usage_hourly WHERE org_id = :'org' AND principal_prn = :'principal' AND api_key_id IS NOT NULL;
DELETE FROM usage_record WHERE org_id = :'org' AND kind = 'judge' AND (
    parent_id IN (SELECT id FROM usage_record WHERE org_id = :'org' AND principal_prn = :'principal')
    OR api_key_id IN (SELECT id FROM erased_key)
);
DELETE FROM usage_label  WHERE org_id = :'org' AND kind = 'api_key' AND id IN (SELECT id::text FROM erased_key);
DELETE FROM usage_label  WHERE org_id = :'org' AND kind = 'service_account' AND id = :'principal';
DELETE FROM usage_record WHERE org_id = :'org' AND principal_prn = :'principal';
DELETE FROM usage_hourly WHERE org_id = :'org' AND (principal_prn = :'principal' OR api_key_id IN (SELECT id FROM erased_key));
COMMIT;
```

**What stays, and why:**

- **A person who used an API key.** The key belongs to a service account, and no record names the
  person. So the erase of a person does not remove these calls. To remove them, erase the service
  account. This also removes the calls of each other user of its keys.
- **Screens of the agent host.** Such a judge record holds the key of the agent host, and no person.
  The erase of a person does not remove it.
- **Hourly sums of the judge calls of a person.** A judge sum has no principal and, for a person, no
  key. It adds the calls of all persons of the organization in that hour. So it cannot be split.
- **A judge record of a person whose parent call is not in the store.** The parent can be lost, or
  the retention removed its month one month earlier. This record holds no person and no key. It
  holds the organization, the time, the request ID and the correlation ID. It goes away with its
  month.

`usage_loss` holds no principal, so there is nothing to erase there. `usage_loss_batch` holds only the
ids of loss writes and their times. It holds no data of an organization or a principal.
