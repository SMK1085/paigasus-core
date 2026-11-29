# SMA-802: tenant self-service export of the tool decision trace

- Linear: SMA-802 (parent SMA-747). Related: SMA-755 (the decision log and the operator CLI),
  SMA-815 (a relaxed replay schema), SMA-821 (the generation record).
- Status: design, 2026-11-29.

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
- G4. A size limit and a concurrency limit keep the gateway memory bounded.
- G5. The page shows the same warnings as the CLI. Rust is the only source of the warning text.
- G6. Each export attempt makes one IAM audit row (allow or deny) with the actor, the org and the
  range (5.1a).

Non-goals:

- N1. A `tool_policy_admin` role template. Sven chose a new action only (D1). A role is a later
  decision.
- N2. Paging. A Dogwood trace must be one sorted file, so pages give no advantage (D3).
- N3. Asynchronous export jobs or stored export files.
- N4. Helm chart support for `[decision_log.export]`. The chart does not configure
  `[decision_log]` today. The chart gets it when the decision log gets it.
- N5. A change to the trace format or to the encoder.
- N6. A public `@paigasus/sdk` client for the API (D6).

Anti-goals (a failure even if the feature works):

- A1. The export returns an event of another org.
- A2. A second trace encoder, or a TS copy of the warning text.
- A3. One large export makes the gateway run out of memory.
- A4. The console gate is the only access control.

## 3. Current state (facts)

- F1. `rs/crates/services/paigasus-gateway/src/application/decision_export.rs` holds the pure
  export: `export(args: &ExportArgs, events) -> Result<Export, ExportError>`. It does the org check
  (`ExportError::WrongOrg`), the `[since, until)` filter, the dedup by `decision_id`, the
  `max_events` cap (`ExportError::TooMany`), the sort by `order_key`, and the gap detection.
  `Export { lines: Vec<String>, summary: Summary }`.
- F2. `Summary` makes the report only through `impl Display` (`decision_export.rs:288`). The text
  mixes counts, fixed warnings and conditional warnings. Some warning lines name CLI flags:
  `--max-lag`, `--principal`, `--api-key`.
- F3. `rs/crates/services/paigasus-gateway/src/adapters/decision_log/reader.rs` holds
  `read_bounded(args: &ExportArgs) -> Result<ReadResult, ReaderError>`. It uses an ordered
  ephemeral pull consumer on `GATEWAY_DECISIONS` with `filter_subject = subject_for(org)`, that
  is `gateway.decision.<org>`. It stops at `until + max_lag`, or when the raw count passes
  `2 × max_events`. It takes its NATS URL and creds from `ExportArgs` (CLI flags or
  `PAIGASUS_NATS_URL`).
- F4. The NATS identity `gateway-decision-reader` (`ops/nats/subjects.env`,
  `ops/nats/permissions.md`) can only create, read and delete consumers on `GATEWAY_DECISIONS`.
  The gateway process today has only the publisher identity (`[decision_log.nats]`).
- F5. Gateway HTTP (`adapters/http/mod.rs:147`, `auth.rs`). `require_iam_auth` accepts an API key,
  an OIDC bearer, or DPoP. It then asks IAM `InvokeModel`, and puts a `CallerContext` in the
  request extensions. For OIDC the org comes from the `paigasus-org` header, or from the one org
  that the user can reach (`resolve_org`, `domain/mod.rs:78`). The `Iam` port has
  `is_authorized_self(caller, principal_prn, action: &str, resource_prn)`.
- F6. No "policy-admin" role exists. Of the scoped roles, only `org_admin` holds the tool-policy
  actions (`paigasus-iam-core/src/authz/roles.rs:159`). `platform_admin` holds every action.
- F7. The console calls the gateway through a BFF route: `ts/apps/gateway-console/app/api/chat/route.ts`
  and `lib/chat-route.ts`. The route reads the session, sends the access token as a bearer and the
  org, and maps the errors.
- F8. `mayI()` in `@paigasus/console-core` is cosmetic and fails open. `IAM_ACTIONS` there lists
  only the actions that a console uses.
- F9. SMA-852 (`ManageAgents`, `ReadAgents`, starter revision 9) is the latest worked example of
  a new IAM action.

## 4. Approaches

### 4.1 Which permission controls the export

- A. Use `ManageToolPolicies` again. No IAM change, but "can write policies" then also means
  "can read the traffic history".
