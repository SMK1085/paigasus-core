// SPDX-License-Identifier: Apache-2.0

//! The decision recorder (SMA-793 spec §5.8): one `AgentToolDecisionEvent` for each final decision,
//! on `gateway.decision.<org>.agent` of the `GATEWAY_DECISIONS` stream, before the tool runs.
//!
//! The publish waits for the PubAck. A failed publish, a missing PubAck and a publish that does not
//! complete in [`RECORD_TIMEOUT`] are each an error, so the decision becomes Deny (A2). The record
//! never holds the raw arguments: only their keyed digest (A1). The digest is over the canonical
//! JSON bytes of the arguments, so the same arguments give the same digest in every key order.
//!
//! `Nats-Msg-Id` is the decision id, so a retry inside the duplicate window is stored once. A retry
//! must publish the SAME built record again ([`NatsDecisionRecorder::publish`]). One call of
//! `DecisionRecorder::record` is one decision: it mints a new decision id each time, so a retry
//! through `record` stores two records for one decision. The PubAck must name
//! `GATEWAY_DECISIONS`; a PubAck that names another stream is an error.
//! `Nats-Expected-Stream` is `GATEWAY_DECISIONS`, so a broker where another stream holds the
//! subject stores nothing. The client uses the inbox prefix [`DECISION_INBOX_PREFIX`], the only
//! inbox that the `agent-host-decision-publisher` identity can read.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use async_nats::jetstream::{self, context::PublishErrorKind, message::PublishMessage};
use paigasus_agent_host_core::json::canonical_json;
use paigasus_agent_host_core::permission::{Basis, DecisionRecorder, FinalDecision, RecordError, RiskTier, ScreenRecord, Severity, ToolCall, ToolCallRecord};
use paigasus_gateway_core::decision_log::{AGENT_PROBE_SUBJECT, AgentDecisionRecord, ArgumentDigest, DigestKey, agent_subject, from_agent_event, to_agent_event};
use paigasus_kernel::agent_policy::ActionOutcome;
use paigasus_proto::paigasus::gateway::v1 as pb;
use prost::Message;
use uuid::Uuid;

use crate::adapters::id::mint_uuid;
use crate::adapters::nats::DECISION_INBOX_PREFIX;
use crate::adapters::nats::consumer::NatsBootError;
use crate::config::DecisionsNatsConfig;

/// The stream of the decision records. `Nats-Expected-Stream` names it.
pub const DECISION_STREAM: &str = "GATEWAY_DECISIONS";

/// The time limit of one publish, PubAck included. It is shorter than the 5 s request timeout of
/// the `async-nats` JetStream context, so this limit always fires first.
pub const RECORD_TIMEOUT: Duration = Duration::from_secs(3);

/// The client name that the broker shows for this connection.
const CLIENT_NAME: &str = "paigasus-agent-host-decision-publisher";

/// The facts of a record that the recorder gives: the id, the time and the place in the sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordHeader {
    /// The decision id. It is also the `Nats-Msg-Id`.
    pub decision_id: Uuid,
    /// The time of the decision.
    pub decided_at: SystemTime,
    /// The id of this worker process.
    pub instance_id: Uuid,
    /// The dense counter of the org of the record in this process.
    pub sequence: u64,
}

/// The keyed digest of the arguments, over `serde_json::to_vec(&canonical_json(args))`.
///
/// The agent host build has `serde_json/preserve_order`, so the bytes of a raw `to_vec(args)`
/// depend on the key order. The canonical form gives one digest for the same content.
#[must_use]
pub fn argument_digest(key: &DigestKey, args: &serde_json::Value) -> ArgumentDigest {
    // A `Value` always serializes: its map keys are strings.
    let bytes = serde_json::to_vec(&canonical_json(args.clone())).expect("a JSON value serializes");
    key.digest(&bytes)
}

fn tier_to_pb(tier: Option<RiskTier>) -> pb::AgentToolRisk {
    match tier {
        None => pb::AgentToolRisk::Unspecified,
        Some(RiskTier::ReadOnly) => pb::AgentToolRisk::ReadOnly,
        Some(RiskTier::InternalWrite) => pb::AgentToolRisk::InternalWrite,
        Some(RiskTier::ExternalWrite) => pb::AgentToolRisk::ExternalWrite,
        Some(RiskTier::Destructive) => pb::AgentToolRisk::Destructive,
    }
}

