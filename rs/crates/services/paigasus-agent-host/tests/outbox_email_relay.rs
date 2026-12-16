// SPDX-License-Identifier: Apache-2.0

//! The error classes of the email channel (spec §5.5) driven by real `lettre` errors. A scripted
//! SMTP responder on a loopback port stands in for the relay. No Docker.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use paigasus_agent_host::adapters::outbox::email::{EmailChannel, SmtpConfig, SmtpTls};
use paigasus_agent_host_core::ids::{AgentId, InboxId, OutboxMessageId, PrincipalId, RunId, ThreadId};
use paigasus_agent_host_core::outbox::{Channel, ChannelKind, ChannelSnapshot, ClaimedItem, ClaimedSend, FaultReason, OutboxKind, SendResult};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use uuid::Uuid;

const PASSWORD: &str = "sentinel-password-4f9c";

/// What the scripted relay does.
#[derive(Clone)]
struct Script {
    /// Extension lines after the first `250-` line of the `EHLO` reply.
    extensions: Vec<&'static str>,
    /// The reply to `AUTH`.
    auth: &'static str,
    /// The reply to `RCPT TO`.
    rcpt: &'static str,
    /// The reply to `STARTTLS`.
    starttls: &'static str,
    /// Accept the connection and never write.
    silent: bool,
    /// Wait this long before the reply to `RCPT TO`.
    rcpt_delay: Duration,
    /// Connections from this number on (0 is the first) are silent.
    silent_from: Option<usize>,
}

impl Default for Script {
    fn default() -> Self {
        Script {
            extensions: vec![],
            auth: "235 ok",
            rcpt: "250 ok",
            starttls: "220 ready to start TLS",
            silent: false,
            rcpt_delay: Duration::ZERO,
            silent_from: None,
        }
    }
}

/// Start the relay. Returns the port and the `DATA` of every mail it took.
async fn relay(script: Script) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let mails = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&mails);
    let connections = Arc::new(AtomicUsize::new(0));
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { return };
            let script = script.clone();
            let seen = Arc::clone(&seen);
            let n = connections.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                if script.silent || script.silent_from.is_some_and(|from| n >= from) {
                    tokio::time::sleep(Duration::from_secs(120)).await;
                    drop(stream);
                    return;
                }
                let (read, mut write) = stream.into_split();
                let mut read = BufReader::new(read);
                let _ = write.write_all(b"220 relay.test ready\r\n").await;
                let mut line = String::new();
                loop {
                    line.clear();
                    if read.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let upper = line.to_ascii_uppercase();
                    let reply = if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                        let mut r = String::from("250-relay.test\r\n");
                        for (i, ext) in script.extensions.iter().enumerate() {
                            let sep = if i + 1 == script.extensions.len() { ' ' } else { '-' };
                            r.push_str(&format!("250{sep}{ext}\r\n"));
                        }
                        if script.extensions.is_empty() {
                            r = "250 relay.test\r\n".to_string();
                        }
                        r
                    } else if upper.starts_with("AUTH") {
                        format!("{}\r\n", script.auth)
                    } else if upper.starts_with("STARTTLS") {
                        format!("{}\r\n", script.starttls)
                    } else if upper.starts_with("RCPT") {
                        tokio::time::sleep(script.rcpt_delay).await;
                        format!("{}\r\n", script.rcpt)
                    } else if upper.starts_with("DATA") {
                        let _ = write.write_all(b"354 go\r\n").await;
                        let mut data = String::new();
                        loop {
                            line.clear();
                            if read.read_line(&mut line).await.unwrap_or(0) == 0 {
                                return;
                            }
                            if line == ".\r\n" {
                                break;
                            }
                            data.push_str(&line);
                        }
                        seen.lock().unwrap().push(data);
                        "250 queued\r\n".to_string()
                    } else if upper.starts_with("QUIT") {
                        let _ = write.write_all(b"221 bye\r\n").await;
                        return;
                    } else {
                        "250 ok\r\n".to_string()
                    };
                    let _ = write.write_all(reply.as_bytes()).await;
                }
            });
        }
    });
    (port, mails)
}

fn config(port: u16, tls: SmtpTls, password_file: Option<std::path::PathBuf>) -> SmtpConfig {
    SmtpConfig {
        host: "127.0.0.1".into(),
        port,
        tls,
        username: password_file.as_ref().map(|_| "mailer".to_string()),
        password_file,
        from: "agents@paigasus.test".into(),
        extra_ca_bundle_path: None,
        allow_plaintext: true,
    }
}

fn claim(agent_name: &str, subject: Option<&str>) -> ClaimedSend {
    let org = Uuid::from_u128(0x0a);
    ClaimedSend {
        head: Uuid::from_u128(0x01),
        attempts: 1,
        claim_seq: 1,
        digest_id: None,
        channel: ChannelSnapshot {
            id: Uuid::from_u128(0x02),
            kind: ChannelKind::Email,
            target: "reader@example.test".into(),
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
            agent_name: agent_name.into(),
            thread: ThreadId::from_uuid(Uuid::from_u128(0x07)),
            run: RunId::new(org, Uuid::from_u128(0x08)),
            subject: subject.map(str::to_string),
            body: "body".into(),
            payload: serde_json::json!({"kind": "message", "subject": subject, "body": "body"}),
            created_at: Timestamp::from_second(1_800_000_000).unwrap(),
        }],
    }
}

async fn send(script: Script, tls: SmtpTls, step_timeout: Duration) -> SendResult {
    let (port, _) = relay(script).await;
    let channel = EmailChannel::new_with_step_timeout(&config(port, tls, None), step_timeout, 2000).expect("build the channel");
    channel.send(&claim("helper", None), &[]).await
}

