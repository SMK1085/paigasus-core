# SMA-792: outbox, dispatcher, delivery channels and pacing (design)

Linear: SMA-792. Related: SMA-785 (ADR-0028, the agent host), SMA-790 (worker run loop and the run
commit), SMA-788 (timers, the template for the dispatcher loop), SMA-789 and SMA-791 (memory and
`/messages/recent.md`), SMA-793 (risk tiers and the permission policy), SMA-852 (agent registry and
the inbox principal), SMA-795 (deferred tool calls; it waits for this issue and sends its
`ApprovalRequest` through this outbox), SMA-799 (the agents console).

Status: revision 3, approved at Gate 1 (2026-12-07).

## 1. Intent

A background agent must report results, not stream its reasoning. ADR-0028 says that every run
ends in one of three ways: send a message, send nothing, or defer a tool call. Today the host can
do none of the first two. `final_output` is stored on the `run` row and is never delivered, and
`agent-host-core/src/outbox.rs` holds only a stub type.

This issue gives the agent one tool, `send_message`. The message goes into the outbox inside the
run commit, so a crashed or discarded run sends nothing. A separate dispatcher delivers each message
to the channels of the inbox principal: a signed webhook and SMTP email in the core. A channel
outage delays delivery but loses nothing, and messages resume in order when the channel recovers.

The principal controls where messages go and when. Each principal keeps their own channels and
quiet hours. An org admin can always set or change them. Pacing (a rate limit and quiet hours)
stops an agent from flooding a person. Held messages are combined into one digest.

## 2. Goals, non-goals, anti-goals

### Goals

- G1. A `send_message` Helikon tool. It writes an outbox message in the run commit transaction.
- G2. A dispatcher loop. It delivers each message to each enabled channel of the inbox principal,
  retries with backoff, and marks each delivery `sent`, `failed` (retry later) or `dead`.
- G3. A `Channel` port with two core adapters: a signed CloudEvents webhook and SMTP email.
- G4. Delivery settings per principal: channels, quiet hours and a time zone. The principal sets
  their own settings. An org admin can set or change the settings of any principal in the org.
- G5. Pacing per (principal, channel): a rate limit and quiet hours. Held messages go out as one
  digest when sending is allowed again.
- G6. Order per agent and channel. On one channel, the messages of one inbox (one agent for one
  principal) arrive in the order that the agent queued them. A delivery of that inbox that is not
  yet final blocks the later deliveries of the same inbox on the same channel. Messages of two
  different inboxes have no order between them (decision, §10). A host-made exempt message (G9)
  has no order with the agent's messages, so it never waits behind them (§5.5).
- G7. Each queued message adds a summary line to `/messages/recent.md` in the same commit, so the
  next run does not repeat it.
- G8. Each committed run records whether it sent a message: `message` or `silent`.
- G9. A host-made message kind for SMA-795 (`ApprovalRequest`) that skips quiet hours and the
  digest. This issue makes the kind and the bypass. SMA-795 makes the content.

### Non-goals

- N1. Inbound email replies. Outgoing mail carries the thread id in its `Message-ID`, so a later
  issue can map a reply back to the thread (ADR-0028 (f)).
- N2. Slack, Teams and other managed channels. They live in `paigasus-cloud` and implement the
  `Channel` port (ADR-0028 (i)).
- N3. NATS fan-out of outbox events. ADR-0028 names it. It is not needed for delivery in v1.
- N4. The console UI for delivery settings and dead deliveries (SMA-799). This issue gives the API.
- N5. The `ApprovalRequest` content, the approve link and the reply endpoint (SMA-795).
- N6. Email address verification flows. v1 does not need one (§5.4).
- N7. Exactly-once delivery. The dispatcher is at-least-once. It sends an idempotency key
  (ADR-0028 (b)).

### Anti-goals (a failure even if the code works)

- A1. A crashed or discarded run sends a message, or half a message.
- A2. A channel outage loses a message, or sends messages out of order on that channel.
- A3. An agent sends mail to an address that neither the principal nor an org admin set.
- A4. A webhook delivery reaches a private, loopback or link-local address.
- A5. A database transaction or a pooled connection stays open during an SMTP or HTTP call.
- A6. An agent's text can skip pacing (quiet hours, the rate limit, the digest).
- A7. A principal can read or change the delivery settings of another principal.
- A8. A webhook secret or an SMTP password appears in a log, a metric or an API response after
  its first display.

## 3. Constraints

- Postgres is the source of truth (ADR-0028 (a)). Times that decide correctness (claim leases,
  backoff, quiet hours) use the database clock.
- The run commit is one transaction (`run_commit/commit.rs`). The outbox insert joins it. It must
  not change the lock order: the lease row first.
- Every outbox message is a CloudEvents 1.0 JSON event, wire-compatible with IAM's envelope, built
  with `paigasus-cloudevents`. Extensions: `schemaversion`, `actorprn`, `correlationid`, `threadid`.
  The `type` starts with `agents.` (ADR-0028 (e)).
- The host runs Helikon's `TokioRunner`. Tools are Helikon `Tool<Ctx>` implementations, each with a
  `RiskTier` (SMA-793).
- `deny.toml` bans `aws-lc-rs`. A new TLS-using crate (SMTP) must use the `ring` provider.
- Migrations are raw SQL in `adapters/persistence/migration`, numbered from `m0009`.
- Configuration follows `Config` in `config.rs`: Figment defaults, `agent-host.toml`, then
  `AGENT_HOST_*` environment variables. Secrets come from files or the environment.

## 4. Approaches

The approach for the dispatcher was chosen in the brainstorm.

| Approach | Trade-off | Decision |
|---|---|---|
| **Postgres delivery rows and a polling loop.** One `outbox_delivery` row per (message, channel). A loop claims the head delivery of one channel with `SKIP LOCKED`, sets a short claim lease, commits, sends, then writes the result in a second short transaction. | Reuses the timer scheduler pattern. Pacing state lives next to the rows. Two transactions per delivery. | **Chosen.** |
| IAM-style relay: one transaction locks a batch, sends, writes results. | Simplest. Holds row locks and a pooled connection during SMTP and HTTP calls. | Rejected (A5). |
| Relay to NATS JetStream, channel workers consume. | Fits "NATS is the fan-out". Pacing, order and the digest still need Postgres state. Makes NATS required for delivery. | Rejected for v1 (N3). |

