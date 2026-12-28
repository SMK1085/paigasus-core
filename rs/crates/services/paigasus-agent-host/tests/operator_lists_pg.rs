// SPDX-License-Identifier: Apache-2.0

//! The operator lists against a real database (SMA-799 Task 4): inboxes, events and runs. The
//! tests cover the page borders, the exact counts, the cut body and, above all, the private
//! fields: a secret text in each private column must never reach an admin.

mod support;

use std::sync::Arc;

use async_trait::async_trait;
use paigasus_agent_host::adapters::iam::{CallerCredential, Iam};
use paigasus_agent_host::adapters::persistence::operator_store::{PgOperatorStore, agent_run_page_sql, list_events_sql, list_inbox_runs_sql};
use paigasus_agent_host::application::agents::AdminError;
use paigasus_agent_host::application::auth::{Caller, CallerKind, MANAGE_AGENTS_ACTION};
use paigasus_agent_host::application::operator::cursor;
use paigasus_agent_host::application::operator::{
    Access, AccessRule, Cursor, EventDeadReason, EventQuery, EventRow, EventSummary, InboxEventStatus, InboxFacts, InboxQuery, InboxRow, OperatorAdmin, OperatorStore, RunRef, RunRow, RunScope,
};
use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
use paigasus_agent_host_core::permission::{PrincipalKind, PrincipalStanding};
use paigasus_agent_host_core::ports::{PrincipalCheck, PrincipalCheckError, RepositoryError};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use std::sync::atomic::{AtomicUsize, Ordering};
use support::inbox::{insert_inbox, migrated_postgres};
use support::stub_iam::StubIam;
use uuid::Uuid;

/// A time with a fraction in microseconds, so that a rounding to milliseconds shows.
const T: i64 = 1_700_000_000_123_457;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn oidc(principal: u128, orgs: &[Uuid]) -> Caller {
    Caller {
        principal: PrincipalId::from_uuid(u(principal)),
        credential: CallerCredential::Bearer("token".to_owned()),
        kind: CallerKind::Oidc {
            member_orgs: orgs.to_vec(),
            issuer: String::new(),
            authorized_party: None,
        },
    }
}

fn api_key(principal: u128) -> Caller {
    Caller {
        principal: PrincipalId::from_uuid(u(principal)),
        credential: CallerCredential::ApiKey("key".to_owned()),
        kind: CallerKind::ApiKey {
            scope_prn: format!("prn:pgs:iam:::organization/{}", u(1)),
            key_id: "key-1".to_owned(),
        },
    }
}

/// Lists for a caller who has `ManageAgents` on `org`.
fn admin_lists(db: &DatabaseConnection, org: Uuid) -> OperatorAdmin {
    lists(db, StubIam::unprovisioned().granting(org, &[MANAGE_AGENTS_ACTION]))
}

/// Lists for a caller who has no role anywhere.
fn member_lists(db: &DatabaseConnection) -> OperatorAdmin {
    lists(db, StubIam::unprovisioned().allowing(false))
}

fn lists(db: &DatabaseConnection, iam: StubIam) -> OperatorAdmin {
    let iam: Arc<dyn Iam> = Arc::new(iam);
    OperatorAdmin::new(Arc::new(PgOperatorStore::new(db.clone())), AccessRule::new(iam, None), support::operator_memory::operator_memory())
}

async fn exec(db: &DatabaseConnection, sql: &str, values: impl IntoIterator<Item = sea_orm::Value>) {
    db.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values))
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// An event. `status` is `pending`, `done` or `dead`. The time is epoch microseconds.
#[allow(clippy::too_many_arguments, reason = "a seed helper that names each column once")]
async fn event(db: &DatabaseConnection, inbox: u128, id: u128, status: &str, micros: i64, envelope: &str, last_error: Option<&str>, dead_reason: Option<&str>) {
    exec(
        db,
        "INSERT INTO inbox_event (id, inbox_id, source, ce_id, ce_type, envelope, received_at, status, last_error, dead_reason) \
         VALUES ($1, $2, 'src', $1::text, 'type.test', $3::text::jsonb, 'epoch'::timestamptz + $4::bigint * interval '1 microsecond', $5, $6, $7)",
        [
            u(id).into(),
            u(inbox).into(),
            envelope.into(),
            micros.into(),
            status.into(),
            last_error.map(str::to_owned).into(),
            dead_reason.map(str::to_owned).into(),
        ],
    )
    .await;
}

/// A run of an inbox, with its thread. `claimed` lists the events that the run claimed.
#[allow(clippy::too_many_arguments, reason = "a seed helper that names each column once")]
async fn run(db: &DatabaseConnection, inbox: u128, id: u128, micros: i64, final_output: Option<&str>, error: Option<&str>, claimed: &[u128]) {
    let thread = u(inbox + 0x1_0000);
    exec(db, "INSERT INTO thread (id, inbox_id) VALUES ($1, $2) ON CONFLICT DO NOTHING", [thread.into(), u(inbox).into()]).await;
    exec(
        db,
        "INSERT INTO run (id, inbox_id, thread_id, lease_token, status, started_at, finished_at, final_output, error, error_class, input_tokens, output_tokens, report) \
         VALUES ($1, $2, $3, 1, 'completed', 'epoch'::timestamptz + $4::bigint * interval '1 microsecond', now(), $5, $6, 'class', 7, 9, 'message')",
        [
            u(id).into(),
            u(inbox).into(),
            thread.into(),
            micros.into(),
            final_output.map(str::to_owned).into(),
            error.map(str::to_owned).into(),
        ],
    )
    .await;
    for event in claimed {
        exec(db, "INSERT INTO run_event (run_id, event_id) VALUES ($1, $2)", [u(id).into(), u(*event).into()]).await;
    }
}

