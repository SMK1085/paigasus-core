// SPDX-License-Identifier: Apache-2.0

//! The email channel (spec §5.8): one plain-text mail per send through one SMTP relay.
//!
//! TLS is `rustls` with the `ring` provider. The root store of `lettre` is the built-in webpki
//! set, and `outbox.smtp.extra_ca_bundle_path` ADDS to it. The relay is one host for all email
//! channels, so a connect, TLS or authentication error is a host fault (`host_wide: true`): the
//! dispatcher pauses every email send of the replica, not only one channel.
//!
//! The `detail` of every result is logged and stored in `last_error`. It is a fixed text with an
//! SMTP code at most. It never holds the password, the body, the subject, the server reply text
//! or the recipient address.

use std::time::Duration;

use anyhow::Context as _;
use async_trait::async_trait;
use lettre::message::header::{ContentType, Header, HeaderName, HeaderValue};
use lettre::message::{Mailbox, MessageBuilder};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Certificate, Tls, TlsParameters};
use lettre::{Address, AsyncSmtpTransport, AsyncTransport as _, Message, Tokio1Executor};
use paigasus_agent_host_core::outbox::{Channel, ChannelKind, ClaimedSend, FaultReason, SendResult, WebhookSecret};

use super::event::digest_text;

pub use crate::config::{SmtpConfig, SmtpTls};

/// The time limit of one SMTP step (connect, command, reply), and of the whole send. `lettre`
/// applies its own limit to the connect only: a relay that accepts the connection and then
/// stays silent is bounded by the limit of the whole send. The dispatcher has its own limit,
/// `outbox.send_timeout_secs`, which is longer.
/// `Config::validate` holds that limit above this one.
const SMTP_STEP_TIMEOUT: Duration = Duration::from_secs(crate::config::SMTP_SEND_TIMEOUT_SECS);

/// The step of a send that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtpStage {
    Connect,
    Tls,
    Auth,
    Recipient,
    Data,
}

/// The class of an SMTP failure (spec §5.5), with a fixed `detail` text. Authentication errors
/// (530, 535), TLS errors and connection errors are host faults. A 4xx reply is transient and a
/// 5xx reply is permanent.
#[must_use]
pub fn classify_smtp(stage: SmtpStage, code: Option<u16>) -> SendResult {
    let shown = code.map_or_else(String::new, |c| format!(" ({c})"));
    let fault = |reason, what: &str| SendResult::ChannelFault {
        reason,
        host_wide: true,
        detail: format!("SMTP relay: {what}{shown}"),
    };
    match stage {
        SmtpStage::Connect => fault(FaultReason::Connect, "connect error"),
        SmtpStage::Tls => fault(FaultReason::Tls, "TLS error"),
        SmtpStage::Auth => fault(FaultReason::Auth, "authentication refused"),
        SmtpStage::Recipient | SmtpStage::Data => {
            let what = if stage == SmtpStage::Recipient { "recipient" } else { "data" };
            match code {
                Some(500..=599) => SendResult::Permanent(format!("SMTP {what} refused{shown}")),
                _ => SendResult::Transient(format!("SMTP {what} deferred{shown}")),
            }
        }
    }
}

/// The header `X-Paigasus-Message-Id`: the outbox message id, or the digest id of a digest. It is
/// the idempotency key.
#[derive(Clone)]
struct PaigasusMessageId(String);

impl Header for PaigasusMessageId {
    fn name() -> HeaderName {
        HeaderName::new_from_ascii_str("X-Paigasus-Message-Id")
    }

    fn parse(s: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(PaigasusMessageId(s.to_string()))
    }

    fn display(&self) -> HeaderValue {
        HeaderValue::new(Self::name(), self.0.clone())
    }
}

/// The email channel. It holds one transport for all sends.
pub struct EmailChannel {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
    host_domain: String,
    step_timeout: Duration,
    /// The relay needs `STARTTLS`.
    starttls: bool,
    /// `outbox.digest_item_max_chars`: the most characters of one item body in a digest.
    digest_item_max_chars: usize,
}

impl EmailChannel {
    /// Build the transport. It reads the password file and the CA bundle now, and opens no
    /// connection.
    ///
    /// # Errors
    ///
    /// When `from` is not an address, a file cannot be read, or the TLS settings do not build.
    pub fn new(cfg: &SmtpConfig, digest_item_max_chars: usize) -> anyhow::Result<Self> {
        Self::new_with_step_timeout(cfg, SMTP_STEP_TIMEOUT, digest_item_max_chars)
    }

