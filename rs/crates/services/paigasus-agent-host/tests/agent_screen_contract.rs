// SPDX-License-Identifier: Apache-2.0

//! SMA-793 § 9, the screen contract, agent host half: `GatewayToolCallScreen` sends exactly the
//! contract request (`fixtures/agent_screen/request.json`) and parses the contract response. The
//! gateway half (`paigasus-gateway/tests/agent_screen_contract.rs`) runs the real route on the
//! same two files.
//!
//! The route path (`route.txt`) and the disabled answer (`response_disabled.json`) are contract
//! fixtures too. The other tests pin the failure map (A2): every failure is an error, never a
//! default result.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::post;
use futures::StreamExt;
use paigasus_agent_host::adapters::helikon::gateway_model::{gateway_client, read_key};
use paigasus_agent_host::adapters::permissions::screen_client::{GatewayToolCallScreen, MAX_MESSAGE_BYTES, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, SCREEN_PATH, SCREEN_TIMEOUT};
use paigasus_agent_host::config::GatewayConfig;
use paigasus_agent_host_core::ids::{AgentId, PrincipalId, RunId, ThreadId};
use paigasus_agent_host_core::permission::{Detection, RiskTier, ScreenCallError, ScreenFinding, ScreenMessages, ScreenResult, Severity, ToolCall, ToolCallScreen};
use serde_json::{Value, json};
use uuid::Uuid;

const REQUEST: &str = include_str!("fixtures/agent_screen/request.json");
const RESPONSE: &str = include_str!("fixtures/agent_screen/response.json");
const RESPONSE_DISABLED: &str = include_str!("fixtures/agent_screen/response_disabled.json");
const ROUTE: &str = include_str!("fixtures/agent_screen/route.txt");
const KEY: &str = "pgs_sk_agent_host";
const ORG: u128 = 0x0190_a100_0000_7000_8000_0000_0000_00a1;

/// The call of the contract request.
fn contract_call() -> ToolCall {
    let org = Uuid::from_u128(ORG);
    ToolCall {
        agent: AgentId::new(org, Uuid::from_u128(0xa6)),
        principal: PrincipalId::parse("prn:pgs:iam:::principal/0190A1E5-0000-7000-8000-0000000000AA").unwrap(),
        run: RunId::new(org, Uuid::from_u128(0x77)),
        thread: ThreadId::parse("0190a1e5-0000-7000-8000-0000000000f1").unwrap(),
        turn: 2,
        call_index: 0,
        tool: "fetch".to_owned(),
        tier: Some(RiskTier::ExternalWrite),
        args: json!({"url": 42}),
        schema: Some(Arc::new(json!({"type": "object", "properties": {"url": {"type": "string"}}, "required": ["url"]}))),
        messages: Arc::new(ScreenMessages {
            instructions: "You read web pages.".to_owned(),
            first_user: "Summarise the page.".to_owned(),
            latest_user: "Go on.".to_owned(),
        }),
    }
}

/// What the fake gateway got: the body and the `Authorization` header.
#[derive(Default)]
struct Seen {
    bodies: Vec<Value>,
    auth: Vec<String>,
}

/// One scripted answer of the fake gateway.
#[derive(Clone)]
struct Answer {
    status: StatusCode,
    body: Vec<u8>,
    /// The wait before the status line.
    delay: Duration,
    /// When set, the body goes out one byte at each interval.
    drip: Option<Duration>,
    /// When set, a `Location` header (a redirect target).
    location: Option<&'static str>,
}

fn answer(status: StatusCode, body: impl Into<Vec<u8>>) -> Answer {
    Answer {
        status,
        body: body.into(),
        delay: Duration::ZERO,
        drip: None,
        location: None,
    }
}

