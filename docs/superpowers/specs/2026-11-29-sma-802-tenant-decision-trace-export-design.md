# SMA-802: tenant self-service export of the tool decision trace

- Linear: SMA-802 (parent SMA-747). Related: SMA-755 (the decision log and the operator CLI),
  SMA-815 (a relaxed replay schema), SMA-821 (the generation record).
- Status: design, revision 2 (after the adversarial challenge), 2026-11-29.

## 1. Intent

SMA-755 added an operator CLI, `paigasus-gateway decisions export`. It reads the tool decision
log from NATS JetStream and writes a Dogwood trace. A tenant cannot run it, because a tenant has
no access to NATS. Today an operator must run the export and send the file to the tenant.

This issue lets an org admin get the trace from the gateway console, with no operator. The tenant
uses the trace with `dogwood replay` to see what a new policy does before the tenant sets the
mode to `enforce` (SMA-755 spec, use case 2).

## 2. Goals, non-goals, anti-goals

Goals:

- G1. A gateway API returns the Dogwood trace for the caller's org and a time range.
- G2. A console page lets the tenant pick a time range, download the trace, and read the warnings.
- G3. Only a principal that IAM allows `ExportToolDecisions` on the org can export.
- G4. Size, concurrency and per-org limits keep the gateway memory and NATS use bounded.
- G5. The page shows the same warnings as the CLI. Rust is the only source of the warning text.
- G6. Each export attempt that reaches IAM makes exactly one IAM audit row (allowed or denied),
  with the actor, the org and the range.

Non-goals:

- N1. A `tool_policy_admin` role template (D1).
- N2. Paging. A Dogwood trace must be one sorted file (D3).
- N3. Asynchronous export jobs or stored export files.
- N4. Helm chart support for `[decision_log.export]`. The chart does not configure
  `[decision_log]` today.
- N5. A change to the trace format or to the encoder.
- N6. A public `@paigasus/sdk` client for the API (D6).
- N7. Export with a DPoP credential (D19).
- N8. Export with a team- or project-scoped API key (D20).
- N9. A tenant view of the audit log. `ListAuditEntries` stays Root-only.

Anti-goals (a failure even if the feature works):

- A1. The export returns an event of another org.
- A2. A second trace encoder, or a TS copy of the warning text.
- A3. One large export makes the gateway run out of memory, or stalls chat streams.
- A4. The console gate is the only access control.
- A5. An export runs with no audit row.
- A6. A trace has a hole that no warning names.

## 3. Current state (facts)

- F1. `rs/crates/services/paigasus-gateway/src/application/decision_export.rs` holds the pure
  export: `export(args: &ExportArgs, events) -> Result<Export, ExportError>`. It does the org check
  (`ExportError::WrongOrg`), the `[since, until)` filter, the dedup by `decision_id`, the
  `max_events` cap (`ExportError::TooMany`), the sort by `order_key`, and the gap detection.
  `Export { lines: Vec<String>, summary: Summary }`. `export()` keeps `kept: Vec<DecisionRecord>`
  until it returns. `ExportArgs` also carries CLI-only fields (`out`, `report`, `nats_url_file`,
  `creds`, `ca`).
- F2. `Summary` makes the report only through `impl Display` (`decision_export.rs:288-349`). The
  order is: counts (exported, skipped, unmapped); the unmapped WARNING; the read-stopped WARNING;
  counts (duplicates and late, shared second, gaps); the arguments WARNING; the severity count; the
  hosts line (no WARNING prefix); the Dogwood 1.2 WARNING; the Unregistered WARNING; the scope
  WARNING. Some lines name CLI flags: `--max-lag`, `--principal`, `--api-key`.
- F3. `adapters/decision_log/reader.rs` holds `read_bounded(args: &ExportArgs)`. It uses an ordered
  ephemeral pull consumer on `GATEWAY_DECISIONS` with `filter_subject = subject_for(org)`
  (`gateway.decision.<org>`) and `DeliverPolicy::ByStartTime{since - max_lag}`. It stops at the
  stream's pending count, at the first message stored after `until + max_lag`, or when the raw
  count passes `2 × max_events`. It does not wait for real time. A dropped consumer stays on the
  server for its `inactive_threshold` (30 s in async-nats 0.52).
