// SPDX-License-Identifier: Apache-2.0

//! The metrics and the log lines of deferred tool call approvals against a real Postgres
//! (spec 6.15): the request counter, the resolution counter after each commit that resolves a
//! row, the reply counter and the wait histogram of the reply endpoint, the two gauges of the open
//! rows, and the rule that no log line holds a token, the prompt or the display copy.
//!
//! Each test makes a deferred thread with a real defer commit: two calls, two open rows. A test
//! reads the counters from a local recorder. The tests run on the current-thread runtime, so
//! the recorder of the test sees every call that the commit and the desk make.

mod support;

use std::sync::Arc;
use std::time::Duration;

use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_agent_host::adapters::approvals::metrics::{OUTCOMES, ReplyResult};
use paigasus_agent_host::adapters::approvals::token::TokenKeys;
use paigasus_agent_host::adapters::persistence::agent_registry::PgAgentRegistry;
use paigasus_agent_host::adapters::persistence::approval_store::PgApprovalStore;
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host::adapters::persistence::pending_calls::open_stats;
use paigasus_agent_host::application::approvals::{ApprovalDesk, ReplyError};
use paigasus_agent_host_core::claim::{Claim, ClaimConfig};
use paigasus_agent_host_core::deferral::{Decision, PendingToolCallState, ResolutionOutcome};
use paigasus_agent_host_core::fault::{FaultPoint, FaultStage};
use paigasus_agent_host_core::ids::{AgentId, DeferralId, InboxId, PendingCallId};
use paigasus_agent_host_core::lease::LeaseHandle;
use paigasus_agent_host_core::ports::{AgentRegistry, LeaseRepository};
use paigasus_agent_host_core::run::{CommitError, EventDelay, ResolvedCall, RunClass, RunRecord, RunUsage};
use paigasus_observability::names;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::json;
use support::approvals::{APPROVAL_TTL_SECS, KEY, ORG, OTHER_USER_TOKEN, OWNER_TOKEN, approvals_committer, deferred_call, fake_iam};
use support::commit::{committer_with_faults, completed_record, inbox_scope};
use support::inbox::{insert_inbox, migrated_postgres};
use support::lease::{insert_event_on_thread, insert_pending_event};
use support::outbox::insert_channel;
use support::scalar_i64;
use uuid::Uuid;

const INBOX: Uuid = Uuid::from_u128(0x2001);
const AGENT: Uuid = Uuid::from_u128(0xc1);
const OWNER: Uuid = support::approvals::OWNER;
const FIRST_EVENT: Uuid = Uuid::from_u128(0x10);
const RESUME_EVENT: Uuid = Uuid::from_u128(0x11);
const TTL: Duration = Duration::from_secs(30);
const HB_TIMEOUT: Duration = Duration::from_secs(5);
/// A text in the display copy. No log line may hold it.
const DISPLAY_MARKER: &str = "DISPLAY-MARKER-9";

fn claim_config() -> ClaimConfig {
    ClaimConfig {
        batch_limit: 20,
        max_attempts: 5,
        thread_ttl: Duration::from_secs(86400),
    }
}

/// One test: a migrated database, one inbox of `OWNER` with a channel, and a claimed event. The
/// defer commit has not run yet.
struct Setup {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    db: DatabaseConnection,
    store: PgLeaseStore,
    handle: LeaseHandle,
    claim: Claim,
    thread: Uuid,
}

async fn claimed() -> Option<Setup> {
    let (node, _url, db) = migrated_postgres().await?;
    insert_inbox(&db, ORG, INBOX, AGENT, OWNER).await;
    insert_channel(&db, ORG, OWNER, "webhook", true).await;
    insert_pending_event(&db, INBOX, FIRST_EVENT, 20).await;
    let store = PgLeaseStore::new(db.clone(), HB_TIMEOUT);
    let mut handle = store.acquire(&InboxId::new(ORG, INBOX), "w1", TTL).await.expect("acquire").expect("some");
    let claim = store.claim_events(&mut handle, &claim_config()).await.expect("claim").expect("some");
    let thread = scalar_uuid(&db, &format!("SELECT thread_id AS v FROM run WHERE id = '{}'", claim.run.uuid())).await;
    Some(Setup {
        _node: node,
        db,
        store,
        handle,
        claim,
        thread,
    })
}