/// An approval row. `kind` is `open`, `expired` or `decided`.
async fn approval(db: &DatabaseConnection, inbox: u128, id: u128, kind: &str) {
    let run_id = u(id + 0x2_0000);
    run(db, inbox, id + 0x2_0000, T, None, None, &[]).await;
    let (state, decision, expires) = match kind {
        "open" => ("open", None, "date_trunc('second', now() + interval '1 hour')"),
        "expired" => ("open", None, "date_trunc('second', now() - interval '1 hour')"),
        _ => ("decided", Some("approve"), "date_trunc('second', now() + interval '1 hour')"),
    };
    let decided = decision.map(|_| "'someone'");
    let sql = format!(
        "INSERT INTO pending_tool_call (id, inbox_id, thread_id, run_id, deferral_id, call_id, tool, handoff_path, prompt, display_args, display_truncated, args_hash, token_nonce, \
         state, decision, decided_by, decided_at, expires_at) \
         VALUES ($1, $2, $3, $4, $1::text, 'call', 'tool', ARRAY[]::text[], 'prompt', 'args', false, decode(repeat('00', 32), 'hex'), decode(repeat('00', 16), 'hex'), $5, $6, {}, {}, {expires})",
        decided.unwrap_or("NULL"),
        if decision.is_some() { "now()" } else { "NULL" },
    );
    exec(
        db,
        &sql,
        [
            u(id).into(),
            u(inbox).into(),
            u(inbox + 0x1_0000).into(),
            run_id.into(),
            state.into(),
            decision.map(str::to_owned).into(),
        ],
    )
    .await;
}

async fn seed(db: &DatabaseConnection, org: u128, inbox: u128, agent: u128, principal: u128) {
    insert_inbox(db, u(org), u(inbox), u(agent), u(principal)).await;
}

fn ids(events: &[EventSummary]) -> Vec<Uuid> {
    events.iter().map(|e| e.id).collect()
}

// ---- events -----------------------------------------------------------------------------------