Other decisions from the brainstorm:

| Question | Decision | Rejected |
|---|---|---|
| Who sets the delivery target | The principal sets their own channels and quiet hours. An org admin can always set or change them. | The agent picks a channel per message. An admin sets one target per inbox. |
| Email addresses | A principal can enable email only for their IAM account email. An org admin can set any address. | Any address with a confirmation link (adds a verification flow). Any address with no check (spam relay). |
| Webhook rules | HTTPS only. No private, loopback or link-local address. A host-made signing secret, shown once. | — |
| Pacing exceptions | Only host-made messages (the `ApprovalRequest` of SMA-795) skip quiet hours and the digest. Agent messages always follow pacing. | The agent marks a message urgent. No exceptions. |

## 5. Design

### 5.1 The model

```
run ──send_message──▶ outbox_message (1 per message, written in the run commit)
                          │ fan-out at commit, 1 row per enabled channel
                          ▼
                     outbox_delivery ──dispatcher──▶ Channel (webhook | email)
                          │ state: pending → sending → sent | pending(retry) | dead | digested
                          ▼
                     delivery_channel (per principal, owned by delivery_settings)
```

- An **outbox message** is what the agent said: one row per `send_message` call that the run
  committed.
- A **delivery** is one attempt-series to deliver one message to one channel.
- A **channel** belongs to a principal's delivery settings: kind `webhook` or `email`, its target,
  `enabled`, and its pacing.

### 5.2 The `send_message` tool

- Name `send_message`. Arguments: `body` (required, plain text or Markdown, max 16 KiB) and
  `subject` (optional, max 200 characters, one line). The tool rejects other arguments.
- Risk tier **`ExternalWrite`** (decided at Gate 1). The message leaves Paigasus, and
  `permission/tier.rs` names an email as the example of `ExternalWrite`. So an org rule on
  `external_write` also covers this tool, and the Gateway screen checks each call (high risk).
- The default agent policy (`paigasus-kernel/src/agent_policy/default.rs`) gets one new rule, so
  the tool works with no tenant policy:

  ```cedar
  @id("default-unattended-send-message")
  permit(principal, action == Pgs::Agents::Action::"InvokeToolUnattended", resource)
  when { context.tool == "send_message" && context.tool_risk == "external_write" };
  ```

  `default-invoke` already permits `external_write`, and `default-detector-block` still forbids a
  call with a finding at `high` or above. The schema does not change (`context.tool` exists).
  IAM and the agent host read the same text, so both move together with the kernel release. An org
  with its own agent policy set must permit `send_message` for `InvokeToolUnattended` by name, or
  every message is deferred, which acts as a deny until SMA-795. The tool's refusal text then says
  that the org policy blocks it.
- Effect `ToolEffect::Write`. The tool appends to a run buffer (`OutboxWorkspace`, the same pattern
  as `MemoryWorkspace`). It does not touch the database. `build_agent` gets the outbox workspace
  next to the memory workspace. (The timer tools are not registered for a run yet, and the commit
  has no timer step. When SMA-788's step is wired, it goes after the outbox step in the slot that
  `commit.rs` reserves.)
- NUL characters in `body` and `subject` become U+FFFD (§5.14).
- No channel: the worker reads the inbox principal's enabled channels at run start (one query,
  with the agent definition). If there is none, the tool returns a refusal text to the model:
  "No delivery channel is set for this principal. The message was not queued." Nothing is
  buffered, and `/messages/recent.md` does not change (my call). A channel that is added during the
  run applies from the next run.
- Limit per run: at most 5 messages (configurable, `outbox.max_messages_per_run`). The sixth call
  returns a refusal text to the model, not an error.
- The tool result tells the model that the message is queued, not delivered.
- The worker seals the buffer and puts the messages in a new `RunRecord.outbox` field.
- `build_agent` registers the tool when the agent definition lists `send_message`.
  `KNOWN_TOOLS` gets `send_message`. Agent definitions that do not list it cannot send.

### 5.3 The run commit

The commit (`run_commit/commit.rs`) gets one new step, after the memory step (step 5) and before
the events step (step 6), in the `Completed` and `Stopped` arms only. The `Deterministic` arm
writes no outbox rows, because it discards the session of the run.

1. Insert one `outbox_message` row per buffered message, with the CloudEvent id, the thread id of
   the run and the run id.
2. Read the inbox principal's enabled channels (`delivery_channel`) in the commit transaction, and
   insert one `outbox_delivery` row per (message, channel), state `pending`. The tool refused when
   no channel existed at run start (§5.2). If all channels were disabled or deleted during the run,
   the message row stays with no delivery, and the metric `agent_host_outbox_undeliverable_total`
   counts it.
3. Add the summary lines to `/messages/recent.md` through the memory change set of the run (§5.9),
   so the memory step writes them in the same transaction. The worker builds this change before
   the commit, so the memory step stays one step.
4. Set `run.report` to `message` when the run inserted at least one outbox message, else `silent`
   (§5.10).

A discarded run writes nothing (A1). A retried commit is harmless, because the `run` row update
guards on `status = 'running'`.

Fan-out at commit time (my call): a channel that the principal adds later does not receive older
messages.

**Channel changes while deliveries wait (my calls).**

- The dispatcher reads the target, the secret and the pacing of a channel at send time, not from a
  snapshot. A changed target or a rotated secret applies to waiting deliveries.
- **Disable means pause.** A disabled channel gets no new deliveries at commit, and the dispatcher
  does not claim its waiting deliveries. If the channel is enabled again, they go out in order. If
  it stays disabled, the age rule (§5.5) makes them `dead` after 7 days.
