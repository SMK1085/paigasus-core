// SPDX-License-Identifier: Apache-2.0

//! The bearer credential of an external agent (SMA-1045 spec sections 7.2 and 7.4).
//!
//! - [`SealedAgentOpener`] opens the sealed blob of a route with the gateway's [`KeyRing`]. The seal
//!   binds the blob to the org, the agent id, the credential generation and the URL of the route,
//!   exactly as the gateway received it. A blob does not open with other values.
//! - Nothing is cached (D11). Each call opens the blob, and the clear value stays in memory for the
//!   shortest time.
//! - A clear value that cannot be a bearer value is a `format` failure.
//! - A failure counts `gateway_agent_credential_open_failures_total{reason}` and logs the org, the
//!   agent id and the reason. For `unknown_key_id` it also logs the key id. Never the blob, never the
//!   credential, never the URL.
//! - Known limit: the clear value stays in zeroized memory until [`AgentBearer::header_value`] makes
//!   the header. The returned `HeaderValue` is itself a copy that nobody zeroizes, and `reqwest` and
//!   `hyper` copy it into more such buffers. The model credentials have the same limit.

use std::fmt;
use std::sync::Arc;

use axum::http::HeaderValue;
use paigasus_model_seal::{AgentCredentialAad, KeyRing, OpenError, blob_key_id};
use paigasus_observability::names;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::domain::agent_routes::{AgentRoute, SealedAgentCredential};

/// The largest clear credential, in bytes.
const MAX_BYTES: usize = 4096;
/// The text before the credential in the `Authorization` header.
const SCHEME: &str = "Bearer ";

/// The clear credential of one agent. `Debug` shows `<credential>`. There is no `Display` and no
/// `Clone`.
pub struct AgentBearer(Zeroizing<String>);

impl AgentBearer {
    /// `None` when the value cannot be a bearer value: it must have 1 to 4096 bytes, each from
    /// `0x21` to `0x7E`.
    #[must_use]
    pub fn new(secret: Zeroizing<String>) -> Option<Self> {
        let valid = (1..=MAX_BYTES).contains(&secret.len()) && secret.bytes().all(|b| b.is_ascii_graphic());
        valid.then_some(Self(secret))
    }

    /// The value of the `Authorization` header, marked as sensitive. It is a copy of the credential that
    /// nobody zeroizes. Make it directly before the request, and do not keep it.
    #[must_use]
    pub fn header_value(&self) -> HeaderValue {
        // The full capacity at the start: a buffer that grows leaves a copy that is not zeroized.
        let mut text = Zeroizing::new(String::with_capacity(SCHEME.len() + self.0.len()));
        text.push_str(SCHEME);
        text.push_str(&self.0);
        let mut value = HeaderValue::from_str(&text).expect("new() permits only bytes that a header value permits");
        value.set_sensitive(true);
        value
    }
}

impl fmt::Debug for AgentBearer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<credential>")
    }
}

/// Opens the sealed credential of an agent route.
pub trait AgentCredentialOpener: Send + Sync {
    /// The clear credential of the agent of `route` in `org`. A failure is counted and logged.
    ///
    /// # Errors
    ///
    /// The reason why the blob did not open. It holds no data.
    fn open(&self, org: Uuid, route: &AgentRoute, sealed: &SealedAgentCredential) -> Result<AgentBearer, OpenError>;
}

/// Every open failure reason, to prime the counter.
const OPEN_FAILURES: [OpenError; 4] = [OpenError::UnknownKeyId, OpenError::AadMismatch, OpenError::Format, OpenError::Internal];

/// Sets `gateway_agent_credential_open_failures_total` to 0 for each reason.
pub fn prime_agent_credential_metrics() {
    for e in OPEN_FAILURES {
        metrics::counter!(names::GATEWAY_AGENT_CREDENTIAL_OPEN_FAILURES_TOTAL, "reason" => e.as_reason()).increment(0);
    }
}

type OpenFn = dyn Fn(&KeyRing, &AgentCredentialAad<'_>, &[u8]) -> Result<Zeroizing<String>, OpenError> + Send + Sync;

/// Opens the sealed blobs of the agent routes with the gateway's key ring.
pub struct SealedAgentOpener {
    ring: Arc<KeyRing>,
    open: Box<OpenFn>,
}

impl SealedAgentOpener {
    #[must_use]
    pub fn new(ring: Arc<KeyRing>) -> Self {
        Self::with_open(ring, Box::new(paigasus_model_seal::open_agent_credential))
    }

    fn with_open(ring: Arc<KeyRing>, open: Box<OpenFn>) -> Self {
        Self { ring, open }
    }
}

impl fmt::Debug for SealedAgentOpener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedAgentOpener").field("ring", &self.ring).finish_non_exhaustive()
    }
}

