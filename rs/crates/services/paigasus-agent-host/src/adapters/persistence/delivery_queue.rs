// SPDX-License-Identifier: Apache-2.0

//! The Postgres adapter of `DeliveryQueue`: claim, record, the age rule and housekeeping of the
//! outbox deliveries (SMA-792 spec 5.5 and 5.14).
//!
//! **Lanes.** A lane is the set of deliveries with one `(channel_id, inbox_id, exempt)`. Only the
//! head of a lane (its oldest not-final delivery by `seq`) can be claimed, so a lane goes out in
//! `seq` order. One predicate, `lane_head!`, is used by the candidate query and by the re-check
//! under the locks.
//!
//! **Claim (transaction 1).** Lock the channel row with `FOR NO KEY UPDATE SKIP LOCKED` (a channel
//! that another worker holds is skipped), decide pacing, check the head again under that lock,
//! apply the age rule, then set the head `sending` with a claim lease from `clock_timestamp()` and
//! `attempts + 1`. COMMIT. No transaction stays open across the send.
//!
//! **Pacing (spec 5.6).** After the channel lock and before the head lock, the claim reads the
//! quiet hours of the principal, the rate limit and the counts of the lane's exempt value on the
//! channel, all on the database clock, and calls `pacing::decide`. A hold on a paced lane writes
//! the hint `paced_until` (when the decision gives one) and marks the ready paced deliveries of
//! every lane of the channel `held`, because the hint holds the whole channel. A hold on an exempt
//! lane writes nothing. The candidate query skips the paced lanes of a channel whose hint is in the
//! future, and takes one head for each `(channel, exempt)`, so a held paced lane never hides the
//! exempt lane. When pacing allows a paced lane of a channel that still has a hint (the hint has
//! ended), the claim runs the same marking again before the head check and clears the hint, so the
//! messages that were queued during the hold join the digest (spec 5.6: the overflow goes out as a
//! digest). A claim that then finds no head rolls back both; the next claim does them again. A
//! hold returns before the head check, so the age rule of a held head runs only in housekeeping
//! (up to one pass later). A paced hold that `decide` gives no hint for (sends in
//! flight only, or an unknown zone) writes a short hint (`NO_HINT_RECHECK`), so it does not stay
//! in the candidate batch on each claim. An exempt hold writes no hint, so its head stays a
//! candidate: 16 channels (`CANDIDATE_LIMIT`) whose exempt lanes are all at the exempt limit at
//! the same time fill the batch and delay the other channels until a hold ends. This is accepted.
//!
//! **Digest (spec 5.6).** When pacing allows a send and the head is `held`, has no `digest_id`
//! and no counted attempt, the claim locks the deliveries of the head's lane from the head on, in
//! `seq` order (plain `FOR UPDATE`, at most `digest_max_items`). The head is always member 1. The
//! next rows join while each is `held`, `pending`, ready, has no `digest_id` and no counted
//! attempt; the first row
//! that is not stops the digest, so a digest never skips a delivery. One member is a single send.
//! Two or more get one new `digest_id` (`gen_random_uuid()`), and every member gets `sending` and
//! the claim lease; `attempts` and `claim_seq` change on the head only. A head with a counted
//! attempt (a single send that crashed or failed) stays a single send, and such a row never joins
//! a digest as a later member, so its message never arrives once alone and again in a digest with
//! another id. A head that already has a
//! `digest_id` (a retry, a crash after the send, or a release) reloads exactly the not-final
//! members of that `digest_id` and adds none, so a retry has the same idempotency key. When the
//! head of a digest expired, the members that are left go out with the same `digest_id`. Digests
//! are per lane: two agents never share one.
//!
//! **Record (transaction 2).** Lock the channel row (`FOR NO KEY UPDATE`), then one update of the
//! head guarded on `state = 'sending' AND claim_seq = $claimed`. Zero rows means that a newer claim
//! took the delivery (`Recorded::Superseded`). For a digest, when the head update changed its row,
//! one more update moves the other members (locked in `seq` order): success makes them
//! `digested`, a transient error makes them `pending` with the head's `not_before` (the
//! `digest_id` stays), a permanent error makes them `dead`, and a channel fault makes them
//! `pending`. The guard is the claim token `claim_seq`, not
//! `attempts`: a redrive resets `attempts` and a channel fault gives an attempt back, but nothing
//! lowers `claim_seq`, so a claim from before a redrive can never match a later claim. The back-off
//! deadlines of a record use `clock_timestamp()`, so a wait for the channel lock does not shorten
//! them.
//!
//! **Release.** A claim that the dispatcher does not send (a host pause or a short lease at send
//! admission) is given back with one guarded update of the head: `pending`, and the attempt does
//! not count. For a digest, the same transaction then gives back the other members (locked in
//! `seq` order); they keep the `digest_id`. It locks no channel row, and its delivery rows in
//! `seq` order. `DeleteChannel` also locks the delivery rows of the channel in `seq` order, so the
//! two cannot wait in a cycle.
//!
//! **Lock order.** The channel row, then the delivery rows in `seq` order (Global Constraints).
//! Housekeeping is the exception: it writes delivery rows with no channel lock first. This is
//! accepted for PR 1. Housekeeping never takes a channel lock, and a claim or a record holds at
//! most one delivery row while it waits, so they cannot wait on each other in a cycle. The row
//! locks make a race safe: an expiry that a claim sees first leaves a `sending` row with an
//! unexpired claim, which the expiry skips. A claim that sees the expiry first finds the head
//! `dead` and skips it. Each housekeeping statement locks its rows in `seq`, `id` order. A deadlock
//! with a concurrent `ON DELETE SET NULL` cascade of `DeleteChannel` is still possible. Postgres
//! then aborts one of the two transactions. Housekeeping returns the error and runs again on the
//! next pass.
//!
//! All times that decide correctness come from the database clock, the pacing `now` included.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use paigasus_agent_host_core::ids::{AgentId, InboxId, OutboxMessageId, PrincipalId, RunId, ThreadId};
use paigasus_agent_host_core::outbox::pacing::{Pacing, PacingInput, Quiet, decide};
use paigasus_agent_host_core::outbox::{ChannelKind, ChannelSnapshot, ClaimRequest, ClaimedItem, ClaimedSend, DeliveryQueue, Housekept, OutboxKind, Recorded, SendResult, backoff};
use paigasus_agent_host_core::ports::{RepositoryError, TzResolver};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, QueryResult, Statement, TransactionTrait, Value};
use uuid::Uuid;