- `DeleteChannel` locks the channel row `FOR UPDATE` first. This waits for any run commit that is
  inserting deliveries for that channel (it holds `FOR KEY SHARE` through the foreign key). Then
  it marks the waiting deliveries of the channel `dead` with `last_error = 'channel deleted'`,
  then deletes the channel. `outbox_delivery.channel_id` is `ON DELETE SET NULL`, so the console
  still shows the rows. A run commit that starts after the delete does not see the channel.

### 5.4 Delivery settings

Tables (one settings row per (org, principal), many channels per settings row):

- `delivery_settings (org_id, principal_id, time_zone, quiet_start, quiet_end, updated_at,
  updated_by)`, primary key `(org_id, principal_id)`. `time_zone` is an IANA name, checked with
  the existing `TzResolver`. `quiet_start` and `quiet_end` are local times. Both null means no
  quiet hours. A window can cross midnight (22:00 to 07:00).
- `delivery_channel (id, org_id, principal_id, kind, target, enabled, rate_limit_per_hour,
  secret_ciphertext, secret_key_id, created_at, updated_at, updated_by)`. `kind` is `webhook` or
  `email` (CHECK). At most one channel per (org, principal, kind) in v1 (unique constraint, my
  call: it keeps the API and the console simple).

Settings belong to the principal, not to an inbox. So every agent that acts for the principal in
that org uses the same channels.

**API.** A new gRPC service `DeliverySettingsService` in `agents/v1`, on the agent host, next to
`AgentService`, with matching HTTP routes under `/v1/orgs/{org}/principals/{principal}/delivery`,
as `AgentService` has both (my call; the console of SMA-799 can use either). Every request names the org with an `org_prn` field, as `AgentService` does
(`org_of` in `agent_service.rs`), and the principal with `principal_prn`. One principal can be an
inbox principal in several orgs, and has separate settings in each.

- `GetDeliverySettings(org_prn, principal_prn)`, `PutDeliverySettings(org_prn, principal_prn,
  time_zone, quiet_hours)`.
- `PutChannel(org_prn, principal_prn, kind, target, enabled, rate_limit_per_hour)`,
  `DeleteChannel(org_prn, principal_prn, kind)`.
- `RotateWebhookSecret(org_prn, principal_prn)`: returns the new secret once.

**Authorisation.**

- **Self path.** The caller's parsed `PrincipalId` equals the parsed `principal_prn` (not a string
  comparison), the caller may act in the org, and the principal has at least one inbox in that
  org. "May act in the org" uses the same rules as `authorize_org` (`application/auth.rs`): for an
  API key, `key_scope_allows` must allow the org; for an OIDC caller, the org must be in its
  memberships. So a service-account key scoped to org A cannot change that account's settings in
  org B. This is a new owner path; `auth.rs` says "There is no owner path" today, and that comment
  changes with it.
- **Admin path.** Otherwise the caller needs `ManageAgents` on the org (the `agent_admin`
  template), through `authorize_org`. My call: reuse `ManageAgents`, so IAM needs no new action.
  The admin path also requires that the principal has at least one inbox in the org, so an admin
  cannot make settings for a principal who has no agent there (`NotFound`).
- Any other caller gets `PermissionDenied`, and the response does not show whether the principal
  has settings (A7).
- Every write records `updated_by` (the caller PRN). An admin change is visible to the principal
  in `GetDeliverySettings`.

**Email target rules (decision A).**

- A principal who sets their own email channel cannot type an address. The host reads the email of
  the caller's IAM user through `WhoAmI` and stores it as the target (§5.11). A `target` in the
  request is rejected with `InvalidArgument` on this path.
- An org admin can set any syntactically valid address.
- A service account has no IAM email. Only an org admin can set its email channel.
- If the principal's IAM email changes later, the stored target does not change (my call). The
  principal can call `PutChannel` again to refresh it.

**Webhook target rules.**

- The URL must be `https`, with a host name or a public IP, and no user info.
- **Address rules.** An address is allowed only if it is globally reachable per the IANA IPv4 and
  IPv6 Special-Purpose Address Registries. This denies, among others: 0.0.0.0/8, 10/8,
  100.64/10, 127/8, 169.254/16, 172.16/12, 192.0.0/24, 192.168/16, 198.18/15, 224/4, 240/4,
  ::/128, ::1, fc00::/7, fe80::/10, ff00::/8, 64:ff9b::/96 (NAT64), 2002::/16 (6to4) and 2001::/32
  (Teredo). IPv4-mapped (`::ffff:a.b.c.d`) and IPv4-compatible IPv6 addresses are converted to IPv4
  before the check. One shared function implements the rules, with a table-driven test.
- At write time the host rejects an IP literal that fails the rules. At send time the webhook
  adapter applies the rules to every resolved address (§5.7). Redirects are not followed.
