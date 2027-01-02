# SMA-1175: a change feed and an event for the routes of the external agents, in place of the poll of each org

- **Date:** 2027-01-01
- **Issue:** SMA-1175. It replaces the fix of SMA-1106.
- **Revises:** decision 14 of `2026-12-28-sma-1038-external-agents-design.md` ("part 1", section 7.3)
  and the matching text of ADR-0034. The ADR draft is `2027-01-01-sma-1175-adr-0040-draft.md`.
- **Pattern:** the policy event subscription of the gateway (SMA-752) and of the agent host (SMA-793).
- **State of the code:** read at `573aa72b`.
- **Reviews:** a builder check and an adversarial challenge, both on 2027-01-01. Section 16 records
  what they changed.

Marks: **[Owner]** is a decision of the owner. **[Read]** is a fact read in the source; nobody ran
the code for this document. **[Measured]** is a result of SMA-1106. **[Call]** is a decision of this
document, open for correction. Section 14 lists each call.

Short names: `GW` is `rs/crates/services/paigasus-gateway/src`. `AGH` is
`rs/crates/services/paigasus-agent-host/src`.

## 1. Problem and intent

The gateway keeps the routes of the external agents current with one `ListAgentRoutes` call for each
org in memory every 30 s, 4 calls at the same time **[Read]** (`GW/application/agent_routes.rs`,
`refresh_pass`). For each call the agent host calls IAM and reads its database.

- The cost grows with the number of orgs, not with the number of changes.
- One replica keeps about 1200 / (answer time in seconds) orgs inside the 300 s limit. Above that
  number, open streams end with `agent-registry-unavailable` and a new org gets the 503 while the
  agent host is healthy **[Measured]** (SMA-1106: at 5000 orgs and 1 s, 700 of 700 lookups of a new
  org were refused and all 5000 streams ended).
- The cache proves "the registry is reachable" for each org separately **[Read]** (`ended` reads
  `loaded_at` of the entry of its org). But that is one fact about the agent host.

The intent: the cost follows the number of changes. One replica holds 5000 and more orgs with open
streams. The three limits of decision 14 stay true.

## 2. Goals, non-goals, anti-goals

**Goals**

- G1. In the steady state, the number of calls from one gateway replica to the agent host is
  constant: one changes call each 30 s and one repair read each 2 s (8.7), for any number of orgs in
  memory.
- G2. A change of an agent applies to new calls and to open streams in the times of section 4, also
  when its event is lost.
- G3. The cache fails closed in an outage of the agent host, with the limits of today.
- G4. The liveness proof is one fact for the whole cache.
- G5. A lost event, a NATS outage and a missing NATS config change only the speed, never the result.
- G6. The acceptance test of the issue passes: 5000 orgs with open streams, an answer time of 1 s, no
  change, 1000 s: no stream ends and no new org is refused.
- G7. A difference between an entry and the registry that no change number showed does not stay for
  an unlimited time (8.7). One case has no limit, and 8.7 states it: an org whose last two loads
  failed, while 3 or more changed orgs hang for good.

**Non-goals:** a JetStream stream for these events; an outbox in the agent host; an event with the
content of a route; a faster first load of an org; a change of the model route cache or of the
policy caches; a console view.

**Anti-goals**

- A design where a signal of normal operation loads each org in memory again: a reconnect of NATS, a
  slow consumer, a start of the gateway, a lost event. That is the failure of SMA-1106 with a
  different trigger. A restore of the agent host database is not normal operation (section 9).
- A design that is correct only when each event arrives.
- An open mode.

## 3. Approaches

The owner decided the direction on 2027-01-01 **[Owner]**: the agent host pushes changes over NATS,
and a pull stays as the safety net. The open choice was the form of the pull.

| | Form | Calls in the steady state | Bytes in the steady state | Verdict |
|---|---|---|---|---|
| A | The poll of each org, at a longer period | grow with the orgs | grow with the orgs | Rejected: it keeps the ceiling and fails G1. |
| **B** | **One call: "which orgs changed after cursor X"** | **constant** | **constant** | **Chosen [Owner], 2027-01-01.** |
| C | One call with each org in memory; the answer has a version for each | constant | about 160 kB at 10 000 orgs, each 30 s | Rejected: the bytes and the database read grow with the orgs. It needs no cursor. |

B has one more effect: the pull finds each lost event in 30 s. So the event needs no guarantee, and
the agent host needs no outbox **[Call]** (section 7).

## 4. The limits

They replace the table of part 1, section 7.3. `T_pull` is the time of one changes call and `T_load`
is the time of one `ListAgentRoutes` call. Each is at most 3 s. `T_wait` is the wait of an org for one
of the 4 reload places (8.4): (changed orgs in front of it) / 4 × (answer time).

| Case | Time until a change applies |
|---|---|
| The event arrives | `T_wait` + `T_load`: about 1 s when few orgs change |
| The event is lost, the agent host answers | at most 30 s + `T_pull` + `T_wait` + `T_load` |
| The upper limit in each case: the org cannot be loaded, the wait is long, or the agent host is down | a new call: at most 300 s after the last time the gateway knew that the entry was current. An open stream: 300 s to 303 s. After that time the entry fails closed. |
| The agent host has no changes call (an old version, section 10) | as today: 30 s, with the ceiling of today |
| A difference that no change number showed (G7) | (entries in memory) × 2 s: 2.8 hours at 5000 orgs. No limit for an org whose last two loads failed while 3 or more changed orgs hang for good (8.7). |

While the gateway waits for the load of a changed org, it serves the old entry to new calls. So in
the worst case a disabled agent stays callable for 300 s, as today while the agent host is down.

One case moves the upper limit: a complete pull starts while the first load of an org runs. The notice
of that pull does nothing for the org, because it has no entry yet (8.3), but for the entry of that load
the time of the pull counts (`current_at`, 8.1). So the limit can be later by the time of the load, at
most `load_timeout` (3 s): a new call gets the old route for at most 303 s. An open stream ends later
by the same time. The same applies to a reload of an entry that is not covered.

Two limits stay or are new **[Call]**:

- **Many route changes.** When more than about 1200 / (answer time in seconds) orgs **in memory**
  get a route change in 300 s, the entries that the gateway could not load in time fail closed:
  their streams end with `agent-registry-unavailable`, and new calls get the 503 until the load is
  done. No single action of an operator changes so many orgs, with two exceptions: a reseal run,
  which section 5.3 removes, and a restore of the database (section 9).