#[tokio::test]
async fn events_with_the_same_time_appear_once_across_pages_and_the_filters_work() {
    let Some((_node, url, db)) = migrated_postgres().await else { return };
    seed(&db, 1, 2, 3, 4).await;
    seed(&db, 1, 5, 13, 4).await;
    for id in [0x101, 0x102, 0x103] {
        event(&db, 2, id, "pending", T, r#"{"data":{"a":1}}"#, None, None).await;
    }
    event(&db, 2, 0x104, "done", T + 1, "{}", None, None).await;
    event(&db, 2, 0x105, "dead", T - 1, "{}", Some("screened: x"), Some("screened")).await;
    exec(&db, "UPDATE inbox_event SET parked_on = $1 WHERE id = $2", [u(0x999).into(), u(0x101).into()]).await;
    // An event of another inbox must not show.
    event(&db, 5, 0x106, "pending", T, "{}", None, None).await;

    let lists = member_lists(&db);
    let owner = oidc(4, &[u(1)]);
    let inbox = InboxId::new(u(1), u(2));
    let want = [0x104, 0x103, 0x102, 0x101, 0x105].map(u);

    let mut seen = Vec::new();
    let mut token = String::new();
    loop {
        let page = lists.list_events(&owner, &inbox, None, 2, &token).await.expect("page");
        assert_eq!(page.access, Access::Owner);
        seen.extend(ids(&page.events));
        match page.next_page_token {
            Some(next) => token = next,
            None => break,
        }
    }
    assert_eq!(seen, want, "each event once, newest first, ties by id");

    let all = lists.list_events(&owner, &inbox, None, 50, "").await.expect("all");
    assert!(all.next_page_token.is_none());
    let first = &all.events[0];
    assert_eq!(first.received_at.as_microsecond(), T + 1);
    assert_eq!(first.status, InboxEventStatus::Done);
    let parked = all.events.iter().find(|e| e.id == u(0x101)).expect("event");
    assert!(parked.waiting_on_approval);
    assert!(!all.events.iter().find(|e| e.id == u(0x102)).expect("event").waiting_on_approval);
    let dead = all.events.iter().find(|e| e.id == u(0x105)).expect("event");
    assert_eq!((dead.status, dead.dead_reason), (InboxEventStatus::Dead, Some(EventDeadReason::Screened)));

    let pending = lists.list_events(&owner, &inbox, Some(InboxEventStatus::Pending), 50, "").await.expect("pending");
    assert_eq!(ids(&pending.events), [0x103, 0x102, 0x101].map(u));
    let dead_only = lists.list_events(&owner, &inbox, Some(InboxEventStatus::Dead), 50, "").await.expect("dead");
    assert_eq!(ids(&dead_only.events), [u(0x105)]);

    // A token of another filter or another inbox is refused.
    let page = lists.list_events(&owner, &inbox, None, 2, "").await.expect("page");
    let token = page.next_page_token.expect("a next page");
    assert_eq!(
        lists.list_events(&owner, &inbox, Some(InboxEventStatus::Pending), 2, &token).await.unwrap_err(),
        AdminError::InvalidPageToken
    );
    let other = InboxId::new(u(1), u(5));
    assert_eq!(lists.list_events(&owner, &other, None, 2, &token).await.unwrap_err(), AdminError::InvalidPageToken);
    assert!(lists.list_events(&owner, &inbox, None, 2, &token).await.is_ok());

    // A caller without the right learns nothing from a bad token: Forbidden comes first.
    let stranger = oidc(9, &[u(1)]);
    assert_eq!(lists.list_events(&stranger, &inbox, None, 2, "garbage").await.unwrap_err(), AdminError::Forbidden);
    assert_eq!(lists.list_events(&stranger, &inbox, None, 99_999, "").await.unwrap_err(), AdminError::Forbidden);

    // The query uses the index of the status when a sequence scan is off.
    let pinned = support::connect_pinned(&url).await;
    pinned.execute_unprepared("ANALYZE inbox_event").await.expect("analyze");
    pinned.execute_unprepared("SET enable_seqscan = off").await.expect("set");
    let plan = |sql: String, prepared: &str, call: &str| {
        let pinned = pinned.clone();
        let prepare = format!("PREPARE {prepared} AS {sql}");
        let explain = format!("EXPLAIN EXECUTE {call}");
        async move {
            pinned.execute_unprepared("DEALLOCATE ALL").await.expect("deallocate");
            pinned.execute_unprepared(&prepare).await.expect("prepare");
            let rows = pinned.query_all_raw(Statement::from_string(DatabaseBackend::Postgres, explain)).await.expect("explain");
            rows.iter().map(|r| r.try_get::<String>("", "QUERY PLAN").expect("plan line")).collect::<Vec<_>>().join("\n")
        }
    };
    let inbox_uuid = u(2);
    let with_status = plan(list_events_sql(true, false), "q(uuid, text, bigint)", &format!("q('{inbox_uuid}', 'pending', 10)")).await;
    assert!(with_status.contains("inbox_event_by_status"), "{with_status}");
    let with_cursor = plan(
        list_events_sql(true, true),
        "q(uuid, text, bigint, uuid, bigint)",
        &format!("q('{inbox_uuid}', 'pending', {T}, '{}', 10)", u(0x103)),
    )
    .await;
    // On a table of six rows the costs of the two indexes tie, so the planner may take either
    // one. The page condition must be an index condition, with no sort step.
    assert!(
        with_cursor.contains("Index Cond") && with_cursor.contains("ROW(received_at, id) <") && !with_cursor.contains("Sort"),
        "{with_cursor}"
    );
    let without_status = plan(list_events_sql(false, false), "q(uuid, bigint)", &format!("q('{inbox_uuid}', 10)")).await;
    assert!(without_status.contains("inbox_event_by_time"), "{without_status}");
}

// ---- inboxes ----------------------------------------------------------------------------------

#[tokio::test]
async fn inboxes_have_exact_counts_and_the_access_decides_the_list() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    // I1: 2 dead events, 1 open, 1 expired and 1 decided approval. I2: nothing. I3: one open
    // approval of another agent. The org 100 holds an inbox of the same principal.
    seed(&db, 1, 2, 3, 4).await;
    seed(&db, 1, 5, 3, 6).await;
    seed(&db, 1, 7, 13, 4).await;
    seed(&db, 100, 102, 103, 4).await;
    for id in [0x201, 0x202] {
        event(&db, 2, id, "dead", T, "{}", Some("boom"), Some("max_attempts")).await;
    }
    event(&db, 2, 0x203, "done", T, "{}", None, None).await;
    approval(&db, 2, 0x301, "open").await;
    approval(&db, 2, 0x302, "expired").await;
    approval(&db, 2, 0x303, "decided").await;
    approval(&db, 7, 0x304, "open").await;
    event(&db, 102, 0x205, "dead", T, "{}", Some("boom"), Some("max_attempts")).await;

    let admin = admin_lists(&db, u(1));
    let caller = oidc(8, &[u(1)]);
    let (all, next) = admin.list_inboxes(&caller, u(1), None, false, 0, "").await.expect("all");
    assert!(next.is_none());
    assert_eq!(all.iter().map(|v| v.inbox.uuid()).collect::<Vec<_>>(), [u(2), u(5), u(7)], "in order of inbox id, and only this org");
    assert!(all.iter().all(|v| v.access == Access::Admin));
    assert_eq!((all[0].dead_events, all[0].open_approvals), (2, 1));
    assert_eq!((all[1].dead_events, all[1].open_approvals), (0, 0));
    assert_eq!((all[2].dead_events, all[2].open_approvals), (0, 1));
    assert_eq!(all[0].agent, AgentId::new(u(1), u(3)));
    assert_eq!(all[0].principal, PrincipalId::from_uuid(u(4)));

    let one = admin.get_inbox(&caller, &InboxId::new(u(1), u(2))).await.expect("inbox");
    assert_eq!((one.dead_events, one.open_approvals, one.access), (2, 1, Access::Admin));

    let (needs, _) = admin.list_inboxes(&caller, u(1), None, true, 50, "").await.expect("needs attention");
    assert_eq!(needs.iter().map(|v| v.inbox.uuid()).collect::<Vec<_>>(), [u(2), u(7)]);

    let agent3 = Some(AgentId::new(u(1), u(3)));
    let (of_agent, _) = admin.list_inboxes(&caller, u(1), agent3.clone(), false, 50, "").await.expect("agent");
    assert_eq!(of_agent.iter().map(|v| v.inbox.uuid()).collect::<Vec<_>>(), [u(2), u(5)]);
    let (both, _) = admin.list_inboxes(&caller, u(1), Some(AgentId::new(u(1), u(13))), true, 50, "").await.expect("agent and attention");
    assert_eq!(both.iter().map(|v| v.inbox.uuid()).collect::<Vec<_>>(), [u(7)]);
    let (unknown, _) = admin.list_inboxes(&caller, u(1), Some(AgentId::new(u(1), u(99))), false, 50, "").await.expect("unknown agent");
    assert!(unknown.is_empty());
    // The agent filter binds the org: the id of an agent of another org gives an empty list.
    let (foreign, _) = admin.list_inboxes(&caller, u(1), Some(AgentId::new(u(100), u(103))), false, 50, "").await.expect("foreign agent");
    assert!(foreign.is_empty());

    // Pages go by inbox id, and a token belongs to its filter.
    let (page1, token) = admin.list_inboxes(&caller, u(1), None, false, 2, "").await.expect("page 1");
    assert_eq!(page1.len(), 2);
    let token = token.expect("a next page");
    let (page2, token2) = admin.list_inboxes(&caller, u(1), None, false, 2, &token).await.expect("page 2");
    assert_eq!(page2.iter().map(|v| v.inbox.uuid()).collect::<Vec<_>>(), [u(7)]);
    assert!(token2.is_none());
    assert_eq!(admin.list_inboxes(&caller, u(1), None, true, 2, &token).await.unwrap_err(), AdminError::InvalidPageToken);
    assert_eq!(admin.list_inboxes(&caller, u(1), agent3, false, 2, &token).await.unwrap_err(), AdminError::InvalidPageToken);

    // An owner with no role gets the own inboxes only.
    let members = member_lists(&db);
    let (own, _) = members.list_inboxes(&oidc(4, &[u(1)]), u(1), None, false, 50, "").await.expect("own");
    assert_eq!(own.iter().map(|v| (v.inbox.uuid(), v.access)).collect::<Vec<_>>(), [(u(2), Access::Owner), (u(7), Access::Owner)]);
    assert_eq!((own[0].dead_events, own[0].open_approvals), (2, 1));
    // A stranger of the org gets an empty list, and so does a caller who is not a member.
    let (none, next) = members.list_inboxes(&oidc(9, &[u(1)]), u(1), None, false, 50, "").await.expect("stranger");
    assert!((none.is_empty()) && next.is_none());
    let (none, _) = members.list_inboxes(&oidc(4, &[]), u(1), None, false, 50, "garbage").await.expect("not a member");
    assert!(none.is_empty(), "the principal of the inbox is not a member of the org");
    // Get one inbox: a stranger and an unknown id are refused in the same way.
    assert_eq!(members.get_inbox(&oidc(9, &[u(1)]), &InboxId::new(u(1), u(2))).await.unwrap_err(), AdminError::Forbidden);
    assert_eq!(members.get_inbox(&oidc(9, &[u(1)]), &InboxId::new(u(1), u(77))).await.unwrap_err(), AdminError::Forbidden);

    // An IAM outage is an error, never a shorter list.
    let down = lists(&db, StubIam::unprovisioned().self_query_outage());
    assert_eq!(down.list_inboxes(&oidc(4, &[u(1)]), u(1), None, false, 50, "").await.unwrap_err(), AdminError::IamUnavailable);
    assert_eq!(down.list_inboxes(&oidc(4, &[]), u(1), None, false, 50, "").await.unwrap_err(), AdminError::IamUnavailable);

    // An archived agent never needs attention, with a dead event or an open approval. Its counts stay.
    seed(&db, 1, 8, 23, 4).await;
    event(&db, 8, 0x206, "dead", T, "{}", Some("boom"), Some("max_attempts")).await;
    approval(&db, 8, 0x305, "open").await;
    exec(&db, "UPDATE agent SET archived_at = now() WHERE id = $1", [u(23).into()]).await;
    let (needs, _) = admin.list_inboxes(&caller, u(1), None, true, 50, "").await.expect("needs attention");
    assert_eq!(needs.iter().map(|v| v.inbox.uuid()).collect::<Vec<_>>(), [u(2), u(7)], "an archived agent is not in the list");
    let (archived, _) = admin.list_inboxes(&caller, u(1), Some(AgentId::new(u(1), u(23))), false, 50, "").await.expect("archived agent");
    assert_eq!((archived[0].dead_events, archived[0].open_approvals, archived[0].agent_archived), (1, 1, true));
}