    /// As [`EmailChannel::new`], with another time limit for one SMTP step. The tests use a short one.
    ///
    /// # Errors
    ///
    /// As [`EmailChannel::new`].
    pub fn new_with_step_timeout(cfg: &SmtpConfig, step_timeout: Duration, digest_item_max_chars: usize) -> anyhow::Result<Self> {
        #[allow(deprecated, reason = "rustls 0.23.48 deprecates the ring provider (no post-quantum groups); deny.toml bans aws-lc, so ring stays")]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let address: Address = cfg.from.parse().context("outbox.smtp.from is not an email address")?;
        let host_domain = address.domain().to_string();
        let mut builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(cfg.host.clone()).port(cfg.port).timeout(Some(step_timeout));
        builder = match cfg.tls {
            SmtpTls::None => builder.tls(Tls::None),
            SmtpTls::Starttls => builder.tls(Tls::Required(tls_parameters(cfg)?)),
            SmtpTls::Implicit => builder.tls(Tls::Wrapper(tls_parameters(cfg)?)),
        };
        if let (Some(user), Some(file)) = (&cfg.username, &cfg.password_file) {
            let raw = std::fs::read_to_string(file).with_context(|| format!("read outbox.smtp.password_file {}", file.display()))?;
            let password = raw.trim_end_matches(['\r', '\n']).to_string();
            builder = builder.credentials(Credentials::new(user.clone(), password));
        }
        Ok(EmailChannel {
            transport: builder.build(),
            from: Mailbox::new(None, address),
            host_domain,
            step_timeout,
            starttls: cfg.tls == SmtpTls::Starttls,
            digest_item_max_chars,
        })
    }

    /// The mail of a claim. A single send: the message's subject (or "Message from <agent
    /// name>"), its body, and the message id in `Message-ID` and `X-Paigasus-Message-Id`. A
    /// digest: the subject "Messages from <agent name> (<n>)", the digest text, the digest id in
    /// both id headers, and the thread of the newest item in `Message-ID`.
    fn message(&self, claim: &ClaimedSend, to: Address) -> Result<Message, lettre::error::Error> {
        let newest = claim.items.last().expect("send refuses a claim with no item");
        let (subject, id, body) = match claim.digest_id {
            Some(digest) => (
                format!("Messages from {} ({})", newest.agent_name, claim.items.len()),
                digest,
                digest_text(claim, self.digest_item_max_chars),
            ),
            None => (
                newest.subject.clone().unwrap_or_else(|| format!("Message from {}", newest.agent_name)),
                newest.message.uuid(),
                newest.body.clone(),
            ),
        };
        let id = id.hyphenated().to_string();
        let thread_id = newest.thread.uuid().hyphenated().to_string();
        MessageBuilder::new()
            .from(self.from.clone())
            .to(Mailbox::new(None, to))
            .subject(subject)
            .message_id(Some(format!("<{id}.{thread_id}@{}>", self.host_domain)))
            .header(PaigasusMessageId(id))
            .header(ContentType::TEXT_PLAIN)
            .body(body)
    }
}

/// The TLS parameters: the built-in roots, plus the roots of `extra_ca_bundle_path`.
fn tls_parameters(cfg: &SmtpConfig) -> anyhow::Result<TlsParameters> {
    let mut builder = TlsParameters::builder(cfg.host.clone());
    if let Some(path) = &cfg.extra_ca_bundle_path {
        let pem = std::fs::read(path).with_context(|| format!("read outbox.smtp.extra_ca_bundle_path {}", path.display()))?;
        let cert = Certificate::from_pem(&pem).with_context(|| format!("parse outbox.smtp.extra_ca_bundle_path {}", path.display()))?;
        builder = builder.add_root_certificate(cert);
    }
    builder.build().context("build the SMTP TLS parameters")
}

#[async_trait]
impl Channel for EmailChannel {
    fn kind(&self) -> ChannelKind {
        ChannelKind::Email
    }

    async fn send(&self, claim: &ClaimedSend, _secrets: &[WebhookSecret]) -> SendResult {
        if claim.items.is_empty() {
            return SendResult::Permanent("the claim holds no message".to_string());
        }
        let Ok(to) = claim.channel.target.parse::<Address>() else {
            return SendResult::Permanent("the target is not an email address".to_string());
        };
        let message = match self.message(claim, to) {
            Ok(message) => message,
            Err(_) => return SendResult::Permanent("the message does not build".to_string()),
        };
        // `lettre` cannot say in which step a timeout happened, and a silent relay has no limit
        // on a read. So a timeout is a host-wide connect fault, as in `classify_error`. One
        // deadline covers the send and the probe of `classify_permanent`, so the class is known
        // before the dispatcher's longer limit ends the send.
        let deadline = tokio::time::Instant::now() + self.step_timeout;
        match tokio::time::timeout_at(deadline, self.transport.send(message)).await {
            Ok(Ok(response)) => SendResult::Sent {
                provider_id: response.message().next().map(str::to_string).filter(|s| !s.is_empty()),
            },
            Ok(Err(error)) if error.is_permanent() && !matches!(error.status().map(u16::from), Some(530 | 535)) => self.classify_permanent(&error, deadline).await,
            Ok(Err(error)) => classify_error(&error),
            Err(_) => classify_smtp(SmtpStage::Connect, None),
        }
    }
}