impl AgentCredentialOpener for SealedAgentOpener {
    fn open(&self, org: Uuid, route: &AgentRoute, sealed: &SealedAgentCredential) -> Result<AgentBearer, OpenError> {
        // The URL goes in as received: a parsed URL can have another text.
        // `sealed.generation` is the number of the credential. `route.generation` is not.
        let aad = AgentCredentialAad {
            org,
            agent_id: route.agent_id,
            generation: sealed.generation,
            url: &route.url,
        };
        (self.open)(&self.ring, &aad, &sealed.blob)
            .and_then(|secret| AgentBearer::new(secret).ok_or(OpenError::Format))
            .inspect_err(|e| {
                let reason = e.as_reason();
                metrics::counter!(names::GATEWAY_AGENT_CREDENTIAL_OPEN_FAILURES_TOTAL, "reason" => reason).increment(1);
                // A field that is `None` is not in the line.
                let key_id = (*e == OpenError::UnknownKeyId).then(|| blob_key_id(&sealed.blob)).flatten();
                let key_id = key_id.as_ref().map(tracing::field::display);
                tracing::warn!(%org, agent = %route.agent_id, reason, key_id, "the agent credential could not be opened");
            })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use base64::Engine as _;
    use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
    use paigasus_model_seal::{RecipientPublicKey, seal_agent_credential};

    use super::*;
    use crate::domain::agent_routes::AgentProtocol;

    // Two X25519 key pairs from RFC 7748 section 6.1 (Alice and Bob).
    const SK1: &str = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
    const PK1: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
    const PK2: &str = "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";

    const CANARY: &str = "agent-TOPSECRET-0123456789-WXYZ";
    const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
    const AGENT: Uuid = Uuid::from_u128(0x0190a1d0_0000_7000_8000_0000000000e1);
    const OTHER: Uuid = Uuid::from_u128(0xbeef);
    /// A URL parser changes this text (the host letters and the default port).
    const URL: &str = "https://Agent.Example.com:443/run";
    const GENERATION: i64 = 3;

    fn key(s: &str) -> [u8; 32] {
        let v: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
        v.try_into().unwrap()
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    fn ring() -> Arc<KeyRing> {
        Arc::new(KeyRing::new(vec![Zeroizing::new(key(SK1))]).unwrap())
    }

    fn public(pk: &str) -> RecipientPublicKey {
        RecipientPublicKey::from_bytes(key(pk))
    }

    /// A route whose own generation differs from the credential generation.
    fn route(agent_id: Uuid, url: &str) -> AgentRoute {
        AgentRoute {
            agent_id,
            label: "bot".into(),
            description: String::new(),
            url: url.into(),
            protocol: AgentProtocol::AgUi,
            protocol_version: "1".into(),
            generation: 41,
            entry_paths: BTreeSet::new(),
            allow_system_messages: false,
            sealed_credential: None,
        }
    }

    /// Seals `secret` to `pk` for [`ORG`], [`AGENT`], [`GENERATION`] and [`URL`].
    fn sealed_for(pk: &str, secret: &str) -> SealedAgentCredential {
        let aad = AgentCredentialAad {
            org: ORG,
            agent_id: AGENT,
            generation: GENERATION,
            url: URL,
        };
        SealedAgentCredential {
            blob: seal_agent_credential(&public(pk), &aad, secret).unwrap(),
            generation: GENERATION,
        }
    }

    fn failures(snapshotter: &Snapshotter) -> BTreeMap<String, u64> {
        let mut out = BTreeMap::new();
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            let key = key.key();
            if key.name() != names::GATEWAY_AGENT_CREDENTIAL_OPEN_FAILURES_TOTAL {
                continue;
            }
            let labels: Vec<_> = key.labels().collect();
            assert_eq!(labels.len(), 1);
            assert_eq!(labels[0].key(), "reason");
            if let DebugValue::Counter(n) = value {
                out.insert(labels[0].value().to_owned(), n);
            }
        }
        out
    }

    /// Opens under a local recorder. The result must be a failure that counts `reason` one time.
    fn fail_once(opener: &SealedAgentOpener, sealed: &SealedAgentCredential, reason: &str) -> OpenError {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let err = metrics::with_local_recorder(&recorder, || opener.open(ORG, &route(AGENT, URL), sealed)).unwrap_err();
        assert_eq!(failures(&snapshotter), BTreeMap::from([(reason.to_owned(), 1)]));
        err
    }

    #[test]
    fn a_credential_opens_with_the_values_of_its_route() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let opener = SealedAgentOpener::new(ring());
        let sealed = sealed_for(PK1, CANARY);
        let header = metrics::with_local_recorder(&recorder, || opener.open(ORG, &route(AGENT, URL), &sealed).expect("opens").header_value());
        assert_eq!(failures(&snapshotter), BTreeMap::new());
        assert!(!logs.text().contains(CANARY), "{}", logs.text());
        assert_eq!(header, format!("Bearer {CANARY}").as_str());
        assert!(header.is_sensitive());
    }

