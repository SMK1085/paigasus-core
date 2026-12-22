// SPDX-License-Identifier: Apache-2.0

//! The done-when test of the operator API (SMA-799), end to end on a real Postgres.
//!
//! The scripted model fails for each attempt until the worker kills the event: it is `dead`. An
//! admin finds the dead event through the real gRPC `OperatorService` and replays it. The next
//! run defers one call. The admin gets a row with no private field and cannot decide it. The
//! inbox owner sees the full row through the real gRPC `ApprovalService` and approves it by its
//! id. The tool runs once, and the event is `done`.
//!
//! Each private text has its own secret. The test encodes each answer to the admin and looks for
//! the secrets. The answers to the owner are the positive control of that scan.
#![cfg(feature = "test-model")]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::stream::BoxStream;
use paigasus_agent_host::adapters::agents::PgAgentResolver;
use paigasus_agent_host::adapters::approvals::token::TokenKeys;
use paigasus_agent_host::adapters::grpc::approval_service::mount_approval_service;
use paigasus_agent_host::adapters::grpc::operator_service::mount_operator_service;
use paigasus_agent_host::adapters::grpc::{ApprovalGrpcSlot, OperatorGrpcSlot};
use paigasus_agent_host::adapters::helikon::capabilities::HelikonCapabilities;
use paigasus_agent_host::adapters::helikon::memory_tool::run_nonce;
use paigasus_agent_host::adapters::helikon::model_registry::{ModelRegistry, SharedModel};
use paigasus_agent_host::adapters::helikon::runner::HelikonAgentRunner;
use paigasus_agent_host::adapters::helikon::scripted::{ScriptedCall, ScriptedModel};
use paigasus_agent_host::adapters::helikon::session::compacted_row;
use paigasus_agent_host::adapters::helikon::summarizer::HelikonSummarizer;
use paigasus_agent_host::adapters::http::service_info::Served;
use paigasus_agent_host::adapters::id::MintIds;
use paigasus_agent_host::adapters::persistence::approval_store::PgApprovalStore;
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::operator_store::PgOperatorStore;
use paigasus_agent_host::adapters::persistence::pending_calls::PgApprovalFacts;
use paigasus_agent_host::adapters::persistence::session_reader::PgSessionReader;
use paigasus_agent_host::adapters::test_model::{TEST_EXTERNAL_TOOL_NAME, TestExternalTool};
use paigasus_agent_host::application::approvals::ApprovalDesk;
use paigasus_agent_host::application::auth::MANAGE_AGENTS_ACTION;
use paigasus_agent_host::application::lease_keeper::KeeperTiming;
use paigasus_agent_host::application::operator::{AccessRule, OperatorAdmin};
use paigasus_agent_host::application::worker::breaker::HostFaultSettings;
use paigasus_agent_host::application::worker::ports::{RunApprovals, RunLimits};
use paigasus_agent_host::application::worker::run::{LeaseEnd, RunWorker, WorkerPorts, WorkerSettings};
use paigasus_agent_host_core::claim::ClaimConfig;
use paigasus_agent_host_core::fault::NoFaults;
use paigasus_agent_host_core::ids::{AgentId, InboxId};
use paigasus_agent_host_core::memory::MemoryCaps;
use paigasus_agent_host_core::permission::testing::MemoryRecorder;
use paigasus_agent_host_core::ports::LeaseRepository;
use paigasus_agent_host_core::retry::RetryPolicy;
use paigasus_agent_host_core::screen::AllowAll;
use paigasus_helikon::core::{CancellationToken as ModelCancel, Model, ModelCapabilities, ModelError, ModelEvent, ModelRequest};
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::approval_service_client::ApprovalServiceClient;
use paigasus_proto::paigasus::agents::v1::operator_service_client::OperatorServiceClient;
use prost::Message;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::json;
use support::approvals::{APPROVAL_TTL_SECS, KEY, ORG, OWNER, OWNER_TOKEN, approvals_committer, approver_clients, fake_iam, principal_prn};
use support::inbox::{insert_agent, insert_inbox, migrated_postgres};
use support::lease::insert_pending_event_with_data;
use support::outbox::insert_channel;
use support::{scalar_bool, scalar_i64};
use tokio_util::sync::CancellationToken;
use tonic::metadata::MetadataValue;
use tonic::transport::Channel;
use tonic::{Code, Request};
use tonic_types::StatusExt;
use uuid::Uuid;