async fn scalar_uuid(db: &DatabaseConnection, sql: &str) -> Uuid {
    db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql.to_owned()))
        .await
        .expect("query")
        .expect("row")
        .try_get::<Uuid>("", "v")
        .expect("uuid column named v")
}

/// The deferred record of `claim` with the two calls `d1` and `d2`.
async fn deferred_record(db: &DatabaseConnection, claim: &Claim) -> RunRecord {
    let mut record = completed_record(claim, inbox_scope(db, &InboxId::new(ORG, INBOX)).await);
    let (rows, calls): (Vec<_>, Vec<_>) = [
        deferred_call("d1", json!({"to": DISPLAY_MARKER}), json!({"to": DISPLAY_MARKER})),
        deferred_call("d2", json!({"to": "b@example.test"}), json!({"to": "b@example.test"})),
    ]
    .into_iter()
    .unzip();
    record.session = rows;
    record.class = RunClass::Deferred {
        output: Some("waiting".to_owned()),
        usage: RunUsage::default(),
        calls,
    };
    record
}

impl Setup {
    async fn n(&self, sql: &str) -> i64 {
        scalar_i64(&self.db, sql).await
    }

    /// The defer commit: two open rows.
    async fn defer(&mut self) {
        let record = deferred_record(&self.db, &self.claim).await;
        approvals_committer(&self.db, Some(APPROVAL_TTL_SECS))
            .commit_record(&mut self.handle, record)
            .await
            .expect("defer commit");
    }

    async fn row_id(&self, deferral: &str) -> PendingCallId {
        PendingCallId::from_uuid(scalar_uuid(&self.db, &format!("SELECT id AS v FROM pending_tool_call WHERE deferral_id = '{deferral}'")).await)
    }

    async fn token(&self, deferral: &str) -> String {
        self.db
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                format!("SELECT payload->>'token' AS t FROM outbox_message WHERE payload->>'deferral_id' = '{deferral}'"),
            ))
            .await
            .expect("query")
            .expect("row")
            .try_get("", "t")
            .expect("token")
    }

    /// Claim a second event on the deferred thread: the run that resumes it.
    async fn resume_claim(&mut self) -> Claim {
        self.handle.record_complete();
        insert_event_on_thread(&self.db, INBOX, RESUME_EVENT, 0, self.thread).await;
        self.store.claim_events(&mut self.handle, &claim_config()).await.expect("claim").expect("some")
    }

    /// The resuming record of `claim`: row `d1` resolves `executed`, row `d2` resolves `denied`.
    /// `expected` and `expected_d2` are the states that the guarded updates check.
    async fn resume_record(&self, claim: &Claim, expected: PendingToolCallState, expected_d2: PendingToolCallState) -> RunRecord {
        let mut record = completed_record(claim, inbox_scope(&self.db, &InboxId::new(ORG, INBOX)).await);
        record.resolved = vec![
            ResolvedCall {
                id: self.row_id("d1").await,
                deferral_id: DeferralId::parse("d1").unwrap(),
                expected,
                outcome: ResolutionOutcome::Executed,
            },
            ResolvedCall {
                id: self.row_id("d2").await,
                deferral_id: DeferralId::parse("d2").unwrap(),
                expected: expected_d2,
                outcome: ResolutionOutcome::Denied,
            },
        ];
        record
    }
}

/// One sample of a recorder: the name, the labels as `key=value` text and the value.
type Sample = (String, Vec<(String, String)>, DebugValue);

