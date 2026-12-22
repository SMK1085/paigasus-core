// SPDX-License-Identifier: Apache-2.0

//! The backend done-when test of the agent timers issue (spec §1 and §8.1), end to end on a real
//! Postgres.
//!
//! An agent makes a schedule in a run of the real worker. The run commit writes the timer in step
//! 5c. The inbox owner lists the timer through the real gRPC `OperatorService` and pauses it. A
//! scheduler pass with the row due does not fire it. The owner resumes it, and the resume sets the
//! next slot after the database time. The test cannot move the database clock, so it moves the row
//! back one day. A scheduler pass then fires the slot one day before the resumed slot, once, and the
//! timer moves to the resumed slot.
#![cfg(feature = "test-model")]

mod support;

use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use paigasus_agent_host::adapters::agents::PgAgentResolver;
use paigasus_agent_host::adapters::grpc::OperatorGrpcSlot;
use paigasus_agent_host::adapters::grpc::operator_service::mount_operator_service;
use paigasus_agent_host::adapters::helikon::capabilities::HelikonCapabilities;
use paigasus_agent_host::adapters::helikon::memory_tool::run_nonce;
use paigasus_agent_host::adapters::helikon::model_registry::{ModelRegistry, SharedModel};
use paigasus_agent_host::adapters::helikon::runner::HelikonAgentRunner;
use paigasus_agent_host::adapters::helikon::scripted::ScriptedModel;
use paigasus_agent_host::adapters::helikon::session::compacted_row;
use paigasus_agent_host::adapters::helikon::summarizer::HelikonSummarizer;
use paigasus_agent_host::adapters::http::service_info::Served;
use paigasus_agent_host::adapters::id::MintIds;
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::operator_store::PgOperatorStore;
use paigasus_agent_host::adapters::persistence::operator_timer_store::PgOperatorTimerStore;
use paigasus_agent_host::adapters::persistence::scheduler::{PgScheduler, SchedulerSettings};
use paigasus_agent_host::adapters::persistence::session_reader::PgSessionReader;
use paigasus_agent_host::adapters::persistence::timer_store::PgTimerStore;
use paigasus_agent_host::application::lease_keeper::KeeperTiming;
use paigasus_agent_host::application::operator::{AccessRule, OperatorAdmin};
use paigasus_agent_host::application::worker::breaker::HostFaultSettings;
use paigasus_agent_host::application::worker::ports::{RunLimits, TimerPorts};
use paigasus_agent_host::application::worker::run::{LeaseEnd, RunWorker, WorkerPorts, WorkerSettings};
use paigasus_agent_host_core::claim::ClaimConfig;
use paigasus_agent_host_core::fault::NoFaults;
use paigasus_agent_host_core::ids::InboxId;
use paigasus_agent_host_core::memory::MemoryCaps;
use paigasus_agent_host_core::ports::{LeaseRepository, Scheduler};
use paigasus_agent_host_core::retry::RetryPolicy;
use paigasus_agent_host_core::screen::AllowAll;
use paigasus_agent_host_core::timer::{BundledTzResolver, TimerCaps, WALK_BOUND, format_fire_at};
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::operator_service_client::OperatorServiceClient;
use sea_orm::{ConnectionTrait, DatabaseConnection};
use serde_json::json;
use support::approvals::{ORG, OWNER, OWNER_TOKEN, fake_iam};
use support::commit::committer_with_timers;
use support::inbox::{insert_agent, insert_inbox, migrated_postgres};
use support::lease::insert_pending_event;
use tokio_util::sync::CancellationToken;
use tonic::Request;
use tonic::metadata::MetadataValue;
use tonic::transport::Channel;
use uuid::Uuid;

/// The model name of the agent.
const MODEL: &str = "scripted";

/// The four timer tools. A definition lists them as one set.
const TIMER_TOOLS: [&str; 4] = ["schedule_follow_up", "create_schedule", "list_timers", "cancel_timer"];

/// The zone and the note of the schedule that the agent makes. The cron is one fixed hour each
/// day; [`far_hour`] picks the hour at the start of the test.
const ZONE: &str = "UTC";
const NOTE: &str = "send the daily report";

/// The seconds of one hour and of one day.
const HOUR_SECS: i64 = 3600;
const DAY_SECS: i64 = 86_400;

/// The UTC hour that is 12 hours after the hour of `now_secs`. The next slot of a daily schedule
/// at this hour is then between 11 and 12 hours after `now_secs`. Thus the slot of the resume
/// cannot pass while the test runs, and the fire at step 5 cannot walk to the next day.
fn far_hour(now_secs: i64) -> i64 {
    (now_secs.rem_euclid(DAY_SECS) / HOUR_SECS + 12) % 24
}

