// SPDX-License-Identifier: Apache-2.0

//! The approval queue against a real Postgres (SMA-799 Task 6): the list of the open approvals
//! and the decision by the row id. The tests cover the SQL: the order and the cursor with equal
//! and near times, the expiry by the clock of the statement, the archived agent, and the inbox
//! bind of `load_in` and `decide`.

mod support;

use std::sync::Arc;

use paigasus_agent_host::adapters::approvals::token::TokenKeys;
use paigasus_agent_host::adapters::iam::CallerCredential;
use paigasus_agent_host::adapters::persistence::approval_store::{PgApprovalStore, list_pending_sql};
use paigasus_agent_host::application::agents::AdminError;
use paigasus_agent_host::application::approvals::{ApprovalDesk, ApprovalHidden, ApprovalStore, ApprovalView, DecideResult, PendingError, ReplyError};
use paigasus_agent_host::application::auth::{Caller, CallerKind};
use paigasus_agent_host_core::deferral::Decision;
use paigasus_agent_host_core::ids::{InboxId, PendingCallId, PrincipalId};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use support::approvals::{KEY, ORG, OTHER_USER, OTHER_USER_TOKEN, OWNER, OWNER_TOKEN, fake_iam, principal_prn};
use support::fake_iam::{APPROVER_CLIENT, FAKE_ISSUER};
use support::inbox::{insert_inbox, migrated_postgres};
use support::scalar_i64;
use uuid::Uuid;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// The inbox `n` of the org. Its agent is `0xc000 + n`.
fn inbox(n: u128) -> InboxId {
    InboxId::new(ORG, u(0x2000 + n))
}

fn approval(n: u128) -> PendingCallId {
    PendingCallId::from_uuid(u(0x1000 + n))
}

struct Setup {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    _iam: tokio::task::JoinHandle<()>,
    url: String,
    db: DatabaseConnection,
    desk: ApprovalDesk,
    store: PgApprovalStore,
}

async fn exec(db: &DatabaseConnection, sql: &str, values: impl IntoIterator<Item = sea_orm::Value>) {
    db.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values))
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// An inbox of `principal` with its own agent, and its thread and run.
async fn add_inbox(db: &DatabaseConnection, n: u128, principal: Uuid) {
    insert_inbox(db, ORG, inbox(n).uuid(), u(0xc000 + n), principal).await;
    exec(db, "INSERT INTO thread (id, inbox_id) VALUES ($1, $2)", [u(0x3000 + n).into(), inbox(n).uuid().into()]).await;
    exec(
        db,
        "INSERT INTO run (id, inbox_id, thread_id, lease_token, status) VALUES ($1, $2, $3, 1, 'deferred')",
        [u(0x4000 + n).into(), inbox(n).uuid().into(), u(0x3000 + n).into()],
    )
    .await;
}

/// An open approval `n` in inbox `inbox_n`. `expires_us` is in epoch microseconds.
async fn add_approval(db: &DatabaseConnection, n: u128, inbox_n: u128, expires_us: i64) {
    exec(
        db,
        "INSERT INTO pending_tool_call (id, inbox_id, thread_id, run_id, deferral_id, call_id, tool, handoff_path, prompt, display_args, display_truncated, \
         args_hash, token_nonce, state, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 'send_mail', '{}', 'PROMPT-SECRET', 'ARGS-SECRET', false, $7, $8, 'open', \
         'epoch'::timestamptz + $9::bigint * interval '1 microsecond')",
        [
            approval(n).uuid().into(),
            inbox(inbox_n).uuid().into(),
            u(0x3000 + inbox_n).into(),
            u(0x4000 + inbox_n).into(),
            format!("def-{n}").into(),
            format!("call_{n}").into(),
            vec![1u8; 32].into(),
            vec![2u8; 16].into(),
            expires_us.into(),
        ],
    )
    .await;
}

/// Now in epoch microseconds, cut to whole seconds: the column holds whole seconds only.
fn now_us() -> i64 {
    jiff::Timestamp::now().as_second() * 1_000_000
}

const SECOND_US: i64 = 1_000_000;
const DAY_US: i64 = 86_400 * SECOND_US;

async fn setup() -> Option<Setup> {
    let (node, url, db) = migrated_postgres().await?;
    add_inbox(&db, 1, OWNER).await;
    add_inbox(&db, 2, OTHER_USER).await;
    let (_fake, iam, task) = fake_iam().await;
    let desk = ApprovalDesk::new(
        Arc::new(PgApprovalStore::new(db.clone())),
        Arc::new(TokenKeys::from_bytes(KEY, None)),
        iam,
        support::approvals::approver_clients(),
    );
    Some(Setup {
        _node: node,
        _iam: task,
        url,
        store: PgApprovalStore::new(db.clone()),
        db,
        desk,
    })
}