#[tokio::test]
async fn a_relay_without_starttls_is_a_host_wide_tls_fault() {
    let result = send(Script::default(), SmtpTls::Starttls, Duration::from_secs(5)).await;
    assert!(
        matches!(
            result,
            SendResult::ChannelFault {
                reason: FaultReason::Tls,
                host_wide: true,
                ..
            }
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_5xx_reply_to_starttls_is_a_host_wide_tls_fault() {
    for reply in ["550 5.7.0 no TLS here", "554 TLS not available"] {
        let result = send(
            Script {
                extensions: vec!["STARTTLS"],
                starttls: reply,
                ..Script::default()
            },
            SmtpTls::Starttls,
            Duration::from_secs(5),
        )
        .await;
        assert!(
            matches!(
                result,
                SendResult::ChannelFault {
                    reason: FaultReason::Tls,
                    host_wide: true,
                    ..
                }
            ),
            "{reply}: {result:?}"
        );
    }
}

#[tokio::test]
async fn a_relay_that_never_answers_is_a_host_wide_connect_fault() {
    let result = send(Script { silent: true, ..Script::default() }, SmtpTls::None, Duration::from_millis(300)).await;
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

#[tokio::test]
async fn a_535_reply_to_auth_is_a_host_wide_auth_fault_and_hides_the_password() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("password");
    std::fs::write(&file, format!("{PASSWORD}\n")).unwrap();
    let (port, _) = relay(Script {
        extensions: vec!["AUTH PLAIN LOGIN"],
        auth: "535 5.7.8 bad credentials",
        ..Script::default()
    })
    .await;
    let cfg = config(port, SmtpTls::None, Some(file));
    assert!(!format!("{cfg:?}").contains(PASSWORD));
    let channel = EmailChannel::new(&cfg, 2000).expect("build the channel");
    let result = channel.send(&claim("helper", None), &[]).await;
    let SendResult::ChannelFault {
        reason: FaultReason::Auth,
        host_wide: true,
        detail,
    } = &result
    else {
        panic!("{result:?}")
    };
    assert!(!detail.contains(PASSWORD), "{detail}");
    assert!(!detail.contains("bad credentials"), "{detail}");
}

#[tokio::test]
async fn a_450_reply_to_a_recipient_is_transient() {
    let result = send(
        Script {
            rcpt: "450 mailbox busy",
            ..Script::default()
        },
        SmtpTls::None,
        Duration::from_secs(5),
    )
    .await;
    let SendResult::Transient(detail) = &result else { panic!("{result:?}") };
    assert!(!detail.contains("mailbox busy") && !detail.contains("example.test"), "{detail}");
}

#[tokio::test]
async fn a_550_reply_to_a_recipient_is_permanent() {
    let result = send(
        Script {
            rcpt: "550 no such user",
            ..Script::default()
        },
        SmtpTls::None,
        Duration::from_secs(5),
    )
    .await;
    let SendResult::Permanent(detail) = &result else { panic!("{result:?}") };
    assert!(!detail.contains("no such user") && !detail.contains("example.test"), "{detail}");
}

#[tokio::test]
async fn a_crlf_in_the_agent_name_cannot_inject_a_header() {
    let (port, mails) = relay(Script::default()).await;
    let channel = EmailChannel::new(&config(port, SmtpTls::None, None), 2000).expect("build the channel");
    let result = channel.send(&claim("evil\r\nBcc: victim@example.test", None), &[]).await;
    // The builder either refuses the text (permanent) or encodes it. It never makes a new header.
    if matches!(result, SendResult::Sent { .. }) {
        let mails = mails.lock().unwrap();
        assert_eq!(mails.len(), 1);
        assert!(mails[0].lines().all(|l| !l.to_ascii_lowercase().starts_with("bcc:")), "{}", mails[0]);
    } else {
        assert!(matches!(result, SendResult::Permanent(_)), "{result:?}");
    }
}

/// PR review: a relay without `SMTPUTF8` cannot take a non-ASCII address. That refuses one
/// message, not the relay: the delivery is permanent and no email send of the replica pauses.
#[tokio::test]
async fn a_non_ascii_address_without_smtputf8_is_permanent_not_a_host_fault() {
    let (port, mails) = relay(Script::default()).await;
    let channel = EmailChannel::new_with_step_timeout(&config(port, SmtpTls::None, None), Duration::from_secs(5), 2000).expect("build the channel");
    let mut c = claim("helper", None);
    c.channel.target = "s\u{f6}mething@example.test".into();
    let result = channel.send(&c, &[]).await;
    let SendResult::Permanent(detail) = &result else { panic!("{result:?}") };
    assert!(detail.contains("SMTPUTF8"), "{detail}");
    assert!(!detail.contains("example.test"), "{detail}");
    assert!(mails.lock().unwrap().is_empty());
}

/// PR review: the probe after a 5xx reply ends at the deadline of the send, not one step limit
/// later, so the class is known before the dispatcher's own limit ends the send.
#[tokio::test]
async fn the_probe_after_a_5xx_reply_shares_the_deadline_of_the_send() {
    let step = Duration::from_millis(1500);
    let script = Script {
        rcpt: "550 refused",
        rcpt_delay: Duration::from_millis(1000),
        // The probe's connection gets no answer.
        silent_from: Some(1),
        ..Script::default()
    };
    let started = Instant::now();
    let result = send(script, SmtpTls::None, step).await;
    let took = started.elapsed();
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
    // A fresh probe limit would end at about 1 s + 1.5 s.
    assert!(took < Duration::from_millis(2200), "the send and the probe took {took:?}");
}