fn snapshot(recorder: &DebuggingRecorder) -> Vec<Sample> {
    recorder
        .snapshotter()
        .snapshot()
        .into_vec()
        .into_iter()
        .map(|(key, _, _, v)| (key.key().name().to_owned(), key.key().labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect(), v))
        .collect()
}

/// The value of the counter `name` with exactly the labels `labels`. A series that was never
/// written is 0, the same as a series that was primed.
fn counter(samples: &[Sample], name: &str, labels: &[(&str, &str)]) -> u64 {
    samples
        .iter()
        .find_map(|(n, l, v)| {
            let same = n == name && l.len() == labels.len() && labels.iter().all(|(k, want)| l.iter().any(|(lk, lv)| lk == k && lv == want));
            match (same, v) {
                (true, DebugValue::Counter(c)) => Some(*c),
                _ => None,
            }
        })
        .unwrap_or(0)
}

/// The sum of every `outcome` series of the resolutions counter.
fn resolutions(samples: &[Sample]) -> u64 {
    OUTCOMES
        .iter()
        .map(|o| counter(samples, names::AGENT_HOST_APPROVAL_RESOLUTIONS_TOTAL, &[("outcome", o.as_str())]))
        .sum()
}

fn outcome(samples: &[Sample], o: ResolutionOutcome) -> u64 {
    counter(samples, names::AGENT_HOST_APPROVAL_RESOLUTIONS_TOTAL, &[("outcome", o.as_str())])
}

#[tokio::test]
async fn a_defer_commit_counts_its_requests() {
    let Some(mut s) = claimed().await else { return };
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    s.defer().await;
    let samples = snapshot(&recorder);
    assert_eq!(counter(&samples, names::AGENT_HOST_APPROVAL_REQUESTS_TOTAL, &[]), 2);
    assert_eq!(counter(&samples, names::AGENT_HOST_OUTBOX_MESSAGES_TOTAL, &[("kind", "approval_request")]), 2);
    assert_eq!(resolutions(&samples), 0, "a defer commit resolves nothing");
}

#[tokio::test]
async fn a_resolution_counts_its_outcome() {
    let Some(mut s) = claimed().await else { return };
    s.defer().await;
    let claim = s.resume_claim().await;
    let record = s.resume_record(&claim, PendingToolCallState::Open, PendingToolCallState::Open).await;
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    approvals_committer(&s.db, Some(APPROVAL_TTL_SECS))
        .commit_record(&mut s.handle, record)
        .await
        .expect("resolving commit");
    let samples = snapshot(&recorder);
    assert_eq!(outcome(&samples, ResolutionOutcome::Executed), 1);
    assert_eq!(outcome(&samples, ResolutionOutcome::Denied), 1);
    assert_eq!(resolutions(&samples), 2, "no other outcome counts");
    assert_eq!(
        counter(&samples, names::AGENT_HOST_APPROVAL_REQUESTS_TOTAL, &[]),
        0,
        "a resuming commit that does not defer again writes no request"
    );
}

#[tokio::test]
async fn a_commit_that_rolls_back_counts_nothing() {
    let Some(mut s) = claimed().await else { return };
    s.defer().await;
    let claim = s.resume_claim().await;
    // The rows are `open`. A guarded update that expects `decided` changes no row.
    let record = s.resume_record(&claim, PendingToolCallState::Decided, PendingToolCallState::Decided).await;
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let result = approvals_committer(&s.db, Some(APPROVAL_TTL_SECS)).commit_record(&mut s.handle, record).await;
    assert!(matches!(result, Err(CommitError::Refused(_))), "{result:?}");
    assert_eq!(s.n("SELECT count(*) AS n FROM pending_tool_call WHERE state = 'open'").await, 2, "the rows did not change");
    assert_eq!(resolutions(&snapshot(&recorder)), 0, "a rolled-back commit counts nothing");
}

