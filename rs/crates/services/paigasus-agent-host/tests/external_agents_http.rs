// SPDX-License-Identifier: Apache-2.0

//! The REST routes of the external agents (SMA-1039 spec 6.1), over a real Postgres. The rules have
//! their tests in `external_agents_grpc.rs`. This file tests what the REST form adds.

mod support;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Method, Request, StatusCode};
use paigasus_agent_host::adapters::agent_credential::FileSealer;
use paigasus_agent_host::adapters::http::{AppState, app_router};
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::nats::route_events::NoRouteEvents;
use paigasus_agent_host::adapters::persistence::external_agents::PgExternalAgentRegistry;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::application::external_agents::ExternalAgentAdmin;
use sea_orm::{ConnectionTrait, DatabaseConnection};
use serde_json::{Value, json};
use support::inbox::migrated_postgres;
use support::memory_registry::CountingIds;
use support::stub_iam::{StubIam, TOKEN, org_prn, principal_prn};
use tower::ServiceExt;
use uuid::Uuid;

fn org() -> Uuid {
    Uuid::from_u128(0x500)
}

/// The file of the public key of the gateway in these tests.
fn key_file() -> std::path::PathBuf {
    static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let dir = tempfile::tempdir().expect("a directory");
        // The base point of X25519. Each value of 32 bytes that is not of low order is a valid key.
        let mut key = [0u8; 32];
        key[0] = 9;
        std::fs::write(dir.path().join("public-key"), key).expect("a key file");
        dir
    });
    dir.path().join("public-key")
}

fn router(db: &DatabaseConnection, actions: &'static [&'static str], mounted: bool) -> Router {
    let iam = Arc::new(StubIam::api_key(Uuid::from_u128(0x10)).granting(org(), actions));
    let sealer = Arc::new(FileSealer::new(key_file()));
    let admin = ExternalAgentAdmin::new(
        Arc::new(PgExternalAgentRegistry::new(db.clone())),
        iam,
        Arc::new(CountingIds::default()),
        sealer,
        50,
        Arc::new(NoRouteEvents),
    );
    app_router(
        AppState {
            db: DatabaseConnection::default(),
            inboxes: Arc::new(support::fake_inbox::FakeInbox::empty()),
            ingress: None,
            agents: None,
            external_agents: mounted.then(|| Arc::new(admin)),
            delivery: None,
            approvals: None,
            memory: MemoryCommit::InTransaction(PgMemoryStore::new(DatabaseConnection::default())),
        },
        None,
    )
}