/// The longest wait for one serve of the worker.
const STEP_TIMEOUT: Duration = Duration::from_secs(30);

struct Rig {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    _iam: tokio::task::JoinHandle<()>,
    db: DatabaseConnection,
    inbox: Uuid,
    op: OperatorServiceClient<Channel>,
}

/// A migrated Postgres, an agent with the four timer tools, an inbox of `OWNER` with one pending
/// event, and the real gRPC `OperatorService` with the operator timer store.
async fn rig() -> Option<Rig> {
    let (node, _url, db) = migrated_postgres().await?;
    let (inbox, agent) = (Uuid::new_v4(), Uuid::new_v4());
    insert_agent(&db, ORG, agent, MODEL, "Make the daily schedule.", &TIMER_TOOLS).await;
    insert_inbox(&db, ORG, inbox, agent, OWNER).await;
    insert_pending_event(&db, inbox, Uuid::new_v4(), 5).await;

    let (_fake, iam, iam_task) = fake_iam().await;
    let operator_slot = OperatorGrpcSlot::default();
    operator_slot
        .install(Arc::new(
            OperatorAdmin::new(
                Arc::new(PgOperatorStore::new(db.clone())),
                AccessRule::new(Arc::clone(&iam), Some(support::permissions::active_principals())),
                support::operator_memory::operator_memory(),
            )
            .with_timers(Arc::new(PgOperatorTimerStore::new(db.clone(), Arc::new(BundledTzResolver::new()), WALK_BOUND))),
        ))
        .expect("install the operator service");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("address");
    let operator = mount_operator_service(
        Served {
            grpc: true,
            approvals: false,
            memory: true,
        },
        &operator_slot,
    )
    .expect("mounted");
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_service(operator)
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await
            .expect("serve gRPC");
    });
    Some(Rig {
        _node: node,
        _iam: iam_task,
        db,
        inbox,
        op: OperatorServiceClient::connect(format!("http://{addr}")).await.expect("operator client"),
    })
}

/// A request with the bearer token of a caller.
fn as_user<T>(message: T, token: &str) -> Request<T> {
    let mut request = Request::new(message);
    request.metadata_mut().insert("authorization", MetadataValue::try_from(format!("Bearer {token}")).expect("header"));
    request
}

/// A worker on the real adapters. The run gets a timer workspace through `timers`, and the run
/// commit writes the timer changes in step 5c.
fn worker(db: &DatabaseConnection, store: Arc<PgLeaseStore>, model: ScriptedModel) -> RunWorker {
    let committer = committer_with_timers(db, TimerCaps::default());
    let mut models = ModelRegistry::default();
    models.register(MODEL, SharedModel::new(model));
    let models = Arc::new(models);
    let timer_store = || PgTimerStore::new(db.clone(), Arc::new(BundledTzResolver::new()));
    let ports = WorkerPorts {
        timers: Some(TimerPorts {
            store: Arc::new(timer_store()),
            tz: Arc::new(BundledTzResolver::new()),
            clocks: Arc::new(timer_store()),
        }),
        approvals: None,
        ids: Arc::new(MintIds),
        leases: store.clone(),
        claims: store,
        committer: committer.clone(),
        resolutions: committer,
        sandbox: None,
        resolver: Arc::new(PgAgentResolver::new(db.clone())),
        screen: Arc::new(AllowAll),
        runner: Arc::new(HelikonAgentRunner::new(db.clone(), Arc::clone(&models), support::permissions::test_policy())),
        memory: Arc::new(PgMemoryStore::new(db.clone())),
        faults: Arc::new(NoFaults),
        nonce: run_nonce,
        sessions: Arc::new(PgSessionReader { db: db.clone() }),
        summarizer: Arc::new(HelikonSummarizer::new(db.clone(), Arc::clone(&models))),
        capabilities: Arc::new(HelikonCapabilities::new(Arc::clone(&models))),
        compacted_row,
        principals: support::permissions::active_principals(),
    };
    let settings = WorkerSettings {
        timer_caps: TimerCaps::default(),
        outbox_max_messages_per_run: 5,
        claim: ClaimConfig {
            batch_limit: 20,
            max_attempts: 5,
            thread_ttl: Duration::from_secs(86_400),
        },
        timing: KeeperTiming::new(Duration::from_secs(30), Duration::from_secs(10)).expect("timing"),
        limits: RunLimits {
            max_turns: 8,
            timeout: Duration::from_secs(60),
        },
        retry: RetryPolicy {
            base: Duration::from_secs(30),
            max: Duration::from_secs(1800),
        },
        max_runs_per_lease: 1,
        caps: MemoryCaps::default(),
        host_fault: HostFaultSettings {
            pause_after: 3,
            pause: Duration::from_secs(30),
        },
    };
    RunWorker::new(ports, settings)
}