/// The model name of the agent.
const MODEL: &str = "scripted";

/// The longest wait for one serve of a worker, and for one poll.
const STEP_TIMEOUT: Duration = Duration::from_secs(30);

/// The attempts after which the worker kills an event.
const MAX_ATTEMPTS: u32 = 3;

/// An admin of the org. IAM grants `ManageAgents` to it. It owns no inbox.
const ADMIN: Uuid = Uuid::from_u128(0xb3);
const ADMIN_TOKEN: &str = "oidc-admin";

/// The secret text of each private column. Each one is distinct.
const SECRET_BODY: &str = "SECRET-BODY-5f3a1c";
const SECRET_ERROR: &str = "SECRET-MODEL-ERROR-8d2e47";
const SECRET_ARGS: &str = "SECRET-ARGS-c91b06@example.test";

/// A model that fails for its first `failures` invocations. Then it follows its script.
struct FailingModel {
    failures: AtomicUsize,
    inner: ScriptedModel,
}

#[async_trait]
impl Model for FailingModel {
    async fn invoke(&self, request: ModelRequest, cancel: ModelCancel) -> Result<BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
        let failed = self.failures.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok();
        if failed {
            return Err(ModelError::Other(anyhow::anyhow!(SECRET_ERROR)));
        }
        self.inner.invoke(request, cancel).await
    }

    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
}

/// One worker pool on the real adapters. The retry delay is zero, so a failed event is due at once.
struct Pool {
    db: DatabaseConnection,
    store: Arc<PgLeaseStore>,
    worker: RunWorker,
}

impl Pool {
    async fn start(url: &str, failures: usize, script: Vec<Vec<ScriptedCall>>) -> Self {
        let db = support::connect(url).await;
        let mut models = ModelRegistry::default();
        models.register(
            MODEL,
            SharedModel::new(FailingModel {
                failures: AtomicUsize::new(failures),
                inner: ScriptedModel::new(script),
            }),
        );
        let models = Arc::new(models);
        let store = Arc::new(PgLeaseStore::new(db.clone(), Duration::from_millis(500)));
        let committer = Arc::new(approvals_committer(&db, Some(APPROVAL_TTL_SECS)));
        let ports = WorkerPorts {
            timers: None,
            approvals: Some(RunApprovals {
                max_open_per_inbox: 20,
                facts: Arc::new(PgApprovalFacts::new(db.clone())),
            }),
            ids: Arc::new(MintIds),
            leases: store.clone(),
            claims: store.clone(),
            committer: committer.clone(),
            resolutions: committer,
            sandbox: None,
            resolver: Arc::new(PgAgentResolver::new(db.clone())),
            screen: Arc::new(AllowAll),
            runner: Arc::new(HelikonAgentRunner::new(
                db.clone(),
                Arc::clone(&models),
                support::permissions::policy_with(Arc::new(MemoryRecorder::new())),
            )),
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
            timer_caps: paigasus_agent_host_core::timer::TimerCaps::default(),
            outbox_max_messages_per_run: 5,
            claim: ClaimConfig {
                batch_limit: 20,
                max_attempts: MAX_ATTEMPTS,
                thread_ttl: Duration::from_secs(86_400),
            },
            timing: KeeperTiming::new(Duration::from_secs(30), Duration::from_secs(10)).expect("timing"),
            limits: RunLimits {
                max_turns: 8,
                timeout: Duration::from_secs(60),
            },
            // A zero delay: no sleep and no clock control is needed to reach the dead state.
            retry: RetryPolicy {
                base: Duration::ZERO,
                max: Duration::ZERO,
            },
            max_runs_per_lease: 1,
            caps: MemoryCaps::default(),
            host_fault: HostFaultSettings {
                pause_after: 3,
                pause: Duration::from_secs(30),
            },
        };
        Self {
            db,
            store,
            worker: RunWorker::new(ports, settings),
        }
    }