async fn send(app: &Router, method: Method, path: &str, body: Option<Value>, headers: &[(&str, &str)]) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path).header(AUTHORIZATION, format!("Bearer {TOKEN}"));
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let body = match body {
        Some(v) => {
            req = req.header(CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn body(label: &str) -> Value {
    json!({
        "org": org_prn(org()), "label": label, "url": "https://agent.example.com/run", "protocol": "ag_ui",
        "entry_paths": ["interactive"], "health_path": "/healthz",
    })
}

#[tokio::test]
async fn the_routes_manage_an_agent() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, &["ManageExternalAgents"], true);
    let (status, made) = send(&app, Method::POST, "/v1/external-agents", Some(body("support")), &[]).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(
        (&made["label"], &made["url"], &made["protocol"]),
        (&json!("support"), &json!("https://agent.example.com/run"), &json!("ag_ui"))
    );
    assert_eq!((&made["enabled"], &made["entry_paths"], &made["version"]), (&json!(true), &json!(["interactive"]), &json!(1)));
    assert_eq!((&made["address_redacted"], &made["observation"]["reachability"]), (&json!(false), &json!("not_checked")));
    assert_eq!(
        (&made["observation"]["credential_result"], &made["observation"]["credential_checked_at"]),
        (&json!("not_known"), &Value::Null)
    );
    let id = made["agent"].as_str().unwrap().rsplit('/').next().unwrap().to_owned();
    let path = format!("/v1/external-agents/{id}");

    let (status, read) = send(&app, Method::GET, &path, None, &[]).await;
    assert_eq!((status, &read), (StatusCode::OK, &made));
    let (status, list) = send(&app, Method::GET, &format!("/v1/external-agents?org={}", org_prn(org())), None, &[]).await;
    assert_eq!((status, &list["items"]), (StatusCode::OK, &json!([made])), "{list}");

    let (status, changed) = send(&app, Method::PATCH, &path, Some(json!({ "version": 1, "health_path": "", "entry_paths": [] })), &[]).await;
    assert_eq!((status, &changed["health_path"], &changed["entry_paths"]), (StatusCode::OK, &Value::Null, &json!([])), "{changed}");
    assert_eq!((&changed["url"], &changed["version"]), (&made["url"], &json!(2)));
    let (status, off) = send(&app, Method::PUT, &format!("{path}/enabled"), Some(json!({ "enabled": false })), &[]).await;
    assert_eq!((status, &off["enabled"]), (StatusCode::OK, &json!(false)));
    let (status, stale) = send(&app, Method::PUT, &format!("{path}/enabled"), Some(json!({ "enabled": true, "version": 1 })), &[]).await;
    assert_eq!((status, &stale["error"]["code"]), (StatusCode::CONFLICT, &json!("agent-version-mismatch")));
    let (status, gone) = send(&app, Method::DELETE, &path, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(gone["archived_at"].is_string());

    let (status, changes) = send(&app, Method::GET, &format!("{path}/changes"), None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    let rows = changes["items"].as_array().unwrap();
    assert_eq!(rows.iter().map(|r| r["action"].as_str().unwrap()).collect::<Vec<_>>(), ["archive", "disable", "update", "register"]);
    assert_eq!((&rows[0]["caller"], &rows[0]["api_key_id"]), (&json!(principal_prn(Uuid::from_u128(0x10))), &json!("key-1")));
    assert_eq!(rows[3]["url_change"]["new_origin"], json!("https://agent.example.com"));
}

#[tokio::test]
async fn a_read_only_caller_reads_no_path_and_writes_nothing() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let (_, made) = send(&router(&db, &["ManageExternalAgents"], true), Method::POST, "/v1/external-agents", Some(body("support")), &[]).await;
    let path = format!("/v1/external-agents/{}", made["agent"].as_str().unwrap().rsplit('/').next().unwrap());
    let app = router(&db, &["ReadAgents"], true);
    let (status, read) = send(&app, Method::GET, &path, None, &[]).await;
    assert_eq!((status, &read["url"], &read["health_path"]), (StatusCode::OK, &json!("https://agent.example.com"), &Value::Null));
    assert_eq!(read["address_redacted"], json!(true));
    for (method, path, body) in [
        (Method::POST, "/v1/external-agents".to_owned(), Some(body("b"))),
        (Method::PATCH, path.clone(), Some(json!({ "version": 1 }))),
        (Method::PUT, format!("{path}/enabled"), Some(json!({ "enabled": false }))),
        (Method::DELETE, path.clone(), None),
    ] {
        let (status, answer) = send(&app, method.clone(), &path, body, &[]).await;
        assert_eq!((status, &answer["error"]["code"]), (StatusCode::FORBIDDEN, &json!("forbidden")), "{method} {path}");
    }
}

/// A call that comes from the sandbox of an agent cannot write (spec 6.1). A read passes.
#[tokio::test]
async fn a_marked_write_is_refused() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, &["ManageExternalAgents"], true);
    let marker = [("paigasus-agent-egress", "1")];
    let (status, _) = send(&app, Method::POST, "/v1/external-agents", Some(body("support")), &marker).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// Spec 6.3 refuses `ManageExternalAgents` for agent egress. So a marked read counts only
/// `ReadAgents`, and its view is the reduced one.
#[tokio::test]
async fn a_marked_read_uses_only_read_agents() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, &["ManageExternalAgents", "ReadAgents"], true);
    let marker = [("paigasus-agent-egress", "1")];
    let (status, made) = send(&app, Method::POST, "/v1/external-agents", Some(body("support")), &[]).await;
    assert_eq!((status, &made["address_redacted"]), (StatusCode::CREATED, &json!(false)), "{made}");
    let one = format!("/v1/external-agents/{}", made["agent"].as_str().and_then(|prn| prn.rsplit('/').next()).expect("the id"));
    let all = format!("/v1/external-agents?org={}", org_prn(org()));
    let changes = format!("{one}/changes");

    let (status, read) = send(&app, Method::GET, &one, None, &marker).await;
    assert_eq!((status, &read["url"], &read["address_redacted"]), (StatusCode::OK, &json!("https://agent.example.com"), &json!(true)));
    let (status, list) = send(&app, Method::GET, &all, None, &marker).await;
    assert_eq!((status, &list["items"]), (StatusCode::OK, &json!([read])));
    for answer in [&read, &list] {
        assert!(!answer.to_string().contains("healthz"), "{answer}");
    }
    let digest = |page: &Value| page["items"][0]["url_change"]["new_url_sha256"].as_str().map(str::len);
    let (_, full) = send(&app, Method::GET, &changes, None, &[]).await;
    assert_eq!(digest(&full), Some(64), "{full}");
    let (status, page) = send(&app, Method::GET, &changes, None, &marker).await;
    assert_eq!((status, digest(&page).unwrap_or(0)), (StatusCode::OK, 0), "{page}");

    let app = router(&db, &["ManageExternalAgents"], true);
    for path in [&one, &all, &changes] {
        let (status, _) = send(&app, Method::GET, path, None, &marker).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
}