use super::pending_calls::open_stats;
use super::time::{from_micros, parse_time, to_micros};

/// The most candidate heads that one claim reads.
const CANDIDATE_LIMIT: i64 = 16;

/// `d` is the head of its lane: no not-final delivery of the same lane has a lower `seq`. `sent`,
/// `dead` and `digested` are final.
macro_rules! lane_head {
    () => {
        "NOT EXISTS (SELECT 1 FROM outbox_delivery e \
         WHERE e.channel_id = d.channel_id AND e.inbox_id = d.inbox_id AND e.exempt = d.exempt \
         AND e.seq < d.seq AND e.state IN ('pending', 'sending'))"
    };
}

/// `d` is due: pending and past its back-off, or sending with an expired claim.
macro_rules! ready {
    () => {
        "((d.state = 'pending' AND d.not_before <= now()) OR (d.state = 'sending' AND d.claim_expires_at <= now()))"
    };
}

/// `$1` = kinds (text[]), `$2` = busy channel ids (uuid[]), `$3` = limit. One candidate per
/// channel and exempt value, the oldest due head: a claim skips a channel that another worker
/// holds, so many heads of one held channel must not fill the batch and hide the heads of other
/// channels. The exempt value is in the key, so a held paced lane does not hide the exempt lane of
/// its channel. A paced head is skipped while the pacing hint of its channel is in the future.
const CANDIDATES_SQL: &str = concat!(
    "SELECT id, channel_id, exempt FROM (SELECT DISTINCT ON (d.channel_id, d.exempt) d.id, d.channel_id, d.exempt, d.not_before, d.seq \
     FROM outbox_delivery d JOIN delivery_channel c ON c.id = d.channel_id WHERE ",
    ready!(),
    " AND c.enabled AND (c.fault_until IS NULL OR c.fault_until <= now()) AND (d.exempt OR c.paced_until IS NULL OR c.paced_until <= now()) \
     AND c.kind = ANY($1) AND NOT (c.id = ANY($2)) AND ",
    lane_head!(),
    " ORDER BY d.channel_id, d.exempt, d.not_before, d.seq) heads ORDER BY not_before, seq LIMIT $3"
);

/// `$1` = channel, `$2` = kinds. The channel conditions are checked again under the lock. The
/// previous secret is read only inside its grace time.
const LOCK_CHANNEL_SQL: &str = "SELECT id, kind, target, org_id, principal_id, secret_ciphertext, rate_limit_per_hour, \
     paced_until IS NOT NULL AS hinted, CASE WHEN previous_secret_expires_at > now() THEN previous_secret_ciphertext END AS previous_secret \
     FROM delivery_channel WHERE id = $1 AND enabled AND (fault_until IS NULL OR fault_until <= now()) AND kind = ANY($2) \
     FOR NO KEY UPDATE SKIP LOCKED";

/// `$1` = org, `$2` = principal. No lock: the foreign key of the locked channel row keeps the row.
const SETTINGS_SQL: &str = "SELECT time_zone, quiet_start::text AS quiet_start, quiet_end::text AS quiet_end \
     FROM delivery_settings WHERE org_id = $1 AND principal_id = $2";

/// `$1` = channel, `$2` = exempt (the lane's flag). The counts of the rate limit, on the database
/// clock. A digest in flight counts as one send. A claim with an expired lease does not count. The
/// one-hour bound is in the `WHERE` too, so the sent index limits the rows that the count reads.
/// The `sending` rows are read through `outbox_delivery_sending_idx` (m0010). Public only so that a
/// test can run `EXPLAIN` on this text.
#[doc(hidden)]
pub const PACING_COUNTS_SQL: &str = "SELECT count(*) FILTER (WHERE state = 'sent' AND sent_at > now() - interval '1 hour') AS sent_last_hour, \
     count(DISTINCT coalesce(digest_id, id)) FILTER (WHERE state = 'sending' AND claim_expires_at > now()) AS sending, \
     (EXTRACT(EPOCH FROM min(sent_at) FILTER (WHERE state = 'sent' AND sent_at > now() - interval '1 hour')) * 1000000)::bigint AS oldest_us, \
     (EXTRACT(EPOCH FROM now()) * 1000000)::bigint AS now_us \
     FROM outbox_delivery WHERE channel_id = $1 AND exempt = $2 \
     AND (state = 'sending' OR (state = 'sent' AND sent_at > now() - interval '1 hour'))";

/// `$1` = channel, `$2` = the hint in epoch microseconds.
const PACED_UNTIL_SQL: &str = "UPDATE delivery_channel SET paced_until = 'epoch'::timestamptz + $2::bigint * interval '1 microsecond' WHERE id = $1";

/// `$1` = channel, `$2` = seconds. The hint of a paced hold that `decide` gives no hint for.
const RECHECK_SQL: &str = "UPDATE delivery_channel SET paced_until = now() + make_interval(secs => $2) WHERE id = $1";

/// The hint of a paced hold with no hint of its own: a rate hold by sends in flight only, or an
/// unknown time zone. The channel leaves the candidates for this time, so a hold that every claim
/// finds again does not fill the candidate batch and hide other channels.
const NO_HINT_RECHECK: Duration = Duration::from_secs(10);

/// `$1` = channel. The hint of a hold that has ended.
const CLEAR_HINT_SQL: &str = "UPDATE delivery_channel SET paced_until = NULL WHERE id = $1";

