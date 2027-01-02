// SPDX-License-Identifier: Apache-2.0

//! The Postgres adapter of `ExternalAgentRegistry` (SMA-1039 spec 5.2, 5.5 and 5.6).
//!
//! **A write.** Lock the `agent` row, read the stored values with a second statement, write, add one
//! change row, take the next change number, commit. The lock and the read are two statements on
//! purpose. One statement that joins the side table and waits on the lock reads the side table as it
//! was before the wait.
//!
//! **The change number (SMA-1175 spec 5.2).** Each write that adds a change row locks the one row of
//! `agent_route_head` as its last step, and keeps the lock until the commit. One write does not: a
//! declared framework is no part of a route, so it takes no number (SMA-1050). A credential report that
//! changes the stored result does the same, with no change row. So the order of the numbers is the
//! order of the commits, and a reader that sees a number sees each change before it.
//!
//! **A registration** takes an advisory lock of the org before it counts, so two registrations at
//! the limit cannot both pass.
//!
//! **A claim of probes** locks only rows of `agent_observation`, and it never waits for a
//! row lock (SMA-1047). It reads the values of the agents in a new statement after the lock.
//!
//! **A report** locks the row of `agent_observation`, and it waits for that lock. A health report locks
//! nothing else, and a framework report locks nothing else. A credential report that changes the stored
//! result then locks the head row.
//!
//! **The order of the locks.** An admin write: the `agent` row, then the row of `agent_observation`
//! (only a registration, an archive, and a write that resets a result), then the head row. A report: the
//! row of `agent_observation`, then the head row (only a credential report with a new result). A claim:
//! rows of `agent_observation` with `SKIP LOCKED`, and never the head row. After the head row a writer
//! locks only its row of `agent_route_org`, and each writer of that table holds the head row. So the
//! head row is the last lock that a writer can wait for, and no deadlock occurs.

use std::time::Duration;

use async_trait::async_trait;
use jiff::Timestamp;
use paigasus_agent_host_core::external_agent::{
    ChangeAction, ChangeAuthor, ChangeCredential, ChangeRecord, ClaimedProbe, CredentialChange, CredentialReport, CredentialResult, EntryPath, ExternalAgentFields, ExternalAgentPatch,
    ExternalAgentProtocol, ExternalAgentRecord, HealthReport, HealthResult, NewCredential, Observation, OrgRouteChange, ProbeClaim, ProbeKind, ProbeTiming, Reachability, ResealCandidate, ResealWrite,
    RouteChanges, RouteCursor, RouteRecord, RouteSnapshot, RouteStamp, SealedBlob, StoredCredentialReport, UrlChange, UrlMark, WrittenAgent,
};
use paigasus_agent_host_core::framework::{DetectedFramework, FrameworkConfidence, FrameworkDetection, FrameworkEvidence, FrameworkPeriod, FrameworkReport, FrameworkSignal};
use paigasus_agent_host_core::ids::{AgentId, PrincipalId};
use paigasus_agent_host_core::ports::ExternalAgentRegistry;
use paigasus_agent_host_core::registry::{Page, PageRequest, RegistryError};
use paigasus_model_seal::{KeyId, blob_key_id};
use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction, QueryResult, TransactionTrait};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::agent_registry::{NAME_INDEX, finish_page, is_unique_violation, opt_time, page_limit, stmt, store};
use super::time::{from_micros, to_micros};
use crate::application::external_agents::rules::url_mark;

/// The unique index on the label of an active external agent, with no regard to case.
const LABEL_INDEX: &str = "agent_external_label_active";

/// The first key of the advisory lock of a registration. The second key is a hash of the org. The
/// two-key form has its own key space, so it cannot meet the one-key locks of this database.
const REGISTER_LOCK_CLASS: i32 = 5_581_039;

const REGISTER_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock($1, hashtext($2::text))";

// Every statement below that reads `agent` names the kind (spec 5.5, number 7). The join to
// `agent_external` alone keeps a hosted row out too, because the foreign key of that table permits
// no hosted agent. `tests/agent_kind_pg.rs` removes that key and tests each filter alone. A
// statement is `pub` when that test must run it alone.

/// `$1` = org.
const COUNT_ACTIVE_SQL: &str = "SELECT count(*) AS n FROM agent WHERE org_id = $1 AND kind = 'external' AND archived_at IS NULL";

/// The columns of `row_to_route`.
macro_rules! route_columns {
    () => {
        "a.id, a.org_id, a.name, \
         x.description, x.url, x.protocol, x.protocol_version, x.enabled, x.entry_paths, x.allow_system_messages, x.health_path, x.route_generation, \
         x.credential_blob, x.credential_generation, o.credential_result"
    };
}

/// The joins of an external agent.
macro_rules! external_from {
    () => {
        " FROM agent a JOIN agent_external x ON x.org_id = a.org_id AND x.agent_id = a.id \
         JOIN agent_observation o ON o.org_id = a.org_id AND o.agent_id = a.id WHERE a.kind = 'external' "
    };
}

/// The columns of `row_to_detection`. The JSON columns are text, and the times are microseconds.
macro_rules! detection_columns {
    () => {
        "o.detected_framework, o.detected_version, o.detected_confidence, \
         (EXTRACT(EPOCH FROM o.detected_first_at) * 1000000)::bigint AS detected_first_us, \
         (EXTRACT(EPOCH FROM o.detected_last_at) * 1000000)::bigint AS detected_last_us, \
         o.detected_evidence::text AS detected_evidence, o.detected_history::text AS detected_history"
    };
}

/// The columns and the joins of `row_to_record`.
macro_rules! external_select {
    () => {
        concat!(
            "SELECT ",
            route_columns!(),
            ", a.version, \
         (EXTRACT(EPOCH FROM a.created_at) * 1000000)::bigint AS created_us, \
         (EXTRACT(EPOCH FROM a.updated_at) * 1000000)::bigint AS updated_us, \
         (EXTRACT(EPOCH FROM a.archived_at) * 1000000)::bigint AS archived_us, \
         x.declared_framework, o.reachability, o.reachability_reason, \
         (EXTRACT(EPOCH FROM o.last_check_at) * 1000000)::bigint AS last_check_us, \
         (EXTRACT(EPOCH FROM o.last_success_at) * 1000000)::bigint AS last_success_us, \
         (EXTRACT(EPOCH FROM o.credential_checked_at) * 1000000)::bigint AS credential_checked_us, ",
            detection_columns!(),
            external_from!()
        )
    };
}

const GET_SQL: &str = concat!(external_select!(), "AND a.id = $1");

const LIST_SQL: &str = concat!(
    external_select!(),
    "AND a.org_id = $1 AND ($2 OR a.archived_at IS NULL) AND ($3::uuid IS NULL OR a.id > $3) ORDER BY a.id LIMIT $4"
);

/// The head row and the routes come from one statement, so from one snapshot. An org with no route
/// gives one row, with a NULL `id`. It reads no column of the detection and no declared framework.
const ROUTES_SQL: &str = concat!(
    "SELECT h.epoch AS head_epoch, h.seq AS head_seq, r.* FROM agent_route_head h LEFT JOIN (SELECT ",
    route_columns!(),
    external_from!(),
    "AND a.org_id = $1 AND a.archived_at IS NULL AND x.enabled) r ON true ORDER BY lower(r.name)"
);

/// The head row and the changed orgs, in one statement. `$1` and `$2` = the cursor, or NULL. `$3` =
/// limit. With no cursor, or with a cursor that is not valid, it gives one row with a NULL `org_id`.
const ROUTE_CHANGES_SQL: &str = "SELECT h.epoch AS head_epoch, h.seq AS head_seq, c.org_id, c.seq, c.route_seq FROM agent_route_head h \
     LEFT JOIN LATERAL (SELECT o.org_id, o.seq, o.route_seq FROM agent_route_org o WHERE h.epoch = $1::uuid AND h.seq >= $2::bigint AND o.seq > $2::bigint ORDER BY o.seq LIMIT $3) c ON true \
     ORDER BY c.seq";

