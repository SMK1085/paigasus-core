// SPDX-License-Identifier: Apache-2.0

//! The email channel against MailHog (spec §5.8). MailHog takes mail on port 1025 with no TLS
//! and no login, and lists it on its HTTP API on port 8025. So these tests use `tls = "none"`
//! with `allow_plaintext = true`. The container starts through
//! `paigasus_test_docker::start_or_skip`. Run with `PAIGASUS_REQUIRE_DOCKER=1`.

use std::time::Duration;

use base64::Engine as _;
use jiff::Timestamp;
use paigasus_agent_host::adapters::outbox::email::{EmailChannel, SmtpConfig, SmtpTls};
use paigasus_agent_host::adapters::outbox::event::digest_text;
use paigasus_agent_host_core::deferral::ArgsHash;
use paigasus_agent_host_core::deferral::approval::{BodyFacts, approval_body, approval_prompt, approval_subject};
use paigasus_agent_host_core::ids::{AgentId, InboxId, OutboxMessageId, PrincipalId, RunId, ThreadId};
use paigasus_agent_host_core::outbox::{Channel, ChannelKind, ChannelSnapshot, ClaimedItem, ClaimedSend, FaultReason, OutboxKind, SendResult};
use testcontainers::core::IntoContainerPort;
use testcontainers::{ContainerAsync, GenericImage};
use uuid::Uuid;

/// The pinned image. The tag carries the digest, so Docker pulls exactly this image: the
/// reference is `mailhog/mailhog:v1.0.1@sha256:…`, and the digest wins over the tag.
const MAILHOG: (&str, &str) = ("mailhog/mailhog", "v1.0.1@sha256:8d76a3d4ffa32a3661311944007a415332c4bb855657f4f6c57996405c009bea");
const FROM: &str = "agents@paigasus.test";
const TO: &str = "reader@example.test";
const BODY: &str = "The weekly numbers are in.";
/// `outbox.digest_item_max_chars` of these tests.
const ITEM_MAX: usize = 2000;

fn config(port: u16) -> SmtpConfig {
    SmtpConfig {
        host: "127.0.0.1".into(),
        port,
        tls: SmtpTls::None,
        username: None,
        password_file: None,
        from: FROM.into(),
        extra_ca_bundle_path: None,
        allow_plaintext: true,
    }
}

fn claim(subject: Option<&str>) -> ClaimedSend {
    let org = Uuid::from_u128(0x0a);
    ClaimedSend {
        head: Uuid::from_u128(0x01),
        attempts: 1,
        claim_seq: 1,
        digest_id: None,
        channel: ChannelSnapshot {
            id: Uuid::from_u128(0x02),
            kind: ChannelKind::Email,
            target: TO.to_string(),
            org,
            principal: PrincipalId::from_uuid(Uuid::from_u128(0x03)),
            secret: None,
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
            subject: subject.map(str::to_string),
            body: BODY.into(),
            payload: serde_json::json!({"kind": "message", "subject": subject, "body": BODY}),
            created_at: Timestamp::from_second(1_800_000_000).unwrap(),
        }],
    }
}

/// Start MailHog. Returns the container, the SMTP port and the HTTP port.
async fn start_mailhog() -> Option<(ContainerAsync<GenericImage>, u16, u16)> {
    let image = GenericImage::new(MAILHOG.0, MAILHOG.1).with_exposed_port(1025.tcp()).with_exposed_port(8025.tcp());
    let node = paigasus_test_docker::start_or_skip(image, "outbox_email mailhog").await?;
    let smtp = paigasus_test_docker::mapped_port(&node, 1025, "mailhog smtp").await;
    let http = paigasus_test_docker::mapped_port(&node, 8025, "mailhog http").await;
    // The mapped port accepts a connection before MailHog serves. Wait for its API, at most 30 s.
    let url = format!("http://127.0.0.1:{http}/api/v2/messages");
    let ready = async {
        while !reqwest::get(&url).await.is_ok_and(|r| r.status().is_success()) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), ready).await.expect("MailHog serves within 30 s");
    Some((node, smtp, http))
}