/// `$1` = channel. The ready paced deliveries of every lane of the channel, locked in `seq` order.
const HOLD_SQL: &str = "UPDATE outbox_delivery SET held = true WHERE id IN (SELECT id FROM outbox_delivery \
     WHERE channel_id = $1 AND NOT exempt AND state = 'pending' AND not_before <= now() AND NOT held ORDER BY seq, id FOR UPDATE)";

/// The columns of one claimed item (`row_to_item`), from `d` (the delivery), `m`, `i` and `a`.
macro_rules! item_columns {
    () => {
        "d.id, d.seq, d.digest_id, d.message_id, m.kind, m.org_id, m.inbox_id, m.thread_id, m.run_id, m.subject, m.body, m.payload::text AS payload, \
         a.id AS agent_id, a.name AS agent_name, (EXTRACT(EPOCH FROM m.created_at) * 1000000)::bigint AS created_us"
    };
}

/// The tables of `item_columns!`.
macro_rules! item_tables {
    () => {
        " FROM outbox_delivery d JOIN outbox_message m ON m.id = d.message_id JOIN inbox i ON i.id = m.inbox_id JOIN agent a ON a.id = i.agent_id "
    };
}

/// The base time of a delivery: the redrive time, or else the message creation time. The age rule
/// (`HEAD_SQL` and `DIGEST_ROWS_SQL`, the expired check of a claim), the oldest-pending age
/// (`OLDEST_SQL`) and the delivery latency (`SENT_SQL`) share it. `EXPIRE_STALE_SQL` still holds
/// its own copy of the expression, and `RETENTION_SQL` holds a `greatest(...)` variant of it. A
/// pacing hold does not move it, so the latency and the age include the time that a delivery was
/// `held`. It names the aliases `d` (`outbox_delivery`) and `m` (`outbox_message`).
macro_rules! base_time {
    () => {
        "coalesce(d.redriven_at, m.created_at)"
    };
}

/// `$1` = delivery, `$2` = channel, `$3` = max age in seconds. The head check again, under the
/// channel lock. `expired` applies the age rule on the database clock.
const HEAD_SQL: &str = concat!(
    "SELECT ",
    item_columns!(),
    ", d.held, d.attempts, (now() - ",
    base_time!(),
    ") > make_interval(secs => $3) AS expired",
    item_tables!(),
    "WHERE d.id = $1 AND d.channel_id = $2 AND ",
    ready!(),
    " AND ",
    lane_head!(),
    " FOR UPDATE OF d"
);

/// `$1` = channel, `$2` = lane inbox, `$3` = head seq, `$4` = `digest_max_items`, `$5` = max age
/// in seconds. The rows of a new digest: the paced lane of the head from the head on, locked in
/// `seq` order. `expired` is the age rule of `HEAD_SQL`. The caller takes the prefix of rows that
/// can join.
const DIGEST_ROWS_SQL: &str = concat!(
    "SELECT ",
    item_columns!(),
    ", d.held, d.state, d.attempts, d.not_before <= now() AS ready, (now() - ",
    base_time!(),
    ") > make_interval(secs => $5) AS expired",
    item_tables!(),
    "WHERE d.channel_id = $1 AND d.inbox_id = $2 AND NOT d.exempt AND d.seq >= $3 AND d.state IN ('pending', 'sending') \
     ORDER BY d.seq LIMIT $4 FOR UPDATE OF d"
);

/// `$1` = digest id, `$2` = channel. The not-final members of a digest, locked in `seq` order.
/// A member that expired or that a redrive took out of the digest is not one.
const MEMBERS_SQL: &str = concat!(
    "SELECT ",
    item_columns!(),
    item_tables!(),
    "WHERE d.digest_id = $1 AND d.channel_id = $2 AND d.state IN ('pending', 'sending') ORDER BY d.seq FOR UPDATE OF d"
);

const NEW_DIGEST_ID_SQL: &str = "SELECT gen_random_uuid() AS id";

/// `$1` = member ids (the head included), `$2` = claim lease in seconds, `$3` = digest id. The
/// rows are locked. `CLAIM_SQL` then counts the attempt and the claim token of the head.
const DIGEST_CLAIM_SQL: &str = "UPDATE outbox_delivery SET digest_id = $3, state = 'sending', \
     claim_expires_at = clock_timestamp() + make_interval(secs => $2) WHERE id = ANY($1)";

/// `$1` = delivery.
const EXPIRE_SQL: &str = "UPDATE outbox_delivery SET state = 'dead', last_error = 'expired', claim_expires_at = NULL WHERE id = $1";

/// `$1` = delivery, `$2` = claim lease in seconds. Every claim gets a new claim token.
const CLAIM_SQL: &str = "UPDATE outbox_delivery SET state = 'sending', claim_expires_at = clock_timestamp() + make_interval(secs => $2), \
     attempts = attempts + 1, claim_seq = claim_seq + 1 WHERE id = $1 RETURNING attempts, claim_seq";

/// `$1` = channel.
const RECORD_LOCK_CHANNEL_SQL: &str = "SELECT fault_count FROM delivery_channel WHERE id = $1 FOR NO KEY UPDATE";

/// The guard of every record update: `$1` = head, `$2` = the claim token.
macro_rules! guard {
    () => {
        " WHERE id = $1 AND state = 'sending' AND claim_seq = $2"
    };
}

/// `$1` = head, `$2` = the claim token, `$3` = provider id. It returns the seconds from the base
/// time to `sent_at`, and no row when the claim is stale.
const SENT_SQL: &str = concat!(
    "UPDATE outbox_delivery d SET state = 'sent', sent_at = now(), provider_id = $3, claim_expires_at = NULL \
     FROM outbox_message m WHERE m.id = d.message_id AND d.id = $1 AND d.state = 'sending' AND d.claim_seq = $2 \
     RETURNING EXTRACT(EPOCH FROM (d.sent_at - ",
    base_time!(),
    "))::float8 AS latency"
);

/// `$3` = back-off in seconds, `$4` = last error. The `digest_id` stays. The back-off starts after
/// the channel lock is held (`clock_timestamp()`, not the transaction start).
const TRANSIENT_SQL: &str = concat!(
    "UPDATE outbox_delivery SET state = 'pending', not_before = clock_timestamp() + make_interval(secs => $3), last_error = $4, claim_expires_at = NULL",
    guard!()
);