- **Many first loads.** The first load of an org uses 4 places (today: 8, shared with the poll).
  When more than 4 / (answer time in seconds) orgs per second make their first call, for example
  after a restart of a gateway with thousands of active orgs, a first call can get the 503. This is
  the part of the known limit of SMA-1106 that stays.

## 5. The agent host: the change numbers

### 5.1 Two tables (migration `m0019`)

```sql
CREATE TABLE agent_route_head (
    only_row boolean PRIMARY KEY DEFAULT true CHECK (only_row),
    epoch uuid NOT NULL DEFAULT gen_random_uuid(),
    seq bigint NOT NULL DEFAULT 0
);
INSERT INTO agent_route_head DEFAULT VALUES;

CREATE TABLE agent_route_org (
    org_id uuid PRIMARY KEY,
    seq bigint NOT NULL,        -- the number of the last change of this org
    route_seq bigint NOT NULL   -- the number of the last change that is not only a reseal
);
CREATE INDEX agent_route_org_seq ON agent_route_org (seq);
```

- One row for each org that ever had a change. The table does not grow with the changes, so nothing
  prunes it.
- The migration makes no rows in `agent_route_org`.
- The epoch is new with each creation of the table. So a rollback of `m0019` and a later upgrade
  give a new epoch (section 10).

### 5.2 The write rule

Each write of the registry that calls `record_change` **[Read]** (`AGH/adapters/persistence/external_agents.rs`
lines 404, 502, 580, 615, 681: register, update, enable and disable, archive, set and clear of the
credential, reseal) does this in its transaction, as its last statements before the commit:

1. `SET LOCAL lock_timeout` to 5 s, as `run_commit` does **[Read]**. Then
   `UPDATE agent_route_head SET seq = seq + 1 RETURNING seq, epoch`. The row lock stays until the
   commit. So the numbers have no gap, and the order of the numbers is the order of the commits:
   **a snapshot that sees the head number h holds each change with a number up to h.** Without the
   lock, a reader could see number 8 before the transaction with number 7 commits.
2. Upsert `agent_route_org`: `seq` gets the new number. `route_seq` gets it too, but not for the
   action `ResealCredential`.

- The rule is "where the change row is written" **[Call]**. So it includes a change of only the
  description, as the poll of today does (the cache compares the complete route). No other write
  changes what `ListAgentRoutes` returns **[Read]**: there is no rename, no delete and no archive of
  an org for an external agent, and the statements for hosted agents filter on `kind = 'hosted'`.
- A probe claim and a health report write no change row and get no number.
- **A credential report that changes the stored `credential_result` gets a number** (Ruling 24 of the
  controller, 2027-01-02, after the merge of SMA-1047 part 2). In its transaction, as its last
  statements, it does step 1 and step 2 as a reseal does: `seq` gets the new number and `route_seq`
  stays. It writes no change row, and its event goes out as for each number (section 7). A report
  with the stored value, and a report that the agent host ignores, get no number and no event.
  The reason: since SMA-1047 part 2 the gateway reads `credential_result` with the routes, and
  compares the result of a call with it (SMA-1047 spec 7.4). With no number, the value in the
  gateway is as old as the repair read (8.7), and a stored "refused" can stay while the agent
  accepts. With the number, each gateway loads the org again in class 3 (8.4): nothing freezes, and
  no stream wakes, because the compare for the streams leaves the field out (SMA-1047 spec 7.3).
  The cost: each such report takes the head row lock. A gateway replica sends a report only for a
  value that is not the known one (SMA-1047 spec 7.4), so an agent whose answers change between 200
  and 401 or 403 gives one number for each change.
  A report that waits for the head row: the lock timeout of step 1 is 5 s, and the time limit of
  the gateway for the report call is 3 s by default (`agents.host.call_timeout_ms`). So the gateway
  sees a timeout first. In each case the gateway counts the complete group of that call as `failed`
  and drops it, with the health results in it (SMA-1047 spec 7.4). It sends a dropped credential
  value again only after the holdback of 60 s, and only when another call gives it.
- All writers of the registry lock the agent row first and the head row last. A credential report
  locks its observation row first and the head row last. So the head row is the last lock of each
  writer, and no writer waits for a lock while it holds the head row.
- The head row makes the route writes of all orgs wait for each other, each for the rest of one
  short transaction. A write that waits more than 5 s fails with the error that the registry uses
  for a store failure, and the caller can repeat it. **[Call]**
- The write returns the numbers and the epoch to the application layer, for the event (section 7).
- **No database trigger [Call].** An old binary and a new binary never write to the same database:
  the chart deploys the agent host with `Recreate`, and a binary does not start on a database with a
  migration that it does not know **[Read]** (`charts/paigasus/templates/agent-host-deployment.yaml`,
  agent host `README.md`, "Rollback"). The repository has no trigger today.

### 5.3 Why `route_seq`

A reseal run after a key rotation writes each agent that has a credential. It changes the blob and
not `route_generation` **[Read]**, and it ends no stream. The old blob stays usable until the
operator retires the old key. Without `route_seq`, a reseal run over 5000 orgs would hit the first
limit of section 4. With it, the gateway loads such an org again with no deadline (8.4), and a gauge
shows when the work is done (section 11).

### 5.4 The read rule

- `ListAgentRoutes` reads the routes of the org and the head row (`epoch`, `seq`) in **one
  statement**, so both come from one snapshot.
- `ListAgentRouteChanges` reads the head row and the changed rows in one statement too.
- Both read the primary database, never a replica **[Call]**.

## 6. The contract (`contracts/proto/paigasus/agents/v1/agents.proto`)

All changes are additions.

```proto
service AgentRouteService {
  // The organizations whose routes changed after a cursor, over all organizations. The caller needs
  // the IAM action `ReadAgentRoutes` at Root.
  rpc ListAgentRouteChanges(ListAgentRouteChangesRequest) returns (ListAgentRouteChangesResponse);
}

message ListAgentRouteChangesRequest {
  // The cursor: the `epoch` and the `next_seq` that the caller holds. Empty and 0: no cursor.
  string epoch = 1;
  int64 after_seq = 2;
}

message AgentRouteOrgChange {
  string org_prn = 1;
  int64 seq = 2;
  int64 route_seq = 3;
}

message ListAgentRouteChangesResponse {
  string epoch = 1;
  // The cursor for the next call.
  int64 next_seq = 2;
  // In the order of `seq`. At most 5000.
  repeated AgentRouteOrgChange changes = 3;
  // False: the caller must call again with `next_seq` now, because more rows exist.
  bool complete = 4;
  // True: the request had no cursor, a different epoch, or a cursor above the head. The answer has
  // no changes, `next_seq` is the head number, and `complete` is true.
  bool reset = 5;
}

message ListAgentRoutesResponse {
  repeated AgentRoute routes = 1;
  // The epoch and the head number of the snapshot of this answer. An empty epoch: an agent host
  // that has no change numbers. The number 0 has no special meaning.
  string epoch = 2;
  int64 as_of_seq = 3;
}
```

