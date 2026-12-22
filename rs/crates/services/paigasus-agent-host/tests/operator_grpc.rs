// SPDX-License-Identifier: Apache-2.0

//! The access matrix of the operator API (SMA-799 spec §8, Task 7). One table covers the six
//! `OperatorService` RPCs and the two approval RPCs of the queue, for each kind of caller, through
//! a real tonic server and a real Postgres. The expected cells come from spec §3 and §5, and from
//! the plan, not from what the code answers.
//!
//! Each private column of the seed holds its own secret text. For the admin the test encodes
//! each answer to bytes, and it reads each log line, and no secret text is in them. The same scan
//! finds each secret text for the owner, which proves that the scan works.
//!
//! The ruling of the plan: an admin of a service-account inbox gets the owner view, except the
//! approval decision and the approval content. This is stricter than spec §3.

mod support;

use std::sync::Arc;

use async_trait::async_trait;
use paigasus_agent_host::adapters::approvals::token::TokenKeys;
use paigasus_agent_host::adapters::grpc::approval_service::mount_approval_service;
use paigasus_agent_host::adapters::grpc::operator_service::mount_operator_service;
use paigasus_agent_host::adapters::grpc::{ApprovalGrpcSlot, OperatorGrpcSlot};
use paigasus_agent_host::adapters::http::service_info::Served;
use paigasus_agent_host::adapters::persistence::approval_store::PgApprovalStore;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::operator_store::PgOperatorStore;
use paigasus_agent_host::adapters::persistence::operator_timer_store::PgOperatorTimerStore;
use paigasus_agent_host::application::approvals::ApprovalDesk;
use paigasus_agent_host::application::auth::MANAGE_AGENTS_ACTION;
use paigasus_agent_host::application::operator::{AccessRule, OperatorAdmin, OperatorMemory};
use paigasus_agent_host_core::ids::{AgentId, PrincipalId};
use paigasus_agent_host_core::memory::{Expected, MemoryCaps, MemoryScope, checked_put};
use paigasus_agent_host_core::permission::{PrincipalKind, PrincipalStanding};
use paigasus_agent_host_core::ports::{MemoryStore, PrincipalCheck, PrincipalCheckError};
use paigasus_agent_host_core::timer::{BundledTzResolver, WALK_BOUND};
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::approval_service_client::ApprovalServiceClient;
use paigasus_proto::paigasus::agents::v1::operator_service_client::OperatorServiceClient;
use prost::Message;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use support::approvals::{KEY, ORG, OTHER_ORG, OTHER_USER, OTHER_USER_TOKEN, OWNER, OWNER_KEY, OWNER_OUTSIDE_TOKEN, OWNER_TOKEN, approver_clients};
use support::fake_iam::{FAKE_ISSUER, FakeIam, serve_grpc};
use support::inbox::{insert_inbox, migrated_postgres};
use tonic::metadata::MetadataValue;
use tonic::transport::Channel;
use tonic::{Code, Request};
use tonic_types::StatusExt;
use uuid::Uuid;

const ADMIN: Uuid = Uuid::from_u128(0xb3);
const ADMIN_TOKEN: &str = "oidc-admin";
const ORG_ADMIN: Uuid = Uuid::from_u128(0xb4);
const ORG_ADMIN_TOKEN: &str = "oidc-org-admin";
/// An admin of another org: `ManageAgents` in `OTHER_ORG` only.
const OTHER_ORG_ADMIN: Uuid = Uuid::from_u128(0xb6);
const OTHER_ORG_ADMIN_TOKEN: &str = "oidc-other-org-admin";
const FOREIGN: Uuid = Uuid::from_u128(0xb5);
const FOREIGN_TOKEN: &str = "oidc-foreign";
const WRONG_CLIENT_TOKEN: &str = "oidc-owner-cli";
/// The principal of the service-account inbox.
const SERVICE_ACCOUNT: Uuid = Uuid::from_u128(0xb9);

const fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// The two inboxes of the seed. `I1` is owned by a person, `I2` by a service account.
struct Seed {
    inbox: Uuid,
    agent: Uuid,
    event: Uuid,
    run: Uuid,
    approval: Uuid,
    /// The timers of the inbox: one active, one paused, one failed, all of origin `agent`.
    active_timer: Uuid,
    paused_timer: Uuid,
    failed_timer: Uuid,
    tag: &'static str,
}

const I1: Seed = Seed {
    inbox: u(0x2001),
    agent: u(0xc001),
    event: u(0x5001),
    run: u(0x6001),
    approval: u(0x1001),
    active_timer: u(0x7001),
    paused_timer: u(0x7002),
    failed_timer: u(0x7003),
    tag: "I1",
};
const I2: Seed = Seed {
    inbox: u(0x2002),
    agent: u(0xc002),
    event: u(0x5002),
    run: u(0x6002),
    approval: u(0x1002),
    active_timer: u(0x7101),
    paused_timer: u(0x7102),
    failed_timer: u(0x7103),
    tag: "I2",
};

/// The secret text of a private column, for one inbox.
fn secret(kind: &str, seed: &Seed) -> String {
    format!("SECRET-{kind}-{}", seed.tag)
}

/// The content of the memory file of an inbox, and its path. The path holds a marker that no log
/// line and no answer to an admin of a person's inbox may hold.
fn memory_content(seed_tag: &str) -> String {
    format!("SECRET-MEMORY-{seed_tag}")
}

fn memory_path(seed_tag: &str) -> String {
    format!("/notes/path-marker-{seed_tag}.md")
}

/// The content that a successful put writes. It holds no secret marker.
const PUT_CONTENT: &str = "PUT-CONTENT-NEW";

/// The first version that the memory sequence gives. It has seven digits, so a scan for a version in
/// the bytes of an answer cannot match a count or a size by chance.
const VERSION_FLOOR: i64 = 4_242_000;

/// The one `system` timer of `I1`. The operator API never shows it and never changes it.
const SYSTEM_TIMER: Uuid = u(0x7fff);

/// The private columns of a timer row.
const TIMER_SECRETS: [&str; 2] = ["timer-note", "timer-failure"];

const EVENT_SECRETS: [&str; 5] = ["SUBJECT", "DATA", "LASTERR", "OUT", "RUNERR"];
const APPROVAL_SECRETS: [&str; 3] = ["TOOL", "PROMPT", "ARGS"];

fn inbox_prn(seed: &Seed) -> String {
    InboxPrn::of(seed.inbox)
}

struct InboxPrn;
impl InboxPrn {
    fn of(inbox: Uuid) -> String {
        paigasus_agent_host_core::ids::InboxId::new(ORG, inbox).as_prn().canonical()
    }
}

fn agent_prn(agent: Uuid) -> String {
    paigasus_agent_host_core::ids::AgentId::new(ORG, agent).as_prn().canonical()
}

fn org_prn() -> String {
    format!("prn:pgs:iam:::organization/{ORG}")
}

struct Kinds;

#[async_trait]
impl PrincipalCheck for Kinds {
    async fn check(&self, principal: &PrincipalId, _org: Uuid) -> Result<PrincipalStanding, PrincipalCheckError> {
        let kind = if principal.uuid() == SERVICE_ACCOUNT {
            PrincipalKind::ServiceAccount
        } else {
            PrincipalKind::User
        };
        Ok(PrincipalStanding { in_org: true, active: true, kind })
    }
}

async fn exec(db: &DatabaseConnection, sql: &str, values: impl IntoIterator<Item = sea_orm::Value>) {
    db.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values))
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// An inbox with a dead event, a run that claimed it, and an open approval. Each private column
/// holds its own secret text.
async fn seed(db: &DatabaseConnection, s: &Seed, principal: Uuid) {
    insert_inbox(db, ORG, s.inbox, s.agent, principal).await;
    let thread = u(s.inbox.as_u128() + 0x1_0000);
    exec(db, "INSERT INTO thread (id, inbox_id) VALUES ($1, $2)", [thread.into(), s.inbox.into()]).await;
    let envelope = format!(r#"{{"subject":"{}","data":{{"k":"{}"}}}}"#, secret("SUBJECT", s), secret("DATA", s));
    exec(
        db,
        "INSERT INTO inbox_event (id, inbox_id, source, ce_id, ce_type, envelope, received_at, status, attempts, last_error, dead_reason) \
         VALUES ($1, $2, 'src', $1::text, 'type.test', $3::text::jsonb, now(), 'dead', 3, $4, 'max_attempts')",
        [s.event.into(), s.inbox.into(), envelope.into(), secret("LASTERR", s).into()],
    )
    .await;
    exec(
        db,
        "INSERT INTO run (id, inbox_id, thread_id, lease_token, status, started_at, finished_at, final_output, error, error_class, input_tokens, output_tokens, report) \
         VALUES ($1, $2, $3, 1, 'completed', now(), now(), $4, $5, 'class', 7, 9, 'message')",
        [s.run.into(), s.inbox.into(), thread.into(), secret("OUT", s).into(), secret("RUNERR", s).into()],
    )
    .await;
    exec(db, "INSERT INTO run_event (run_id, event_id) VALUES ($1, $2)", [s.run.into(), s.event.into()]).await;
    exec(
        db,
        "INSERT INTO pending_tool_call (id, inbox_id, thread_id, run_id, deferral_id, call_id, tool, handoff_path, prompt, display_args, display_truncated, args_hash, token_nonce, state, expires_at) \
         VALUES ($1, $2, $3, $4, $1::text, 'call', $5, ARRAY[]::text[], $6, $7, false, decode(repeat('00', 32), 'hex'), decode(repeat('00', 16), 'hex'), 'open', date_trunc('second', now() + interval '1 hour'))",
        [
            s.approval.into(),
            s.inbox.into(),
            thread.into(),
            s.run.into(),
            secret("TOOL", s).into(),
            secret("PROMPT", s).into(),
            secret("ARGS", s).into(),
        ],
    )
    .await;
}

/// The timer rows of the seed: per inbox one active, one paused and one failed row of origin
/// `agent`, and one `system` row in `I1`. Each row holds the secret note, the failed row also the
/// secret failure text. The rows are one second apart, so that the order is fixed.
async fn seed_timers(db: &DatabaseConnection) {
    // One base time for every row, so that the ages cannot tie or swap across a second boundary.
    let base = text(db, "SELECT date_trunc('second', now())::text AS v").await;
    for (seed, offset) in [(&I1, 0), (&I2, 10)] {
        for (id, status, age) in [(seed.active_timer, "active", 1), (seed.paused_timer, "paused", 2), (seed.failed_timer, "failed", 3)] {
            let failure = (status == "failed").then(|| secret("timer-failure", seed));
            exec(
                db,
                "INSERT INTO timer (id, inbox_id, kind, origin, status, note, failure, scheduled_at, next_fire_at, created_at) \
                 VALUES ($1, $2, 'follow_up', 'agent', $3, $4, $5, $7::timestamptz, $7::timestamptz + interval '1 day', \
                         $7::timestamptz - make_interval(secs => $6))",
                [
                    id.into(),
                    seed.inbox.into(),
                    status.into(),
                    secret("timer-note", seed).into(),
                    failure.into(),
                    f64::from(age + offset).into(),
                    base.clone().into(),
                ],
            )
            .await;
        }
    }
    exec(
        db,
        "INSERT INTO timer (id, inbox_id, kind, origin, status, note, scheduled_at, next_fire_at) \
         VALUES ($1, $2, 'follow_up', 'system', 'active', 'system note', $3::timestamptz, $3::timestamptz + interval '1 day')",
        [SYSTEM_TIMER.into(), I1.inbox.into(), base.into()],
    )
    .await;
}

/// Put the writable rows back: the event is dead again, the approval is open again.
async fn reset(db: &DatabaseConnection) {
    db.execute_unprepared("DELETE FROM timer").await.expect("delete timers");
    seed_timers(db).await;
    // A decision makes one new event that resumes the run. The next cell must not see it.
    db.execute_unprepared(&format!("DELETE FROM inbox_event WHERE id NOT IN ('{}', '{}')", I1.event, I2.event))
        .await
        .expect("delete resume events");
    db.execute_unprepared("UPDATE inbox_event SET status = 'dead', dead_reason = 'max_attempts', replay_count = 0, replayed_at = NULL, replayed_by = NULL, parked_on = NULL")
        .await
        .expect("reset events");
    db.execute_unprepared("UPDATE pending_tool_call SET state = 'open', decision = NULL, decided_at = NULL, decided_by = NULL")
        .await
        .expect("reset approvals");
}

async fn text(db: &DatabaseConnection, sql: &str) -> String {
    let row = db
        .query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql.to_owned()))
        .await
        .expect("query")
        .expect("a row");
    row.try_get::<String>("", "v").expect("column v")
}