/// `$3` = last error.
const PERMANENT_SQL: &str = concat!("UPDATE outbox_delivery SET state = 'dead', last_error = $3, claim_expires_at = NULL", guard!());

/// The attempt is given back. A channel fault and a release (a claim that was never sent).
const FAULT_SQL: &str = concat!("UPDATE outbox_delivery SET state = 'pending', attempts = attempts - 1, claim_expires_at = NULL", guard!());

/// The members of a digest other than the head: `$1` = digest id, `$2` = head. Run only after the
/// guarded update of the head changed its row. The rows are locked in `seq` order.
macro_rules! members {
    () => {
        " WHERE state = 'sending' AND id IN (SELECT id FROM outbox_delivery WHERE digest_id = $1 AND id <> $2 AND state = 'sending' \
         ORDER BY seq FOR UPDATE)"
    };
}

const MEMBERS_DIGESTED_SQL: &str = concat!("UPDATE outbox_delivery SET state = 'digested', sent_at = now(), claim_expires_at = NULL", members!());

/// `$3` = last error. The members wait for the head's back-off and keep the `digest_id`.
const MEMBERS_TRANSIENT_SQL: &str = concat!(
    "UPDATE outbox_delivery SET state = 'pending', not_before = (SELECT h.not_before FROM outbox_delivery h WHERE h.id = $2), \
     last_error = $3, claim_expires_at = NULL",
    members!()
);

/// `$3` = last error.
const MEMBERS_DEAD_SQL: &str = concat!("UPDATE outbox_delivery SET state = 'dead', last_error = $3, claim_expires_at = NULL", members!());

/// A channel fault and a release. Only the head counted an attempt.
const MEMBERS_PENDING_SQL: &str = concat!("UPDATE outbox_delivery SET state = 'pending', claim_expires_at = NULL", members!());

/// `$1` = channel, `$2` = back-off in seconds, from the time the lock is held.
const CHANNEL_FAULT_SQL: &str = "UPDATE delivery_channel SET fault_until = clock_timestamp() + make_interval(secs => $2), fault_count = fault_count + 1 WHERE id = $1";

/// `$1` = channel. No write when the count is already 0.
const CHANNEL_OK_SQL: &str = "UPDATE delivery_channel SET fault_count = 0 WHERE id = $1 AND fault_count <> 0";

/// `$1` = batch. The guard of spec 5.5: `DeleteChannel` marks these rows under its channel lock,
/// so this finds a row only if that failed.
const NULL_CHANNEL_SQL: &str = "UPDATE outbox_delivery SET state = 'dead', last_error = 'channel deleted', claim_expires_at = NULL \
     WHERE state IN ('pending', 'sending') AND id IN (SELECT id FROM outbox_delivery \
     WHERE channel_id IS NULL AND state IN ('pending', 'sending') ORDER BY seq, id LIMIT $1 FOR UPDATE)";

/// `$1` = max age in seconds, `$2` = batch. It returns the channel kind of each expired row. The
/// age rule for every not-final delivery, whatever its channel and kind: a disabled or faulted channel (GAP-C), and a kind that no replica can
/// send (for example `email` with no `outbox.smtp`), are never claimed, so the claim cannot apply
/// the rule to them. A delivery in flight (an unexpired claim) is left to its record.
const EXPIRE_STALE_SQL: &str = "UPDATE outbox_delivery SET state = 'dead', last_error = 'expired', claim_expires_at = NULL \
     WHERE state IN ('pending', 'sending') AND id IN (SELECT d.id FROM outbox_delivery d \
     JOIN outbox_message m ON m.id = d.message_id \
     WHERE (d.state = 'pending' OR (d.state = 'sending' AND d.claim_expires_at <= now())) \
     AND now() - coalesce(d.redriven_at, m.created_at) > make_interval(secs => $1) \
     ORDER BY d.seq, d.id LIMIT $2 FOR UPDATE OF d) \
     RETURNING (SELECT c.kind FROM delivery_channel c WHERE c.id = outbox_delivery.channel_id) AS kind";

/// `$1` = retention in days, `$2` = batch. The retention counts from the latest of `sent_at`,
/// `redriven_at` and the message's `created_at` (`greatest` skips NULLs), so a late redrive keeps
/// the full retention.
const RETENTION_SQL: &str = "DELETE FROM outbox_delivery WHERE state IN ('sent', 'digested', 'dead') AND id IN (SELECT d.id FROM outbox_delivery d \
     JOIN outbox_message m ON m.id = d.message_id \
     WHERE d.state IN ('sent', 'digested', 'dead') AND greatest(d.sent_at, d.redriven_at, m.created_at) < now() - make_interval(days => $1) \
     ORDER BY d.seq, d.id LIMIT $2 FOR UPDATE OF d)";

/// `$1` = retention in days, `$2` = batch. A message with no delivery left.
const ORPHAN_SQL: &str = "DELETE FROM outbox_message WHERE id IN (SELECT m.id FROM outbox_message m \
     WHERE m.created_at < now() - make_interval(days => $1) \
     AND NOT EXISTS (SELECT 1 FROM outbox_delivery d WHERE d.message_id = m.id) ORDER BY m.seq LIMIT $2 FOR UPDATE)";

/// The age of the oldest not-final delivery of each channel kind, from the same start as the age rule.
const OLDEST_SQL: &str = concat!(
    "SELECT c.kind, EXTRACT(EPOCH FROM now() - min(",
    base_time!(),
    "))::float8 AS secs \
     FROM outbox_delivery d JOIN delivery_channel c ON c.id = d.channel_id JOIN outbox_message m ON m.id = d.message_id \
     WHERE d.state IN ('pending', 'sending') GROUP BY c.kind"
);

const DEAD_SQL: &str = "SELECT count(*) AS n FROM outbox_delivery WHERE state = 'dead'";