- **Authorization:** `authorize_root(…, READ_AGENT_ROUTES_ACTION)` **[Read]** (`AGH/application/auth.rs`).
  The gateway key has this grant at Root already, because that grant is the control of
  `ListAgentRoutes`. The answer holds org ids and numbers only. It is one IAM decision for each call.
- **Semantics:** with a valid cursor, `changes` are the rows with `seq > after_seq`, in order, at
  most 5000. `next_seq` is the head number when `complete` is true, and the `seq` of the last row
  when it is false.
- Do not add the new call to `AGENT_EGRESS_ALLOWED_METHODS`: `ListAgentRoutes` is not there
  **[Read]** (`AGH/adapters/grpc/slot.rs`).

## 7. The event

- **Subject:** `agents.route.changed`, one subject for all orgs **[Call]**. It is a core NATS
  message in the account `PAIGASUS_IAM`. The stream `IAM_EVENTS` takes `iam.>` **[Read]**
  (`ops/nats/provision.sh`), so no stream stores this subject. That is intended.
- **Why this account [Call]:** the agent host has a connection there (`[nats]`, identity
  `agent-host-consumer`) and the gateway has its event subscription there (`[iam_events.nats]`,
  identity `gateway-consumer`) **[Read]**. The other way needs two new identities in
  `PAIGASUS_GATEWAY` and a second event connection in the gateway.
- **Grants (`ops/nats/subjects.env`):** `AGENT_HOST_CONSUMER_PUB` gets `agents.route.changed`.
  `CONSUMER_SUB` gets `agents.route.changed`. The test fixture, `check-subjects.sh`, the tests in
  `paigasus-iam/tests/nats_permissions.rs` and `ops/nats/permissions.md` follow. A test must prove
  that the event arrives, because a denied subscribe gives no error to the client.
- **A deployment that exists does not get the grant from `provision.sh` [Read]:** the line for
  `gateway-consumer` has no `edit` argument (`ops/nats/provision.sh:89`; line 90 has it for the
  agent host), and `docs/ops/RUNBOOK-nats.md` describes this trap for the grant of SMA-752. So: add
  `edit` to that line, and add the step for an existing user to `RUNBOOK-nats.md`, with the order
  "new grants and credentials, then the agent host, then the gateway".
- **No org filter on the broker [Call].** Each replica needs the events of each org that it holds,
  and the set changes each second. The payload holds no route data, and the gateway can read the
  routes of each org by its grant.
- **Payload:** a CloudEvents 1.0 envelope (`paigasus-cloudevents`), type `agents.route.changed`,
  source `urn:paigasus:agents:routes`. `data` is `{"org_id", "epoch", "seq", "route_seq"}`.
- **Publisher:** after the commit of the write, the application layer hands one message to a port.
  The port has a bounded queue and a task that publishes. A full queue drops the message and counts
  it. So a NATS outage never slows and never fails a write. With no `[nats]` section the port does
  nothing.
- The result `published` of the metric means "handed to the NATS client". A denied publish shows
  only as a server error in the log of the agent host. The runbook says so.
- **No outbox [Call].** A crash between the commit and the publish loses the event. The pull finds
  the change in 30 s. An outbox would give a second delivery guarantee for the same fact, with a
  relay, a table and a stream.
- **Which deployments have the event.** Only a deployment where the agent host has `[nats]` and the
  gateway has `[iam_events.nats]`. The `[nats]` section of the agent host also needs the inbox
  channels and the durable **[Read]** (`AGH/main.rs`). The homelab gateway has no such connection
  (part 1, section 7.3). Such a deployment works on the pull alone, with the 30 s limit.

## 8. The gateway: the cache

The file is `GW/application/agent_routes.rs`. The port `AgentRouteSource` gets a second method,
`changes(cursor)`, and `routes` also returns `epoch` and `as_of_seq`.

### 8.1 The state

One lock guards all of it. Today `entries`, `loads` and `failed` have a lock each **[Read]**; the
rules below need one view of them.

- `cursor`: an epoch and a number, or nothing.
- `verified_at`: the start time of the last complete changes pass, or nothing. It is the one
  liveness fact.
- `polled`: true while the last changes call gave `UNIMPLEMENTED` (section 10).
- `resets`: a counter of the resets (8.2).
- `good_calls`: a counter of the calls that gave an answer, for the routes of an org or for the changes.
  Each entry keeps its value at the last load that failed with a link code (8.4).
- Each entry: `routes`, `epoch`, `as_of` (from the answer), `loaded_at` (before the call, as today),
  `last_read`, `named` (the highest `seq` and `route_seq` that a notice gave for it), the part of
  `named` that the feed gave, the time at which a notice last raised `named`, the time at which an event
  last raised it, and
  `frozen_at`: nothing, or the time at which the gateway last knew that the entry was current.

An entry is **covered** when its epoch is not empty and is the epoch of the cursor, and `polled` is
false.

`current_at(entry)` is `frozen_at` when it is set. Else it is the later one of `loaded_at` and
`verified_at` when the epoch of the entry is the epoch of the cursor, also while `polled` is true:
`verified_at` does not move then, and what the last good pass proved stays true. For each other entry
it is `loaded_at`.
**An entry is usable while `now < current_at + max_stale` (300 s).**

### 8.2 The pull task (it replaces `run_refresh`)

At the start of the gateway, then every `refresh` (30 s), and on a request (8.8):

1. Drop the idle entries (`idle_evict`, as today) and the `failed` rows of orgs with no entry.
2. Call `changes(cursor)` with the timeout `load_timeout`. Repeat while `complete` is false.
3. **Apply an answer only when the cursor is still the cursor of its request**, and `resets` did not
   change during the call (a load can find a reset, 8.4 rule 3). Else drop the answer and start the
   pass again.
4. Each good answer clears `polled` first. An answer with changes: apply a notice (8.3) for each row,
   then set the cursor to `next_seq`. An answer with a row whose `seq` is above `next_seq`, or whose
   `route_seq` is above its `seq`, is not good: it is a failed call with the result `decode`.
5. A reset answer to a request **with** a cursor: add 1 to `resets`. For each entry: set `frozen_at`
   to its `current_at` if it is not frozen, and clear `named`. Then set the cursor.
6. A reset answer to a request **with no** cursor: set the cursor. No entry can be covered at that
   time (8.4, rule 2), so nothing else changes.