/// The wait of a writer for the head row. A wait that ends with this timeout is a `Store` error.
const LOCK_TIMEOUT_SQL: &str = "SET LOCAL lock_timeout = '5s'";

const BUMP_HEAD_SQL: &str = "UPDATE agent_route_head SET seq = seq + 1 RETURNING epoch, seq";

/// `$1` = org, `$2` = the new number, `$3` = true when the change is not only a reseal. The first
/// change of an org can be a reseal. Then `route_seq` is 0.
const BUMP_ORG_SQL: &str = "INSERT INTO agent_route_org AS o (org_id, seq, route_seq) VALUES ($1, $2, CASE WHEN $3 THEN $2 ELSE 0 END) \
     ON CONFLICT (org_id) DO UPDATE SET seq = excluded.seq, route_seq = CASE WHEN $3 THEN excluded.seq ELSE o.route_seq END RETURNING route_seq";

/// `$1` = org, `$2` = agent.
pub const LOCK_SQL: &str = "SELECT 1 AS locked FROM agent WHERE org_id = $1 AND id = $2 AND kind = 'external' FOR UPDATE";

const INSERT_AGENT_SQL: &str = "INSERT INTO agent (id, org_id, name, kind, model, instructions) VALUES ($1, $2, $3, 'external', '', '')";

const INSERT_EXTERNAL_SQL: &str = "INSERT INTO agent_external (org_id, agent_id, description, url, protocol, protocol_version, enabled, entry_paths, allow_system_messages, health_path, \
     credential_blob, credential_generation) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)";

const INSERT_OBSERVATION_SQL: &str = "INSERT INTO agent_observation (org_id, agent_id) VALUES ($1, $2)";

/// `$1` = org, `$2` = agent.
pub const BUMP_VERSION_SQL: &str = "UPDATE agent SET version = version + 1, updated_at = now() WHERE org_id = $1 AND id = $2 AND kind = 'external'";

const UPDATE_EXTERNAL_SQL: &str = "UPDATE agent_external SET description = $3, url = $4, protocol = $5, protocol_version = $6, enabled = $7, entry_paths = $8, allow_system_messages = $9, health_path = $10, \
     route_generation = route_generation + $11 WHERE org_id = $1 AND agent_id = $2";

/// `$3` = the blob, or NULL to remove it. `$4` and `$5` = the steps of the two generations. Only
/// [`write_credential`] runs it.
const WRITE_CREDENTIAL_SQL: &str = "UPDATE agent_external SET credential_blob = $3, credential_generation = credential_generation + $4, route_generation = route_generation + $5 \
     WHERE org_id = $1 AND agent_id = $2";

/// A new URL or a new health path is a new place. The step of the sequence ends an open claim, so a
/// late result for the old place does not apply. The health path is no route value, so
/// `route_generation` alone does not stop that result.
const RESET_PROBE_SQL: &str = "UPDATE agent_observation SET reachability = 'not_checked', reachability_reason = '', last_check_at = NULL, last_success_at = NULL, \
     health_due_at = now(), health_claim_expires_at = NULL, health_claim_seq = health_claim_seq + 1 WHERE org_id = $1 AND agent_id = $2";

/// A new URL, a new credential and a removed credential: the last call says nothing about them.
const RESET_CREDENTIAL_RESULT_SQL: &str = "UPDATE agent_observation SET credential_result = 'not_known', credential_checked_at = NULL WHERE org_id = $1 AND agent_id = $2";

/// A new URL can be a different service. The detection probe is due at once, and the step of the sequence
/// ends an open claim, as in [`RESET_PROBE_SQL`].
const RESET_DETECTION_SQL: &str = "UPDATE agent_observation SET detected_framework = NULL, detected_version = NULL, detected_confidence = NULL, detected_first_at = NULL, \
     detected_last_at = NULL, detected_evidence = '[]', detected_history = '[]', \
     detection_due_at = now(), detection_claim_expires_at = NULL, detection_claim_seq = detection_claim_seq + 1 WHERE org_id = $1 AND agent_id = $2";

/// `$3` = the value, or NULL to clear it.
const DECLARE_FRAMEWORK_SQL: &str = "UPDATE agent_external SET declared_framework = $3 WHERE org_id = $1 AND agent_id = $2";

/// An archived agent is never due.
const STOP_PROBES_SQL: &str = "UPDATE agent_observation SET health_due_at = 'infinity', health_claim_expires_at = NULL, \
     detection_due_at = 'infinity', detection_claim_expires_at = NULL WHERE org_id = $1 AND agent_id = $2";

/// `$1` = org, `$2` = agent.
pub const ARCHIVE_SQL: &str = "UPDATE agent SET archived_at = now() WHERE org_id = $1 AND id = $2 AND kind = 'external' AND archived_at IS NULL";

const INSERT_CHANGE_SQL: &str = "INSERT INTO agent_change (org_id, agent_id, action, caller_principal_id, credential_type, api_key_id, version, changed_fields, old_origin, old_url_sha256, new_origin, new_url_sha256) \
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)";

/// `$3` is the last row of the page before. It reads no `agent` row: `agent_change` refers to
/// `agent_external`, which permits external agents only, and the service checks the agent first.
const CHANGES_SQL: &str = "SELECT id, org_id, agent_id, (EXTRACT(EPOCH FROM created_at) * 1000000)::bigint AS created_us, action, caller_principal_id, api_key_id, version, changed_fields, \
     old_origin, old_url_sha256, new_origin, new_url_sha256 \
     FROM agent_change WHERE org_id = $1 AND agent_id = $2 \
     AND ($3::uuid IS NULL OR seq < (SELECT c.seq FROM agent_change c WHERE c.id = $3 AND c.org_id = $1 AND c.agent_id = $2)) ORDER BY seq DESC LIMIT $4";

/// `$1` = the version byte and the key id of the current public key, or NULL for each blob. `$2` = the
/// last agent of the page before. It covers all organizations, so it has no filter on the org, on
/// `enabled` or on `archived_at`. It reads no word, because a newer release can store one that this
/// binary does not know, and the blob of that row needs the reseal too.
const RESEAL_CANDIDATES_SQL: &str = "SELECT x.org_id, x.agent_id, x.url, x.credential_blob, x.credential_generation \
     FROM agent_external x JOIN agent a ON a.org_id = x.org_id AND a.id = x.agent_id \
     WHERE a.kind = 'external' AND x.credential_blob IS NOT NULL AND ($1::bytea IS NULL OR substring(x.credential_blob FROM 1 FOR 9) <> $1) \
     AND ($2::uuid IS NULL OR x.agent_id > $2) ORDER BY x.agent_id LIMIT $3";

/// `$1` = org, `$2` = agent. It reads no word, for the reason of [`RESEAL_CANDIDATES_SQL`].
pub const RESEAL_READ_SQL: &str = "SELECT a.version, x.credential_blob, x.credential_generation \
     FROM agent a JOIN agent_external x ON x.org_id = a.org_id AND x.agent_id = a.id WHERE a.org_id = $1 AND a.id = $2 AND a.kind = 'external'";

