// SPDX-License-Identifier: Apache-2.0

//! The webhook channel against a local HTTPS receiver (spec §5.7). No Docker: the receiver runs
//! on a loopback port with its own `rcgen` CA, and a test lookup maps `receiver.test` to
//! `127.0.0.1`.

mod support;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures::future::BoxFuture;
use jiff::Timestamp;
use paigasus_agent_host::adapters::approvals::decision_data::approval_request_data;
use paigasus_agent_host::adapters::outbox::webhook::{WebhookChannel, WebhookSettings};
use paigasus_agent_host_core::deferral::ArgsHash;
use paigasus_agent_host_core::ids::{AgentId, CallId, DeferralId, InboxId, OutboxMessageId, PendingCallId, PrincipalId, RunId, ThreadId};
use paigasus_agent_host_core::outbox::{ApprovalRequestPayload, Channel, ChannelKind, ChannelSnapshot, ClaimedItem, ClaimedSend, FaultReason, OutboxKind, OutboxPayload, SendResult, WebhookSecret};
use paigasus_net_guard::Lookup;
use rustls::crypto::CryptoProvider;
use rustls::crypto::aws_lc_rs::kx_group;
use support::tls_receiver::{HOST, TlsReceiver};
use uuid::Uuid;

const BODY: &str = "the private body text";

/// Maps [`HOST`] to `127.0.0.1`. Every other name fails to resolve.
struct TestLookup;

impl Lookup for TestLookup {
    fn lookup(&self, host: &str, port: u16) -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
        let answer = if host == HOST {
            Ok(vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)])
        } else {
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no such test host"))
        };
        Box::pin(async move { answer })
    }
}

fn settings(receiver: &TlsReceiver, allow_private: bool) -> WebhookSettings {
    WebhookSettings {
        connect_timeout: Duration::from_secs(5),
        total_timeout: Duration::from_secs(10),
        allow_private_targets: allow_private,
        extra_roots: vec![receiver.ca()],
        lookup: Arc::new(TestLookup),
        digest_item_max_chars: 5,
    }
}

fn secret(byte: u8) -> WebhookSecret {
    WebhookSecret::new(vec![byte; 32])
}

fn claim(target: &str) -> ClaimedSend {
    let org = Uuid::from_u128(0x0a);
    ClaimedSend {
        head: Uuid::from_u128(0x01),
        attempts: 1,
        claim_seq: 1,
        digest_id: None,
        channel: ChannelSnapshot {
            id: Uuid::from_u128(0x02),
            kind: ChannelKind::Webhook,
            target: target.to_string(),
            org,
            principal: PrincipalId::from_uuid(Uuid::from_u128(0x03)),
            secret: Some(vec![0; 8]),
            previous_secret: None,
        },
        items: vec![ClaimedItem {
            delivery: Uuid::from_u128(0x01),
            message: OutboxMessageId::from_uuid(Uuid::from_u128(0x04)),
            seq: 1,
            kind: OutboxKind::Message,
            inbox: InboxId::new(org, Uuid::from_u128(0x05)),
            agent: AgentId::new(org, Uuid::from_u128(0x06)),
            agent_name: "helper".into(),
            thread: ThreadId::from_uuid(Uuid::from_u128(0x07)),
            run: RunId::new(org, Uuid::from_u128(0x08)),
            subject: Some("hello".into()),
            body: BODY.into(),
            payload: serde_json::json!({"kind": "message", "subject": "hello", "body": BODY}),
            created_at: Timestamp::from_second(1_800_000_000).unwrap(),
        }],
    }
}

fn hmac_b64(secret: &WebhookSecret, signed: &[u8]) -> String {
    let mut mac = <hmac::Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(secret.as_bytes()).expect("an HMAC key of any length");
    hmac::Mac::update(&mut mac, signed);
    STANDARD.encode(hmac::Mac::finalize(mac).into_bytes())
}