7. After the last page: set `verified_at` to the start time of the pass. `polled` is already clear
   (rule 4): while it is set, no entry is covered, so the notices would do nothing and the cursor
   would move over a change. Then, for each entry with a `named` above the last `next_seq`: when an
   event raised it before the start of the pass, set `named` to what the feed gave. A number that an
   event raised during the pass stays, because its change can be newer than the head that the pass
   read. This clears no `frozen_at`: the next load does that, by rule 5 of 8.4.
8. A failed call: count it and write one log line. `UNIMPLEMENTED` sets `polled`. Change nothing else.
9. Set the gauges.

**The task never waits for a load and never loads an org.** The reload queue (8.4) does that.

### 8.3 A change notice (a row of a changes answer, or an event)

Only for an org with a **covered** entry, and only with the epoch of the cursor:

- Raise `named` to the numbers of the notice.
- `entry.as_of < named.route_seq`: the routes can be different. Set `frozen_at` to `current_at` if
  it is not set. The entry is now in class 1 of the reload queue.
- Else `entry.as_of < named.seq`: only a reseal or a new credential result (5.2). The entry is in
  class 3. It is not frozen.
- Else: nothing.

For an org with no entry, or an entry that is not covered: nothing. An event never moves the cursor
and never sets `verified_at`. Its number counts only until a complete pass that started after it does not
confirm it (8.2, rule 7). So an event with a number that the agent host never gave, or that a restore took
away, costs at most the time of a lost event (section 4) and one `failure_pause`. An event with a different epoch, or one that does not parse, asks for
a pull and changes nothing else.

### 8.4 The loads

There are two kinds, and an org never moves from one to the other. SMA-1106 measured that a load
which waits in the queue of one kind, with waiters of the other kind, makes both worse.

**First loads:** an org with no entry. As today: one shared load for each org, in its own task, with
`load_timeout` and `failure_pause`, behind `FIRST_LOAD_PLACES` = 4 places.

**Reloads:** an org with an entry. One queue with `REFRESH_CONCURRENCY` = 4 places. It starts the
next load from the first class that has an entry whose failure pause is over:

| Class | Entries | Order |
|---|---|---|
| 1 | frozen | the oldest `frozen_at` first |
| 2 | not covered, and `loaded_at` older than `refresh` | the entries with a waiting lookup or stream first, then the oldest `loaded_at` |
| 3 | covered, with `as_of < named.seq` (a reseal, or a new credential result) | any |
| 4 | the repair read (8.7) | the oldest `loaded_at` first, at most one start each 2 s. After a failed load, the end of its pause counts in place of `loaded_at` |

**Hanging entries hold at most one of the 4 places.** An entry is hanging when its last two loads in a
row failed, and neither was a failure of the link. A failure of the link does not count and does not
reset the count: it says nothing about the org. Below is the rule that says when a link code is a
failure of the org. A good load resets it. While a load of a hanging entry
runs, the queue skips every other hanging entry. The hanging entries of the classes 1 to 3 take turns:
of the hanging entries that come before each healthy entry, the one whose pause ended first is loaded,
so an org that works again is loaded while others hang for good. A hanging entry that comes behind a
healthy entry takes no turn: above the ceiling of the polled mode, a hanging org that nobody uses would
else hold the turn for as long as it stays in memory. A failure does not change the order of the table
for the classes 1 to 3. Without the limit, 12 orgs whose loads time out hold all 4 places.

Known limit: a timeout is not a failure of the link. So when each call to the agent host times out,
each entry that the queue tried two times in that outage is hanging. After the agent host answers
again, these entries share the one place until each had a good load. So they are current later than
the entries that the queue did not try. In the polled mode the queue tries each entry, so this can be
all of them.

Measured on the paused clock, in the polled mode, with an answer time of 1 s **[Measured]**:

- 3000 orgs, each with a client that tries again after 1 s, and one timeout of one org: in the next
  4000 s that org gets 6 loads, and each other org gets 5 or 6. This is measured with a test that is
  not committed: the committed test runs 1500 s.
- 12 hanging orgs with clients, and healthy orgs with one stream each, 1000 s: 35 of 800 and 235 of 1000
  streams end. This is the cost of the rule near the ceiling: the hanging orgs take one of four places.
  Without the limit, all streams end.
- The link refused for 20 s: with 800 orgs no stream ends. With 1000 orgs no stream ends from the second
  turn of the queue on. In the first turn (the first 300 s after all orgs were loaded at the same time),
  8 streams end, with and without this rule: the queue has no time to spare there.

No task is started for an org that waits. The queue reads the state when a place is free.

The order of class 2 **[Measured]** on the paused clock: answer time 1 s, a new org each second from
301 s to 1000 s. Each cell is (new orgs refused of 700) / (streams ended). The two columns of the
other orders and the row of 5000 orgs are measured with a test that is not committed:

| Orgs with streams | The poll before this issue | Only the oldest `loaded_at` first | The order of the table |
|---|---|---|---|
| 1000 | 0 / 0 | 0 / 654 | 0 / 0 |
| 1500 | 101 / 698 | 0 / 1500 | 0 / 412 |
| 5000 | 700 / 5000 | not measured | 0 / 3912 |

The reason: before this issue, a stream at its deadline started a load on one of 4 more places. Now it
waits for the queue, so the queue must load its org before the orgs that nobody uses now.

**The end of a good load**, under the lock, for the answer (`routes`, `epoch`, `as_of`):

1. The epoch is empty: store the entry. It is not covered. Stop.
2. There is no cursor: set the cursor to (`epoch`, `as_of`).
3. The epoch is the epoch of the cursor and `as_of` is below the number of the cursor: lower the
   number of the cursor to `as_of`, and ask for a pull.
   **But a number below the cursor of the start of the load is a reset.** A load keeps the cursor of
   its start. When that cursor has the epoch of the answer, `as_of` is below its number, and `resets`
   did not change after the start: the head of the agent host went back, for example after a restore.
   Then do what rule 5 of 8.2 does (add 1 to `resets`, freeze each entry, clear `named`), set the
   cursor to `as_of`, ask for a pull and write one log line. The entry of this answer is stored by
   rule 5 below: its snapshot is from after the reset. `gateway_agent_route_pulls_total` does not
   count this reset: no pull found it.
4. The epoch is not the epoch of the cursor, or `resets` changed after the start of the load: store
   the entry as frozen (`frozen_at` stays, or becomes the start time of the load), and ask for a
   pull. Stop.
