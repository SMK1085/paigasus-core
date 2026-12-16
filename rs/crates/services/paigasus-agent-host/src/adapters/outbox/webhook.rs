// SPDX-License-Identifier: Apache-2.0

//! The webhook channel (spec §5.7): one CloudEvent per `POST`, signed in the style of Standard
//! Webhooks, through one shared client that defends against SSRF at send time.
//!
//! The client has no proxy (a proxy from `HTTPS_PROXY` would bypass the address check), follows
//! no redirect, uses `https` only, and resolves names through [`FilteringResolver`]. An IP-literal
//! target does not reach a resolver, so [`WebhookChannel::send`] checks it first.
//!
//! The `detail` of every result is logged and stored in `last_error`. It never holds a secret, a
//! signature, the body or the path and query of the target: only the scheme and the host
//! ([`redact_url`]), or the generic target text.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use paigasus_agent_host_core::outbox::{Channel, ChannelKind, ClaimedSend, FaultReason, SendResult, WebhookSecret};
use paigasus_net_guard::redact_url;
use reqwest::redirect::Policy;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject as _;

use super::event::{BadPayload, outbox_event};
use crate::application::delivery::{TARGET_NOT_ALLOWED, parse_webhook_target};
use paigasus_net_guard::{AddressPolicy, FilteringResolver, Lookup, TargetRefused};

/// The settings of the webhook client.
pub struct WebhookSettings {
    pub connect_timeout: Duration,
    pub total_timeout: Duration,
    /// `outbox.webhook.allow_private_targets`: a development flag that turns the address check off.
    pub allow_private_targets: bool,
    /// Trust anchors that ADD to the platform roots (`outbox.webhook.extra_ca_bundle_path`).
    pub extra_roots: Vec<CertificateDer<'static>>,
    pub lookup: Arc<dyn Lookup>,
    /// `outbox.digest_item_max_chars`: the most characters of one item body in a digest.
    pub digest_item_max_chars: usize,
}

/// Read the PEM bundle of `outbox.webhook.extra_ca_bundle_path`. The certificates ADD to the
/// platform roots. A bundle with no certificate is an error.
///
/// # Errors
///
/// When the file cannot be read, or holds no valid certificate.
pub fn read_extra_roots(path: &Path) -> anyhow::Result<Vec<CertificateDer<'static>>> {
    let pem = std::fs::read(path).with_context(|| format!("read outbox.webhook.extra_ca_bundle_path {}", path.display()))?;
    let roots = CertificateDer::pem_slice_iter(&pem)
        .collect::<Result<Vec<_>, _>>()
        .with_context(|| format!("parse outbox.webhook.extra_ca_bundle_path {}", path.display()))?;
    anyhow::ensure!(!roots.is_empty(), "outbox.webhook.extra_ca_bundle_path {} holds no certificate", path.display());
    Ok(roots)
}