- F4. NATS identities (`ops/nats/permissions.md:288-292`, `ops/nats/subjects.env`).
  `gateway-decision-reader` can create, read and delete consumers on `GATEWAY_DECISIONS`, with any
  filter. The table says it is "the export CLI of an operator; never the gateway". SMA-755 §5.10,
  `docs/ops/RUNBOOK-nats.md:277,324` and `ops/nats/provision-decisions.sh:21` say the same.
  `provision-decisions.sh:53` sets `--js-consumer 16` for the `PAIGASUS_GATEWAY` account.
- F5. Gateway HTTP (`adapters/http/mod.rs:147`, `auth.rs`). `require_iam_auth` accepts an API key,
  an OIDC bearer, or DPoP. It then asks IAM `InvokeModel` and puts a `CallerContext` in the request
  extensions. For OIDC the org comes from the `paigasus-org` header (UUID only, `parse_org_uuid`,
  `domain/mod.rs:100`), or from the one org that the user can reach (`resolve_org`). For an API key,
  `scope_prn` is the key's own scope, which can be an org, a team or a project.
- F6. The gateway calls IAM over gRPC (tonic `AuthorizationServiceClient`, one lazy channel,
  optional mTLS) with the caller's own credential in the `authorization` metadata, plus the
  correlation id (`adapters/iam/client.rs:184-203`). The `Iam` trait has 12 implementations in 8
  files.
- F7. IAM `AuthEnforce` accepts the DPoP follow-up only on `IS_AUTHORIZED_PATH`
  (`paigasus-iam/src/adapters/grpc/authn.rs:205-207`).
- F8. `CedarAuthorizer::is_authorized` sends every deny to the `AuditSink`, on a miss and on a
  cache hit (`adapters/authz/cedar_authorizer.rs:211-221,240-249`). `FanOutAuditSink` passes it to
  `BufferedDenialAuditSink`, which writes an audit row. An allow goes only to tracing.
- F9. `AuditOutcome` has only `Committed` and `Denied` (`paigasus-iam-core/src/audit.rs:10-28`).
  `audit_log` is LIST-partitioned by outcome: `audit_log_committed` and `audit_log_denied` are
  RANGE-partitioned by month, `audit_log_other` is the DEFAULT
  (`migration/m0008_partition_audit_log.rs:85-87`). `model_to_entry` returns an error on an unknown
  outcome (`persistence/pg_audit_log.rs:108-109`).
- F10. No "policy-admin" role exists. Of the scoped roles, only `org_admin` holds the tool-policy
  actions (`authz/roles.rs:159`). `platform_admin` holds every action. IAM converges the starter
  policies at boot (`application/bootstrap.rs`, `authz/reconcile.rs`). SMA-852 (`ReadAgents`,
  starter revision 9) is the latest worked example of a new action.
- F11. Every `GatewayError` code is declared in `common/v1/error.proto` and has a retryability row
  (`adapters/http/error.rs:690-714`). A disabled route is not mounted (404, `http/mod.rs:164-166`).
- F12. The console BFF pattern: `ts/apps/gateway-console/app/api/chat/route.ts` and
  `lib/chat-route.ts`. The route checks, in order, the Origin (403), the media type (415), the
  session (401), then the body. It is public in `proxy.ts`. `scrub()` replaces the message of a
  reason that it does not know.
- F13. `service_info::Capabilities` (`paigasus-gateway/src/service_info.rs:20`) holds one flag,
  `chat_stream`. The console reads capabilities through discovery.
- F14. `parse_args` accepts any string for `--principal` and `--api-key`
  (`decision_export.rs:120-121`), and the filter is an exact string match (`:413`). `parse_time`
  is private.
- F15. `SkipReason::as_str()` gives values with spaces, for example `"request side"`
  (`paigasus-gateway-core/src/decision_log/trace.rs:32-38`). Trace lines start with `@` and are not
  JSON.