5. Else store the entry. When `as_of >= named.route_seq`, clear `frozen_at`. When `as_of < named.seq`,
   the entry stays in its class. The queue does not start the entry again sooner than `failure_pause`
   after this answer when both of these are true:
   - The answer made no progress: its `as_of` is not above the `as_of` that the entry had before. When it
     made progress, the entry has no pause: an event can name a second change while the load of the first
     one runs, and the next load gives that change.
   - The load did not start before the time at which a notice last raised `named`. A load that started
     before it, for example a repair read, says nothing about that number, so the next load starts at once.
     That load starts after the notice, so there is one such reload for each raise of `named`.

After a failed reload, the entry has the same pause. When the link failed, the whole reload queue
starts no load for `failure_pause`. The failures of the link are exactly: no connection, a name that
does not resolve, a credential file that gives no credential, and the gRPC codes `UNAVAILABLE`,
`UNAUTHENTICATED` and `PERMISSION_DENIED`. A timeout, a decode error and each other gRPC code are
failures of one call: only the entry has a pause.

**A link code can also be the failure of one org.** The agent host gives `PERMISSION_DENIED` when IAM
refuses that org, and `UNAVAILABLE` when it cannot read a row of that org **[Read]**. So a load with a
link code is a failure of the org when a call was good after the last load of this org with a link code:
a load of a different org, or a page of the changes. Then only the entry has a pause, and the failure
counts for "hanging". A good load of the org itself clears the mark. The first such failure of an org
always pauses the queue. In an outage no call is good, so each failure pauses the queue, and the queue
makes at most 4 calls each 5 s, as before.

Measured on the paused clock **[Measured]**: one org that always fails with a link code, 300 other orgs
and an answer time of 1 s. After a reset, and in the polled mode, each other org is loaded in 90 s (75 s is
the time of 300 loads on 4 places). Without this rule, 255 of the 300 still wait after 90 s.

As today, a load that changed the routes of an entry wakes the open streams.

**Why no change can be missed.** The invariant: for each covered entry, each change of its org with
a number above `entry.as_of` and at or below the cursor is in `named`. Let a change n commit.

- An entry exists and is covered. A pass moves the cursor over n only with an answer that names the
  org with a `seq` of at least n (rule 4 of 8.2), and the notice raises `named`. Rule 3 of 8.2 stops
  an answer from moving a cursor that a load lowered in the meantime.
- A load of the org runs, with the snapshot number a. By 5.2, a < n means that the snapshot does not
  hold n, and a >= n means that it does. At the end of the load, the cursor is at most a (rule 2 and
  rule 3 above). So for a < n, the number n is above the cursor and the next pass names the org.
- A reset names nothing. So it freezes each entry, and rule 4 above freezes the result of each load
  that ran across it. A frozen entry is loaded again, and that load started after the reset.
- The head goes back (a restore). Each number of the cursor is a head that the agent host gave. So a
  load that starts with the cursor c reads a head of at least c, unless the head went back. A lower
  number proves it, and rule 3 makes it a reset. Without that, the load lowers the cursor to the new
  head, the next pull has a valid cursor and gets no reset, and each entry from before the restore
  ignores the notices with a number at or below its old `as_of`. The rule reads the cursor of the
  start, not the cursor of the end: a pull can move the cursor up while the load runs, and a lower
  number is then normal (a < n above). After the reset the cursor is the head of that answer, and
  each later load reads a head of at least that number, so the reset does not repeat.
- A pass drops the number of an event (rule 7 of 8.2) only when it is above the head that the pass
  read, and the event came before the pass. The commit of a real event is before the event, so its
  number is not above that head. If it is, the head went back, or the next pass names the change: the
  cursor is below it. What the feed gave stays in `named`.
- An agent host with no numbers gives entries that are not covered. The 30 s poll of class 2 keeps
  them current, as today.

### 8.5 A lookup (`org`)

| State of the entry | The lookup |
|---|---|
| No entry | A first load, as today. When it fails: `AgentRegistryUnavailable`. |
| Usable, not frozen | Serves it. It makes no call. |
| Usable, frozen | Waits for the reload of its org, at most `load_timeout`. It takes no place. Then it serves the new entry, or the old one while it is usable. |
| Not usable, covered, not frozen | Asks for a pull and waits at most `load_timeout` (8.8). When the entry is usable after it, the lookup serves it. Else `AgentRegistryUnavailable`. It starts no load: one good pull makes each such entry usable again. |
| Not usable, and frozen or not covered | Waits for the reload of its org, at most `load_timeout`. Else `AgentRegistryUnavailable`. |

A lookup never starts a load for an org that has an entry. So an outage, and the time after it, give
no load for each lookup.

**The cost of the wait.** While a changed org cannot be loaded, each new agent call for it waits the full
`load_timeout` (3 s), also in a pause in which no reload can start. Then it gets the old routes, at most
until 300 s after the gateway last knew that they were current, and after that time the error. After a
reset, this holds for each org whose reload still waits in the queue.

### 8.6 An open stream (`ended`)

The loop of today stays. Its deadline is `current_at + max_stale`, and it reads the deadline again
after each wake-up, because `verified_at` moves.

- The route is gone or has a new `route_generation` or agent id: `RouteEnd::Changed`, as today.
- The deadline is reached: the stream does what the lookup of 8.5 does for an entry that is not
  usable. When the entry is usable after it, the loop goes on. Else `RouteEnd::Unavailable`. In an
  outage this is one changes call for all streams, not one load for each org.
- No entry (the cache was full): `org()`, as today.

### 8.7 The repair read

Each 2 s, the reload queue loads the covered entry with the oldest `loaded_at` again (class 4), when
a place is free and no entry of class 1 to 3 waits **[Call]**. The answer replaces the entry by the
rules of 8.4. So each entry is read again after (entries in memory) × 2 s.

The repair read also runs in an outage. While the link is refused, the pause of the queue (8.4) limits
it to one call each 5 s. When the calls time out, it is one call each 2 s. An org whose load fails goes
behind the other entries (8.4), so some orgs that always fail do not take each repair read.

While 3 or more changed orgs hang for good (8.4), an org whose last two loads failed gets no repair
read, so a change with no number in it stays hidden; its numbered changes still apply **[Measured]**:
0 loads in 2000 s with 3 or 4 changed orgs that hang for good, 997 with 0 to 2. This applies to the
covered mode only: the polled mode has no repair read. This is the one exception to G7: for such an
org the difference has no time limit, until fewer than 3 changed orgs hang or one of its own
numbered changes loads it.

The reason: the poll of today heals each difference in 30 s, whatever its cause. Without this read,
an entry in use is never read again without a numbered change. A manual SQL change, a later
migration that writes `agent_external`, or a fault in the number rule would then leave a disabled
agent callable with no limit. The rate does not grow with the orgs (G1).