/// The three statements of a claim. Each probe kind has its own due time and its own claim in the same
/// row: `$kind` is the prefix of the columns.
macro_rules! claim_sql {
    ($kind:literal) => {
        ClaimSql {
            lock_due: concat!(
                "SELECT o.org_id, o.agent_id, EXTRACT(EPOCH FROM (now() - o.",
                $kind,
                "_due_at))::float8 AS due_age \
                 FROM agent_observation o JOIN agent a ON a.org_id = o.org_id AND a.id = o.agent_id \
                 WHERE a.kind = 'external' AND a.archived_at IS NULL AND o.",
                $kind,
                "_due_at <= now() AND (o.",
                $kind,
                "_claim_expires_at IS NULL OR o.",
                $kind,
                "_claim_expires_at <= now()) ORDER BY o.",
                $kind,
                "_due_at, o.agent_id LIMIT $1 FOR UPDATE OF o SKIP LOCKED"
            ),
            claim: concat!(
                "UPDATE agent_observation o SET ",
                $kind,
                "_claim_expires_at = clock_timestamp() + make_interval(secs => $3), ",
                $kind,
                "_claim_seq = o.",
                $kind,
                "_claim_seq + 1, ",
                $kind,
                "_due_at = now() + make_interval(secs => $4 * (0.9 + 0.2 * random())) \
                 FROM unnest($1::uuid[], $2::uuid[]) AS k(org_id, agent_id) WHERE o.org_id = k.org_id AND o.agent_id = k.agent_id"
            ),
            read_claimed: concat!(
                "SELECT a.org_id, a.id, o.",
                $kind,
                "_claim_seq AS claim_seq, x.url, x.health_path, x.protocol, x.protocol_version, x.route_generation \
                 FROM unnest($1::uuid[], $2::uuid[]) AS k(org_id, agent_id) \
                 JOIN agent_observation o ON o.org_id = k.org_id AND o.agent_id = k.agent_id \
                 JOIN agent_external x ON x.org_id = k.org_id AND x.agent_id = k.agent_id \
                 JOIN agent a ON a.org_id = k.org_id AND a.id = k.agent_id WHERE a.kind = 'external' AND a.archived_at IS NULL"
            ),
        }
    };
}

/// The statements of a claim of one probe kind.
pub struct ClaimSql {
    /// `$1` = limit. It locks only `agent_observation`, and it never waits. The filter on `archived_at`
    /// is for a row that an older replica archived: that replica does not stop the probes.
    pub lock_due: &'static str,
    /// `$1` = orgs, `$2` = agents, `$3` = claim in seconds, `$4` = period in seconds. `random()` runs
    /// for each row. The claim sets the next due time, so a slow probe does not make the period longer.
    claim: &'static str,
    /// `$1` = orgs, `$2` = agents. A new statement on purpose: it sees each admin write that committed
    /// before the lock. Of the later admin writes, only a change of the URL and an archive end each
    /// claim, and a change of the health path ends a claim of a health probe. After another change of
    /// the route, the generation refuses the report.
    pub read_claimed: &'static str,
}

/// The claim of a health probe.
pub const HEALTH_CLAIM: ClaimSql = claim_sql!("health");
/// The claim of a detection probe (SMA-1052).
pub const DETECTION_CLAIM: ClaimSql = claim_sql!("detection");

/// `$1` = org, `$2` = agent. The lock of a report. The checks are in the next statement, because a
/// statement that waits here reads the other tables as they were before the wait.
const LOCK_OBSERVATION_SQL: &str = "SELECT credential_result FROM agent_observation WHERE org_id = $1 AND agent_id = $2 FOR UPDATE";

/// The side tables of a report, for an external agent that is not archived.
macro_rules! of_active_external {
    () => {
        " FROM agent_external x JOIN agent a ON a.org_id = x.org_id AND a.id = x.agent_id \
         WHERE o.org_id = $1 AND o.agent_id = $2 AND x.org_id = o.org_id AND x.agent_id = o.agent_id AND a.kind = 'external' AND a.archived_at IS NULL "
    };
}

/// `$3` = generation, `$4` = claim, `$5` = reachability, `$6` = reason. The time is
/// `statement_timestamp()`, not `now()`: `now()` is the start of the transaction, which is before
/// the wait for the row lock. So the report that gets the lock later also stores the later time.
pub const APPLY_HEALTH_SQL: &str = concat!(
    "UPDATE agent_observation o SET reachability = $5::text, reachability_reason = $6, last_check_at = statement_timestamp(), \
     last_success_at = CASE WHEN $5::text = 'reachable' THEN statement_timestamp() ELSE o.last_success_at END, health_claim_expires_at = NULL",
    of_active_external!(),
    "AND x.route_generation = $3 AND o.health_claim_seq = $4"
);

/// `$3` = generation, `$4` = claim. The claim is right and the route changed: probe again at once.
pub const REQUEUE_SQL: &str = concat!(
    "UPDATE agent_observation o SET health_claim_expires_at = NULL, health_due_at = now()",
    of_active_external!(),
    "AND x.route_generation <> $3 AND o.health_claim_seq = $4"
);

/// `$3` = generation, `$4` = result. This report has no claim, so the generation is its only fence.
pub const APPLY_CREDENTIAL_SQL: &str = concat!(
    "UPDATE agent_observation o SET credential_result = $4, credential_checked_at = statement_timestamp()",
    of_active_external!(),
    "AND x.route_generation = $3"
);

/// `$1` = org, `$2` = agent, `$3` = generation, `$4` = claim, or NULL for a report with no claim. The state
/// before a framework report, and the time of the report. It is a new statement after the lock of the row. No row: the report is ignored.
pub const READ_DETECTION_SQL: &str = concat!(
    "SELECT (EXTRACT(EPOCH FROM statement_timestamp()) * 1000000)::bigint AS now_us, ",
    detection_columns!(),
    " FROM agent_observation o, agent_external x, agent a \
     WHERE o.org_id = $1 AND o.agent_id = $2 AND x.org_id = o.org_id AND x.agent_id = o.agent_id AND a.org_id = o.org_id AND a.id = o.agent_id \
     AND a.kind = 'external' AND a.archived_at IS NULL AND x.route_generation = $3 AND ($4::bigint IS NULL OR o.detection_claim_seq = $4)"
);

/// `$3` = generation, `$4` = claim. As [`REQUEUE_SQL`], for the detection probe.
pub const REQUEUE_DETECTION_SQL: &str = concat!(
    "UPDATE agent_observation o SET detection_claim_expires_at = NULL, detection_due_at = now()",
    of_active_external!(),
    "AND x.route_generation <> $3 AND o.detection_claim_seq = $4"
);

/// The end of a detection probe with a stored result. `$1` = org, `$2` = agent, `$3` = period in seconds.
/// The row is locked, and [`READ_DETECTION_SQL`] made the checks. The times are as in
/// [`APPLY_HEALTH_SQL`].
const FINISH_DETECTION_SQL: &str = "UPDATE agent_observation SET detection_claim_expires_at = NULL, \
     detection_due_at = statement_timestamp() + make_interval(secs => $3 * (0.9 + 0.2 * random())) WHERE org_id = $1 AND agent_id = $2";

/// `$1` = org, `$2` = agent. `$6` and `$7` are microseconds. The row is locked, and
/// [`READ_DETECTION_SQL`] made the checks.
const WRITE_DETECTION_SQL: &str = "UPDATE agent_observation SET detected_framework = $3, detected_version = $4, detected_confidence = $5, \
     detected_first_at = 'epoch'::timestamptz + $6::bigint * interval '1 microsecond', detected_last_at = 'epoch'::timestamptz + $7::bigint * interval '1 microsecond', \
     detected_evidence = $8::jsonb, detected_history = $9::jsonb WHERE org_id = $1 AND agent_id = $2";

/// One item of `detected_evidence`.
#[derive(Serialize, Deserialize)]
struct EvidenceJson {
    signal: String,
    rule: String,
    value: String,
}

/// One item of `detected_history`. The times are microseconds.
#[derive(Serialize, Deserialize)]
struct PastJson {
    framework: String,
    version: Option<String>,
    confidence: Option<String>,
    first_us: i64,
    last_us: i64,
}