/// The record holds a severity of the four known levels only. A new kernel level is an error, not
/// a silent "unspecified".
fn severity_to_pb(severity: Severity) -> Result<pb::FindingSeverity, RecordError> {
    match severity {
        Severity::Info => Ok(pb::FindingSeverity::Info),
        Severity::Low => Ok(pb::FindingSeverity::Low),
        Severity::Medium => Ok(pb::FindingSeverity::Medium),
        Severity::High => Ok(pb::FindingSeverity::High),
        _ => Err(RecordError::Publish("the record cannot hold a finding severity that it does not know".to_owned())),
    }
}

fn action_to_pb(outcome: &ActionOutcome) -> pb::AgentActionResult {
    pb::AgentActionResult {
        permitted: outcome.permitted,
        determining: outcome.determining.clone(),
        truncated: false,
        errored_forbids: outcome.errored_forbids.clone(),
    }
}

/// Build the record of one decision, with the limits applied (R8a).
///
/// The PRNs are canonical (`Prn::canonical`), so the export filters match them. The record holds
/// the digest of the arguments and the findings of the screen, never the arguments or the
/// message text.
///
/// # Errors
///
/// [`RecordError::Publish`] when the record cannot be built. The decision is then Deny.
pub fn build_record(call: &ToolCall, record: &ToolCallRecord, header: RecordHeader, key: &DigestKey) -> Result<AgentDecisionRecord, RecordError> {
    let decision = match record.decision {
        FinalDecision::Allow => pb::AgentDecision::Allow,
        FinalDecision::Deny => pb::AgentDecision::Deny,
        FinalDecision::Defer => pb::AgentDecision::Defer,
    };
    let basis = match record.basis {
        Basis::Policy => pb::AgentDecisionBasis::Policy,
        Basis::ToolUnavailable => pb::AgentDecisionBasis::ToolUnavailable,
        Basis::Failure => pb::AgentDecisionBasis::Failure,
        Basis::Approval => pb::AgentDecisionBasis::Approval,
    };
    // The approver and the basis `Approval` come together. A record with one and not the other
    // is a defect, and the call is denied.
    let approver_prn = match (record.basis, &record.approver_prn) {
        (Basis::Approval, Some(prn)) if !prn.is_empty() => prn.clone(),
        (Basis::Approval, _) => return Err(RecordError::Publish("an approval record needs the approver".to_owned())),
        (_, Some(_)) => return Err(RecordError::Publish("only an approval record names an approver".to_owned())),
        (_, None) => String::new(),
    };
    let (state, findings) = match &record.screen {
        ScreenRecord::NotNeeded => (pb::AgentScreenState::NotNeeded, Vec::new()),
        ScreenRecord::Disabled => (pb::AgentScreenState::Disabled, Vec::new()),
        ScreenRecord::Failed => (pb::AgentScreenState::Failed, Vec::new()),
        ScreenRecord::On(findings) => {
            let findings = findings
                .iter()
                .map(|f| {
                    Ok(pb::Finding {
                        kind: f.kind.clone(),
                        severity: severity_to_pb(f.severity)?.into(),
                        detector: f.detector.clone(),
                        // The screen answer has no detector version.
                        detector_version: String::new(),
                    })
                })
                .collect::<Result<Vec<_>, RecordError>>()?;
            (pb::AgentScreenState::On, findings)
        }
    };
    let digest = argument_digest(key, &call.args);
    let event = pb::AgentToolDecisionEvent {
        decision_id: header.decision_id.hyphenated().to_string(),
        decided_at: Some(prost_types::Timestamp::from(header.decided_at)),
        instance_id: header.instance_id.hyphenated().to_string(),
        sequence: header.sequence,
        org_id: call.agent.org().hyphenated().to_string(),
        principal_prn: call.principal.as_prn().canonical(),
        agent_prn: call.agent.as_prn().canonical(),
        run_id: call.run.as_prn().canonical(),
        thread_id: call.thread.uuid().hyphenated().to_string(),
        turn: call.turn,
        call_index: call.call_index,
        tool: call.tool.clone(),
        tool_truncated: false,
        tool_risk: tier_to_pb(call.tier).into(),
        decision: decision.into(),
        basis: basis.into(),
        invoke: record.verdict.as_ref().map(|v| action_to_pb(&v.invoke)),
        unattended: record.verdict.as_ref().and_then(|v| v.unattended.as_ref()).map(action_to_pb),
        screen: Some(pb::AgentScreen {
            state: state.into(),
            findings,
            truncated: false,
        }),
        arguments: Some(pb::ArgumentDigest {
            hmac_sha256: digest.hmac_sha256.to_vec().into(),
            key_id: digest.key_id.clone(),
        }),
        reason_code: record.reason_code.to_owned(),
        approver_prn,
    };
    let built = from_agent_event(event).map_err(|e| RecordError::Publish(format!("the record could not be built: {e}")))?;
    Ok(built.capped())
}