    /// Take the lease of `inbox` and serve it once.
    async fn serve(&self, inbox: Uuid) -> LeaseEnd {
        let handle = self
            .store
            .acquire(&InboxId::new(ORG, inbox), "worker", Duration::from_secs(30))
            .await
            .expect("acquire")
            .expect("the lease is free");
        tokio::time::timeout(STEP_TIMEOUT, self.worker.serve(handle, &CancellationToken::new())).await.expect("the worker ends")
    }

    async fn stop(self) {
        let Self { db, worker, store } = self;
        drop(worker);
        drop(store);
        db.close().await.expect("close the database pool of the worker");
    }
}

struct Rig {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    _iam: tokio::task::JoinHandle<()>,
    url: String,
    db: DatabaseConnection,
    inbox: Uuid,
    agent: Uuid,
    op: OperatorServiceClient<Channel>,
    ap: ApprovalServiceClient<Channel>,
}

async fn rig() -> Option<Rig> {
    let (node, url, db) = migrated_postgres().await?;
    let (inbox, agent) = (Uuid::new_v4(), Uuid::new_v4());
    insert_agent(&db, ORG, agent, MODEL, "Call the test tool.", &[TEST_EXTERNAL_TOOL_NAME]).await;
    insert_inbox(&db, ORG, inbox, agent, OWNER).await;
    insert_channel(&db, ORG, OWNER, "webhook", true).await;

    // The fake IAM: the owner, and an admin who holds `ManageAgents` in the org. The owner holds
    // no such grant.
    let (fake, iam, iam_task) = fake_iam().await;
    fake.add_oidc_user(ADMIN_TOKEN, ADMIN, &[ORG]);
    fake.grant_action_in_org(ADMIN, MANAGE_AGENTS_ACTION, ORG);
    fake.deny_action_for(OWNER, MANAGE_AGENTS_ACTION);

    let kinds = support::permissions::active_principals();
    let operator_slot = OperatorGrpcSlot::default();
    operator_slot
        .install(Arc::new(OperatorAdmin::new(
            Arc::new(PgOperatorStore::new(db.clone())),
            AccessRule::new(Arc::clone(&iam), Some(Arc::clone(&kinds))),
            support::operator_memory::operator_memory(),
        )))
        .expect("install the operator service");
    let approval_slot = ApprovalGrpcSlot::default();
    approval_slot
        .install(Arc::new(
            ApprovalDesk::new(
                Arc::new(PgApprovalStore::new(db.clone())),
                Arc::new(TokenKeys::from_bytes(KEY, None)),
                Arc::clone(&iam),
                approver_clients(),
            )
            .with_access_rule(AccessRule::new(Arc::clone(&iam), Some(kinds))),
        ))
        .expect("install the approval service");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("address");
    let operator = mount_operator_service(
        Served {
            grpc: true,
            approvals: true,
            memory: true,
        },
        &operator_slot,
    )
    .expect("mounted");
    let approvals = mount_approval_service(true, &approval_slot).expect("mounted");
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_service(operator)
            .add_service(approvals)
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await
            .expect("serve gRPC");
    });
    let grpc = format!("http://{addr}");
    Some(Rig {
        _node: node,
        _iam: iam_task,
        url,
        db,
        inbox,
        agent,
        op: OperatorServiceClient::connect(grpc.clone()).await.expect("operator client"),
        ap: ApprovalServiceClient::connect(grpc).await.expect("approval client"),
    })
}

/// A request with the bearer token of a caller.
fn as_user<T>(message: T, token: &str) -> Request<T> {
    let mut request = Request::new(message);
    request.metadata_mut().insert("authorization", MetadataValue::try_from(format!("Bearer {token}")).expect("header"));
    request
}

fn reason(status: &tonic::Status) -> (Code, String) {
    (status.code(), status.get_error_details().error_info().map(|i| i.reason.clone()).unwrap_or_default())
}

impl Rig {
    fn inbox_prn(&self) -> String {
        InboxId::new(ORG, self.inbox).as_prn().canonical()
    }

    fn org_prn() -> String {
        format!("prn:pgs:iam:::organization/{ORG}")
    }

    async fn n(&self, sql: &str) -> i64 {
        scalar_i64(&self.db, &sql.replace("$INBOX", &self.inbox.to_string())).await
    }

    async fn b(&self, sql: &str) -> bool {
        scalar_bool(&self.db, &sql.replace("$INBOX", &self.inbox.to_string())).await
    }