/// The registry of external agents on a Postgres pool.
#[derive(Debug, Clone)]
pub struct PgExternalAgentRegistry {
    db: DatabaseConnection,
}

/// The words of a set of entry paths.
fn words(paths: &[EntryPath]) -> Vec<String> {
    paths.iter().map(|p| p.as_str().to_owned()).collect()
}

/// A stored counter.
fn counter(row: &QueryResult, column: &'static str) -> Result<u64, RegistryError> {
    let value: i64 = row.try_get("", column).map_err(store)?;
    u64::try_from(value).map_err(|_| RegistryError::Store(format!("{column} out of range: {value}")))
}

/// Why a row gives no record.
enum RowError {
    /// The row holds a word that this binary does not know. A newer release can store one.
    UnknownWord(String),
    Registry(RegistryError),
}

impl From<RegistryError> for RowError {
    fn from(e: RegistryError) -> Self {
        Self::Registry(e)
    }
}

/// An unknown word is a store error for each caller but `routes` and `claim_probes`.
impl From<RowError> for RegistryError {
    fn from(e: RowError) -> Self {
        match e {
            RowError::UnknownWord(what) => Self::Store(what),
            RowError::Registry(e) => e,
        }
    }
}

/// A stored word that the binary does not know is an error. It never reads as another value.
fn word<T>(row: &QueryResult, column: &'static str, parse: impl Fn(&str) -> Option<T>) -> Result<T, RowError> {
    let raw: String = row.try_get("", column).map_err(store)?;
    parse(&raw).ok_or_else(|| RowError::UnknownWord(format!("unknown {column}: {raw}")))
}

fn time(row: &QueryResult, column: &'static str) -> Result<Timestamp, RegistryError> {
    from_micros(row.try_get("", column).map_err(store)?).map_err(store)
}

/// A stored confidence. A word that this binary does not know reads as no confidence, and not as an
/// error: a value that is only for display must not stop a write of an admin.
fn confidence_of(word: Option<&str>) -> Option<FrameworkConfidence> {
    word.and_then(FrameworkConfidence::parse)
}

/// The detection of a row with the columns of `detection_columns!`.
fn row_to_detection(row: &QueryResult) -> Result<FrameworkDetection, RegistryError> {
    let text = |column: &'static str| row.try_get::<Option<String>>("", column).map_err(store);
    let first = opt_time(row.try_get("", "detected_first_us").map_err(store)?)?;
    let last = opt_time(row.try_get("", "detected_last_us").map_err(store)?)?;
    let current = match (text("detected_framework")?, first, last) {
        (Some(framework), Some(first_at), Some(last_at)) => Some(FrameworkPeriod {
            detected: DetectedFramework {
                framework,
                version: text("detected_version")?,
                confidence: confidence_of(text("detected_confidence")?.as_deref()),
            },
            first_at,
            last_at,
        }),
        _ => None,
    };
    let evidence: Vec<EvidenceJson> = serde_json::from_str(&row.try_get::<String>("", "detected_evidence").map_err(store)?).map_err(store)?;
    let history: Vec<PastJson> = serde_json::from_str(&row.try_get::<String>("", "detected_history").map_err(store)?).map_err(store)?;
    Ok(FrameworkDetection {
        current,
        // An item with a signal of a newer release is left out, for the reason of `confidence_of`.
        evidence: evidence
            .into_iter()
            .filter_map(|e| {
                Some(FrameworkEvidence {
                    signal: FrameworkSignal::parse(&e.signal)?,
                    rule_id: e.rule,
                    value: e.value,
                })
            })
            .collect(),
        history: history
            .into_iter()
            .map(|p| {
                Ok(FrameworkPeriod {
                    detected: DetectedFramework {
                        framework: p.framework,
                        version: p.version,
                        confidence: confidence_of(p.confidence.as_deref()),
                    },
                    first_at: from_micros(p.first_us).map_err(store)?,
                    last_at: from_micros(p.last_us).map_err(store)?,
                })
            })
            .collect::<Result<_, RegistryError>>()?,
    })
}

/// The values that an admin can change, of a row with the columns of `route_columns!`.
fn row_to_fields(row: &QueryResult) -> Result<ExternalAgentFields, RowError> {
    let paths: Vec<String> = row.try_get("", "entry_paths").map_err(store)?;
    Ok(ExternalAgentFields {
        description: row.try_get("", "description").map_err(store)?,
        url: row.try_get("", "url").map_err(store)?,
        protocol: word(row, "protocol", ExternalAgentProtocol::parse)?,
        protocol_version: row.try_get("", "protocol_version").map_err(store)?,
        enabled: row.try_get("", "enabled").map_err(store)?,
        entry_paths: paths
            .iter()
            .map(|p| EntryPath::parse(p).ok_or_else(|| RowError::UnknownWord(format!("unknown entry path: {p}"))))
            .collect::<Result<_, _>>()?,
        allow_system_messages: row.try_get("", "allow_system_messages").map_err(store)?,
        health_path: row.try_get("", "health_path").map_err(store)?,
    })
}

fn row_to_blob(row: &QueryResult) -> Result<Option<SealedBlob>, RegistryError> {
    Ok(row.try_get::<Option<Vec<u8>>>("", "credential_blob").map_err(store)?.map(SealedBlob::new))
}

fn row_to_id(row: &QueryResult) -> Result<AgentId, RegistryError> {
    Ok(AgentId::new(row.try_get("", "org_id").map_err(store)?, row.try_get("", "id").map_err(store)?))
}

fn row_to_route(row: &QueryResult) -> Result<RouteRecord, RowError> {
    Ok(RouteRecord {
        id: row_to_id(row)?,
        label: row.try_get("", "name").map_err(store)?,
        fields: row_to_fields(row)?,
        route_generation: counter(row, "route_generation")?,
        credential_blob: row_to_blob(row)?,
        credential_generation: row.try_get("", "credential_generation").map_err(store)?,
        credential_result: word(row, "credential_result", CredentialResult::parse)?,
    })
}

fn row_to_record(row: &QueryResult) -> Result<ExternalAgentRecord, RowError> {
    Ok(ExternalAgentRecord {
        id: row_to_id(row)?,
        label: row.try_get("", "name").map_err(store)?,
        fields: row_to_fields(row)?,
        version: counter(row, "version")?,
        route_generation: counter(row, "route_generation")?,
        credential_blob: row_to_blob(row)?,
        credential_generation: row.try_get("", "credential_generation").map_err(store)?,
        created_at: time(row, "created_us")?,
        updated_at: time(row, "updated_us")?,
        archived_at: opt_time(row.try_get("", "archived_us").map_err(store)?)?,
        declared_framework: row.try_get("", "declared_framework").map_err(store)?,
        observation: Observation {
            reachability: word(row, "reachability", Reachability::parse)?,
            reason: row.try_get("", "reachability_reason").map_err(store)?,
            last_check_at: opt_time(row.try_get("", "last_check_us").map_err(store)?)?,
            last_success_at: opt_time(row.try_get("", "last_success_us").map_err(store)?)?,
            credential_result: word(row, "credential_result", CredentialResult::parse)?,
            credential_checked_at: opt_time(row.try_get("", "credential_checked_us").map_err(store)?)?,
            framework: row_to_detection(row)?,
        },
    })
}

fn row_to_probe(row: &QueryResult, kind: ProbeKind) -> Result<ClaimedProbe, RowError> {
    Ok(ClaimedProbe {
        kind,
        agent: AgentId::new(row.try_get("", "org_id").map_err(store)?, row.try_get("", "id").map_err(store)?),
        url: row.try_get("", "url").map_err(store)?,
        health_path: row.try_get("", "health_path").map_err(store)?,
        protocol: word(row, "protocol", ExternalAgentProtocol::parse)?,
        protocol_version: row.try_get("", "protocol_version").map_err(store)?,
        route_generation: counter(row, "route_generation")?,
        claim_seq: row.try_get("", "claim_seq").map_err(store)?,
    })
}