fn oidc(principal: Uuid, client: &str) -> Caller {
    Caller {
        principal: PrincipalId::from_uuid(principal),
        credential: CallerCredential::Bearer("t".to_owned()),
        kind: CallerKind::Oidc {
            member_orgs: vec![ORG],
            issuer: FAKE_ISSUER.to_owned(),
            authorized_party: Some(client.to_owned()),
        },
    }
}

impl Setup {
    async fn state(&self, n: u128) -> String {
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT state || '/' || coalesce(decision, '-') AS v FROM pending_tool_call WHERE id = $1",
                [approval(n).uuid().into()],
            ))
            .await
            .unwrap()
            .unwrap();
        row.try_get("", "v").unwrap()
    }

    async fn events(&self) -> i64 {
        scalar_i64(&self.db, "SELECT count(*) AS n FROM inbox_event WHERE source = 'urn:paigasus:agents:approval'").await
    }

    /// The ids of the whole list for the owner, `size` rows a page.
    async fn ids(&self, caller: &Caller, size: u32, inbox: Option<&InboxId>) -> Vec<u128> {
        let mut seen = Vec::new();
        let mut token = String::new();
        loop {
            let (views, next) = self.desk.list_pending(caller, ORG, inbox, size, &token).await.expect("list");
            seen.extend(views.iter().map(|v| v.id.uuid().as_u128() - 0x1000));
            match next {
                Some(t) => token = t,
                None => return seen,
            }
        }
    }
}

#[tokio::test]
async fn the_owner_decides_by_the_row_id_and_a_repeat_is_a_success() {
    let Some(s) = setup().await else { return };
    add_approval(&s.db, 1, 1, now_us() + DAY_US).await;
    let view = decide(&s.desk, Some(OWNER_TOKEN), &inbox(1), approval(1), Some(Decision::Approve), false).await.expect("decided");
    assert_eq!(view.decision, Some(Decision::Approve));
    assert_eq!(s.state(1).await, "decided/approve");
    assert_eq!(s.events().await, 1);
    let decided_by: String =
        s.db.query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT decided_by AS v FROM pending_tool_call WHERE id = $1",
            [approval(1).uuid().into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "v")
        .unwrap();
    assert_eq!(decided_by, principal_prn(OWNER));
    decide(&s.desk, Some(OWNER_TOKEN), &inbox(1), approval(1), Some(Decision::Approve), false).await.expect("a repeat");
    assert_eq!(s.events().await, 1);
    let e = decide(&s.desk, Some(OWNER_TOKEN), &inbox(1), approval(1), Some(Decision::Deny), false).await.unwrap_err();
    assert_eq!(e, ReplyError::Closed);
    assert_eq!(s.state(1).await, "decided/approve");
}

#[tokio::test]
async fn the_refusals_by_the_row_id_in_postgres() {
    let Some(s) = setup().await else { return };
    add_approval(&s.db, 1, 1, now_us() + DAY_US).await;
    add_approval(&s.db, 2, 2, now_us() + DAY_US).await;
    add_approval(&s.db, 3, 1, now_us() - 10 * SECOND_US).await;
    // Another caller, an unknown inbox: forbidden.
    let e = decide(&s.desk, Some(OTHER_USER_TOKEN), &inbox(1), approval(1), Some(Decision::Approve), false).await.unwrap_err();
    assert_eq!(e, ReplyError::Forbidden);
    let e = decide(&s.desk, Some(OWNER_TOKEN), &inbox(9), approval(1), Some(Decision::Approve), false).await.unwrap_err();
    assert_eq!(e, ReplyError::Forbidden);
    // The id of another inbox is not found for the owner of the named inbox.
    let e = decide(&s.desk, Some(OWNER_TOKEN), &inbox(1), approval(2), Some(Decision::Approve), false).await.unwrap_err();
    assert_eq!(e, ReplyError::NotFound);
    // Expired.
    let e = decide(&s.desk, Some(OWNER_TOKEN), &inbox(1), approval(3), Some(Decision::Approve), false).await.unwrap_err();
    assert_eq!(e, ReplyError::Expired);
    // An archived agent.
    exec(&s.db, "UPDATE agent SET archived_at = now() WHERE id = $1", [u(0xc001).into()]).await;
    let e = decide(&s.desk, Some(OWNER_TOKEN), &inbox(1), approval(1), Some(Decision::Approve), false).await.unwrap_err();
    assert_eq!(e, ReplyError::Closed);
    // A marked request.
    let e = decide(&s.desk, Some(OWNER_TOKEN), &inbox(1), approval(1), Some(Decision::Approve), true).await.unwrap_err();
    assert_eq!(e, ReplyError::Forbidden);
    assert_eq!(s.state(1).await, "open/-");
    assert_eq!(s.state(2).await, "open/-");
    assert_eq!(s.events().await, 0);
}