/// The settings of the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueSettings {
    /// The claim lease of a send.
    pub claim_ttl: Duration,
    /// The age after which a delivery goes `dead` with `last_error = 'expired'`.
    pub max_age: Duration,
    /// The base of the back-off (`backoff`).
    pub backoff_base: Duration,
    /// Final deliveries older than this are deleted.
    pub retention_days: u32,
    /// The most rows that one housekeeping statement changes.
    pub batch: u32,
    /// The hourly rate limit of the exempt lane of one channel (`outbox.exempt_rate_limit_per_hour`).
    pub exempt_rate_limit_per_hour: u32,
    /// The most members of one digest (`outbox.digest_max_items`).
    pub digest_max_items: u32,
}

/// The count of claim-time expiries since the last housekeeping pass, per channel kind.
#[derive(Debug, Default)]
struct ClaimExpiries {
    webhook: AtomicU64,
    email: AtomicU64,
}

impl ClaimExpiries {
    fn slot(&self, kind: ChannelKind) -> &AtomicU64 {
        match kind {
            ChannelKind::Webhook => &self.webhook,
            ChannelKind::Email => &self.email,
        }
    }
}

/// The Postgres delivery queue.
#[derive(Clone)]
pub struct PgDeliveryQueue {
    db: DatabaseConnection,
    settings: QueueSettings,
    /// The zones of the quiet hours.
    tz: Arc<dyn TzResolver>,
    /// A claim that expires a head gives no claim, so it counts the expiry here.
    /// `housekeep` reports and resets the counts.
    claim_expiries: Arc<ClaimExpiries>,
    /// The channels with an unknown quiet-hours zone that this process has warned about. The
    /// next claims of such a channel log at debug.
    unknown_zone_warned: Arc<Mutex<HashSet<Uuid>>>,
}

impl PgDeliveryQueue {
    #[must_use]
    pub fn new(db: DatabaseConnection, settings: QueueSettings, tz: Arc<dyn TzResolver>) -> Self {
        Self {
            db,
            settings,
            tz,
            claim_expiries: Arc::default(),
            unknown_zone_warned: Arc::default(),
        }
    }

    /// One try to claim a candidate. `None`: the channel is held or changed, pacing holds the
    /// lane, the candidate is not the due head any more, or it expired. Every path ends the
    /// transaction.
    async fn try_claim(&self, delivery: Uuid, channel: Uuid, exempt: bool, kinds: &[String]) -> Result<Option<ClaimedSend>, RepositoryError> {
        let tx = self.db.begin().await.map_err(store)?;
        let Some(ch) = tx.query_one_raw(stmt(LOCK_CHANNEL_SQL, vec![channel.into(), kinds.to_vec().into()])).await.map_err(store)? else {
            tx.rollback().await.map_err(store)?;
            return Ok(None);
        };
        let snapshot = row_to_channel(&ch)?;
        let rate: i32 = ch.try_get("", "rate_limit_per_hour").map_err(store)?;
        let hinted: bool = ch.try_get("", "hinted").map_err(store)?;
        if let Pacing::Hold { hint } = self.pace(&tx, &snapshot, exempt, count(rate)).await? {
            if exempt {
                tx.rollback().await.map_err(store)?;
                return Ok(None);
            }
            match hint {
                Some(hint) => tx.execute_raw(stmt(PACED_UNTIL_SQL, vec![channel.into(), to_micros(hint).into()])).await.map_err(store)?,
                None => tx.execute_raw(stmt(RECHECK_SQL, vec![channel.into(), secs(NO_HINT_RECHECK)])).await.map_err(store)?,
            };
            tx.execute_raw(stmt(HOLD_SQL, vec![channel.into()])).await.map_err(store)?;
            tx.commit().await.map_err(store)?;
            return Ok(None);
        }
        if hinted && !exempt {
            // The hold has ended. Mark the paced deliveries that were queued while the hint held
            // the channel, so that they join the digest, then clear the hint.
            tx.execute_raw(stmt(HOLD_SQL, vec![channel.into()])).await.map_err(store)?;
            tx.execute_raw(stmt(CLEAR_HINT_SQL, vec![channel.into()])).await.map_err(store)?;
        }
        let values = vec![delivery.into(), channel.into(), self.settings.max_age.as_secs_f64().into()];
        let Some(head) = tx.query_one_raw(stmt(HEAD_SQL, values)).await.map_err(store)? else {
            tx.rollback().await.map_err(store)?;
            return Ok(None);
        };
        if head.try_get::<bool>("", "expired").map_err(store)? {
            tx.execute_raw(stmt(EXPIRE_SQL, vec![delivery.into()])).await.map_err(store)?;
            tx.commit().await.map_err(store)?;
            self.claim_expiries.slot(snapshot.kind).fetch_add(1, Ordering::Relaxed);
            return Ok(None);
        }
        let (digest_id, items) = self.digest(&tx, &head, delivery, channel).await?;
        if let Some(digest) = digest_id {
            let ids: Vec<Uuid> = items.iter().map(|i| i.delivery).collect();
            tx.execute_raw(stmt(DIGEST_CLAIM_SQL, vec![ids.into(), secs(self.settings.claim_ttl), digest.into()]))
                .await
                .map_err(store)?;
        }
        let (attempts, claim_seq) = claim_head(&tx, delivery, self.settings.claim_ttl).await?;
        let send = ClaimedSend {
            head: delivery,
            attempts,
            claim_seq,
            digest_id,
            channel: snapshot,
            items,
        };
        tx.commit().await.map_err(store)?;
        Ok(Some(send))
    }