/// The scheduler that `main` builds, on the database of the test.
fn scheduler(db: &DatabaseConnection) -> PgScheduler {
    PgScheduler::new(
        db.clone(),
        Arc::new(BundledTzResolver::new()),
        SchedulerSettings {
            statement_timeout: Duration::from_secs(5),
            max_fire_attempts: 3,
            backoff_base: Duration::from_secs(60),
            walk_bound: WALK_BOUND,
        },
    )
}

impl Rig {
    /// Take the lease of the inbox and serve it once.
    async fn serve(&self, model: ScriptedModel) -> LeaseEnd {
        let store = Arc::new(PgLeaseStore::new(self.db.clone(), Duration::from_millis(500)));
        let handle = store
            .acquire(&InboxId::new(ORG, self.inbox), "worker", Duration::from_secs(30))
            .await
            .expect("acquire")
            .expect("the lease is free");
        tokio::time::timeout(STEP_TIMEOUT, worker(&self.db, store, model).serve(handle, &CancellationToken::new()))
            .await
            .expect("the worker ends")
    }

    fn inbox_prn(&self) -> String {
        InboxId::new(ORG, self.inbox).as_prn().canonical()
    }

    async fn n(&self, sql: &str) -> i64 {
        support::scalar_i64(&self.db, &sql.replace("$INBOX", &self.inbox.to_string())).await
    }

    /// The database time, in whole seconds rounded down.
    async fn db_now_secs(&self) -> i64 {
        self.n("SELECT floor(EXTRACT(EPOCH FROM now()))::bigint AS n").await
    }

    /// Move the timer due: its slot, `scheduled_at` and `next_fire_at` go back one day. The
    /// stored slot is the next 09:00 after the database time, so the slot one day before is a real
    /// 09:00 slot before the database time. The CHECK `next_fire_at >= scheduled_at` does not let
    /// a test move `next_fire_at` alone.
    async fn make_due(&self, timer: &str) {
        self.db
            .execute_unprepared(&format!(
                "UPDATE timer SET next_slot = next_slot - interval '1 day', scheduled_at = scheduled_at - interval '1 day', \
                 next_fire_at = next_fire_at - interval '1 day' WHERE id = '{timer}'"
            ))
            .await
            .expect("move the timer due");
        assert_eq!(
            self.n(&format!("SELECT count(*) AS n FROM timer WHERE id = '{timer}' AND next_fire_at <= now()")).await,
            1,
            "the timer is due by the database clock"
        );
    }

    /// The count of the events in the inbox that a fire of `timer` wrote.
    async fn timer_events(&self, timer: &str) -> i64 {
        self.n(&format!("SELECT count(*) AS n FROM inbox_event WHERE inbox_id = '$INBOX' AND ce_id LIKE 'timer:{timer}:%'"))
            .await
    }
}

fn secs(t: Option<&prost_types::Timestamp>, what: &str) -> i64 {
    t.unwrap_or_else(|| panic!("the timer has no {what}")).seconds
}