/// What a cell wrote: the status of both events, the state of both approvals, the replay facts
/// (count, time set, caller set) of both events, and after the first `~` the scope, the agent, the
/// path, the content and the version change of every memory file, and after the second `~` the
/// totals of every memory scope. `versions` are the versions that the last seed made: a file with
/// another version shows `new`.
async fn effects(db: &DatabaseConnection, versions: &[String; 2]) -> String {
    let rows = text(
        db,
        "SELECT (SELECT string_agg(status, ',' ORDER BY id) FROM inbox_event WHERE id IN ('00000000-0000-0000-0000-000000005001', '00000000-0000-0000-0000-000000005002')) \
         || '+' || (SELECT count(*) FROM inbox_event WHERE id NOT IN ('00000000-0000-0000-0000-000000005001', '00000000-0000-0000-0000-000000005002'))::text \
         || '|' || (SELECT string_agg(state, ',' ORDER BY id) FROM pending_tool_call) \
         || '|' || (SELECT string_agg(replay_count::text || (replayed_at IS NOT NULL)::text || (replayed_by IS NOT NULL)::text, ',' ORDER BY id) \
                    FROM inbox_event WHERE id IN ('00000000-0000-0000-0000-000000005001', '00000000-0000-0000-0000-000000005002')) AS v",
    )
    .await;
    let files = text(
        db,
        &format!(
            "SELECT coalesce(string_agg(principal_id::text || '/' || agent_id::text || path || '=' || content || '@' || \
                    (CASE WHEN version IN ('{}', '{}') THEN 'same' ELSE 'new' END), ',' ORDER BY path), '') AS v FROM memory_file",
            versions[0], versions[1]
        ),
    )
    .await;
    let scopes = text(
        db,
        "SELECT coalesce(string_agg(principal_id::text || ':' || files::text || '/' || bytes::text, ',' ORDER BY agent_id), '') AS v FROM memory_scope",
    )
    .await;
    let timers = text(db, "SELECT string_agg(right(id::text, 4) || '=' || status, ',' ORDER BY id) AS v FROM timer").await;
    format!("{rows}~{files}~{scopes}~{timers}")
}

impl Fixture {
    async fn effects(&self) -> String {
        effects(&self.db, &self.versions).await
    }
}

/// The statuses of the two seed events, the count of other events, the states of the approvals, and the
/// replay facts of the two events ("0falsefalse": no replay).
const ROWS_UNTOUCHED: &str = "dead,dead+0|open,open|0falsefalse,0falsefalse";

/// The memory files and scopes as `effects` prints them. `change` is one inbox tag with its new
/// content (a put: new version, new size), or `None` for a deleted file.
fn memory_state(change: Option<(&str, Option<&str>)>) -> String {
    let mut files = Vec::new();
    let mut scopes = Vec::new();
    for (principal, agent, tag) in [(OWNER, I1.agent, "I1"), (SERVICE_ACCOUNT, I2.agent, "I2")] {
        let (content, version, present) = match change {
            Some((changed, new)) if changed == tag => match new {
                Some(new) => (new.to_owned(), "new", true),
                None => (String::new(), "same", false),
            },
            _ => (memory_content(tag), "same", true),
        };
        if present {
            files.push(format!("{principal}/{agent}{}={content}@{version}", memory_path(tag)));
        }
        scopes.push((agent, format!("{principal}:{}/{}", usize::from(present), content.len())));
    }
    // `effects` orders the scopes by agent id.
    scopes.sort();
    format!("{}~{}", files.join(","), scopes.into_iter().map(|(_, s)| s).collect::<Vec<_>>().join(","))
}