- **B. A new read action `ExportToolDecisions`, held by `org_admin`.** Another role can get it
  later. This needs a starter policy revision bump. **Sven picked B.**
- C. B plus a `tool_policy_admin` role template. More IAM work, and a role decision that is not
  necessary now.

Reason for B: the trace holds principal PRNs and API key ids. That is a read of traffic data, not
a policy write, so it gets its own permission.

### 4.2 How the tenant gets the warnings

- **Y. The gateway returns JSON `{summary, trace}`.** The page shows the warnings and saves the
  trace in the browser. Rust stays the only source of the text. Cost: the browser holds the trace
  in memory, about 50 MB at the limit. **Sven picked Y.**
- X. A zip of `trace.jsonl` and `report.txt`. A new dependency, and the tenant sees the
  conditional warnings only after the tenant opens the zip.
- Z. A plain NDJSON body with the summary in a header. Header size limits make it fragile, and a
  direct browser download cannot show the header.

### 4.3 Where the API lives

The gateway owns the decision log, the encoder and the NATS account `PAIGASUS_GATEWAY`. A new
service or an IAM endpoint must copy the reader config and the NATS access, so the API goes in the
gateway. No other place was a real alternative.

## 5. Design

### 5.1 IAM: the `ExportToolDecisions` action

- Add `Action::ExportToolDecisions` to `paigasus-iam-core/src/authz/action.rs` and to the Cedar
  schema (`schema.rs`). The resource type is `Organization`, the same as `ReadToolPolicies`.
- It is a read. It does not join the generated forbid list for archived writes.
- `org_admin` holds it. `platform_admin` holds it through its every-action template. No other
  template holds it. Add the role-matrix test rows: `org_admin` allows on its org,
  `org_member` denies, `org_admin` of org A denies on org B.
- Bump `STARTER_POLICY_REVISION` from 9 to 10 with a doc line, and update the pinned content hash.
  Follow SMA-852 (F9) for every other site that a new action touches.
- Existing orgs get the action with no migration. The starter policies are code-owned templates,
  and IAM converges them at boot (`roles.rs:101-105`). So every existing `org_admin` grant holds
  `ExportToolDecisions` after the IAM deploy. The plan must still prove this with a test, the same
  as SMA-852 did for `ReadAgents`.
- Rollout order: deploy IAM first. A gateway that asks for an action that IAM does not know gets a
  deny, so the route gives 403 until IAM is updated. That fails closed.
- Add `ExportToolDecisions` to `IAM_ACTIONS` in console-core, and keep the wire-name test
  (`tests/unit/action-names.test.ts`) green.

### 5.1a IAM: the audited authorization `AuthorizeAudited`

Facts: IAM writes an audit row on a mutation and on a deny (`BufferedDenialAuditSink`). An
allowed `IsAuthorized` goes only to tracing. `ListAuditEntries` is Root-only, so a tenant does not
see the audit log. The row is for platform operators.

- Add `rpc AuthorizeAudited(AuthorizeAuditedRequest) returns (AuthorizeAuditedResponse)` to
  `AuthorizationService` (`contracts/proto/paigasus/iam/v1/`). The request has the same
  `principal_prn`, `action` and `resource_prn` as `IsAuthorizedRequest`, plus
  `map<string, string> detail`. The response is the same as `IsAuthorizedResponse`. Builder's call:
  reuse the messages or copy them. `buf breaking` must stay green (an added RPC is not breaking).
- Self only: IAM refuses the call (`PERMISSION_DENIED`) if `principal_prn` is not the caller that
  `AuthLayer` resolved. Thus the actor in the row is proven by IAM, and the gateway cannot write a
  row for another principal.
- Audited actions only: iam-core gets `Action::audits_allow() -> bool`. It is `true` only for
  `ExportToolDecisions`. Any other action gives `INVALID_ARGUMENT`. This stops a caller from
  filling the audit log with arbitrary actions.
- `detail` limits: at most 8 keys, a key at most 64 bytes, a value at most 512 bytes. Over a limit
  gives `INVALID_ARGUMENT`. IAM stores `detail` as the JSON object in `AuditEntry.detail`.