### 8.8 A pull on request

One pull runs at a time, and all waiters share it. A new one starts not sooner than 1 s after the
start of the last one, and not sooner than `failure_pause` (5 s) after a failed one **[Call]**. A
waiter that comes in that time gets the result of the last one.

### 8.9 The subscriber

A second subscription, on `agents.route.changed`, on the NATS client of
`GW/adapters/nats/policy_events.rs` **[Call]**. The builder decides how to split that module.

- A message: parse the envelope, then 8.3.
- A connect, a reconnect, a new subscription and a slow-consumer event of this subscription: **ask
  for a pull**. Never drop or mark entries.
- `handle_event` of today clears the policy caches on each slow-consumer event and does not read the
  subscription id **[Read]**. It must now read it: a burst of route events must not clear the policy
  caches, and a slow policy subscription must not ask for a route pull.
- With no `[iam_events.nats]` table, or with `[agents] enabled = false`, there is no subscription.

### 8.10 The constants

| Constant | Today | After |
|---|---|---|
| `refresh` 30 s | age limit of an entry, and the period of the poll | the period of the pull, and the poll period of an entry that is not covered |
| `max_stale` 300 s, `idle_evict` 3600 s, `load_timeout` 3 s, `failure_pause` 5 s, `MAX_ORGS` 10 000 | | the same |
| `MAX_LOADS` 8 | first loads, poll, stream loads | it goes away |
| `FIRST_LOAD_PLACES` | | 4 |
| `REFRESH_CONCURRENCY` 4 | the poll | the reload queue |
| The repair period | | 2 s |

The gateway still makes at most 8 route calls at the same time, plus one changes call.

## 9. Failure cases

| Case | Result |
|---|---|
| The agent host is down | No pull is good. Each entry is usable until `current_at + 300 s`. Then lookups get the 503, and streams end after one shared pull. |
| The agent host is back after more than 300 s | The next pull is good, and each covered entry that is not frozen is usable again at once. No org is loaded for this. |
| NATS is down, or an event is lost | The pull finds the change in 30 s. |
| The gateway starts | The first pull has no cursor and sets it, or the first load sets it. Nothing is frozen. |
| A changes answer is not complete | The task calls again at once. `verified_at` moves only after the last page. |
| The database of the agent host is restored, and the head is now below the cursor | The next pull gets a reset answer, or the next load gives a number below the cursor of its start (8.4, rule 3). The first of the two is the reset. In the covered mode a repair read starts each 2 s, so normally a load is first. Each entry is frozen and loaded again through 4 places. With more than about 1200 / (answer time) orgs, the other streams end. A restart of the gateway, the simple way to do the same, ends each stream. |
| A restore, and then more new changes than the restore lost, before the next pull and the next load | The head is above the cursor again, and the gateway sees no reset. So the runbook step of a restore sets a new epoch: `UPDATE agent_route_head SET epoch = gen_random_uuid()`. |
| A failover to a database replica that lost commits, with no operator | As the two rows above, but nobody sets the epoch. When new changes pass the cursor before the next pull and the next load, the repair read is the only control: 2.8 hours at 5000 orgs. The runbook says: after such a failover, set a new epoch. |
| An event has the right epoch and a number above the head, for example from before a restore | The entry is frozen, and no load reaches the number. The next complete pull drops it (8.2, rule 7), and the next load makes the entry current. |
| One org cannot be loaded (a decode error) and it has a route change | Its entry is frozen and serves for the rest of its 300 s. Then it fails closed. The other orgs are not affected. |
| One org always gets `UNAVAILABLE` or `PERMISSION_DENIED`, and the agent host answers for the others | The first failure pauses the queue for 5 s. Each later one that comes after a good call pauses only this org (8.4). The org fails closed after its 300 s. |
| Polled or frozen entries whose loads fail at once, and not because of the link | Known limit: the queue tries each such org again each 5 s, so 5000 such orgs give up to 1000 calls each second (calculated, not measured). |
| The cache is full and drops an entry | As today. |

## 10. Version skew, rollout and rollback

**The order: the NATS grants, then the agent host (with the egress sidecar), then the gateway.**

- **The migration.** `m0019` follows the rules of the migrations before it: a "Rollback" section in
  the agent host `README.md` with the SQL block (drop the two tables, delete the row of the
  migration), a test in `tests/schema_pg.rs` that runs that block, and the new value of
  `REQUIRED_MIGRATION` in `paigasus-egress-core` **[Read]** (a unit test needs it to be the last
  migration). So the egress sidecar gets a release too, and the README section "Upgrade order" for
  `m0019` says it, as the section of `m0018` does.
- **New gateway, old agent host** (a wrong order, or a rollback of the agent host). The changes call
  gives `UNIMPLEMENTED`: `polled` is set, the gateway writes one log line for the state, and no
  entry is covered. Each entry is then read again every 30 s by class 2 of the reload queue, and a
  stream or a lookup at its deadline waits for the reload of its org. This is the behaviour and the
  ceiling of today. At the moment of a rollback, each entry becomes "not covered" at the same time,
  so above the ceiling of today streams end, as they do today.
- **The agent host is upgraded under a new gateway.** The polled entries get an epoch with their
  next read, one after the other. Nothing is frozen.
- **A rollback of `m0019` and a later upgrade.** The new table has a new epoch. A gateway that holds
  the old one gets a reset (section 9).
- **Old gateway, new agent host.** The old gateway polls `ListAgentRoutes` and ignores the new fields.

## 11. Observability

- `gateway_agent_route_pulls_total{result}`: `ok`, `reset`, `stale` (dropped by rule 3 of 8.2),
  `unavailable`, `unsupported`, `decode`, `timeout`.
- `gateway_agent_route_events_total{result}`: `applied`, `ignored`, `invalid`.
- `gateway_agent_routes_verified_age_seconds`: the age of `verified_at`. The alert signal for "the
  registry is not reachable" is a value above 90 s.
- `gateway_agent_routes_behind{kind}`: the number of entries in class 1 (`route`), class 2 (`polled`)
  and class 3 (`reseal`).
- `gateway_agent_routes_oldest_entry_age_seconds` stays, with a new meaning: the largest
  `now - current_at`.
- `gateway_agent_route_loads_total{result}` stays.
- `agent_host_agent_route_events_total{result}`: `published`, `dropped`, `off`.
- The names go to `paigasus-observability/src/names.rs` and `docs/ops/RUNBOOK-observability.md`
  (`repo:observability-drift`).