/// Poll the MailHog API until one message is there, for at most 30 s.
async fn only_message(http: u16) -> serde_json::Value {
    let url = format!("http://127.0.0.1:{http}/api/v2/messages");
    let client = reqwest::Client::new();
    let wait = async {
        loop {
            if let Ok(response) = client.get(&url).send().await
                && let Ok(json) = response.json::<serde_json::Value>().await
                && json["items"].as_array().is_some_and(|items| items.len() == 1)
            {
                return json["items"][0].clone();
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait).await.expect("MailHog holds one message within 30 s")
}

fn header<'a>(message: &'a serde_json::Value, name: &str) -> &'a str {
    message["Content"]["Headers"][name][0].as_str().unwrap_or_else(|| panic!("header {name} in {message}"))
}

#[tokio::test]
async fn mailhog_receives_the_mail_with_the_headers() {
    let Some((_node, smtp, http)) = start_mailhog().await else { return };
    let channel = EmailChannel::new(&config(smtp), ITEM_MAX).expect("build the channel");
    let result = channel.send(&claim(Some("Weekly report")), &[]).await;
    assert!(matches!(result, SendResult::Sent { .. }), "{result:?}");

    let mail = only_message(http).await;
    let message_id = Uuid::from_u128(0x04).hyphenated().to_string();
    let thread_id = Uuid::from_u128(0x07).hyphenated().to_string();
    assert_eq!(header(&mail, "From"), FROM);
    assert_eq!(header(&mail, "To"), TO);
    assert_eq!(header(&mail, "Subject"), "Weekly report");
    assert_eq!(header(&mail, "Message-ID"), format!("<{message_id}.{thread_id}@paigasus.test>"));
    assert_eq!(header(&mail, "X-Paigasus-Message-Id"), message_id);
    assert!(header(&mail, "Content-Type").starts_with("text/plain"), "{}", header(&mail, "Content-Type"));
    assert_eq!(mail["Content"]["Body"].as_str().map(str::trim), Some(BODY));
}

/// The body of a mail as text, decoded from its transfer encoding.
fn decoded_body(mail: &serde_json::Value) -> String {
    let raw = mail["Content"]["Body"].as_str().expect("a body");
    let encoding = mail["Content"]["Headers"]["Content-Transfer-Encoding"][0].as_str().unwrap_or("7bit");
    match encoding {
        "base64" => {
            let bytes = base64::engine::general_purpose::STANDARD.decode(raw.replace(['\r', '\n'], "")).expect("base64");
            String::from_utf8(bytes).expect("utf-8")
        }
        "quoted-printable" => {
            let joined = raw.replace("=\r\n", "");
            let (mut bytes, mut rest) = (Vec::new(), joined.as_bytes());
            while let Some((&b, tail)) = rest.split_first() {
                if b == b'=' && tail.len() >= 2 {
                    let hex = std::str::from_utf8(&tail[..2]).expect("hex");
                    bytes.push(u8::from_str_radix(hex, 16).expect("a hex byte"));
                    rest = &tail[2..];
                } else {
                    bytes.push(b);
                    rest = tail;
                }
            }
            String::from_utf8(bytes).expect("utf-8")
        }
        _ => raw.to_string(),
    }
}

/// A digest: the `Message-ID` and `X-Paigasus-Message-Id` use the digest id and the thread of
/// the newest item, the subject counts the messages, and the body is the digest text.
#[tokio::test]
async fn a_digest_mail_uses_the_digest_id() {
    let Some((_node, smtp, http)) = start_mailhog().await else { return };
    let channel = EmailChannel::new(&config(smtp), ITEM_MAX).expect("build the channel");
    let mut c = claim(Some("first"));
    c.digest_id = Some(Uuid::from_u128(0xd1));
    let mut second = c.items[0].clone();
    second.message = OutboxMessageId::from_uuid(Uuid::from_u128(0x14));
    second.thread = ThreadId::from_uuid(Uuid::from_u128(0x17));
    second.seq = 2;
    second.subject = None;
    c.items.push(second);
    let result = channel.send(&c, &[]).await;
    assert!(matches!(result, SendResult::Sent { .. }), "{result:?}");
    let mail = only_message(http).await;
    let digest = Uuid::from_u128(0xd1).hyphenated().to_string();
    let newest_thread = Uuid::from_u128(0x17).hyphenated().to_string();
    assert_eq!(header(&mail, "Subject"), "Messages from helper (2)");
    assert_eq!(header(&mail, "Message-ID"), format!("<{digest}.{newest_thread}@paigasus.test>"));
    assert_eq!(header(&mail, "X-Paigasus-Message-Id"), digest);
    assert_eq!(decoded_body(&mail).replace("\r\n", "\n").trim_end(), digest_text(&c, ITEM_MAX).trim_end());
}