/// The epoch and the number of the head row, from the first row of an answer.
fn head_of(rows: &[QueryResult]) -> Result<(Uuid, i64), RegistryError> {
    let row = rows.first().ok_or_else(no_head_row)?;
    Ok((row.try_get("", "head_epoch").map_err(store)?, row.try_get("", "head_seq").map_err(store)?))
}

fn no_head_row() -> RegistryError {
    RegistryError::Store("agent_route_head has no row".to_owned())
}

fn row_to_change(row: &QueryResult) -> Result<ChangeRecord, RegistryError> {
    let agent: Uuid = row.try_get("", "agent_id").map_err(store)?;
    let org: Uuid = row.try_get("", "org_id").map_err(store)?;
    let key_id: Option<String> = row.try_get("", "api_key_id").map_err(store)?;
    let mark = |origin: &'static str, digest: &'static str| -> Result<Option<UrlMark>, RegistryError> {
        let origin: Option<String> = row.try_get("", origin).map_err(store)?;
        let sha256: Option<String> = row.try_get("", digest).map_err(store)?;
        Ok(origin.zip(sha256).map(|(origin, sha256)| UrlMark { origin, sha256 }))
    };
    let old = mark("old_origin", "old_url_sha256")?;
    Ok(ChangeRecord {
        id: row.try_get("", "id").map_err(store)?,
        agent: AgentId::new(org, agent),
        at: time(row, "created_us")?,
        action: word(row, "action", ChangeAction::parse)?,
        author: ChangeAuthor {
            principal: PrincipalId::from_uuid(row.try_get("", "caller_principal_id").map_err(store)?),
            // The check `agent_change_key_id` holds that an API key, and only it, has an id.
            credential: key_id.map_or(ChangeCredential::Oidc, |key_id| ChangeCredential::ApiKey { key_id }),
        },
        version: counter(row, "version")?,
        changed_fields: row.try_get("", "changed_fields").map_err(store)?,
        url: mark("new_origin", "new_url_sha256")?.map(|new| UrlChange { old, new }),
    })
}

/// Read one agent. In a transaction that holds the row lock, the read sees every earlier write.
async fn read(db: &impl ConnectionTrait, id: Uuid) -> Result<Option<ExternalAgentRecord>, RegistryError> {
    let row = db.query_one_raw(stmt(GET_SQL, vec![id.into()])).await.map_err(store)?;
    Ok(row.as_ref().map(row_to_record).transpose()?)
}

/// Read an agent that the transaction wrote or locked.
async fn read_locked(tx: &DatabaseTransaction, id: &AgentId) -> Result<ExternalAgentRecord, RegistryError> {
    read(tx, id.uuid())
        .await?
        .ok_or_else(|| RegistryError::Store("a locked external agent has no row in a side table".to_owned()))
}

/// Lock the row of an external agent. It is `false` when there is no such agent.
async fn lock_row(tx: &DatabaseTransaction, id: &AgentId) -> Result<bool, RegistryError> {
    let locked = tx.query_one_raw(stmt(LOCK_SQL, vec![id.org().into(), id.uuid().into()])).await.map_err(store)?;
    Ok(locked.is_some())
}

/// Lock the row of an external agent and read it.
async fn lock(tx: &DatabaseTransaction, id: &AgentId) -> Result<ExternalAgentRecord, RegistryError> {
    if !lock_row(tx, id).await? {
        return Err(RegistryError::NotFound);
    }
    read_locked(tx, id).await
}

/// Lock an agent for a write. The order of the checks is a rule of spec 5.3: archived, then version.
/// `version` is `None` for no version check.
async fn lock_active(tx: &DatabaseTransaction, id: &AgentId, version: Option<u64>) -> Result<ExternalAgentRecord, RegistryError> {
    let current = lock(tx, id).await?;
    if current.archived_at.is_some() {
        return Err(RegistryError::Archived);
    }
    if version.is_some_and(|v| v != current.version) {
        return Err(RegistryError::VersionMismatch { current: current.version });
    }
    Ok(current)
}

/// The new credential must have the seal of the next generation.
fn check_generation(current: &ExternalAgentRecord, new: &NewCredential) -> Result<(), RegistryError> {
    if new.expected_generation != current.credential_generation {
        return Err(RegistryError::AgentCredentialChanged);
    }
    Ok(())
}

/// If a write of the credential also counts the route generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteStep {
    Count,
    /// The caller counts it, or the write does not change the route.
    Keep,
}

/// Write the credential of a stored agent. A blob gets the next generation. A removal (`None`) keeps
/// the generation, so no later blob gets a used number (spec 5.1).
async fn write_credential(tx: &DatabaseTransaction, id: &AgentId, blob: Option<&SealedBlob>, route: RouteStep) -> Result<(), RegistryError> {
    let values = vec![
        id.org().into(),
        id.uuid().into(),
        blob.map(|b| b.as_bytes().to_vec()).into(),
        i64::from(blob.is_some()).into(),
        i64::from(route == RouteStep::Count).into(),
    ];
    tx.execute_raw(stmt(WRITE_CREDENTIAL_SQL, values)).await.map_err(store)?;
    Ok(())
}

/// Set or clear the credential of a locked agent: the numbers, the columns and the change row.
async fn change_credential(tx: &DatabaseTransaction, id: &AgentId, blob: Option<&SealedBlob>, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
    tx.execute_raw(stmt(BUMP_VERSION_SQL, vec![id.org().into(), id.uuid().into()])).await.map_err(store)?;
    write_credential(tx, id, blob, RouteStep::Count).await?;
    tx.execute_raw(stmt(RESET_CREDENTIAL_RESULT_SQL, vec![id.org().into(), id.uuid().into()])).await.map_err(store)?;
    let record = read_locked(tx, id).await?;
    let action = if blob.is_some() { ChangeAction::SetCredential } else { ChangeAction::ClearCredential };
    let stamp = Some(record_change(tx, id, record.version, action, &[], None, author).await?);
    Ok(WrittenAgent { record, stamp })
}