// ---- one event, privacy -----------------------------------------------------------------------

const SECRETS: [&str; 5] = ["SECRET_SUBJECT", "SECRET_DATA", "SECRET_LAST_ERROR", "SECRET_OUTPUT", "SECRET_RUN_ERROR"];

fn leaks(text: &str) -> Vec<&'static str> {
    SECRETS.iter().copied().filter(|s| text.contains(s)).collect()
}

#[tokio::test]
async fn a_secret_in_each_private_column_reaches_the_owner_and_never_an_admin() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    seed(&db, 1, 2, 3, 4).await;
    event(
        &db,
        2,
        0x401,
        "dead",
        T,
        r#"{"subject":"SECRET_SUBJECT","data":{"k":"SECRET_DATA"}}"#,
        Some("SECRET_LAST_ERROR"),
        Some("max_attempts"),
    )
    .await;
    run(&db, 2, 0x501, T, Some("SECRET_OUTPUT"), Some("SECRET_RUN_ERROR"), &[0x401]).await;
    let inbox = InboxId::new(u(1), u(2));

    let owner = member_lists(&db).get_event(&oidc(4, &[u(1)]), &inbox, u(0x401)).await.expect("owner");
    assert_eq!(owner.access, Access::Owner);
    let content = owner.content.as_ref().expect("the owner sees the content");
    assert_eq!(content.subject, "SECRET_SUBJECT");
    assert_eq!(content.data_json, r#"{"k":"SECRET_DATA"}"#, "compact JSON text");
    assert!(!content.data_truncated);
    assert_eq!(content.last_error, "SECRET_LAST_ERROR");
    assert_eq!(owner.runs.len(), 1);
    assert_eq!(owner.runs[0].run.final_output.as_deref(), Some("SECRET_OUTPUT"));
    assert_eq!(owner.runs[0].run.error.as_deref(), Some("SECRET_RUN_ERROR"));
    assert_eq!(
        (owner.runs[0].run.error_class.as_deref(), owner.runs[0].run.input_tokens, owner.runs[0].run.output_tokens),
        (Some("class"), Some(7), Some(9))
    );
    assert_eq!(owner.runs[0].run.report.as_deref(), Some("message"));
    assert_eq!(leaks(&format!("{owner:?}")), Vec::<&str>::new(), "Debug hides the private fields of the owner view too");

    let admin_lists = admin_lists(&db, u(1));
    let admin = admin_lists.get_event(&oidc(8, &[u(1)]), &inbox, u(0x401)).await.expect("admin");
    assert_eq!(admin.access, Access::Admin);
    assert!(admin.content.is_none());
    assert_eq!(admin.runs.len(), 1);
    assert_eq!((&admin.runs[0].run.final_output, &admin.runs[0].run.error), (&None, &None));
    assert_eq!(admin.runs[0].run.status, "completed", "the public run fields stay");
    assert_eq!(leaks(&format!("{admin:#?}")), Vec::<&str>::new());
    assert_eq!(admin.event.status, InboxEventStatus::Dead);

    let (runs, _) = admin_lists.list_runs(&oidc(8, &[u(1)]), RunScope::Inbox(inbox.clone()), 10, "").await.expect("admin runs");
    assert_eq!(runs.len(), 1);
    assert_eq!((&runs[0].run.final_output, &runs[0].run.error, runs[0].access), (&None, &None, Access::Admin));
    assert_eq!(leaks(&format!("{runs:?}")), Vec::<&str>::new());
    let (runs, _) = member_lists(&db).list_runs(&oidc(4, &[u(1)]), RunScope::Inbox(inbox), 10, "").await.expect("owner runs");
    assert_eq!(runs[0].run.final_output.as_deref(), Some("SECRET_OUTPUT"));
    assert_eq!(leaks(&format!("{runs:?}")), Vec::<&str>::new());
}