/// Serve `answer` on the screen route (POST and GET). Returns the base URL and the record.
async fn fake_gateway(answer: Answer) -> (String, Arc<Mutex<Seen>>) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let (post_seen, get_seen) = (Arc::clone(&seen), Arc::clone(&seen));
    let (post_answer, get_answer) = (answer.clone(), answer);
    let app = Router::new().route(
        SCREEN_PATH,
        post(move |headers: HeaderMap, body: Bytes| {
            let seen = Arc::clone(&post_seen);
            let a = post_answer.clone();
            async move {
                {
                    let mut s = seen.lock().unwrap();
                    s.bodies.push(serde_json::from_slice(&body).expect("the client sends JSON"));
                    s.auth.push(headers.get(header::AUTHORIZATION).map(|v| v.to_str().unwrap().to_owned()).unwrap_or_default());
                }
                tokio::time::sleep(a.delay).await;
                let mut response = match a.drip {
                    None => (a.status, [(header::CONTENT_TYPE, "application/json")], a.body).into_response(),
                    Some(every) => {
                        let bytes = futures::stream::iter(a.body.into_iter().map(|b| Ok::<_, std::io::Error>(Bytes::from(vec![b])))).then(move |chunk| async move {
                            tokio::time::sleep(every).await;
                            chunk
                        });
                        (a.status, [(header::CONTENT_TYPE, "application/json")], axum::body::Body::from_stream(bytes)).into_response()
                    }
                };
                if let Some(location) = a.location {
                    response.headers_mut().insert(header::LOCATION, header::HeaderValue::from_static(location));
                }
                response
            }
        })
        .get(move |headers: HeaderMap| {
            let seen = Arc::clone(&get_seen);
            let a = get_answer.clone();
            async move {
                seen.lock()
                    .unwrap()
                    .auth
                    .push(headers.get(header::AUTHORIZATION).map(|v| v.to_str().unwrap().to_owned()).unwrap_or_default());
                tokio::time::sleep(a.delay).await;
                a.status.into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), seen)
}

/// The client as the agent host builds it: `gateway_client` and `read_key` over a key file.
fn screen_for(base_url: &str, read_timeout_ms: u64) -> (GatewayToolCallScreen, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let key_file = dir.path().join("key");
    std::fs::write(&key_file, format!("{KEY}\n")).unwrap();
    let cfg: GatewayConfig = serde_json::from_value(json!({
        "base_url": base_url,
        "api_key_file": key_file.to_str().unwrap(),
        "connect_timeout_ms": 500,
        "read_timeout_ms": read_timeout_ms,
    }))
    .unwrap();
    let client = gateway_client(&cfg).expect("client");
    let key = read_key(&cfg.api_key_file).expect("key");
    // A trailing slash on the base URL does not double the slash of the path.
    (GatewayToolCallScreen::new(client, format!("{base_url}/"), key), dir)
}

#[tokio::test]
async fn the_screen_client_sends_the_contract_request_and_parses_the_response() {
    let (url, seen) = fake_gateway(answer(StatusCode::OK, RESPONSE)).await;
    let (screen, _dir) = screen_for(&url, 5_000);
    let got = screen.screen(&contract_call()).await.expect("screens");
    assert_eq!(
        got,
        ScreenResult {
            detection: Detection::On,
            findings: vec![ScreenFinding {
                kind: "invalid_args".to_owned(),
                severity: Severity::Low,
                detector: "invalid_args".to_owned(),
            }],
        }
    );
    let seen = seen.lock().unwrap();
    let want: Value = serde_json::from_str(REQUEST).unwrap();
    assert_eq!(seen.bodies, vec![want], "the body is the contract request");
    assert_eq!(seen.auth, vec![format!("Bearer {KEY}")]);
}

#[tokio::test]
async fn a_disabled_screen_and_no_tool_schema_parse() {
    // The gateway half pins this fixture to `ScreenResponse::disabled()`.
    let (url, seen) = fake_gateway(answer(StatusCode::OK, RESPONSE_DISABLED)).await;
    let (screen, _dir) = screen_for(&url, 5_000);
    let mut call = contract_call();
    call.schema = None;
    let got = screen.screen(&call).await.expect("screens");
    assert_eq!(got.detection, Detection::Disabled);
    assert!(got.findings.is_empty());
    assert_eq!(seen.lock().unwrap().bodies[0]["tool_schema"], Value::Null);
}

#[tokio::test]
async fn a_status_that_is_not_2xx_is_refused() {
    for status in [
        StatusCode::FORBIDDEN,
        StatusCode::UNAUTHORIZED,
        StatusCode::BAD_REQUEST,
        StatusCode::SERVICE_UNAVAILABLE,
        StatusCode::PAYLOAD_TOO_LARGE,
    ] {
        // The refusal body is a valid screen answer: the status alone decides.
        let (url, _) = fake_gateway(answer(status, RESPONSE)).await;
        let (screen, _dir) = screen_for(&url, 5_000);
        let got = screen.screen(&contract_call()).await;
        assert!(matches!(got, Err(ScreenCallError::Refused(code)) if code == status.as_u16()), "{status}: {got:?}");
    }
}

#[tokio::test]
async fn a_bad_answer_is_a_decode_error() {
    let too_large = format!(r#"{{"detection":"on","findings":[],"pad":"{}"}}"#, "x".repeat(MAX_RESPONSE_BYTES));
    for body in [
        "not json".to_owned(),
        r#"{"detection":"on","findings":[{"kind":"k","severity":"critical","detector":"d"}],"max_severity":3}"#.to_owned(),
        r#"{"detection":"later","findings":[],"max_severity":-1}"#.to_owned(),
        too_large,
    ] {
        let (url, _) = fake_gateway(answer(StatusCode::OK, body.clone())).await;
        let (screen, _dir) = screen_for(&url, 5_000);
        let got = screen.screen(&contract_call()).await;
        assert!(matches!(got, Err(ScreenCallError::Decode(_))), "{}: {got:?}", &body[..body.len().min(80)]);
    }
}

#[tokio::test]
async fn a_slow_gateway_is_a_timeout() {
    let mut slow = answer(StatusCode::OK, RESPONSE);
    slow.delay = Duration::from_secs(3);
    let (url, _) = fake_gateway(slow).await;
    let (screen, _dir) = screen_for(&url, 1_000);
    assert_eq!(screen.screen(&contract_call()).await, Err(ScreenCallError::Timeout));
}

#[tokio::test]
async fn no_gateway_is_unavailable_and_the_error_names_no_url() {
    // A port with no listener.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let url = format!("http://127.0.0.1:{port}");
    let (screen, _dir) = screen_for(&url, 1_000);
    let got = screen.screen(&contract_call()).await;
    let Err(ScreenCallError::Unavailable(text)) = &got else { panic!("{got:?}") };
    assert!(!text.contains(&port.to_string()), "{text}");
    assert!(matches!(screen.health().await, Err(ScreenCallError::Unavailable(_))));
}

#[tokio::test]
async fn the_health_call_needs_a_2xx() {
    let (url, seen) = fake_gateway(answer(StatusCode::NO_CONTENT, Vec::new())).await;
    let (screen, _dir) = screen_for(&url, 5_000);
    screen.health().await.expect("204 is healthy");
    assert_eq!(seen.lock().unwrap().auth, vec![format!("Bearer {KEY}")]);
    let (url, _) = fake_gateway(answer(StatusCode::FORBIDDEN, Vec::new())).await;
    let (screen, _dir) = screen_for(&url, 5_000);
    assert_eq!(screen.health().await, Err(ScreenCallError::Refused(403)));
}

#[tokio::test]
async fn no_error_and_no_debug_output_holds_the_arguments_or_the_key() {
    let marker = "zq-screen-arg-marker-44e1";
    let mut call = contract_call();
    call.args = json!({"url": marker});
    for body in ["not json", r#"{"detection":"x","findings":[]}"#] {
        let (url, _) = fake_gateway(answer(StatusCode::OK, body)).await;
        let (screen, _dir) = screen_for(&url, 5_000);
        let err = screen.screen(&call).await.unwrap_err();
        let text = format!("{err} {err:?} {screen:?}");
        assert!(!text.contains(marker) && !text.contains(KEY), "{text}");
    }
}

/// The gateway client follows no redirect: a 302 with a target is a transport error.
#[tokio::test]
async fn a_redirect_is_unavailable() {
    let mut redirect = answer(StatusCode::FOUND, RESPONSE);
    redirect.location = Some("http://127.0.0.1:1/elsewhere");
    let (url, seen) = fake_gateway(redirect).await;
    let (screen, _dir) = screen_for(&url, 5_000);
    let got = screen.screen(&contract_call()).await;
    assert!(matches!(got, Err(ScreenCallError::Unavailable(_))), "{got:?}");
    assert_eq!(seen.lock().unwrap().bodies.len(), 1, "one call, no follow");
}

#[test]
fn the_screen_path_is_the_contract_route() {
    assert_eq!(SCREEN_PATH, ROUTE.trim_end(), "the gateway half posts to the same route.txt");
}

/// The gateway reads a missing latest turn as `None`. The client sends `null` when the latest turn
/// is empty or is the first turn, and the text otherwise.
#[tokio::test]
async fn the_latest_user_turn_is_null_when_it_is_empty_or_the_first_turn() {
    let (url, seen) = fake_gateway(answer(StatusCode::OK, RESPONSE)).await;
    let (screen, _dir) = screen_for(&url, 5_000);
    let with = |latest: &str| {
        let mut call = contract_call();
        call.messages = Arc::new(ScreenMessages {
            instructions: "You read web pages.".to_owned(),
            first_user: "Summarise the page.".to_owned(),
            latest_user: latest.to_owned(),
        });
        call
    };
    for latest in ["", "Summarise the page.", "Go on."] {
        screen.screen(&with(latest)).await.expect("screens");
    }
    let seen = seen.lock().unwrap();
    let got: Vec<&Value> = seen.bodies.iter().map(|b| &b["messages"]["latest_user"]).collect();
    assert_eq!(got, vec![&Value::Null, &Value::Null, &json!("Go on.")]);
}

/// A long message is cut to `MAX_MESSAGE_BYTES` on a char boundary before the send.
#[tokio::test]
async fn a_long_message_is_cut_on_a_char_boundary_before_the_send() {
    let (url, seen) = fake_gateway(answer(StatusCode::OK, RESPONSE)).await;
    let (screen, _dir) = screen_for(&url, 5_000);
    let mut call = contract_call();
    // One ASCII byte, then 3-byte chars: the bound falls inside a char.
    let long = format!("a{}", "\u{20ac}".repeat(MAX_MESSAGE_BYTES));
    call.messages = Arc::new(ScreenMessages {
        instructions: long.clone(),
        first_user: long.clone(),
        latest_user: format!("{long}b"),
    });
    screen.screen(&call).await.expect("screens");
    let seen = seen.lock().unwrap();
    let m = &seen.bodies[0]["messages"];
    for field in ["instructions", "first_user", "latest_user"] {
        let text = m[field].as_str().unwrap();
        assert!(text.len() <= MAX_MESSAGE_BYTES && text.len() > MAX_MESSAGE_BYTES - 3, "{field}: {}", text.len());
        assert!(long.starts_with(text), "{field} is a prefix of the text");
    }
}

/// Arguments that make the body larger than the gateway limit are refused with 413 before the
/// send: the gateway gets no call.
#[tokio::test]
async fn a_body_over_the_gateway_limit_is_refused_before_the_send() {
    let (url, seen) = fake_gateway(answer(StatusCode::OK, RESPONSE)).await;
    let (screen, _dir) = screen_for(&url, 5_000);
    let mut call = contract_call();
    call.args = json!({"blob": "x".repeat(MAX_REQUEST_BYTES)});
    assert_eq!(screen.screen(&call).await, Err(ScreenCallError::Refused(413)));
    assert!(seen.lock().unwrap().bodies.is_empty(), "no network call");
}

/// A gateway that sends the answer one byte at a time never hits the read time-out. The total
/// bound `SCREEN_TIMEOUT` ends the call.
#[tokio::test]
async fn a_slow_drip_answer_ends_at_the_total_bound() {
    let mut drip = answer(StatusCode::OK, format!("{}{RESPONSE}", " ".repeat(40)));
    drip.drip = Some(Duration::from_millis(200));
    let (url, _) = fake_gateway(drip).await;
    let (screen, _dir) = screen_for(&url, 1_000);
    let started = Instant::now();
    assert_eq!(screen.screen(&contract_call()).await, Err(ScreenCallError::Timeout));
    let took = started.elapsed();
    assert!(took >= SCREEN_TIMEOUT && took < SCREEN_TIMEOUT + Duration::from_secs(2), "{took:?}");
}

/// A health call that waits for the status line longer than `SCREEN_TIMEOUT` ends at the bound,
/// although the read time-out is longer.
#[tokio::test]
async fn a_slow_health_call_ends_at_the_total_bound() {
    let mut slow = answer(StatusCode::NO_CONTENT, Vec::new());
    slow.delay = SCREEN_TIMEOUT + Duration::from_secs(5);
    let (url, _) = fake_gateway(slow).await;
    let (screen, _dir) = screen_for(&url, 60_000);
    let started = Instant::now();
    assert_eq!(screen.health().await, Err(ScreenCallError::Timeout));
    assert!(started.elapsed() < SCREEN_TIMEOUT + Duration::from_secs(2));
}