/// The timer rows as `effects` prints them. `change` is the new status of one timer id (the last
/// four hex digits), or `None` for a cell that wrote nothing.
fn timer_state(change: Option<(&str, &str)>) -> String {
    let rows = [
        ("7001", "active"),
        ("7002", "paused"),
        ("7003", "failed"),
        ("7101", "active"),
        ("7102", "paused"),
        ("7103", "failed"),
        ("7fff", "active"),
    ];
    rows.iter()
        .map(|(id, status)| match change {
            Some((changed, new)) if changed == *id => format!("{id}={new}"),
            _ => format!("{id}={status}"),
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// The whole `effects` text of a cell that wrote nothing.
fn untouched() -> String {
    format!("{ROWS_UNTOUCHED}~{}~{}", memory_state(None), timer_state(None))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Who {
    Owner,
    Admin,
    OrgAdmin,
    Member,
    Foreign,
    OtherOrgAdmin,
    ApiKey,
    WrongClient,
    Marked,
    /// The marker and no credential: the marker must be refused first, so the answer is not `Unauthenticated`.
    MarkedAnonymous,
    OwnerOutside,
    NoCredential,
}

const ALL: [Who; 12] = [
    Who::Owner,
    Who::Admin,
    Who::OrgAdmin,
    Who::Member,
    Who::Foreign,
    Who::OtherOrgAdmin,
    Who::ApiKey,
    Who::WrongClient,
    Who::Marked,
    Who::MarkedAnonymous,
    Who::OwnerOutside,
    Who::NoCredential,
];

impl Who {
    fn token(self) -> Option<&'static str> {
        match self {
            Who::Owner | Who::Marked => Some(OWNER_TOKEN),
            Who::Admin => Some(ADMIN_TOKEN),
            Who::OrgAdmin => Some(ORG_ADMIN_TOKEN),
            Who::Member => Some(OTHER_USER_TOKEN),
            Who::Foreign => Some(FOREIGN_TOKEN),
            Who::OtherOrgAdmin => Some(OTHER_ORG_ADMIN_TOKEN),
            Who::ApiKey => Some(OWNER_KEY),
            Who::WrongClient => Some(WRONG_CLIENT_TOKEN),
            Who::OwnerOutside => Some(OWNER_OUTSIDE_TOKEN),
            Who::NoCredential | Who::MarkedAnonymous => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rpc {
    ListInboxes,
    GetInbox,
    ListEvents,
    GetEvent,
    Replay,
    ListRunsInbox,
    ListRunsAgent,
    ListApprovalsOrg,
    ListApprovalsInbox,
    Decide,
    ListMemory,
    GetMemory,
    PutMemory,
    DeleteMemory,
    ListTimers,
    PauseTimer,
    ResumeTimer,
    CancelTimer,
}

const RPCS: [Rpc; 18] = [
    Rpc::ListInboxes,
    Rpc::GetInbox,
    Rpc::ListEvents,
    Rpc::GetEvent,
    Rpc::Replay,
    Rpc::ListRunsInbox,
    Rpc::ListRunsAgent,
    Rpc::ListApprovalsOrg,
    Rpc::ListApprovalsInbox,
    Rpc::Decide,
    Rpc::ListMemory,
    Rpc::GetMemory,
    Rpc::PutMemory,
    Rpc::DeleteMemory,
    Rpc::ListTimers,
    Rpc::PauseTimer,
    Rpc::ResumeTimer,
    Rpc::CancelTimer,
];

const TIMER_WRITES: [Rpc; 3] = [Rpc::PauseTimer, Rpc::ResumeTimer, Rpc::CancelTimer];

const MEMORY_RPCS: [Rpc; 4] = [Rpc::ListMemory, Rpc::GetMemory, Rpc::PutMemory, Rpc::DeleteMemory];

/// What the request names.
#[derive(Clone, Debug)]
struct Target {
    inbox: String,
    event: String,
    approval: String,
    agent: String,
    path: String,
    /// The timer that a pause or a cancel names, and the timer that a resume names.
    active_timer: String,
    paused_timer: String,
    label: &'static str,
}

fn target(seed: &Seed) -> Target {
    Target {
        inbox: inbox_prn(seed),
        event: seed.event.to_string(),
        approval: seed.approval.to_string(),
        agent: agent_prn(seed.agent),
        path: memory_path(seed.tag),
        active_timer: seed.active_timer.to_string(),
        paused_timer: seed.paused_timer.to_string(),
        label: seed.tag,
    }
}

fn unknown_inbox() -> Target {
    Target {
        inbox: InboxPrn::of(u(0x2999)),
        event: I1.event.to_string(),
        approval: I1.approval.to_string(),
        agent: agent_prn(u(0xc999)),
        path: memory_path(I1.tag),
        active_timer: I1.active_timer.to_string(),
        paused_timer: I1.paused_timer.to_string(),
        label: "unknown inbox",
    }
}

/// An inbox that exists, with an event or an approval that does not, or that is in another inbox.
fn unknown_event() -> Target {
    Target {
        event: u(0x5999).to_string(),
        approval: u(0x1999).to_string(),
        label: "unknown event",
        ..target(&I1)
    }
}

fn foreign_event() -> Target {
    Target {
        event: I2.event.to_string(),
        approval: I2.approval.to_string(),
        label: "event of another inbox",
        ..target(&I1)
    }
}

/// An inbox that exists, with the timer ids of another inbox.
fn foreign_timer() -> Target {
    Target {
        active_timer: I2.active_timer.to_string(),
        paused_timer: I2.paused_timer.to_string(),
        label: "timer of another inbox",
        ..target(&I1)
    }
}

/// An inbox that exists, with the id of its `system` timer.
fn system_timer() -> Target {
    Target {
        active_timer: SYSTEM_TIMER.to_string(),
        paused_timer: SYSTEM_TIMER.to_string(),
        label: "system timer",
        ..target(&I1)
    }
}

/// The result of a cell: the labels of what the answer holds, or the code and the reason.
type Seen = Result<Vec<String>, (Code, String)>;

fn access_label(access: pb::InboxAccess) -> &'static str {
    match access {
        pb::InboxAccess::Owner => "Owner",
        pb::InboxAccess::Admin => "Admin",
        pb::InboxAccess::AdminServiceAccount => "AdminSA",
        pb::InboxAccess::Unspecified => "Unspecified",
    }
}

fn pending_label(a: &pb::PendingApproval) -> String {
    let detail = match (a.approval.is_some(), a.hidden()) {
        (true, _) => "approval".to_owned(),
        (false, pb::PendingApprovalHidden::NotOwner) => "hidden:NotOwner".to_owned(),
        (false, pb::PendingApprovalHidden::ApproverClientRequired) => "hidden:ApproverClientRequired".to_owned(),
        (false, pb::PendingApprovalHidden::Unspecified) => "hidden:none".to_owned(),
    };
    format!("{}/{detail}", access_label(a.access()))
}

struct Fixture {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    _iam: tokio::task::JoinHandle<()>,
    fake: Arc<FakeIam>,
    db: DatabaseConnection,
    op: OperatorServiceClient<Channel>,
    ap: ApprovalServiceClient<Channel>,
    memory: Arc<PgMemoryStore>,
    /// The versions of the two seeded memory files (`I1`, `I2`), as the last `restore` made them.
    versions: [String; 2],
    /// Every version that a seed made, for the scans.
    all_versions: Vec<String>,
}

/// The caps of the host in this test. The file limit is not the default, so a constant in the
/// mapping of `max_file_bytes` fails the test.
fn host_caps() -> MemoryCaps {
    MemoryCaps {
        max_file_bytes: 4096,
        ..MemoryCaps::default()
    }
}

/// Write the memory file of one inbox and return its version.
async fn seed_memory(store: &PgMemoryStore, seed: &Seed, principal: Uuid) -> String {
    let scope = MemoryScope::new(AgentId::new(ORG, seed.agent), PrincipalId::from_uuid(principal));
    let caps = MemoryCaps::default();
    let set = checked_put(store, &scope, &caps, &memory_path(seed.tag), memory_content(seed.tag), Expected::Absent)
        .await
        .expect("checked put");
    store.apply(&set, &caps).await.expect("apply the seed file");
    store
        .get(&scope, &paigasus_agent_host_core::memory::MemoryPath::parse(&memory_path(seed.tag)).unwrap())
        .await
        .expect("get")
        .expect("the seed file")
        .version
        .as_str()
        .to_owned()
}

async fn fixture() -> Option<Fixture> {
    let (node, _url, db) = migrated_postgres().await?;
    seed(&db, &I1, OWNER).await;
    seed(&db, &I2, SERVICE_ACCOUNT).await;
    seed_timers(&db).await;
    exec(&db, "SELECT setval('memory_file_version_seq', $1)", [VERSION_FLOOR.into()]).await;
    let memory = Arc::new(PgMemoryStore::new(db.clone()));
    let versions = [seed_memory(&memory, &I1, OWNER).await, seed_memory(&memory, &I2, SERVICE_ACCOUNT).await];

    let fake = FakeIam::new(OWNER_KEY, OWNER);
    fake.add_oidc_user(OWNER_TOKEN, OWNER, &[ORG]);
    fake.add_oidc_user(OTHER_USER_TOKEN, OTHER_USER, &[ORG]);
    fake.add_oidc_user(OWNER_OUTSIDE_TOKEN, OWNER, &[OTHER_ORG]);
    fake.add_oidc_user(ADMIN_TOKEN, ADMIN, &[ORG]);
    fake.add_oidc_user(ORG_ADMIN_TOKEN, ORG_ADMIN, &[ORG]);
    fake.add_oidc_user(FOREIGN_TOKEN, FOREIGN, &[OTHER_ORG]);
    fake.add_oidc_user(OTHER_ORG_ADMIN_TOKEN, OTHER_ORG_ADMIN, &[OTHER_ORG]);
    fake.add_oidc_user_from(WRONG_CLIENT_TOKEN, OWNER, &[ORG], FAKE_ISSUER, "paigasus-cli");
    // The grants of IAM: the admin has `ManageAgents` in `ORG` only, and the admin of another org
    // has it in `OTHER_ORG` only. An answer for the wrong org is a refusal.
    fake.grant_action_in_org(ADMIN, MANAGE_AGENTS_ACTION, ORG);
    fake.grant_action_in_org(OTHER_ORG_ADMIN, MANAGE_AGENTS_ACTION, OTHER_ORG);
    // The `org_admin` has `ReadAgents` only. Nobody else has a role, and the owner needs none.
    for principal in [OWNER, OTHER_USER, ORG_ADMIN, FOREIGN] {
        fake.deny_action_for(principal, MANAGE_AGENTS_ACTION);
    }
    let (iam_addr, iam_task) = serve_grpc(fake.clone()).await;
    let iam: Arc<dyn paigasus_agent_host::adapters::iam::Iam> = Arc::new(
        paigasus_agent_host::adapters::iam::IamClient::connect(&paigasus_agent_host::config::IamClientConfig {
            grpc_addr: format!("http://{iam_addr}"),
            tls: paigasus_agent_host::config::IamTlsConfig::LoopbackInsecure,
            call_timeout_ms: 2000,
        })
        .expect("connect the IAM client"),
    );

    // One principal check for the desk and for the operator API, as `main` wires it.
    let kinds: Arc<dyn PrincipalCheck> = Arc::new(Kinds);
    let operator_slot = OperatorGrpcSlot::default();
    operator_slot
        .install(Arc::new(
            OperatorAdmin::new(
                Arc::new(PgOperatorStore::new(db.clone())),
                AccessRule::new(Arc::clone(&iam), Some(Arc::clone(&kinds))),
                OperatorMemory {
                    store: memory.clone(),
                    caps: host_caps(),
                },
            )
            .with_timers(Arc::new(PgOperatorTimerStore::new(db.clone(), Arc::new(BundledTzResolver::new()), WALK_BOUND))),
        ))
        .unwrap();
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
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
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
            .layer(paigasus_observability::CorrelationLayer)
            .add_service(operator)
            .add_service(approvals)
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await
            .unwrap();
    });
    let url = format!("http://{addr}");
    Some(Fixture {
        _node: node,
        _iam: iam_task,
        fake,
        db,
        op: OperatorServiceClient::connect(url.clone()).await.unwrap(),
        ap: ApprovalServiceClient::connect(url).await.unwrap(),
        memory,
        all_versions: versions.to_vec(),
        versions,
    })
}

fn req<T>(message: T, who: Who) -> Request<T> {
    let mut request = Request::new(message);
    if let Some(token) = who.token() {
        request.metadata_mut().insert("authorization", MetadataValue::try_from(format!("Bearer {token}")).unwrap());
    }
    if matches!(who, Who::Marked | Who::MarkedAnonymous) {
        request.metadata_mut().insert("paigasus-agent-egress", MetadataValue::from_static("1"));
    }
    request
}

fn refusal(status: &tonic::Status) -> (Code, String) {
    (status.code(), status.get_error_details().error_info().map(|i| i.reason.clone()).unwrap_or_default())
}

impl Fixture {
    /// Put the writable rows back and write the memory files again. A write changes the version,
    /// so the versions of the cell come from here.
    async fn restore(&mut self) {
        reset(&self.db).await;
        self.db.execute_unprepared("DELETE FROM memory_file; DELETE FROM memory_scope").await.expect("clear the memory");
        self.versions = [seed_memory(&self.memory, &I1, OWNER).await, seed_memory(&self.memory, &I2, SERVICE_ACCOUNT).await];
        self.all_versions.extend(self.versions.iter().cloned());
    }

    /// The version that a request for this target sends: the one of the seeded file.
    fn version_of(&self, t: &Target) -> String {
        match t.label {
            "I2" => self.versions[1].clone(),
            _ => self.versions[0].clone(),
        }
    }

    /// One cell. It returns what the answer holds and its bytes (the answer encoded, or the status).
    async fn call(&mut self, rpc: Rpc, who: Who, t: &Target) -> (Seen, Vec<u8>) {
        match rpc {
            Rpc::ListInboxes => {
                let m = pb::ListOperatedInboxesRequest {
                    org_prn: org_prn(),
                    ..Default::default()
                };
                match self.op.list_operated_inboxes(req(m, who)).await {
                    Ok(r) => {
                        let r = r.into_inner();
                        (Ok(r.inboxes.iter().map(|i| access_label(i.access()).to_owned()).collect()), r.encode_to_vec())
                    }
                    Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
                }
            }
            Rpc::GetInbox => match self.op.get_operated_inbox(req(pb::GetOperatedInboxRequest { inbox_prn: t.inbox.clone() }, who)).await {
                Ok(r) => {
                    let r = r.into_inner();
                    (Ok(vec![access_label(r.inbox.as_ref().expect("an inbox").access()).to_owned()]), r.encode_to_vec())
                }
                Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
            },
            Rpc::ListEvents => match self
                .op
                .list_inbox_events(req(
                    pb::ListInboxEventsRequest {
                        inbox_prn: t.inbox.clone(),
                        ..Default::default()
                    },
                    who,
                ))
                .await
            {
                Ok(r) => {
                    let r = r.into_inner();
                    (Ok(vec![format!("{}:{}", access_label(r.access()), r.events.len())]), r.encode_to_vec())
                }
                Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
            },
            Rpc::GetEvent => match self
                .op
                .get_inbox_event(req(
                    pb::GetInboxEventRequest {
                        inbox_prn: t.inbox.clone(),
                        event_id: t.event.clone(),
                    },
                    who,
                ))
                .await
            {
                Ok(r) => {
                    let r = r.into_inner();
                    (Ok(vec![format!("{}:{}", access_label(r.access()), r.content.is_some())]), r.encode_to_vec())
                }
                Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
            },
            Rpc::Replay => match self
                .op
                .replay_inbox_event(req(
                    pb::ReplayInboxEventRequest {
                        inbox_prn: t.inbox.clone(),
                        event_id: t.event.clone(),
                        confirm_end_approval: false,
                    },
                    who,
                ))
                .await
            {
                Ok(r) => {
                    let r = r.into_inner();
                    (Ok(vec!["replayed".to_owned()]), r.encode_to_vec())
                }
                Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
            },
            Rpc::ListRunsInbox => match self
                .op
                .list_runs(req(
                    pb::ListRunsRequest {
                        scope: Some(pb::list_runs_request::Scope::InboxPrn(t.inbox.clone())),
                        ..Default::default()
                    },
                    who,
                ))
                .await
            {
                Ok(r) => {
                    let r = r.into_inner();
                    (Ok(r.runs.iter().map(|x| access_label(x.access()).to_owned()).collect()), r.encode_to_vec())
                }
                Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
            },
            Rpc::ListRunsAgent => match self
                .op
                .list_runs(req(
                    pb::ListRunsRequest {
                        scope: Some(pb::list_runs_request::Scope::AgentPrn(t.agent.clone())),
                        ..Default::default()
                    },
                    who,
                ))
                .await
            {
                Ok(r) => {
                    let r = r.into_inner();
                    (Ok(r.runs.iter().map(|x| access_label(x.access()).to_owned()).collect()), r.encode_to_vec())
                }
                Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
            },
            Rpc::ListApprovalsOrg | Rpc::ListApprovalsInbox => {
                let inbox_prn = (rpc == Rpc::ListApprovalsInbox).then(|| t.inbox.clone());
                match self
                    .ap
                    .list_pending_approvals(req(
                        pb::ListPendingApprovalsRequest {
                            org_prn: org_prn(),
                            inbox_prn,
                            ..Default::default()
                        },
                        who,
                    ))
                    .await
                {
                    Ok(r) => {
                        let r = r.into_inner();
                        (Ok(r.approvals.iter().map(pending_label).collect()), r.encode_to_vec())
                    }
                    Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
                }
            }
            Rpc::ListMemory => match self.op.list_memory_files(req(pb::ListMemoryFilesRequest { inbox_prn: t.inbox.clone() }, who)).await {
                Ok(r) => {
                    let r = r.into_inner();
                    (Ok(vec![format!("{}:{}", access_label(r.access()), r.files.len())]), r.encode_to_vec())
                }
                Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
            },
            Rpc::GetMemory => match self
                .op
                .get_memory_file(req(
                    pb::GetMemoryFileRequest {
                        inbox_prn: t.inbox.clone(),
                        path: t.path.clone(),
                    },
                    who,
                ))
                .await
            {
                Ok(r) => {
                    let r = r.into_inner();
                    (Ok(vec![access_label(r.access()).to_owned()]), r.encode_to_vec())
                }
                Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
            },
            Rpc::PutMemory => {
                let version = self.version_of(t);
                match self
                    .op
                    .put_memory_file(req(
                        pb::PutMemoryFileRequest {
                            inbox_prn: t.inbox.clone(),
                            path: t.path.clone(),
                            content: PUT_CONTENT.to_owned(),
                            expected: Some(pb::put_memory_file_request::Expected::Version(version)),
                        },
                        who,
                    ))
                    .await
                {
                    Ok(r) => (Ok(vec!["put".to_owned()]), r.into_inner().encode_to_vec()),
                    Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
                }
            }
            Rpc::DeleteMemory => {
                let version = self.version_of(t);
                match self
                    .op
                    .delete_memory_file(req(
                        pb::DeleteMemoryFileRequest {
                            inbox_prn: t.inbox.clone(),
                            path: t.path.clone(),
                            version,
                        },
                        who,
                    ))
                    .await
                {
                    Ok(r) => (Ok(vec!["deleted".to_owned()]), r.into_inner().encode_to_vec()),
                    Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
                }
            }
            Rpc::ListTimers => {
                // The live list, then the failed list. The bytes hold both, so that the scan
                // sees the failure text too. A refusal of the first call is the answer.
                let mut bytes = Vec::new();
                let mut label = None;
                for filter in [pb::TimerListFilter::Live, pb::TimerListFilter::Failed] {
                    let m = pb::ListTimersRequest {
                        inbox_prn: t.inbox.clone(),
                        filter: filter.into(),
                        ..Default::default()
                    };
                    match self.op.list_timers(req(m, who)).await {
                        Ok(r) => {
                            let r = r.into_inner();
                            label.get_or_insert_with(|| access_label(r.access()).to_owned());
                            bytes.extend(r.encode_to_vec());
                        }
                        Err(e) => return (Err(refusal(&e)), format!("{e:?}").into_bytes()),
                    }
                }
                (Ok(vec![label.expect("a label")]), bytes)
            }
            Rpc::PauseTimer => match self
                .op
                .pause_timer(req(
                    pb::PauseTimerRequest {
                        inbox_prn: t.inbox.clone(),
                        timer_id: t.active_timer.clone(),
                    },
                    who,
                ))
                .await
            {
                Ok(r) => (Ok(vec!["changed".to_owned()]), r.into_inner().encode_to_vec()),
                Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
            },
            Rpc::ResumeTimer => match self
                .op
                .resume_timer(req(
                    pb::ResumeTimerRequest {
                        inbox_prn: t.inbox.clone(),
                        timer_id: t.paused_timer.clone(),
                    },
                    who,
                ))
                .await
            {
                Ok(r) => (Ok(vec!["changed".to_owned()]), r.into_inner().encode_to_vec()),
                Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
            },
            Rpc::CancelTimer => match self
                .op
                .cancel_timer(req(
                    pb::CancelTimerRequest {
                        inbox_prn: t.inbox.clone(),
                        timer_id: t.active_timer.clone(),
                    },
                    who,
                ))
                .await
            {
                Ok(r) => (Ok(vec!["changed".to_owned()]), r.into_inner().encode_to_vec()),
                Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
            },
            Rpc::Decide => match self
                .ap
                .decide_pending_approval(req(
                    pb::DecidePendingApprovalRequest {
                        inbox_prn: t.inbox.clone(),
                        approval_id: t.approval.clone(),
                        decision: pb::ApprovalDecisionKind::Approve.into(),
                    },
                    who,
                ))
                .await
            {
                Ok(r) => (Ok(vec!["decided".to_owned()]), r.into_inner().encode_to_vec()),
                Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
            },
        }
    }
}

type Exp = Result<Vec<&'static str>, (Code, &'static str)>;

const FORBIDDEN: (Code, &str) = (Code::PermissionDenied, "forbidden");
const APPROVAL_FORBIDDEN: (Code, &str) = (Code::PermissionDenied, "approval-forbidden");
const UNAUTHENTICATED: (Code, &str) = (Code::Unauthenticated, "invalid-token");
const NOT_FOUND: (Code, &str) = (Code::NotFound, "not-found");
const APPROVAL_NOT_FOUND: (Code, &str) = (Code::NotFound, "approval-not-found");

/// The access of the caller to an inbox, from spec §3 and the ruling of the plan. `None` is a
/// refusal. The owner view of a service-account inbox goes to the admin.
fn access_to(who: Who, inbox: &str) -> Option<&'static str> {
    let on_i1 = inbox == "I1";
    let on_i2 = inbox == "I2";
    match who {
        Who::Owner | Who::WrongClient if on_i1 => Some("Owner"),
        Who::Admin if on_i1 => Some("Admin"),
        Who::Admin if on_i2 => Some("AdminSA"),
        _ => None,
    }
}

/// The expected cell, built from the spec and the plan.
fn expected(rpc: Rpc, who: Who, t: &Target) -> Exp {
    // Step 1: the credential. Only the marker is refused earlier.
    let approval_rpc = rpc == Rpc::Decide;
    let refused = if approval_rpc { APPROVAL_FORBIDDEN } else { FORBIDDEN };
    match who {
        Who::NoCredential => return Err(UNAUTHENTICATED),
        // An API key and a marked request are never accepted.
        Who::ApiKey | Who::Marked | Who::MarkedAnonymous => return Err(refused),
        _ => {}
    }
    let inbox = t.label;
    match rpc {
        Rpc::ListInboxes => Ok(match who {
            Who::Owner | Who::WrongClient => vec!["Owner"],
            Who::Admin => vec!["Admin", "AdminSA"],
            // A member with no inbox of their own, and a caller of another org: an empty list.
            _ => vec![],
        }),
        Rpc::ListApprovalsOrg => Ok(match who {
            Who::Owner => vec!["Owner/approval"],
            // The wrong client sees the row, not its content.
            Who::WrongClient => vec!["Owner/hidden:ApproverClientRequired"],
            Who::Admin => vec!["Admin/hidden:NotOwner", "AdminSA/hidden:NotOwner"],
            _ => vec![],
        }),
        Rpc::ListRunsAgent => {
            // The agent names an inbox: A1 is I1, A2 is I2. An unknown agent: an admin gets an
            // empty list, and every other caller gets Forbidden.
            let agent = t.agent.as_str();
            let seed = if agent == agent_prn(I1.agent) {
                Some("I1")
            } else if agent == agent_prn(I2.agent) {
                Some("I2")
            } else {
                None
            };
            match (who, seed) {
                (Who::Admin, None) => Ok(vec![]),
                (_, None) => Err(FORBIDDEN),
                (_, Some(inbox)) => access_to(who, inbox).map(|a| vec![a]).ok_or(FORBIDDEN),
            }
        }
        _ => {
            // Every other RPC names an inbox.
            let known = matches!(inbox, "I1" | "I2" | "unknown event" | "event of another inbox" | "timer of another inbox" | "system timer");
            let inbox = if matches!(inbox, "unknown event" | "event of another inbox" | "timer of another inbox" | "system timer") {
                "I1"
            } else {
                inbox
            };
            let Some(access) = known.then(|| access_to(who, inbox)).flatten() else {
                return Err(refused);
            };
            match rpc {
                Rpc::GetInbox => Ok(vec![access]),
                Rpc::ListEvents => Ok(vec![Box::leak(format!("{access}:1").into_boxed_str())]),
                Rpc::ListRunsInbox => Ok(vec![access]),
                Rpc::GetEvent | Rpc::Replay if matches!(t.label, "unknown event" | "event of another inbox") => Err(NOT_FOUND),
                Rpc::GetEvent => {
                    // The owner view holds the content. The admin of a person gets none.
                    let content = access != "Admin";
                    Ok(vec![Box::leak(format!("{access}:{content}").into_boxed_str())])
                }
                Rpc::Replay => Ok(vec!["replayed"]),
                // Every caller with access may list. Only an access that sees private data may
                // read or write: the admin of a person's inbox gets the answer of a stranger.
                Rpc::ListMemory => Ok(vec![Box::leak(format!("{access}:1").into_boxed_str())]),
                Rpc::GetMemory | Rpc::PutMemory | Rpc::DeleteMemory if access == "Admin" => Err(FORBIDDEN),
                Rpc::GetMemory => Ok(vec![access]),
                Rpc::PutMemory => Ok(vec!["put"]),
                Rpc::DeleteMemory => Ok(vec!["deleted"]),
                // The owner and every admin may list and change. A timer of another inbox and a
                // `system` timer give NotFound, after the access check.
                Rpc::ListTimers => Ok(vec![access]),
                Rpc::PauseTimer | Rpc::ResumeTimer | Rpc::CancelTimer if matches!(t.label, "timer of another inbox" | "system timer") => Err(NOT_FOUND),
                Rpc::PauseTimer | Rpc::ResumeTimer | Rpc::CancelTimer => Ok(vec!["changed"]),
                Rpc::ListApprovalsInbox => Ok(vec![match access {
                    "Owner" if who == Who::WrongClient => "Owner/hidden:ApproverClientRequired",
                    "Owner" => "Owner/approval",
                    "Admin" => "Admin/hidden:NotOwner",
                    _ => "AdminSA/hidden:NotOwner",
                }]),
                Rpc::Decide => {
                    // Only the owner, with an approver client, decides. The admin of a service
                    // account does not (the ruling). A bad approval id gives NotFound.
                    if who != Who::Owner || access != "Owner" {
                        Err(APPROVAL_FORBIDDEN)
                    } else if matches!(t.label, "unknown event" | "event of another inbox") {
                        Err(APPROVAL_NOT_FOUND)
                    } else {
                        Ok(vec!["decided"])
                    }
                }
                _ => unreachable!("handled above"),
            }
        }
    }
}

fn describe(rpc: Rpc, who: Who, t: &Target) -> String {
    format!("{rpc:?} / {who:?} / {}", t.label)
}

#[tokio::test]
async fn the_access_matrix_holds_for_every_rpc_and_caller() {
    let Some(mut f) = fixture().await else { return };
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let targets = [target(&I1), target(&I2), unknown_inbox(), unknown_event(), foreign_event(), foreign_timer(), system_timer()];
    let mut owner_bytes: Vec<u8> = Vec::new();
    let mut admin_bytes: Vec<u8> = Vec::new();
    let mut wrong_client_bytes: Vec<u8> = Vec::new();
    let mut admin_logs = String::new();
    // The answers of the admin of the person's inbox to the four memory calls.
    let mut admin_person_memory_bytes: Vec<u8> = Vec::new();
    let mut cells = 0usize;
    let mut failures: Vec<String> = Vec::new();

    for rpc in RPCS {
        for who in ALL {
            for t in &targets {
                // A cell with an event or an approval that does not exist matters only to the
                // RPCs that read it. Another RPC would repeat the cell of I1.
                let by_id = matches!(rpc, Rpc::GetEvent | Rpc::Replay | Rpc::Decide);
                if matches!(t.label, "unknown event" | "event of another inbox") && !by_id {
                    continue;
                }
                if matches!(t.label, "timer of another inbox" | "system timer") && !TIMER_WRITES.contains(&rpc) {
                    continue;
                }
                f.restore().await;
                let versions = f.versions.clone();
                let want = expected(rpc, who, t);
                let log_from = logs.text().len();
                let (seen, bytes) = f.call(rpc, who, t).await;
                let cell_logs = logs.text()[log_from..].to_owned();
                if who == Who::Admin {
                    admin_logs.push_str(&cell_logs);
                }
                cells += 1;
                let got: Seen = seen;
                let want_seen: Seen = want.clone().map(|v| v.into_iter().map(str::to_owned).collect()).map_err(|(c, r)| (c, r.to_owned()));
                if got != want_seen {
                    failures.push(format!("{}: expected {want_seen:?}, got {got:?}", describe(rpc, who, t)));
                }
                // A refused cell writes nothing. A replay or a decision writes exactly its row.
                let wrote = f.effects().await;
                let ok = got.is_ok();
                let rows = match (rpc, ok, t.label) {
                    (Rpc::Replay, true, "I1") => "pending,dead+0|open,open|1truetrue,0falsefalse",
                    (Rpc::Replay, true, "I2") => "dead,pending+0|open,open|0falsefalse,1truetrue",
                    (Rpc::Decide, true, "I1") => "dead,dead+1|decided,open|0falsefalse,0falsefalse",
                    _ => ROWS_UNTOUCHED,
                };
                // A put writes into the scope of the inbox principal, also for the admin of a
                // service account. A refused write changes no memory row.
                let memory = match (rpc, ok, t.label) {
                    (Rpc::PutMemory, true, tag) => memory_state(Some((tag, Some(PUT_CONTENT)))),
                    (Rpc::DeleteMemory, true, tag) => memory_state(Some((tag, None))),
                    _ => memory_state(None),
                };
                let timers = match (rpc, ok, t.label) {
                    (Rpc::PauseTimer, true, "I1") => timer_state(Some(("7001", "paused"))),
                    (Rpc::PauseTimer, true, "I2") => timer_state(Some(("7101", "paused"))),
                    (Rpc::ResumeTimer, true, "I1") => timer_state(Some(("7002", "active"))),
                    (Rpc::ResumeTimer, true, "I2") => timer_state(Some(("7102", "active"))),
                    (Rpc::CancelTimer, true, "I1") => timer_state(Some(("7001", "cancelled"))),
                    (Rpc::CancelTimer, true, "I2") => timer_state(Some(("7101", "cancelled"))),
                    _ => timer_state(None),
                };
                let want_effect = format!("{rows}~{memory}~{timers}");
                if wrote != want_effect {
                    failures.push(format!("{}: the rows are {wrote}, expected {want_effect}", describe(rpc, who, t)));
                }
                // No log line of any caller holds a memory content or a memory path.
                for needle in ["SECRET-MEMORY", "path-marker"] {
                    if cell_logs.contains(needle) {
                        failures.push(format!("{}: a log line holds {needle}", describe(rpc, who, t)));
                    }
                }
                // The answer of a refused cell (status message and details) holds no secret and no path.
                if !ok {
                    let text = String::from_utf8_lossy(&bytes);
                    if !text.contains("code:") {
                        failures.push(format!("{}: the refusal bytes are not a status", describe(rpc, who, t)));
                    }
                    for needle in ["SECRET-", "path-marker"] {
                        if text.contains(needle) {
                            failures.push(format!("{}: the refusal holds {needle}", describe(rpc, who, t)));
                        }
                    }
                }
                if MEMORY_RPCS.contains(&rpc) && ok {
                    // The controls of the scans below: the answer of a read holds what it must.
                    let text = String::from_utf8_lossy(&bytes);
                    match rpc {
                        Rpc::ListMemory => {
                            if !text.contains(&memory_path(t.label)) {
                                failures.push(format!("{}: the list does not hold the path", describe(rpc, who, t)));
                            }
                            // No version in a list, also for the owner.
                            if f.all_versions.iter().any(|v| text.contains(v.as_str())) {
                                failures.push(format!("{}: the list holds a version", describe(rpc, who, t)));
                            }
                        }
                        Rpc::GetMemory => {
                            let version = if t.label == "I2" { &versions[1] } else { &versions[0] };
                            if !text.contains(&memory_content(t.label)) || !text.contains(version.as_str()) {
                                failures.push(format!("{}: the read does not hold the content and the version", describe(rpc, who, t)));
                            }
                        }
                        _ => {}
                    }
                }
                if who == Who::Admin && t.label == "I1" && MEMORY_RPCS.contains(&rpc) {
                    admin_person_memory_bytes.extend_from_slice(&bytes);
                }
                // No log line of a cell holds private text, with one exception: the line of a
                // successful decision names the tool (SMA-795 requires it). The exception is
                // asserted too, so the capture is proven live for this very line.
                let own_decision = who == Who::Owner && rpc == Rpc::Decide && ok;
                for seed in [&I1, &I2] {
                    for kind in EVENT_SECRETS.iter().chain(APPROVAL_SECRETS.iter()).chain(TIMER_SECRETS.iter()) {
                        let s = secret(kind, seed);
                        let found = cell_logs.contains(&s);
                        let allowed = own_decision && *kind == "TOOL" && seed.tag == "I1";
                        if found != allowed {
                            failures.push(format!("{}: log text {s}: found {found}, allowed {allowed}", describe(rpc, who, t)));
                        }
                    }
                }
                match who {
                    Who::Owner => owner_bytes.extend_from_slice(&bytes),
                    Who::Admin => admin_bytes.extend_from_slice(&bytes),
                    Who::WrongClient => wrong_client_bytes.extend_from_slice(&bytes),
                    _ => {}
                }
            }
        }
    }
    assert!(failures.is_empty(), "{} of {cells} cells disagree with the spec:\n{}", failures.len(), failures.join("\n"));

    // The scan. The owner sees every secret of the inbox I1, so the scan finds them.
    let owner_text = String::from_utf8_lossy(&owner_bytes).into_owned();
    for kind in EVENT_SECRETS.iter().chain(APPROVAL_SECRETS.iter()).chain(TIMER_SECRETS.iter()) {
        let s = secret(kind, &I1);
        assert!(owner_text.contains(&s), "the scan must find {s} in the answers of the owner");
    }
    // An owner whose client is not an approver client sees the events and gets no approval content, at any RPC.
    // The scan is not empty: the same bytes hold the event secrets of the owner (positive control).
    let wrong_client_text = String::from_utf8_lossy(&wrong_client_bytes).into_owned();
    assert!(wrong_client_text.contains(&secret("SUBJECT", &I1)), "the wrong-client scan must see the event secrets of the owner");
    for seed in [&I1, &I2] {
        for kind in APPROVAL_SECRETS {
            let s = secret(kind, seed);
            assert!(!wrong_client_text.contains(&s), "{s} reached a caller that is not an approver client");
        }
    }
    // The admin sees no secret of a person's inbox, at any RPC.
    let admin_text = String::from_utf8_lossy(&admin_bytes).into_owned();
    for kind in EVENT_SECRETS.iter().chain(APPROVAL_SECRETS.iter()).chain(TIMER_SECRETS.iter()) {
        let s = secret(kind, &I1);
        assert!(!admin_text.contains(&s), "{s} reached the admin");
    }
    // The admin of a service-account inbox gets the owner view, but no approval content.
    for kind in EVENT_SECRETS.iter().chain(TIMER_SECRETS.iter()) {
        let s = secret(kind, &I2);
        assert!(admin_text.contains(&s), "the admin of the service-account inbox must see {s}");
    }
    for kind in APPROVAL_SECRETS {
        let s = secret(kind, &I2);
        assert!(!admin_text.contains(&s), "{s} reached the admin of a service account");
    }
    // The admin of a person's inbox gets the path and the size from the list, and no content and no
    // version from any memory call. The list is the control: the scan sees the path.
    let admin_person_memory = String::from_utf8_lossy(&admin_person_memory_bytes).into_owned();
    assert!(admin_person_memory.contains(&memory_path("I1")), "the scan must see the path in the list of the admin");
    assert!(!admin_person_memory.contains("SECRET-MEMORY"), "a memory content reached the admin of a person's inbox");
    for version in &f.all_versions {
        assert!(!admin_person_memory.contains(version.as_str()), "a version reached the admin of a person's inbox");
    }
    // The owner reads the content of I1, and the admin of the service account reads that of I2.
    assert!(owner_text.contains(&memory_content("I1")), "the owner must read the memory content");
    assert!(admin_text.contains(&memory_content("I2")), "the admin of the service account must read the memory content");
    assert!(!admin_text.contains(&memory_content("I1")), "the memory content of a person reached the admin");
    assert!(
        admin_logs.contains("a memory file was written") && admin_logs.contains("a memory file was deleted"),
        "the admin writes of the service account must write their log lines"
    );
    // Positive control for the capture: the admin replay wrote its log line, with the inbox PRN.
    // The per-cell scan above found no secret in it, so a silent capture cannot hide a leak.
    assert!(admin_logs.contains("an inbox event was replayed"), "the admin replay must write its log line");
    assert!(admin_logs.contains(&inbox_prn(&I1)) && admin_logs.contains(&inbox_prn(&I2)), "the replay lines name the inboxes");
    eprintln!("operator matrix: {cells} cells checked");
}

/// The cells of an outage. IAM refuses the self-query (the introspection still works), and then
/// IAM refuses the introspection. The answer is `Unavailable`, never a shorter list.
#[tokio::test]
async fn an_iam_outage_gives_unavailable_and_never_a_shorter_list() {
    let Some(mut f) = fixture().await else { return };
    let unavailable: (Code, &str) = (Code::Unavailable, "iam-unavailable");
    let t1 = target(&I1);

    // The self-query fails. The owner needs no IAM call. An admin and an unknown inbox need one.
    f.fake.fail_authorizations(true);
    for (rpc, who, t, want) in [
        (Rpc::GetInbox, Who::Owner, &t1, Ok(vec!["Owner"])),
        (Rpc::GetInbox, Who::Admin, &t1, Err(unavailable)),
        (Rpc::GetInbox, Who::Member, &t1, Err(unavailable)),
        (Rpc::GetInbox, Who::Admin, &unknown_inbox(), Err(unavailable)),
        (Rpc::GetInbox, Who::Owner, &unknown_inbox(), Err(unavailable)),
        (Rpc::ListInboxes, Who::Admin, &t1, Err(unavailable)),
        (Rpc::ListInboxes, Who::Member, &t1, Err(unavailable)),
        (Rpc::ListRunsAgent, Who::Admin, &t1, Err(unavailable)),
        (Rpc::ListApprovalsOrg, Who::Admin, &t1, Err(unavailable)),
        (Rpc::ListApprovalsInbox, Who::Admin, &t1, Err(unavailable)),
        (Rpc::Replay, Who::Admin, &t1, Err(unavailable)),
        (Rpc::ListMemory, Who::Admin, &t1, Err(unavailable)),
        (Rpc::GetMemory, Who::Admin, &t1, Err(unavailable)),
        (Rpc::PutMemory, Who::Admin, &t1, Err(unavailable)),
        (Rpc::DeleteMemory, Who::Admin, &t1, Err(unavailable)),
        (Rpc::GetMemory, Who::Member, &t1, Err(unavailable)),
        (Rpc::ListTimers, Who::Admin, &t1, Err(unavailable)),
        (Rpc::PauseTimer, Who::Admin, &t1, Err(unavailable)),
        (Rpc::ResumeTimer, Who::Member, &t1, Err(unavailable)),
        (Rpc::CancelTimer, Who::Admin, &t1, Err(unavailable)),
        // The decision has no self-query: the owner decides, the admin is refused.
        (Rpc::Decide, Who::Admin, &t1, Err(APPROVAL_FORBIDDEN)),
        (Rpc::Decide, Who::Owner, &t1, Ok(vec!["decided"])),
    ] {
        f.restore().await;
        let (seen, _) = f.call(rpc, who, t).await;
        let want_seen: Seen = want.map(|v| v.into_iter().map(str::to_owned).collect()).map_err(|(c, r)| (c, r.to_owned()));
        assert_eq!(seen, want_seen, "authz outage: {}", describe(rpc, who, t));
    }
    f.fake.fail_authorizations(false);

    // The introspection fails. Every RPC, for every credential, gives `Unavailable`.
    f.fake.fail_introspection();
    for rpc in RPCS {
        for who in [Who::Owner, Who::Admin, Who::Member, Who::ApiKey, Who::WrongClient, Who::OwnerOutside] {
            f.restore().await;
            let (seen, _) = f.call(rpc, who, &t1).await;
            assert_eq!(seen, Err((unavailable.0, unavailable.1.to_owned())), "introspection outage: {}", describe(rpc, who, &t1));
            // Check here: the next restore() would delete a wrong write of this cell.
            assert_eq!(f.effects().await, untouched(), "introspection outage wrote a row: {}", describe(rpc, who, &t1));
        }
    }
}

/// A request with a bad field that is not an inbox or an event id.
#[derive(Clone, Copy, Debug)]
enum Bad {
    InboxesOrg,
    InboxesAgent,
    ApprovalsOrg,
    EventsStatus,
}

impl Fixture {
    async fn call_bad(&mut self, bad: Bad, who: Who) -> (Seen, Vec<u8>) {
        let result = match bad {
            Bad::InboxesOrg => self
                .op
                .list_operated_inboxes(req(
                    pb::ListOperatedInboxesRequest {
                        org_prn: "not-a-prn".to_owned(),
                        ..Default::default()
                    },
                    who,
                ))
                .await
                .map(|r| r.into_inner().encode_to_vec()),
            Bad::InboxesAgent => self
                .op
                .list_operated_inboxes(req(
                    pb::ListOperatedInboxesRequest {
                        org_prn: org_prn(),
                        agent_prn: Some("not-a-prn".to_owned()),
                        ..Default::default()
                    },
                    who,
                ))
                .await
                .map(|r| r.into_inner().encode_to_vec()),
            Bad::ApprovalsOrg => self
                .ap
                .list_pending_approvals(req(
                    pb::ListPendingApprovalsRequest {
                        org_prn: "not-a-prn".to_owned(),
                        ..Default::default()
                    },
                    who,
                ))
                .await
                .map(|r| r.into_inner().encode_to_vec()),
            // The status number is not in the enum. The inbox is valid.
            Bad::EventsStatus => self
                .op
                .list_inbox_events(req(
                    pb::ListInboxEventsRequest {
                        inbox_prn: inbox_prn(&I1),
                        status: 99,
                        ..Default::default()
                    },
                    who,
                ))
                .await
                .map(|r| r.into_inner().encode_to_vec()),
        };
        match result {
            Ok(bytes) => (Ok(vec!["ok".to_owned()]), bytes),
            Err(e) => (Err(refusal(&e)), format!("{e:?}").into_bytes()),
        }
    }
}

/// One malformed id with a VALID inbox PRN. A refusal of the inbox PRN could hide that an id is not checked.
#[tokio::test]
async fn a_malformed_event_id_or_approval_id_is_refused_by_itself() {
    let Some(mut f) = fixture().await else { return };
    let good = target(&I1);
    for (rpc, field) in [(Rpc::GetEvent, "event"), (Rpc::Replay, "event"), (Rpc::Decide, "approval")] {
        let mut t = Target { label: "bad id", ..good.clone() };
        match field {
            "event" => t.event = "not-a-uuid".to_owned(),
            _ => t.approval = "not-a-uuid".to_owned(),
        }
        // The owner of the inbox gets InvalidArgument: the id is the only fault.
        let (seen, bytes) = f.call(rpc, Who::Owner, &t).await;
        let (code, _) = seen.expect_err("a bad id is refused");
        assert_eq!(code, Code::InvalidArgument, "{}", describe(rpc, Who::Owner, &t));
        assert!(!String::from_utf8_lossy(&bytes).contains("not-a-uuid"), "the answer repeats the bad id");
        // An API key is refused before the id is read.
        let (seen, bytes) = f.call(rpc, Who::ApiKey, &t).await;
        let refused = if rpc == Rpc::Decide { APPROVAL_FORBIDDEN } else { FORBIDDEN };
        assert_eq!(seen, Err((refused.0, refused.1.to_owned())), "{}", describe(rpc, Who::ApiKey, &t));
        assert!(!String::from_utf8_lossy(&bytes).contains("not-a-uuid"));
    }
    // The same cell with a good id works, so the faults above come from the ids.
    let (seen, _) = f.call(Rpc::GetEvent, Who::Owner, &good).await;
    assert!(seen.is_ok(), "{seen:?}");
}

/// Order of a call: the marker, then the credential, then the refusal of an API key, then the
/// fields. A bad field must not answer before the caller is checked, and no error text holds a
/// value of the caller. An API key gets `forbidden` and never a verdict on the fields.
#[tokio::test]
async fn a_bad_id_does_not_answer_before_the_caller_is_checked() {
    let Some(mut f) = fixture().await else { return };
    let bad = Target {
        inbox: "not-a-prn".to_owned(),
        event: "not-a-uuid".to_owned(),
        approval: "not-a-uuid".to_owned(),
        agent: "not-a-prn".to_owned(),
        path: "not-a-path".to_owned(),
        active_timer: "not-a-uuid".to_owned(),
        paused_timer: "not-a-uuid".to_owned(),
        label: "bad ids",
    };
    let leaks = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        text.contains("not-a-prn") || text.contains("not-a-uuid") || text.contains("not-a-path")
    };
    for rpc in [
        Rpc::GetInbox,
        Rpc::ListEvents,
        Rpc::GetEvent,
        Rpc::Replay,
        Rpc::ListRunsInbox,
        Rpc::ListRunsAgent,
        Rpc::ListApprovalsInbox,
        Rpc::Decide,
        Rpc::ListMemory,
        Rpc::GetMemory,
        Rpc::PutMemory,
        Rpc::DeleteMemory,
        Rpc::ListTimers,
        Rpc::PauseTimer,
        Rpc::ResumeTimer,
        Rpc::CancelTimer,
    ] {
        let refused = if rpc == Rpc::Decide { APPROVAL_FORBIDDEN } else { FORBIDDEN };
        for (who, want) in [(Who::NoCredential, UNAUTHENTICATED), (Who::Marked, refused), (Who::MarkedAnonymous, refused), (Who::ApiKey, refused)] {
            let (seen, bytes) = f.call(rpc, who, &bad).await;
            assert_eq!(seen, Err((want.0, want.1.to_owned())), "{}", describe(rpc, who, &bad));
            assert!(!leaks(&bytes), "the answer repeats a value of the caller");
        }
        // A checked caller learns that the id is malformed, with no copy of it.
        let (seen, bytes) = f.call(rpc, Who::Owner, &bad).await;
        let (code, _) = seen.expect_err("a bad id is refused");
        assert_eq!(code, Code::InvalidArgument, "{}", describe(rpc, Who::Owner, &bad));
        assert!(!leaks(&bytes), "the answer repeats a value of the caller: {}", String::from_utf8_lossy(&bytes));
    }
    // A bad PATH with a valid inbox. The access decision comes first: an admin of a person's inbox
    // gets `forbidden` and learns nothing about the path. The owner learns that it is not valid.
    let bad_path = Target {
        path: "not-a-path".to_owned(),
        label: "bad path",
        ..target(&I1)
    };
    for rpc in [Rpc::GetMemory, Rpc::PutMemory, Rpc::DeleteMemory] {
        for who in [Who::Admin, Who::Member, Who::Foreign, Who::ApiKey, Who::Marked, Who::NoCredential] {
            let (seen, bytes) = f.call(rpc, who, &bad_path).await;
            let want = if who == Who::NoCredential { UNAUTHENTICATED } else { FORBIDDEN };
            assert_eq!(seen, Err((want.0, want.1.to_owned())), "{}", describe(rpc, who, &bad_path));
            assert!(!leaks(&bytes), "the answer repeats a value of the caller");
        }
        let (seen, bytes) = f.call(rpc, Who::Owner, &bad_path).await;
        assert_eq!(seen.expect_err("a bad path is refused").0, Code::InvalidArgument, "{}", describe(rpc, Who::Owner, &bad_path));
        assert!(!leaks(&bytes), "the answer repeats a value of the caller");
    }
    // The admin of a service account is checked the same way, and then the path.
    let (seen, bytes) = f
        .call(
            Rpc::GetMemory,
            Who::Admin,
            &Target {
                path: "not-a-path".to_owned(),
                label: "I2",
                ..target(&I2)
            },
        )
        .await;
    assert_eq!(seen.expect_err("a bad path is refused").0, Code::InvalidArgument);
    assert!(!leaks(&bytes));
    // The other bad fields: the PRN of an org, the PRN of an agent, and a status number.
    for bad in [Bad::InboxesOrg, Bad::InboxesAgent, Bad::ApprovalsOrg, Bad::EventsStatus] {
        for (who, want) in [
            (Who::NoCredential, UNAUTHENTICATED),
            (Who::Marked, FORBIDDEN),
            (Who::MarkedAnonymous, FORBIDDEN),
            (Who::ApiKey, FORBIDDEN),
        ] {
            let (seen, bytes) = f.call_bad(bad, who).await;
            assert_eq!(seen, Err((want.0, want.1.to_owned())), "{bad:?} / {who:?}");
            assert!(!leaks(&bytes), "the answer repeats a value of the caller");
        }
        let (seen, bytes) = f.call_bad(bad, Who::Owner).await;
        assert_eq!(seen.expect_err("a bad field is refused").0, Code::InvalidArgument, "{bad:?}");
        assert!(!leaks(&bytes), "the answer repeats a value of the caller");
    }
}