#[tokio::test]
async fn get_event_cuts_a_large_body_reads_no_data_and_binds_the_inbox() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    seed(&db, 1, 2, 3, 4).await;
    seed(&db, 1, 5, 13, 4).await;
    // 150 000 characters of two bytes each: 300 000 bytes, and a cut falls on a border.
    event(&db, 2, 0x601, "pending", T, "{}", None, None).await;
    exec(
        &db,
        "UPDATE inbox_event SET envelope = jsonb_build_object('data', jsonb_build_object('b', repeat('é', 150000))) WHERE id = $1",
        [u(0x601).into()],
    )
    .await;
    event(&db, 2, 0x602, "pending", T, "{}", None, None).await;
    event(&db, 5, 0x603, "pending", T, "{}", None, None).await;
    // Twenty-five runs claimed one event: the last twenty show, newest first.
    event(&db, 2, 0x604, "done", T, "{}", None, None).await;
    for n in 0..25_u128 {
        run(&db, 2, 0x700 + n, T + i64::try_from(n).expect("small"), None, None, &[0x604]).await;
    }

    let lists = member_lists(&db);
    let owner = oidc(4, &[u(1)]);
    let inbox = InboxId::new(u(1), u(2));

    let big = lists.get_event(&owner, &inbox, u(0x601)).await.expect("big").content.expect("content");
    assert!(big.data_truncated);
    assert!(big.data_json.len() <= 262_144 && big.data_json.len() > 262_144 - 4, "cut at the limit: {}", big.data_json.len());
    assert!(big.data_json.starts_with(r#"{"b": "é"#));
    assert!(big.data_json.chars().all(|c| c != '\u{fffd}'), "no broken character");

    let none = lists.get_event(&owner, &inbox, u(0x602)).await.expect("no data").content.expect("content");
    assert_eq!((none.data_json.as_str(), none.data_truncated, none.subject.as_str(), none.last_error.as_str()), ("", false, "", ""));

    // The id of an event of another inbox is not found, also for a caller who owns both inboxes.
    assert_eq!(lists.get_event(&owner, &inbox, u(0x603)).await.unwrap_err(), AdminError::NotFound);
    assert!(lists.get_event(&owner, &InboxId::new(u(1), u(5)), u(0x603)).await.is_ok());
    assert_eq!(lists.get_event(&owner, &inbox, u(0xdead)).await.unwrap_err(), AdminError::NotFound);

    let many = lists.get_event(&owner, &inbox, u(0x604)).await.expect("runs");
    assert_eq!(many.runs.len(), 20);
    assert_eq!(many.runs[0].run.id, u(0x700 + 24));
    assert_eq!(many.runs[19].run.id, u(0x700 + 5));
}

// ---- runs of an agent -------------------------------------------------------------------------

#[tokio::test]
async fn runs_by_agent_follow_the_access_of_each_inbox() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    seed(&db, 1, 2, 3, 4).await; // inbox A, owner 4
    seed(&db, 1, 5, 3, 6).await; // inbox B, owner 6
    seed(&db, 1, 8, 13, 4).await; // an inbox of another agent
    // Both runs of one agent start at the same instant, so a page border must keep both.
    run(&db, 2, 0x801, T, Some("SECRET_OUTPUT"), Some("SECRET_RUN_ERROR"), &[]).await;
    run(&db, 5, 0x802, T, Some("SECRET_OUTPUT"), Some("SECRET_RUN_ERROR"), &[]).await;
    run(&db, 8, 0x803, T, Some("SECRET_OUTPUT"), None, &[]).await;
    let agent = AgentId::new(u(1), u(3));
    let scope = || RunScope::Agent(agent.clone());

    // An admin sees every inbox of the agent, and no private field.
    let admin = admin_lists(&db, u(1));
    let (runs, _) = admin.list_runs(&oidc(8, &[u(1)]), scope(), 50, "").await.expect("admin");
    let mut got: Vec<Uuid> = runs.iter().map(|r| r.run.id).collect();
    got.sort();
    assert_eq!(got, [u(0x801), u(0x802)]);
    assert!(runs.iter().all(|r| r.access == Access::Admin && r.run.final_output.is_none() && r.run.error.is_none()));
    assert_eq!(leaks(&format!("{runs:?}")), Vec::<&str>::new());

    // A caller who is an admin and owns inbox A: the private fields are chosen for each row.
    let (runs, _) = admin.list_runs(&oidc(4, &[u(1)]), scope(), 50, "").await.expect("admin and owner");
    for r in &runs {
        if r.run.inbox.uuid() == u(2) {
            assert_eq!((r.access, r.run.final_output.as_deref()), (Access::Owner, Some("SECRET_OUTPUT")));
        } else {
            assert_eq!((r.access, r.run.final_output.as_deref(), r.run.error.as_deref()), (Access::Admin, None, None));
        }
    }
    assert_eq!(runs.len(), 2);

    // An owner with no role sees only the own inbox of the agent.
    let members = member_lists(&db);
    let (runs, _) = members.list_runs(&oidc(6, &[u(1)]), scope(), 50, "").await.expect("owner of B");
    assert_eq!(runs.iter().map(|r| r.run.id).collect::<Vec<_>>(), [u(0x802)]);
    assert_eq!(runs[0].run.final_output.as_deref(), Some("SECRET_OUTPUT"));

    // A stranger, an owner of another agent only and an unknown agent all get the same answer.
    let stranger = oidc(9, &[u(1)]);
    let unknown = RunScope::Agent(AgentId::new(u(1), u(99)));
    let forbidden = Err(AdminError::Forbidden);
    assert_eq!(members.list_runs(&stranger, scope(), 50, "").await.map(|r| r.0.len()), forbidden);
    assert_eq!(members.list_runs(&stranger, unknown.clone(), 50, "garbage").await.map(|r| r.0.len()), forbidden);
    let no_member = oidc(4, &[]);
    assert_eq!(members.list_runs(&no_member, scope(), 50, "").await.map(|r| r.0.len()), forbidden);
    // An admin of the org gets an empty list for an agent with no inbox.
    let (empty, _) = admin.list_runs(&oidc(8, &[u(1)]), unknown.clone(), 50, "").await.expect("admin unknown");
    assert!(empty.is_empty());

    // An IAM outage gives the same error for a known and an unknown agent.
    let down = lists(&db, StubIam::unprovisioned().self_query_outage());
    assert_eq!(down.list_runs(&stranger, scope(), 50, "").await.map(|r| r.0.len()), Err(AdminError::IamUnavailable));
    assert_eq!(down.list_runs(&stranger, unknown, 50, "").await.map(|r| r.0.len()), Err(AdminError::IamUnavailable));

    // A page border between two runs with the same time keeps both, once.
    let mut seen = Vec::new();
    let mut token = String::new();
    loop {
        let (page, next) = admin.list_runs(&oidc(8, &[u(1)]), scope(), 1, &token).await.expect("page");
        seen.extend(page.iter().map(|r| r.run.id));
        match next {
            Some(next) => token = next,
            None => break,
        }
    }
    assert_eq!(seen, [u(0x802), u(0x801)]);
    // A token of the agent list is not a token of an inbox list.
    let (_, token) = admin.list_runs(&oidc(8, &[u(1)]), scope(), 1, "").await.expect("first page");
    let token = token.expect("a next page");
    assert_eq!(
        admin.list_runs(&oidc(8, &[u(1)]), RunScope::Inbox(InboxId::new(u(1), u(2))), 1, &token).await.unwrap_err(),
        AdminError::InvalidPageToken
    );
}