    /// The members of the send of the locked `head`, in `seq` order, and its digest id. See the
    /// module docs. The caller writes the claim.
    async fn digest(&self, tx: &DatabaseTransaction, head: &QueryResult, delivery: Uuid, channel: Uuid) -> Result<(Option<Uuid>, Vec<ClaimedItem>), RepositoryError> {
        let single = || -> Result<(Option<Uuid>, Vec<ClaimedItem>), RepositoryError> { Ok((None, vec![row_to_item(head)?])) };
        if let Some(digest) = head.try_get::<Option<Uuid>>("", "digest_id").map_err(store)? {
            let rows = tx.query_all_raw(stmt(MEMBERS_SQL, vec![digest.into(), channel.into()])).await.map_err(store)?;
            let items = rows.iter().map(row_to_item).collect::<Result<Vec<_>, _>>()?;
            if items.first().map(|i| i.delivery) != Some(delivery) {
                return Err(RepositoryError::Store(format!("the members of digest {digest} do not start with its head")));
            }
            return Ok((Some(digest), items));
        }
        let held: bool = head.try_get("", "held").map_err(store)?;
        let attempts: i32 = head.try_get("", "attempts").map_err(store)?;
        if !held || attempts != 0 {
            return single();
        }
        let inbox: Uuid = head.try_get("", "inbox_id").map_err(store)?;
        let seq: i64 = head.try_get("", "seq").map_err(store)?;
        let max = i64::from(self.settings.digest_max_items);
        let rows = tx
            .query_all_raw(stmt(
                DIGEST_ROWS_SQL,
                vec![channel.into(), inbox.into(), seq.into(), max.into(), self.settings.max_age.as_secs_f64().into()],
            ))
            .await
            .map_err(store)?;
        let mut items = vec![row_to_item(head)?];
        // The head is row 1 (the lowest `seq` of its lane). The rows after it join while they can. An expired row stops the digest: it
        // stays `pending` and its own claim expires it.
        for row in rows.iter().skip_while(|r| r.try_get::<Uuid>("", "id").ok() == Some(delivery)) {
            let joins = row.try_get::<bool>("", "held").map_err(store)?
                && row.try_get::<String>("", "state").map_err(store)? == "pending"
                && row.try_get::<bool>("", "ready").map_err(store)?
                && !row.try_get::<bool>("", "expired").map_err(store)?
                && row.try_get::<Option<Uuid>>("", "digest_id").map_err(store)?.is_none()
                && row.try_get::<i32>("", "attempts").map_err(store)? == 0;
            if !joins {
                break;
            }
            items.push(row_to_item(row)?);
        }
        if items.len() < 2 {
            return single();
        }
        let id = tx
            .query_one_raw(stmt(NEW_DIGEST_ID_SQL, vec![]))
            .await
            .map_err(store)?
            .ok_or_else(|| RepositoryError::Store("gen_random_uuid returned no row".to_string()))?
            .try_get("", "id")
            .map_err(store)?;
        Ok((Some(id), items))
    }

    /// The pacing decision of the lane with `exempt` on the locked channel `ch`. `limit` is the
    /// channel's rate limit; an exempt lane uses `exempt_rate_limit_per_hour`.
    async fn pace(&self, tx: &DatabaseTransaction, ch: &ChannelSnapshot, exempt: bool, limit: u32) -> Result<Pacing, RepositoryError> {
        let counts = tx
            .query_one_raw(stmt(PACING_COUNTS_SQL, vec![ch.id.into(), exempt.into()]))
            .await
            .map_err(store)?
            .ok_or_else(|| RepositoryError::Store("the pacing counts returned no row".to_string()))?;
        let now = from_micros(counts.try_get("", "now_us").map_err(store)?).map_err(store)?;
        let oldest: Option<i64> = counts.try_get("", "oldest_us").map_err(store)?;
        let quiet = if exempt {
            None
        } else {
            match self.quiet(tx, ch).await? {
                Ok(quiet) => quiet,
                Err(zone) => {
                    if self.unknown_zone_warned.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(ch.id) {
                        tracing::warn!(channel = %ch.id, zone = %zone, "the time zone of the quiet hours is unknown; the paced lanes of the channel are held");
                    } else {
                        tracing::debug!(channel = %ch.id, zone = %zone, "the time zone of the quiet hours is unknown; the paced lanes of the channel are held");
                    }
                    return Ok(Pacing::Hold { hint: None });
                }
            }
        };
        let input = PacingInput {
            now,
            exempt,
            quiet,
            limit_per_hour: if exempt { self.settings.exempt_rate_limit_per_hour } else { limit },
            sent_last_hour: big_count(counts.try_get("", "sent_last_hour").map_err(store)?),
            sending: big_count(counts.try_get("", "sending").map_err(store)?),
            oldest_sent_in_hour: oldest.map(from_micros).transpose().map_err(store)?,
        };
        Ok(decide(&input))
    }

    /// The quiet hours of the channel's principal. `Err(zone)`: the zone does not resolve (for
    /// example after a change of the time zone database).
    async fn quiet(&self, tx: &DatabaseTransaction, ch: &ChannelSnapshot) -> Result<Result<Option<Quiet>, String>, RepositoryError> {
        let row = tx
            .query_one_raw(stmt(SETTINGS_SQL, vec![ch.org.into(), ch.principal.uuid().into()]))
            .await
            .map_err(store)?
            .ok_or_else(|| RepositoryError::Store("the delivery settings of the channel are missing".to_string()))?;
        let start: Option<String> = row.try_get("", "quiet_start").map_err(store)?;
        let end: Option<String> = row.try_get("", "quiet_end").map_err(store)?;
        let (Some(start), Some(end)) = (start, end) else { return Ok(Ok(None)) };
        let zone: String = row.try_get("", "time_zone").map_err(store)?;
        let Ok(tz) = self.tz.resolve(&zone) else { return Ok(Err(zone)) };
        Ok(Ok(Some(Quiet {
            tz,
            start: parse_time(&start).map_err(store)?,
            end: parse_time(&end).map_err(store)?,
        })))
    }
}

/// The new `attempts` and the new claim token of the head.
async fn claim_head(tx: &DatabaseTransaction, delivery: Uuid, ttl: Duration) -> Result<(i32, i64), RepositoryError> {
    let row = tx
        .query_one_raw(stmt(CLAIM_SQL, vec![delivery.into(), ttl.as_secs_f64().into()]))
        .await
        .map_err(store)?
        .ok_or_else(|| RepositoryError::Store("the claim update returned no row".to_string()))?;
    Ok((row.try_get("", "attempts").map_err(store)?, row.try_get("", "claim_seq").map_err(store)?))
}