/// The three forms of `expected` in a put. `must_not_exist = false` and an absent `expected` are
/// not an expectation, so they are refused after the access check. `must_not_exist = true` is
/// `Absent`: it fails for a file that exists, and it creates a new one.
#[tokio::test]
async fn the_expectation_of_a_put_maps_to_the_right_check() {
    use pb::put_memory_file_request::Expected as Wire;

    let Some(mut f) = fixture().await else { return };
    let t = target(&I1);
    for (who, expected, want) in [
        (Who::Owner, None, (Code::InvalidArgument, "invalid-agent-field")),
        (Who::Owner, Some(Wire::MustNotExist(false)), (Code::InvalidArgument, "invalid-agent-field")),
        // The access decision comes first: a plain admin never learns that the field is invalid.
        (Who::Admin, None, FORBIDDEN),
        (Who::Admin, Some(Wire::MustNotExist(false)), FORBIDDEN),
        (Who::Owner, Some(Wire::MustNotExist(true)), (Code::Aborted, "memory-conflict")),
    ] {
        f.restore().await;
        let result =
            f.op.put_memory_file(req(
                pb::PutMemoryFileRequest {
                    inbox_prn: t.inbox.clone(),
                    path: t.path.clone(),
                    content: PUT_CONTENT.to_owned(),
                    expected,
                },
                who,
            ))
            .await;
        let status = result.expect_err("the put is refused");
        assert_eq!(refusal(&status), (want.0, want.1.to_owned()), "{who:?}");
        assert_eq!(f.effects().await, untouched(), "a refused put wrote a row");
    }
    // A new path with `must_not_exist = true` creates the file.
    f.restore().await;
    f.op.put_memory_file(req(
        pb::PutMemoryFileRequest {
            inbox_prn: t.inbox.clone(),
            path: "/notes/created.md".to_owned(),
            content: PUT_CONTENT.to_owned(),
            expected: Some(Wire::MustNotExist(true)),
        },
        Who::Owner,
    ))
    .await
    .expect("create a new file");
    let created = text(&f.db, "SELECT content AS v FROM memory_file WHERE path = '/notes/created.md'").await;
    assert_eq!(created, PUT_CONTENT);
}