#[tokio::test]
async fn load_in_and_decide_bind_the_inbox() {
    let Some(s) = setup().await else { return };
    add_approval(&s.db, 1, 1, now_us() + DAY_US).await;
    assert!(s.store.load_in(&inbox(1), approval(1)).await.unwrap().is_some());
    assert!(s.store.load_in(&inbox(2), approval(1)).await.unwrap().is_none(), "the row of another inbox");
    assert!(s.store.load_in(&InboxId::new(u(0xa9), inbox(1).uuid()), approval(1)).await.unwrap().is_none(), "the org binds too");
    // A decision that names another inbox changes nothing, and it is an error and not a decision.
    let result = s.store.decide(&inbox(2), approval(1), Decision::Approve, &principal_prn(OTHER_USER)).await;
    assert!(result.is_err(), "{result:?}");
    assert_eq!(s.state(1).await, "open/-");
    assert_eq!(s.events().await, 0);
    let ok = s.store.decide(&inbox(1), approval(1), Decision::Approve, &principal_prn(OWNER)).await.unwrap();
    assert!(matches!(ok, DecideResult::Recorded(_)));
    assert_eq!(s.events().await, 1);
    assert!(s.store.inbox_principal(&inbox(9)).await.unwrap().is_none());
    assert_eq!(s.store.inbox_principal(&inbox(1)).await.unwrap().unwrap().uuid(), OWNER);
}

#[tokio::test]
async fn the_list_is_ordered_by_expiry_then_id_and_the_cursor_loses_no_row() {
    let Some(s) = setup().await else { return };
    let base = now_us() + DAY_US;
    // Two rows with the same time, two rows one second apart, and one later row. The ids do not
    // follow the order of the times.
    add_approval(&s.db, 5, 1, base).await;
    add_approval(&s.db, 3, 1, base).await;
    add_approval(&s.db, 9, 1, base + SECOND_US).await;
    add_approval(&s.db, 1, 1, base + 2 * SECOND_US).await;
    add_approval(&s.db, 7, 1, base + 60 * SECOND_US).await;
    let owner = oidc(OWNER, APPROVER_CLIENT);
    let want = vec![3, 5, 9, 1, 7];
    for size in [1, 2, 3, 5, 100] {
        assert_eq!(s.ids(&owner, size, None).await, want, "page size {size}");
        assert_eq!(s.ids(&owner, size, Some(&inbox(1))).await, want, "page size {size}, one inbox");
    }
}

#[tokio::test]
async fn an_expired_row_and_an_archived_agent_are_not_in_the_list() {
    let Some(s) = setup().await else { return };
    add_approval(&s.db, 1, 1, now_us() + DAY_US).await;
    add_approval(&s.db, 2, 1, now_us() - 10 * SECOND_US).await;
    add_approval(&s.db, 3, 2, now_us() + DAY_US).await;
    let owner = oidc(OWNER, APPROVER_CLIENT);
    assert_eq!(s.ids(&owner, 10, None).await, vec![1, 3]);
    exec(&s.db, "UPDATE agent SET archived_at = now() WHERE id = $1", [u(0xc002).into()]).await;
    assert_eq!(s.ids(&owner, 10, None).await, vec![1]);
    // A decided row is not open.
    decide(&s.desk, Some(OWNER_TOKEN), &inbox(1), approval(1), Some(Decision::Deny), false).await.unwrap();
    assert!(s.ids(&owner, 10, None).await.is_empty());
}

#[tokio::test]
async fn the_list_gives_the_approval_to_the_owner_only() {
    let Some(s) = setup().await else { return };
    add_approval(&s.db, 1, 1, now_us() + DAY_US).await;
    add_approval(&s.db, 2, 2, now_us() + 2 * DAY_US).await;
    // The fake IAM grants every action, so every caller is an admin of the org.
    let (views, _) = s.desk.list_pending(&oidc(OWNER, APPROVER_CLIENT), ORG, None, 10, "").await.unwrap();
    assert_eq!(views.len(), 2);
    assert_eq!(views[0].hidden, None);
    assert_eq!(views[0].approval.as_ref().map(|a| a.prompt.as_str()), Some("PROMPT-SECRET"));
    assert_eq!(views[1].hidden, Some(ApprovalHidden::NotOwner));
    assert!(views[1].approval.is_none());
    let (views, _) = s.desk.list_pending(&oidc(OWNER, "paigasus-cli"), ORG, None, 10, "").await.unwrap();
    assert_eq!(views[0].hidden, Some(ApprovalHidden::ApproverClientRequired));
    assert!(views.iter().all(|v| v.approval.is_none()));
    // The text of a view does not hold the private fields.
    let text = format!("{views:?}");
    assert!(!text.contains("PROMPT-SECRET") && !text.contains("ARGS-SECRET"), "{text}");
    // The inbox of another org is an unknown inbox.
    let e = s.desk.list_pending(&oidc(OWNER, APPROVER_CLIENT), u(0xa9), Some(&inbox(1)), 10, "").await.unwrap_err();
    assert_eq!(e, AdminError::Forbidden);
}