/// A fault point that never returns at `BeforeCommit`: the commit future never reaches COMMIT.
/// It signals `reached` when the commit gets there, after the statements of the transaction.
struct HangBeforeCommit {
    reached: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl FaultPoint for HangBeforeCommit {
    async fn reach(&self, stage: FaultStage) {
        if stage == FaultStage::BeforeCommit {
            self.reached.notify_one();
            std::future::pending::<()>().await;
        }
    }
}

/// The statements ran and the rows changed inside the transaction, but COMMIT never ran. The
/// future is dropped, so the transaction rolls back. No counter may move.
#[tokio::test]
async fn a_commit_that_never_reaches_commit_counts_nothing() {
    let Some(mut s) = claimed().await else { return };
    s.defer().await;
    let claim = s.resume_claim().await;
    let record = s.resume_record(&claim, PendingToolCallState::Open, PendingToolCallState::Open).await;
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let reached = Arc::new(tokio::sync::Notify::new());
    let committer = committer_with_faults(&s.db, Arc::new(HangBeforeCommit { reached: Arc::clone(&reached) }));
    let mut commit = Box::pin(committer.commit_record(&mut s.handle, record));
    // The commit must reach `BeforeCommit`: a stall before the writes would not test the drop.
    let at_fault = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::select! {
            result = &mut commit => panic!("the commit ended before the fault point: {result:?}"),
            () = reached.notified() => {}
        }
    })
    .await;
    assert!(at_fault.is_ok(), "the commit reaches the fault point before the deadline");
    drop(commit);
    assert_eq!(s.n("SELECT count(*) AS n FROM pending_tool_call WHERE state = 'open'").await, 2, "the rows did not change");
    assert_eq!(resolutions(&snapshot(&recorder)), 0, "a commit that did not commit counts nothing");
}

#[tokio::test]
async fn the_archive_counts_abandoned_after_its_commit() {
    let Some(mut s) = claimed().await else { return };
    s.defer().await;
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    PgAgentRegistry::new(s.db.clone()).archive(&AgentId::new(ORG, AGENT)).await.expect("archive");
    let samples = snapshot(&recorder);
    assert_eq!(outcome(&samples, ResolutionOutcome::Abandoned), 2);
    assert_eq!(resolutions(&samples), 2);
}

#[tokio::test]
async fn a_deterministic_close_counts_abandoned() {
    let Some(mut s) = claimed().await else { return };
    s.defer().await;
    let claim = s.resume_claim().await;
    let mut record = completed_record(&claim, inbox_scope(&s.db, &InboxId::new(ORG, INBOX)).await);
    record.class = RunClass::Deterministic {
        error: "the model refused the request: the context window is full".to_owned(),
        retry: claim
            .events
            .iter()
            .map(|e| EventDelay {
                event: e.id,
                delay: Duration::from_secs(60),
            })
            .collect(),
        usage: None,
    };
    record.close_thread = true;
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    approvals_committer(&s.db, Some(APPROVAL_TTL_SECS)).commit_record(&mut s.handle, record).await.expect("failure commit");
    assert_eq!(outcome(&snapshot(&recorder), ResolutionOutcome::Abandoned), 2);
}

#[tokio::test]
async fn the_gauges_follow_the_open_rows() {
    let Some(mut s) = claimed().await else { return };
    assert_eq!(open_stats(&s.db).await.expect("stats"), (0, 0.0), "no row is open");
    s.defer().await;
    // The oldest row is 90 s old by the database clock.
    s.db.execute_unprepared("UPDATE pending_tool_call SET created_at = now() - interval '90 seconds' WHERE deferral_id = 'd1'")
        .await
        .expect("age the row");
    let (open, oldest) = open_stats(&s.db).await.expect("stats");
    assert_eq!(open, 2);
    assert!((90.0..100.0).contains(&oldest), "the oldest open row is about 90 s old: {oldest}");
    // An expired row is not open any more.
    s.db.execute_unprepared("UPDATE pending_tool_call SET state = 'expired' WHERE deferral_id = 'd1'")
        .await
        .expect("expire");
    let (open, oldest) = open_stats(&s.db).await.expect("stats");
    assert_eq!(open, 1);
    assert!(oldest < 90.0, "the oldest open row is now the younger one: {oldest}");
    s.db.execute_unprepared("UPDATE pending_tool_call SET state = 'expired' WHERE deferral_id = 'd2'")
        .await
        .expect("expire");
    assert_eq!(open_stats(&s.db).await.expect("stats"), (0, 0.0), "none open: 0 and 0");
}