- IAM decides with the normal authorizer, then writes ONE `AuditEntry` with `record_out_of_band`,
  for an allow and for a deny: `actor_prn` = the caller, `action`, `resource_prn`, `outcome`,
  `determining_policies`, `detail`, and the correlation id. The denial audit buffer must not write
  a second row for the same deny. The plan must check how `BufferedDenialAuditSink` sees the
  decision, and prove one row per call in a test.
- Fail closed: if the audit write fails, the RPC returns `UNAVAILABLE` and NOT an allow. An export
  with no audit row must not happen. A deny with a failed write still returns the deny.
- Decision cache: a cached allow must still write the row. The row is per call, not per decision.
- The gateway `Iam` port gets `authorize_audited(caller, principal_prn, action, resource_prn,
  detail)`. The export route calls it in place of `is_authorized_self` (5.5 step 2). `detail`
  holds `since`, `until`, and `principal` and `api_key` when set. The route validates the input
  (step 3) BEFORE this call, so the row holds only valid ranges. It applies the `until` clamp
  before the call, so the row holds the range that the export uses.
- The row records the permission, not the result. The gateway log line (5.5) keeps the line count
  and the outcome, with the same correlation id, so an operator can join the two.
- Rollout: deploy IAM first. A gateway that calls the new RPC on an old IAM gets `UNIMPLEMENTED`;
  map it to 503. That fails closed.

### 5.2 Rust: the summary gives a list of warnings

- Add to `Summary` a method that returns the warning lines as `Vec<String>`, and a method that
  returns the count lines (`exported`, `skipped`, duplicates, late, shared second, gaps,
  severity inferred). `impl Display` uses the two methods. The CLI report text must not change.
  An existing CLI report test (or a new golden test) proves that.
- Some warnings name CLI flags (F2). The method takes a parameter that gives the names for the
  audience: the CLI names (`--principal`, `--api-key`, `--max-lag`) or the console names
  ("the Principal field", "the API key field"). The console has no `max_lag` field, so for the
  console the `read_stopped_at` warning tells the tenant to export again later or to ask an
  operator. Builder's call: the exact type (an enum `Audience` is the likely shape).
- A multi-line warning is one list entry. Join its lines with a space, so the page shows one
  paragraph per warning.

### 5.3 Rust: the reader takes its connection from config

- `read_bounded` today reads the URL and creds from `ExportArgs` (F3). Split the connection from
  the read: one function connects (from CLI flags, or from the new config), one function reads
  with a given client and the range arguments. The CLI behaviour must not change.
- Builder's call: whether the HTTP route keeps one NATS connection for the process or connects
  per export. One shared connection is the likely choice.

### 5.4 Rust: config `[decision_log.export]`

New optional table. Its absence disables the route (503).

| Key | Default | Rule |
|---|---|---|
| `url` | none | required, not empty |
| `creds_file` | none | required; the `gateway-decision-reader` creds |
| `ca_file` | none | optional |
| `max_events` | 100 000 | at least 1, at most `DEFAULT_MAX_EVENTS` |
| `max_range_days` | 30 | at least 1, at most 30 (the stream retention) |
| `max_concurrent` | 2 | at least 1 |
| `timeout_secs` | 60 | at least 1 |

The key names match `[decision_log.nats]`. Environment overrides follow the existing
`GATEWAY_DECISION_LOG__…` form. The table does not need `decision_log.enabled = true`: a gateway
that does not write the log can still read the log of other instances. Builder's call: the exact
validation messages, in the style of `config.rs:1432-1474`.

### 5.5 Rust: the route `GET /v1/decisions/trace`

Query parameters: `since`, `until` (RFC 3339, required), `principal`, `api_key` (optional). The
same meaning and the same parse rules as the CLI flags `--principal` (a principal PRN) and
`--api-key` (an API key id). Share the parse code with `parse_args`, so the two cannot drift. A
value that the CLI refuses gives 400, not an empty trace.

Callers: an OIDC user and an API key both can call. An API key acts as its service account's
principal PRN, and IAM decides on that PRN. A test row covers an API key whose service account
holds `org_admin`.

Steps:

1. Authentication. Use the existing credential check (API key, OIDC bearer, DPoP) and org
   resolution. Do NOT ask `InvokeModel`: an org admin that cannot call models can still export.
   Builder's call: a new layer, or a parameter on the existing one. The org comes only from
   `CallerContext` (the `paigasus-org` header or the API key's scope). No query parameter names an
   org.
2. Input. Validate before the authorization, so the audit row holds only valid ranges.
   `since < until`, and `until - since <= max_range_days`. An `until` later than now is set to
   now, and the response `until` shows the value that was used. Bad input → 400 with the
   OpenAI-style envelope and a clear message. The 400 message names the configured
   `max_range_days`. The read does not wait for real time: `read_bounded` stops at the stream's
   pending count (F3), so a recent `until` gives a short read, not a 60 s wait.
3. Authorization. `authorize_audited(caller, principal_prn, "ExportToolDecisions", org_prn,
   detail)` (5.1a). Deny → 403 (`AuthzDenied`). IAM unavailable or `UNIMPLEMENTED` → 503.
4. Concurrency. Take a permit of a semaphore with `max_concurrent` permits, with no wait. No
   permit → 429 with `Retry-After: 10`.
5. Read and export. `read_bounded` with `max_events` from config and `DEFAULT_MAX_LAG`, inside
   `timeout_secs`. Then `export()`.
6. Errors:
   - `ExportError::TooMany` or `ReaderError::TooMany` → 413, "The range holds more than
     <max_events> decisions. Choose a shorter range."
   - `ExportError::WrongOrg` → 500, and an `error!` log line with the two org ids. This means a
     defect, because the subject filter already selects the org (A1).
   - A NATS error or the timeout → 503. A timeout gives no partial trace: a trace with a hidden
     hole replays wrong.
   - No `[decision_log.export]` table → 503, "The decision trace export is not configured."
7. Success → 200, `application/json`:

```json
{
  "org": "<uuid>",
  "since": "<rfc3339>",
  "until": "<rfc3339>",
  "lines": 41822,
  "skipped": { "request-side": 40911, "no-principal": 3 },
  "summary": ["exported 41822 decisions …", "skipped 40914: …"],
  "warnings": ["WARNING: the trace holds no tool arguments and no tool results. …"],
  "trace": "<the trace lines, each ends with \\n>"
}
```

`skipped` keys are `SkipReason::as_str()`. Builder's call: the exact field names, if the builder
keeps this shape (the counts, the summary lines, the warnings, the trace).

Memory budget (A3). At the limit one export holds the raw messages (up to `2 × max_events`), the
decoded records, the lines, and the JSON body. Drop the raw bytes after the decode and the
records after the encode, so the peak is about two copies. The plan must measure the size of one
typical event and one typical line in a test, and write the peak per export into the config doc
comment. If one export at 100 000 lines peaks above 256 MB, lower the default `max_events` until
it does not, and say so in the PR. `max_concurrent` × that peak is the bound for the process.

Every response carries the existing correlation headers. Add a metric for exports by outcome
(`ok`, `denied`, `too_many`, `busy`, `unavailable`, `wrong_org`), in the style of the existing
gateway metrics. Add a log line per export with the org, the range, the line count and the
duration. The log line must not hold trace content.

### 5.6 Console: the BFF route `POST /gateway/api/decision-trace`

- File `ts/apps/gateway-console/app/api/decision-trace/route.ts`, with its logic in
  `lib/decision-trace-route.ts`, the same split as the chat route (F7).
- Body (zod): `{ org, since, until, principal?, apiKey? }`. Bad body → 400.
- No session → 401 with the same error shape as the chat route. The route is public in
  `proxy.ts`, the same as `/api/chat`.
- The route calls the gateway with the session access token as the bearer, the org as the
  `paigasus-org` header, and the correlation id. It returns the gateway JSON as it is on 200. It
  maps an error to the console error shape, as `chat-route.ts` does.
- The gateway call is a small client in the console's `lib/`, not in `@paigasus/sdk` (D6).
- Body size limit for the response: none in the route. The gateway limit bounds it.

### 5.7 Console: the page `orgs/[org]/decision-trace`

- A server component page plus one client form component. Add a nav entry next to the playground.
- The page uses `mayI(ExportToolDecisions)` to hide the form from other users. This is cosmetic
  only (A4). A 403 from the API shows "You do not have permission to export the decision trace
  of this org."
- The form: From and To (UTC), Principal and API key (optional). The page shows no limit numbers
  before the export, because config can change them. The 400 and 413 messages from the gateway
  name the configured limit, and the page shows those messages.
- `[org]` in the URL is the org UUID (the console uses UUIDs in URLs, `orgs/[org]/load.ts:3`).
  The BFF sends that UUID as the `paigasus-org` header, which takes a UUID only
  (`parse_org_uuid`, `domain/mod.rs:100`).
- On success the browser saves `decision-trace-<org-uuid>-<since>-<until>.jsonl` through a Blob,
  with `since` and `until` as `YYYYMMDDTHHMMSSZ`,
  automatically. The page shows the line count, the skipped counts, and every warning from the
  response. A "Save again" button saves the same Blob again.
- 413 → "Too many decisions. Choose a shorter range." 429 → "An export is already running. Try
  again in a few seconds." 503 → the gateway message.
- An empty range is a success with 0 lines and an empty file.

```
 Decision trace export                         org: acme
 ─────────────────────────────────────────────────────────
 From (UTC) [2026-11-01 00:00]   To (UTC) [2026-11-08 00:00]
 Principal (optional) [________]  API key (optional) [____]
                                       [ Export trace ]
 ─────────────────────────────────────────────────────────
 ✔ 41,822 lines exported   decision-trace-<org-uuid>-20261101T000000Z-20261108T000000Z.jsonl
   Skipped: request-side 40,911 · no principal 3
 ⚠ WARNING: the trace holds no tool arguments and no tool results. …
 ⚠ WARNING: Dogwood 1.2 checks each replayed call against …
                                        [ Save again ]
```

## 6. Tests

- IAM: the role-matrix rows of 5.1, and the revision and hash test.
- IAM `AuthorizeAudited`: one row on allow, one row on deny (not two), a cached allow still writes
  a row, a non-self `principal_prn` is refused, a non-audited action is refused, each `detail`
  limit, and an audit write failure gives `UNAVAILABLE` and no allow.
- Rust unit: the warnings list for each audience; the CLI report text does not change; the
  config validation of 5.4.
- Rust HTTP: with a fake IAM and a fake reader port, each outcome of 5.5 (200, 400, 403, 413,
  429, 503, and 500 for `WrongOrg`), and a test that proves the route does not ask `InvokeModel`.
  A test that proves an org in a query parameter has no effect.
- Rust integration (Docker NATS, the existing decision-log test setup): two orgs publish; an
  export of org A holds only org A lines.
- TS unit: the BFF route (each status, the bearer and org header), the form states, the file name.
- TS e2e: optional, builder's call. A fake gateway in the existing playground harness is enough.

## 7. Decisions

| # | Decision | By |
|---|---|---|
| D1 | A new IAM read action `ExportToolDecisions`, held by `org_admin` (and `platform_admin`). No new role. | Sven |
| D2 | The gateway returns JSON `{summary, trace}`; the page shows the warnings and saves the file. | Sven |
| D3 | No paging. A size limit (`max_events`, 100 000) and a range limit (30 days); over the limit → 413. | my call, Sven agreed in playback |
| D4 | The API is in the gateway. | my call |
| D5 | The org comes only from the caller context; `WrongOrg` → 500 and an error log. | my call |
| D6 | The gateway client is console-local, not in `@paigasus/sdk`. | my call, Sven agreed in playback |
| D7 | A concurrency limit (`max_concurrent`, 2) with 429. | my call |
| D8 | The route does not ask `InvokeModel`. | my call |
| D9 | The warning text takes CLI or console field names; the CLI text does not change. | my call |
| D10 | A future `until` is set to now; a timeout gives 503 and no partial trace. | my call (builder check) |
| D11 | API keys can export; IAM decides on the service account PRN. | my call (builder check) |
| D12 | The filters use the CLI parse code; a bad value gives 400. | my call (builder check) |
| D13 | The page shows no limit numbers up front; the error messages name the configured limit. | my call (builder check); replaces the limit line in the playback sketch |
| D14 | The file name uses the org UUID, not a slug. | my call (builder check) |
| D16 | Each export makes an IAM audit row. | Sven |
| D17 | Through a new self-only `AuthorizeAudited` RPC that decides and audits in one call (option P), not a service write RPC (Q). | Sven |
| D18 | `AuthorizeAudited` fails closed when the audit write fails. | my call |
| D15 | A peak memory budget of 256 MB per export; lower `max_events` if a measurement exceeds it. | my call (builder check) |

## 8. Left to the builder

The exact Rust types (5.2, 5.3), the layer shape (5.5 step 1), the NATS connection life (5.3), the
JSON field names (5.5), the validation messages (5.4), and whether an e2e test is added (6).