/// Add one row to the change record, in the transaction of the change, and take the next change
/// number. `version` is the version of the agent after the change. The commit must follow at once,
/// because the transaction now holds the lock that each writer of each org needs.
async fn record_change(
    tx: &DatabaseTransaction,
    id: &AgentId,
    version: u64,
    action: ChangeAction,
    changed: &[&'static str],
    url: Option<UrlChange>,
    author: &ChangeAuthor,
) -> Result<RouteStamp, RegistryError> {
    insert_change(tx, id, version, action, changed, url, author).await?;
    bump_route_numbers(tx, id, action != ChangeAction::ResealCredential).await
}

/// Add one row to the change record, and take no change number. Only [`record_change`] and the write of
/// a declared framework call it.
async fn insert_change(
    tx: &DatabaseTransaction,
    id: &AgentId,
    version: u64,
    action: ChangeAction,
    changed: &[&'static str],
    url: Option<UrlChange>,
    author: &ChangeAuthor,
) -> Result<(), RegistryError> {
    let (credential_type, key_id) = match &author.credential {
        ChangeCredential::ApiKey { key_id } => ("api_key", Some(key_id.clone())),
        ChangeCredential::Oidc => ("oidc", None),
    };
    let (old, new) = url.map_or((None, None), |url| (url.old, Some(url.new)));
    let (old_origin, old_sha256) = old.map(|m| (m.origin, m.sha256)).unzip();
    let (new_origin, new_sha256) = new.map(|m| (m.origin, m.sha256)).unzip();
    let values = vec![
        id.org().into(),
        id.uuid().into(),
        action.as_str().into(),
        author.principal.uuid().into(),
        credential_type.into(),
        key_id.into(),
        i64::try_from(version).map_err(store)?.into(),
        changed.iter().map(|f| (*f).to_owned()).collect::<Vec<_>>().into(),
        old_origin.into(),
        old_sha256.into(),
        new_origin.into(),
        new_sha256.into(),
    ];
    tx.execute_raw(stmt(INSERT_CHANGE_SQL, values)).await.map_err(store)?;
    Ok(())
}

/// Take the next change number for the org of an agent. With `for_streams` false, the change is nothing
/// that an open stream must see, so `route_seq` stays: a reseal, and a new credential result. The commit
/// must follow at once, because the transaction now holds the lock that each writer of each org needs.
async fn bump_route_numbers(tx: &DatabaseTransaction, id: &AgentId, for_streams: bool) -> Result<RouteStamp, RegistryError> {
    tx.execute_unprepared(LOCK_TIMEOUT_SQL).await.map_err(store)?;
    let head = tx.query_one_raw(stmt(BUMP_HEAD_SQL, Vec::new())).await.map_err(store)?.ok_or_else(no_head_row)?;
    let seq: i64 = head.try_get("", "seq").map_err(store)?;
    let values = vec![id.org().into(), seq.into(), for_streams.into()];
    let row = tx
        .query_one_raw(stmt(BUMP_ORG_SQL, values))
        .await
        .map_err(store)?
        .ok_or_else(|| RegistryError::Store("the write of agent_route_org gave no row".to_owned()))?;
    Ok(RouteStamp {
        org: id.org(),
        epoch: head.try_get("", "epoch").map_err(store)?,
        seq,
        route_seq: row.try_get("", "route_seq").map_err(store)?,
    })
}

impl PgExternalAgentRegistry {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }
}

#[async_trait]
impl ExternalAgentRegistry for PgExternalAgentRegistry {
    async fn register(&self, id: &AgentId, label: &str, fields: &ExternalAgentFields, credential: Option<&SealedBlob>, max_active: u32, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
        let (org, agent) = (id.org(), id.uuid());
        let tx = self.db.begin().await.map_err(store)?;
        tx.query_one_raw(stmt(REGISTER_LOCK_SQL, vec![REGISTER_LOCK_CLASS.into(), org.into()])).await.map_err(store)?;
        let active: i64 = tx
            .query_one_raw(stmt(COUNT_ACTIVE_SQL, vec![org.into()]))
            .await
            .map_err(store)?
            .ok_or_else(|| RegistryError::Store("the count of the external agents gave no row".to_owned()))?
            .try_get("", "n")
            .map_err(store)?;
        if active >= i64::from(max_active) {
            return Err(RegistryError::ExternalAgentLimit(max_active));
        }
        match tx.execute_raw(stmt(INSERT_AGENT_SQL, vec![agent.into(), org.into(), label.into()])).await {
            Ok(_) => {}
            Err(e) if is_unique_violation(&e, NAME_INDEX) || is_unique_violation(&e, LABEL_INDEX) => return Err(RegistryError::NameTaken),
            Err(e) => return Err(store(e)),
        }
        let values = vec![
            org.into(),
            agent.into(),
            fields.description.clone().into(),
            fields.url.clone().into(),
            fields.protocol.as_str().into(),
            fields.protocol_version.clone().into(),
            fields.enabled.into(),
            words(&fields.entry_paths).into(),
            fields.allow_system_messages.into(),
            fields.health_path.clone().into(),
            credential.map(|b| b.as_bytes().to_vec()).into(),
            i64::from(credential.is_some()).into(),
        ];
        tx.execute_raw(stmt(INSERT_EXTERNAL_SQL, values)).await.map_err(store)?;
        tx.execute_raw(stmt(INSERT_OBSERVATION_SQL, vec![org.into(), agent.into()])).await.map_err(store)?;
        let record = read_locked(&tx, id).await?;
        let url = UrlChange {
            old: None,
            new: url_mark(&fields.url),
        };
        let changed: &[_] = if credential.is_some() { &["credential"] } else { &[] };
        let stamp = Some(record_change(&tx, id, record.version, ChangeAction::Register, changed, Some(url), author).await?);
        tx.commit().await.map_err(store)?;
        Ok(WrittenAgent { record, stamp })
    }

    async fn get(&self, id: Uuid) -> Result<Option<ExternalAgentRecord>, RegistryError> {
        read(&self.db, id).await
    }

    async fn list(&self, org: Uuid, include_archived: bool, page: PageRequest) -> Result<Page<ExternalAgentRecord>, RegistryError> {
        let (size, limit) = page_limit(page);
        let values = vec![org.into(), include_archived.into(), page.after.into(), limit.into()];
        let rows = self.db.query_all_raw(stmt(LIST_SQL, values)).await.map_err(store)?;
        let items = rows.iter().map(row_to_record).collect::<Result<Vec<_>, _>>()?;
        Ok(finish_page(items, size, |a| a.id.uuid()))
    }

    async fn update(&self, id: &AgentId, version: Option<u64>, patch: &ExternalAgentPatch, credential: &CredentialChange, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
        let tx = self.db.begin().await.map_err(store)?;
        let current = lock_active(&tx, id, version).await?;
        let new = patch.clone().apply_to(&current.fields);
        let url_changes = new.url != current.fields.url;
        let had = current.credential_blob.is_some();
        // `Some` when the write changes the credential, with the blob to store.
        let new_blob = match credential {
            // The old credential belongs to the old URL. An admin must decide (spec 5.3).
            CredentialChange::Keep if had && url_changes => return Err(RegistryError::AgentCredentialDecisionRequired),
            CredentialChange::Keep => None,
            CredentialChange::Set(credential) => {
                check_generation(&current, credential)?;
                Some(Some(&credential.blob))
            }
            CredentialChange::Remove => had.then_some(None),
        };
        let diff = current.fields.diff(&new);
        let mut changed = diff.changed;
        if new_blob.is_some() {
            changed.push("credential");
            changed.sort_unstable();
        }
        if changed.is_empty() {
            return Ok(WrittenAgent { record: current, stamp: None });
        }
        let key = || vec![id.org().into(), id.uuid().into()];
        tx.execute_raw(stmt(BUMP_VERSION_SQL, key())).await.map_err(store)?;
        let mut values = key();
        values.extend([
            new.description.clone().into(),
            new.url.clone().into(),
            new.protocol.as_str().into(),
            new.protocol_version.clone().into(),
            new.enabled.into(),
            words(&new.entry_paths).into(),
            new.allow_system_messages.into(),
            new.health_path.clone().into(),
            // One step for the whole write, also when a route field and the credential change.
            i64::from(diff.route || new_blob.is_some()).into(),
        ]);
        tx.execute_raw(stmt(UPDATE_EXTERNAL_SQL, values)).await.map_err(store)?;
        if let Some(blob) = new_blob {
            write_credential(&tx, id, blob, RouteStep::Keep).await?;
        }
        let url = url_changes.then(|| UrlChange {
            old: Some(url_mark(&current.fields.url)),
            new: url_mark(&new.url),
        });
        if url_changes || new.health_path != current.fields.health_path {
            tx.execute_raw(stmt(RESET_PROBE_SQL, key())).await.map_err(store)?;
        }
        if url_changes {
            tx.execute_raw(stmt(RESET_DETECTION_SQL, key())).await.map_err(store)?;
        }
        if url_changes || new_blob.is_some() {
            tx.execute_raw(stmt(RESET_CREDENTIAL_RESULT_SQL, key())).await.map_err(store)?;
        }
        let record = read_locked(&tx, id).await?;
        let action = match (changed.as_slice(), new.enabled) {
            (["enabled"], true) => ChangeAction::Enable,
            (["enabled"], false) => ChangeAction::Disable,
            _ => ChangeAction::Update,
        };
        let stamp = Some(record_change(&tx, id, record.version, action, &changed, url, author).await?);
        tx.commit().await.map_err(store)?;
        Ok(WrittenAgent { record, stamp })
    }

    async fn set_credential(&self, id: &AgentId, version: u64, credential: &NewCredential, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
        let tx = self.db.begin().await.map_err(store)?;
        let current = lock_active(&tx, id, Some(version)).await?;
        check_generation(&current, credential)?;
        let written = change_credential(&tx, id, Some(&credential.blob), author).await?;
        tx.commit().await.map_err(store)?;
        Ok(written)
    }

    async fn clear_credential(&self, id: &AgentId, version: u64, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
        let tx = self.db.begin().await.map_err(store)?;
        let current = lock_active(&tx, id, Some(version)).await?;
        if current.credential_blob.is_none() {
            return Ok(WrittenAgent { record: current, stamp: None });
        }
        let written = change_credential(&tx, id, None, author).await?;
        tx.commit().await.map_err(store)?;
        Ok(written)
    }

    async fn set_declared_framework(&self, id: &AgentId, version: u64, framework: Option<&str>, author: &ChangeAuthor) -> Result<ExternalAgentRecord, RegistryError> {
        let tx = self.db.begin().await.map_err(store)?;
        let current = lock_active(&tx, id, Some(version)).await?;
        if current.declared_framework.as_deref() == framework {
            return Ok(current);
        }
        let key = || vec![id.org().into(), id.uuid().into()];
        tx.execute_raw(stmt(BUMP_VERSION_SQL, key())).await.map_err(store)?;
        let mut values = key();
        values.push(framework.map(str::to_owned).into());
        tx.execute_raw(stmt(DECLARE_FRAMEWORK_SQL, values)).await.map_err(store)?;
        let record = read_locked(&tx, id).await?;
        let action = if framework.is_some() {
            ChangeAction::SetDeclaredFramework
        } else {
            ChangeAction::ClearDeclaredFramework
        };
        insert_change(&tx, id, record.version, action, &["declared_framework"], None, author).await?;
        tx.commit().await.map_err(store)?;
        Ok(record)
    }

    async fn archive(&self, id: &AgentId, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
        let tx = self.db.begin().await.map_err(store)?;
        let current = lock(&tx, id).await?;
        if current.archived_at.is_some() {
            return Ok(WrittenAgent { record: current, stamp: None });
        }
        tx.execute_raw(stmt(ARCHIVE_SQL, vec![id.org().into(), id.uuid().into()])).await.map_err(store)?;
        write_credential(&tx, id, None, RouteStep::Keep).await?;
        tx.execute_raw(stmt(STOP_PROBES_SQL, vec![id.org().into(), id.uuid().into()])).await.map_err(store)?;
        let record = read_locked(&tx, id).await?;
        let stamp = Some(record_change(&tx, id, record.version, ChangeAction::Archive, &[], None, author).await?);
        tx.commit().await.map_err(store)?;
        Ok(WrittenAgent { record, stamp })
    }

    async fn changes(&self, id: &AgentId, page: PageRequest) -> Result<Page<ChangeRecord>, RegistryError> {
        let (size, limit) = page_limit(page);
        let values = vec![id.org().into(), id.uuid().into(), page.after.into(), limit.into()];
        let rows = self.db.query_all_raw(stmt(CHANGES_SQL, values)).await.map_err(store)?;
        let items = rows.iter().map(row_to_change).collect::<Result<Vec<_>, _>>()?;
        Ok(finish_page(items, size, |c| c.id))
    }

    async fn routes(&self, org: Uuid) -> Result<RouteSnapshot, RegistryError> {
        let rows = self.db.query_all_raw(stmt(ROUTES_SQL, vec![org.into()])).await.map_err(store)?;
        let (epoch, as_of_seq) = head_of(&rows)?;
        let mut routes = Vec::with_capacity(rows.len());
        for row in &rows {
            if row.try_get::<Option<Uuid>>("", "id").map_err(store)?.is_none() {
                continue;
            }
            match row_to_route(row) {
                Ok(route) => routes.push(route),
                // One such row must not stop the routes of the whole org.
                Err(RowError::UnknownWord(what)) => {
                    let agent: Uuid = row.try_get("", "id").map_err(store)?;
                    tracing::warn!(%org, %agent, what, "the routes leave out an external agent, because this binary does not know a stored word");
                    metrics::counter!(paigasus_observability::names::AGENT_HOST_AGENT_ROUTES_SKIPPED_TOTAL).increment(1);
                }
                Err(RowError::Registry(e)) => return Err(e),
            }
        }
        Ok(RouteSnapshot { routes, epoch, as_of_seq })
    }

    async fn route_changes(&self, cursor: Option<RouteCursor>, limit: u32) -> Result<RouteChanges, RegistryError> {
        // A page of 0 rows cannot move the cursor, so the caller would call for ever.
        let limit = limit.max(1);
        // One row more than the page shows if more changes follow.
        let values = vec![cursor.map(|c| c.epoch).into(), cursor.map(|c| c.after_seq).into(), (i64::from(limit) + 1).into()];
        let rows = self.db.query_all_raw(stmt(ROUTE_CHANGES_SQL, values)).await.map_err(store)?;
        let (epoch, head) = head_of(&rows)?;
        let Some(cursor) = cursor.filter(|c| c.epoch == epoch && c.after_seq <= head) else {
            return Ok(RouteChanges {
                epoch,
                next_seq: head,
                changes: Vec::new(),
                complete: true,
                reset: true,
            });
        };
        let mut changes = Vec::with_capacity(rows.len());
        for row in &rows {
            if let Some(org) = row.try_get::<Option<Uuid>>("", "org_id").map_err(store)? {
                changes.push(OrgRouteChange {
                    org,
                    seq: row.try_get("", "seq").map_err(store)?,
                    route_seq: row.try_get("", "route_seq").map_err(store)?,
                });
            }
        }
        let complete = changes.len() <= limit as usize;
        changes.truncate(limit as usize);
        let next_seq = if complete { head } else { changes.last().map_or(cursor.after_seq, |c| c.seq) };
        Ok(RouteChanges {
            epoch,
            next_seq,
            changes,
            complete,
            reset: false,
        })
    }

    async fn reseal_candidates(&self, header: Option<[u8; 9]>, after: Option<Uuid>, limit: u32) -> Result<Vec<ResealCandidate>, RegistryError> {
        let values = vec![header.map(|h| h.to_vec()).into(), after.into(), i64::from(limit).into()];
        let rows = self.db.query_all_raw(stmt(RESEAL_CANDIDATES_SQL, values)).await.map_err(store)?;
        // One row that cannot be read stops the page. A row must never be left out.
        rows.iter()
            .map(|row| {
                Ok(ResealCandidate {
                    agent: AgentId::new(row.try_get("", "org_id").map_err(store)?, row.try_get("", "agent_id").map_err(store)?),
                    url: row.try_get("", "url").map_err(store)?,
                    blob: SealedBlob::new(row.try_get("", "credential_blob").map_err(store)?),
                    generation: row.try_get("", "credential_generation").map_err(store)?,
                })
            })
            .collect()
    }

    async fn reseal_credential(&self, write: &ResealWrite, author: &ChangeAuthor) -> Result<(i64, RouteStamp), RegistryError> {
        let id = &write.agent;
        let tx = self.db.begin().await.map_err(store)?;
        // The lock first. The comparison must see each earlier write of an admin.
        if !lock_row(&tx, id).await? {
            return Err(RegistryError::AgentCredentialChanged);
        }
        let row = tx
            .query_one_raw(stmt(RESEAL_READ_SQL, vec![id.org().into(), id.uuid().into()]))
            .await
            .map_err(store)?
            .ok_or_else(|| RegistryError::Store("a locked external agent has no row in a side table".to_owned()))?;
        let stored: Option<Vec<u8>> = row.try_get("", "credential_blob").map_err(store)?;
        let generation: i64 = row.try_get("", "credential_generation").map_err(store)?;
        let key_id = stored.as_deref().and_then(blob_key_id);
        if generation != write.expected_generation || key_id != Some(KeyId::from_bytes(write.expected_key_id)) {
            return Err(RegistryError::AgentCredentialChanged);
        }
        write_credential(&tx, id, Some(&write.blob), RouteStep::Keep).await?;
        let stamp = record_change(&tx, id, counter(&row, "version")?, ChangeAction::ResealCredential, &[], None, author).await?;
        tx.commit().await.map_err(store)?;
        Ok((generation + 1, stamp))
    }

    async fn claim_probes(&self, kind: ProbeKind, max: u32, timing: ProbeTiming) -> Result<ProbeClaim, RegistryError> {
        let sql = match kind {
            ProbeKind::Health => HEALTH_CLAIM,
            ProbeKind::Detection => DETECTION_CLAIM,
        };
        let tx = self.db.begin().await.map_err(store)?;
        let due = tx.query_all_raw(stmt(sql.lock_due, vec![i64::from(max).into()])).await.map_err(store)?;
        // The rows are in order of the due time, so the first one is the oldest.
        let Some(oldest) = due.first() else {
            return Ok(ProbeClaim {
                probes: Vec::new(),
                oldest_due_age: None,
            });
        };
        let oldest_due_age = Duration::try_from_secs_f64(oldest.try_get("", "due_age").map_err(store)?).map_err(store)?;
        let column = |name: &'static str| due.iter().map(|row| row.try_get("", name)).collect::<Result<Vec<Uuid>, _>>().map_err(store);
        let (orgs, agents) = (column("org_id")?, column("agent_id")?);
        let values = vec![orgs.clone().into(), agents.clone().into(), timing.claim.as_secs_f64().into(), timing.period.as_secs_f64().into()];
        tx.execute_raw(stmt(sql.claim, values)).await.map_err(store)?;
        let rows = tx.query_all_raw(stmt(sql.read_claimed, vec![orgs.into(), agents.into()])).await.map_err(store)?;
        let mut probes = Vec::with_capacity(rows.len());
        for row in &rows {
            match row_to_probe(row, kind) {
                Ok(probe) => probes.push(probe),
                // One such row must not stop the probes of the other agents.
                Err(RowError::UnknownWord(what)) => {
                    let agent: Uuid = row.try_get("", "id").map_err(store)?;
                    tracing::warn!(%agent, what, "the claim of probes leaves out an external agent, because this binary does not know a stored word");
                }
                Err(RowError::Registry(e)) => return Err(e),
            }
        }
        tx.commit().await.map_err(store)?;
        Ok(ProbeClaim {
            probes,
            oldest_due_age: Some(oldest_due_age),
        })
    }

    async fn report_health(&self, report: &HealthReport) -> Result<bool, RegistryError> {
        let key = || vec![report.agent.org().into(), report.agent.uuid().into()];
        let fence = || [key(), vec![report.route_generation.into(), report.claim_seq.into()]].concat();
        let (reachability, reason) = match report.result {
            HealthResult::Reachable => (Reachability::Reachable, String::new()),
            HealthResult::NotReachable(failure) => (Reachability::NotReachable, failure.code()),
        };
        let tx = self.db.begin().await.map_err(store)?;
        if tx.query_one_raw(stmt(LOCK_OBSERVATION_SQL, key())).await.map_err(store)?.is_none() {
            return Ok(false);
        }
        let mut values = fence();
        values.extend([reachability.as_str().into(), reason.into()]);
        let applied = tx.execute_raw(stmt(APPLY_HEALTH_SQL, values)).await.map_err(store)?.rows_affected() > 0;
        if !applied {
            tx.execute_raw(stmt(REQUEUE_SQL, fence())).await.map_err(store)?;
        }
        tx.commit().await.map_err(store)?;
        Ok(applied)
    }

    async fn report_credential(&self, report: &CredentialReport) -> Result<StoredCredentialReport, RegistryError> {
        let key = || vec![report.agent.org().into(), report.agent.uuid().into()];
        let result = if report.accepted { CredentialResult::Accepted } else { CredentialResult::Refused };
        let tx = self.db.begin().await.map_err(store)?;
        let Some(locked) = tx.query_one_raw(stmt(LOCK_OBSERVATION_SQL, key())).await.map_err(store)? else {
            return Ok(StoredCredentialReport { applied: false, stamp: None });
        };
        let before: String = locked.try_get("", "credential_result").map_err(store)?;
        let mut values = key();
        values.extend([report.route_generation.into(), result.as_str().into()]);
        let applied = tx.execute_raw(stmt(APPLY_CREDENTIAL_SQL, values)).await.map_err(store)?.rows_affected() > 0;
        // SMA-1175: the gateways read the result with the routes, so a new result needs a change number. It
        // is no change for an open stream. The head row is the last lock, as in each write of an admin.
        let stamp = if applied && before != result.as_str() {
            Some(bump_route_numbers(&tx, &report.agent, false).await?)
        } else {
            None
        };
        tx.commit().await.map_err(store)?;
        Ok(StoredCredentialReport { applied, stamp })
    }

    async fn report_framework(&self, report: &FrameworkReport, period: Duration) -> Result<bool, RegistryError> {
        let key = || vec![report.agent.org().into(), report.agent.uuid().into()];
        let tx = self.db.begin().await.map_err(store)?;
        if tx.query_one_raw(stmt(LOCK_OBSERVATION_SQL, key())).await.map_err(store)?.is_none() {
            return Ok(false);
        }
        let fence = || [key(), vec![report.route_generation.into(), report.claim_seq.into()]].concat();
        let Some(row) = tx.query_one_raw(stmt(READ_DETECTION_SQL, fence())).await.map_err(store)? else {
            // With no claim, the NULL of the fence matches no row.
            tx.execute_raw(stmt(REQUEUE_DETECTION_SQL, fence())).await.map_err(store)?;
            tx.commit().await.map_err(store)?;
            return Ok(false);
        };
        let now = time(&row, "now_us")?;
        let after = row_to_detection(&row)?.after(report.detected.clone(), report.evidence.clone(), now);
        let evidence: Vec<_> = after
            .evidence
            .into_iter()
            .map(|e| EvidenceJson {
                signal: e.signal.as_str().to_owned(),
                rule: e.rule_id,
                value: e.value,
            })
            .collect();
        let history: Vec<_> = after
            .history
            .into_iter()
            .map(|p| PastJson {
                framework: p.detected.framework,
                version: p.detected.version,
                confidence: p.detected.confidence.map(|c| c.as_str().to_owned()),
                first_us: to_micros(p.first_at),
                last_us: to_micros(p.last_at),
            })
            .collect();
        let mut values = key();
        values.extend([
            report.detected.framework.clone().into(),
            report.detected.version.clone().into(),
            report.detected.confidence.map(FrameworkConfidence::as_str).into(),
            to_micros(after.current.map_or(now, |c| c.first_at)).into(),
            to_micros(now).into(),
            serde_json::to_string(&evidence).map_err(store)?.into(),
            serde_json::to_string(&history).map_err(store)?.into(),
        ]);
        tx.execute_raw(stmt(WRITE_DETECTION_SQL, values)).await.map_err(store)?;
        if report.claim_seq.is_some() {
            let finish = [key(), vec![period.as_secs_f64().into()]].concat();
            tx.execute_raw(stmt(FINISH_DETECTION_SQL, finish)).await.map_err(store)?;
        }
        tx.commit().await.map_err(store)?;
        Ok(true)
    }
}