#[tokio::test]
async fn the_signature_verifies_with_the_secret() {
    let receiver = TlsReceiver::start(200).await;
    let channel = WebhookChannel::new(settings(&receiver, true)).expect("build the channel");
    let (current, previous) = (secret(1), secret(2));
    let result = channel.send(&claim(&receiver.url("/hook")), &[current.clone(), previous.clone()]).await;
    assert_eq!(result, SendResult::Sent { provider_id: None });

    let got = receiver.received();
    assert_eq!(got.len(), 1);
    let r = &got[0];
    assert_eq!((r.method.as_str(), r.path.as_str()), ("POST", "/hook"));
    assert_eq!(r.header("content-type"), Some("application/cloudevents+json"));
    let id = r.header("webhook-id").expect("webhook-id");
    let ts = r.header("webhook-timestamp").expect("webhook-timestamp");
    let event = paigasus_cloudevents::parse(&r.body).expect("a CloudEvent body");
    assert_eq!(id, event.id());
    assert_eq!(id, Uuid::from_u128(0x04).hyphenated().to_string());
    let now = Timestamp::now().as_second();
    assert!((now - ts.parse::<i64>().expect("Unix seconds")).abs() < 60, "{ts}");

    let mut signed = format!("{id}.{ts}.").into_bytes();
    signed.extend_from_slice(&r.body);
    let header = r.header("webhook-signature").expect("webhook-signature");
    let parts: Vec<&str> = header.split(' ').collect();
    assert_eq!(parts, vec![format!("v1,{}", hmac_b64(&current, &signed)), format!("v1,{}", hmac_b64(&previous, &signed))]);
}

/// The token of the approval request fixture. It is fake.
const TOKEN: &str = "v1.APPROVALTOKENBODY.APPROVALTOKENMAC";

/// The payload of an approval request, as the defer commit writes it. The raw args held a secret
/// (`RAW-SECRET-VALUE`); the display copy holds only the redacted form.
fn approval_payload() -> OutboxPayload {
    OutboxPayload::ApprovalRequest(Box::new(ApprovalRequestPayload {
        pending_call: PendingCallId::from_uuid(Uuid::from_u128(0x31)),
        deferral_id: DeferralId::parse("def-1").expect("a deferral id"),
        call_id: CallId::parse("call_1").expect("a call id"),
        tool: "send_mail".into(),
        prompt: "The agent wants to run the tool `send_mail`. A policy needs your approval for this call.".into(),
        display_args: "{\"api_key\":\"[redacted]\",\"to\":\"x\"}".into(),
        display_truncated: false,
        args_hash: ArgsHash::from_bytes([0xab; 32]),
        expires_at: "2026-12-18T10:00:01Z".parse().expect("a time"),
        approval_url: format!("https://approve.example.test/approvals/{TOKEN}"),
        token: TOKEN.into(),
        inbox_prn: InboxId::new(Uuid::from_u128(0x0a), Uuid::from_u128(0x05)).as_prn().canonical(),
        agent_id: AgentId::new(Uuid::from_u128(0x0a), Uuid::from_u128(0x06)),
        agent_name: "helper".into(),
    }))
}

/// The approval request is one signed CloudEvent: the spec type and source, the outbox message id
/// as `id`, the thread, the run as `correlationid`, and the proto3 JSON of `ApprovalRequest` as
/// `data`. The raw args are not in it.
#[tokio::test]
async fn an_approval_request_is_a_signed_cloudevent() {
    let receiver = TlsReceiver::start(200).await;
    let channel = WebhookChannel::new(settings(&receiver, true)).expect("build the channel");
    let mut c = claim(&receiver.url("/hook"));
    let payload = approval_payload();
    c.items[0].kind = OutboxKind::ApprovalRequest;
    c.items[0].subject = Some("Approval needed: helper wants to run send_mail".into());
    c.items[0].payload = serde_json::to_value(&payload).expect("the payload as JSON");
    let current = secret(1);
    assert_eq!(channel.send(&c, std::slice::from_ref(&current)).await, SendResult::Sent { provider_id: None });

    let got = receiver.received();
    assert_eq!(got.len(), 1);
    let r = &got[0];
    let event = paigasus_cloudevents::parse(&r.body).expect("a CloudEvent body");
    assert_eq!(event.ty(), "agents.outbox.approval_request");
    assert_eq!(event.source(), "urn:paigasus:agents:outbox");
    assert_eq!(event.id(), Uuid::from_u128(0x04).hyphenated().to_string());
    assert_eq!(event.threadid(), Some(Uuid::from_u128(0x07).hyphenated().to_string().as_str()));
    assert_eq!(event.correlationid(), Some(c.items[0].run.as_prn().canonical().as_str()));

    let id = r.header("webhook-id").expect("webhook-id");
    assert_eq!(id, event.id());
    let ts = r.header("webhook-timestamp").expect("webhook-timestamp");
    let mut signed = format!("{id}.{ts}.").into_bytes();
    signed.extend_from_slice(&r.body);
    assert_eq!(r.header("webhook-signature"), Some(format!("v1,{}", hmac_b64(&current, &signed)).as_str()));

    let data = event.data().expect("data");
    assert_eq!(data["token"], TOKEN);
    assert_eq!(data["approvalUrl"], format!("https://approve.example.test/approvals/{TOKEN}"));
    assert_eq!(data["deferralId"], "def-1");
    assert_eq!(data["agentName"], "helper");
    assert_eq!(Some(data), approval_request_data(&payload).as_ref());
    for key in ["args", "rawArgs", "subject", "body"] {
        assert!(data.get(key).is_none(), "`{key}` is in the data");
    }
    let text = String::from_utf8_lossy(&r.body);
    assert!(!text.contains("RAW-SECRET-VALUE"), "the raw args are in the body");
}