fn stmt(sql: &str, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
}

fn store(e: impl std::fmt::Display) -> RepositoryError {
    RepositoryError::Store(e.to_string())
}

fn secs(d: Duration) -> Value {
    d.as_secs_f64().into()
}

fn row_to_channel(row: &QueryResult) -> Result<ChannelSnapshot, RepositoryError> {
    let kind: String = row.try_get("", "kind").map_err(store)?;
    Ok(ChannelSnapshot {
        id: row.try_get("", "id").map_err(store)?,
        kind: ChannelKind::parse(&kind).ok_or_else(|| RepositoryError::Store(format!("unknown channel kind {kind:?}")))?,
        target: row.try_get("", "target").map_err(store)?,
        org: row.try_get("", "org_id").map_err(store)?,
        principal: PrincipalId::from_uuid(row.try_get("", "principal_id").map_err(store)?),
        secret: row.try_get("", "secret_ciphertext").map_err(store)?,
        previous_secret: row.try_get("", "previous_secret").map_err(store)?,
    })
}

/// One item from the columns of `item_columns!`.
fn row_to_item(row: &QueryResult) -> Result<ClaimedItem, RepositoryError> {
    let org: Uuid = row.try_get("", "org_id").map_err(store)?;
    let kind: String = row.try_get("", "kind").map_err(store)?;
    Ok(ClaimedItem {
        delivery: row.try_get("", "id").map_err(store)?,
        message: OutboxMessageId::from_uuid(row.try_get("", "message_id").map_err(store)?),
        seq: row.try_get("", "seq").map_err(store)?,
        kind: OutboxKind::parse(&kind).ok_or_else(|| RepositoryError::Store(format!("unknown message kind {kind:?}")))?,
        inbox: InboxId::new(org, row.try_get("", "inbox_id").map_err(store)?),
        agent: AgentId::new(org, row.try_get("", "agent_id").map_err(store)?),
        agent_name: row.try_get("", "agent_name").map_err(store)?,
        thread: ThreadId::from_uuid(row.try_get("", "thread_id").map_err(store)?),
        run: RunId::new(org, row.try_get("", "run_id").map_err(store)?),
        subject: row.try_get("", "subject").map_err(store)?,
        body: row.try_get("", "body").map_err(store)?,
        payload: payload_value(&row.try_get::<String>("", "payload").map_err(store)?)?,
        created_at: from_micros(row.try_get("", "created_us").map_err(store)?).map_err(store)?,
    })
}

/// The `payload` column as JSON. The column is `jsonb`, so its text always parses. The error
/// text holds only the position of the fault, never the payload, which can hold a token.
fn payload_value(text: &str) -> Result<serde_json::Value, RepositoryError> {
    serde_json::from_str(text).map_err(|e| RepositoryError::Store(format!("the payload of an outbox message is not JSON: line {}, column {}", e.line(), e.column())))
}

/// A count from a non-negative `i32` column, for `backoff` and the rate limit.
fn count(n: i32) -> u32 {
    u32::try_from(n).unwrap_or(0)
}

/// A `count(*)` for the pacing input. A count past `u32::MAX` holds the lane.
fn big_count(n: i64) -> u32 {
    u32::try_from(n.max(0)).unwrap_or(u32::MAX)
}

#[async_trait]
impl DeliveryQueue for PgDeliveryQueue {
    async fn claim(&self, req: &ClaimRequest) -> Result<Option<ClaimedSend>, RepositoryError> {
        let kinds: Vec<String> = req.kinds.iter().map(|k| k.as_str().to_string()).collect();
        if kinds.is_empty() {
            return Ok(None);
        }
        let values = vec![kinds.clone().into(), req.busy.clone().into(), CANDIDATE_LIMIT.into()];
        let candidates = self.db.query_all_raw(stmt(CANDIDATES_SQL, values)).await.map_err(store)?;
        for row in candidates {
            let delivery: Uuid = row.try_get("", "id").map_err(store)?;
            let channel: Uuid = row.try_get("", "channel_id").map_err(store)?;
            let exempt: bool = row.try_get("", "exempt").map_err(store)?;
            if let Some(send) = self.try_claim(delivery, channel, exempt, &kinds).await? {
                return Ok(Some(send));
            }
        }
        Ok(None)
    }

