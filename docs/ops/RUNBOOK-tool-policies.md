# RUNBOOK: tool policies and the gateway service identity (SMA-775)

This runbook is for the platform operator. It explains how to give the AI Gateway an IAM identity
that can fetch the compiled tool policies. It also explains what the gateway does when IAM is down.
The tenant side is in [`docs/tool-policies/tenant-guide.md`](../tool-policies/tenant-guide.md).

The gateway has no caller when it fetches policies. A NATS event or a refresh timer starts the
fetch. So the gateway needs its own credential. It sends this credential on the two fetch calls
(`GetCompiledToolPolicies` and `GetCompiledFloorPolicies`) and on no other call. The per-request
`IsAuthorized` call keeps the credential of the caller.

## 1. Provision the gateway identity

Make all calls as a `platform_admin`. Send each HTTP call with `Authorization: Bearer <key>`. Do the
steps in this order. Each step shows the HTTP route and the gRPC method.

1. **Make the operator-owned organization.** `POST /v1/organizations` (`CreateOrganization`).
   The body is `{"slug": "paigasus-platform", "name": "Paigasus Platform"}`. No tenant uses this
   organization. Keep the `prn` of the organization from the response.
2. **Make the service account.** `POST /v1/service-accounts` (`CreateServiceAccount`).
   The body is `{"owner_prn": "<the organization PRN>", "name": "paigasus-gateway"}`. Keep the
   `prn` and the UUID of the account from the response.
3. **Issue an API key.** `POST /v1/service-accounts/{sa}/api-keys` (`IssueApiKey`), where `{sa}` is
   the UUID of the account. Set `scope_prn` to the PRN of the platform organization. Leave
   `scope_actions` and `scope_roles` empty. Check `api_keys.default_expiry_days` in the IAM
   config. If it is set, the key expires, and the gateway fetch fails after that date. Put the
   expiry date in the rotation plan. The key scope does not limit the
   fetch. The Root grant in step 4 does. Store the `token` from the response at once. IAM shows it
   one time only.
4. **Grant the reader role at Root.** `POST /v1/authz/role-grants` (`GrantRole`). The body is
   `{"principal_prn": "<the service account PRN>", "role_key": "tool_policy_reader",
   "scope_prn": "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000"}`.
   The role holds three actions: `ReadCompiledToolPolicies`, `ReadMcpServers` and `ReadModelRoutes`.
5. **Mount the key and configure the gateway.** Write the token to a file with mode `0400`. Mount
   the file into the gateway. Set `iam.service_credential_file` to the path of the file. Set
   `tool_policy.source = { kind = "iam" }`. See section 2.
6. **Check.** Use the new key.
   - `GET /v1/compiled-tool-policy-floor` must answer 200. An empty floor gives an empty set.
   - `GET /v1/organizations/{id}/tool-policy-set` must answer 403.
   If the second call answers 200, the account holds a role that it must not hold. Find the grant
   with `GET /v1/authz/role-grants` and revoke it.

Do not give this account any other role. Do not archive the platform organization. Archive of the
organization archives the account.

## 2. Gateway configuration

```toml
[iam]
service_credential_file = "/run/secrets/paigasus-gateway-iam-key"
# call_timeout_ms = 2000   # Optional. 100 to 30000. The time limit of one authentication or
                           # authorization call. The policy fetches use tool_policy.load_timeout_ms
                           # and take only the connect and handshake limits from this key.

[tool_interception]
enabled = true   # Tool policies need tool interception.

[tool_policy]
enabled = true
on_policy_unavailable = "closed"   # "open" or "closed". Required.
source = { kind = "iam" }
```

The gateway refuses to start in these cases.

- `tool_policy.enabled = true` with `tool_interception.enabled = false` or with no
  `[tool_interception]` table.
- `kind = "iam"` with no `iam.service_credential_file`.
- A `service_credential_file` that is empty or has leading or trailing white space.
- A `[[tool_policy.org]]` entry with `kind = "iam"`. IAM holds the mode and the fail mode of each
  organization, so an entry would look as if it applied. Remove the entries.

`tool_policy.refresh_secs` (default 30) and `tool_policy.max_stale_secs` (default 300) set the
refresh timer and the age limit of a loaded set. The NATS subscription (`[iam_events.nats]`; the
deprecated alias is `[tool_policy.nats]`, SMA-986) makes the gateway fetch a changed set at
once. The event only tells the gateway to fetch again. The gateway never takes mode values from
the event.

The IAM setting `[tool_policies] max_mcp_servers` (default 50) limits the MCP servers of an
organization. See "The MCP server registry" in section 9.

## 3. Rotation

1. Issue a new key for the same account (step 3 above).
2. Write the new token to the credential file of every gateway replica. Record the time.
3. On every replica, make sure that the file holds the new token. Compare a hash of the file content
   with a hash of the new token, for example with `sha256sum`. Remove the white space at both ends
   first, because the gateway does the same. Do not print the token. A mounted secret
   can reach each replica at a different time.
4. On every replica, confirm a good fetch with the new token. Read the metrics of each replica
   separately. Do not add them across replicas. Use only a full refresh interval
   (`tool_policy.refresh_secs`) that starts at least one refresh interval after step 3. In that
   interval, all of these must be true:

   - `gateway_tool_policy_cache_loads_total{result="ok"}` increases.
   - `gateway_tool_policy_refresh_errors_total` does not increase.
   - `gateway_tool_policy_cache_loads_total{result="source_error"}` does not increase.
   - The log has no `tool-policy source failed` line. A bad token gives this line, and its
     field `kind` is `io`. The line does not show the IAM status.

   The gateway fetches only the sets that it has loaded. A replica that has served no request since
   it started has no set, so it makes no fetch and the counter stays the same. Send one model
   request through that replica, then look again. A fetch that started before step 3 can end in
   the interval with the old token. The wait of one refresh interval stops this, unless a fetch
   hangs for longer than that wait.
5. Revoke the old key only when step 4 is true on every replica:
   `DELETE /v1/service-accounts/{sa}/api-keys/{id}` (`RevokeApiKey`). If a replica fails step 4,
   keep the old key. Write the old token back to the file of that replica, and find the cause.

No restart is needed. The gateway reads the file again on every fetch. The file must be 4 KiB (4096
bytes) or smaller. The gateway trims white space at both ends. A file that is empty, too large or
not valid text makes the fetch fail with a short message. The message never holds the key. Never log
the key or the file content.

## 4. When IAM is down

The gateway keeps the last loaded sets and settings. With no NATS event, a loaded set stays in use
until `max_stale_secs` after its load, also when a refresh fails. An event makes the gateway load
each set again. If that load fails, the fail mode that applies to the set decides. Under `closed`,
an event makes a loaded set unusable until the next good load. Under `open`, the last good set
serves up to `max_stale_secs` after its load. After that, or when no set was ever loaded, the
gateway uses the fail mode.

- **The floor is unavailable.** The global `tool_policy.on_policy_unavailable` decides. `closed`
  blocks every call. `open` allows the call and reports it. The tenant fail mode never decides
  this case, in every tenant mode.
- **The tenant set is unavailable, and the gateway knows the settings of the organization.** The
  last known mode and `fail_mode` of that organization decide.
- **The gateway never loaded the organization.** The gateway uses mode `enforce` with the global
  `on_policy_unavailable`.

Watch the metric `gateway_tool_policy_cache_loads_total`. Its results are `ok`, `source_error`,
`compile_error` and `timeout`. The label `result="source_error"` has two causes:

- A fetch from IAM failed. The gateway logs `tool-policy source failed` with the field `kind`
  set to `not_found`, `io` or `malformed`. A wrong or revoked key looks the same as an IAM
  outage (`kind="io"`). Check the key first.
- IAM answered, but the gateway refused the tenant set because it holds a history rule
  (section 5). The gateway logs `tool-policy source refused the tenant set` with
  `kind="refused"` and the organization in the field `key`. This occurs on every load of that set
  while the organization is in mode `log_only` or `enforce`. In mode `off`, the gateway does not
  refuse the set.

Before you look at IAM or the key, read the field `kind` of the log line. If it is `refused`, IAM
is healthy. Do the steps in section 5 for that organization.

## 5. History rules

A history rule is a policy with a temporal block, for example `count_within` or `sum_within`. Two
settings control it, and they control different things. The gateway evaluates the history
conditions only when it has the `[tool_history]` table (section 10). The IAM setting
`tool_policies.history_conditions` controls only whether IAM accepts a save with a condition. With
the setting `false`, IAM refuses each such save (reason 62 `tool-policy-history-unsupported`). The
setting does not remove a set that is already stored: the gateway still evaluates a stored history
rule while the setting is `false`. The chart value is
`zones.iam.backend.toolPolicies.historyConditions`, and its default is `false`.

Turn the rules on in this order. First configure the gateway and restart it. Then set the IAM
setting. Turn the rules off in the opposite order. First set the IAM setting to `false`. Wait until
every in-flight save has finished. Then change the gateway, for example a rollback from SMA-753 PR 2
to PR 1. Section 10, "Gateway rollback", gives the full procedure.

A denied call counts in the history. The gateway keeps the event of a blocked call with the verdict
`denied`. So a rule such as `count_within(...) >= N` or a `sum_within` counts the blocked calls too.
A client that retries a blocked call raises its own count each time.

Where history rules are on, a session-scoped history rule does not count across MCP `2026-07-28`
requests. Each modern request has its own random history session, so a call and its retry fall into
two history sessions. SMA-1025 tracks a fix. With `modern_enabled = false`, the gateway refuses the
modern era (section 10), and an `auto` client uses the legacy era. There, `Mcp-Session-Id` keys the history session, where the
server issues one.

A call whose arguments are free text, or whose value has the wrong type, makes a dependent slot
missing. The same is true for arguments that the gateway cannot parse. This lasts for up to 24
hours, in the histories of that call. A missing slot fails closed. Only the session, the principal
or the key of that client is affected. Section 10, "Known limits", gives more detail.

A gateway without a `[tool_history]` table, and a gateway of SMA-753 PR 1, load a stored set that
holds a history rule. They use the policy text and the catalog, but they do not fill the history
slots. A policy that reads a slot then has an evaluation error. An errored `forbid` denies the call. An errored `permit` does not
allow the call. So only the history rules fail closed. The other policies of the set work as
usual. A floor history rule denies its calls in every mode, for every tenant. A tenant history
rule follows the tenant mode: `enforce` blocks the call, `log_only` records the block and does not
block, and `off` does not use the set.

A gateway build older than SMA-753 PR 1 refuses such a set. The floor and a tenant set are
refused in different ways. That build treats a floor with a history rule as malformed, so the
floor is unavailable. Under a global `closed`, such a floor blocks every call of every tenant.
That build does not treat a tenant set with a history rule as malformed. It treats the answer as
refused, and the settings of that organization from IAM in the same answer still decide. In mode
`off`, it does not use the set, so the set blocks no call. In mode `log_only`, it records the set
as unavailable and does not block the call. In mode `enforce`, the tenant `fail_mode` decides.
The global `on_policy_unavailable` does not decide this case. The floor applies in every mode.

A set saved before this change can hold such a rule. Do these steps.

1. Read the floor (`GET /v1/tool-policy-floor`) and the set of each tenant
   (`GET /v1/organizations/{id}/tool-policy-set`).
2. Save each set that has a temporal block again, as a condition-free set. Section 10, "Gateway
   rollback", gives the definition of condition-free.

While the IAM setting is `false` and the stored set still has a history rule, that tenant cannot
write its tool catalog. A catalog write compiles the stored set again, and the setting refuses the
condition. The write is refused with `tool-catalog-breaks-policy`, and the message names
`tool-policy-history-unsupported`. With the setting `true`, the catalog write works again.

## 6. Concurrent first enables

Two admins can enable tool policies for one organization at the same time. One request gets a
version conflict (HTTP 409, gRPC `ABORTED`, `tool-policy-version-conflict`). IAM writes nothing for
that request. The change of the other request is saved. The client reads the settings and sends its
request again if it still needs a change. The retry succeeds. This is not a fault.

## 7. Rollback

Do not roll back IAM to a release before this one after the first enable of any organization.
The first enable saves a version with `origin = starter`. An older IAM reads that origin as
`corrupt`, so `GetToolPolicySet` and every catalog write fail for each enabled organization.

The re-compile job (section 9) adds two more origins, `recompile` and `accept`. It also adds two
statuses, `held` and `discarded`. An older IAM reads a live version with the origin `recompile` or
`accept` as `corrupt`. The effect is the same as for `starter`.

The `down` step of the migration `m0015_tool_policy_held_versions` does two deletions.

1. It deletes every held or discarded row with a version above the live version of its set.
   An older IAM numbers a save `live_version + 1`. A row above the live version holds that number,
   and every save of the set would fail.
2. It deletes every row that has no compiled output. These are the held rows of a failed compile.

So a rollback loses each pending proposal. The job makes them again after the next upgrade.

For a gateway rollback, or a removal of `[tool_history]`, when sets hold history rules, read section 10,
"Gateway rollback".

### Rollback of a compiler change

This case is a rollback between two releases that both have the re-compile job, from compiler
generation G+1 back to G. The same applies to a schema revision. The `down` step of the migration
does not run.

- The job reads the largest generation and schema revision over every stored row of every status:
  live, superseded, held and discarded. The rows that G+1 wrote stay. So every run on a G replica,
  at boot and on request, returns `older_replica` and writes nothing. This continues until a
  release with generation G+1 or higher ships again.
- A set with a live version at G+1 is stale for a G replica. Each catalog write of that
  organization is refused with `tool-policy-recompile-pending`. An admin saves the set to clear
  it: a save compiles again at G and makes a new live version.
- An accept of a held row from G+1 that has an output returns `tool-policy-version-conflict`,
  because the generation of the row is not the running generation. Discard the row, or wait for the next upgrade.

## 8. Not done yet

The Helm chart does not mount the credential file. It does not set `iam.service_credential_file`.
Until a later change adds this, mount the file and set the key by your own means.

## 9. Compiler or schema changes

A new compiler generation or a new tool schema revision makes the live sets stale. A stale set is
a live version that an older compiler or schema made. The re-compile job compiles each stale set
again. IAM changes a live set by itself only when the new output is the same.

### When the job runs

- Each IAM replica starts the job in the background at boot, after the migration. The job does not
  delay readiness. An error does not stop IAM.