// ---- an API key -------------------------------------------------------------------------------

/// A store that fails the test on any read.
struct NoRead;

#[async_trait]
impl OperatorStore for NoRead {
    async fn inbox_facts(&self, _: &InboxId) -> Result<Option<InboxFacts>, RepositoryError> {
        panic!("a store read");
    }
    async fn list_inboxes(&self, _: &InboxQuery) -> Result<Vec<InboxRow>, RepositoryError> {
        panic!("a store read");
    }
    async fn inbox_counts(&self, _: &InboxId) -> Result<(u64, u64), RepositoryError> {
        panic!("a store read");
    }
    async fn agent_inboxes(&self, _: &AgentId, _: Option<Uuid>) -> Result<Vec<InboxFacts>, RepositoryError> {
        panic!("a store read");
    }
    async fn list_events(&self, _: &EventQuery) -> Result<Vec<EventSummary>, RepositoryError> {
        panic!("a store read");
    }
    async fn get_event(&self, _: &InboxId, _: Uuid, _: bool) -> Result<Option<EventRow>, RepositoryError> {
        panic!("a store read");
    }
    async fn event_runs(&self, _: &InboxId, _: Uuid, _: bool, _: u32) -> Result<Vec<RunRow>, RepositoryError> {
        panic!("a store read");
    }
    async fn list_inbox_runs(&self, _: &InboxId, _: bool, _: Option<Cursor>, _: u32) -> Result<Vec<RunRow>, RepositoryError> {
        panic!("a store read");
    }
    async fn agent_run_page(&self, _: &AgentId, _: Option<Uuid>, _: Option<Cursor>, _: u32) -> Result<Vec<RunRef>, RepositoryError> {
        panic!("a store read");
    }
    async fn inboxes_by_ids(&self, _: Uuid, _: &[Uuid]) -> Result<Vec<InboxFacts>, RepositoryError> {
        panic!("a store read");
    }
    async fn runs_by_ids(&self, _: Uuid, _: &[RunRef], _: &[Uuid]) -> Result<Vec<RunRow>, RepositoryError> {
        panic!("a store read");
    }
    async fn run_active(&self, _: &InboxId) -> Result<bool, RepositoryError> {
        panic!("a store read");
    }
    async fn replay(&self, _: &paigasus_agent_host::application::operator::ReplayCommand) -> Result<paigasus_agent_host::application::operator::ReplayResult, RepositoryError> {
        panic!("a store read");
    }
}

#[tokio::test]
async fn an_api_key_is_refused_before_any_store_read_or_iam_call() {
    let iam = Arc::new(StubIam::unprovisioned().granting(u(1), &[MANAGE_AGENTS_ACTION]));
    let dyn_iam: Arc<dyn Iam> = iam.clone();
    let lists = OperatorAdmin::new(Arc::new(NoRead), AccessRule::new(dyn_iam, None), support::operator_memory::operator_memory());
    let key = api_key(4);
    let inbox = InboxId::new(u(1), u(2));
    let forbidden = AdminError::Forbidden;
    assert_eq!(lists.list_inboxes(&key, u(1), None, false, 10, "garbage").await.map(|r| r.0.len()), Err(forbidden.clone()));
    assert_eq!(lists.get_inbox(&key, &inbox).await.map(|_| ()), Err(forbidden.clone()));
    assert_eq!(lists.list_events(&key, &inbox, None, 10, "garbage").await.map(|_| ()), Err(forbidden.clone()));
    assert_eq!(lists.get_event(&key, &inbox, u(3)).await.map(|_| ()), Err(forbidden.clone()));
    assert_eq!(lists.list_runs(&key, RunScope::Inbox(inbox), 10, "").await.map(|_| ()), Err(forbidden.clone()));
    assert_eq!(lists.list_runs(&key, RunScope::Agent(AgentId::new(u(1), u(3))), 10, "").await.map(|_| ()), Err(forbidden));
    assert_eq!(iam.self_queries(), 0, "no IAM call for an API key");
}

// ---- fix round 1 ------------------------------------------------------------------------------

/// A principal check that answers with a kind for each principal, and counts the calls.
struct Kinds {
    service_accounts: Vec<Uuid>,
    calls: AtomicUsize,
}