    async fn text(&self, sql: &str) -> String {
        let sql = sql.replace("$INBOX", &self.inbox.to_string());
        self.db
            .query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql.clone()))
            .await
            .expect("query")
            .unwrap_or_else(|| panic!("no row: {sql}"))
            .try_get::<Option<String>>("", "v")
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
            .unwrap_or_else(|| "NULL".to_owned())
    }

    /// Poll until the query `sql` (a boolean `v`) is true. The wait is bounded.
    async fn wait_for(&self, what: &str, sql: &str) {
        let deadline = Instant::now() + STEP_TIMEOUT;
        while !self.b(sql).await {
            assert!(Instant::now() < deadline, "timeout: {what}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn event_text(&self, event: Uuid, column: &str) -> String {
        self.text(&format!("SELECT {column}::text AS v FROM inbox_event WHERE id = '{event}'")).await
    }
}

/// The bytes of the answers that one caller got. The scan looks for the secrets in them.
#[derive(Default)]
struct Seen(Vec<u8>);

impl Seen {
    fn add<M: Message>(&mut self, message: &M) {
        self.0.extend_from_slice(&message.encode_to_vec());
    }

    fn add_text(&mut self, text: &str) {
        self.0.extend_from_slice(text.as_bytes());
    }

    fn has(&self, secret: &str) -> bool {
        String::from_utf8_lossy(&self.0).contains(secret)
    }
}

fn one_call() -> Vec<Vec<ScriptedCall>> {
    vec![vec![("call-1".to_owned(), TEST_EXTERNAL_TOOL_NAME.to_owned(), json!({"to": SECRET_ARGS}))]]
}

/// The admin reads the event and the list of done events. Both answers go into the scan.
async fn admin_reads(r: &mut Rig, inbox_prn: &str, event: Uuid, admin: &mut Seen) {
    let detail =
        r.op.get_inbox_event(as_user(
            pb::GetInboxEventRequest {
                inbox_prn: inbox_prn.to_owned(),
                event_id: event.to_string(),
            },
            ADMIN_TOKEN,
        ))
        .await
        .expect("the admin reads the event")
        .into_inner();
    assert!(detail.content.is_none(), "the admin gets no event body");
    admin.add(&detail);
    let done =
        r.op.list_inbox_events(as_user(
            pb::ListInboxEventsRequest {
                inbox_prn: inbox_prn.to_owned(),
                status: pb::InboxEventStatus::Done.into(),
                ..Default::default()
            },
            ADMIN_TOKEN,
        ))
        .await
        .expect("the admin lists the done events")
        .into_inner();
    admin.add(&done);
}

/// The done-when test of SMA-799: an operator finds a dead event, replays it, and the inbox owner
/// approves the deferred call that it made.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replayed_event_defers_a_call_and_the_owner_approves_it_by_id() {
    let Some(mut r) = rig().await else {
        eprintln!("skipping operator_done_when_pg: Docker unavailable");
        return;
    };
    let calls_before = TestExternalTool::invocations();
    let inbox_prn = r.inbox_prn();
    let mut admin = Seen::default();
    let mut owner = Seen::default();

    // Step 1: the scripted model fails for each attempt. The real worker path kills the event.
    let event = Uuid::new_v4();
    insert_pending_event_with_data(&r.db, r.inbox, event, 5, json!({"note": SECRET_BODY})).await;
    // The failure budget equals MAX_ATTEMPTS, so the replayed run does not fail: it follows the script.
    let pool = Pool::start(&r.url, MAX_ATTEMPTS as usize, one_call()).await;
    let mut serves = 0;
    while r.event_text(event, "status").await != "dead" {
        serves += 1;
        assert!(serves <= 3 * MAX_ATTEMPTS, "the event is not dead after {serves} serves");
        pool.serve(r.inbox).await;
    }
    assert_eq!(r.event_text(event, "attempts").await, MAX_ATTEMPTS.to_string(), "the attempts of the dead event");
    assert_eq!(r.event_text(event, "dead_reason").await, "max_attempts");
    assert!(r.event_text(event, "last_error").await.contains(SECRET_ERROR), "the model error is the last error");
    assert_eq!(TestExternalTool::invocations(), calls_before, "no tool ran while the model failed");
    assert_eq!(r.n("SELECT count(*) AS n FROM pending_tool_call WHERE inbox_id = '$INBOX'").await, 0, "no call is deferred yet");
    let thread_before = r.event_text(event, "thread_id").await;

    // Step 2: the admin finds the inbox and the dead event.
    let listed =
        r.op.list_operated_inboxes(as_user(
            pb::ListOperatedInboxesRequest {
                org_prn: Rig::org_prn(),
                needs_attention: true,
                ..Default::default()
            },
            ADMIN_TOKEN,
        ))
        .await
        .expect("the admin lists the inboxes")
        .into_inner();
    admin.add(&listed);
    let mine: Vec<_> = listed.inboxes.iter().filter(|i| i.inbox_prn == inbox_prn).collect();
    assert_eq!(mine.len(), 1, "the inbox needs attention: {listed:?}");
    assert_eq!((mine[0].dead_events, mine[0].open_approvals), (1, 0));
    assert_eq!(mine[0].access(), pb::InboxAccess::Admin);
    assert_eq!(mine[0].agent_prn, AgentId::new(ORG, r.agent).as_prn().canonical());

    let events =
        r.op.list_inbox_events(as_user(
            pb::ListInboxEventsRequest {
                inbox_prn: inbox_prn.clone(),
                status: pb::InboxEventStatus::Dead.into(),
                ..Default::default()
            },
            ADMIN_TOKEN,
        ))
        .await
        .expect("the admin lists the dead events")
        .into_inner();
    admin.add(&events);
    assert_eq!(events.access(), pb::InboxAccess::Admin);
    assert_eq!(events.events.len(), 1);
    let dead = &events.events[0];
    assert_eq!(dead.event_id, event.to_string());
    assert_eq!(
        (dead.status(), dead.attempts, dead.dead_reason()),
        (pb::InboxEventStatus::Dead, MAX_ATTEMPTS, pb::EventDeadReason::MaxAttempts)
    );
    let detail =
        r.op.get_inbox_event(as_user(
            pb::GetInboxEventRequest {
                inbox_prn: inbox_prn.clone(),
                event_id: event.to_string(),
            },
            ADMIN_TOKEN,
        ))
        .await
        .expect("the admin reads the event")
        .into_inner();
    admin.add(&detail);
    assert!(detail.content.is_none(), "the admin gets no event body");

    // The owner reads the same event. The secrets are in the owner's answer: the positive control.
    let detail =
        r.op.get_inbox_event(as_user(
            pb::GetInboxEventRequest {
                inbox_prn: inbox_prn.clone(),
                event_id: event.to_string(),
            },
            OWNER_TOKEN,
        ))
        .await
        .expect("the owner reads the event")
        .into_inner();
    owner.add(&detail);
    assert_eq!(detail.access(), pb::InboxAccess::Owner);
    assert!(owner.has(SECRET_BODY) && owner.has(SECRET_ERROR), "control: the owner sees the event body and the last error");

    // Step 3: the admin replays the event. The state is as spec §5.2 gives it.
    let replayed =
        r.op.replay_inbox_event(as_user(
            pb::ReplayInboxEventRequest {
                inbox_prn: inbox_prn.clone(),
                event_id: event.to_string(),
                confirm_end_approval: false,
            },
            ADMIN_TOKEN,
        ))
        .await
        .expect("the admin replays the event")
        .into_inner();
    admin.add(&replayed);
    let answer = replayed.event.as_ref().expect("the replayed event");
    assert_eq!((answer.status(), answer.attempts, answer.replay_count), (pb::InboxEventStatus::Pending, 0, 1));
    assert_eq!(answer.replayed_by, principal_prn(ADMIN));
    assert!(!replayed.waiting_on_approval);
    assert_eq!(r.event_text(event, "status").await, "pending");
    assert_eq!(r.event_text(event, "attempts").await, "0");
    for column in ["last_error", "dead_reason", "claimed_run_id", "parked_on"] {
        assert_eq!(r.event_text(event, column).await, "NULL", "replay clears {column}");
    }
    assert_eq!(r.event_text(event, "replay_count").await, "1");
    assert_eq!(r.event_text(event, "replayed_by").await, principal_prn(ADMIN));
    assert!(r.b(&format!("SELECT replayed_at IS NOT NULL AND not_before <= now() AS v FROM inbox_event WHERE id = '{event}'")).await);
    assert_eq!(r.event_text(event, "thread_id").await, thread_before, "the replay keeps the thread");

    admin_reads(&mut r, &inbox_prn, event, &mut admin).await;

    // Step 4: the worker claims the replayed event. The model now calls the tool, and the run
    // defers the call. The event is done, and the tool did not run.
    assert_eq!(pool.serve(r.inbox).await, LeaseEnd::Released);
    r.wait_for("the replayed event is done", &format!("SELECT status = 'done' AS v FROM inbox_event WHERE id = '{event}'"))
        .await;
    // The call belongs to the replayed event. The link is `run_event`: `claimed_run_id` is
    // cleared by the replay, and the last run of the event is the run that the replay made.
    let replay_run = r
        .text(&format!(
            "SELECT re.run_id::text AS v FROM run_event re JOIN run x ON x.id = re.run_id WHERE re.event_id = '{event}' \
             ORDER BY x.started_at DESC, x.id DESC LIMIT 1"
        ))
        .await;
    let call_thread = r.text("SELECT thread_id::text AS v FROM pending_tool_call WHERE inbox_id = '$INBOX'").await;
    assert_eq!(
        r.text("SELECT run_id::text AS v FROM pending_tool_call WHERE inbox_id = '$INBOX'").await,
        replay_run,
        "the deferred call comes from the run of the replayed event"
    );
    assert_eq!(
        r.text(&format!("SELECT thread_id::text AS v FROM run WHERE id = '{replay_run}'")).await,
        call_thread,
        "the run and the call share a thread"
    );
    assert_eq!(r.event_text(event, "thread_id").await, call_thread, "the call is on the thread of the replayed event");
    if thread_before != "NULL" {
        assert_eq!(call_thread, thread_before, "the replay keeps the thread of the event");
    }
    assert_eq!(
        r.n("SELECT count(*) AS n FROM pending_tool_call WHERE inbox_id = '$INBOX' AND state = 'open'").await,
        1,
        "one open call"
    );
    assert_eq!(r.n("SELECT count(*) AS n FROM pending_tool_call WHERE inbox_id = '$INBOX'").await, 1, "only one call");
    assert_eq!(TestExternalTool::invocations(), calls_before, "the deferred call did not run");

    // Step 5: the admin gets the row with no private field. The owner gets the full row.
    let list = |token: &'static str| {
        let mut ap = r.ap.clone();
        let inbox_prn = inbox_prn.clone();
        async move {
            ap.list_pending_approvals(as_user(
                pb::ListPendingApprovalsRequest {
                    org_prn: Rig::org_prn(),
                    inbox_prn: Some(inbox_prn),
                    ..Default::default()
                },
                token,
            ))
            .await
            .expect("list the approvals")
            .into_inner()
        }
    };
    let for_admin = list(ADMIN_TOKEN).await;
    admin.add(&for_admin);
    assert_eq!(for_admin.approvals.len(), 1);
    let row = &for_admin.approvals[0];
    assert_eq!((row.access(), row.hidden()), (pb::InboxAccess::Admin, pb::PendingApprovalHidden::NotOwner));
    assert!(row.approval.is_none(), "the admin row holds no tool, prompt or arguments");
    let for_owner = list(OWNER_TOKEN).await;
    owner.add(&for_owner);
    assert_eq!(for_owner.approvals.len(), 1);
    assert_eq!(for_owner.approvals[0].approval_id, row.approval_id, "both callers see the same row");
    let full = for_owner.approvals[0].approval.as_ref().expect("the owner gets the full row");
    assert_eq!(full.tool, TEST_EXTERNAL_TOOL_NAME);
    assert!(full.display_args.contains(SECRET_ARGS), "the owner sees the arguments");
    let approval_id = row.approval_id.clone();
    let stored_prompt = r.text(&format!("SELECT prompt AS v FROM pending_tool_call WHERE id = '{approval_id}'")).await;
    assert_eq!(full.prompt, stored_prompt);
    assert!(owner.has(&stored_prompt) && owner.has(TEST_EXTERNAL_TOOL_NAME), "control: the owner sees the prompt and the tool");

    // Step 6: the admin cannot decide. Nothing changes.
    let events_before = r.n("SELECT count(*) AS n FROM inbox_event WHERE inbox_id = '$INBOX'").await;
    let refused =
        r.ap.decide_pending_approval(as_user(
            pb::DecidePendingApprovalRequest {
                inbox_prn: inbox_prn.clone(),
                approval_id: approval_id.clone(),
                decision: pb::ApprovalDecisionKind::Approve.into(),
            },
            ADMIN_TOKEN,
        ))
        .await
        .expect_err("the admin cannot decide");
    admin.add_text(&format!("{refused:?}"));
    assert_eq!(reason(&refused), (Code::PermissionDenied, "approval-forbidden".to_owned()));
    assert_eq!(
        r.text(&format!(
            "SELECT state || '/' || coalesce(decision, '-') || '/' || coalesce(decided_by, '-') AS v FROM pending_tool_call WHERE id = '{approval_id}'"
        ))
        .await,
        "open/-/-",
        "the row is still pending"
    );
    assert_eq!(r.n("SELECT count(*) AS n FROM inbox_event WHERE inbox_id = '$INBOX'").await, events_before, "no decision event");
    assert_eq!(TestExternalTool::invocations(), calls_before, "the tool did not run");

    // The scan: no secret text reached the admin in any answer. The owner got each of them.
    for (label, secret) in [
        ("event body", SECRET_BODY),
        ("last error", SECRET_ERROR),
        ("tool arguments", SECRET_ARGS),
        ("prompt", stored_prompt.as_str()),
        ("tool", TEST_EXTERNAL_TOOL_NAME),
    ] {
        assert!(owner.has(secret), "control: the owner got the {label}");
        assert!(!admin.has(secret), "the {label} reached the admin");
    }

    // Step 7: the owner approves by the id of the row. The next serve resumes the thread.
    let decided =
        r.ap.decide_pending_approval(as_user(
            pb::DecidePendingApprovalRequest {
                inbox_prn: inbox_prn.clone(),
                approval_id: approval_id.clone(),
                decision: pb::ApprovalDecisionKind::Approve.into(),
            },
            OWNER_TOKEN,
        ))
        .await
        .expect("the owner decides")
        .into_inner();
    assert_eq!(decided.approval.expect("the decided approval").decision(), pb::ApprovalDecisionKind::Approve);
    assert_eq!(pool.serve(r.inbox).await, LeaseEnd::Released);
    r.wait_for("the decision event is done", "SELECT bool_and(status = 'done') AS v FROM inbox_event WHERE inbox_id = '$INBOX'")
        .await;

    // Step 8: the tool ran exactly once, by the counter and by the stored state. A second serve
    // finds nothing, and the count stays at one.
    // The last state write is done. Serve again: nothing is left. Only then read the counters.
    assert_eq!(pool.serve(r.inbox).await, LeaseEnd::NothingToClaim);
    assert_eq!(TestExternalTool::invocations(), calls_before + 1, "the tool ran once");
    assert_eq!(
        r.text(&format!("SELECT state || '/' || coalesce(outcome, '-') AS v FROM pending_tool_call WHERE id = '{approval_id}'"))
            .await,
        "resolved/executed"
    );
    assert_eq!(
        r.n(&format!(
            "SELECT count(*) AS n FROM session_event WHERE thread_id = '{call_thread}' AND kind = 'tool_returned' AND payload::text LIKE '%call-1%'"
        ))
        .await,
        1,
        "one tool result of the call on this thread"
    );
    assert_eq!(r.n("SELECT count(*) AS n FROM session_event WHERE kind = 'tool_returned'").await, 1, "one tool result in all");
    assert_eq!(r.event_text(event, "status").await, "done", "the replayed event is done");
    assert_eq!(r.n("SELECT count(*) AS n FROM inbox_event WHERE inbox_id = '$INBOX' AND status <> 'done'").await, 0);
    assert_eq!(r.n("SELECT count(*) AS n FROM pending_tool_call WHERE inbox_id = '$INBOX' AND state = 'open'").await, 0);
    admin_reads(&mut r, &inbox_prn, event, &mut admin).await;
    for secret in [SECRET_BODY, SECRET_ERROR, SECRET_ARGS, stored_prompt.as_str()] {
        assert!(!admin.has(secret), "a secret reached the admin at the end");
    }
    pool.stop().await;
}