/// The error of the publish step, before the PubAck.
fn publish_error(e: &jetstream::context::PublishError) -> RecordError {
    match e.kind() {
        PublishErrorKind::TimedOut => RecordError::Timeout,
        kind => RecordError::Publish(format!("{kind:?}")),
    }
}

/// The error of the PubAck step. `StreamNotFound` is the "no responders" answer: no stream took
/// the message, so no PubAck comes.
fn ack_error(e: &jetstream::context::PublishError) -> RecordError {
    match e.kind() {
        PublishErrorKind::StreamNotFound => RecordError::NoAck,
        PublishErrorKind::TimedOut => RecordError::Timeout,
        _ => RecordError::Publish(e.to_string()),
    }
}

/// Publish `msg` on `subject` and wait for the PubAck, at most [`RECORD_TIMEOUT`]. The PubAck must
/// name [`DECISION_STREAM`].
async fn publish_acked(js: &jetstream::Context, subject: String, msg: PublishMessage) -> Result<(), RecordError> {
    let publish = async {
        let ack = js.send_publish(subject, msg).await.map_err(|e| publish_error(&e))?;
        let ack = ack.await.map_err(|e| ack_error(&e))?;
        if ack.stream != DECISION_STREAM {
            return Err(RecordError::Publish(format!("the PubAck names the stream {:?}, not {DECISION_STREAM}", ack.stream)));
        }
        Ok(())
    };
    tokio::time::timeout(RECORD_TIMEOUT, publish).await.map_err(|_| RecordError::Timeout)?
}

/// The `DecisionRecorder` over NATS JetStream.
pub struct NatsDecisionRecorder {
    js: jetstream::Context,
    instance_id: Uuid,
    /// The next sequence number of each org. One worker serves many orgs, and the export of an
    /// org reads only that org's records, so each org has its own dense counter from 0. A
    /// counter for the whole process would show false gaps in an org's export and leak the
    /// decision volume of the other orgs (B-I1).
    sequences: Mutex<HashMap<Uuid, u64>>,
    digest: DigestKey,
}

impl std::fmt::Debug for NatsDecisionRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NatsDecisionRecorder").field("instance_id", &self.instance_id).finish_non_exhaustive()
    }
}

impl NatsDecisionRecorder {
    /// Connect with the identity of `cfg`. The creds file is read and parsed once here, so a bad
    /// file is a boot error that names the path. The callback then reads it again on every connect
    /// attempt. The client connects in the background and reconnects without limit. A `ca_file`
    /// replaces the system trust store.
    ///
    /// # Errors
    ///
    /// [`NatsBootError`] when the creds file is bad or the options are refused.
    pub async fn connect(cfg: &DecisionsNatsConfig, digest: DigestKey) -> Result<Self, NatsBootError> {
        let mut opts = match &cfg.creds_file {
            Some(path) => {
                let raw = tokio::fs::read_to_string(path).await.map_err(|source| NatsBootError::Credentials { path: path.clone(), source })?;
                paigasus_nats_creds::parse_credentials(&raw).map_err(|source| NatsBootError::CredentialsParse { path: path.clone(), source })?;
                let path = path.clone();
                async_nats::ConnectOptions::with_auth_callback(move |nonce| {
                    let path = path.clone();
                    async move { paigasus_nats_creds::auth_from_credentials(&path, &nonce).await }
                })
            }
            None => async_nats::ConnectOptions::new(),
        };
        opts = opts.name(CLIENT_NAME).custom_inbox_prefix(DECISION_INBOX_PREFIX).retry_on_initial_connect().max_reconnects(None);
        if let Some(ca) = &cfg.ca_file {
            opts = opts.add_root_certificates(PathBuf::from(ca));
        }
        let client = opts.connect(cfg.url.as_str()).await.map_err(|e| NatsBootError::Connect(e.kind()))?;
        Ok(Self {
            js: jetstream::new(client),
            instance_id: mint_uuid(),
            sequences: Mutex::new(HashMap::new()),
            digest,
        })
    }