## 4. Approaches

### 4.1 Which permission controls the export

- A. Use `ManageToolPolicies` again. "Can write policies" then also means "can read traffic".
- **B. A new read action `ExportToolDecisions`, held by `org_admin`. Sven picked B.**
- C. B plus a `tool_policy_admin` role template.

### 4.2 How the tenant gets the warnings

- **Y. The gateway returns JSON `{summary, trace}`; the page shows the warnings and saves the file.
  Sven picked Y.**
- X. A zip of the trace and the report. The conditional warnings are hidden in the zip.
- Z. A plain trace body with the summary in a header. Fragile, and a browser download cannot show
  it.

### 4.3 Where the API lives

The gateway owns the decision log, the encoder and the NATS account. Another service would have
to copy all three. So the API goes in the gateway.

### 4.4 How an export reaches the audit log

- **P. A self-only `AuthorizeAudited` RPC that decides and writes the row in one call. Sven picked
  P.**
- Q. A service write RPC that the gateway calls after the export. The gateway could then write a
  row for any actor.

### 4.5 Which NATS identity the gateway uses to read

- **A new identity `gateway-decision-exporter`. Sven picked this.** The CLI identity never goes
  into a pod, and each identity can be revoked separately.
- The CLI's `gateway-decision-reader`. Less ops work, one revocation for two uses.
- Keep the SMA-755 rule and add a separate export service. A new service.

### 4.6 Which audit outcome an allowed export gets

- **A new `AuditOutcome::Allowed` with its own partition. Sven picked this.**
- `Committed` with `detail.kind`. No migration, but a read shows as a committed mutation.

## 5. Design

### 5.1 IAM: the `ExportToolDecisions` action

- Add `Action::ExportToolDecisions` to `paigasus-iam-core/src/authz/action.rs` and to the Cedar
  schema (`schema.rs`). It is a read, so it does not join the forbid list for archived writes.
- `org_admin` holds it. `platform_admin` holds it through its every-action template. No other
  template holds it.
- Bump `STARTER_POLICY_REVISION` from 9 to 10 with a doc line, and update the pinned content hash.
  Follow SMA-852 for every other site that a new action touches.
- Existing orgs get the action with no data migration, because IAM converges the starter
  templates at boot (F10). A test proves it, as SMA-852 did for `ReadAgents`.
- Rollback check: the plan must verify, as for SMA-852, what an IAM binary at revision 9 does with
  a stored revision-10 `org_admin` template that names `ExportToolDecisions`. Record the result in
  the PR. If an old binary cannot load it, the PR says that IAM cannot roll back past this release.
- No TS action list changes. `world-actions.test.ts` checks that the iam-console `ALL_ACTIONS`
  equals the console-core `IAM_ACTIONS`, which lists only `mayI` actions, and the page uses no
  `mayI` (D23). (Corrected at plan time.)

### 5.2 IAM: the `allowed` audit outcome (two-step rollout)

- Add `AuditOutcome::Allowed` (`"allowed"`) to `paigasus-iam-core/src/audit.rs`, with `as_str`
  and `parse`.
- Add a migration that makes `audit_log_allowed`: a LIST partition `FOR VALUES IN ('allowed')`,
  RANGE-partitioned by month, the same as `audit_log_committed`. The partition maintainer must
  make and drop its monthly leaves, with the same retention as `committed`. Before the migration
  attaches the partition, it must move any `'allowed'` rows out of `audit_log_other` (there are
  none, but the attach fails if one exists).
- Add the outcome to the audit metric labels and to the `ListAuditEntries` outcome filter.
- Rollout: step 1 ships the parse, the filter and the partition, and writes no `allowed` row.
  Step 2 ships `AuthorizeAudited` (5.3), which writes the rows. Step 2 must not deploy before every
  IAM replica runs step 1. Otherwise an old replica fails every `ListAuditEntries` page that holds
  an `allowed` row (F9). The plan makes these two PRs (5.10).

### 5.3 IAM: the `AuthorizeAudited` RPC