impl Kinds {
    fn new(service_accounts: &[u128]) -> Arc<Self> {
        Arc::new(Self {
            service_accounts: service_accounts.iter().map(|n| u(*n)).collect(),
            calls: AtomicUsize::new(0),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl PrincipalCheck for Kinds {
    async fn check(&self, principal: &PrincipalId, _org: Uuid) -> Result<PrincipalStanding, PrincipalCheckError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let kind = if self.service_accounts.contains(&principal.uuid()) {
            PrincipalKind::ServiceAccount
        } else {
            PrincipalKind::User
        };
        Ok(PrincipalStanding { in_org: true, active: true, kind })
    }
}

/// Lists for an admin of `org`, with a principal check.
fn admin_lists_with_kinds(db: &DatabaseConnection, org: Uuid, kinds: &Arc<Kinds>) -> OperatorAdmin {
    let iam: Arc<dyn Iam> = Arc::new(StubIam::unprovisioned().granting(org, &[MANAGE_AGENTS_ACTION]));
    let check: Arc<dyn PrincipalCheck> = kinds.clone();
    OperatorAdmin::new(
        Arc::new(PgOperatorStore::new(db.clone())),
        AccessRule::new(iam, Some(check)),
        support::operator_memory::operator_memory(),
    )
}

#[tokio::test]
async fn a_service_account_inbox_shows_private_fields_to_an_admin_and_a_person_inbox_does_not() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    seed(&db, 1, 2, 3, 4).await; // inbox P of a person, owner 4
    seed(&db, 1, 5, 3, 6).await; // inbox S of a service account 6
    event(
        &db,
        2,
        0x401,
        "dead",
        T,
        r#"{"subject":"SECRET_SUBJECT","data":{"k":"SECRET_DATA"}}"#,
        Some("SECRET_LAST_ERROR"),
        Some("max_attempts"),
    )
    .await;
    event(
        &db,
        5,
        0x402,
        "dead",
        T,
        r#"{"subject":"SECRET_SUBJECT","data":{"k":"SECRET_DATA"}}"#,
        Some("SECRET_LAST_ERROR"),
        Some("max_attempts"),
    )
    .await;
    run(&db, 2, 0x501, T, Some("SECRET_OUTPUT"), Some("SECRET_RUN_ERROR"), &[0x401]).await;
    run(&db, 5, 0x502, T + 1, Some("SECRET_OUTPUT"), Some("SECRET_RUN_ERROR"), &[0x402]).await;
    let kinds = Kinds::new(&[6]);
    let lists = admin_lists_with_kinds(&db, u(1), &kinds);
    let agent = || RunScope::Agent(AgentId::new(u(1), u(3)));
    let (person, service) = (InboxId::new(u(1), u(2)), InboxId::new(u(1), u(5)));

    // A plain admin: only the rows of the service account have private fields.
    let admin = oidc(8, &[u(1)]);
    let (runs, _) = lists.list_runs(&admin, agent(), 50, "").await.expect("admin runs");
    assert_eq!(runs.len(), 2);
    for r in &runs {
        if r.run.inbox == service {
            assert_eq!(
                (r.access, r.run.final_output.as_deref(), r.run.error.as_deref()),
                (Access::AdminServiceAccount, Some("SECRET_OUTPUT"), Some("SECRET_RUN_ERROR"))
            );
        } else {
            assert_eq!((r.access, r.run.final_output.as_deref(), r.run.error.as_deref()), (Access::Admin, None, None));
        }
    }
    let on_person = lists.get_event(&admin, &person, u(0x401)).await.expect("event of a person");
    assert_eq!(
        (on_person.access, on_person.content.is_none(), on_person.runs[0].run.final_output.is_none()),
        (Access::Admin, true, true)
    );
    let on_service = lists.get_event(&admin, &service, u(0x402)).await.expect("event of a service account");
    assert_eq!(on_service.access, Access::AdminServiceAccount);
    assert_eq!(on_service.content.as_ref().expect("content").subject, "SECRET_SUBJECT");
    assert_eq!(on_service.runs[0].run.final_output.as_deref(), Some("SECRET_OUTPUT"));
    assert_eq!(leaks(&format!("{runs:?}{on_person:?}{on_service:?}")), Vec::<&str>::new());

    // A caller who owns inbox P and is an admin too: owner of P, admin of the rest.
    let both = oidc(4, &[u(1)]);
    let (runs, _) = lists.list_runs(&both, agent(), 50, "").await.expect("owner and admin runs");
    // Both runs must be on the page: a list with only one of them would pass the loop below.
    assert_eq!(
        runs.iter().map(|r| r.run.id).collect::<Vec<_>>(),
        [u(0x502), u(0x501)],
        "the run of the own inbox and the run of the service account"
    );
    for r in &runs {
        let want = if r.run.inbox == service { Access::AdminServiceAccount } else { Access::Owner };
        assert_eq!((r.access, r.run.final_output.is_some()), (want, true), "{:?}", r.run.inbox);
    }
    let on_own = lists.get_event(&both, &person, u(0x401)).await.expect("own event");
    assert_eq!((on_own.access, on_own.content.is_some()), (Access::Owner, true));

    // A caller with no role, who owns inbox P: only the own row, with private fields.
    let members = {
        let iam: Arc<dyn Iam> = Arc::new(StubIam::unprovisioned().allowing(false));
        let check: Arc<dyn PrincipalCheck> = kinds.clone();
        OperatorAdmin::new(
            Arc::new(PgOperatorStore::new(db.clone())),
            AccessRule::new(iam, Some(check)),
            support::operator_memory::operator_memory(),
        )
    };
    let (runs, _) = members.list_runs(&oidc(4, &[u(1)]), agent(), 50, "").await.expect("owner runs");
    assert_eq!(runs.iter().map(|r| r.run.id).collect::<Vec<_>>(), [u(0x501)]);
    assert_eq!(runs[0].access, Access::Owner);
}

#[tokio::test]
async fn several_runs_of_one_service_account_inbox_on_one_page_make_one_kind_lookup() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    seed(&db, 1, 2, 3, 4).await;
    seed(&db, 1, 5, 3, 6).await;
    // Four runs of the service-account inbox and three of the person inbox, all on one page.
    for n in 0..4_u128 {
        run(&db, 5, 0x600 + n, T + i64::try_from(n).expect("small"), Some("SECRET_OUTPUT"), None, &[]).await;
    }
    for n in 0..3_u128 {
        run(&db, 2, 0x700 + n, T + 10 + i64::try_from(n).expect("small"), Some("SECRET_OUTPUT"), None, &[]).await;
    }
    let kinds = Kinds::new(&[6]);
    let lists = admin_lists_with_kinds(&db, u(1), &kinds);
    let (runs, next) = lists.list_runs(&oidc(8, &[u(1)]), RunScope::Agent(AgentId::new(u(1), u(3))), 50, "").await.expect("one page");
    assert_eq!(runs.len(), 7);
    assert!(next.is_none());
    let service = InboxId::new(u(1), u(5));
    let of_service: Vec<_> = runs.iter().filter(|r| r.run.inbox == service).collect();
    assert_eq!(of_service.len(), 4);
    for r in of_service {
        assert_eq!(
            (r.access, r.run.final_output.as_deref()),
            (Access::AdminServiceAccount, Some("SECRET_OUTPUT")),
            "every run of the service account"
        );
    }
    for r in runs.iter().filter(|r| r.run.inbox != service) {
        assert_eq!((r.access, r.run.final_output.is_none()), (Access::Admin, true));
    }
    assert_eq!(kinds.calls(), 2, "one lookup for each of the two inboxes, not one for each run");
}

#[tokio::test]
async fn a_page_of_runs_by_agent_makes_at_most_one_kind_lookup_per_inbox_of_the_page() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    // Twelve inboxes of one agent, each of another principal, each with one run.
    for n in 0..12_u128 {
        seed(&db, 1, 0x10 + n, 3, 0x40 + n).await;
        run(&db, 0x10 + n, 0x800 + n, T + i64::try_from(n).expect("small"), None, None, &[]).await;
    }
    let kinds = Kinds::new(&[]);
    let lists = admin_lists_with_kinds(&db, u(1), &kinds);
    let admin = oidc(8, &[u(1)]);
    let agent = || RunScope::Agent(AgentId::new(u(1), u(3)));