    /// The boot probe: one message on [`AGENT_PROBE_SUBJECT`], with a PubAck.
    ///
    /// # Errors
    ///
    /// [`RecordError`] when the publish fails, no PubAck comes, or the time limit ends.
    pub async fn probe(&self) -> Result<(), RecordError> {
        let msg = PublishMessage::build().payload(Vec::new().into()).expected_stream(DECISION_STREAM);
        publish_acked(&self.js, AGENT_PROBE_SUBJECT.to_owned(), msg).await
    }

    /// The record of one call, with a new decision id and the next sequence number of its org. A
    /// failed publish leaves a gap in the sequence of that org, which the export shows.
    ///
    /// # Errors
    ///
    /// [`RecordError::Publish`] when the record cannot be built.
    pub fn record_of(&self, call: &ToolCall, record: &ToolCallRecord) -> Result<AgentDecisionRecord, RecordError> {
        let header = RecordHeader {
            decision_id: mint_uuid(),
            decided_at: SystemTime::now(),
            instance_id: self.instance_id,
            sequence: self.next_sequence(call.agent.org()),
        };
        build_record(call, record, header, &self.digest)
    }

    /// The next sequence number of `org`, from 0. A poisoned lock still gives a number: the map
    /// holds only counters, so no half-written state can be in it.
    fn next_sequence(&self, org: Uuid) -> u64 {
        let mut sequences = self.sequences.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = sequences.entry(org).or_insert(0);
        let sequence = *next;
        *next += 1;
        sequence
    }

    /// Publish one record on `gateway.decision.<org>.agent` and wait for the PubAck.
    ///
    /// # Errors
    ///
    /// [`RecordError`] when the publish fails, no PubAck comes, or the time limit ends.
    pub async fn publish(&self, record: &AgentDecisionRecord) -> Result<(), RecordError> {
        let payload = to_agent_event(record).encode_to_vec();
        let msg = PublishMessage::build()
            .payload(payload.into())
            .expected_stream(DECISION_STREAM)
            .message_id(record.decision_id.hyphenated().to_string());
        publish_acked(&self.js, agent_subject(record.org), msg).await
    }
}

#[async_trait::async_trait]
impl DecisionRecorder for NatsDecisionRecorder {
    /// Build and publish the record of ONE decision. Each call mints a new decision id and the next
    /// sequence number, so do not call it again to retry a failed publish: that stores a second
    /// record for the same decision. To retry, call [`NatsDecisionRecorder::publish`] again with
    /// the record of [`NatsDecisionRecorder::record_of`]; the `Nats-Msg-Id` then keeps one copy.
    async fn record(&self, call: &ToolCall, record: &ToolCallRecord) -> Result<(), RecordError> {
        let built = self.record_of(call, record)?;
        self.publish(&built).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use paigasus_agent_host_core::ids::{AgentId, PrincipalId, RunId, ThreadId};
    use paigasus_agent_host_core::permission::{ScreenFinding, ScreenMessages, code};
    use paigasus_gateway_core::decision_log::{AGENT_ITEM_MAX_BYTES, AGENT_MAX_POLICY_IDS, AgentRecordBasis, AgentRecordDecision, AgentScreenState};
    use paigasus_kernel::agent_policy::{AgentDecision, AgentVerdict};
    use serde_json::{Map, Value, json};

    use super::*;

    const ORG: &str = "0190a100-0000-7000-8000-0000000000a1";
    /// A unique marker in the arguments and the messages. It must never reach a record.
    const MARKER: &str = "zq-arg-marker-7f3c";

    fn key() -> DigestKey {
        DigestKey::new("k1".into(), "k".repeat(32).into()).unwrap()
    }

    fn header() -> RecordHeader {
        RecordHeader {
            decision_id: Uuid::from_u128(1),
            decided_at: SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000),
            instance_id: Uuid::from_u128(9),
            sequence: 4,
        }
    }