- Add `rpc AuthorizeAudited(AuthorizeAuditedRequest) returns (AuthorizeAuditedResponse)` to
  `AuthorizationService`. The request has its own message (buf STANDARD lint): `principal_prn`,
  `action`, `resource_prn`, `map<string, string> detail`. The response has `allowed`,
  `determining_policies` and `reason`. An added RPC is not a breaking change. It has no HTTP twin.
- Self only. IAM refuses the call with `PERMISSION_DENIED` and an `ErrorInfo` reason if
  `principal_prn` is not the caller that `AuthLayer` resolved. The gateway then does not log its
  skew warning (`auth.rs:497-503`).
- Audited actions only. iam-core gets `Action::audits_allow() -> bool`, `true` only for
  `ExportToolDecisions`. Another action gives `INVALID_ARGUMENT`.
- Resource kind. For an audited action, the resource must be an `organization` PRN. Another kind
  gives `INVALID_ARGUMENT`. The Cedar schema does not enforce this (it accepts four resource types
  for every action), so the RPC must.
- `detail` limits: at most 8 keys, a key at most 64 bytes, a value at most 512 bytes. Over a limit
  gives `INVALID_ARGUMENT`. IAM stores `detail` as a JSON object in `AuditEntry.detail`.
- One row per call. Add `Authorizer::decide_unaudited(&AccessRequest)` to
  `paigasus-iam-core/src/authz/ports.rs`, with a default body that calls `is_authorized`, so the
  other implementations still compile. `CedarAuthorizer` overrides it and skips the `AuditSink` on
  a miss and on a cached deny (F8). `AuthorizeAudited` calls it and then writes its own row for an
  allow (`allowed`) and for a deny (`denied`): `actor_prn`, `action`, `resource_prn`, `outcome`,
  `determining_policies`, `detail`, and the correlation id. A plain `IsAuthorized` keeps its
  current behaviour.