- A log line holds an org id, a number and a cause as a gRPC code or a fixed text. It never holds a
  URL, a credential, a payload or a text of the peer.

## 12. Tests

All cache tests use the paused clock, the real `AgentRouteCache` and a fake source, as the tests of
today and of SMA-1106 do.

| Test | Proves |
|---|---|
| 5000 orgs with one open stream each, answer time 1 s, no change, a new org each second from 301 s to 1000 s. No stream ends and no lookup is refused. The source counts at most 35 changes calls and at most 500 repair reads in the 1000 s, and the counts are the same with 500 orgs. | Criteria 1 and 4 |
| A disable with a lost event, with 1 org and with 100 other orgs that change in the same pass: the stream ends and a new call stops inside the time of section 4. With the event: in `T_wait` + `T_load`. | Criterion 2 |
| A disable of an org whose load fails: the old entry serves for 300 s from `frozen_at` and then fails closed. | Criterion 2, the upper limit |
| An outage with 5000 orgs: lookups serve for 300 s and then get the 503. Streams end at 300 s to 303 s. The source counts no `routes` call for an org in memory, except the repair read: at most one each 5 s while the link is refused, and one each 2 s while the calls time out. Then the agent host is back: one pull, and a lookup of each org works with no `routes` call. | Criterion 3 |
| A load that read before the first change of an org, with its answer after the pass that named the change: the next pass names it again and the org is loaded again. | 8.4 |
| A load that runs across a reset is stored frozen and loaded again. After a reset, a lower number of a new load is accepted, and no org is loaded in a loop. | 8.4 |
| A changes answer for a cursor that a load lowered is dropped. | 8.2 |
| A reseal notice for 5000 orgs, answer time 1 s, 1500 s: no stream ends, no entry is frozen, a new org is not refused, and the pull runs every 30 s during the reloads. | 5.3, 8.4 |
| A route notice for 5000 orgs, answer time 1 s: the pull runs every 30 s, a new org is not refused, about 1200 orgs are loaded in time, and the others fail closed at 300 s. | Section 4, first limit |
| A reset with 5000 orgs: as the row above. | Section 9 |
| The polled mode with 1000 and with 1500 orgs: the numbers of SMA-1106 for today's code, not worse. Then a good pull: nothing is frozen. | Section 10 |
| The repair read finds a route that changed with no number. | G7 |
| A reconnect and a slow-consumer event of the route subscription ask for one pull and load no org. A slow-consumer event of the policy subscription asks for no pull. | 8.9 |
| Two writers get numbers in the order of their commits; a reader never sees a gap. Each write action gets a number; a reseal moves only `seq`. A writer that waits for the head row longer than the lock timeout fails. | 5.2, agent host, Postgres |
| `ListAgentRouteChanges`: pages, the three reset cases, the Root check, a refused caller. `ListAgentRoutes` returns the head of its snapshot. | Section 6, agent host gRPC tests |
| The manual rollback of `m0019` in the README works. | Section 10, `schema_pg.rs` |
| The event arrives at a `gateway-consumer` client. The agent host identity can publish this subject and no other new one. | Section 7, `nats_permissions.rs` |
| **One test with the real parts:** Postgres, the real `AgentRouteService` of the agent host, the real `GrpcAgentRouteSource` and the real cache. A disable reaches the cache by the pull alone, and by the event with a real NATS. The fake agent host of `GW/tests` is not sufficient for this row. The builder picks the crate: a dev-dependency of the gateway on the agent host library, or the e2e suite. | Criteria 2 and 3 on real SQL |

A test against a deployed agent host is not part of this issue **[Call]**.

## 13. Documents that change

- `docs/ops/RUNBOOK-external-agents.md`, section 6: the times and the two limits of section 4 in
  place of the bullet about the 8 places and of the **Known limit (SMA-1106)**; the rollout order;
  the step after a restore and after a failover; what the event needs.
- `docs/ops/RUNBOOK-model-credentials.md`, section 5: the check "300 s passed ... no gateway uses an
  old route" becomes "300 s passed, and then on each gateway replica
  `gateway_agent_routes_behind` is 0 for `kind="reseal"` and for `kind="route"`, and
  `gateway_agent_routes_verified_age_seconds` is below 90". A frozen entry counts as `route`, also when
  it waits for a reseal, and it serves its old blob until `frozen_at` + 300 s.
- `docs/ops/RUNBOOK-nats.md` (the step for an existing `gateway-consumer`), `ops/nats/permissions.md`,
  `ops/nats/README.md`, `ops/nats/provision.sh`.
- `docs/ops/RUNBOOK-observability.md`.
- The agent host `README.md`: the rollback and the upgrade order of `m0019`.
- Part 1, section 7.3 and the row of decision 14: a note "revised by SMA-1175", with a link. The
  text of that date stays.
- The comments in the proto that say "at most 30 s".
- ADR-0040 in Notion, before code.

## 14. The calls of this document

1. No outbox and no stream; the event is a hint (section 7).
2. The subject `agents.route.changed` in the account `PAIGASUS_IAM`, on the two connections that
   exist (section 7).
3. One head row that orders all route writes, with a lock timeout of 5 s (5.2).
4. No database trigger (5.2).
5. `route_seq`, so that a reseal run freezes nothing (5.3).
6. The epoch, and a runbook step after a restore or a failover (section 9).
7. The answer of `ListAgentRoutes` holds the head number of its snapshot, and a load can lower the
   cursor (8.4).
8. A reset freezes and loads each entry (8.2). **Open for the owner, question 2 of section 15.**
9. A frozen entry serves the old routes while it is usable (8.5). **Question 1 of section 15.**
10. At a deadline, a stream and a lookup ask for one shared pull, not for a load of their org (8.5, 8.6).
11. 4 places for first loads and 4 for reloads, and an org never changes its kind (8.4).
    **Question 4 of section 15.**
12. The repair read, each 2 s (8.7). **Question 3 of section 15.**
13. An entry that is not covered is polled as today (section 10).
14. One pull request for all parts, built in the order agent host, NATS grants, gateway, documents,
    so that each commit works with the one before it.

## 15. Questions for the owner at Gate 1

1. **A known change that the gateway cannot load.** After the gateway knows that the routes of an
   org changed, it serves the old entry until the load is done, for 300 s at most. Today it does the
   same, but without the knowledge. The other choice: refuse the calls of that org from the first
   failed load. Then a disable is never late, and a change of a description during a fault of the
   agent host gives the 503.
2. **A restore ends streams.** A reset distrusts each entry. With many orgs, most streams end. The
   other choice is a full listing with a change token for each org, which keeps the streams of the
   orgs that the restore did not touch. It adds a column, a second listing mode and its tests.