/// The numbers of a memory answer cross the wire as the store and the config gave them: the size
/// of the file, the run flag and the largest file. The run flag is tested in both states and the
/// owner and the admin of a service account both read, so a constant in the mapping fails.
#[tokio::test]
async fn the_size_the_run_flag_and_the_limit_cross_the_wire() {
    let Some(mut f) = fixture().await else { return };
    for (who, seed) in [(Who::Owner, &I1), (Who::Admin, &I2)] {
        let t = target(seed);
        for active in [false, true, false] {
            f.restore().await;
            // A running run has no report and no end time (a check of the table).
            let sql = if active {
                "UPDATE run SET status = 'running', report = NULL, finished_at = NULL WHERE id = $1"
            } else {
                "UPDATE run SET status = 'completed', report = 'message', finished_at = now() WHERE id = $1"
            };
            exec(&f.db, sql, [seed.run.into()]).await;
            let list =
                f.op.list_memory_files(req(pb::ListMemoryFilesRequest { inbox_prn: t.inbox.clone() }, who))
                    .await
                    .expect("list")
                    .into_inner();
            assert_eq!(list.files.len(), 1);
            assert_eq!(list.files[0].path, memory_path(seed.tag));
            assert_eq!(list.files[0].size_bytes, memory_content(seed.tag).len() as u64, "{seed_tag} list size", seed_tag = seed.tag);
            assert_eq!(list.run_active, active, "list run flag, {}", seed.tag);
            assert_eq!(list.max_file_bytes, host_caps().max_file_bytes);
            let get =
                f.op.get_memory_file(req(
                    pb::GetMemoryFileRequest {
                        inbox_prn: t.inbox.clone(),
                        path: t.path.clone(),
                    },
                    who,
                ))
                .await
                .expect("get")
                .into_inner();
            assert_eq!(get.path, t.path);
            assert_eq!(get.content, memory_content(seed.tag));
            assert_eq!(get.run_active, active, "get run flag, {}", seed.tag);
            assert_eq!(get.max_file_bytes, host_caps().max_file_bytes);
        }
    }
    // A longer file has a larger size: the size is not a constant of the mapping.
    f.restore().await;
    f.op.put_memory_file(req(
        pb::PutMemoryFileRequest {
            inbox_prn: inbox_prn(&I1),
            path: memory_path("I1"),
            content: "x".repeat(1234),
            expected: Some(pb::put_memory_file_request::Expected::Version(f.versions[0].clone())),
        },
        Who::Owner,
    ))
    .await
    .expect("put");
    let list =
        f.op.list_memory_files(req(pb::ListMemoryFilesRequest { inbox_prn: inbox_prn(&I1) }, Who::Owner))
            .await
            .expect("list")
            .into_inner();
    assert_eq!(list.files[0].size_bytes, 1234);
}