/// The signature header value: `v1,<base64>` per secret, space-separated, current first. Each one
/// is HMAC-SHA256 over `id.timestamp.body` with the secret bytes.
#[must_use]
pub fn sign(secrets: &[WebhookSecret], id: &str, timestamp: i64, body: &[u8]) -> String {
    let mut signed = format!("{id}.{timestamp}.").into_bytes();
    signed.extend_from_slice(body);
    secrets
        .iter()
        .map(|s| {
            let key = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, s.as_bytes());
            format!("v1,{}", STANDARD.encode(aws_lc_rs::hmac::sign(&key, &signed).as_ref()))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The webhook channel. It holds one client for all sends.
pub struct WebhookChannel {
    client: reqwest::Client,
    allow_private: bool,
    digest_item_max_chars: usize,
}

/// The address policy of the webhook client. With `allow_private` every address is allowed, as
/// before the policy type existed.
fn address_policy(allow_private: bool) -> anyhow::Result<AddressPolicy> {
    if !allow_private {
        return Ok(AddressPolicy::global());
    }
    let all = |text: &str| text.parse().map_err(|e| anyhow::anyhow!("a built-in CIDR block does not parse: {e}"));
    Ok(AddressPolicy {
        allow_global: true,
        allowed: vec![all("0.0.0.0/0")?, all("::/0")?],
        denied: vec![],
        denied_nets: vec![],
    })
}

impl WebhookChannel {
    /// Build the client.
    ///
    /// # Errors
    ///
    /// When an extra root is not a valid certificate, or the client does not build.
    pub fn new(settings: WebhookSettings) -> anyhow::Result<Self> {
        let roots = settings
            .extra_roots
            .iter()
            .map(|der| reqwest::Certificate::from_der(der))
            .collect::<Result<Vec<_>, _>>()
            .context("an extra webhook root is not a valid certificate")?;
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .connect_timeout(settings.connect_timeout)
            .timeout(settings.total_timeout)
            .dns_resolver(Arc::new(FilteringResolver::new(settings.lookup, address_policy(settings.allow_private_targets)?)))
            .https_only(true);
        if !roots.is_empty() {
            builder = builder.tls_certs_merge(roots);
        }
        Ok(WebhookChannel {
            client: builder.build().context("build the webhook client")?,
            allow_private: settings.allow_private_targets,
            digest_item_max_chars: settings.digest_item_max_chars,
        })
    }
}

#[async_trait]
impl Channel for WebhookChannel {
    fn kind(&self) -> ChannelKind {
        ChannelKind::Webhook
    }

    async fn send(&self, claim: &ClaimedSend, secrets: &[WebhookSecret]) -> SendResult {
        let shown = redact_url(&claim.channel.target);
        if claim.items.is_empty() {
            return SendResult::Permanent("the claim holds no message".to_string());
        }
        if secrets.is_empty() {
            return SendResult::ChannelFault {
                reason: FaultReason::Secret,
                host_wide: false,
                detail: "no signing secret".to_string(),
            };
        }
        // The resolver never sees an IP literal, so the address rules for one run here.
        let Ok(url) = parse_webhook_target(&claim.channel.target, self.allow_private) else {
            return target_fault();
        };
        // `webhook-id` is the event id: the message id, or the digest id of a digest. The data of
        // an approval request holds the approval token and the approval URL. Never print the
        // event or its body with `Debug`, and never put them into a log line or an error text.
        let Ok(event) = outbox_event(claim, self.digest_item_max_chars) else {
            return SendResult::Permanent(BadPayload.to_string());
        };
        let body = event.to_bytes();
        let timestamp = jiff::Timestamp::now().as_second();
        let signature = sign(secrets, event.id(), timestamp, &body);
        let response = self
            .client
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/cloudevents+json")
            .header("webhook-id", event.id())
            .header("webhook-timestamp", timestamp.to_string())
            .header("webhook-signature", signature)
            .body(body)
            .send()
            .await;
        match response {
            Ok(response) => classify(response.status().as_u16(), &shown),
            Err(error) => transport_error(error, &shown),
        }
    }
}

/// A target that fails the address rules: a channel fault with the generic text (no oracle).
fn target_fault() -> SendResult {
    SendResult::ChannelFault {
        reason: FaultReason::Target,
        host_wide: false,
        detail: TARGET_NOT_ALLOWED.to_string(),
    }
}

/// The error classes of spec §5.5. A 3xx (no redirect is followed) is a channel fault, and a 4xx
/// that §5.5 does not list is permanent (GAP-A).
fn classify(status: u16, shown: &str) -> SendResult {
    let detail = || format!("HTTP {status} from {shown}");
    let fault = |reason| SendResult::ChannelFault {
        reason,
        host_wide: false,
        detail: detail(),
    };
    match status {
        200..=299 => SendResult::Sent { provider_id: None },
        300..=399 => fault(FaultReason::Redirect),
        401 | 403 => fault(FaultReason::Auth),
        404 | 410 => fault(FaultReason::Target),
        408 | 425 | 429 => SendResult::Transient(detail()),
        400..=499 => SendResult::Permanent(detail()),
        _ => SendResult::Transient(detail()),
    }
}

/// A request that got no response. A name with no allowed address is a channel fault; every other
/// error (connect, TLS, timeout) is transient. The `reqwest` text holds the full URL, so the
/// detail is a fixed text with the scheme and the host, and the log drops the URL.
fn transport_error(error: reqwest::Error, shown: &str) -> SendResult {
    if refused_by_resolver(&error) {
        return target_fault();
    }
    let what = if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connect error"
    } else {
        "request error"
    };
    tracing::debug!(target = %shown, error = %ErrorChain(&error.without_url()), "a webhook request got no response");
    SendResult::Transient(format!("{what} at {shown}"))
}

/// True when the error chain holds the [`TargetRefused`] of the resolver.
fn refused_by_resolver(error: &reqwest::Error) -> bool {
    let mut next: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(e) = next {
        if e.is::<TargetRefused>() || e.downcast_ref::<std::io::Error>().and_then(|io| io.get_ref()).is_some_and(|inner| inner.is::<TargetRefused>()) {
            return true;
        }
        next = e.source();
    }
    false
}

/// An error and its sources, joined with `: `.
struct ErrorChain<'a>(&'a (dyn std::error::Error + 'static));

impl std::fmt::Display for ErrorChain<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)?;
        let mut next = self.0.source();
        while let Some(e) = next {
            write!(f, ": {e}")?;
            next = e.source();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(byte: u8) -> WebhookSecret {
        WebhookSecret::new(vec![byte; 32])
    }

    const FIXTURE_HEADER: &str = "v1,cCQ0Ob4oiGZ42RUCaM7KO8+6dKZ1K417GzgVXcFaen0= v1,ajYXYpc/y1f3d2Gu4nitNoNZFxHpGYk0yRBnZsSQsCs=";

    #[test]
    fn the_fixture_header_is_unchanged() {
        let secrets = [WebhookSecret::new(vec![0x5a; 32]), WebhookSecret::new(b"Jefe".to_vec())];
        assert_eq!(sign(&secrets, "msg_fixture", 1_800_000_000, br#"{"fixture":true}"#), FIXTURE_HEADER);
    }

    #[test]
    fn two_secrets_give_two_signatures() {
        let header = sign(&[s(1), s(2)], "id", 1, b"x");
        let parts: Vec<&str> = header.split(' ').collect();
        assert_eq!(parts.len(), 2);
        assert!(parts.iter().all(|p| p.starts_with("v1,")));
        assert_ne!(parts[0], parts[1]);
        assert_eq!(sign(&[s(1)], "id", 1, b"x"), parts[0]);
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn hmac_sha256_matches_rfc_4231_test_case_2() {
        let key = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, b"Jefe");
        let tag = aws_lc_rs::hmac::sign(&key, b"what do ya want for nothing?");
        assert_eq!(hex(tag.as_ref()), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }

    #[test]
    fn the_classes_of_spec_5_5() {
        let class = |code| match classify(code, "https://h") {
            SendResult::Sent { .. } => "sent".to_string(),
            SendResult::Transient(_) => "transient".to_string(),
            SendResult::Permanent(_) => "permanent".to_string(),
            SendResult::ChannelFault { reason, .. } => reason.as_str().to_string(),
        };
        for (code, want) in [
            (200, "sent"),
            (204, "sent"),
            (301, "redirect"),
            (302, "redirect"),
            (307, "redirect"),
            (400, "permanent"),
            (401, "auth"),
            (403, "auth"),
            (404, "target"),
            (405, "permanent"),
            (408, "transient"),
            (409, "permanent"),
            (410, "target"),
            (413, "permanent"),
            (415, "permanent"),
            (422, "permanent"),
            (425, "transient"),
            (429, "transient"),
            (500, "transient"),
            (503, "transient"),
        ] {
            assert_eq!(class(code), want, "{code}");
        }
        assert_eq!(classify(503, "https://h"), SendResult::Transient("HTTP 503 from https://h".into()));
    }

    #[test]
    fn a_ca_bundle_reads_its_roots() {
        let dir = tempfile::tempdir().unwrap();
        let cert = rcgen::generate_simple_self_signed(vec!["a.test".to_string()]).unwrap();
        let path = dir.path().join("ca.pem");
        std::fs::write(&path, cert.cert.pem()).unwrap();
        let roots = read_extra_roots(&path).unwrap();
        assert_eq!(roots, vec![cert.cert.der().clone()]);
        std::fs::write(&path, "no pem block here\n").unwrap();
        assert!(read_extra_roots(&path).is_err());
        assert!(read_extra_roots(&dir.path().join("missing.pem")).is_err());
    }
}