    let (page, next) = lists.list_runs(&admin, agent(), 1, "").await.expect("first page");
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].run.id, u(0x800 + 11), "the newest run");
    assert!(kinds.calls() <= 1, "{} lookups for one inbox", kinds.calls());
    let first = kinds.calls();

    // A page of three inboxes makes at most three lookups, and the whole list makes twelve.
    let (page, _) = lists.list_runs(&admin, agent(), 3, &next.expect("next")).await.expect("second page");
    assert_eq!(page.len(), 3);
    assert!(kinds.calls() - first <= 3);
    let mut seen = 0;
    let mut token = String::new();
    loop {
        let (page, next) = lists.list_runs(&admin, agent(), 5, &token).await.expect("page");
        seen += page.len();
        match next {
            Some(next) => token = next,
            None => break,
        }
    }
    assert_eq!(seen, 12);
    assert!(kinds.calls() <= 12 + 1 + 3, "the kind of a principal is cached");
}

#[tokio::test]
async fn a_forged_time_in_a_token_is_an_invalid_token_and_the_limits_of_the_range_work() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    seed(&db, 1, 2, 3, 4).await;
    event(&db, 2, 0x101, "pending", T, "{}", None, None).await;
    run(&db, 2, 0x501, T, None, None, &[]).await;
    let lists = member_lists(&db);
    let owner = oidc(4, &[u(1)]);
    let inbox = InboxId::new(u(1), u(2));
    let events = cursor::scope("events", &[&u(1).to_string(), &u(2).to_string(), ""]);
    let runs = cursor::scope("runs-inbox", &[&u(1).to_string(), &u(2).to_string()]);
    let agent_runs = cursor::scope("runs-agent", &[&u(1).to_string(), &u(3).to_string()]);
    for micros in [-9_223_372_036_854_775_807, i64::MIN, i64::MAX, cursor::MICROS_MIN - 1, cursor::MICROS_MAX + 1] {
        let at = |scope: &str| cursor::encode(scope, &Cursor { micros, id: u(1) });
        assert_eq!(lists.list_events(&owner, &inbox, None, 5, &at(&events)).await.unwrap_err(), AdminError::InvalidPageToken, "{micros}");
        assert_eq!(
            lists.list_runs(&owner, RunScope::Inbox(inbox.clone()), 5, &at(&runs)).await.map(|_| ()),
            Err(AdminError::InvalidPageToken),
            "{micros}"
        );
        assert_eq!(
            lists.list_runs(&owner, RunScope::Agent(AgentId::new(u(1), u(3))), 5, &at(&agent_runs)).await.map(|_| ()),
            Err(AdminError::InvalidPageToken),
            "{micros}"
        );
    }
    // The two limits are accepted, and Postgres runs the page condition at both.
    for micros in [cursor::MICROS_MIN, cursor::MICROS_MAX] {
        let at = |scope: &str| cursor::encode(scope, &Cursor { micros, id: u(1) });
        assert!(lists.list_events(&owner, &inbox, None, 5, &at(&events)).await.is_ok(), "{micros}");
        assert!(lists.list_runs(&owner, RunScope::Inbox(inbox.clone()), 5, &at(&runs)).await.is_ok(), "{micros}");
        assert!(lists.list_runs(&owner, RunScope::Agent(AgentId::new(u(1), u(3))), 5, &at(&agent_runs)).await.is_ok(), "{micros}");
    }
}

#[tokio::test]
async fn the_run_queries_read_the_index_of_the_inbox_in_order() {
    let Some((_node, url, db)) = migrated_postgres().await else { return };
    seed(&db, 1, 2, 3, 4).await;
    for n in 0..30_u128 {
        run(&db, 2, 0x500 + n, T + i64::try_from(n).expect("small"), None, None, &[]).await;
    }
    let pinned = support::connect_pinned(&url).await;
    pinned.execute_unprepared("ANALYZE").await.expect("analyze");
    // With these two settings a sort step appears only when no index gives the order.
    pinned.execute_unprepared("SET enable_seqscan = off").await.expect("set");
    pinned.execute_unprepared("SET enable_sort = off").await.expect("set");
    let explain = |sql: String, types: &'static str, call: String| {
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
    let (inbox, org, agent) = (u(2), u(1), u(3));
    let first = explain(list_inbox_runs_sql(false), "uuid, uuid, boolean, bigint", format!("'{inbox}', '{org}', false, 10")).await;
    assert!(first.contains("run_by_time") && !first.contains("Sort"), "{first}");
    let next = explain(
        list_inbox_runs_sql(true),
        "uuid, uuid, boolean, bigint, uuid, bigint",
        format!("'{inbox}', '{org}', false, {T}, '{}', 10", u(0x510)),
    )
    .await;
    assert!(next.contains("run_by_time") && !next.contains("Sort"), "{next}");
    let agent_first = explain(agent_run_page_sql(false), "uuid, uuid, uuid, bigint", format!("'{agent}', '{org}', NULL, 10")).await;
    assert!(agent_first.contains("run_by_time"), "{agent_first}");
}