/// An empty version is not a version. The owner gets `invalid-agent-field`, a plain admin gets
/// `forbidden` first, and nothing is written.
#[tokio::test]
async fn an_empty_version_is_refused_after_the_access_check() {
    let Some(mut f) = fixture().await else { return };
    let t = target(&I1);
    for (who, want) in [(Who::Owner, (Code::InvalidArgument, "invalid-agent-field")), (Who::Admin, FORBIDDEN)] {
        f.restore().await;
        let put =
            f.op.put_memory_file(req(
                pb::PutMemoryFileRequest {
                    inbox_prn: t.inbox.clone(),
                    path: t.path.clone(),
                    content: PUT_CONTENT.to_owned(),
                    expected: Some(pb::put_memory_file_request::Expected::Version(String::new())),
                },
                who,
            ))
            .await
            .expect_err("an empty version is refused");
        assert_eq!(refusal(&put), (want.0, want.1.to_owned()), "put as {who:?}");
        assert_eq!(f.effects().await, untouched(), "a refused put wrote a row");
    }
    f.restore().await;
    let delete =
        f.op.delete_memory_file(req(
            pb::DeleteMemoryFileRequest {
                inbox_prn: t.inbox.clone(),
                path: t.path.clone(),
                version: String::new(),
            },
            Who::Owner,
        ))
        .await
        .expect_err("an empty version is refused");
    assert_eq!(refusal(&delete), (Code::InvalidArgument, "invalid-agent-field".to_owned()));
    assert_eq!(f.effects().await, untouched(), "a refused delete wrote a row");
}