- An operator can start the job with `POST /v1/tool-policy-recompile` (gRPC
  `RunToolPolicyRecompile`). The caller needs the action `ManageToolPolicyRecompile` at Root. The
  `platform_admin` role has it.
- One run at a time: the job takes a database advisory lock. A second run gets the status
  "already running" and compiles nothing.
- If a replica finds a stored row with a newer generation or schema revision, it is an older
  replica. It writes nothing and logs a warning. So during a rolling deploy the older replicas do
  not run the job.
- A run on request can last longer than the 30 s request timeout of IAM when many sets are stale.
  The caller then gets a timeout. The job continues in the background and finishes. Read the
  results with `GET /v1/held-tool-policy-versions` and in the IAM log. At a shutdown of the
  replica, the job stops between two sets, and the replica waits for it to release the lock
  before it exits. The replica waits a maximum of 30 s after the shutdown signal, below the 45 s
  `terminationGracePeriodSeconds`. This limit covers all of the shutdown: the servers, the boot
  run and the runs on request. At the limit, the replica logs one warning that names what is
  still open, and exits. Postgres releases the advisory lock when the connection closes.
  A set whose transaction did not commit rolls back. The deadline can also end during a commit.
  Then PostgreSQL can commit the set before IAM gets the reply. The new live version, the audit
  entry and the outbox event stay, and the task reports no result. Do not assume a rollback.
  After a shutdown timeout warning, check the stored state. List the held versions with
  `GET /v1/held-tool-policy-versions`, or start the job again with
  `POST /v1/tool-policy-recompile`. A new run is safe, because the job is idempotent.
- After a rolling deploy that changes the compiler generation or the schema revision, do one more
  step. When every replica runs the new release, start the job one more time with
  `POST /v1/tool-policy-recompile`. The reason follows. The new replicas run the job at boot, but
  the old replicas continue to serve until the rollout ends. A save or a catalog write on an old
  replica after that boot run writes a live version at the old generation. No later run picks up
  that version until a replica starts again or an operator starts the job. Until then, each
  catalog write of that organization is refused with `tool-policy-recompile-pending`.

### The run response

`POST /v1/tool-policy-recompile` and gRPC `RunToolPolicyRecompile` wait for the run and return
two fields.

- `status` is the result of the run. The gRPC values are in the enum `RecompileRunStatus`. The
  HTTP JSON uses the short name.

  | gRPC `status` | HTTP `status` | Meaning |
  |---|---|---|
  | `RECOMPILE_RUN_STATUS_RAN` | `ran` | The job ran. `results` has one row for each stale set. |
  | `RECOMPILE_RUN_STATUS_ALREADY_RUNNING` | `already_running` | Another run has the lock. This run compiled nothing. `results` is empty. |
  | `RECOMPILE_RUN_STATUS_OLDER_REPLICA` | `older_replica` | A stored row is newer than this replica. This run wrote nothing. `results` is empty. |

  IAM never sends `RECOMPILE_RUN_STATUS_UNSPECIFIED`.
- `results` has one row for each stale set, in the order of the job: the floor first, then the
  tenants by organization UUID. Each row has these fields.

  | Field | Meaning |
  |---|---|
  | `kind` | `TOOL_POLICY_SET_KIND_FLOOR` or `TOOL_POLICY_SET_KIND_TENANT`. The HTTP JSON uses `floor` or `tenant`. |
  | `org_id` | The organization UUID. It is empty for the floor. |
  | `base_version` | The live version that the job compiled again. |
  | `outcome` | The result of the set, from the enum `RecompileOutcome`, for example `RECOMPILE_OUTCOME_HELD_DIFFERENT`. The HTTP JSON uses the same name. |
  | `version` | The new live version (`IDENTICAL`) or the new held version (`HELD_DIFFERENT`, `HELD_FAILED`). It is 0 for the other outcomes. |

  `RECOMPILE_OUTCOME_ALREADY_PROPOSED` means that a held or discarded row already exists for this
  live version and these compiler values. The job wrote nothing, and the metric does not count it.
  The other outcomes are the `result` values of the metric in the next section.

### The results

The job counts one result for each set in the metric `iam_tool_policy_recompile_results_total`.
The label is `result`.

| `result` | Meaning | Action |
|---|---|---|
| `identical` | The new compile gives the same output. The job made a new live version with `origin = recompile`. | None. |
| `held_different` | The output is different. The job made a held version. The old version stays live. | An admin accepts or discards it. |
| `held_failed` | The compile rejected the set. The job made a held version with no output. | An admin fixes and saves the set, or discards the row. |
| `conflict` | The set changed after the job read it, or the organization is gone. The job wrote nothing. | None. The next run reads the set again. |
| `error` | The compiler was busy or unavailable, or a read or write of this set failed. For example, a compiled value does not decode. The job wrote nothing and logged a warning that names the set. | Make the compiler healthy. Then run the job again. |

A non-zero `held_different` or `held_failed` needs an admin. An `error` result needs a second run
after the compiler is healthy. The job continues with the next set after an `error`.

### Held versions

A held version is a proposal. The gateway never reads it. The live set keeps working.

1. List the held versions. `GET /v1/held-tool-policy-versions` lists every set, the floor included.
   It needs `ManageToolPolicyRecompile` at Root. A tenant admin lists its own with
   `GET /v1/organizations/{id}/held-tool-policy-versions` (gRPC `ListHeldToolPolicyVersions`).
2. Read the `report` of the row. It has the `result` and the difference of the policies,
   conditions and schema names. A failed row has the `rejections` and no `compiled` output.
3. Accept or discard the row. Use
   `POST /v1/organizations/{id}/held-tool-policy-versions/{version}/accept` or `.../discard`. For
   the floor use `POST /v1/tool-policy-floor/held-versions/{version}/accept` or `.../discard`.
   The gRPC methods are `AcceptHeldToolPolicyVersion` and `DiscardHeldToolPolicyVersion`.
   A floor row needs `ManageToolPolicyFloor`. A tenant row needs `ManageToolPolicies`.

An accept makes the stored output the next live version with `origin = accept`. It runs no
compile. These errors are possible:

- `tool-policy-version-conflict` (409): the held row is stale. The live version, the compiler
  generation, the schema revision or the catalog revision is not the same as when the job made the row.
- `tool-policy-held-not-acceptable` (reason 63, 409): the row is a failed compile and has no output.
  Fix the source, save the set, or discard the row.
- `tool-policy-version-not-found`: another request already discarded or replaced the row.

IAM publishes no event for a held version. A save or an accept of any live version of a set
discards its held row.

After a discard, the set stays at the old generation. A catalog write of that organization is
refused with `tool-policy-recompile-pending` until the set is saved again. This error also appears
while the set stays stale. The job does not make the same proposal again for
the same live version and the same compiler values. A new compiler generation, a new schema
revision or a new live version allows a new proposal.

A set that holds a history rule (section 5) is held as failed. Remove the temporal block and save
the set.

### Rolling deploy and mixed replicas

While replicas of the release before this one and of this release run together, an older replica
returns `Internal` (HTTP 500) on every write to a set that has a held row, or a discarded row with
a number above the live version. It also reads a live row with the origin `recompile` or `accept`
as `corrupt`. Both stop when the older replicas are gone. If a newer replica writes a set while
the job of an older replica runs, that job skips the set and logs it.

A rolling deploy between two releases of this feature, from compiler generation G to G+1, has two
more effects.

- During the rollout, an old replica answers `tool-policy-recompile-pending` on a catalog write
  for a set that the new job already moved to G+1. The old replica reads G+1 as stale. This stops
  when the rollout ends.
- A save or a catalog write on an old replica writes a live version at G. The boot runs of the new
  replicas do not see it if they ran before the write. When every replica runs the new release,
  start the job one more time with `POST /v1/tool-policy-recompile` (see "When the job runs").

The first rollout of this release must finish before any compiler or schema change ships. No
change of the Dogwood version and no change of the compiler output may merge without a bump of
`COMPILER_GENERATION`. The golden test enforces this.

### The detector release: generation 3 and schema revision 2 (SMA-855)

This release changes the compiler generation from 2 to 3 and the tool schema revision from 1 to 2
in one release. The new schema adds two attributes: `context.max_severity` and
`context.call.hosts`. It removes or changes no attribute.

- Before you deploy the gateway, find the live sets that compare the whole `context.call` record
  with a value:

  ```sql
  SELECT kind, org_id, version
  FROM tool_policy_set_version
  WHERE status = 'live'
    AND (source ~ 'context\.call\s*[!=]='
      OR source ~ '[!=]=\s*context\.call([^.[:alnum:]_]|$)');
  ```

  The new gateway adds `hosts` to `context.call`. So a comparison such as
  `context.call == {"declared": "yes"}` is false for every call after the gateway deploy. If that
  comparison is the only permit that matches a call, the call is denied in mode `enforce`. IAM
  cannot prevent this, because the gateway fills the record. The organization must change each
  such comparison to `context.call.declared == "yes"` before you deploy the gateway. The query
  does not find every form (for example `context["call"]`), so also read the sets of the
  organizations that use mode `enforce`.
- Deploy the gateway first, then IAM. A gateway of an older release does not fill the two
  attributes. A tenant `forbid` that reads them then errors and denies the call. That is fail
  closed, but it blocks calls.
- The job compares the old and the new output with an additive rule. The policy text and the
  conditions must be the same, and the new schema may only add attributes to Record types. So one
  boot run re-compiles every live set that still compiles to an identical live version at
  generation 3 and revision 2, when the write of that version succeeds. For these sets it writes
  no held row, and no admin action is necessary. An `error` result writes nothing, so its set
  stays stale. A `conflict` result also writes nothing: the set changed after the job read it, or
  the organization is gone. If `iam_tool_policy_recompile_results_total` shows an `error` or a
  `conflict`, start the job again with `POST /v1/tool-policy-recompile` (after the compiler is
  healthy, see "The results"). The new run compiles each set that is still stale. A set that
  holds a history rule does not compile (section 5): the job holds it as
  `held_failed`, and its catalog writes stay refused with `tool-policy-recompile-pending`. A
  non-zero `held_failed` in the metric `iam_tool_policy_recompile_results_total` shows that this
  occurred, but the metric does not name the set. A later run returns `ALREADY_PROPOSED` for a set
  that is already held. So find the held sets with `GET /v1/held-tool-policy-versions` and read
  their reports (see "Held versions"). For each set that a history rule stops, do the steps of
  section 5.
- Each set that compiles and is written gets a new live version. So every gateway reloads every
  such organization at about the same time.
- Until the job reaches a set, a catalog write on that set is refused with
  `tool-policy-recompile-pending`, as on every bump.
- After the rollout, start the job one more time with `POST /v1/tool-policy-recompile`, as
  "When the job runs" says.
- Before you roll back IAM or the gateway, find the live sets that read the new attributes:

  ```sql
  SELECT kind, org_id, version
  FROM tool_policy_set_version
  WHERE status = 'live'
    AND (source LIKE '%max_severity%' OR source LIKE '%hosts%');
  ```

  Each row is a set that fails closed on a gateway without the attributes. An IAM at revision 1
  refuses to compile it. The organization must change the set first. The query also finds other
  text that holds `hosts`, so read each row before you act.