3. **The fourth criterion.** The number of calls does not grow with the orgs, but it is not 1 each
   30 s: the repair read adds 15 calls each 30 s. Without it, the calls are 1 each 30 s and G7 goes.
4. **First loads get 4 places, not 8.** A restart of a gateway with thousands of active orgs gives
   the 503 to first calls for a longer time than today.

## 16. What the reviews changed

**The builder check** asked two questions, and both changed the design.

- What happens to entries that exist at the first good pull: the answer of `ListAgentRoutes` now
  holds the epoch and the head number, a load sets the cursor, and a pull with no cursor freezes
  nothing (6, 8.2, 8.4).
- A rollback of the agent host: a rollback of `m0019` gives a new epoch at the next upgrade, and an
  old binary cannot write to the new schema, so no trigger is necessary (5.2, 10).

**The challenge** gave the verdict "needs rework", with 3 blockers, 8 major and 6 minor findings.

Changed:

- Blocker: the number 0 as the mark of an old agent host could lose the first change of an org. The
  mark is now an empty epoch, and the number is the head of the snapshot (6, 8.4).
- Blocker: a reset missed running loads and compared numbers of two epochs. Now: the `resets`
  counter, `named` on the entry, and rule 4 of 8.4.
- Blocker: it was not clear who runs the loads after a notice, and both readings gave the failure of
  SMA-1106. Now: the pull task never loads, one reload queue with 4 places and classes, and first
  loads have their own 4 places (8.2, 8.4).
- Major: the end of an outage gave one load for each org. Now a lookup asks for the shared pull (8.5).
- Major: the skew mode was worse than the code of today. Now an entry that is not covered is polled
  as today (8.4 class 2, 10).
- Major: no path repaired a missed number. Now the repair read (8.7).
- Major: the times of section 4 left out the wait for a place. Now `T_wait`, and the sentence about
  the disabled agent.
- Major: the rollout text did not fit the repository. Now `Recreate`, the rollback block, the test,
  `REQUIRED_MIGRATION` and the sidecar (10).
- Major: an existing deployment did not get the NATS grant (7).
- Major: the tests did not prove the criteria. Section 12 is new, with the row of the real parts.
- Minor: the known limit of SMA-1106 does not go away completely (4); the lock timeout (5.2); the
  subscription id of a slow-consumer event (8.9); the bounded publish queue (7); the runbook of the
  model credentials (13); the egress allow-list (6).

Not changed, with the reason:

- "Make a reset a full listing with a change token" (major). A reset comes from a restore, a
  rollback or a lost commit, not from normal operation, and the simple alternative (a restart of the
  gateway) ends each stream too. The anti-goal now says so. It is question 2 for the owner.
- "Decide the trigger now" (part of a major finding). Decided: no trigger, because two binary
  versions never write to one database.

The four questions of the challenge: the first is question 1 of section 15. The failover to a
replica is in section 9. The deployments with the event are in section 7. The first pull runs at the
start (8.2).

Implementation (Task 6): a pause of the whole reload queue after a link failure; found by the
calculation of a mass change followed by an outage.

Implementation (Task 7): `polled` is cleared before the notices of each good page (8.2); found in the
review of the state machine: the first good pull after `UNIMPLEMENTED` lost a change.

Implementation (Task 7): in class 2, the entries with a waiting lookup or stream go first (8.4); found
by the measurement against the poll before this issue.

Implementation (Task 7): a failed repair read goes behind the other entries (8.4, 8.7); found by a test
with 5 orgs that always fail.

Implementation (Task 7): the repair read in an outage (8.7, 12) and the known limit of loads that fail
at once (9) are written down; found by the implementation, with no change of the rules.

Implementation (Task 7, review): the last good pass still counts for an entry while `polled` is set
(8.1); found by the review: one `UNIMPLEMENTED` answer made 850 of 1000 old entries unusable at once.

Implementation (Task 7, review): the entries whose last two loads failed together hold at most one place
of the reload queue (8.4); found by the review: 12 orgs whose loads time out stopped all other reloads.
They take turns for that place; found by the next review: without turns, 3 orgs that hang for good
stopped the reloads of each other hanging org, also after it worked again. Only the hanging entries
that come before each healthy entry take turns; found by the review after that: above the ceiling of
the polled mode, one hanging org that nobody uses held the turn and stopped each other hanging org.

Implementation (Task 10, review): the removal of an old gateway key also waits for `kind="route"` at 0 and
for a current read of the feed (13); found by the review: a route change or a reset moves an org that
waits for a reseal to `route`, so `reseal` was 0 while the gateway still used the old blob.

Implementation (final review): a load that gives a number below the cursor of its start is a reset (8.2,
8.4 rule 3, 9); found by the final review: the repair read lowered the cursor to the restored head before
the next pull, so the pull got no reset, and each entry from before the restore ignored the notices with a
number at or below its old one.

Implementation (final review): two known limits are written down, with no change of the rules. An org
whose last two loads failed gets no repair read while 3 or more changed orgs hang for good (8.7). After
an outage in which each call times out, the entries that the queue tried two times share one reload place
(8.4).

Implementation (merge of SMA-1047 part 2, Ruling 24 of the controller, 2027-01-02): a credential report
that changes the stored `credential_result` gets a change number that moves `seq` and not `route_seq`, and
its event (5.2, 8.3, 8.4). The gateway of SMA-1047 part 2 reads the field with the routes, so the **[Read]**
fact of 5.2 was no longer true. The owner was not asked.

Implementation (review of the pull request): a pull that overtakes the first load of an org moves the upper
limit by at most `load_timeout` (4); found by the automated review, with no change of the rules.

Implementation (code review of the pull request): a complete pull drops the number of an older event that is
above the head, and a row of the feed above the head of its answer is refused (8.1, 8.2, 8.3, 8.4, 9); found
by the code review: one event with a number that the agent host never gave held an org closed with no time
limit.

Implementation (code review of the pull request): a link code is the failure of one org when a call was good
after the last one of that org (8.1, 8.4, 9); found by the code review: one org that IAM refuses paused
the whole queue again and again, and with some hundred orgs the others failed closed.

Implementation (code review of the pull request): a good load that is still behind pauses its entry only when
it made no progress (8.4 rule 5); found by the code review: a second change of an org during the reload of the
first one applied about 5 s late, and each call of the org waited `load_timeout` in that time.

Implementation (code review of the pull request): a load that started before the last notice of its org sets
no pause (8.1, 8.4 rule 5); found by the code review: a change during a repair read applied about 5 s late.