/// An approval request whose payload is not an approval request is never sent: the send is a
/// permanent error, and the error text holds no token.
#[tokio::test]
async fn an_approval_request_with_a_bad_payload_is_a_permanent_error() {
    let receiver = TlsReceiver::start(200).await;
    let channel = WebhookChannel::new(settings(&receiver, true)).expect("build the channel");
    let mut c = claim(&receiver.url("/hook"));
    c.items[0].kind = OutboxKind::ApprovalRequest;
    let mut bad = serde_json::to_value(approval_payload()).expect("the payload as JSON");
    bad["args_hash"] = serde_json::json!("not hex");
    for payload in [bad, serde_json::json!({"kind": "message", "subject": null, "body": "b"})] {
        c.items[0].payload = payload;
        let result = channel.send(&c, &[secret(1)]).await;
        let SendResult::Permanent(text) = &result else { panic!("{result:?}") };
        assert!(!text.contains("APPROVALTOKEN") && !text.contains("approve.example"), "{text}");
    }
    assert_eq!(receiver.requests(), 0);
}

/// A digest: `webhook-id` is the digest id, the signature covers it, and each item body is cut to
/// `digest_item_max_chars`.
#[tokio::test]
async fn a_digest_uses_the_digest_id_as_webhook_id() {
    let receiver = TlsReceiver::start(200).await;
    let channel = WebhookChannel::new(settings(&receiver, true)).expect("build the channel");
    let mut c = claim(&receiver.url("/hook"));
    c.digest_id = Some(Uuid::from_u128(0xd1));
    let mut second = c.items[0].clone();
    second.message = OutboxMessageId::from_uuid(Uuid::from_u128(0x14));
    second.seq = 2;
    c.items.push(second);
    let current = secret(1);
    assert_eq!(channel.send(&c, std::slice::from_ref(&current)).await, SendResult::Sent { provider_id: None });
    let got = receiver.received();
    let r = &got[0];
    let id = r.header("webhook-id").expect("webhook-id");
    assert_eq!(id, Uuid::from_u128(0xd1).hyphenated().to_string());
    let event = paigasus_cloudevents::parse(&r.body).expect("a CloudEvent body");
    assert_eq!((event.id(), event.ty()), (id, "agents.outbox.digest"));
    let items = event.data().expect("data")["items"].as_array().expect("items").clone();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["body"], BODY[..5]);
    let ts = r.header("webhook-timestamp").expect("webhook-timestamp");
    let mut signed = format!("{id}.{ts}.").into_bytes();
    signed.extend_from_slice(&r.body);
    assert_eq!(r.header("webhook-signature"), Some(format!("v1,{}", hmac_b64(&current, &signed)).as_str()));
}

#[tokio::test]
async fn a_host_name_that_resolves_to_a_private_address_is_a_channel_fault() {
    let receiver = TlsReceiver::start(200).await;
    let channel = WebhookChannel::new(settings(&receiver, false)).expect("build the channel");
    let result = channel.send(&claim(&receiver.url("/hook")), &[secret(1)]).await;
    assert!(
        matches!(
            result,
            SendResult::ChannelFault {
                reason: FaultReason::Target,
                host_wide: false,
                ..
            }
        ),
        "{result:?}"
    );
    if let SendResult::ChannelFault { detail, .. } = &result {
        assert_eq!(detail, "target not allowed or not reachable");
    }
    assert_eq!(receiver.requests(), 0);
}