    async fn record(&self, claim: &ClaimedSend, result: &SendResult) -> Result<Recorded, RepositoryError> {
        let tx = self.db.begin().await.map_err(store)?;
        let Some(ch) = tx.query_one_raw(stmt(RECORD_LOCK_CHANNEL_SQL, vec![claim.channel.id.into()])).await.map_err(store)? else {
            // The channel was deleted. `DeleteChannel` marked the delivery dead.
            tx.rollback().await.map_err(store)?;
            return Ok(Recorded::Superseded);
        };
        let fault_count: i32 = ch.try_get("", "fault_count").map_err(store)?;
        let guard = || -> Vec<Value> { vec![claim.head.into(), claim.claim_seq.into()] };
        let with = |extra: Vec<Value>| -> Vec<Value> { guard().into_iter().chain(extra).collect() };
        let (sql, values) = match result {
            SendResult::Sent { provider_id } => (SENT_SQL, with(vec![provider_id.clone().into()])),
            SendResult::Transient(error) => (TRANSIENT_SQL, with(vec![secs(backoff(self.settings.backoff_base, count(claim.attempts))), error.clone().into()])),
            SendResult::Permanent(error) => (PERMANENT_SQL, with(vec![error.clone().into()])),
            SendResult::ChannelFault { .. } => (FAULT_SQL, guard()),
        };
        // The `sent` statement returns the latency. A missing row is a stale claim, as for the others.
        let mut latency = None;
        let applied = if matches!(result, SendResult::Sent { .. }) {
            match tx.query_one_raw(stmt(sql, values)).await.map_err(store)? {
                Some(row) => {
                    latency = Some(row.try_get::<f64>("", "latency").map_err(store)?);
                    true
                }
                None => false,
            }
        } else {
            tx.execute_raw(stmt(sql, values)).await.map_err(store)?.rows_affected() != 0
        };
        if !applied {
            tx.rollback().await.map_err(store)?;
            return Ok(Recorded::Superseded);
        }
        if let Some(digest) = claim.digest_id {
            let members = |extra: Vec<Value>| -> Vec<Value> { vec![digest.into(), claim.head.into()].into_iter().chain(extra).collect() };
            let (sql, values) = match result {
                SendResult::Sent { .. } => (MEMBERS_DIGESTED_SQL, members(vec![])),
                SendResult::Transient(error) => (MEMBERS_TRANSIENT_SQL, members(vec![error.clone().into()])),
                SendResult::Permanent(error) => (MEMBERS_DEAD_SQL, members(vec![error.clone().into()])),
                SendResult::ChannelFault { .. } => (MEMBERS_PENDING_SQL, members(vec![])),
            };
            tx.execute_raw(stmt(sql, values)).await.map_err(store)?;
        }
        match result {
            SendResult::Sent { .. } => {
                tx.execute_raw(stmt(CHANNEL_OK_SQL, vec![claim.channel.id.into()])).await.map_err(store)?;
            }
            SendResult::ChannelFault { .. } => {
                // The back-off uses the count before the increment (spec 5.5).
                let wait = backoff(self.settings.backoff_base, count(fault_count));
                tx.execute_raw(stmt(CHANNEL_FAULT_SQL, vec![claim.channel.id.into(), secs(wait)])).await.map_err(store)?;
            }
            SendResult::Transient(_) | SendResult::Permanent(_) => {}
        }
        tx.commit().await.map_err(store)?;
        if let Some(latency) = latency {
            metrics::histogram!(paigasus_observability::names::AGENT_HOST_OUTBOX_DELIVERY_LATENCY_SECONDS, "kind" => claim.channel.kind.as_str()).record(latency);
        }
        Ok(Recorded::Applied)
    }

    async fn release(&self, claim: &ClaimedSend) -> Result<Recorded, RepositoryError> {
        // The delivery rows only: no channel lock is needed, because the channel does not change.
        let values = vec![claim.head.into(), claim.claim_seq.into()];
        let Some(digest) = claim.digest_id else {
            let changed = self.db.execute_raw(stmt(FAULT_SQL, values)).await.map_err(store)?.rows_affected();
            return Ok(if changed == 0 { Recorded::Superseded } else { Recorded::Applied });
        };
        let tx = self.db.begin().await.map_err(store)?;
        if tx.execute_raw(stmt(FAULT_SQL, values)).await.map_err(store)?.rows_affected() == 0 {
            tx.rollback().await.map_err(store)?;
            return Ok(Recorded::Superseded);
        }
        tx.execute_raw(stmt(MEMBERS_PENDING_SQL, vec![digest.into(), claim.head.into()])).await.map_err(store)?;
        tx.commit().await.map_err(store)?;
        Ok(Recorded::Applied)
    }

    async fn housekeep(&self) -> Result<Housekept, RepositoryError> {
        let batch = i64::from(self.settings.batch);
        let days = i32::try_from(self.settings.retention_days).map_err(store)?;
        self.db.execute_raw(stmt(NULL_CHANNEL_SQL, vec![batch.into()])).await.map_err(store)?;
        let expired_rows = self.db.query_all_raw(stmt(EXPIRE_STALE_SQL, vec![secs(self.settings.max_age), batch.into()])).await.map_err(store)?;
        let expired = u64::try_from(expired_rows.len()).map_err(store)?;
        let mut expired_counts = [(ChannelKind::Webhook, 0_u64), (ChannelKind::Email, 0_u64)];
        for row in &expired_rows {
            // NULL: a concurrent `DeleteChannel` removed the channel after the update.
            let kind: Option<String> = row.try_get("", "kind").map_err(store)?;
            if let Some(slot) = expired_counts.iter_mut().find(|(k, _)| Some(k.as_str()) == kind.as_deref()) {
                slot.1 += 1;
            }
        }
        let deleted = self.db.execute_raw(stmt(RETENTION_SQL, vec![days.into(), batch.into()])).await.map_err(store)?.rows_affected();
        self.db.execute_raw(stmt(ORPHAN_SQL, vec![days.into(), batch.into()])).await.map_err(store)?;
        let rows = self.db.query_all_raw(stmt(OLDEST_SQL, vec![])).await.map_err(store)?;
        let mut oldest_pending_secs = vec![(ChannelKind::Webhook, 0.0), (ChannelKind::Email, 0.0)];
        for row in rows {
            let kind: String = row.try_get("", "kind").map_err(store)?;
            let age: f64 = row.try_get("", "secs").map_err(store)?;
            if let Some(slot) = oldest_pending_secs.iter_mut().find(|(k, _)| k.as_str() == kind) {
                slot.1 = age;
            }
        }
        let dead = self
            .db
            .query_one_raw(stmt(DEAD_SQL, vec![]))
            .await
            .map_err(store)?
            .ok_or_else(|| RepositoryError::Store("the dead count returned no row".to_string()))?
            .try_get::<i64>("", "n")
            .map_err(store)?;
        let dead = u64::try_from(dead).map_err(store)?;
        // The approval stats come before the swap below: an error in this read must keep the
        // claim-time counts for the next pass.
        let (approvals_open, approvals_oldest_open_secs) = open_stats(&self.db).await.map_err(store)?;
        // Read the claim-time counts last, so that an error above keeps them for the next pass.
        let expired_by_kind = expired_counts
            .into_iter()
            .map(|(kind, n)| (kind, n + self.claim_expiries.slot(kind).swap(0, Ordering::Relaxed)))
            .filter(|(_, n)| *n > 0)
            .collect();
        Ok(Housekept {
            expired,
            deleted,
            oldest_pending_secs,
            dead,
            expired_by_kind,
            approvals_open,
            approvals_oldest_open_secs,
        })
    }
}