#[tokio::test]
async fn load_batch_binds_each_id_to_its_own_inbox() {
    let Some(s) = setup().await else { return };
    add_approval(&s.db, 1, 1, now_us() + DAY_US).await;
    add_approval(&s.db, 2, 2, now_us() + DAY_US).await;
    let ids = |rows: Vec<paigasus_agent_host::application::approvals::StoredApproval>| {
        let mut ids: Vec<u128> = rows.iter().map(|r| r.row.id.uuid().as_u128() - 0x1000).collect();
        ids.sort_unstable();
        ids
    };
    let both = s.store.load_batch(ORG, &[(inbox(1), approval(1)), (inbox(2), approval(2))]).await.unwrap();
    assert_eq!(ids(both), vec![1, 2]);
    // The id of a row and the inbox of another row: no row. Both ids and both inboxes are in the
    // page, so only a bind of the pair keeps the two rows apart.
    let mixed = s.store.load_batch(ORG, &[(inbox(2), approval(1)), (inbox(1), approval(2))]).await.unwrap();
    assert!(mixed.is_empty(), "{}", mixed.len());
    let one_wrong = s.store.load_batch(ORG, &[(inbox(1), approval(1)), (inbox(1), approval(2))]).await.unwrap();
    assert_eq!(ids(one_wrong), vec![1]);
    // Another org gives no row.
    assert!(s.store.load_batch(u(0xa9), &[(inbox(1), approval(1))]).await.unwrap().is_empty());
}

/// The plan of the list query with a sequence scan off, for the org list and for one inbox.
/// The plan lines go to stderr, so a report can quote them.
#[tokio::test]
async fn the_list_query_uses_an_index_of_pending_tool_call() {
    let Some(s) = setup().await else { return };
    for n in 1..=6 {
        add_approval(&s.db, n, 1 + (n % 2), now_us() + DAY_US + i64::try_from(n).unwrap() * SECOND_US).await;
    }
    let pinned = support::connect_pinned(&s.url).await;
    pinned.execute_unprepared("ANALYZE").await.expect("analyze");
    pinned.execute_unprepared("SET enable_seqscan = off").await.expect("set");
    let plan = |sql: String, types: &'static str, call: String| {
        let pinned = pinned.clone();
        async move {
            pinned.execute_unprepared("DEALLOCATE ALL").await.expect("deallocate");
            pinned.execute_unprepared(&format!("PREPARE q({types}) AS {sql}")).await.expect("prepare");
            let rows = pinned
                .query_all_raw(Statement::from_string(DatabaseBackend::Postgres, format!("EXPLAIN EXECUTE q({call})")))
                .await
                .expect("explain");
            rows.iter().map(|r| r.try_get::<String>("", "QUERY PLAN").expect("plan line")).collect::<Vec<_>>().join("\n")
        }
    };
    let (org, one) = (ORG, inbox(1).uuid());
    let cursor = format!("{}, '{}'", now_us() + DAY_US, u(0x1001));
    let cases = [
        (
            "org list, first page",
            plan(list_pending_sql(false), "uuid, uuid, uuid, bigint", format!("'{org}', NULL, NULL, 10")).await,
        ),
        (
            "one inbox, first page",
            plan(list_pending_sql(false), "uuid, uuid, uuid, bigint", format!("'{org}', '{one}', NULL, 10")).await,
        ),
        (
            "org list, next page",
            plan(list_pending_sql(true), "uuid, uuid, uuid, bigint, uuid, bigint", format!("'{org}', NULL, NULL, {}, 10", cursor)).await,
        ),
    ];
    for (name, text) in &cases {
        eprintln!("PLAN {name} (sort step: {}):\n{text}", text.contains("Sort"));
        assert!(text.contains("pending_tool_call_open_inbox"), "{name}: {text}");
    }
}

/// The decision by id, through the one entry point that the gRPC adapter uses.
async fn decide(desk: &ApprovalDesk, bearer: Option<&str>, inbox: &InboxId, id: PendingCallId, decision: Option<Decision>, marked: bool) -> Result<ApprovalView, ReplyError> {
    desk.decide_pending_with(bearer, marked, || Ok::<_, std::convert::Infallible>((inbox.clone(), id)), decision)
        .await
        .map_err(|e| match e {
            PendingError::Reply(e) => e,
            PendingError::Ids(never) => match never {},
        })
}