#[tokio::test]
async fn a_private_ip_literal_target_is_a_channel_fault() {
    // An IP literal never reaches the resolver, so the send checks it itself.
    let receiver = TlsReceiver::start(200).await;
    let channel = WebhookChannel::new(settings(&receiver, false)).expect("build the channel");
    for target in [
        format!("https://127.0.0.1:{}/hook", receiver.port()),
        format!("https://[::ffff:127.0.0.1]:{}/hook", receiver.port()),
        format!("https://2130706433:{}/hook", receiver.port()),
    ] {
        let result = channel.send(&claim(&target), &[secret(1)]).await;
        assert!(matches!(result, SendResult::ChannelFault { reason: FaultReason::Target, .. }), "{target}: {result:?}");
    }
    assert_eq!(receiver.requests(), 0);
    // With the development flag, the same IP literal is reached (the leaf has an IP SAN).
    let open = WebhookChannel::new(settings(&receiver, true)).expect("build the channel");
    let result = open.send(&claim(&format!("https://127.0.0.1:{}/hook", receiver.port())), &[secret(1)]).await;
    assert_eq!(result, SendResult::Sent { provider_id: None });
}

#[tokio::test]
async fn a_plain_http_target_is_a_channel_fault() {
    let receiver = TlsReceiver::start(200).await;
    let channel = WebhookChannel::new(settings(&receiver, true)).expect("build the channel");
    let result = channel.send(&claim(&format!("http://{HOST}:{}/hook", receiver.port())), &[secret(1)]).await;
    assert!(matches!(result, SendResult::ChannelFault { reason: FaultReason::Target, .. }), "{result:?}");
    assert_eq!(receiver.requests(), 0);
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let receiver = TlsReceiver::start(302).await;
    let channel = WebhookChannel::new(settings(&receiver, true)).expect("build the channel");
    let result = channel.send(&claim(&receiver.url("/hook")), &[secret(1)]).await;
    assert!(
        matches!(
            result,
            SendResult::ChannelFault {
                reason: FaultReason::Redirect,
                host_wide: false,
                ..
            }
        ),
        "{result:?}"
    );
    assert_eq!(receiver.requests_to("/hook"), 1);
    assert_eq!(receiver.requests_to("/other"), 0);
}

#[tokio::test]
async fn status_codes_map_to_the_classes() {
    let receiver = TlsReceiver::start(200).await;
    let channel = WebhookChannel::new(settings(&receiver, true)).expect("build the channel");
    for (code, class) in [
        (408, "transient"),
        (425, "transient"),
        (429, "transient"),
        (500, "transient"),
        (503, "transient"),
        (400, "permanent"),
        (413, "permanent"),
        (415, "permanent"),
        (422, "permanent"),
        (405, "permanent"),
        (409, "permanent"),
        (401, "fault"),
        (403, "fault"),
        (404, "fault"),
        (410, "fault"),
        (301, "fault"),
        (200, "sent"),
        (204, "sent"),
    ] {
        receiver.set_status(code);
        let result = channel.send(&claim(&receiver.url("/hook")), &[secret(1)]).await;
        let got = match &result {
            SendResult::Sent { .. } => "sent",
            SendResult::Transient(_) => "transient",
            SendResult::Permanent(_) => "permanent",
            SendResult::ChannelFault { host_wide: false, .. } => "fault",
            SendResult::ChannelFault { host_wide: true, .. } => "host fault",
        };
        assert_eq!(got, class, "{code}: {result:?}");
    }
}

#[tokio::test]
async fn a_connect_error_is_transient() {
    // A closed port: bind, read the port, close.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let receiver = TlsReceiver::start(200).await;
    let channel = WebhookChannel::new(settings(&receiver, true)).expect("build the channel");
    let result = channel.send(&claim(&format!("https://{HOST}:{port}/hook")), &[secret(1)]).await;
    assert!(matches!(result, SendResult::Transient(_)), "{result:?}");
}

#[tokio::test]
async fn a_proxy_variable_is_ignored() {
    // The test sets process-wide variables. It is safe only with one test per process, which
    // nextest gives. Under `cargo test` the other tests of this binary share the process, so the
    // test does nothing there.
    if std::env::var("NEXTEST_EXECUTION_MODE").as_deref() != Ok("process-per-test") {
        eprintln!("a_proxy_variable_is_ignored runs only under cargo nextest (one test per process); skipped");
        return;
    }
    // SAFETY: nextest runs each test in its own process (checked above), and no other thread of
    // this process reads the environment while the test sets it, before the client is built.
    unsafe {
        for name in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
            std::env::set_var(name, "http://127.0.0.1:9");
        }
    }
    let receiver = TlsReceiver::start(200).await;
    let channel = WebhookChannel::new(settings(&receiver, true)).expect("build the channel");
    let result = channel.send(&claim(&receiver.url("/hook")), &[secret(1)]).await;
    assert_eq!(result, SendResult::Sent { provider_id: None });
    assert_eq!(receiver.requests(), 1);
}