fn desk(db: &DatabaseConnection, iam: Arc<dyn paigasus_agent_host::adapters::iam::Iam>) -> ApprovalDesk {
    ApprovalDesk::new(
        Arc::new(PgApprovalStore::new(db.clone())),
        Arc::new(TokenKeys::from_bytes(KEY, None)),
        iam,
        support::approvals::approver_clients(),
    )
}

fn replies(samples: &[Sample], result: ReplyResult) -> u64 {
    counter(samples, names::AGENT_HOST_APPROVAL_REPLIES_TOTAL, &[("result", result.as_str())])
}

#[tokio::test]
async fn the_replies_are_counted_by_result_and_the_wait_is_recorded() {
    let Some(mut s) = claimed().await else { return };
    s.defer().await;
    let (_fake, iam, _task) = fake_iam().await;
    let desk = desk(&s.db, iam);
    let (t1, t2) = (s.token("d1").await, s.token("d2").await);
    s.db.execute_unprepared("UPDATE pending_tool_call SET created_at = now() - interval '30 seconds' WHERE deferral_id = 'd1'")
        .await
        .expect("age the row");
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);

    // not_found: a token that names no row. forbidden: another user.
    assert_eq!(desk.decide(Some(OWNER_TOKEN), "v1.garbage", Some(Decision::Approve), false).await.unwrap_err(), ReplyError::NotFound);
    assert_eq!(desk.decide(Some(OTHER_USER_TOKEN), &t1, Some(Decision::Approve), false).await.unwrap_err(), ReplyError::Forbidden);
    // recorded, then repeated (the same decision), then closed (another decision).
    desk.decide(Some(OWNER_TOKEN), &t1, Some(Decision::Approve), false).await.expect("recorded");
    desk.decide(Some(OWNER_TOKEN), &t1, Some(Decision::Approve), false).await.expect("repeated");
    assert_eq!(desk.decide(Some(OWNER_TOKEN), &t1, Some(Decision::Deny), false).await.unwrap_err(), ReplyError::Closed);
    // expired: the row is in the state `expired`.
    s.db.execute_unprepared("UPDATE pending_tool_call SET state = 'expired' WHERE deferral_id = 'd2'")
        .await
        .expect("expire");
    assert_eq!(desk.decide(Some(OWNER_TOKEN), &t2, Some(Decision::Approve), false).await.unwrap_err(), ReplyError::Expired);
    // A refusal that no result names is not counted: no credential.
    assert_eq!(desk.decide(None, &t2, Some(Decision::Approve), false).await.unwrap_err(), ReplyError::Unauthenticated);

    let samples = snapshot(&recorder);
    for result in ReplyResult::ALL {
        assert_eq!(replies(&samples, result), 1, "{}", result.as_str());
    }
    let waits: Vec<f64> = samples
        .iter()
        .filter(|(n, _, _)| n == names::AGENT_HOST_APPROVAL_WAIT_SECONDS)
        .flat_map(|(_, _, v)| match v {
            DebugValue::Histogram(h) => h.iter().map(|x| x.into_inner()).collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(waits.len(), 1, "one decision by a person: {waits:?}");
    assert!((30.0..40.0).contains(&waits[0]), "the wait is about 30 s: {waits:?}");
}

#[tokio::test]
async fn no_log_line_holds_the_prompt_or_display_args() {
    let Some(mut s) = claimed().await else { return };
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    // A defer, a reply, a resume that defers again, and an archive that abandons the live row.
    s.defer().await;
    let token = s.token("d1").await;
    let prompt: String =
        s.db.query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT prompt AS p FROM pending_tool_call WHERE deferral_id = 'd1'".to_owned(),
        ))
        .await
        .expect("query")
        .expect("row")
        .try_get("", "p")
        .expect("prompt");
    let (_fake, iam, _task) = fake_iam().await;
    let desk = desk(&s.db, iam);
    desk.decide(Some(OWNER_TOKEN), &token, Some(Decision::Approve), false).await.expect("recorded");
    let claim = s.resume_claim().await;
    let mut record = s.resume_record(&claim, PendingToolCallState::Decided, PendingToolCallState::Open).await;
    // The resume defers a new call `d3`, so the archive below has a live row to abandon.
    let (row, call) = deferred_call("d3", json!({"to": DISPLAY_MARKER}), json!({"to": DISPLAY_MARKER}));
    record.session = vec![row];
    record.class = RunClass::Deferred {
        output: Some("waiting again".to_owned()),
        usage: RunUsage::default(),
        calls: vec![call],
    };
    approvals_committer(&s.db, Some(APPROVAL_TTL_SECS))
        .commit_record(&mut s.handle, record)
        .await
        .expect("resolving commit");
    assert_eq!(s.n("SELECT count(*) AS n FROM pending_tool_call WHERE deferral_id = 'd3' AND state = 'open'").await, 1, "a live row");
    PgAgentRegistry::new(s.db.clone()).archive(&AgentId::new(ORG, AGENT)).await.expect("archive");
    assert_eq!(s.n("SELECT count(*) AS n FROM pending_tool_call WHERE deferral_id = 'd3' AND outcome = 'abandoned'").await, 1);

    let text = logs.text();
    assert!(text.contains("a deferred tool call is abandoned because its thread closed"), "the abandonment line: {text}");
    assert!(text.contains("a deferred tool call waits for an approval"), "the defer line: {text}");
    assert!(text.contains("an approver recorded a decision"), "the reply line: {text}");
    assert!(text.contains("a deferred tool call is resolved"), "the resolve line: {text}");
    assert!(text.contains("send_mail"), "the tool name is in the lines");
    assert!(!text.contains(&token), "no log line holds the token");
    assert!(!text.contains(DISPLAY_MARKER), "no log line holds the display copy");
    assert!(!text.contains(&prompt), "no log line holds the prompt");
    assert!(!text.contains("/v1/approvals"), "no log line holds the approval path");
}