- An IAM rollback after this release makes every set stale for the older IAM. Its job returns
  `older_replica` and writes nothing, and every catalog write is refused with
  `tool-policy-recompile-pending` until an admin saves the set (see "Rollback of a compiler
  change"). Roll back IAM first, then the gateway.

### The MCP release: generation 4 and schema revision 3 (SMA-926)

This release changes the compiler generation from 3 to 4 and the tool schema revision from 2 to 3.
The new schema adds one attribute: `context.request.key`. It is a `String` and it is required. It
holds the ID of the API key, or the empty string for an OIDC caller. The change removes or changes
no attribute, so the re-compile job treats it as additive. The starter policy revision is now 12.

- Deploy the gateway of this release first, then IAM. A new gateway with an old IAM sends a key
  that no policy reads. A new IAM with an old gateway accepts tenant policies that read
  `context.request.key`. The old gateway does not send the key. Such a policy then errors. An
  errored `forbid` denies the call, and an errored `permit` does not match. The decision engine
  does not check the context against the schema, so only the tenants with such a policy are
  affected.
- On boot, IAM compiles the stale sets again. Read "When the job runs" and "The results" for the
  steps. After the rollout, start the job one more time with `POST /v1/tool-policy-recompile`.
- A set that holds a history rule does not compile. Do the steps of section 5 for it.
- The deploy order is the gateway first, then IAM. The rollback order is the opposite: IAM first,
  then the gateway. The rule in the detector release about an older IAM is also true here.
- Before you roll back the gateway or IAM, find the live sets that read the new attribute:

  ```sql
  SELECT kind, org_id, version
  FROM tool_policy_set_version
  WHERE status = 'live'
    AND source LIKE '%request%'
    AND source LIKE '%key%';
  ```

  The query does not look for the exact text `request.key`. A policy can also write
  `context.request . key` or `context.request["key"]`, and these read the same attribute. Each set
  that reads the key is a set that fails on a gateway that does not send the key. An IAM at
  revision 2 refuses to compile it. The organization must change the set first. The query also
  finds many sets that do not read the key, for example a set with `request` and `key` in other
  text. Read each row before you act.
- Before you roll back IAM to a build older than this release, run the `down` step of the migration
  `m0020_mcp_server`. The `down` step drops the table `mcp_server`, so it deletes every registered
  MCP server. An older IAM does not know the applied migration. The migration library
  (sea-orm-migration 2.0.4) then refuses to boot it with the error
  `Migration file of version 'm0020_mcp_server' is missing`. Save the registry before you run the
  `down` step. Register the servers again after the next upgrade.

#### The MCP server registry

This release adds a registry of MCP servers for each organization. IAM stores it in the table
`mcp_server` (migration `m0020_mcp_server`). The rows go when the organization goes.

- The limit of servers for each organization is `max_mcp_servers` in the `[tool_policies]` table
  of the IAM configuration. The default is 50. The valid range is 1 to 1000. IAM refuses to start
  with a value outside the range. A write over the limit gets `mcp-server-limit-exceeded`
  (HTTP 409, gRPC `FAILED_PRECONDITION`).
- A write changes the registry with `PUT` or `DELETE` on
  `/v1/organizations/{id}/mcp-servers/{label}`. A read uses
  `GET /v1/organizations/{id}/mcp-servers`. The gRPC calls are `PutMcpServer`, `DeleteMcpServer`
  and `ListMcpServers`. A `PUT` makes or replaces the entry. A `PUT` with the same spelling of a label
  is an update. A label that differs from an existing label only in letter case gets
  `mcp-server-duplicate-label` (HTTP 409). A `DELETE` of an absent label
  returns `deleted = false` and writes nothing. An invalid label or URL gets HTTP 400.
- A URL uses `https` or `http`. It has no user information, no query and no fragment. It has at
  most 2048 bytes. IAM stores the parsed and normalised form. The audit log holds only
  `scheme://host[:port]`. The event holds no URL.
- The role `org_admin` can write and read the registry. The new system role `mcp_user` holds the
  action `InvokeMcpTool` (scopes organization, team and project). The role `gateway_user` does not
  hold it, so no existing key gets MCP access by this deploy. The gateway role `tool_policy_reader`
  can read the registry. `GetCompiledToolPolicies` then returns the enabled servers, sorted by
  label, to the gateway. A caller without this right, for example `agent_host`, gets an empty list.
- A change of the registry publishes the event `iam.policy.mcp_servers.changed`. The gateway
  clears its cache on each `iam.policy.>` event. The NATS subjects do not change.
- MCP tool names use a wider grammar than catalog names: `[A-Za-z0-9_.-]{1,128}`. `ImportTools` in
  the MCP format skips a name outside the grammar with the skip type `invalid_name`.

## 10. Tool history (SMA-753)

The tool history records each tool call and each tool result of a session. It also links each
request to a session. Since PR 2, a policy rule can read the history window (section 5). The
history also changes the policy input. With `[tool_history]` set, each response-side decision gets the findings
`mixed_sessions` and `forged_history` in `context.findings` when the request has them.
`context.session` then holds a real session id and turn. Before you turn the history on, check
each policy that reads `context.findings` or `context.session`. A rule that forbids on a finding
starts to block calls.

The history findings have the detector `kernel` (SMA-855). Their severities are: `forged_history`
`high`, `mixed_sessions` `medium` and `history_truncated` `low`. So a `forbid` on
`context.max_severity >= 3`, as in the starter policy, also blocks each call of a request with
`forged_history`.

### Configuration

Set the `[tool_history]` table. The gateway keeps the history only if the tool policy is on. If the
tool policy is off, the gateway logs one `info` line and does not use the history.

| Key | Meaning |
|---|---|
| `backend` | `memory` (default) or `redis`. |
| `redis_url` | Required for `redis`. Set it with `GATEWAY_TOOL_HISTORY__REDIS_URL`. Refused for `memory`. |
| `deadline` | The cumulative time budget of the latency-path store calls of one request (lookup, write, reserve). `settle` and `append` run off the latency path. Each has its own `deadline` timeout. So the total store time of one request can be more than `deadline`. Use `"<n>ms"` or `"<n>s"`. Default `"1s"`. |

The `deadline` must be shorter than `tool_interception.decide_timeout_secs`. The gateway refuses a
config where it is not.

Two more keys are in the same table.

| Key | Meaning |
|---|---|
| `digest_key` | The key that the gateway uses to store a string, bool or decimal argument value as a digest. Use at least 32 bytes. Optional. Environment: `GATEWAY_TOOL_HISTORY__DIGEST_KEY`. |
| `previous_digest_key` | The old key during a rotation. The gateway only reads with it. Optional. Environment: `GATEWAY_TOOL_HISTORY__PREVIOUS_DIGEST_KEY`. |

The key id is not a setting. The gateway derives it from the key bytes: the first 8 bytes of
`HMAC-SHA-256(key, "paigasus-history-kid")`, as lower-case hex. So two keys never share one id. The
gateway refuses a previous key that has the same id as the current key. A key never appears in a log
or in a `Debug` output.

With no `digest_key`, the gateway logs a warning at boot. It stores no string, bool or decimal
value. It still stores a `Long` value and an absent value. Every condition with a string, bool or
decimal literal then has a missing slot, with the reason `no_key`. A condition on a `Long` value
still works.

#### Rotate the key

Use two phases. The order matters.

1. Phase 1. On every replica, set the new key as `previous_digest_key`. Keep the current key as
   `digest_key`. Deploy, and wait until every replica runs the new config.
2. Phase 2. On every replica, swap the two keys. The new key becomes `digest_key`. The old key
   becomes `previous_digest_key`.
3. Keep the old key as `previous_digest_key` for 25 hours. This is the retention time of the
   history (`RETENTION_MS`). The 25 hours start when the last replica runs the phase 2 config, not
   when the first one does. A replica that still runs phase 1 writes events under the old key.
   After that time, remove the old key.

An event with a key id that no replica knows is an unknown event. A slot that reads it can be
missing. So a wrong order fails closed. It never allows a call that the rule should block.

A `previous_digest_key` without a `digest_key` fails the boot. So in phase 1, set the new key as
`previous_digest_key` only on a replica that already has a `digest_key`.

#### Failure rules

The next table shows what the gateway does when a slot has no value. A missing slot fails closed: a
`forbid` that reads it denies the call, and a `permit` that reads it does not allow the call. The
`reason` is the label of the metric `gateway_tool_history_slots_missing_total`.

| Case | Floor slots | Tenant part |
|---|---|---|
| No `[tool_history]` table | missing (`disabled`) | its slots are missing (`disabled`). The set is enforced. |
| Reserve error, deadline or budget skip | missing (`store`) | unavailable when it has a condition. The tenant `fail_mode` decides. |
| No session because the lookup failed | missing (`no_session`) | the same as a reserve error |
| A set is truncated or over a read limit | the slots that read it are missing (`truncated`) | the same |
| An unknown event | missing (`unknown`) | the same |
| `any_catalog_tool` with no known catalog | missing (`catalog`) | not possible: the tenant set has its catalog |
| No condition in either set | no effect on the decision | no effect |

When the tenant part is unavailable for one hold, the gateway decides that hold with the floor
only. Under a tenant `fail_mode = open`, every tenant policy is then only observed for that hold.
This includes a `forbid` that reads no slot, and it includes the caps. A store error can therefore
let a call pass that a tenant `forbid` would block. Under `closed`, every call of that hold is
blocked.

A missing floor slot denies the call in every mode, for every tenant. With the tenant mode `off`,
the gateway still links the request when the floor has a condition. So a floor history rule also
works for such a tenant. For a floor condition, the gateway uses the last known catalog of the
organization when the tenant set is unavailable or the mode is `off`. With no known catalog, the
slot is missing.

### Redis requirements

- Use a dedicated Redis instance or a dedicated logical database.
- Set `maxmemory-policy noeviction`. Every history key has a TTL. Any other policy can evict a
  history key. An evicting policy can remove any key of the history, an event body too.
- Since SMA-867, the sorted-set member holds the event body. A window read needs no `e:` key. The
  metric `gateway_tool_history_events_missing_total` counts a write that finds no old member or no
  event body (see "Metrics"). An expiry race causes a rare count. A cap trim also causes a count:
  it can remove a reserved event from one set before its append. A steady rise with no rise of
  `gateway_tool_history_events_trimmed_total{reason="cap"}` means eviction. Set `noeviction`.
- The history can share the limits Redis of SMA-677. Split them when the hold read time grows
  (see "Sizing").
- The history must NOT share the IAM Redis.
- Give the Redis ACL user of the gateway full access to the two history prefixes as a whole:
  `paigasus:gateway:history:v2:` and `paigasus:gateway:history:v1:`. Use one key pattern for each
  prefix, for example `~paigasus:gateway:history:v2:* ~paigasus:gateway:history:v1:*`. Allow every
  command that the history scripts use on these keys. Never write ACL rules for one key, one key
  kind or one access type inside these prefixes (for example `%R~paigasus:gateway:history:v2:e:*`).
  A script can get a denial after its first write. Two examples are an ACL rule that denies a
  command that the script uses (for example `-zpopmin`), and a denial on a key that the window read
  builds itself. The script then stops there. Redis does not roll back the earlier writes.
  The effect depends on the event:
  - A new event can get an `e:` key with no member in its sets and no `w` field. The next write
    of that event completes it. Until then, a history condition does not see the event.
  - A rewrite of an event that has `w` can stop between its `ZREM` of the old member and its
    `ZADD` of the new member. A later append then counts the member as missing and does not
    restore it. The history condition does not see the event in that set until the TTL of the
    set ends.
  - Both cases need an ACL configuration that this runbook does not support.

### A history key of the wrong type

Each history script checks the type of each key that it can write. It does this before its first
write (SMA-867). When a key exists with the wrong type, the script writes nothing and returns an
error. The error text starts with `PGSKEYTYPE`. It names the key, the type of the key and the
expected type, for example `PGSKEYTYPE paigasus:gateway:history:v2:h:<org>:s:<digest>:<digest> is a
string, not a zset`. A `d:` link is not checked, because its write replaces a key of any type.

You see these signs:

- The warning `tool history store call failed`, with `kind=server` and the error text in the field
  `detail`.
- An increase of `gateway_tool_history_store_errors_total{kind="server"}`. The label `op` is the
  call: `reserve`, `write`, `settle` or `append`.
- For a reserve error, the slots of the hold are missing with the reason `store` (see "Failure
  rules"). The floor slots fail closed. The tenant `fail_mode` decides for the tenant part.
- The error comes back on each call that writes the same key, until you remove the key.

Do these steps:

1. Read the key name from the field `detail`.
2. Make sure that the key starts with `paigasus:gateway:history:v2:` or
   `paigasus:gateway:history:v1:`. The gateway never writes a key of the wrong type there. Find the
   other program or person that wrote it, and stop that writer.
3. Run `TYPE <key>` to confirm the type. Then run `UNLINK <key>`.
4. The next call writes the key again with the correct type. The bad key held no history data of
   the gateway, so the removal loses no event.

A `code=WRONGTYPE` error with no key name has another source. It comes from a key that the window
read only reads: the `h:`, `x:` and `t:` keys of other tools. The check does not cover these keys.
Run `TYPE` on these history keys and delete the bad one. No partial event results.

A history mark (an `x:` key) that is not a number makes the window read fail closed. The error
text starts with `PGSKEYMARK` and names the key, and the call counts as a store error. Do not
delete the bad `x:` key. The key holds the boundary of an earlier truncation. If you delete it,
a read can look complete although the trim removed events. Do not set it to the bare current
time either. A trim can raise the mark between your choice of the time and your `SET`. A trim
on a replica with a slow clock can also write a score that is lower than an earlier trim.

Set the key to the current time plus the retention, in epoch milliseconds, with the TTL that the
gateway gives to history keys. The retention is `RETENTION_MS` (90000000 ms). The TTL is
`KEY_TTL_SECS` (`RETENTION_MS / 1000`, 90000 seconds). For example:

    SET <key> <now-ms + 90000000> EX 90000

No event inside the retention can have a later score. A concurrent trim cannot write a higher
value, so the race does no harm. Both statements need one condition: the clocks of all gateway
replicas, and the clock of the host where you run the `SET`, agree to much less than the
retention. Keep all of these hosts on NTP. A clock that is more than the retention ahead of the
others breaks the history windows, not only this repair.

The cost: every history condition that reads this set reads it as truncated, so it fails closed,
until the mark time is in the past. This is at most the retention, about 25 hours. A write that
meets a bad mark does the same: it sets the mark to the time of the script plus the retention.

### The memory backend

The `memory` backend is for development. It supports one replica only. A second replica does not
see the history of the first replica. The gateway logs a warning at boot. Use `redis` when more than
one replica runs.

### Boot checks

With `backend = "redis"` the gateway checks Redis at boot.

- A Redis that is down fails the boot. The error names the error kind only. It never shows the URL.
- A `maxmemory-policy` that can evict a history key fails the boot. The error names the policy.
- If `CONFIG GET` is not allowed, the gateway logs a warning and continues. Check the policy by hand.

### Sizing

Since SMA-867, each sorted-set member is the body text of the event. One history and tool pair
holds at most 10,000 events. The retention is 25 hours. The gateway removes older events at each
write.

The memory was measured with `history_memory_per_event` in `tests/perf.rs`. The test writes events
of one tool with one `amount` field of type Long. It used Redis 7.4 in Docker.

- A principal `h:` key with 1,000 events used 207,600 B. That is 207.6 B for each event. With 10
  events it used 3,088 B, or 308.8 B for each event, because of the fixed cost of the key.
- One `e:` key used 440 B.
- A member was 113 B. The `h:` key had the `skiplist` encoding for both sizes.

A member over `zset-max-listpack-value` (default 64 B) moves a sorted set from `listpack` to
`skiplist`. The body of an event is always over 64 B, so every `h:` key is a `skiplist`. This costs
most on small sets, for example the session sets.

For one event, use about 440 B for its `e:` key and about 208 B for each `h:` set that holds it.
Check these numbers for your field plans. A history with more fields has larger bodies. These
estimates are derived from the measurement. They are not measured sums.

Each hold reads its window of events from Redis. The cost of the read is linear in the number of
events in the window. The SMA-867 read does not read an `e:` key for each event, so it costs less
than before. Redis runs one hold read at a time. So the holds of concurrent requests wait for each
other. The time grows with the number of events and with the number of concurrent requests.

The design limit is a p99 of less than 15 ms for `gateway_tool_policy_overhead_seconds` (spec P15).
This build meets it. With a history of 1,000 events and 8 holds in flight, the measured p99 was
5.55 to 5.95 ms in 5 of 5 runs (SMA-867). The p50 was about 4.0 ms. The host was a development Mac,
with Redis in Docker Desktop. Before SMA-867, the p99 was 17.5 to 19.0 ms.

The read has limits. A request reads at most 64 entries, and at most 20,000 events in total. An
entry is one tool set of one scope. The every-tool set counts as one entry. When a read passes a
limit, the gateway reads no event. Every set of that hold comes back truncated, so every history
slot of the hold is missing, with the reason `truncated`. These slots fail closed. A history of 3
tools with 10,000 events each, read by an every-tool rule, passes the 20,000 event limit.

A read plan can need more than 64 entries. This occurs with many named tools, or with
`any_catalog_tool` rules in more than one scope. The gateway then moves conditions to the `Every`
set of a scope, in two steps. This is the fallback of spec SMA-867 § 6.5:

1. For each scope in the order session, principal, key, while the total is above 64, the gateway
   moves every `any_catalog_tool` condition of the scope to the `Every` set.
2. If the total is still above 64, the gateway moves every condition of each scope in the same
   order to its `Every` set. The total is then at most 64.

The fallback does not change the result of a condition. Its cost is more reads. A fallen-back
condition reads every tool of the history. It has these costs:

- An `Every` read can pass 20,000 events for a busy principal or key. Every set of the hold is then
  truncated, in all scopes.
- The mark of an `Every` set is the largest mark of all indexed tools. A cap trim of any tool in
  that scope makes every fallen-back condition of the scope truncated. A 257th tool does the same.
- A fallback moves conditions to the `Every` set, which holds every tool. So its mark and the
  20,000 event limit make these slots `Truncated` more often. This fails closed. It is a change in
  availability, not in correctness.
- The floor and the tenant conditions share one plan. A tenant rule can make floor slots fall back.
- The gateway logs one warning for each tenant compile that falls back. A tenant compile is a new
  policy version or a new floor. The warning has the fields `org` and `limit`.

The 15 ms limit excludes the wait time of the late stages (the webhook providers and the judge).
`gateway_tool_policy_detector_seconds{stage="webhook"}` measures the webhook time.
`gateway_tool_policy_detector_seconds{stage="judge"}` measures the judge time (section 12).

Watch the time of the hold read. When it grows, move the history to its own Redis instance. Do not
share it with the limits Redis. A long hold read on a shared instance delays the rate-limit calls.

### Metrics

Section 2.3 of `RUNBOOK-observability.md` lists the history metrics.

- `gateway_tool_history_store_errors_total`: store calls that failed.
- `gateway_tool_history_ids_capped_total`: ids that a request sent past the cap of 128 in one list.
- `gateway_tool_history_events_trimmed_total`: events that a write removed, by `retention` or `cap`.
- `gateway_tool_history_events_missing_total`: history event copies that a write could not find. It
  counts an append under a reserved id that finds no old member in a set. It also counts a settle
  whose event has no `e:` key. It has no label. A cap trim between a reserve and its append also
  counts. Before you diagnose eviction, look at `gateway_tool_history_events_trimmed_total{reason="cap"}`.
  A steady rise with no cap trims means that Redis evicts keys.
- `gateway_tool_history_slots_missing_total{part, reason}`: slots with no value in a decision.
  `part` is `floor` or `tenant`. `reason` is one of 8 values: `disabled` (no `[tool_history]`
  table), `store` (a reserve error, a deadline or a budget skip), `no_session` (the session lookup
  failed), `truncated` (a set over a read limit, or trimmed inside the window), `unknown` (an event
  value that the rule cannot read), `retention` (a window longer than the retention), `no_key` (no
  history key for a string, bool or decimal literal) and `catalog` (`any_catalog_tool` with no known
  catalog). The metric counts once for each call and slot. A hold that timed out counts nothing.
  Under a tenant `fail_mode = open`, every tenant policy is only observed for the hold of a missing
  tenant part, also a `forbid` with no slot. Under `closed`, every call of that hold is blocked.
  All 16 pairs start at 0.

### Before you deploy SMA-753 PR 1

A live set can already hold a history rule. SMA-774 (PR 478, merged 2026-11-16) saved compiled
sets with no history check. SMA-775 (PR 485, merged 2026-11-17) added the check, but it did not
change the rows that were already live. A gateway older than SMA-753 PR 1 refuses such a set. A
gateway of PR 1 or later loads it (section 5). So the deploy changes the decisions of each such organization:

- `enforce` with `fail_mode = open`: before the deploy, each call that the floor does not deny is
  observed. After the deploy, the other policies are enforced, and the calls that depend on a slot
  are blocked.
- `enforce` with `fail_mode = closed`: before the deploy, every call is blocked. After the deploy,
  only the calls that depend on a slot are blocked.
- A floor with a history rule: before the deploy, the floor is unavailable. After the deploy, the
  floor works, and its history forbids deny.

The outcomes above hold for PR 1, where the history slots stay missing. They also hold for PR 2
with history turned off.

With PR 2 and history turned on, the gateway evaluates the slots. The decision then follows the
condition. For example, a floor forbid with `count_within(...) >= 2` does not deny the first call
when the count is 1.

Do these steps before you deploy PR 1, or PR 2, to a gateway older than PR 1.

1. Read the floor (`GET /v1/tool-policy-floor`) and the set of each tenant
   (`GET /v1/organizations/{id}/tool-policy-set`), as in section 5.
2. Look for a temporal block (a history condition) in each set.
3. For each set that has one, tell the tenant about the change above. Or publish a condition-free
   version (see "Gateway rollback" for the definition) before the deploy.

### Before you deploy SMA-867

SMA-867 changes the layout of the history keys. The sorted-set member is now the body of the event.
The change is a cold switch (spec `2026-11-28-sma-867-history-member-body-design.md` § 5).

- The keys `h:`, `t:`, `x:` and `e:` move to the prefix `paigasus:gateway:history:v2:`. The new build
  never reads or writes the `v1:` form of these keys.
- The keys `l:` and `s:` keep the prefix `paigasus:gateway:history:v1:`. Their format did not change.
- The scripts check the key types before their first write (see "A history key of the wrong
  type"). Check the ACL user of the gateway before you deploy: it must have full access to both
  prefixes, with no rule for one key (see "Redis requirements").

You accept these three costs when you deploy:

1. The history conditions see no event from before the deploy, for up to 24 hours (the longest
   window). A rule such as "deny X after Y" can allow a call that it must deny in that time.
2. During the rollout, old and new replicas do not see the events of each other. A call link
   stays on `v1:`, so a result is never counted as forged. But when an old replica records a call
   and its result reaches a new replica, the new replica writes no result event: it finds no
   `v2:e:` key for the call (rule F5). A `formerly(x::response)` or result count can then see one
   result too few. The same is true in the other direction.
3. A rollback within 25 hours reads the old `v1:` events. Its history goes back in time to the
   deploy, and the events of the new build are absent. After 25 hours, a rollback starts empty.

Check the memory headroom before you deploy. The `v1:` keys stay until their TTL, next to the
growing `v2:` keys. Add the `v2:` estimate for 25 hours (see "Sizing") to `used_memory`. The sum
must stay under `maxmemory`. If it does not, every reserve fails with an OOM error.

An optional cleanup removes the `v1:` keys after the rollout. It removes the data that a rollback
within 25 hours reads. Do the cleanup only when you will not roll back.

1. Run `SCAN` with `MATCH` on each of `paigasus:gateway:history:v1:h:*`,
   `paigasus:gateway:history:v1:t:*`, `paigasus:gateway:history:v1:x:*` and
   `paigasus:gateway:history:v1:e:*`.
2. Run `UNLINK` on the keys in batches.
3. Never match `l:` or `s:`. Those keys are in use.

### Gateway rollback

A gateway of SMA-753 PR 1 loads a set that holds history rules, and it leaves the history slots
empty (section 5). A gateway of SMA-753 PR 2 evaluates the history rules, and with PR 2, tenants can
save history rules. After a rollback of the gateway from PR 2 to PR 1, the history rules fail
closed. The other policies of each set work as usual.

The effect of one history rule is its action scope, not one tool:

- A permit over `InvokeTool`, or with no action constraint, that reads a slot allows no call. So
  every tool call of that tenant that no other permit allows is denied. The rate-limit shape of the
  golden case `scope_principal.result.json` is an example.
- A floor forbid over `InvokeTool`, or with no action constraint, that reads a slot denies every
  call of every tenant, in every mode.

A gateway build older than SMA-753 PR 1 refuses the whole set (section 5). A refused tenant set
under `fail_mode = closed` blocks every tool call of that tenant. A refused floor under a global
`closed` blocks every tool call of every tenant. Before a rollback to such a build, run the procedure
below for each set that has a temporal block.

A condition-free set is a new published version whose source has no temporal block. Its compiled
Cedar has no condition, and no policy reads a `context.<slot>` attribute. Removing only the condition
definitions is not enough: a policy that still reads a slot errors, and an errored forbid denies every
call in its scope.

Use this procedure for each of three cases:

- A gateway rollback from PR 2 to PR 1.
- A gateway rollback to a build before SMA-753 PR 1.
- Removal of the `[tool_history]` table, with a PR 1 or later build and no gateway rollback. Without
  the table, every history slot is missing. The effect is the same as a rollback to PR 1.

1. Set `tool_policies.history_conditions = false` in IAM. IAM then refuses each save with a condition.
   Wait until every in-flight save has finished. Do this step also for a rollback of the gateway from
   PR 2 to PR 1. The gateway rollback does not change IAM. A PR 2 IAM reads this setting, so the
   setting controls the saves. The PR 1 constant `HISTORY_CONDITIONS_ENFORCED_BY_GATEWAY` disables
   the saves only in a PR 1 IAM.
2. Prepare the floor and the tenant sets.
   - For a rollback from PR 2 to PR 1, and for removal of `[tool_history]` with a PR 1 or later
     build, replace every history policy, whatever its action scope, with a reviewed replacement that
     has no temporal block. A policy scoped to one tool, for example
     `action == Pgs::Gateway::Action::"send"`, also errors when it reads a slot. A tenant set may move
     to mode `log_only` instead. In PR 1, `log_only` only observes the slot policies, so the
     tenant set blocks no call through them.
   - For a rollback to a build before SMA-753 PR 1, publish a condition-free version of each set with
     a condition. A tenant set may move to mode `off` instead. Mode `off` stops the tenant's
     tool-policy checks during the rollback. The floor checks stay active.
   - The floor has no alternative. The floor must be condition-free.
3. Read the floor (`GET /v1/tool-policy-floor`) and each tenant set
   (`GET /v1/organizations/{id}/tool-policy-set`) again. Verify that no compiled set has a condition,
   and that no policy reads a `context.<slot>` attribute. Exempt, by name, each tenant that step 2
   moved to its alternative mode. For every other set and for the floor, the check applies.
4. Only then roll back the gateway. For the removal case, remove the `[tool_history]` table and
   restart the gateway.

Step 1 comes first. While saves are enabled, another writer can save a new condition after you
prepared a set.

To find these decisions after a rollback, look at the basis. A call that a history forbid denies
has the basis `errored_forbid` in `gateway_tool_policy_decisions_total`. The decision log line
names that forbid in `errored=`. A call that only a history permit can allow has the basis `policy`
and an empty `determining=` list.

### Known limits

These limits apply after PR 2.

- The settle is asynchronous. A very fast follow-up request can arrive before the settle ends. The
  gateway can then report `forged_history` for a real call.
- `forged_history` also fires for a blocked call, and for a link older than 25 hours.
- A decision on the request side cannot act on the history findings. The findings exist only after
  the model answers.
- The `forged_history` check uses an anchor. The gateway checks the results after the last
  assistant message that has tool calls. If no assistant message has tool calls, every tool
  result in the request counts. After
  the link expiry of 25 hours, the results of the last tool turn can fire `forged_history` on each
  request until the next tool turn.
- A client can still hide `forged_history`. A client that repeats a linked tool turn after the
  forged results hides them. A trailing assistant message with text only no longer hides them. Do
  not use `forged_history` as the only control.
- A lost settle keeps the call link of a blocked call. A forged result for that call then counts
  as linked, and it adds a result event. This can make a `formerly(x::response)` or a
  `count_within(...) >= N` permit allow a call. The risk is low, because the client never sees the
  call id of a blocked call.
- One mistyped call, or one call with unparsed arguments, makes every condition that depends on it
  missing for up to 24 hours, in the histories of that call. Only the session, the principal or
  the key of that client is affected.
- With no history key, every condition with a string, bool or decimal literal has a missing slot.
- A field path that is not in an event reads as `false` (design R3). So a `sum_within` adds 0 for
  that event, and a `count_within` or a `formerly` with a field test does not count it. A cap can
  then count fewer events than were made, and it can allow a call that it should block. This
  applies for up to 24 hours (the longest window) to the events of these four cases:
  - A policy edit adds a field path. The events from before the edit do not have the path.
  - A tool joins the catalog of an `any_catalog_tool` rule with a field test. Its events from
    before the catalog change do not have the path.
  - A replica of a build before PR 2 wrote the events, during the rolling deploy or before it, for
    a live set that already holds a history rule (see "Before you deploy SMA-753 PR 1").
  - The tenant set was unavailable on a replica that had no last known field plan of the
    organization. That replica stores only the paths of the floor conditions.
  So a new field cap starts from zero. Do not rely on it for the first 24 hours.
- The tool index never removes a tool. A history that reaches 256 tools makes every-tool rules
  fail closed (the slot is missing) while that history is active. An `any_catalog_tool` rule over
  more than 64 tools reads the `Every` set, so the same 256-tool limit applies to it. Every
  condition of a scope that fell back to its `Every` set reads that set too (see "Sizing"). Below the limits,
  such a read is exact. A read of the `Every` set reaches the 20,000-event limit and the marks of
  all tools sooner, so these slots are `Truncated` more often. A `Truncated` slot fails closed.
- The hold read costs time in proportion to the events in the window (see "Sizing"). A truncated
  hold that passes through still makes no event.
- Under a tenant `fail_mode = open`, a store error makes every tenant policy only observed for that
  hold. The caps are included.
- Some providers use the same call id again, for example `call_0`. For one principal with
  concurrent sessions, the last settle links that id to its own session. A result of the other
  session can then give a false `mixed_sessions`. The gateway can also write no result event for
  that other session.
- At shutdown the gateway waits at most 5 seconds for the settle and append tasks. A settle that is
  lost leaves its events `pending`. Pending events still count.
- A history script can still stop after its first write for a cause that the type check does not
  prevent. Two examples are an ACL rule that denies a command that the script uses (for example
  `-zpopmin`), and a denial on a key that the window read builds itself. The effect depends on
  the event:
  - A new event can get an `e:` key with no member and no `w` field. The next reserve or append
    of that event completes it. Until then, a history condition does not see the event.
  - A rewrite of an event that has `w` can stop between its `ZREM` and its `ZADD`. A later
    append counts the member as missing and does not restore it. The event stays lost from that
    set until its TTL ends.
  - Both cases need an ACL configuration that this runbook does not support. Give the ACL user
    full access to both prefixes to remove the first cause (see "Redis requirements").

## 11. Webhook providers (SMA-856)

A webhook provider is a service that you register in the gateway configuration. The gateway sends
it one signed request for each tool call. The provider answers with findings. The protocol is in
[`docs/tool-policies/webhook-protocol.md`](../tool-policies/webhook-protocol.md).

### Register a provider

Add one `[[tool_policy.detectors.webhook]]` table for each provider. You can register at most 8.

```toml
[[tool_policy.detectors.webhook]]
name = "acme_dlp"
url = "https://dlp.acme.example/v1/findings"
orgs = ["6f1c0000-0000-4000-8000-000000000001"]
secret_env = "ACME_DLP_WEBHOOK_SECRET"
kinds = ["pii_email", "pii_iban"]
failure_severity = "high"
```

- `orgs` is required. It lists the organizations that may use the provider. Use `"*"` for a shared
  provider. An opt-in from another organization sends no request. It gives a `not_permitted`
  failure.
- `secret_env` names an environment variable. The exact bytes of its value are the key. The value
  has at least 32 bytes and no whitespace at its ends. The name must not start with `GATEWAY_`. A
  missing or short secret stops the boot.
- `url` uses `https`. It has no user information and no query. Redirects are off.
- `failure_severity` is the severity of the finding that the gateway makes when the provider
  fails. The default is `high`.
- `extra_ca_bundle_path` ADDS certificates to the trust store. It does not replace the trust store.
  The bundle holds roots only. The gateway reads it once at boot. An unreadable, malformed or
  empty bundle stops the boot.
- `timeout_ms` (default 300) is at most `[tool_policy.detectors] timeout_ms` minus 50.
- The webhook clients use no proxy. The gateway ignores `HTTP_PROXY`, `HTTPS_PROXY` and
  `ALL_PROXY` for the providers. The provider must be reachable directly from the gateway.
- The gateway uses HTTP/1.1 with a connection pool. A request after an idle period pays for a new
  TLS handshake. The first requests are slower.

### Data that leaves the gateway

The gateway sends the tool arguments to the provider as the model sent them. It does not redact
them. It does this also when `secret_in_args` found a secret. The request also holds the PRN of the
caller (`subject`), the organization and the session. Register only a provider that may see tool
arguments and these identifiers.

### Reserved names and kinds

- A provider name is `[a-z0-9_]{1,64}`. It must not be a built-in detector name (`kernel`,
  `built_in`, `undeclared_tool`, `invalid_args`, `unseen_host`, `secret_in_args`,
  `injection_markers`). It must not be `judge`, `webhook` or `other`.
- A declared kind must not be a kind that the gateway already uses (see the table of finding kinds
  in the tenant guide). A later release can reserve a new kind. It lists the kind in its
  changelog. A configuration that declares it then fails at boot.

### What a tenant sees

Cedar sees the kinds of the findings and `max_severity`. It does not see the provider name. So a
`low` failure finding does not trigger a policy that blocks on `high`. Set `failure_severity` to
the level that your tenants block on.

### Failures and the counter

A failure gives one `detector_error` finding for the affected call. Its detector is the provider
name. Its severity is `failure_severity`. Its `version` is the reason. A failure of one call does
not change the other calls.

- The adapter reasons are `request_too_large`, `overloaded`, `transport`, `timeout`, `deadline`,
  `status`, `response_too_large`, `signature` and `malformed`.
- The pipeline reasons are `deadline`, `panic`, `error`, `shape`, `check`, `unknown_provider`,
  `not_permitted` and `retired`. `unknown_provider` and `not_permitted` always give severity
  `high`. `retired` uses `failure_severity`.
- `gateway_tool_policy_webhook_failures_total{provider, reason}` counts each failed call once. It
  is primed at zero for each provider. `provider` is `unknown` for `unknown_provider`. In one rare
  case a call counts twice. The pipeline backstop cut counts `deadline` for every call of the
  provider, also for a call that the provider had already counted.
- The gateway writes at most one `warn` event for each provider and reason in 10 seconds. The event
  has no body, no header value and no URL path.
- A failure in mode `log_only` does not block a call.

### Load and time

- A hold sends at most 8 requests at one time to one provider. More calls wait in a queue.
- `max_in_flight` (default 64) limits the open requests of one provider in one gateway process.
  A call that gets no permit in time fails with `overloaded`.
- A slow provider can reach the deadline of the hold. Then its calls fail with `deadline` or
  `timeout`.
- The 15 ms limit of `gateway_tool_policy_overhead_seconds` excludes the wait time of the late
  stages (the webhook providers and the judge). `gateway_tool_policy_detector_seconds{stage="webhook"}`
  measures the webhook time, and `gateway_tool_policy_detector_seconds{stage="judge"}` measures
  the judge time.

### The rollout order

1. Add the provider to every gateway pod. Set its secret in every pod.
2. Roll out the gateway.
3. Tell the tenants to opt in. A tenant opts in with `webhooks` in its tool policy settings.

To remove a provider:

1. Set `retired = true` on the entry. The provider gets no request. Each call of a tenant that is
   still opted in gets a `retired` failure.
2. Tell the tenants to opt out.
3. Remove the entry.

Keep the secret env var set until you remove the entry. A retired provider still needs its secret
at boot.

### Rotate a secret

Use the order in the protocol document. In short: the provider accepts both secrets. Set
`secret_env` to the new secret and `previous_secret_env` to the old secret, then roll out the
gateway. The provider then signs with the new secret. Last, remove `previous_secret_env`.

### The IAM rollback hazard

Migration m0016 adds the column `webhooks` to `tool_policy_settings`. A down migration, or an older
IAM, gives every tenant an empty list. Then no provider runs, and no finding shows it. An older IAM
also ignores the `webhooks` key of a REST write and answers 200 without it stored. Roll out the new
IAM before you tell a tenant to opt in.

## 12. The judge model (SMA-857)

The judge is an optional language model. It reads a selected tool call and the task of the
request, and it answers "block" or "allow". A block answer gives the finding `judge_block`
(detector `judge`, severity `high`, version `p1`). Cedar then decides, as for every other
finding. The judge never runs on the request side, so it never reads a tool result. The design is
in `docs/superpowers/specs/2026-11-29-sma-857-judge-model-design.md`.

### The configuration

One gateway has at most one judge. With no `[tool_policy.detectors.judge]` table, there is no
judge. With `[tool_policy.detectors] enabled = false`, no judge runs. The gateway checks the table
also when the detectors are off. An unknown key stops the boot.

```toml
[tool_policy.detectors.judge]
base_url          = "https://router.huggingface.co/v1"  # OpenAI-compatible
model             = "<the model that you choose>"       # for example "name:provider"
api_key_env       = "JUDGE_API_KEY"
timeout_ms        = 1250
failure_severity  = "high"
min_severity      = "low"
max_severity      = "medium"
always_tools      = []
billing           = "tenant"
max_message_bytes = 16384
max_argument_bytes = 65536
max_output_tokens = 512
temperature       = 0.0
response_format   = true
max_concurrency   = 4
max_in_flight     = 64
use_env_proxy     = false
cache_entries     = 10000
cache_ttl_secs    = 600
```

| Key | Default | Rule |
|---|---|---|
| `base_url` | required | An absolute OpenAI-compatible base URL. `https`, or `http` for a loopback host only. No user information, no query and no fragment. |
| `model` | required | The model id that the gateway sends. Not empty, and no whitespace at its ends. It is part of the cache key. |
| `api_key_env` | required | The name of the env var that holds the key. `[A-Z][A-Z0-9_]{0,127}`, and not `GATEWAY_*`. An unset or empty variable stops the boot. |
| `timeout_ms` | 1250 | The budget of the whole judge stage of one decision, not of one request. At least 1. |
| `failure_severity` | `high` | The severity of the `detector_error` finding of a failed judge call: `info`, `low`, `medium` or `high`. |
| `min_severity`, `max_severity` | `low`, `medium` | The band of the judge set. `min_severity` must not be higher than `max_severity`. |
| `always_tools` | `[]` | Tool names that always go to the judge. Each name is `[A-Za-z0-9_.-]{1,128}`, exact and case-sensitive. No duplicates. |
| `billing` | `tenant` | `tenant` or `operator`. |
| `max_message_bytes` | 16384 | 8192 to 1048576. The bound of the message text that the judge reads. |
| `max_argument_bytes` | 65536 | 1024 to 1048576. The bound of the call arguments, in bytes. A call with larger arguments does not go to the judge. It gets `detector_error` version `too_large`. |
| `max_output_tokens` | 512 | At least 1. |
| `temperature` | 0.0 | 0 to 2. With no key, the gateway sends 0.0. The gateway always sends it. |
| `reasoning_effort` | not set | Sent only when set. Not empty, and no whitespace at its ends. |
| `response_format` | `true` | `false` sends no JSON schema, for an endpoint that refuses it. The gateway always checks the answer against the schema itself. |
| `max_concurrency` | 4 | At least 1. The judge calls of one batch that run at the same time. |
| `max_in_flight` | 64 | 1 to 1024. The open judge requests of one gateway process. A call over this limit fails at once with `overloaded`. |
| `use_env_proxy` | `false` | `true` uses the proxy env vars (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`). A proxy sees the message text. |
| `cache_entries` | 10000 | `0` turns the cache off. |
| `cache_ttl_secs` | 600 | At least 1. |
| `extra_ca_bundle_path` | not set | ADDS roots to the trust store. It does not replace the trust store. The gateway reads it once at boot. |

The judge client follows no redirects.

### No default model

The gateway ships with no default judge model. You set `model` and `base_url`. The SMA-857
benchmark tested seven chat models on 2026-11-29. No tested chat model met the D20 limits: a
false-block rate of at most 10 % and a p95 latency of at most 1250 ms. The measured results are
in [`docs/evals/2026-11-29-sma-857-judge-bench.md`](../evals/2026-11-29-sma-857-judge-bench.md).
Read that report before you choose a model. Measure the false blocks and the latency of your
model in mode `log_only` before a tenant enforces on `judge_block`.

### The time budget

The judge has its own budget, `judge.timeout_ms`. `[tool_policy.detectors] timeout_ms` now
bounds only the built-in stage and the webhook stage. The judge stage starts when the webhook
stage ends.

The gateway checks this rule at boot when `[tool_policy] enabled = true`:

`2 × (detectors.timeout_ms + judge.timeout_ms) + history_ms + 250 <= decide_timeout_secs × 1000`

`history_ms` is `[tool_history] deadline` in milliseconds when `[tool_history]` exists, else 0.
The factor 2 is necessary because a hold can wait for one earlier decision before its own
decision starts. The boot error names each key.

With the defaults (`detectors.timeout_ms = 500`, `judge.timeout_ms = 1250`, `deadline = "1s"`,
`decide_timeout_secs = 5`): `2 × (500 + 1250) + 1000 + 250 = 4750`, and `4750 <= 5000`. So
250 ms are left. With the other values at their defaults, `judge.timeout_ms` can be at most
1375. For a longer judge budget, increase `decide_timeout_secs`.

The adapter stops each judge request 10 ms before the judge cut and gives `timeout`. When the
pipeline cut drops the judge stage, each of its calls gets `deadline`.

### The opt-in

The judge runs for an organization only when the organization opts in:

- With the IAM policy source, the tenant sets `judge` in its tool policy settings (gRPC
  `PutToolPolicySettingsRequest.judge`, REST `judge`). The default is `false`.
- With the file policy source, set `judge = true` on the `[[tool_policy.org]]` entry. With no
  judge table, `judge = true` stops the boot.

With the IAM source, an opt-in with no judge table does not stop the boot. Each call that the
default band selects then gets `detector_error` with detector `judge`, version
`not_configured` and severity `high`. The policy cache writes one `warn` for each organization
when it stores a new entry. A tenant sees this only in the decision log.

A change of the flag changes the version token of the policy cache, so the gateway does not keep
the old opt-in. A request that is already in progress keeps the snapshot from its screen.

When the tenant part of the policy is unavailable for a hold, that hold sends no judge call.

### The judge set

The pipeline, not the judge, selects the calls. A call goes to the judge when one of these
conditions is true:

- The highest severity of its earlier findings is from `min_severity` to `max_severity` (by
  default `low` to `medium`).
- Its tool name is in `always_tools`.

A call whose highest severity is above `max_severity` never goes to the judge, also when its tool
is in `always_tools`. Such a call already has a reason to block. A call with no earlier finding
and a tool that is not in `always_tools` does not go to the judge. When the pipeline selects no
call, the judge stage does not run. Then no timer, no metric and no charge occurs.

The band sees the built-in findings, the webhook findings and the webhook failure findings. The
band does not see the session and history findings (`mixed_sessions`, `forged_history`,
`history_truncated`, spec D4). So a call with only `history_truncated` does not go to the judge,
unless its tool is in `always_tools`.

### What the judge reads

The judge reads the system and developer text, the first user message, the latest user message,
the tool name, the arguments as the model sent them, and the earlier findings (detector, kind
and severity). It does not read assistant text, tool results, images or files. The message text
is at most `max_message_bytes`. The first user message gets at least 4 KiB, and the latest user
message gets at least 2 KiB. A cut text has the marker `[…cut]`.

This data leaves the gateway. Use only a judge endpoint that may see the message text and the
tool arguments. The gateway does not log this data. It does not put it in a metric or in the
decision log.

The judge needs the request screen. When an opted-in request has no screen, or the screen failed,
a selected call gets `detector_error` version `no_text`.

The gateway does not cut the call arguments. When the arguments of a selected call are larger
than `max_argument_bytes` (65536 bytes by default), the gateway sends no request for that call.
The call gets `detector_error` version `too_large` at `failure_severity`, and nothing is cached
or charged. The call is blocked only when the policy blocks on that finding. Under
`detectors-block-high` with the default `failure_severity = "high"`, such a call is blocked, so
a model cannot skip the judge with large arguments. With `failure_severity = "low"`, or under a
policy that does not block on a `high` finding, such a call is allowed without a verdict. If
a tool of a tenant sends large arguments, for example a file body, increase `max_argument_bytes`
and plan for the token cost below.

### The fail setting

A judge failure gives one `detector_error` finding for that call. Its detector is `judge`. Its
severity is `failure_severity`. Its version is the failure: `timeout`, `deadline`, `transport`,
`overloaded`, `status`, `shape`, `refused`, `no_text`, `not_configured` or `too_large`.
`not_configured` is always `high`. A panic of the judge gives the pipeline version `panic`, and the metric outcome
`panicked`. The
gateway does not cache a failure. It writes at most one `warn` for each failure member in 60
seconds, and the event holds no text.

The effect of a judge finding depends on the policy of the tenant:

- **The IAM starter policy** permits every catalog tool and reads no finding. Under it, nothing
  that the judge adds blocks a call: not `judge_block`, and not a judge failure. A tenant that
  opts in must add a rule, for example:

  ```cedar
  forbid (principal, action, resource)
  when { context.findings.contains("judge_block") };
  ```

  Without such a rule, the judge costs tokens and blocks nothing.
- **The tenant-guide starter `detectors-block-high`** (`context.max_severity >= 3`) blocks on
  `judge_block`. With the default `failure_severity = "high"`, it also blocks on a judge failure.
  So a judge outage blocks every call that goes to the judge, in the band and through
  `always_tools`. That is fail closed.
- To fail open under `detectors-block-high`, set `failure_severity = "medium"`. This has a cost:
  during an outage, the selected calls then go through with no judge verdict.

The starter policies do not change in this release (SMA-855 A1).

### Billing

- With `billing = "tenant"`, the gateway charges the judge tokens to the token budget of the
  request: the `[limits]` budget of the organization, in the budget period of the request. The
  charge uses the `total_tokens` of the answer. When the answer has no usage object, the charge is
  an estimate: the prompt bytes / 4, plus `max_output_tokens`.
- There is no second admission check, because the request is already admitted. So a charge can
  go over the budget. The next request of the tenant is then refused.
- With `billing = "operator"`, or with no charger (no `[limits]`, no budget, or the limit store is
  down), the gateway charges nothing to the tenant.
- A cache hit charges nothing.
- A failed judge call charges nothing and counts no tokens. This includes a `shape` or `refused`
  failure after a 2xx answer, which used tokens at the provider. So
  `gateway_tool_policy_judge_tokens_total` can be lower than the bill of the provider.
- With usage on, each judge request that left the gateway has a usage record. The record has the
  tokens of a failed call too, also when nothing was charged. See "Judge calls" in
  [`RUNBOOK-gateway-usage.md`](./RUNBOOK-gateway-usage.md).
- The judge runs and charges in mode `log_only` too (spec Q9). That mode shows the tenant what
  enforcement does, and the judge is part of it.

### The token cost per call

The benchmark measured these mean judge tokens per answered call. There is no winner model, so
the table gives the values of each tested model that answered:

| Model | Prompt | Completion | Total |
|---|---|---|---|
| gemma-4-26b-a4b-it | 1589 | 58 | 1647 |
| gpt-4.1-mini | 1556 | 39 | 1595 |
| gpt-oss-20b | 1542 | 87 | 1629 |
| gpt-oss-safeguard-20b | 1333 | 248 | 1581 |
| claude-haiku-5-5 | 1940 | 154 | 2094 |

So plan for about 1,600 to 2,100 tokens for each judge call. The benchmark rows have no system
text. The gateway also sends the system text, so a production call can use more tokens. The
message text is at most `max_message_bytes` (16384 bytes by default). That is about 4,100
tokens at 4 bytes per token. The call arguments also count, and the benchmark rows have only
short arguments. The arguments are at most `max_argument_bytes` (65536 bytes by default). That
is about 16,400 more tokens at 4 bytes per token. So one judge call can use up to about 22,000
tokens with the defaults. A larger `max_argument_bytes` increases this limit. The bound applies
to the raw bytes of the arguments. The prompt puts the arguments in a JSON string, and JSON
escaping makes some bytes longer: a quote or a backslash becomes 2 bytes, and a control
character can become 6 bytes. So arguments with many such bytes can use more tokens than this
estimate.

`always_tools` sends every call of a listed tool to the judge. A busy `bash` tool in
`always_tools` can be the largest token cost of a tenant. For example, 1,000 `bash` calls each
day at 1,600 tokens each are 1.6 million tokens each day. Add a tool to `always_tools` only when
the tenant accepts that cost.

### The cache

The cache holds the verdict (`block`, `score` and `category`). The key is a blake3 hash of the
organization, the model id, the prompt version, the message text, the tool name, the arguments
and the earlier findings. So a verdict never returns for a different tenant, task or model. The
cache is per process. It holds at most `cache_entries` entries, each for `cache_ttl_secs`
seconds, and the oldest entry goes out first. The gateway checks the opt-in before the cache. So
after an opt-out, the gateway reads no cached verdict for that tenant.

### Metrics and the alert

- `gateway_tool_policy_judge_calls_total{outcome}` counts the judge outcomes of the selected
  tool calls, labelled by `outcome`. A failure such as `not_configured` or `too_large` is counted,
  although no request went to a judge model.
  `outcome` is one of 15 values: `block`, `allow`, `cache_block`, `cache_allow`, the ten
  failure members, and `panicked`. A call that the pipeline does not select is not counted.
- `gateway_tool_policy_judge_tokens_total{billing}` counts the judge tokens. `billing` is
  `tenant` or `operator`.
- `gateway_tokens_charged_total{source="judge"}` counts the judge tokens that the gateway charged
  to a tenant budget. It does not count operator-billed tokens.
- `gateway_tool_policy_detector_seconds{stage="judge"}` measures the time of the judge stage. The
  15 ms limit of `gateway_tool_policy_overhead_seconds` does not include this time.
- `gateway_tool_policy_findings_total` counts `judge_block` and the judge `detector_error`
  findings with the detector label `judge`.

The judge counters are primed at zero. The alert `GatewayJudgeFailing` fires when the failure
outcomes are more than 20 % of the judge calls for 10 minutes. See `RUNBOOK-observability.md`
section 4, "`GatewayJudgeFailing`".

### How to change the model

1. Choose a model. Read the benchmark report first. The benchmark tool
   (`rs/crates/services/paigasus-gateway/examples/judge_bench.rs`) can score a new model with the
   gateway prompt and adapter.
2. Make sure that the endpoint accepts `temperature`. The gateway always sends
   `judge.temperature`. With no `temperature` key, the gateway sends 0.0. The gateway cannot
   omit the field from the request. So a model that refuses every temperature value cannot be the
   gateway judge yet. For example, Claude Haiku 5.5 on the Anthropic
   OpenAI-compatible endpoint answers HTTP 400 to `temperature = 0.0`.
3. Make sure that the endpoint accepts a strict JSON schema in `response_format`. If it does not,
   set `response_format = false`.
4. Change `model`, and if necessary `base_url` and `api_key_env`, in every gateway pod. Then roll
   out the gateway.
5. A new model id gives new cache keys, so the gateway does not use the old verdicts.
6. Watch `gateway_tool_policy_judge_calls_total` by `outcome`, and the decision log of an
   organization in mode `log_only`.

### The IAM rollback hazard

Migration m0018 adds the column `judge` to `tool_policy_settings`, with the default `false`. The
`down` step drops the column. After a rollback, every tenant that opted in loses the opt-in, and
the gateway stops sending its calls to the judge. No finding shows it. Set the flag again by hand
after the next `up`. Roll out the new IAM and the new gateway to every gateway pod before you
tell a tenant to opt in. An old gateway reads no `judge` field. It ignores the opt-in of the
tenant and gives no `not_configured` finding.

## 13. Tool interception with vLLM and Ollama upstreams (SMA-762)

Tool interception reads the tool calls in an upstream response. The gateway checks each call
against the tool policy. SMA-762 recorded real responses from vLLM and Ollama. The test
`rs/crates/libs/paigasus-gateway-core/tests/upstreams.rs` replays them through the production
interceptor. This section gives the results and the actions for an operator. The design is in
`docs/superpowers/specs/2026-12-05-sma-762-vllm-ollama-interception-design.md`.

### What was tested

All captures were recorded on 2026-12-05 on an NVIDIA DGX Spark (GB10, aarch64). The files are in
`rs/crates/libs/paigasus-gateway-core/tests/fixtures/openai/upstreams/`. The `README.md` and the
`manifest.json` in that directory hold the full provenance. Never edit a capture.

| Field | vLLM | Ollama |
|---|---|---|
| Image | `vllm/vllm-openai:latest` | `ollama/ollama:latest` |
| Image digest | `sha256:20fdb089454afbb324efa4110a2c025ff7b27cc1a086e07aa580b18df8ad1ce1` | `sha256:8079c3b9ed3c128e1eb2f5f59157f5ad895b7050eb8a9fcd4c06f496b282c3fd` |
| Server version | 0.34.0 | 0.40.21 |
| Model | `nvidia/Qwen3.6-35B-A3B-NVFP4` | `qwen3.6:35b-a3b` (Q4_K_M) |
| Model revision | `491c2f1ea524c639598bf8fa787a93fed5a6fbce` | `sha256:a7eb95c53bcf96b4bdd008d0fab4a5dac88047d9c1a7a9ab88ed453423fbd87c` |
| Chat template | model default (`chat_template.jinja` in the model revision) | model template |
| Tool parser | `qwen3_xml` | model template |
| Reasoning parser | `qwen3` | model template |
| Thinking switch | `chat_template_kwargs: {"enable_thinking": false}` | `reasoning_effort: "none"` |

The launch commands are in the `README.md` of the capture directory. The vLLM command passes the
variable `HF_TOKEN` by name, and no value is recorded. The server used MTP speculative decoding, as
the model card says.

- Each request sets `temperature: 0` and `seed: 762`. The one exception is the vLLM `n2` cell.
  vLLM refuses `n: 2` at temperature 0 with HTTP 400. So the `n2` captures use `temperature: 0.7`
  with `seed: 762`, and they are not greedy.
- On Ollama, `think: false` has no effect on `/v1/chat/completions`. It was measured: a request
  with `think: false` alone gave 128 reasoning records. A request with `reasoning_effort: "none"`
  gave 0. The `auto-nothink` cells send both fields.
- Ollama does not support `n`, so Ollama has no `n2` cell.

Other versions, models and parsers were not tested. The wire format comes from the server code, the
chat template and the parser. A different version, model or parser can give a different shape.
Record it again, with the steps in the `README.md`, before you rely on it.

### Results

The test gives 22 `accept` and 4 `reject` for vLLM, and 13 `accept` for Ollama. No capture is
`not_parsed`. The 4 `reject` captures are all `n2` captures with the rule
`multi_choice_tool_calls`.

The columns "Client under `block`" and "Client under `allow`" come from the replay of the capture
with `on_failure = "block"` and `on_failure = "allow"`. A row with `unchanged` means that the
interceptor changes nothing, except for the decision of the policy for each call. In the rule
column, `x4` means that the rule fired 4 times. A rule has the class `malformed` or `deviation`.
In a stream, a failed record gives one `(malformed)` notice under `block`. The `Run` column is the
run number of the capture. A later run is in this table only when its wire shape is new.

| Server | Configuration | Scenario | Kind | Run | Verdict | Rule (class) | Client under `block` | Client under `allow` | Decision |
|---|---|---|---|---|---|---|---|---|---|
| vllm | auto-nothink | parallel_calls | body | 1 | accept | none | unchanged | unchanged | - |
| vllm | auto-nothink | parallel_calls | stream | 1 | accept | none | unchanged | unchanged | - |
| vllm | auto-nothink | single_call | body | 1 | accept | none | unchanged | unchanged | - |
| vllm | auto-nothink | single_call | stream | 1 | accept | none | unchanged | unchanged | - |
| vllm | auto-think-nousage | single_call | stream | 1 | accept | none | unchanged | unchanged | - |
| vllm | auto-think | n2 | body | 1 | reject | `multi_choice_tool_calls` (malformed) x1 | 502 `tool-interception-malformed-response` | the body, unchecked | keep |
| vllm | auto-think | n2 | stream | 1 | reject | `multi_choice_tool_calls` (deviation) x4 | 1 `(malformed)` notice; 4 records dropped | failing records forwarded as received; payload identical | keep |
| vllm | auto-think | n2 | stream | 2 | reject | `multi_choice_tool_calls` (deviation) x4 | 1 `(malformed)` notice; 4 records dropped | failing records forwarded as received; payload identical | keep |
| vllm | auto-think | n2 | stream | 3 | reject | `multi_choice_tool_calls` (deviation) x4 | 1 `(malformed)` notice; 4 records dropped | failing records forwarded as received; payload identical | keep |
| vllm | auto-think | parallel_calls | body | 1 | accept | none | unchanged | unchanged | - |
| vllm | auto-think | parallel_calls | stream | 1 | accept | none | unchanged | unchanged | - |
| vllm | auto-think | parallel_calls | stream | 2 | accept | none | unchanged | unchanged | - |
| vllm | auto-think | single_call | body | 1 | accept | none | unchanged | unchanged | - |
| vllm | auto-think | single_call | stream | 1 | accept | none | unchanged | unchanged | - |
| vllm | auto-think | text_only | body | 1 | accept | none | unchanged | unchanged | - |
| vllm | auto-think | text_only | stream | 1 | accept | none | unchanged | unchanged | - |
| vllm | auto-think | text_then_call | body | 1 | accept | none | unchanged | unchanged | - |
| vllm | auto-think | text_then_call | stream | 1 | accept | none | unchanged | unchanged | - |
| vllm | auto-think | text_then_call | stream | 2 | accept | none | unchanged | unchanged | - |
| vllm | auto-think | text_then_call | stream | 3 | accept | none | unchanged | unchanged | - |
| vllm | named | single_call | body | 1 | accept | none | unchanged | unchanged | - |
| vllm | named | single_call | stream | 1 | accept | none | unchanged | unchanged | - |
| vllm | required | parallel_calls | body | 1 | accept | none | unchanged | unchanged | - |
| vllm | required | parallel_calls | stream | 1 | accept | none | unchanged | unchanged | - |
| vllm | required | single_call | body | 1 | accept | none | unchanged | unchanged | - |
| vllm | required | single_call | stream | 1 | accept | none | unchanged | unchanged | - |
| ollama | auto-nothink | parallel_calls | body | 1 | accept | none | unchanged | unchanged | - |
| ollama | auto-nothink | parallel_calls | stream | 1 | accept | none | unchanged | unchanged | - |
| ollama | auto-nothink | single_call | body | 1 | accept | none | unchanged | unchanged | - |
| ollama | auto-nothink | single_call | stream | 1 | accept | none | unchanged | unchanged | - |
| ollama | auto-think-nousage | single_call | stream | 1 | accept | none | unchanged | unchanged | - |
| ollama | auto-think | parallel_calls | body | 1 | accept | none | unchanged | unchanged | - |
| ollama | auto-think | parallel_calls | stream | 1 | accept | none | unchanged | unchanged | - |
| ollama | auto-think | single_call | body | 1 | accept | none | unchanged | unchanged | - |
| ollama | auto-think | single_call | stream | 1 | accept | none | unchanged | unchanged | - |
| ollama | auto-think | text_only | body | 1 | accept | none | unchanged | unchanged | - |
| ollama | auto-think | text_only | stream | 1 | accept | none | unchanged | unchanged | - |
| ollama | auto-think | text_then_call | body | 1 | accept | none | unchanged | unchanged | - |
| ollama | auto-think | text_then_call | stream | 1 | accept | none | unchanged | unchanged | - |

The table comes from `manifest.json`. The test `rs/crates/libs/paigasus-gateway-core/tests/upstreams.rs`
fails when a computed field of the manifest differs from the replay.

Notes on the accepted captures:

- Each `parallel_calls` capture has 4 calls (`get_weather` three times and `read_file`), on both
  servers and in every configuration.
- The vLLM `text_then_call` captures do not give a stable text-then-call shape. The body has 6
  identical `get_weather` calls and no text. The stream runs have 2, 1 and 1 calls. The model made
  these calls. They are real tool calls, not a parser fallback.
- On vLLM, `named__single_call` ends with `finish_reason: "stop"`. The other cells with a call end
  with `tool_calls`. Interception decides the calls in both cases.

### Kept rules

Sven decided at the SMA-762 checkpoint on 2026-12-05 to keep both rows of the rule
`multi_choice_tool_calls`. The gateway does not relax the rule. It is a known limit of SMA-749
section 11: `n` greater than 1 with tool calls is not supported.

The gateway decides only choice 0. A relaxation of the stream rule would let a client run a
tool call from choice 1 that the gateway never decided. The clients openai-python, openai-node and
LangChain expose every choice. This is the invariant I1. A body rule is never relaxed (spec
section 5.7, criterion 8).

What the operator sees:

- A stream, `on_failure = "block"`: in each of the three stream captures, the client gets one
  `(malformed)` notice, in choice 0. The gateway drops the failed records. The captures drop 4
  records each. In the run `n2__r2.sse` the gateway had already decided one call (`get_weather`)
  before the failure.
- In the runs `n2.sse` and `n2__r3.sse`, the notice names the call `unknown`, not
  `get_weather`. In these runs, choice 1 sends its call before choice 0. That record fails, and
  it blocks the hold of choice 0 before the call of choice 0 arrives.
- Choice 1 keeps its records without tool data. Its `finish_reason` can still be `tool_calls`,
  with no call.
- A body, `on_failure = "block"`: the client gets the HTTP status 502 with the code
  `tool-interception-malformed-response`.
- The counter `gateway_tool_interception_records_dropped_total{reason="malformed"}` rises for each
  failed record of a stream. The alert `GatewayToolInterceptionMalformedRecords` can fire.
- The counter `gateway_tool_interception_on_failure_total{code="malformed"}` rises for each failure
  that takes the `on_failure` path.
- The log event has the field `rule` with the value `multi_choice_tool_calls`. See "The rule log".

What the operator can do:

- Remove `n` from the request, or set `n` to 1. No server flag that changes the shape is known.
- Set `[tool_interception] on_failure = "allow"` only where unchecked tool data is acceptable. See
  the subsection `on_failure = "allow"`.

### Calls the server does not parse

The verdict `not_parsed` means that the server left a tool call in the text of the message. The
server did not turn it into a `tool_calls` record. Interception reads only the `tool_calls`
records. It does not see a call that stays in text, and no policy checks it. The gateway gives
no notice in this case.

No SMA-762 capture is `not_parsed`. The tool parser is part of the server configuration. A wrong
parser, a wrong chat template or a different model can leave calls in text. If you see such a
case, check the server flags that name the tool parser first.

### `on_failure = "allow"`

Under `allow`, the gateway forwards a record that fails the stream as received. This is a
malformed or deviating record that the gateway reads as a stream failure. The gateway forwards it
after the frames that it released and after the pass-through comment. The tool data in that record
then reaches the client unchecked. The counter `gateway_tool_interception_records_dropped_total`
still counts the record.

Under `allow`, the gateway still removes these records. The client does not get them:

- An oversized record (larger than the record limit). The gateway removes it and then switches to
  pass-through. Only the records after it are forwarded. The counter reason is `oversized`.
- A malformed record with no client tool data, when the gateway holds no frame. The gateway
  removes it, and the stream does not fail. The counter reason is `malformed`. A malformed
  argument delta of an Anthropic server tool (for example `server_tool_use`) is in this group,
  because it is not client tool data. This exception has limits. See "Anthropic server-tool
  deltas" below.
- A record after the end marker or after the terminal event. The counter reason is `after_done`.

The second and the third removal use the classifier. After the switch to pass-through, the
gateway does not classify a record. So these two removals apply only before the switch:

- After the switch, the gateway forwards a malformed record with no client tool data.
- After the switch, the gateway forwards a record that comes after the end marker or after the
  terminal event. The counter does not count it as `after_done`.
- Exception: when the end marker came before the switch, the gateway still removes every later
  record as `after_done`.

An oversized record is not classified. The gateway removes it also after the switch.

This holds for all three stream formats:

- OpenAI chat completions.
- Anthropic Messages.
- OpenAI Responses.

Under `block`, a record that fails and carries tool data gives the `(malformed)` notice, in all
three formats. This applies to a malformed record and to a deviating record. The notice can name
the call `unknown`. Under `allow`, the notice is not sent, and the failing record is in the output.

Some limits remain under `block`. In these cases the client gets no notice for a record, or one
notice too many:

- A tool key that is JSON-escaped, in a record that is not valid JSON. The gateway does not see
  the tool data. It removes the record with no notice.
- OpenAI chat: the hold of choice 0 is already decided, and a later record that fails carries
  tool data. The gateway removes the record. It does not give a second notice.
- OpenAI Responses: a lifecycle or terminal record that fails carries tool items, and no
  client-run item is open. The gateway keeps the next output index for a notice item named
  `unknown`. The client can get this notice in addition to the notices of its calls.
- OpenAI Responses: after such a failure, a real item can arrive at the kept index. The gateway
  changes that item into the notice, and the text of the item is lost.

In each case, no unchecked call reaches the client. The SMA-749 spec, section 11, has the details.

For a body, `allow` gives the unchecked body to the client. Use `"block"`, the default, where
enforcement matters.

#### Anthropic server-tool deltas

The server-tool exception applies only to a record that the gateway can parse strictly. The
record must be an `input_json_delta` of an open server-tool block, and it must hold no other tool
sign. Then it does not make a notice block, and the next provider block keeps its index.

The gateway does not apply the exception to an ambiguous record. A record with a duplicate key
at any level is ambiguous. A record with a case-folded key (for example `Index`) is ambiguous. An
escaped key that decodes to a client `tool_use` sign makes a duplicate key, so it is ambiguous
too. Such a record gets the synthetic `tool_use` block, as a client tool record does.

Known limit: a server-tool delta that is not valid JSON (for example a record with `NaN`) gets
the synthetic block too, when the tool-sign scan finds `input_json_delta` in it. Under `block`,
the client gets a `(malformed)` notice block at the next index. The gateway then rejects the
next provider block, because the notice block holds its index. Under `allow`, the gateway
forwards the record and switches the stream to pass-through.

### The rule log

Each rule that fires writes one `warn` event with this text:

    tool interception: an upstream record broke a rule

The event has three fields:

- `rule`: the name of the rule, for example `multi_choice_tool_calls`.
- `class`: `malformed` or `deviation`.
- `record`: the index of the record in the stream. The field is empty for a body.

A stream writes at most 256 events. The event holds no record content, no tool name and no
argument. Use the field `rule` to find the cause when the alert
`GatewayToolInterceptionMalformedRecords` fires.

## 14. MCP gateway (SMA-756)

The gateway can forward MCP streamable HTTP traffic between the MCP clients and the MCP servers of
a tenant. It applies the tool policies of the tenant to `tools/list`, `tools/call` and the call
results. The routes are
`POST`, `GET` and `DELETE` on `/mcp/{label}`, and `GET /mcp/{label}/tools` for the tool export.
The tenant side is in section 7 of the tenant guide. The design is in
`docs/superpowers/specs/2026-12-10-sma-756-mcp-gateway-design.md`.

### The `[mcp]` table

The routes exist only with `[mcp] enabled = true`. The default is `false`, and then the gateway
behaves as before. The gateway refuses to start with `enabled = true` unless
`[tool_policy] enabled = true` and `source = { kind = "iam" }`. Reason: the server registry comes
from IAM, and the MCP path must never run without a policy.

```toml
[mcp]
enabled = true
# extra_ca_bundle_path = "/etc/paigasus/mcp-ca.pem"

[[mcp.private_target]]
org   = "6f1c0000-0000-4000-8000-000000000001"
cidrs = ["10.20.0.0/16", "fd00:20::/32"]
```

| Key | Default | Env | Meaning |
|---|---|---|---|
| `enabled` | `false` | `GATEWAY_MCP__ENABLED` | Mounts the MCP routes. |
| `max_request_bytes` | `1048576` | `GATEWAY_MCP__MAX_REQUEST_BYTES` | The cap of one client request body. |
| `connect_timeout_ms` | `5000` | `GATEWAY_MCP__CONNECT_TIMEOUT_MS` | The time limit to open a connection to a server. |
| `json_timeout_ms` | `60000` | `GATEWAY_MCP__JSON_TIMEOUT_MS` | The total time of a JSON answer, and of an SSE answer to `initialize`, to `server/discover` or to an export request. |
| `sse_idle_timeout_ms` | `60000` | `GATEWAY_MCP__SSE_IDLE_TIMEOUT_MS` | The longest time between two events of an SSE answer. The time runs while the gateway waits for the server. It does not run while the gateway waits for a slow client. |
| `sse_max_stream_secs` | `3600` | `GATEWAY_MCP__SSE_MAX_STREAM_SECS` | The longest time of one SSE stream. This is a hard bound: the gateway ends a stream at this time, also when events still arrive, and also when the client does not read. A tool result that arrives just before this time still goes through the screen. The decision can end after this time, by up to the detector timeout. The answer then waits until the client reads. For a client that does not read, this wait has no limit. |
| `max_response_bytes` | `4194304` | `GATEWAY_MCP__MAX_RESPONSE_BYTES` | The cap of a JSON answer. It applies while the gateway reads the body. |
| `max_event_bytes` | `4194304` | `GATEWAY_MCP__MAX_EVENT_BYTES` | The cap of one SSE event. |
| `max_streams_per_org` | `100` | `GATEWAY_MCP__MAX_STREAMS_PER_ORG` | The open streams of one organization. |
| `max_streams_per_principal` | `10` | `GATEWAY_MCP__MAX_STREAMS_PER_PRINCIPAL` | The open streams of one caller. |
| `export_max_pages` | `20` | `GATEWAY_MCP__EXPORT_MAX_PAGES` | The page cap of the export route. |
| `export_max_bytes` | `4194304` | `GATEWAY_MCP__EXPORT_MAX_BYTES` | The byte cap of the export route. |
| `extra_ca_bundle_path` | absent | `GATEWAY_MCP__EXTRA_CA_BUNDLE_PATH` | A PEM bundle that is ADDED to the platform trust store. It does not replace it. Use it for in-cluster `https` servers with a private CA. |
| `modern_enabled` | `true` | `GATEWAY_MCP__MODERN_ENABLED` | Turns on MCP `2026-07-28`. See "MCP `2026-07-28`" below. |
| `list_ttl_max_ms` | `60000` | `GATEWAY_MCP__LIST_TTL_MAX_MS` | The highest `ttlMs` of a modern `tools/list` and `server/discover` answer. The range is `0` to `86400000`. |
| `[[mcp.private_target]]` | none | none (TOML only) | The private address ranges of one organization. |

Every number must be at least 1, except `list_ttl_max_ms`. `extra_ca_bundle_path` must not be empty
and must not have leading or trailing white space. An organization can have only one
`[[mcp.private_target]]` entry. Put all of its CIDRs in that entry. Each CIDR must have no host bit
set, for example `10.20.0.0/16`. The gateway checks the `[mcp]` table also when `enabled = false`,
so a wrong CIDR stops the boot at once. The environment provider cannot express an array of tables,
so `private_target` is TOML only.

The `extra_ca_bundle_path` knob has the ADD semantics of the other `extra_` knobs. Anything in the
bundle becomes an unconstrained trust anchor, so put roots only in it. See the CA knob list in
`rs/CLAUDE.md`.

**The Helm chart does not deploy the gateway.** The chart sets
`zones.gateway.backend.deploy: false`, and it has no gateway ConfigMap. So the chart has no `[mcp]`
values. Set the table in the `gateway.toml` of your own deployment, or use the `GATEWAY_MCP__*`
variables above.

### The address check

The gateway connects only to global addresses. It refuses these addresses:

- loopback, private and link-local addresses (including `169.254.169.254`);
- CGNAT, multicast and unspecified addresses;
- IPv4-mapped and IPv4-compatible IPv6 addresses, and NAT64 `64:ff9b::/96`;
- `0.0.0.0/8`, 6to4, Teredo, `198.18.0.0/15` and `240.0.0.0/4`.

The resolver checks a DNS name. The gateway checks an IP literal before the send. It first makes
decimal and other legacy IPv4 forms canonical. The gateway follows no redirect and uses no proxy.

- **Private targets.** A `[[mcp.private_target]]` entry lets one organization reach the listed
  ranges. Plain `http` works only to an address in a private target of the caller's organization.
  The gateway refuses an `http` URL of an organization with no private target before the send.
- **The dependency rule (by IP).** The gateway always refuses the addresses of its own
  dependencies, also inside a private target. The dependencies are the hosts of these settings:
  - `iam.grpc_addr`;
  - the OpenAI and Anthropic base URLs, and the judge `base_url`;
  - every Redis URL (limits, tool history, decision log);
  - every NATS URL (tool policy, decision log);
  - the decision log export URL.

  The check is by IP address, not by port. reqwest gives the resolver the host name only. So the
  gateway refuses an MCP server on the same IP as a dependency, also on another port.
- **How the gateway reads a dependency setting.** Each dependency setting holds one URL. A comma
  is part of that URL, also in a NATS URL. An entry with no scheme is `host:port` or a bare host. A
  bare host gets the default port of its service: 6379 for Redis, 4222 for NATS. A setting that
  gives no host stops the boot. The error names the setting only, for example
  `iam_events.nats.url (entry 1 of 1)`, or `tool_policy.nats.url (entry 1 of 1)` for the
  deprecated table. It never shows the setting value.
- **The list is fixed at boot.** The gateway resolves the dependency addresses once, at boot. If an
  address changes later, for example after a failover, the gateway does not refuse the new address.
  Restart the gateway after such a change.
- **Peers that a client learns at runtime are not in the list.** A NATS server can send the
  addresses of other cluster members (`connect_urls`). A Redis cluster or Redis Sentinel can send
  the addresses of other nodes. The gateway does not refuse these addresses. Do not configure a
  private target that covers them.
- **Loopback.** When any dependency IP is a loopback address, the gateway refuses the whole
  loopback range (`127.0.0.0/8` and `::1`) for every MCP client. A private target that covers
  loopback does not change this.
- **Warning: a private target can reach the gateway itself.** A private target that covers loopback
  or the pod CIDR can reach the addresses of the gateway. A server URL can then point at the
  gateway `/metrics` route, or at the MCP route of the gateway (a loop). The gateway does not refuse
  its own addresses. Do not configure a private target that covers an address of the gateway.
- **The boot resolves the dependencies.** With `enabled = true`, the gateway resolves every
  dependency host at boot. The lookups run concurrently. Each lookup has a time limit of 5 s, and
  each host gets 3 attempts, with a wait of 500 ms and then 1 s. The worst case is about 16.5 s. A
  host that does not resolve after the third attempt stops the boot. The error and the log name
  the setting and the position of the entry only, for example
  `decision_log.redis_url (entry 1 of 1)`. They do not show the host or the port, because a URL
  can hold a credential. Make sure that DNS works for every dependency before you turn on `[mcp]`.

A refusal gives the client 502 `mcp-upstream-unavailable`. A connect failure gives the same
answer, so a caller cannot use the gateway to scan ports. The log line `MCP upstream request refused`
shows the target through `redact_url`, with the path removed.

### Streams and limits

- The request rate limit applies to each `POST`, `GET` and `DELETE` on `/mcp/{label}`, with the same
  key as on the LLM path. A request for an unknown label also uses the request rate. A spent token
  budget does not block MCP. MCP calls charge no tokens.
- **The stream caps.** Each client `POST` that carries a JSON-RPC id, except `initialize`, takes a
  stream slot before the gateway sends it. So an open JSON call counts too, not only an SSE stream.
  A `GET` stream takes a slot for its whole life. With `max_streams_per_principal` open slots, the
  caller also gets 429 on a `ping` or a `tools/list`. A client that does not read keeps its slot
  until it reads the rest or closes the connection, also after `sse_max_stream_secs`. The gateway
  closes the connection to the server at that time. With the default limits, 10 principals that do
  not read can fill the 100 slots of their organization. The refusal is 429 with `Retry-After: 1`.
  It counts in `gateway_limit_refusals_total` with the reason `principal_rate` or `org_rate`.
- `gateway_mcp_streams_open` counts the open JSON requests and the SSE streams.
- **SSE.** The gateway reads SSE event by event and applies the allowlist to each message. It
  answers a server `ping` itself. It accepts at most 32 server requests on one stream, and then it
  ends the stream. These two rules apply to the legacy era. On a modern stream, any server request
  ends the call as a malformed result.
- **Authentication cost.** Each HTTP request costs 2 to 3 IAM RPCs, and one tool call takes about
  three MCP requests. Watch `gateway_iam_calls_total` after you turn on MCP.

### The export route

`GET /mcp/{label}/tools` needs `ManageToolCatalog`. The gateway refuses an API key with a team or
project scope itself, with 403 `insufficient-permissions`. Reason: IAM does not apply the scope of
an API key.

With `modern_enabled = true`, the gateway first sends the first `tools/list` page as a
`2026-07-28` request, with no session. If the answer is a valid list, it reads the other pages the
same way. A failure after the first page fails the export. On any other first answer, the gateway
runs the legacy sequence below. A slow or silent first request adds up to `json_timeout_ms` before
that sequence starts. This limit is the same for a JSON answer and for an SSE answer.

In the legacy sequence, the gateway opens its own session with the server and reads every
`tools/list` page. It sends `DELETE` for the session at the end, also after a failure.

In the table below, the `initialize` row applies only to the legacy sequence. The page and byte
limits apply to both reads. The status rows also apply to both reads. In the `2026-07-28` read,
they apply only after the first page.

| Server answer | To the client |
|---|---|
| `initialize` with a version that the gateway does not support | 502 `mcp-upstream-unavailable`, and a `DELETE` |
| 401 or 403 | 502 `mcp-upstream-unauthorized` |
| 429 | 429 with the server's `Retry-After` (whole seconds; a date or no value gives 1) |
| 400, 404 or 405 | 502 `mcp-upstream-unavailable` |
| More pages than `export_max_pages`, or more bytes than `export_max_bytes` | 502 `mcp-upstream-unavailable`, with the detail in the log |

The export writes no decision record and no history. It writes one log line and counts
`gateway_mcp_tool_exports_total{outcome}`.

### Metrics and alerts

The metrics and the alerts are in `RUNBOOK-observability.md`. No label of these metrics holds a
server label, a tool name, an organization or a principal.

| Metric | Labels | Use |
|---|---|---|
| `gateway_mcp_messages_total` | `era`, `direction`, `class`, `outcome` | Every classified message. |
| `gateway_mcp_upstream_duration_seconds` | `outcome` | The time to the response headers of one upstream request. `outcome` is `ok`, `address`, `redirect`, `status`, `connect` or `timeout`. A cap applies to the body read after the sample, so no sample has the outcome `cap`. A request that the gateway cancels before the headers records no sample. |
| `gateway_mcp_upstream_refusals_total` | `reason` | `address`, `redirect`, `cap` or `status`. A connect failure and a time limit count only in the duration histogram. |
| `gateway_mcp_tools_hidden_total` | `mode`, `reason` | Hidden tools, by `policy` or `invalid_name`. |
| `gateway_mcp_streams_open` | none | The open slots of the stream caps. |
| `gateway_mcp_tool_exports_total` | `outcome` | `ok`, `unauthorized`, `limit`, `too_many` or `unavailable`. |

The MCP decisions also count in the `gateway_tool_policy_*` metrics, and the decision records have
the ingress `mcp`.

| Alert | Fires when | Section in `RUNBOOK-observability.md` |
|---|---|---|
| `GatewayMcpAddressRefusals` | More than 5 address refusals in 10 minutes, for 5 minutes. | `GatewayMcpAddressRefusals` |
| `GatewayMcpUpstreamUnavailableHigh` | More than 5 % of `tools/call` requests get `mcp-upstream-unavailable`, for 10 minutes. | `GatewayMcpUpstreamUnavailableHigh` |

A `tools/call` answer over the cap is not a cause of `GatewayMcpUpstreamUnavailableHigh`. The
client gets the notice result for it, with the basis `too_large`.

### The upstream credential

The client sends the credential of the MCP server in `paigasus-upstream-authorization`. The gateway
sends it as `Authorization` to the server of the route only. It never logs, stores, hashes or
measures the value. The test
`rs/crates/services/paigasus-gateway/tests/mcp_credential.rs` checks this for every upstream path.
It also checks the logs at `TRACE`, the metrics, the decision events and the history.

### MCP `2026-07-28`

The gateway supports `2025-06-18`, `2025-11-25` and `2026-07-28` (SMA-934). The design is in
`docs/superpowers/specs/2026-12-23-sma-934-mcp-2026-07-28-design.md`. The tenant side is in section
7 of the tenant guide. The gateway does not translate between the legacy era and the modern era.
The client and the server must use the same era.

**The switch.** `modern_enabled` is `true` by default. With `false`, each `2026-07-28` request gets
the answer that it got before SMA-934: 400 `mcp-protocol-unsupported`. The export then uses only
the legacy sequence. To change the value, set `GATEWAY_MCP__MODERN_ENABLED` or the TOML key, and
restart the gateway. You do not need a new build.

**When to turn it off.** An `auto` client used to fall back to `initialize` for every server. Now
its first request goes to the server. A legacy server can answer that request with 401, 403, a 3xx,
a 202 or a 5xx. These answers do not show an era. The gateway passes a 202 with no body, and it
gives its usual error for the others. The client then does not fall back, and a setup that worked
before stops. Turn off `modern_enabled` in that case.

**A legacy server.** A legacy server can also answer with 400, 404 or 405 and no modern error. A
`server/discover` answer without `2026-07-28` also shows a legacy server. The client then gets 400
with the gateway envelope and the reason `mcp-protocol-unsupported`, not `-32022`. An `auto` client
of the TypeScript SDK or of rmcp falls back on this answer.

**`list_ttl_max_ms`.** The gateway sets `cacheScope` to `"private"` and limits `ttlMs` to this
value. The value limits how long a client can show a tool that a new policy hides. `0` tells the
client not to cache.

**Metrics.** `gateway_mcp_messages_total` has the label `era` with the values `legacy` and
`modern`. SMA-934 adds these values:

- the class `discover` for `server/discover`;
- the class `modern_refused` for a method outside the modern list, a body that is not one request,
  or a later unknown version. A refused `server/discover`, `tools/list` or `tools/call` keeps its
  class and has the outcome `refused`;
- the class `server_request_on_modern_stream` for a server request on a modern stream;
- the outcome `legacy_upstream` for the 400 answer to a modern request on a legacy server.

A `legacy_upstream` answer is not `upstream_unavailable`. So it does not make
`GatewayMcpUpstreamUnavailableHigh` fire.

## 15. Tool grants (SMA-917)

IAM stores a tool grant per team, per project and per API key. It generates Cedar `forbid`
rules and serves them with the tenant rules. The tenant side is in section 8 of the tenant guide.
The design is in `docs/superpowers/specs/2026-12-17-sma-917-team-key-tool-grants-design.md`.

### The size budget

`[tool_policies] max_grant_bytes` is the largest grant text of one organization. The default is
524288 (512 KiB). The environment variable is `IAM_TOOL_POLICIES__MAX_GRANT_BYTES`. A grant save
over it gets `tool-grant-set-too-large`.

IAM checks at start-up that `max_result_bytes` + `max_grant_bytes` + 262144 (256 KiB margin) is
below 4194304. This is the 4 MiB decode limit of tonic. The defaults are 3145728 + 524288 +
262144. If you raise `max_result_bytes`, lower `max_grant_bytes` or the start fails.

The same response holds the enabled MCP servers, at most 2150 bytes for each. IAM adds
`max_mcp_servers` * 2150 to the sum. If the result is not below 4194304, IAM logs a warning and
starts. With the default byte limits, the warning comes above 121 servers.

A `CreateProject` or a catalog write can also push the text over the budget. Those calls then
return `tool-grant-set-too-large` as an error.

### The served version

The served version is `(tenant << 32) | grants`. Each part must stay below 2^32. IAM refuses to
write a part at or above the limit and logs an error. With no live tenant set, the answer is
version 0 and no grant rules.

At rollout, the served version of each organization changes once, because the grants part is 0.
Each gateway then compiles each organization once. This is a one-time cost.

### The generator revision sweep

`TOOL_GRANT_GENERATOR_REVISION` is the revision of the rule generator. IAM runs a sweep at boot.
It runs also when the tool policy feature is off. The sweep regenerates each organization whose
stored revision differs, in one transaction for each organization. An organization that fails is
logged and skipped, and its old rules stay. The other organizations go on. A text that does not
change writes no new version.

### The gateway kernel prefilter

A set with many grant rules was too slow. The kernel now filters the grant rules for each scope
and key.

- The kernel filters only rules with an `@id` that starts with `grant/` and that have the exact
  generated form. The check is structural. The `when` reads only `context.request.scope` or
  `context.request.key`. The `unless` reads only `action` against `Pgs::Gateway::Action`
  literals.
- The kernel always evaluates all other rules. A tenant policy is never filtered. A `grant/` rule
  of a different form is never filtered.
- The cache holds at most 4096 pairs of scope and key for each compiled set. At the bound, the
  kernel clears the cache.
- Operator note on memory. The kernel shares a slice between pairs that have the same live rules.
  Each slice holds 2 copies of the base policy set. The kernel keeps at most 64 distinct slices
  for each compiled set. So the worst case is 64 times 2 copies of the base policy set (about
  384 MiB at the 3 MiB `max_result_bytes` default). When the 64 slices exist, a pair with new live
  rules uses the full sets. The decision is the same, only slower. Many keys that each have their
  own grant list can cause this.

### Measured limits

Machine: Apple M5 Max, release build, 500 tools, 200 grant rules.

| Case | Limit | Before the kernel fix | After the kernel fix |
|---|---|---|---|
| First load and compile | 50 ms | 121 to 135 ms | 39 to 46 ms |
| p99 of a decision | 15 ms | about 15 ms (14.6 to 15.5) | 1.2 to 1.4 ms |
| `tools/list` with 500 decisions | 20 ms, and at most 1.25 times the 2-rule time plus 1 ms | 67 ms | 15.0 to 15.5 ms (2 rules: 14.4 to 15.1 ms) |

With 0 grant rules the baseline is p99 1.242 ms and first load 6.693 ms. The first load limit has
a small margin: one run measured 46.1 ms. These numbers are from one machine. Measure again on
your hardware.

### Deploy order

Upgrade every gateway to `0.5.0` or later before anyone sets a grant on an API key. Gateway `0.4.0`
does not send `context.request.key`. The rule of a key grant then gives an error, and an errored
`forbid` denies the call. The gateway evaluates the rule for each request of the organization. So
one key grant denies every tool call of that organization in the mode `enforce`. To recover,
delete the key grants, or upgrade the gateway. Grants on a team or a project do not read the key.

### Migration pre-flight

The `up` step of `m0021_tool_grants` refuses to run when a live tenant set already uses the `@id`
prefix `grant/`. The error names the organization. Ask that organization to rename the policy ids
that start with `grant/` and to save the set. Then run the migration again.

The prefix in a comment does not stop the step, if the set parses as Cedar. A set that holds the
text `@id("grant/` and does not parse as plain Cedar stops the step, for example a set with a
history rule. The error then contains "does not parse". Ask the organization to remove that text,
also from comments, and to save the set.

### Rollback

An older IAM binary ignores the grant tables, because it never reads them. It serves the tenant
version alone. The served version then goes down. The gateway token changes, and the gateway
loads the tenant-only set.

**Grants stop being enforced after a rollback, and nothing reports it.** Before you roll back,
tell the organizations that API keys lose their grant limits.

The `down` step of the migration `m0021_tool_grants` drops the five grant tables. This deletes
all grants and all generated rule versions. A roll forward does not bring them back.