/// One malformed timer id with a VALID inbox PRN. The owner learns that the id is malformed, with
/// no copy of it. An API key gets `forbidden` before the id is read. A UUID in upper case parses.
#[tokio::test]
async fn a_malformed_timer_id_is_refused_by_itself() {
    let Some(mut f) = fixture().await else { return };
    let good = target(&I1);
    for rpc in TIMER_WRITES {
        let bad = Target {
            active_timer: "not-a-uuid".to_owned(),
            paused_timer: "not-a-uuid".to_owned(),
            label: "bad id",
            ..good.clone()
        };
        let (seen, bytes) = f.call(rpc, Who::Owner, &bad).await;
        let (code, _) = seen.expect_err("a bad id is refused");
        assert_eq!(code, Code::InvalidArgument, "{}", describe(rpc, Who::Owner, &bad));
        assert!(!String::from_utf8_lossy(&bytes).contains("not-a-uuid"), "the answer repeats the bad id");
        let (seen, bytes) = f.call(rpc, Who::ApiKey, &bad).await;
        assert_eq!(seen, Err((FORBIDDEN.0, FORBIDDEN.1.to_owned())), "{}", describe(rpc, Who::ApiKey, &bad));
        assert!(!String::from_utf8_lossy(&bytes).contains("not-a-uuid"));
        assert_eq!(f.effects().await, untouched(), "a refused write wrote a row: {rpc:?}");
    }
    // The same cell with a good id, in upper case, works. The id holds the letters a to f, so the
    // upper case text differs from the stored text.
    f.restore().await;
    let lettered = Uuid::from_u128(0xabcd_ef00_7abc);
    exec(
        &f.db,
        "INSERT INTO timer (id, inbox_id, kind, origin, status, note, scheduled_at, next_fire_at) \
         VALUES ($1, $2, 'follow_up', 'agent', 'active', 'lettered note', date_trunc('second', now()), date_trunc('second', now() + interval '1 day'))",
        [lettered.into(), I1.inbox.into()],
    )
    .await;
    let upper_id = lettered.to_string().to_uppercase();
    assert_ne!(upper_id, lettered.to_string(), "the upper case id must differ from the stored id");
    let upper = Target {
        active_timer: upper_id,
        ..good.clone()
    };
    let (seen, _) = f.call(Rpc::PauseTimer, Who::Owner, &upper).await;
    assert_eq!(seen, Ok(vec!["changed".to_owned()]));
    let status = text(&f.db, &format!("SELECT status AS v FROM timer WHERE id = '{lettered}'")).await;
    assert_eq!(status, "paused", "the pause changed the timer of the upper case id");
}