impl EmailChannel {
    /// `lettre` does not say which command got a 5xx reply. A refusal of `STARTTLS` or `AUTH` is
    /// a host fault, and a refusal of `RCPT TO` is per message. So a 5xx reply is checked with a
    /// new connection that does the connect, `STARTTLS` and `AUTH` steps and sends no mail. If
    /// that connection fails, the fault is in the relay. If it works, the recipient was refused.
    /// The probe ends at the `deadline` of the send.
    async fn classify_permanent(&self, error: &lettre::transport::smtp::Error, deadline: tokio::time::Instant) -> SendResult {
        match tokio::time::timeout_at(deadline, self.transport.test_connection()).await {
            Ok(Ok(_)) => classify_error(error),
            Ok(Err(probe)) if probe.is_permanent() => classify_smtp(if self.starttls { SmtpStage::Tls } else { SmtpStage::Auth }, None),
            Ok(Err(probe)) => classify_error(&probe),
            Err(_) => classify_smtp(SmtpStage::Connect, None),
        }
    }
}

/// Map a `lettre` error to a class. The error has no step, so its kind and the SMTP code decide.
/// A relay fault is host-wide: TLS and STARTTLS refusal (`Tls`), a connect error or a timeout
/// (`Connect`), 530 and 535 and a missing auth mechanism (`Auth`). `lettre` does not say in which
/// step a timeout happened, so every timeout is a connect fault. Another 4xx is transient and
/// another 5xx is permanent. A relay that does not support what one message needs (`SMTPUTF8`
/// for a non-ASCII address, `8BITMIME` for a non-ASCII body) refuses only that message, so the
/// delivery is permanent and the relay is not paused.
fn classify_error(error: &lettre::transport::smtp::Error) -> SendResult {
    let code = error.status().map(u16::from);
    if error.is_tls() {
        classify_smtp(SmtpStage::Tls, None)
    } else if error.is_timeout() {
        classify_smtp(SmtpStage::Connect, None)
    } else if matches!(code, Some(530 | 535)) {
        classify_smtp(SmtpStage::Auth, code)
    } else if error.is_transient() || error.is_permanent() {
        classify_smtp(SmtpStage::Recipient, code)
    } else if error.is_client() {
        // The texts are those of `lettre`, not of the server.
        let text = error.to_string();
        if text.contains("no recipient was accepted") {
            SendResult::Transient("SMTP request error".to_string())
        } else if text.contains("does not support SMTPUTF8") {
            SendResult::Permanent("SMTP relay does not support SMTPUTF8 for this address".to_string())
        } else if text.contains("does not support 8BITMIME") {
            SendResult::Permanent("SMTP relay does not support 8BITMIME for this message".to_string())
        } else if text.contains("authentication mechanism") {
            classify_smtp(SmtpStage::Auth, None)
        } else {
            // STARTTLS not supported, connection not encrypted, connection closed.
            classify_smtp(SmtpStage::Tls, None)
        }
    } else if error.is_response() {
        SendResult::Transient("SMTP request error".to_string())
    } else {
        // A connection or network error: the relay is not reachable.
        classify_smtp(SmtpStage::Connect, None)
    }
}

#[cfg(test)]
mod tests {
    use paigasus_agent_host_core::outbox::{FaultReason, SendResult};

    use super::*;

    #[test]
    fn smtp_codes_map_to_the_classes() {
        assert!(matches!(
            classify_smtp(SmtpStage::Auth, Some(535)),
            SendResult::ChannelFault {
                reason: FaultReason::Auth,
                host_wide: true,
                ..
            }
        ));
        assert!(matches!(classify_smtp(SmtpStage::Auth, Some(530)), SendResult::ChannelFault { host_wide: true, .. }));
        assert!(matches!(classify_smtp(SmtpStage::Recipient, Some(450)), SendResult::Transient(_)));
        assert!(matches!(classify_smtp(SmtpStage::Recipient, Some(550)), SendResult::Permanent(_)));
        assert!(matches!(classify_smtp(SmtpStage::Data, Some(451)), SendResult::Transient(_)));
        assert!(matches!(classify_smtp(SmtpStage::Data, Some(554)), SendResult::Permanent(_)));
        assert!(matches!(
            classify_smtp(SmtpStage::Tls, None),
            SendResult::ChannelFault {
                reason: FaultReason::Tls,
                host_wide: true,
                ..
            }
        ));
        assert!(matches!(
            classify_smtp(SmtpStage::Connect, None),
            SendResult::ChannelFault {
                reason: FaultReason::Connect,
                host_wide: true,
                ..
            }
        ));
    }

    #[test]
    fn the_detail_holds_only_a_fixed_text_and_the_code() {
        let SendResult::ChannelFault { detail, .. } = classify_smtp(SmtpStage::Auth, Some(535)) else {
            panic!()
        };
        assert_eq!(detail, "SMTP relay: authentication refused (535)");
        assert_eq!(classify_smtp(SmtpStage::Recipient, Some(550)), SendResult::Permanent("SMTP recipient refused (550)".into()));
    }
}