    fn call(tier: Option<RiskTier>) -> ToolCall {
        let org = Uuid::try_parse(ORG).unwrap();
        ToolCall {
            agent: AgentId::new(org, Uuid::from_u128(0xa6)),
            principal: PrincipalId::from_uuid(Uuid::from_u128(0xaa)),
            run: RunId::new(org, Uuid::from_u128(0x77)),
            thread: ThreadId::from_uuid(Uuid::from_u128(0xf1)),
            turn: 3,
            call_index: 2,
            tool: "send_mail".to_owned(),
            tier,
            args: json!({"to": "a@example.com", "body": MARKER}),
            schema: None,
            messages: Arc::new(ScreenMessages {
                instructions: MARKER.to_owned(),
                first_user: MARKER.to_owned(),
                latest_user: MARKER.to_owned(),
            }),
        }
    }

    fn allow(screen: ScreenRecord) -> ToolCallRecord {
        ToolCallRecord {
            decision: FinalDecision::Allow,
            basis: Basis::Policy,
            verdict: Some(AgentVerdict {
                decision: AgentDecision::Allow,
                invoke: ActionOutcome {
                    permitted: true,
                    determining: vec!["p-invoke".to_owned()],
                    errored: Vec::new(),
                    errored_forbids: Vec::new(),
                },
                unattended: Some(ActionOutcome {
                    permitted: true,
                    determining: vec!["p-unattended".to_owned()],
                    errored: Vec::new(),
                    errored_forbids: Vec::new(),
                }),
                failed: false,
            }),
            screen,
            reason_code: code::ALLOW,
            approver_prn: None,
        }
    }

    fn finding(kind: &str, severity: Severity, detector: &str) -> ScreenFinding {
        ScreenFinding {
            kind: kind.to_owned(),
            severity,
            detector: detector.to_owned(),
        }
    }

    #[test]
    fn each_tier_maps_to_its_wire_string() {
        for tier in RiskTier::ALL {
            let r = build_record(&call(Some(tier)), &allow(ScreenRecord::NotNeeded), header(), &key()).unwrap();
            assert_eq!(r.tool_risk.as_deref(), Some(tier.as_wire()), "{tier:?}");
            let event = to_agent_event(&r);
            assert_ne!(event.tool_risk, i32::from(pb::AgentToolRisk::Unspecified), "{tier:?} is not a silent default");
        }
        let none = build_record(&call(None), &allow(ScreenRecord::NotNeeded), header(), &key()).unwrap();
        assert_eq!(none.tool_risk, None, "a tool that the agent does not have has no tier");
    }

    #[test]
    fn the_prns_are_canonical() {
        // Upper-case UUIDs in the input: the record holds the lower-case canonical form.
        let mut c = call(Some(RiskTier::ReadOnly));
        c.agent = AgentId::parse(&format!("prn:pgs:agents::{}:agent/0190A1E5-0000-7000-8000-0000000000A6", ORG.to_uppercase())).unwrap();
        c.principal = PrincipalId::parse("prn:pgs:iam:::principal/0190A1E5-0000-7000-8000-0000000000AA").unwrap();
        let r = build_record(&c, &allow(ScreenRecord::NotNeeded), header(), &key()).unwrap();
        assert_eq!(r.agent_prn, format!("prn:pgs:agents::{ORG}:agent/0190a1e5-0000-7000-8000-0000000000a6"));
        assert_eq!(r.principal_prn, "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000aa");
        assert_eq!(r.org, Uuid::try_parse(ORG).unwrap());
        assert_eq!(r.run_id, format!("prn:pgs:agents::{ORG}:run/{}", Uuid::from_u128(0x77)));
        assert_eq!(r.thread_id, Uuid::from_u128(0xf1).to_string());
    }