/// A write on a timer that is not in a status that allows it gives `timer-not-active`, and the
/// row stays as it is.
#[tokio::test]
async fn a_write_on_a_done_timer_is_timer_not_active() {
    let Some(mut f) = fixture().await else { return };
    let t = target(&I1);
    exec(&f.db, "UPDATE timer SET status = 'done' WHERE id = $1", [I1.active_timer.into()]).await;
    for rpc in [Rpc::PauseTimer, Rpc::CancelTimer] {
        let (seen, bytes) = f.call(rpc, Who::Owner, &t).await;
        assert_eq!(seen, Err((Code::FailedPrecondition, "timer-not-active".to_owned())), "{rpc:?}");
        let text = String::from_utf8_lossy(&bytes);
        assert!(!TIMER_SECRETS.iter().any(|k| text.contains(&secret(k, &I1))), "the refusal holds a private text");
    }
    let status = text(&f.db, &format!("SELECT status AS v FROM timer WHERE id = '{}'", I1.active_timer)).await;
    assert_eq!(status, "done");
}

/// The list: the default filter is live, the filter `failed` shows the failed row with its
/// failure text for the owner and without it for an admin of a person's inbox, a page of one row
/// has a token, and the fields of a row cross the wire.
#[tokio::test]
async fn the_timer_list_filters_pages_and_hides_private_fields() {
    let Some(mut f) = fixture().await else { return };
    let t = target(&I1);
    let list = |filter: pb::TimerListFilter, size: u32, token: String| pb::ListTimersRequest {
        inbox_prn: t.inbox.clone(),
        filter: filter.into(),
        page_size: size,
        page_token: token,
    };
    let ids = |r: &pb::ListTimersResponse| r.timers.iter().map(|x| x.timer_id.clone()).collect::<Vec<_>>();

    let live =
        f.op.list_timers(req(list(pb::TimerListFilter::Unspecified, 0, String::new()), Who::Owner))
            .await
            .expect("live")
            .into_inner();
    assert_eq!(ids(&live), vec![I1.active_timer.to_string(), I1.paused_timer.to_string()], "the default is live, newest first");
    let active = &live.timers[0];
    assert_eq!(active.status(), pb::TimerStatus::Active);
    assert_eq!(active.kind(), pb::TimerKind::FollowUp);
    assert_eq!(active.note.as_deref(), Some(secret("timer-note", &I1).as_str()));
    assert!(active.cron.is_none() && active.tz.is_none() && active.last_fired_at.is_none());
    assert!(active.created_at.is_some() && active.scheduled_at.is_some() && active.next_fire_at.is_some());
    assert_eq!(live.timers[1].status(), pb::TimerStatus::Paused);

    let failed =
        f.op.list_timers(req(list(pb::TimerListFilter::Failed, 0, String::new()), Who::Owner))
            .await
            .expect("failed")
            .into_inner();
    assert_eq!(ids(&failed), vec![I1.failed_timer.to_string()]);
    assert_eq!(failed.timers[0].status(), pb::TimerStatus::Failed);
    assert_eq!(failed.timers[0].failure.as_deref(), Some(secret("timer-failure", &I1).as_str()));

    let admin =
        f.op.list_timers(req(list(pb::TimerListFilter::Failed, 0, String::new()), Who::Admin))
            .await
            .expect("admin")
            .into_inner();
    assert_eq!(ids(&admin), vec![I1.failed_timer.to_string()]);
    assert!(admin.timers[0].note.is_none() && admin.timers[0].failure.is_none());
    assert_eq!(admin.access(), pb::InboxAccess::Admin);

    let first = f.op.list_timers(req(list(pb::TimerListFilter::Live, 1, String::new()), Who::Owner)).await.expect("page 1").into_inner();
    assert_eq!(ids(&first), vec![I1.active_timer.to_string()]);
    assert!(!first.next_page_token.is_empty());
    let second =
        f.op.list_timers(req(list(pb::TimerListFilter::Live, 1, first.next_page_token), Who::Owner))
            .await
            .expect("page 2")
            .into_inner();
    assert_eq!(ids(&second), vec![I1.paused_timer.to_string()]);
    assert!(second.next_page_token.is_empty());
}

/// A schedule row crosses the wire with its kind, cron, zone and last fire time. A filter number
/// that the enum does not know is `invalid-argument`. A resume of an active timer gives
/// `timer-not-active`, and the row stays as it is.
#[tokio::test]
async fn a_schedule_a_bad_filter_and_a_resume_of_an_active_timer() {
    let Some(mut f) = fixture().await else { return };
    let t = target(&I1);
    let schedule = Uuid::from_u128(0x7004);
    exec(
        &f.db,
        "INSERT INTO timer (id, inbox_id, kind, origin, status, note, cron, tz, next_slot, next_slot_second, scheduled_at, next_fire_at, last_fired_at, fire_count, created_at) \
         VALUES ($1, $2, 'schedule', 'agent', 'active', 'schedule note', '30 7 * * 1', 'Europe/Berlin', '2030-01-07T07:30:00'::timestamp, false, \
                 date_trunc('second', now()), date_trunc('second', now() + interval '1 day'), date_trunc('second', now() - interval '1 day'), 1, now())",
        [schedule.into(), I1.inbox.into()],
    )
    .await;
    let live =
        f.op.list_timers(req(
            pb::ListTimersRequest {
                inbox_prn: t.inbox.clone(),
                filter: pb::TimerListFilter::Live.into(),
                page_size: 0,
                page_token: String::new(),
            },
            Who::Owner,
        ))
        .await
        .expect("live")
        .into_inner();
    let row = live.timers.iter().find(|r| r.timer_id == schedule.to_string()).expect("the schedule row is listed");
    assert_eq!((row.kind(), row.status()), (pb::TimerKind::Schedule, pb::TimerStatus::Active));
    assert_eq!((row.cron.as_deref(), row.tz.as_deref()), (Some("30 7 * * 1"), Some("Europe/Berlin")));
    assert!(row.last_fired_at.is_some(), "the last fire time crosses the wire: {row:?}");
    assert_eq!(row.fire_count, 1);

    let bad =
        f.op.list_timers(req(
            pb::ListTimersRequest {
                inbox_prn: t.inbox.clone(),
                filter: 99,
                page_size: 0,
                page_token: String::new(),
            },
            Who::Owner,
        ))
        .await
        .expect_err("an unknown filter is refused");
    assert_eq!(bad.code(), Code::InvalidArgument, "{bad:?}");

    let active = Target {
        paused_timer: I1.active_timer.to_string(),
        label: "resume of an active timer",
        ..t.clone()
    };
    let (seen, _) = f.call(Rpc::ResumeTimer, Who::Owner, &active).await;
    assert_eq!(seen, Err((Code::FailedPrecondition, "timer-not-active".to_owned())));
    let status = text(&f.db, &format!("SELECT status AS v FROM timer WHERE id = '{}'", I1.active_timer)).await;
    assert_eq!(status, "active");
}