- **No oracle.** Every rejection, at write time and at send time, uses one generic text ("target
  not allowed or not reachable"). NXDOMAIN, a private address and a connect failure give the same
  text to the API and in `last_error`, so a principal cannot map internal DNS names.
- A development flag `outbox.webhook.allow_private_targets` (default `false`) allows private
  targets for local tests. `Config::validate` logs a warning when it is on.
- The host makes a 32-byte random secret when it creates the channel and on
  `RotateWebhookSecret`. The API returns it once. The host stores it encrypted (§5.12).
- Rotation grace (my call): after a rotation the host keeps the previous secret for 24 hours and
  sends two signatures in `webhook-signature` (space-separated, as the Standard Webhooks spec
  allows). So a retried old message still verifies at a receiver that has not updated yet. The
  host keeps one previous secret only: a second rotation inside the 24 hours ends the grace of
  the secret from before the first rotation.

### 5.5 The dispatcher

A new loop `application/outbox_loop.rs`, spawned in `main.rs` when `outbox.enabled` is set, like
the scheduler loop. It never returns an error.

**Lanes.** A lane is the set of deliveries with one key `(channel_id, inbox_id, exempt)`, where
`exempt` is the `pacing_exempt` flag of the message. Order holds within a lane (G6). An exempt
message (the `ApprovalRequest` of SMA-795) and an agent message of the same inbox are in
different lanes and have no order between them, so an approval request never waits behind held
agent messages.

**Order key.** `seq` is a bigint identity on `outbox_message`. The run commit inserts it while it
holds the inbox's lease row lock (`FOR UPDATE`, until COMMIT), and the commits of one inbox are
serialised by that lock. So within one inbox, `seq` order is commit order, and a later `seq` never
becomes visible before an earlier one. Across inboxes there is no such guarantee, and G6 does not
need one.

**Lock order (all new code).** The lease row, then the channel row, then delivery rows in `seq`
order. The run commit takes the lease row (as today), then `FOR KEY SHARE` on the channel rows
(through the foreign key insert). The dispatcher takes `FOR NO KEY UPDATE` on the channel row,
which does not conflict with `FOR KEY SHARE`, so a run commit never waits for the dispatcher.
`DeleteChannel` takes `FOR UPDATE` on the channel row, which waits for a run commit that is
inserting deliveries for that channel.

Each pass:

1. **Claim (transaction 1, short).**
   1. Select candidate lane heads: deliveries in state `pending` with `not_before <= now()` (or
      `sending` with `claim_expires_at <= now()`), that are the oldest not-final delivery of their
      lane (`sent`, `dead` and `digested` are final), on a channel whose `fault_until` is null or
      passed, and whose `kind` this replica can send (a replica with no `outbox.smtp` skips
      `email`). Paced lanes also skip channels whose `paced_until` hint is in the future (§5.6).
   2. Lock the channel row of one candidate with `FOR NO KEY UPDATE SKIP LOCKED`. A locked channel
      is skipped for this pass. So one channel is decided by one worker at a time.
   3. Read the database `now()` and decide pacing in Rust (§5.6) with the channel row, the
      settings row and the counts. If pacing holds the lane, write the `paced_until` hint, mark the
      ready deliveries of the lane `held = true`, commit, and go to the next candidate.
   4. Lock the head delivery and, for a digest, the deliveries after it (§5.6), in `seq` order,
      with plain `FOR UPDATE` (no `SKIP LOCKED`). Stop at the first delivery that is not ready.
   5. Set `state = 'sending'`, `claim_expires_at = clock_timestamp() + claim_ttl`, and increment
      `attempts` and `claim_seq` on the head only. For a digest, write one new `digest_id` on every member. Commit.
2. **Send (no transaction).** Build the CloudEvent, call the channel adapter with a timeout
   (`outbox.send_timeout_secs`, default 30 s). The send, plus the record (limit 10 s), plus 5 s
   must stay below `claim_ttl`, default 120 s.
3. **Record (transaction 2, short).** Lock the channel row (`FOR NO KEY UPDATE`), then the
   deliveries. Guarded on `state = 'sending' AND claim_seq = $claimed` of the head. `claim_seq` is a
   per-delivery counter: every claim increments it, and redrive does not reset it, so a stale
   claim never matches again. Back-off deadlines use `clock_timestamp()` after the channel lock:
   - success: the head becomes `sent` with `sent_at`, the other digest members become
     `digested`; store the provider id if one came back;
   - delivery error (transient): back to `pending`, `not_before = clock_timestamp() + backoff(attempts)`,
     `last_error`; the `digest_id` stays;
   - delivery error (permanent): `dead`, `last_error`; for a digest, every member is `dead`;
   - channel fault: back to `pending` with the attempt given back, and the channel gets
     `fault_until = now() + backoff(fault_count)` and `fault_count + 1` (below). A success resets
     `fault_count`.
   Zero rows updated means a newer claim took the delivery. The loop logs it and moves on.

**A head with a `digest_id`.** When the dispatcher claims a head that already has a `digest_id`
(a retry, or a crash after the send), it sends the same members with the same `digest_id` again. It
does not add new members. So a retry has a stable idempotency key, and no message arrives once alone
and again inside a digest.

**Retries are bounded by age, not by count.** A transient delivery error retries with backoff
`base * 2^(attempts-1)`, base 30 s, cap 1 h, with no attempt limit. A delivery goes `dead` only
when it gets a permanent error, or when it is older than `outbox.max_age_hours` (default 168,
7 days). The age starts at the message's `created_at`, or at `redriven_at` after a redrive. So an
outage shorter than 7 days delays delivery and loses nothing. The dispatcher applies the age rule
at claim time and writes `last_error = 'expired'`.

**Error classes.** The adapter returns one of three classes:

- **Delivery transient**: webhook connect error, timeout, 408, 425, 429, 5xx; SMTP 4xx on a
  recipient.
- **Delivery permanent**: webhook 400, 413, 415, 422; SMTP 5xx on a recipient (for example 550 "no
  such user"). Only this delivery is affected.
- **Channel fault**: the receiver or the host configuration is wrong, not this message. Webhook
  401, 403, 404, 410; a target that fails the address check at send time; a secret that does not
  decrypt. SMTP authentication (530, 535), TLS and connection errors to the relay. A channel fault
  pauses the channel with backoff (cap 1 h) and keeps every delivery `pending`. An SMTP
  authentication or TLS fault is a host fault: it pauses all email sends of the replica with an
  in-memory pause and the same backoff, and logs one error per pause. The metric
  `agent_host_outbox_channel_faults_total{kind,reason}` counts faults. The age rule still applies,
  so a channel that stays broken for 7 days ends with `dead` deliveries.

**Outage and order (the "done when").** While a channel fails, the head of each of its lanes stays
`pending` with a growing `not_before` (or the channel has a `fault_until`), and the later
deliveries of that lane wait behind it. Nothing is deleted. Other channels and other principals
continue. When the channel recovers, each head goes out, then the rest of its lane in `seq` order.
A head that reaches `dead` unblocks its lane. That loses order for nothing that was sent, and the
console shows the dead delivery.

**Dead deliveries.** `DeliverySettingsService` gets `ListDeadDeliveries(org_prn, principal_prn,
page)` and `RedriveDelivery(org_prn, principal_prn, delivery_id)`, with the authorisation of §5.4.
A redrive sets a `dead` delivery back to `pending` with `attempts = 0`, `redriven_at = now()`, no
`digest_id` and a cleared `last_error`. It keeps its `seq`. So it becomes the head of its lane
again if it is the oldest not-final delivery of the lane, and it then blocks the later ones until
it is sent. A later delivery that is already `sent` stays sent. IAM's `ReplayOutboxDeadLetter` is
the precedent. A redrive of a delivery whose channel was deleted returns `FailedPrecondition`.

**At-least-once.** A crash after the send and before transaction 2 lets the claim expire, and the
delivery goes out again with the same idempotency key (§5.7, §5.8).

**Pass shape.** The loop claims and sends deliveries of different channels concurrently, up to
`outbox.concurrency` (default 8). It ticks at `outbox.poll_interval_secs` (default 2 s) and runs
again at once when a pass was full. It reads the shutdown watch between deliveries. On shutdown it
does not start new claims and lets in-flight sends finish within the timeout. An unfinished claim
expires and is retried.

**A NULL channel.** A not-final delivery whose `channel_id` is null is marked `dead` with
`last_error = 'channel deleted'` by the dispatcher. `DeleteChannel` already marks them under its
channel lock (§5.3), so this is a guard only.

### 5.6 Pacing

Pacing is per channel (one channel belongs to one principal in one org). It is decided in
transaction 1, under the channel row lock (§5.5), so two workers or two replicas cannot both pass
the same limit.

**Where the time zone math runs (my call).** Rust decides pacing, with `jiff` and the same bundled
time zone data that `TzResolver` uses, so validation and evaluation agree. The inputs are the
database `now()`, read in transaction 1, the settings row, and two counts. The decision is
recomputed at every claim. The column `paced_until` on the channel is only a hint that lets the
candidate query skip a held channel. It is never the reason a send is allowed. A stale or null hint
is harmless: the claim decides again. A settings change clears the hint.

**Paced lanes.** A paced delivery may go out now when both are true:

- **Quiet hours.** The local time of `now()` in the settings' `time_zone` is outside the window
  `[quiet_start, quiet_end)`. A window can cross midnight. On a DST day, `jiff` gives the local
  time; a window of 22:00 to 07:00 ends at 07:00 local time, whatever the day's length, and a
  local time that does not exist (spring forward) moves to the next valid instant. When the lane
  is held, the hint is the window end as a UTC instant.
- **Rate limit.** The count of the channel's paced deliveries that are `sent` with `sent_at` in the
  last hour, plus those in state `sending`, is below `rate_limit_per_hour` (default 10, an org
  admin or the principal can change it, minimum 1, maximum 120). A digest counts as one. When the
  lane is held, the hint is the oldest such `sent_at` plus one hour.

**Exempt lanes** (decision B). An exempt delivery ignores quiet hours and is never part of a
digest. It has its own rate limit, `outbox.exempt_rate_limit_per_hour` (host config, default 30),
counted over the exempt sends of the channel only. So agent messages cannot use up the allowance of
an approval request, and an approval request does not use up the agent's allowance (my call). A
message from `send_message` is never exempt (A6).

**Digest.** A digest combines the messages that pacing held:

- When transaction 1 decides that pacing holds a paced lane, it marks the ready deliveries of that
  lane `held = true`.
- When pacing allows a send and the head is `held`, the dispatcher claims the head and the
  deliveries directly after it in `seq` order that are also `held` and ready, up to
  `outbox.digest_max_items` (default 50). It stops at the first delivery that is not held or not
  ready (members are locked in `seq` order with plain `FOR UPDATE`, §5.5), so a digest never skips a delivery and never goes ahead of a head in backoff.
- A single held delivery goes out as a normal message. A burst that pacing did not hold (for
  example a run that sends two messages) goes out as single messages, in order.
- The digest lists each message in `seq` order with its time, subject and thread. Each item keeps
  its body, cut to `outbox.digest_item_max_chars` (default 2000 characters).
- A digest is one CloudEvent of type `agents.outbox.digest`, with `id` the `digest_id`. Its
  `threadid` is the thread of the newest item, and `data` lists the thread of each item (N1).
  The email `Message-ID` uses the `digest_id`.
- Digests are per lane, so the messages of two agents do not share a digest (my call). Pacing is
  per channel, so each lane's digest counts once against the channel's rate limit.

### 5.7 The webhook channel

- `POST` to the target, body `application/cloudevents+json`, one CloudEvent: `type`
  `agents.outbox.message` (or `agents.outbox.digest`), `source`
  `urn:paigasus:agents:outbox`, `id` the outbox message id (the digest id for a digest),
  `threadid`, `correlationid` the run id, and `data` the proto3 JSON of `agents.v1.OutboxMessage`
  (`subject`, `body`, `inbox_prn`, `agent_id`, `created_at`, and for a digest the item list).
- Signature headers, in the style of the Standard Webhooks spec (my call):
  `webhook-id` (the CloudEvent id), `webhook-timestamp` (Unix seconds) and `webhook-signature`
  (`v1,` plus base64 HMAC-SHA256 over `id.timestamp.body` with the channel secret). A receiver
  dedups on `webhook-id`.
- One shared `reqwest` client with the ring rustls provider, `.no_proxy()` (a proxy from
  `HTTPS_PROXY` would bypass the address check), no redirects, a connect and a total timeout, and
  a custom `dns_resolver` that resolves the host name and drops every address that fails the
  address rules of §5.4. If no address is left, the send is a channel fault. TLS still uses the host
  name for SNI and the certificate check, and the client connects only to an address that the
  resolver checked, so a DNS rebinding cannot reach a private address (A4).
- The target URL's path and query can hold a credential (for example a Slack-style hook URL). Logs,
  metrics, `last_error` and API responses other than to the owner show only the scheme and host.

### 5.8 The email channel

- `lettre` with `default-features = false` (the defaults pull `native-tls`) and the `rustls`,
  ring, `tokio1`, `builder` and `smtp-transport` features (no `aws-lc-rs`, `deny.toml`). STARTTLS
  or implicit TLS by config. An optional `outbox.smtp.extra_ca_bundle_path` adds a CA to the webpki roots (it
  does not replace them), as `rs/CLAUDE.md` requires a choice.
- A replica with no `outbox.smtp` never claims `email` deliveries (§5.5).
- Config `outbox.smtp`: `host`, `port`, `tls` (`starttls` | `implicit` | `none`, `none` only with
  a dev flag), `username`, `password_file`, `from` (one fixed sender address). The email channel
  is off when `outbox.smtp` is not set, and `PutChannel` for `email` then returns
  `FailedPrecondition`.
- Headers: `From` the configured sender, `To` the channel target, `Subject` the message subject or
  "Message from <agent name>", `Message-ID` `<outbox-message-id.thread-id@host-domain>` (N1),
  and `X-Paigasus-Message-Id` the outbox message id (the idempotency key).
- Body: `text/plain` only in v1 (my call). Markdown is sent as plain text.

### 5.9 `/messages/recent.md`

- The worker adds one line per queued message to the memory change set of the run, before the
  commit: `- <UTC time> · <subject or first 80 chars of body>`. Newlines and control characters in
  the summary become spaces.
- **Newest first.** `run_start_context` loads only the first 8,192 bytes of a file
  (`memory/caps.rs`). So the host inserts new lines at the top, and drops lines from the bottom.
  The file keeps at most 20 lines and at most 4,096 bytes. Each line is at most 256 bytes, cut at a
  character boundary.
- **Merge rule (my call).** The worker builds the host change after the run ends and before it
  seals the memory change set. The base is the agent's own pending change to the file if the run
  made one, otherwise the content that the run read at start. If the agent deleted the file in this
  run, or the file did not exist, the base is empty. The host inserts its lines at the top of that
  base and trims. The result replaces the agent's change in the set, so the set holds one change
  for the path, with the version that the run read at start.
- **The fallback commit.** When the commit falls back to the `Deterministic` arm (an unencodable
  row, `run.rs` F6), the worker removes the host's `/messages/recent.md` change from the memory
  set, because that arm writes no outbox rows. A test covers it.
- **Conflict.** Runs of one memory scope (agent, principal) belong to one inbox and are serialised
  by its lease, and the dispatcher never writes the file. So a conflict comes only from an edit
  outside a run (for example the console). It fails the commit with `MemoryRejected`, as every
  memory conflict does today.
- **Caps (my call).** If the host change alone would make the commit exceed a memory cap, the
  worker drops the host change, keeps the messages, logs a warning and counts
  `agent_host_outbox_recent_skipped_total`. A routine report never fails a run for a cap.
- The file is in `LOADED`, so the next run sees it. The agent can also write it.
- The memory commit at the commit step needs the Postgres memory store. The S3 store is already
  refused for the worker pool (`Config::validate`), so this adds no new limit.
- The line says "queued", not "delivered". A message that later goes `dead` stays in the file
  (accepted; the console shows dead deliveries).

### 5.10 The `silent` outcome

- `run.status` keeps its values (`completed`, `stopped`, …). A new nullable column
  `run.report` (`message` | `silent`, CHECK) is set in the commit of a `completed` or `stopped`
  run. Other statuses leave it null. SMA-795 extends the CHECK when a `deferred` run needs a
  value.
- The metric `agent_host_runs_total` gets no new label. A new counter
  `agent_host_run_reports_total{report}` counts the two values.

### 5.11 IAM: read the caller's own email

The host needs the IAM email of a user principal who sets their own email channel (§5.4). The
agent host has no IAM service credential: it calls IAM only with the caller's own credential
(`adapters/iam/client.rs`). So the read is a self-read.

- IAM adds a field `email` to `WhoAmIResponse` (a new field number, so the change is
  wire-compatible). It is the email of the caller's user, or empty for a service account.
- The host calls `WhoAmI` with the caller's credential on the self path of `PutChannel` for
  `email`. An empty email gives `FailedPrecondition` ("no IAM email for this principal").
- Deploy order: IAM first. An older IAM does not send the field, which reads as empty, so the self
  path fails closed with `FailedPrecondition`. The admin path does not call IAM for the address.
- No new Cedar action and no service account are needed. This is the only IAM change in this
  issue.
- Assumption, written down: IAM copies the IdP `email` claim at first sign-in with no
  `email_verified` check (`authenticate_token.rs`). Decision A trusts the IdP. An IdP that lets a
  user set an unverified email would let that user receive agent mail at that address. This is the
  same trust IAM already places in the claim. A later IAM issue can check `email_verified`.

### 5.12 Secrets at rest

- Webhook secrets are encrypted with AES-256-GCM (`ring::aead`, already in the dependency tree)
  under a host key from `outbox.secret_key_file` (32 bytes), with a random 96-bit nonce per
  encryption and the channel id as associated data, so a ciphertext copied to another row does not
  decrypt. `secret_key_id` names the key, so a later key rotation can keep old rows readable.
- The secret never appears in a log, a metric or a response other than the create or rotate
  response (A8). The `Debug` implementation of the type redacts it.
- `PutChannel` for `webhook` and `RotateWebhookSecret` return `FailedPrecondition` when the host
  has no key file. The dispatcher treats a missing key or a decrypt failure (for example replicas
  with different keys) as a channel fault (§5.5), counted by
  `agent_host_outbox_channel_faults_total{reason="secret"}`. No start-up database read is needed.

### 5.13 Message kinds for SMA-795

- `OutboxPayload` (`#[non_exhaustive]`) gets `ApprovalRequest { … }` as a placeholder variant
  whose fields SMA-795 defines. This issue adds the `pacing_exempt` column on `outbox_message`
  and the rule that only host code can set it. `send_message` always writes `false`.
- The webhook `type` for it is `agents.outbox.approval_request`. SMA-795 adds the payload, the
  card rendering and the approval link.

### 5.14 Tables (migration m0009)

- `outbox_message (id uuid pk, seq bigint identity, org_id, inbox_id, thread_id, run_id,
  principal_id, kind text CHECK, subject text null, body text, payload jsonb,
  pacing_exempt bool, created_at)`.
- `outbox_delivery (id uuid pk, message_id fk, channel_id fk, seq bigint, state text CHECK
  (pending | sending | sent | dead | digested), attempts int, not_before timestamptz,
  claim_expires_at timestamptz null, sent_at null, digest_id uuid null, held bool,
  redriven_at timestamptz null, last_error text null, provider_id text null, inbox_id,
  exempt bool)`. `inbox_id` and `exempt` are copied from the
  message, so the lane key is on the row. `channel_id` is `ON DELETE SET NULL`. Index on
  `(channel_id, inbox_id, exempt, seq) WHERE state NOT IN ('sent','dead','digested')`, and a
  partial index on `not_before` for pending rows.
- `delivery_settings` and `delivery_channel` as in §5.4, plus `delivery_channel.paced_until` and
  `delivery_channel.previous_secret_ciphertext` with `previous_secret_expires_at` (§5.4, §5.6).
- `run.report` as in §5.10.
- Retention: `sent`, `digested` and `dead` rows older than `outbox.retention_days` (default 30)
  are deleted by the dispatcher in small batches, together with the message row when all its
  deliveries are gone.

### 5.15 Configuration

`OutboxConfig` in `config.rs`, like `TimersConfig`: `enabled`, `poll_interval_secs`,
`concurrency`, `claim_ttl_secs`, `send_timeout_secs`, `max_age_hours`, `backoff_base_secs`,
`max_messages_per_run`, `exempt_rate_limit_per_hour`, `digest_max_items`,
`digest_item_max_chars`, `retention_days`, `secret_key_file`, `webhook.allow_private_targets`, and
`smtp`. `Config::validate` checks `send_timeout + 10 s (record limit) + 5 s < claim_ttl`, and `retention_days * 24 >
max_age_hours`.

`outbox.enabled = false` turns off only the dispatcher. `send_message` still queues messages, so
no message is lost while a dispatcher is off. The gauge of the oldest pending delivery age shows
the backlog, and the host logs one warning at start when the worker pool runs without a
dispatcher.

### 5.16 Observability

Counters: `agent_host_outbox_messages_total`, `agent_host_outbox_deliveries_total{kind,result}`
(`sent`, `retry`, `dead`), `agent_host_outbox_digests_total`, `agent_host_outbox_undeliverable_total`,
`agent_host_run_reports_total{report}`. Gauges: oldest pending delivery age per kind, and the count
of dead deliveries. Names go into `paigasus-observability/src/names.rs`, which the
`observability-drift` gate checks.

## 6. What is left to the builder

- Exact Rust type and module names, within the semantics above.
- The SQL of the claim query, as long as it keeps the rules of §5.5 and §5.6 and is covered by the
  tests in §9.
- Whether the dispatcher shares a module with the scheduler loop's helpers (backoff, error class).
- The proto field numbers and message layout of `DeliverySettingsService` and `OutboxMessage`.

## 7. Risks

- R1. A dead head unblocks its lane, so a later message can arrive before a message that never
  arrived. Accepted: the dead message is visible, and it can be redriven.
- R2. At-least-once delivery can send a message twice after a crash. Receivers dedup on the id.
  Email has no reliable dedup, so a person can see a duplicate mail.
- R3. Fan-out at commit time: a principal who adds a channel later does not get older messages.
- R4. The IAM email is copied at `PutChannel` time and can go stale.
- R7. Messages of two agents of one principal can arrive in either order (decision A on order).
- R5. `/messages/recent.md` says "queued" for a message that can later go dead.
- R6. `send_message` is `ExternalWrite` (§5.2). Each call goes through the Gateway screen, which
  adds latency and cost per message. An org with its own policy set must permit the tool by name.
- R8. A channel that stays broken for 7 days ends with `dead` deliveries (the age rule).

## 8. Order of work

1. The default policy rule in `paigasus-kernel` (§5.2). Domain types in `agent-host-core`: outbox message and delivery, states, pacing rules (pure,
   unit-tested), the `Channel` port, replacing the provisional `Outbox` port.
2. Migration m0009 and the Postgres stores.
3. `send_message` tool, `OutboxWorkspace`, `RunRecord.outbox`, the commit step, `run.report`,
   `/messages/recent.md`.
4. Delivery settings: proto, gRPC and HTTP routes, authorisation, IAM `WhoAmI.email`, secret
   encryption, dead-delivery list and redrive.
5. Dispatcher loop without pacing, the webhook adapter, then the email adapter.
6. Pacing and the digest.
7. Config, metrics, `main.rs` wiring, docs.

Steps 1 to 5 are a working outbox. Step 6 can be a second PR if the first PR is too large.

## 9. Tests

- Commit: a discarded run, a `Deterministic` run and a lease-lost commit write no outbox row. A
  `completed` run with two messages writes two messages and one delivery per enabled channel, the
  `recent.md` lines and `report = 'message'`. A run with no message writes `report = 'silent'`.
- Tool: the per-run limit, argument validation, the tier `ExternalWrite`, the default policy permits `send_message` unattended and still defers another `external_write` tool, registration only when
  the agent lists the tool.
- Dispatcher (Postgres, Docker-gated like the other stores):
  - Outage: a fake channel fails for a simulated 2 days (many more attempts than a count limit
    would allow), then recovers. All messages arrive, in `seq` order per lane, none lost. This is
    the "done when" test. A second case goes past `max_age_hours` and expects `expired`.
  - Channel fault: a 401 pauses the channel and keeps every delivery `pending`; an SMTP 535 pauses
    email sends; a 400 makes only that delivery `dead`.
  - Digest retry: a crash after a digest send resends the same members with the same `digest_id`.
  - Dead deliveries: list and redrive; a redriven head blocks its lane until sent.
  - `DeleteChannel` racing a run commit leaves no `pending` row with a NULL channel.
  - Fallback commit: a run whose commit falls back to `Deterministic` writes no `recent.md` line.
  - Two inboxes of one principal on one channel: a head in backoff in one lane does not block the
    other lane. An exempt lane is not blocked by a paced lane in quiet hours.
  - A digest never skips a delivery that is not ready.
  - Two dispatcher instances on the same rows never send one delivery twice while both are alive.
  - A crash between send and record: the claim expires, the delivery goes out again with the same
    idempotency key.
  - Permanent error goes to `dead` at once. The age limit goes to `dead`. A dead head unblocks
    the channel.
  - A channel outage does not delay another channel of the same principal.
- Pacing: a send at 21:00 and a message queued at 23:00 with a 22:00 to 07:00 window: the 23:00
  message is held (the case that a stored single instant missed); two dispatcher instances on two
  lanes of one channel never pass the rate limit together; the rate limit holds the eleventh
  message in an hour; quiet hours across midnight in a non-UTC zone, on a DST day; a digest of three held messages is one send and marks two `digested`; an exempt
  message passes quiet hours but obeys the rate limit; a `send_message` message is never exempt.
- Webhook: the signature verifies with the secret; a private IP literal is rejected at write time;
  a host name that resolves to a private address is rejected at send time; redirects are not
  followed.
- Email: an SMTP test server in Docker (for example MailHog or smtp4dev) receives the mail with the
  expected headers.
- Settings API: self access, admin access with `ManageAgents`, denial of another principal with no
  information leak, the email rule for self (IAM email) and admin (any address), service account
  email only by admin, the secret shown once.
- Mutation checks: remove the per-channel head rule (order test must fail); remove the
  `pacing_exempt = false` write in the tool (exempt test must fail); remove the address check at
  send time (rebinding test must fail).

## 10. Accepted facts

- The principal owns their channels and quiet hours. An org admin can always overwrite them.
- Email decision A, the webhook rules, pacing exception B and dispatcher approach 1 were accepted
  in the brainstorm (2026-12-07).
- Order is per agent and channel, not per channel across agents (accepted after the builder check,
  2026-12-07).
- `send_message` is `ExternalWrite`, and the default policy permits it by name (Gate 1,
  2026-12-07). The spec was approved at Gate 1 on 2026-12-07.

## 11. Changes from the reviews

### Builder check (revision 1 to revision 2)

- Order: lanes `(channel, inbox, exempt)` replace the per-channel head. The run commit's lease lock
  makes `seq` safe within one inbox (§5.5, G6). Decided with Sven.
- Digest: per lane, contiguous, never ahead of a head in backoff (§5.6).
- Pacing math in Rust (`jiff`), stored as `paced_until`; Postgres only compares instants (§5.6).
- No channel at run start: the tool refuses and tells the model (§5.2).
- `org_prn` on every settings request; self access needs an inbox in that org (§5.4).
- `/messages/recent.md`: merge rule, cap rule, conflict scope (§5.9).
- Channel edit, disable, delete and secret rotation grace (§5.3, §5.4).
- Webhook address pinning with `resolve_to_addrs` (§5.7).
- IAM: `WhoAmI` gets `email`, because the host has no IAM service credential (§5.11).
- Confirmed: the SMA-793 default bundle allows `internal_write` unattended.

### Adversarial challenge (revision 2 to revision 3)

Verdict: NEEDS REWORK. Folded in:

- BLOCKER, quiet hours not enforced by one stored instant: pacing is now decided in transaction 1
  under the channel row lock, recomputed at every claim; `paced_until` is only a hint (§5.6).
- BLOCKER, outage longer than about 5 hours lost messages: transient retries are bounded by age
  (7 days), not by count; attempts count on the digest head only; dead deliveries can be listed
  and redriven (§5.5).
- MAJOR, fallback commit wrote "queued" lines: NUL replaced in body, subject and payload; the
  fallback drops the host's `recent.md` change (§5.9, §5.14).
- MAJOR, `DeleteChannel` race: one lock order (lease, channel, deliveries); `DeleteChannel` takes
  `FOR UPDATE` on the channel first (§5.3, §5.5).
- MAJOR, rate limit not enforced under concurrency: counted under the channel lock, `sending`
  included (§5.6).
- MAJOR, digest without a stable key: `digest_id` written on all members at claim; a retry resends
  the same members (§5.5).
- MAJOR, permanent errors killed whole lanes: a third class, channel fault, pauses the channel and
  keeps deliveries pending; SMTP auth and TLS faults pause email sends (§5.5).
- MAJOR, self path skipped the API-key scope: the self path uses the `authorize_org` rules and
  compares parsed ids (§5.4).
- MAJOR, SSRF rules incomplete: `.no_proxy()`, IANA special-purpose registries, mapped addresses
  converted, one generic error text; one shared client with a filtering resolver (§5.4, §5.7).
- MAJOR, key file rule could not be checked at start: `FailedPrecondition` at write time, a
  decrypt failure is a channel fault, AAD and random nonce (§5.12).
- MAJOR, tier of `send_message`: decided at Gate 1, option 1: `ExternalWrite` plus a by-name
  permit in the default policy (§5.2).
- MINOR, all folded in: `WhoAmI` in §8; no `TimerWorkspace` precedent; `recent.md` newest first
  with byte limits; digest only for held messages; exempt order stated in G6; disable means pause;
  the `email_verified` assumption; webhook URL path not logged; `lettre` features and CA file;
  `run.report` CHECK note; HTTP routes.
- QUESTIONS, answered in the spec: `outbox.enabled = false` still queues (§5.15); exempt messages
  have their own rate limit (§5.6); the admin path requires an inbox in the org (§5.4); a replica
  with no SMTP does not claim email (§5.5); the digest `threadid` and `Message-ID` (§5.6).