/// The done-when test of the agent timers issue: an agent makes a schedule in a run, the owner
/// pauses it and it does not fire, the owner resumes it and it fires at the next slot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_schedule_is_paused_and_resumed_by_the_owner() {
    let Some(mut r) = rig().await else {
        eprintln!("skipping timers_done_when_pg: Docker unavailable");
        return;
    };
    let inbox_prn = r.inbox_prn();
    let sched = scheduler(&r.db);
    let hour = far_hour(r.db_now_secs().await);
    let cron = format!("0 {hour} * * *");

    // Step 1: the scripted model calls `create_schedule`. The run completes and commits the timer.
    let model = ScriptedModel::new(vec![vec![("s1".into(), "create_schedule".into(), json!({"cron": cron, "tz": ZONE, "note": NOTE}))]]);
    assert_eq!(r.serve(model).await, LeaseEnd::Released);
    assert_eq!(r.n("SELECT count(*) AS n FROM run WHERE inbox_id = '$INBOX' AND status = 'completed'").await, 1, "the run is completed");

    // Step 2: the owner lists the live timers. There is one active schedule with its note.
    let listed =
        r.op.list_timers(as_user(
            pb::ListTimersRequest {
                inbox_prn: inbox_prn.clone(),
                ..Default::default()
            },
            OWNER_TOKEN,
        ))
        .await
        .expect("the owner lists the timers")
        .into_inner();
    assert_eq!(listed.access(), pb::InboxAccess::Owner);
    assert_eq!(listed.timers.len(), 1, "one timer: {listed:?}");
    let timer = &listed.timers[0];
    assert_eq!((timer.kind(), timer.status()), (pb::TimerKind::Schedule, pb::TimerStatus::Active));
    assert_eq!((timer.cron.as_deref(), timer.tz.as_deref(), timer.note.as_deref()), (Some(cron.as_str()), Some(ZONE), Some(NOTE)));
    let timer_id = timer.timer_id.clone();
    assert_eq!(r.n(&format!("SELECT count(*) AS n FROM timer WHERE id = '{timer_id}' AND origin = 'agent'")).await, 1);

    // Step 3: the owner pauses the timer. With the row due, a scheduler pass does not fire it.
    // The row also gets two fire attempts, so that step 4 proves that the resume sets them to 0.
    let paused =
        r.op.pause_timer(as_user(
            pb::PauseTimerRequest {
                inbox_prn: inbox_prn.clone(),
                timer_id: timer_id.clone(),
            },
            OWNER_TOKEN,
        ))
        .await
        .expect("the owner pauses the timer")
        .into_inner();
    assert_eq!(paused.timer.as_ref().expect("the paused timer").status(), pb::TimerStatus::Paused);
    r.make_due(&timer_id).await;
    r.db.execute_unprepared(&format!("UPDATE timer SET fire_attempts = 2 WHERE id = '{timer_id}'"))
        .await
        .expect("give the paused timer two fire attempts");
    assert_eq!(
        r.n(&format!("SELECT count(*) AS n FROM timer WHERE id = '{timer_id}' AND status = 'paused' AND fire_attempts = 2"))
            .await,
        1,
        "the row is paused"
    );
    assert_eq!(sched.fire_due(10).await.expect("the pass"), 0, "a paused timer does not fire");
    assert_eq!(r.timer_events(&timer_id).await, 0, "no timer event");

    // Step 4: the owner resumes the timer. The fire attempts go back to 0 (spec §5.3). The next
    // fire is the next slot of the schedule after the database time, 11 to 12 hours later.
    let resumed =
        r.op.resume_timer(as_user(
            pb::ResumeTimerRequest {
                inbox_prn: inbox_prn.clone(),
                timer_id: timer_id.clone(),
            },
            OWNER_TOKEN,
        ))
        .await
        .expect("the owner resumes the timer")
        .into_inner();
    let now = r.db_now_secs().await;
    let resumed = resumed.timer.expect("the resumed timer");
    assert_eq!((resumed.status(), resumed.fire_attempts), (pb::TimerStatus::Active, 0));
    let slot = secs(resumed.next_fire_at.as_ref(), "next fire");
    assert!(slot > now, "the next fire {slot} is after the database time {now}");
    assert!(slot - now <= 12 * HOUR_SECS, "the next fire {slot} is the next slot after {now}");
    assert!(slot - now > 10 * HOUR_SECS, "the next fire {slot} is far from {now}");
    assert_eq!(slot.rem_euclid(DAY_SECS), hour * HOUR_SECS, "the next fire is at the hour of the cron");
    assert_eq!(secs(resumed.scheduled_at.as_ref(), "scheduled time"), slot, "the timer is scheduled at the slot");

    // Step 5: the test cannot move the database clock, so the row goes back one day. Its slot is
    // then the slot one day before the resumed slot, and the database clock is past it. A scheduler
    // pass fires that slot once, and the timer moves to the next slot, the one that the resume set.
    r.make_due(&timer_id).await;
    let due_slot = slot - DAY_SECS;
    assert_eq!(sched.fire_due(10).await.expect("the pass"), 1, "the resumed timer fires");
    let due_at = Timestamp::from_second(due_slot).expect("the due slot");
    assert_eq!(
        r.n(&format!(
            "SELECT count(*) AS n FROM inbox_event WHERE inbox_id = '$INBOX' AND ce_id = 'timer:{timer_id}:{}'",
            format_fire_at(due_at)
        ))
        .await,
        1,
        "one timer event for the due slot"
    );
    assert_eq!(r.timer_events(&timer_id).await, 1, "only one timer event");
    let state = support::timer::timer_state(&r.db, timer_id.parse().expect("the timer id")).await;
    assert_eq!((state.status.as_str(), state.fire_count, state.fire_attempts), ("active", 1, 0));
    assert_eq!(state.next_fire_at_us, slot * 1_000_000, "the timer moves to the next slot");
    assert_eq!(state.scheduled_at_us, slot * 1_000_000);
    let slot_at = Timestamp::from_second(slot).expect("the slot");
    assert_eq!(state.next_slot.as_deref(), Some(format_fire_at(slot_at).trim_end_matches('Z')), "the stored slot is the next slot");
    assert_eq!(sched.fire_due(10).await.expect("the pass"), 0, "a second pass fires nothing");
    assert_eq!(r.timer_events(&timer_id).await, 1);
}