/// An approval request goes out as a message does: the subject and the body that the defer
/// commit wrote (`approval_subject`, `approval_body`), as text/plain.
#[tokio::test]
async fn an_approval_request_email_matches_the_spec() {
    let Some((_node, smtp, http)) = start_mailhog().await else { return };
    let channel = EmailChannel::new(&config(smtp), ITEM_MAX).expect("build the channel");
    let hash = ArgsHash::from_bytes([0xab; 32]);
    let url = "https://approve.example.test/approvals/v1.APPROVALTOKENBODY.APPROVALTOKENMAC";
    let display = "{\"api_key\":\"[redacted]\",\"note\":\"open https://evil.example.test now\",\"to\":\"x\"}";
    let subject = approval_subject("helper", "send_mail");
    let body = approval_body(&BodyFacts {
        agent_name: "helper",
        tool: "send_mail",
        prompt: &approval_prompt("send_mail", false),
        approval_url: url,
        args_hash: &hash,
        expires_at: "2026-12-18T10:00:01Z".parse().expect("a time"),
        display_args: display,
        display_truncated: false,
    });
    let mut c = claim(Some(&subject));
    c.items[0].kind = OutboxKind::ApprovalRequest;
    c.items[0].body = body.clone();
    let result = channel.send(&c, &[]).await;
    assert!(matches!(result, SendResult::Sent { .. }), "{result:?}");

    let mail = only_message(http).await;
    assert_eq!(header(&mail, "Subject"), "Approval needed: helper wants to run send_mail");
    assert_eq!(header(&mail, "Subject"), subject);
    assert!(header(&mail, "Content-Type").starts_with("text/plain"), "{}", header(&mail, "Content-Type"));
    let got = decoded_body(&mail).replace("\r\n", "\n");
    assert_eq!(got.trim_end(), body.trim_end());
    // The real link and the hash come before the quoted args.
    let link = got.find(url).expect("the link");
    let hash_at = got.find(&format!("Argument hash: {}", "ab".repeat(32))).expect("the hash");
    let quoted = got.find("\n> {").expect("the quoted args");
    assert!(link < hash_at && hash_at < quoted, "{got}");
    assert!(got.find("https://evil.example.test").expect("the args text") > quoted);
}

#[tokio::test]
async fn no_subject_gives_message_from_the_agent_name() {
    let Some((_node, smtp, http)) = start_mailhog().await else { return };
    let channel = EmailChannel::new(&config(smtp), ITEM_MAX).expect("build the channel");
    let result = channel.send(&claim(None), &[]).await;
    assert!(matches!(result, SendResult::Sent { .. }), "{result:?}");
    assert_eq!(header(&only_message(http).await, "Subject"), "Message from helper");
}

#[tokio::test]
async fn a_target_that_is_not_an_address_is_permanent() {
    let channel = EmailChannel::new(&config(1), ITEM_MAX).expect("build the channel");
    let mut bad = claim(None);
    bad.channel.target = "not an address".into();
    assert!(matches!(channel.send(&bad, &[]).await, SendResult::Permanent(_)));
}

#[tokio::test]
async fn a_closed_relay_port_is_a_host_fault() {
    // Bind a port and close it: nothing listens there.
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr").port()
    };
    let channel = EmailChannel::new(&config(port), ITEM_MAX).expect("build the channel");
    let result = channel.send(&claim(None), &[]).await;
    assert!(
        matches!(
            result,
            SendResult::ChannelFault {
                reason: FaultReason::Connect,
                host_wide: true,
                ..
            }
        ),
        "{result:?}"
    );
}