#[tokio::test]
async fn a_bad_body_names_its_field() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, &["ManageExternalAgents"], true);
    for (field, value) in [
        ("url", json!("https://agent.example.com/?a=b")),
        ("protocol", json!("a2a")),
        ("entry_paths", json!(["inbox"])),
        ("label", json!("mcp")),
    ] {
        let mut bad = body("support");
        bad[field] = value;
        let (status, answer) = send(&app, Method::POST, "/v1/external-agents", Some(bad), &[]).await;
        assert_eq!((status, &answer["error"]["code"]), (StatusCode::BAD_REQUEST, &json!("invalid-agent-field")), "{field}: {answer}");
        assert!(answer.to_string().contains(field), "{answer}");
    }
    let mut unknown = body("support");
    unknown["instructions"] = json!("x");
    let (status, _) = send(&app, Method::POST, "/v1/external-agents", Some(unknown), &[]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "an unknown field is refused");
}

#[tokio::test]
async fn with_no_iam_there_is_no_route() {
    let app = router(&DatabaseConnection::default(), &[], false);
    let (status, _) = send(&app, Method::GET, "/v1/external-agents", None, &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Register an agent. The answer is its path and its JSON form.
async fn registered(app: &Router) -> (String, Value) {
    let (status, made) = send(app, Method::POST, "/v1/external-agents", Some(body("support")), &[]).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let id = made["agent"].as_str().and_then(|prn| prn.rsplit('/').next()).expect("the id");
    (format!("/v1/external-agents/{id}"), made)
}

/// SMA-1047: the REST view shows the stored credential result and its time.
#[tokio::test]
async fn the_view_holds_the_credential_result() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, &["ManageExternalAgents"], true);
    let (agent, _) = registered(&app).await;
    db.execute_unprepared("UPDATE agent_observation SET credential_result = 'refused', credential_checked_at = 'epoch'::timestamptz + interval '1000 seconds'")
        .await
        .expect("store a result");
    let (status, read) = send(&app, Method::GET, &agent, None, &[]).await;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(
        (&read["observation"]["credential_result"], &read["observation"]["credential_checked_at"]),
        (&json!("refused"), &json!("1970-01-01T00:16:40Z"))
    );
}

#[tokio::test]
async fn put_and_delete_of_the_credential() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, &["ManageExternalAgents"], true);
    let (agent, made) = registered(&app).await;
    let path = format!("{agent}/credential");
    assert_eq!(made["credential_set"], json!(false));

    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let (status, set) = send(&app, Method::PUT, &path, Some(json!({ "version": 1, "credential": "CANARY-1045" })), &[]).await;
    assert_eq!((status, &set["credential_set"], &set["version"]), (StatusCode::OK, &json!(true), &json!(2)), "{set}");
    assert!(!set.to_string().contains("CANARY"), "{set}");
    let text = logs.text();
    assert!(text.contains("SetExternalAgentCredential") && !text.contains("CANARY"), "{text}");

    for query in ["", "?version=", "?version=x", "?version=-1"] {
        let (status, answer) = send(&app, Method::DELETE, &format!("{path}{query}"), None, &[]).await;
        assert_eq!((status, &answer["error"]["code"]), (StatusCode::BAD_REQUEST, &json!("invalid-query-parameter")), "{query}: {answer}");
    }
    let (status, stale) = send(&app, Method::DELETE, &format!("{path}?version=1"), None, &[]).await;
    assert_eq!((status, &stale["error"]["code"]), (StatusCode::CONFLICT, &json!("agent-version-mismatch")));
    let (_, read) = send(&app, Method::GET, &agent, None, &[]).await;
    assert_eq!(read, set, "no refused call changed the agent");

    let (status, cleared) = send(&app, Method::DELETE, &format!("{path}?version=2"), None, &[]).await;
    assert_eq!((status, &cleared["credential_set"], &cleared["version"]), (StatusCode::OK, &json!(false), &json!(3)), "{cleared}");
}