#[tokio::test]
async fn the_detail_shows_no_url_path() {
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let receiver = TlsReceiver::start(200).await;
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let s = secret(9);
    let secret_b64 = STANDARD.encode(s.as_bytes());
    let open = WebhookChannel::new(settings(&receiver, true)).expect("build the channel");
    let strict = WebhookChannel::new(settings(&receiver, false)).expect("build the channel");
    let target = receiver.url("/T0/secret?key=sek");
    let mut details = Vec::new();
    for code in [503, 400, 404, 302, 200] {
        receiver.set_status(code);
        details.push(open.send(&claim(&target), std::slice::from_ref(&s)).await);
    }
    details.push(strict.send(&claim(&target), std::slice::from_ref(&s)).await);
    details.push(open.send(&claim(&format!("https://{HOST}:{closed}/T0/secret?key=sek")), std::slice::from_ref(&s)).await);
    details.push(open.send(&claim("https://unknown.test/T0/secret?key=sek"), std::slice::from_ref(&s)).await);

    let signatures: Vec<String> = receiver.received().iter().filter_map(|r| r.header("webhook-signature").map(str::to_string)).collect();
    assert!(!signatures.is_empty());
    let text = logs.text();
    for result in &details {
        let detail = match result {
            SendResult::Sent { .. } => continue,
            SendResult::Transient(d) | SendResult::Permanent(d) | SendResult::ChannelFault { detail: d, .. } => d,
        };
        for haystack in [detail.as_str(), text.as_str()] {
            for leak in ["/T0", "secret?", "key=sek", BODY, secret_b64.as_str()] {
                assert!(!haystack.contains(leak), "{leak} leaked: {haystack}");
            }
            for sig in &signatures {
                for part in sig.split(' ') {
                    assert!(!haystack.contains(part.trim_start_matches("v1,")), "a signature leaked: {haystack}");
                }
            }
        }
    }
    // Each detail names the scheme and the host only, or is the generic text.
    for result in &details {
        if let SendResult::Transient(d) | SendResult::Permanent(d) | SendResult::ChannelFault { detail: d, .. } = result {
            assert!(
                d.contains(&format!("https://{HOST}")) || d.contains("https://unknown.test") || d == "target not allowed or not reachable",
                "{d}"
            );
        }
    }
}

/// A receiver that offers only these key exchange groups. The rest of the provider is the default.
fn only_groups(groups: Vec<&'static dyn rustls::crypto::SupportedKxGroup>) -> Arc<CryptoProvider> {
    Arc::new(CryptoProvider {
        kx_groups: groups,
        ..(*paigasus_tls::provider()).clone()
    })
}

/// Send one webhook to this receiver and return the group that the handshake negotiated.
async fn negotiated_group(receiver: &TlsReceiver) -> Option<rustls::NamedGroup> {
    let channel = WebhookChannel::new(settings(receiver, true)).expect("build the channel");
    assert_eq!(channel.send(&claim(&receiver.url("/hook")), &[secret(1)]).await, SendResult::Sent { provider_id: None });
    let got = receiver.received();
    assert_eq!(got.len(), 1);
    got[0].kx_group
}

/// SMA-912: the real webhook client offers a post-quantum hybrid group, and a receiver that
/// prefers the default groups picks it.
#[tokio::test]
async fn the_webhook_client_negotiates_x25519mlkem768() {
    let receiver = TlsReceiver::start(200).await;
    assert_eq!(negotiated_group(&receiver).await, Some(rustls::NamedGroup::X25519MLKEM768));
}

/// A receiver without ML-KEM (most receivers today) still gets the webhook, over X25519.
#[tokio::test]
async fn a_receiver_without_ml_kem_gets_the_webhook_over_x25519() {
    let receiver = TlsReceiver::start_with_provider(200, only_groups(vec![kx_group::X25519])).await;
    assert_eq!(negotiated_group(&receiver).await, Some(rustls::NamedGroup::X25519));
}

/// A receiver that has only secp256r1 needs a HelloRetryRequest, because the client sends key
/// shares for X25519MLKEM768 and X25519 first. The send still succeeds.
#[tokio::test]
async fn a_receiver_that_needs_a_hello_retry_gets_the_webhook_over_secp256r1() {
    let receiver = TlsReceiver::start_with_provider(200, only_groups(vec![kx_group::SECP256R1])).await;
    assert_eq!(negotiated_group(&receiver).await, Some(rustls::NamedGroup::secp256r1));
}