- A cached decision still writes a row. The row is per call.
- Fail closed. The audit insert has a time limit (builder's call, about 2 s). If the insert fails
  or times out, the RPC returns `UNAVAILABLE` and not an allow. A deny with a failed write still
  returns the deny.
- Capability rules: the same as a self `IsAuthorized`. No extra capability gate.
- DPoP: `AuthEnforce` keeps its one-path DPoP rule (F7). A DPoP call to `AuthorizeAudited` gets
  `Unauthenticated`. The gateway refuses DPoP before it calls IAM (5.7), so this path is only a
  defence.
- Tests use the real `CedarAuthorizer` with `MemoryDecisionCache`, not `FakeAuthorizer`.

### 5.4 NATS: the `gateway-decision-exporter` identity

- Add the identity with the same grants as `gateway-decision-reader` and its own inbox prefix,
  `_INBOX_GW_EXP`. Deployed as: the gateway export route. The reader stays "the export CLI of an
  operator; never the gateway".
- Update every file that names the identities: `ops/nats/subjects.env`, `ops/nats/permissions.md`
  §11 (the table and a paragraph on the new trust boundary), `docs/ops/RUNBOOK-nats.md`,
  `ops/nats/provision-decisions.sh`, `ops/nats/check-subjects.sh`,
  `ops/nats/test/accounts.conf.tmpl`, and `rs/crates/services/paigasus-iam/tests/nats_permissions.rs`
  (or the test that covers the gateway account). `repo:nats-permissions` must stay green.
- The trust boundary changes: with these creds in the gateway process, the org isolation of the
  export depends on gateway code (the subject filter and the `WrongOrg` check), not on NATS
  permissions. `permissions.md` says so in plain words.
- Consumer budget. Each export makes one plain ephemeral pull consumer (`AckPolicy::None`). It is
  not an ordered consumer, because async-nats 0.52 fixes the ordered consumer's
  `inactive_threshold` at 30 s (corrected at plan time). The bound is
  `replicas × max_concurrent + CLI exports + consumers left by an abort ≤ js-consumer`. The export
  deletes its consumer on every exit path, also on a timeout and on a client disconnect (a drop
  guard), and sets a short `inactive_threshold` (builder's call, about 5 s) as the second control.
  Raise `--js-consumer` from 16 to 32 and write the bound in `permissions.md`. A NATS "maximum
  consumers" error maps to 429.

### 5.5 Gateway: the export service and its port

- Split `ExportArgs` into `TraceQuery { org, since, until, principal, api_key, max_lag,
  max_events }` and the CLI options. `export()` takes a `&TraceQuery`.
- Make `parse_time` public, and add a public `parse_filters` that the CLI and the route both use.
  `principal` is parsed with `Prn::parse` and passed in its canonical form, so case does not give
  0 lines. Both filters are at most 512 bytes. The CLI behaviour for valid input does not change.
- A port in the application layer: `DecisionSource::read(&TraceQuery) -> Result<ReadResult,
  ReaderError>`. The NATS adapter implements it. Its connection comes from `[decision_log.export]`.
  The CLI keeps its own connection from flags.
- An application service `DecisionTraceExport::run(caller, query)` holds the step order of 5.7.
  `AppState` holds `Option<Arc<DecisionTraceExport>>`.
- `export()` and the JSON serialization run in `tokio::task::spawn_blocking` while the permit is
  held, so they do not block the runtime that relays chat streams.
- Memory: `export()` drains `kept` while it encodes. The `trace` JSON field is written from the
  lines through a `collect_str`-style adapter, not from a joined `String`. The plan measures the
  MAXIMUM size of one stored event and one line (not the typical size) in a test. It derives the
  default `max_events` and the cap from a budget of 256 MB per export, and writes the numbers into
  the config doc comment.
- The gateway `Iam` trait gets `authorize_audited(caller, principal_prn, action, resource_prn,
  detail)`. It has no default body: each fake must state its answer.

### 5.6 Gateway: summary items

- `Summary` gets one method: `items(audience: Audience) -> Vec<ReportItem>`, where
  `ReportItem { kind: Count | Warning, lines: Vec<String> }`, in the F2 order. `impl Display`
  walks the list and prints each item with the current `"\n  "` continuation, so the CLI text does
  not change.
- Kinds: the exported, skipped, unmapped count, duplicates, shared-second, gaps and
  severity-inferred lines are `Count`. Every `WARNING:` item and the hosts line are `Warning`.
- `Audience::Cli` uses the flag names. `Audience::Console` uses "the Principal field" and "the API
  key field". For `read_stopped_at` the console text tells the tenant to ask an operator to run
  the export with a larger max lag.
- The route sends the `Count` items as `summary` and the `Warning` items as `warnings`, each item's
  lines joined with a space.
- One new console-only warning (5.7 step 2): the range ends less than 10 minutes ago. A range that
  starts before the stream retention is refused with 400 (D10), so it has no warning.
- Extend the golden test `the_summary_has_every_warning` to a fixture that has every conditional
  line: unmapped, `read_stopped_at`, `severity_inferred`, gaps and Unregistered.

### 5.7 Gateway: the route `GET /v1/decisions/trace`

Mounted only when `[decision_log.export]` is present. Otherwise the route is not mounted (404).
`service_info::Capabilities` gets a flag `decision_trace_export`, with a new `Capability` value
(builder's call: the wire name, in the style of `gateway.chat.stream`).

Query: `since`, `until` (RFC 3339, required), `principal`, `api_key` (optional). The handler parses
`RawQuery` itself, so a bad query gets the OpenAI-style envelope and not axum's plain text. An
unknown parameter (for example `org`) gives 400.

Steps:

1. Authentication. The existing credential check and org resolution, without `InvokeModel`. An
   org admin that cannot call models can still export. Builder's call: a new layer or a parameter
   on the existing one.
   - DPoP → 401 (D19).
   - An API key: the org is `org_of(scope_prn)`. Only an org-scoped key may export (D20). A team-
     or project-scoped key → 403. A Root-scoped key (`org_of` is `None`) → 400.
   - The org comes only from `CallerContext`. No query parameter names an org.
2. Input, in this order: clamp `until` to now; refuse a `since` later than now (its own message);
   refuse `since >= until`; refuse a span over `max_range_days`; refuse a `since` older than now
   minus the stream retention (30 days). Each refusal → 400 with a message that names the limit.
   If `until` is less than 10 minutes ago, add the console warning "Decisions of the last 10
   minutes can be missing, because the relay to NATS is asynchronous." `detail` holds the
   normalized UTC RFC 3339 values.
3. Limits, before the audit, so a refused attempt writes no `allowed` row:
   - one in-flight export per org (a set of org UUIDs) → 429;
   - a permit of the `max_concurrent` semaphore, no wait → 429 with `Retry-After: 10`.
4. Authorization. `authorize_audited(caller, principal_prn, "ExportToolDecisions", org_prn,
   detail)`. `detail` = `since`, `until`, and `principal` and `api_key` when set. Deny → 403 and
   release the permit. IAM unavailable or `UNIMPLEMENTED` → 503. `INVALID_ARGUMENT` → 500 (the
   gateway validated the input, so it is a defect).
5. Read and export. `DecisionSource::read` with `max_events` and `DEFAULT_MAX_LAG`, then `export()`
   and the serialization in `spawn_blocking`. `timeout_secs` covers the read, the export and the
   serialization.
6. Errors:
   - `TooMany` (export or reader) → 413, with a message that names `max_events`.
   - `WrongOrg` → 500 and an `error!` log line with the two org ids. This is a defect (A1).
   - A NATS error or the timeout → 503, no partial trace (A6). "Maximum consumers" → 429.
7. Success → 200, `application/json`, `cache-control: no-store`:

```json
{
  "org": "<uuid>",
  "since": "<rfc3339>",
  "until": "<rfc3339, after the clamp>",
  "lines": 41822,
  "skipped": { "request side": 40911, "no principal": 3 },
  "summary": ["exported 41822 decisions …", "skipped 40914: …"],
  "warnings": ["WARNING: the trace holds no tool arguments and no tool results. …"],
  "trace": "<the trace lines, each ends with \\n>"
}
```

`skipped` keys are `SkipReason::as_str()`. Builder's call: the exact field names.

Error codes. Declare each in `common/v1/error.proto` with a retryability row:

| Status | Code | Retryable |
|---|---|---|
| 400 | `decision-range-invalid` | no |
| 401 | `decision-export-dpop-unsupported` | no |
| 403 | `decision-export-key-scope` | no |
| 403 | the existing `AuthzDenied` code | no |
| 413 | `decision-export-too-large` | no |
| 429 | the existing `rate-limited` code | yes |
| 503 | `decision-export-unavailable` | yes |

Observability: a counter of exports by outcome (`ok`, `bad_request`, `denied`, `busy`,
`too_many`, `timeout`, `unavailable`, `wrong_org`), registered in `paigasus_observability::names`.
A log line per export with the org, the range, the line count, the duration and the correlation id.
The correlation id joins the log line to the IAM audit row. The log line holds no trace content.

### 5.8 Config: `[decision_log.export]`

| Key | Default | Rule |
|---|---|---|
| `url` | none | required; a `SecretString`, skipped on Serialize and redacted on Debug, as `config.rs:1414-1421` |
| `creds_file` | none | required; the `gateway-decision-exporter` creds |
| `ca_file` | none | optional; its doc says that it REPLACES the trust store (`rs/CLAUDE.md`) |
| `max_events` | from the measurement (5.5), about 100 000 | at least 1, at most the measured cap |
| `max_range_days` | 30 | at least 1, at most 30 |
| `max_concurrent` | 2 | at least 1 |
| `timeout_secs` | 60 | at least 1 |

The table does not need `decision_log.enabled = true`. Environment overrides use the existing
`GATEWAY_DECISION_LOG__…` form.

### 5.9 Console

BFF route `POST /gateway/api/decision-trace` (`app/api/decision-trace/route.ts`, logic in
`lib/decision-trace-route.ts`):

- Add `/api/decision-trace` to `publicPaths` in `proxy.ts`. The route answers its own 401.
- The checks are in the chat-route order: Origin (403), media type (415), session (401), body
  (zod: `{ org: uuid, since, until, principal?, apiKey? }`, times as RFC 3339 with `Z`) → 400.
- The gateway client is console-local (`lib/`). It sends the session bearer, the org UUID as
  `paigasus-org`, and the correlation id. Its header timeout is 75 s. The timeout chain is:
  ingress > BFF (75 s) > gateway (`timeout_secs` 60 s + IAM).
- On 200 the route passes the gateway body through as a stream (`new Response(upstream.body, …)`)
  with `cache-control: no-store`. It does not parse or buffer the body.
- On an error the route does NOT scrub a registered gateway reason (5.7 table), so the limit
  messages reach the page. A 404 from the gateway → "The decision trace export is not available
  on this gateway."

Page `orgs/[org]/decision-trace` (`[org]` is the org UUID):

- A server component page and one client form. A "Decision trace" link next to the playground
  link on the org page (the playground has a `ZoneLink` there, not a nav entry).
- No `mayI` check. A plain `IsAuthorized` deny writes an audit row on every page render (F8), so a
  cosmetic check adds noise to the audit log. Every user who can open the org page sees the form.
  A 403 shows "You do not have permission to export the decision trace of this org."
- If discovery shows that the gateway has no `decision_trace_export` capability, the page shows
  "not available" and no form.
- The form: From and To (UTC), Principal and API key (optional). No limit numbers before the
  export. The page shows the gateway's error message for 400, 413 and 429.
- On success the browser saves the trace through a Blob, automatically, as
  `decision-trace-<org-uuid>-<since>-<until>.trace`, with the times as `YYYYMMDDTHHMMSSZ`. The
  page shows the line count, the skipped counts and every warning. "Save again" saves the same
  Blob again. An empty range gives an empty file and "0 lines".

```
 Decision trace export                         org: acme
 ─────────────────────────────────────────────────────────
 From (UTC) [2026-11-01 00:00]   To (UTC) [2026-11-08 00:00]
 Principal (optional) [________]  API key (optional) [____]
                                       [ Export trace ]
 ─────────────────────────────────────────────────────────
 ✔ 41,822 lines exported   decision-trace-<org-uuid>-20261101T000000Z-20261108T000000Z.trace
   Skipped: request side 40,911 · no principal 3
 ⚠ WARNING: the trace holds no tool arguments and no tool results. …
 ⚠ WARNING: Dogwood 1.2 checks each replayed call against …
                                        [ Save again ]
```

### 5.10 Delivery: two PRs

- PR 1 (IAM, contracts, ops): the action (5.1), the `allowed` outcome and its partition (5.2), the
  NATS identity (5.4). It writes no `allowed` row.
- PR 2 (IAM, gateway, console): `AuthorizeAudited` (5.3), the gateway (5.5-5.8), the console (5.9).
  It deploys only after every IAM replica runs PR 1.
- Per the Linear memory rule, PR 1 must not name SMA-802 in a way that closes the issue. The plan
  states the title form.

## 6. Tests

- IAM action: the role-matrix rows (`org_admin` allows on its org, `org_member` denies, `org_admin`
  of org A denies on org B), the revision and hash test, the convergence test.
- IAM outcome: `allowed` parses and round-trips; the migration attaches the partition; the
  maintainer makes its leaves; `ListAuditEntries` filters on it.
- IAM `AuthorizeAudited` (real `CedarAuthorizer`, `MemoryDecisionCache`): one row on allow, one row
  on deny (not two), a cached allow and a cached deny each still write one row, a non-self
  `principal_prn` is refused, a non-audited action is refused, a non-org resource is refused, each
  `detail` limit, an audit write failure gives `UNAVAILABLE` and no allow, a plain `IsAuthorized`
  deny still writes its buffer row.
- Gateway unit: `items()` for each audience; the CLI report text does not change (the extended
  golden fixture); `parse_time` and `parse_filters`, also `+02:00` both encoded and not encoded;
  the config validation.
- Gateway HTTP (fake `Iam`, fake `DecisionSource`): each outcome of 5.7 (200, 400 for each input
  rule, 401 DPoP, 403 deny, 403 team key, 400 Root key, 413, 429 per org, 429 permit, 503, 500 for
  `WrongOrg` and for `INVALID_ARGUMENT`); the route does not ask `InvokeModel`; an `org` query
  parameter gives 400; a 429 and a 400 call no `authorize_audited`; the route is absent without
  config; the capability flag.
- Gateway integration (Docker NATS, the existing decision-log setup, the exporter creds): two orgs
  publish, an export of org A holds only org A lines; the consumer is gone after a timeout.
- NATS permissions: the exporter identity can read the stream and cannot publish to
  `gateway.decision.>`.
- TS unit: the BFF route (each check in order, the bearer and the org header, the passthrough, no
  scrub of a registered reason, 404), the form states, the file name.
- TS e2e: optional, builder's call.

## 7. Decisions

| # | Decision | By |
|---|---|---|
| D1 | A new IAM read action `ExportToolDecisions`, held by `org_admin` (and `platform_admin`). No new role. | Sven |
| D2 | The gateway returns JSON `{summary, trace}`; the page shows the warnings and saves the file. | Sven |
| D3 | No paging. Size and range limits; over the limit → 413. | my call, Sven agreed in playback |
| D4 | The API is in the gateway. | my call |
| D5 | The org comes only from the caller context; `WrongOrg` → 500 and an error log. | my call |
| D6 | The gateway client is console-local, not in `@paigasus/sdk`. | my call, Sven agreed in playback |
| D7 | `max_concurrent` (2) per process and one in-flight export per org, both with 429. | my call (challenge) |
| D8 | The route does not ask `InvokeModel`. | my call |
| D9 | `Summary::items(audience)` gives ordered items; the CLI text does not change. | my call (challenge) |
| D10 | `until` is clamped to now; a recent `until` and an old `since` give a warning or a 400; a timeout gives 503 and no partial trace. | my call (builder check, challenge) |
| D11 | The filters use shared public parse code; `principal` is canonicalized; a bad value gives 400. | my call (challenge) |
| D12 | The page shows no limit numbers up front; the gateway messages name the limits. | my call (builder check) |
| D13 | The file name uses the org UUID and the extension `.trace`. | my call (challenge) |
| D14 | A peak budget of 256 MB per export. The export reader has a raw-byte cap `MAX_READ_BYTES`, derived in a test from the maximum message size (64 KiB) and the measured line-to-event ratio. `max_events` (default 100 000) stays a count cap, bounded by `MAX_READ_BYTES / MIN_EVENT_BYTES`. A count cap alone at the 64 KiB maximum would allow only about 2 000 events. | my call (challenge, corrected at plan time) |
| D15 | Each export that reaches IAM makes one IAM audit row. | Sven |
| D16 | Through a self-only `AuthorizeAudited` RPC that decides and audits in one call (P). | Sven |
| D17 | `AuthorizeAudited` fails closed when the audit write fails. | my call |
| D18 | A new NATS identity `gateway-decision-exporter` in the gateway. This changes the SMA-755 rule "the reader creds never go to the gateway": export isolation now depends on gateway code. | Sven |
| D19 | DPoP cannot export (401). The console uses OIDC bearer tokens. | my call (challenge) |
| D20 | Only an org-scoped API key can export. A team- or project-scoped key cannot export the whole org. | my call (challenge) |
| D21 | An allowed export gets a new `AuditOutcome::Allowed` with its own partition, in a two-step rollout. | Sven |
| D22 | `Authorizer::decide_unaudited` prevents a second row on a deny. | my call (challenge) |
| D23 | No `mayI` on the page; the capability flag hides the form on a gateway without the route. | my call (challenge) |
| D24 | Two PRs: IAM read side first, then the writer, the gateway and the console. | my call |

## 8. Left to the builder

The exact Rust types, the layer shape (5.7 step 1), the JSON field names, the capability wire name,
the validation messages, the audit insert time limit, the consumer `inactive_threshold`, and
whether an e2e test is added.