#[tokio::test]
async fn a_marked_credential_write_is_refused() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, &["ManageExternalAgents"], true);
    let (agent, _) = registered(&app).await;
    let path = format!("{agent}/credential");
    let (_, set) = send(&app, Method::PUT, &path, Some(json!({ "version": 1, "credential": "value" })), &[]).await;
    let marker = [("paigasus-agent-egress", "1")];
    for (method, path, body) in [
        (Method::PUT, path.clone(), Some(json!({ "version": 2, "credential": "other" }))),
        (Method::DELETE, format!("{path}?version=2"), None),
    ] {
        let (status, _) = send(&app, method.clone(), &path, body, &marker).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method}");
    }
    let (_, read) = send(&app, Method::GET, &agent, None, &[]).await;
    assert_eq!((&read, &read["credential_set"]), (&set, &json!(true)));
}

/// Spec 5.2: a body that serde refuses does not repeat the value, in the answer or in the log.
#[tokio::test]
async fn a_refused_body_does_not_repeat_the_value() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, &["ManageExternalAgents"], true);
    let (agent, made) = registered(&app).await;
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let (schema, field) = ("invalid-request-schema", "invalid-agent-field");
    let bodies = [
        (schema, json!({ "version": 1, "credential": ["CANARY-1045"] })),
        (schema, json!({ "version": 1, "credentialx": "CANARY-1045" })),
        (schema, json!({ "version": "CANARY-1045", "credential": "x" })),
        (field, json!({ "version": 1, "credential": "Bearer CANARY-1045" })),
    ];
    let with = |mut base: Value, bad: &Value| {
        base.as_object_mut().unwrap().extend(bad.as_object().unwrap().clone());
        base
    };
    let credential = format!("{agent}/credential");
    let mut calls = Vec::new();
    for (code, bad) in &bodies {
        calls.push((Method::PUT, credential.as_str(), *code, bad.clone()));
        calls.push((Method::PATCH, agent.as_str(), *code, with(json!({ "url": "https://other.example.com/" }), bad)));
        // A registration has no version. `enabled` is its field with the wrong type.
        let mut post = with(body("second"), bad);
        if let Some(version) = post.as_object_mut().unwrap().remove("version").filter(Value::is_string) {
            post["enabled"] = version;
        }
        calls.push((Method::POST, "/v1/external-agents", *code, post));
    }
    for (method, path, code, bad) in calls {
        let (status, answer) = send(&app, method.clone(), path, Some(bad.clone()), &[]).await;
        assert_eq!((status, &answer["error"]["code"]), (StatusCode::BAD_REQUEST, &json!(code)), "{method} {bad}");
        assert!(!answer.to_string().contains("CANARY"), "{answer}");
    }
    let text = logs.text();
    assert!(!text.contains("CANARY"), "{text}");
    let (_, read) = send(&app, Method::GET, &agent, None, &[]).await;
    assert_eq!(read, made);
    let (_, list) = send(&app, Method::GET, &format!("/v1/external-agents?org={}", org_prn(org())), None, &[]).await;
    assert_eq!(list["items"], json!([made]), "no refused body made an agent");
    // The capture works: the log of this thread has lines.
    assert!(!logs.text().is_empty());
}

/// Spec 5.2: a string sets the credential, `null` removes it, and an absent field says nothing.
#[tokio::test]
async fn the_patch_body_has_three_credential_states() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, &["ManageExternalAgents"], true);
    let (agent, _) = registered(&app).await;
    let url = |n: u8| format!("https://agent-{n}.example.com/run");

    let set = json!({ "version": 1, "url": url(1), "credential": "CANARY-1045" });
    let (status, set) = send(&app, Method::PATCH, &agent, Some(set), &[]).await;
    assert_eq!((status, &set["credential_set"], &set["url"]), (StatusCode::OK, &json!(true), &json!(url(1))), "{set}");
    assert!(!set.to_string().contains("CANARY"), "{set}");

    let (status, answer) = send(&app, Method::PATCH, &agent, Some(json!({ "version": 2, "url": url(2) })), &[]).await;
    assert_eq!((status, &answer["error"]["code"]), (StatusCode::BAD_REQUEST, &json!("agent-credential-decision-required")), "{answer}");
    for credential in [json!("other"), Value::Null] {
        let no_url = json!({ "version": 2, "description": "changed", "credential": credential });
        let (status, answer) = send(&app, Method::PATCH, &agent, Some(no_url), &[]).await;
        assert_eq!((status, &answer["error"]["code"]), (StatusCode::BAD_REQUEST, &json!("invalid-agent-field")), "{answer}");
    }
    let (_, read) = send(&app, Method::GET, &agent, None, &[]).await;
    assert_eq!(read, set, "no refused call changed the agent");

    let remove = json!({ "version": 2, "url": url(2), "credential": null });
    let (status, removed) = send(&app, Method::PATCH, &agent, Some(remove), &[]).await;
    assert_eq!((status, &removed["credential_set"], &removed["url"]), (StatusCode::OK, &json!(false), &json!(url(2))), "{removed}");
}