    #[test]
    fn a_blob_does_not_open_with_other_values() {
        let opener = SealedAgentOpener::new(ring());
        let sealed = sealed_for(PK1, CANARY);
        let other_generation = SealedAgentCredential {
            generation: GENERATION + 1,
            ..sealed.clone()
        };
        let last_slash = format!("{URL}/");
        let rows = [
            ("org", OTHER, AGENT, URL, &sealed),
            ("agent id", ORG, OTHER, URL, &sealed),
            ("credential generation", ORG, AGENT, URL, &other_generation),
            ("URL", ORG, AGENT, "https://evil.example.com/run", &sealed),
            ("URL with a last slash", ORG, AGENT, last_slash.as_str(), &sealed),
            ("URL as a parser writes it", ORG, AGENT, "https://agent.example.com/run", &sealed),
        ];
        for (name, org, agent, url, sealed) in rows {
            assert_eq!(opener.open(org, &route(agent, url), sealed).err(), Some(OpenError::AadMismatch), "{name}");
        }
    }

    #[test]
    fn each_failure_counts_one_time_and_logs_no_value() {
        let good = sealed_for(PK1, CANARY);
        let foreign = sealed_for(PK2, CANARY);
        let foreign_id = public(PK2).id().to_hex();
        let stale = SealedAgentCredential {
            generation: GENERATION + 1,
            ..good.clone()
        };
        let empty = SealedAgentCredential {
            blob: Vec::new(),
            generation: GENERATION,
        };
        let short = SealedAgentCredential {
            blob: vec![1; 5],
            generation: GENERATION,
        };
        let real = SealedAgentOpener::new(ring());
        let broken = SealedAgentOpener::with_open(ring(), Box::new(|_: &KeyRing, _: &AgentCredentialAad<'_>, _: &[u8]| Err(OpenError::Internal)));
        let rows = [
            (&real, &foreign, OpenError::UnknownKeyId, "unknown_key_id"),
            (&real, &stale, OpenError::AadMismatch, "aad_mismatch"),
            (&real, &empty, OpenError::Format, "format"),
            (&real, &short, OpenError::Format, "format"),
            (&broken, &good, OpenError::Internal, "internal"),
        ];
        for (opener, sealed, error, reason) in rows {
            let (logs, _guard) = paigasus_logging::test_support::capture_logs();
            assert_eq!(fail_once(opener, sealed, reason), error);
            let text = logs.text();
            assert_eq!(text.matches("WARN").count(), 1, "{text}");
            assert!(text.contains(&format!("org={ORG}")), "{text}");
            assert!(text.contains(&format!("agent={AGENT}")), "{text}");
            assert!(text.contains(&format!("reason=\"{reason}\"")), "{text}");
            if error == OpenError::UnknownKeyId {
                assert!(text.contains(&format!("key_id={foreign_id}")), "{text}");
            } else {
                assert!(!text.contains("key_id="), "{text}");
            }
            let blob = &sealed.blob;
            let mut needles = vec![CANARY.to_owned(), hex(CANARY.as_bytes()), "Bearer".to_owned(), URL.to_owned(), "Agent.Example.com".to_owned()];
            if !blob.is_empty() {
                needles.extend([
                    hex(blob),
                    base64::engine::general_purpose::STANDARD.encode(blob),
                    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(blob),
                    format!("{blob:?}"),
                ]);
            }
            for needle in needles {
                assert!(!text.contains(&needle), "the log holds the value, the blob or the URL: {needle}");
            }
        }
    }

    #[test]
    fn a_value_that_is_no_bearer_value_is_a_format_failure() {
        let opener = SealedAgentOpener::new(ring());
        let long = "a".repeat(4097);
        for value in ["", "a b", "a\r\nx: y", "ä", "a\u{7f}", long.as_str()] {
            let (logs, _guard) = paigasus_logging::test_support::capture_logs();
            assert_eq!(fail_once(&opener, &sealed_for(PK1, value), "format"), OpenError::Format);
            let text = logs.text();
            assert_eq!(text.matches("WARN").count(), 1, "{text}");
            assert!(value.is_empty() || !text.contains(value), "{text}");
        }
        for value in ["!", "~", &"a".repeat(4096)] {
            let bearer = opener.open(ORG, &route(AGENT, URL), &sealed_for(PK1, value)).expect("opens");
            assert_eq!(bearer.header_value(), format!("Bearer {value}").as_str());
        }
    }

    #[test]
    fn debug_shows_no_credential() {
        let opener = SealedAgentOpener::new(ring());
        let bearer = opener.open(ORG, &route(AGENT, URL), &sealed_for(PK1, CANARY)).expect("opens");
        assert_eq!(format!("{bearer:?}"), "<credential>");
        let header = format!("{:?}", bearer.header_value());
        assert!(!header.contains(CANARY), "{header}");
        let dbg = format!("{opener:?}");
        assert!(!dbg.contains(CANARY), "{dbg}");
    }

    #[test]
    fn the_counter_starts_at_zero_for_each_reason() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, prime_agent_credential_metrics);
        let want: BTreeMap<String, u64> = ["aad_mismatch", "format", "internal", "unknown_key_id"].map(|r| (r.to_owned(), 0)).into();
        assert_eq!(failures(&snapshotter), want);
    }
}