    #[test]
    fn the_digest_does_not_depend_on_the_key_order() {
        let mut a = Map::new();
        a.insert("to".into(), json!("a@example.com"));
        a.insert("opts".into(), json!({"z": 1, "a": 2}));
        let mut inner = Map::new();
        inner.insert("a".into(), json!(2));
        inner.insert("z".into(), json!(1));
        let mut b = Map::new();
        b.insert("opts".into(), Value::Object(inner));
        b.insert("to".into(), json!("a@example.com"));
        let (a, b) = (Value::Object(a), Value::Object(b));
        assert_ne!(serde_json::to_vec(&a).unwrap(), serde_json::to_vec(&b).unwrap(), "the precondition: preserve_order is on");
        assert_eq!(argument_digest(&key(), &a), argument_digest(&key(), &b));
        let want = key().digest(br#"{"opts":{"a":2,"z":1},"to":"a@example.com"}"#);
        assert_eq!(argument_digest(&key(), &a), want, "the digest is over the canonical bytes");
    }

    #[test]
    fn the_record_holds_the_digest_and_the_findings_not_the_arguments() {
        let screen = ScreenRecord::On(vec![finding("secret_in_args", Severity::High, "secret_in_args")]);
        let c = call(Some(RiskTier::ExternalWrite));
        let r = build_record(&c, &allow(screen), header(), &key()).unwrap();
        assert_eq!(r.arguments, Some(argument_digest(&key(), &c.args)));
        assert_eq!(r.screen, AgentScreenState::On);
        assert_eq!(r.findings.len(), 1);
        let f = &r.findings[0];
        assert_eq!((f.kind.as_str(), f.severity, f.detector.as_str()), ("secret_in_args", Some(Severity::High), "secret_in_args"));
        let bytes = to_agent_event(&r).encode_to_vec();
        assert!(!bytes.windows(MARKER.len()).any(|w| w == MARKER.as_bytes()), "no argument or message text in the record");
        assert!(!format!("{r:?}").contains(MARKER));
    }

    #[test]
    fn the_header_the_decision_and_the_verdict_go_into_the_record() {
        let r = build_record(&call(Some(RiskTier::Destructive)), &allow(ScreenRecord::Disabled), header(), &key()).unwrap();
        assert_eq!((r.decision_id, r.instance_id, r.sequence), (Uuid::from_u128(1), Uuid::from_u128(9), 4));
        assert_eq!(r.decided_at, header().decided_at);
        assert_eq!((r.turn, r.call_index, r.tool.as_str()), (3, 2, "send_mail"));
        assert_eq!((r.decision, r.basis, r.screen), (AgentRecordDecision::Allow, AgentRecordBasis::Policy, AgentScreenState::Disabled));
        assert_eq!(r.invoke.as_ref().unwrap().determining, vec!["p-invoke".to_owned()]);
        assert_eq!(r.unattended.as_ref().unwrap().determining, vec!["p-unattended".to_owned()]);
        assert_eq!(r.reason_code, "");

        let failed = ToolCallRecord {
            decision: FinalDecision::Deny,
            basis: Basis::Failure,
            verdict: None,
            screen: ScreenRecord::NotNeeded,
            reason_code: code::CHECK_FAILED,
            approver_prn: None,
        };
        let r = build_record(&call(None), &failed, header(), &key()).unwrap();
        assert_eq!((r.decision, r.basis, r.screen), (AgentRecordDecision::Deny, AgentRecordBasis::Failure, AgentScreenState::NotNeeded));
        assert_eq!((r.invoke, r.unattended), (None, None));
        assert_eq!(r.reason_code, "check_failed");
        let defer = ToolCallRecord {
            decision: FinalDecision::Defer,
            basis: Basis::ToolUnavailable,
            ..failed
        };
        let r = build_record(&call(None), &defer, header(), &key()).unwrap();
        assert_eq!((r.decision, r.basis), (AgentRecordDecision::Defer, AgentRecordBasis::ToolUnavailable));
    }

    /// C41: the re-check of an approved call writes `allow` with basis `Approval` and the approver.
    #[test]
    fn the_approval_basis_and_approver_reach_the_record() {
        let approver = "prn:pgs:iam:::principal/0190a100-0000-7000-8000-0000000000b1";
        let rec = ToolCallRecord {
            basis: Basis::Approval,
            reason_code: code::APPROVAL,
            approver_prn: Some(approver.to_owned()),
            ..allow(ScreenRecord::On(Vec::new()))
        };
        let r = build_record(&call(Some(RiskTier::ExternalWrite)), &rec, header(), &key()).unwrap();
        assert_eq!((r.decision, r.basis), (AgentRecordDecision::Allow, AgentRecordBasis::Approval));
        assert_eq!(r.approver_prn.as_deref(), Some(approver));
        assert_eq!(r.reason_code, "approval");
        let event = to_agent_event(&r);
        assert_eq!(event.basis, i32::from(pb::AgentDecisionBasis::Approval));
        assert_eq!(event.approver_prn, approver);
    }

    /// The approver and the basis `Approval` come together. A record with one and not the other
    /// is a defect: the write fails, so the call is denied.
    #[test]
    fn an_approver_comes_only_with_the_approval_basis() {
        let approver = Some("prn:pgs:iam:::principal/0190a100-0000-7000-8000-0000000000b1".to_owned());
        let c = call(Some(RiskTier::ExternalWrite));
        for (basis, approver_prn) in [
            (Basis::Approval, None),
            (Basis::Approval, Some(String::new())),
            (Basis::Policy, approver.clone()),
            (Basis::Failure, approver.clone()),
            (Basis::ToolUnavailable, approver.clone()),
        ] {
            let rec = ToolCallRecord {
                basis,
                approver_prn: approver_prn.clone(),
                ..allow(ScreenRecord::NotNeeded)
            };
            assert!(matches!(build_record(&c, &rec, header(), &key()), Err(RecordError::Publish(_))), "{basis:?} {approver_prn:?}");
        }
        // Control: no approver with a basis that is not `Approval` is a normal record.
        assert_eq!(build_record(&c, &allow(ScreenRecord::NotNeeded), header(), &key()).unwrap().approver_prn, None);
    }

    /// SMA-793 sweep: the failed screen state and the errored forbid ids reach the record, and the
    /// ids are capped like the determining ids (16 ids, 128 bytes, `truncated`).
    #[test]
    fn the_failed_screen_and_the_errored_forbids_reach_the_record() {
        let long = format!("{}\u{20ac}ab", "f".repeat(126));
        let mut rec = allow(ScreenRecord::Failed);
        let verdict = rec.verdict.as_mut().unwrap();
        verdict.invoke.permitted = false;
        verdict.invoke.errored_forbids = (0..17).map(|n| format!("f{n}")).collect();
        verdict.unattended.as_mut().unwrap().errored_forbids = vec![long, "ok".to_owned()];
        rec.decision = FinalDecision::Deny;
        let r = build_record(&call(Some(RiskTier::ExternalWrite)), &rec, header(), &key()).unwrap();
        assert_eq!(r.screen, AgentScreenState::Failed);
        let invoke = r.invoke.as_ref().unwrap();
        assert_eq!(invoke.errored_forbids.len(), AGENT_MAX_POLICY_IDS);
        assert_eq!(invoke.errored_forbids[0], "f0");
        assert!(invoke.truncated);
        let unattended = r.unattended.as_ref().unwrap();
        assert_eq!(unattended.errored_forbids[0].len(), 126, "cut on a char boundary");
        assert_eq!(unattended.errored_forbids[1], "ok");
        assert!(unattended.truncated);
        // The built record fits the stream limit.
        let size = to_agent_event(&r).encode_to_vec().len();
        assert!(size < 32 * 1024, "{size}");
    }

    /// R8a: any detector text, `budget` included, goes into the record as it is, and a long text is
    /// cut to 128 bytes with the `truncated` flag. The screen answer has no detector version, so
    /// the version is empty.
    #[test]
    fn any_detector_text_is_kept_and_a_long_one_is_cut() {
        let long = "d".repeat(200);
        let screen = ScreenRecord::On(vec![finding("detector_error", Severity::Medium, "budget"), finding("x", Severity::Low, &long)]);
        let r = build_record(&call(Some(RiskTier::ExternalWrite)), &allow(screen), header(), &key()).unwrap();
        assert_eq!(r.findings[0].detector, "budget");
        assert_eq!(r.findings[0].version, "");
        assert_eq!(r.findings[1].detector.len(), AGENT_ITEM_MAX_BYTES);
        assert!(r.findings_truncated);
        let mut c = call(Some(RiskTier::ExternalWrite));
        c.tool = "t".repeat(300);
        let r = build_record(&c, &allow(ScreenRecord::NotNeeded), header(), &key()).unwrap();
        assert_eq!(r.tool.len(), 128);
        assert!(r.tool_truncated);
    }
}