/// In a registration, `null` is the same as an absent field.
#[tokio::test]
async fn the_register_body_takes_a_credential() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, &["ManageExternalAgents"], true);
    for (label, credential, credential_set) in [("a", Value::Null, false), ("b", json!("CANARY-1045"), true)] {
        let mut request = body(label);
        request["credential"] = credential;
        let (status, made) = send(&app, Method::POST, "/v1/external-agents", Some(request), &[]).await;
        assert_eq!((status, &made["credential_set"], &made["version"]), (StatusCode::CREATED, &json!(credential_set), &json!(1)), "{made}");
        assert!(!made.to_string().contains("CANARY"), "{made}");
    }
}

/// SMA-1050: the REST form of the declared and the detected framework.
#[tokio::test]
async fn put_of_the_declared_framework_and_the_view_of_a_detection() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let app = router(&db, &["ManageExternalAgents"], true);
    let (agent, made) = registered(&app).await;
    let none = json!({ "framework": "unknown", "source": "none", "unknown_reason": "no-observation" });
    assert_eq!((&made["declared_framework"], &made["effective_framework"]), (&Value::Null, &none));
    assert_eq!((&made["observation"]["framework"], &made["observation"]["framework_history"]), (&Value::Null, &json!([])));

    let path = format!("{agent}/declared-framework");
    let (status, set) = send(&app, Method::PUT, &path, Some(json!({ "version": 1, "framework": "My own" })), &[]).await;
    assert_eq!((status, &set["declared_framework"], &set["version"]), (StatusCode::OK, &json!("My own"), &json!(2)), "{set}");
    assert_eq!(set["effective_framework"], json!({ "framework": "My own", "source": "declared", "unknown_reason": "" }));
    for (body, status, code) in [
        (json!({ "version": 1, "framework": "x" }), StatusCode::CONFLICT, "agent-version-mismatch"),
        (json!({ "version": 2, "framework": " x" }), StatusCode::BAD_REQUEST, "invalid-agent-field"),
    ] {
        let (got, answer) = send(&app, Method::PUT, &path, Some(body), &[]).await;
        assert_eq!((got, &answer["error"]["code"]), (status, &json!(code)), "{answer}");
    }
    for body in [json!({ "framework": "x" }), json!({ "version": 2 })] {
        let (status, answer) = send(&app, Method::PUT, &path, Some(body), &[]).await;
        assert!(status.is_client_error(), "the two fields are necessary: {answer}");
    }
    let marked = [("paigasus-agent-egress", "1")];
    let (status, _) = send(&app, Method::PUT, &path, Some(json!({ "version": 2, "framework": "" })), &marked).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send(&router(&db, &["ReadAgents"], true), Method::PUT, &path, Some(json!({ "version": 2, "framework": "" })), &[]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    db.execute_unprepared(
        "UPDATE agent_observation SET detected_framework = 'strands', detected_version = '1.2', detected_confidence = 'high', \
         detected_first_at = 'epoch'::timestamptz + interval '1000 seconds', detected_last_at = 'epoch'::timestamptz + interval '2000 seconds', \
         detected_evidence = '[{\"signal\":\"ag_ui_stream\",\"rule\":\"r\",\"value\":\"v\"}]', \
         detected_history = '[{\"framework\":\"unknown\",\"version\":null,\"confidence\":null,\"first_us\":0,\"last_us\":1000000}]'",
    )
    .await
    .expect("store a detection");
    let (status, clear) = send(&app, Method::PUT, &path, Some(json!({ "version": 2, "framework": "" })), &[]).await;
    assert_eq!((status, &clear["declared_framework"]), (StatusCode::OK, &Value::Null), "{clear}");
    assert_eq!(clear["effective_framework"], json!({ "framework": "strands", "source": "detected", "unknown_reason": "" }));
    assert_eq!(
        clear["observation"]["framework"],
        json!({
            "framework": "strands", "version": "1.2", "confidence": "high", "first_at": "1970-01-01T00:16:40Z", "last_at": "1970-01-01T00:33:20Z",
            "evidence": [{ "signal": "ag_ui_stream", "rule": "r", "value": "v", "observed_at": "1970-01-01T00:33:20Z" }],
        })
    );
    assert_eq!(
        clear["observation"]["framework_history"],
        json!([{ "framework": "unknown", "version": null, "confidence": null, "first_at": "1970-01-01T00:00:00Z", "last_at": "1970-01-01T00:00:01Z" }])
    );
}