/// The `error` line of an abandoned row is written after the commit. A cleanup that rolls back
/// writes none. A commit that has a run names the run.
#[tokio::test]
async fn the_abandoned_error_line_follows_the_commit_and_names_the_run() {
    use sea_orm::TransactionTrait;
    let Some(mut s) = claimed().await else { return };
    s.defer().await;
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let txn = s.db.begin().await.expect("begin");
    let counts = paigasus_agent_host::adapters::persistence::pending_calls::close_thread_with_cleanup(&txn, INBOX, s.thread, &[])
        .await
        .expect("cleanup");
    assert_eq!(counts.abandoned, 2);
    txn.rollback().await.expect("rollback");
    assert!(!logs.text().contains("is abandoned"), "a rolled-back cleanup logs no error line: {}", logs.text());

    let claim = s.resume_claim().await;
    let mut record = completed_record(&claim, inbox_scope(&s.db, &InboxId::new(ORG, INBOX)).await);
    record.class = RunClass::Deterministic {
        error: "the model refused the request: the context window is full".to_owned(),
        retry: Vec::new(),
        usage: None,
    };
    record.close_thread = true;
    approvals_committer(&s.db, Some(APPROVAL_TTL_SECS)).commit_record(&mut s.handle, record).await.expect("failure commit");
    let text = logs.text();
    assert_eq!(text.matches("is abandoned").count(), 2, "{text}");
    assert!(text.contains(&format!("run={}", claim.run.uuid())), "the line names the run: {text}");
}
