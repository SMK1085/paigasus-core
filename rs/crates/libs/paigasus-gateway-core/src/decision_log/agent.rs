// SPDX-License-Identifier: Apache-2.0
//! The record of one tool-call decision made in the agent host (SMA-793 § 5.8), its limits, and
//! its map to the `AgentToolDecisionEvent` proto. A record never holds raw arguments (A1). It has
//! no serde impl: the JSON-lines export builds its text by hand.

use std::fmt;
use std::time::SystemTime;

use paigasus_kernel::detect::Severity;
use paigasus_proto::paigasus::gateway::v1 as pb;
use uuid::Uuid;

use super::{ArgumentDigest, FindingRecord};

/// The last token of the subject of an agent record.
pub const AGENT_SUBJECT_SUFFIX: &str = "agent";
/// The subject of the boot probe. `_probe` is not a UUID, so no export reads it as an org.
pub const AGENT_PROBE_SUBJECT: &str = "gateway.decision._probe.agent";
/// The most bytes of a tool name in a record.
pub const AGENT_TOOL_MAX_BYTES: usize = 128;
/// The most bytes of one policy id or one finding string. A tenant writes these texts.
pub const AGENT_ITEM_MAX_BYTES: usize = 128;
/// The most policy ids in one action result.
pub const AGENT_MAX_POLICY_IDS: usize = 16;
/// The most findings in one record.
pub const AGENT_MAX_FINDINGS: usize = 32;

/// The subject of the agent records of one org: `gateway.decision.<org>.agent`.
#[must_use]
pub fn agent_subject(org: Uuid) -> String {
    format!("gateway.decision.{}.{AGENT_SUBJECT_SUFFIX}", org.hyphenated())
}

/// The final decision.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentRecordDecision {
    Allow,
    Deny,
    Defer,
}

/// How the decision was reached.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentRecordBasis {
    Policy,
    ToolUnavailable,
    Failure,
    /// A person approved the call. The record names the approver: `approver_prn` is `Some`. The
    /// agent host refuses to write an `Approval` record with no approver, and it refuses an
    /// approver with any other basis.
    Approval,
}

/// The state of the screen of the call.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentScreenState {
    NotNeeded,
    On,
    Disabled,
    /// The screen was needed and did not finish: an error, or the decision deadline.
    Failed,
}

/// The result of one action, with the ids of the policies that decided it.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentActionRecord {
    pub permitted: bool,
    pub determining: Vec<String>,
    /// The ids of the policies that errored on a `forbid`. Such a forbid denies, and
    /// `determining` then holds the satisfied `forbid` policies if one is satisfied, else the satisfied permits.
    pub errored_forbids: Vec<String>,
    /// A cut shortened `determining` or `errored_forbids`, or cut one of their ids.
    pub truncated: bool,
}

impl AgentActionRecord {
    #[must_use]
    pub fn new(permitted: bool, determining: Vec<String>) -> Self {
        Self {
            permitted,
            determining,
            errored_forbids: Vec::new(),
            truncated: false,
        }
    }
}

/// One decision of the agent host. It holds no raw arguments and no tool results.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDecisionRecord {
    pub decision_id: Uuid,
    pub decided_at: SystemTime,
    pub instance_id: Uuid,
    pub sequence: u64,
    pub org: Uuid,
    pub principal_prn: String,
    pub agent_prn: String,
    pub run_id: String,
    pub thread_id: String,
    pub turn: i64,
    pub call_index: u64,
    pub tool: String,
    pub tool_truncated: bool,
    /// The tier wire string. `None` for a tool that the agent does not have.
    pub tool_risk: Option<String>,
    pub decision: AgentRecordDecision,
    pub basis: AgentRecordBasis,
    pub invoke: Option<AgentActionRecord>,
    pub unattended: Option<AgentActionRecord>,
    pub screen: AgentScreenState,
    pub findings: Vec<FindingRecord>,
    pub findings_truncated: bool,
    pub arguments: Option<ArgumentDigest>,
    pub reason_code: String,
    /// The PRN of the approver. Set only when the basis is `Approval`.
    pub approver_prn: Option<String>,
}

/// Cut `s` to at most `max` bytes, on a char boundary. Returns `true` when it cut.
fn cut(s: &mut String, max: usize) -> bool {
    if s.len() <= max {
        return false;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    true
}

fn cap_action(a: &mut Option<AgentActionRecord>) {
    let Some(a) = a else { return };
    for ids in [&mut a.determining, &mut a.errored_forbids] {
        if ids.len() > AGENT_MAX_POLICY_IDS {
            ids.truncate(AGENT_MAX_POLICY_IDS);
            a.truncated = true;
        }
        for id in ids.iter_mut() {
            a.truncated |= cut(id, AGENT_ITEM_MAX_BYTES);
        }
    }
}

impl AgentDecisionRecord {
    /// Apply the limits. A cut sets the matching `truncated` flag. The tool name is cut on a
    /// char boundary.
    #[must_use]
    pub fn capped(mut self) -> Self {
        // `thread_id`, `run_id` and `reason_code` are not cut: the agent host makes them (a UUID,
        // a canonical PRN, a fixed code). Any free-text input that goes into them must be cut here.
        self.tool_truncated |= cut(&mut self.tool, AGENT_TOOL_MAX_BYTES);
        cap_action(&mut self.invoke);
        cap_action(&mut self.unattended);
        if self.findings.len() > AGENT_MAX_FINDINGS {
            self.findings.truncate(AGENT_MAX_FINDINGS);
            self.findings_truncated = true;
        }
        for f in &mut self.findings {
            for text in [&mut f.kind, &mut f.detector, &mut f.version] {
                self.findings_truncated |= cut(text, AGENT_ITEM_MAX_BYTES);
            }
        }
        self
    }
}

/// Why an event cannot become a record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentMapError {
    /// A field that must hold a UUID does not.
    BadUuid(&'static str),
    /// A field that the record needs is not set.
    MissingField(&'static str),
    /// An enum field is unspecified or unknown.
    BadEnum(&'static str),
    /// Another value is out of range.
    BadValue(&'static str),
}

impl fmt::Display for AgentMapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AgentMapError::BadUuid(field) => write!(f, "the field `{field}` is not a UUID"),
            AgentMapError::MissingField(field) => write!(f, "the field `{field}` is not set"),
            AgentMapError::BadEnum(field) => write!(f, "the field `{field}` holds an unspecified or unknown enum value"),
            AgentMapError::BadValue(field) => write!(f, "the field `{field}` holds a value out of range"),
        }
    }
}

impl std::error::Error for AgentMapError {}

fn i(v: impl Into<i32>) -> i32 {
    v.into()
}

fn risk_to_pb(r: Option<&str>) -> pb::AgentToolRisk {
    match r {
        Some("read_only") => pb::AgentToolRisk::ReadOnly,
        Some("internal_write") => pb::AgentToolRisk::InternalWrite,
        Some("external_write") => pb::AgentToolRisk::ExternalWrite,
        Some("destructive") => pb::AgentToolRisk::Destructive,
        _ => pb::AgentToolRisk::Unspecified,
    }
}

fn risk_from_pb(r: pb::AgentToolRisk) -> Option<String> {
    let s = match r {
        pb::AgentToolRisk::Unspecified => return None,
        pb::AgentToolRisk::ReadOnly => "read_only",
        pb::AgentToolRisk::InternalWrite => "internal_write",
        pb::AgentToolRisk::ExternalWrite => "external_write",
        pb::AgentToolRisk::Destructive => "destructive",
    };
    Some(s.to_owned())
}

fn severity_to_pb(s: Option<Severity>) -> pb::FindingSeverity {
    match s {
        Some(Severity::Info) => pb::FindingSeverity::Info,
        Some(Severity::Low) => pb::FindingSeverity::Low,
        Some(Severity::Medium) => pb::FindingSeverity::Medium,
        Some(Severity::High) => pb::FindingSeverity::High,
        None | Some(_) => pb::FindingSeverity::Unspecified,
    }
}

fn severity_from_pb(s: pb::FindingSeverity) -> Option<Severity> {
    match s {
        pb::FindingSeverity::Unspecified => None,
        pb::FindingSeverity::Info => Some(Severity::Info),
        pb::FindingSeverity::Low => Some(Severity::Low),
        pb::FindingSeverity::Medium => Some(Severity::Medium),
        pb::FindingSeverity::High => Some(Severity::High),
    }
}

fn action_to_pb(a: &AgentActionRecord) -> pb::AgentActionResult {
    pb::AgentActionResult {
        permitted: a.permitted,
        determining: a.determining.clone(),
        truncated: a.truncated,
        errored_forbids: a.errored_forbids.clone(),
    }
}

/// Map a record to the event. It never fails.
#[must_use]
pub fn to_agent_event(r: &AgentDecisionRecord) -> pb::AgentToolDecisionEvent {
    let decision = match r.decision {
        AgentRecordDecision::Allow => pb::AgentDecision::Allow,
        AgentRecordDecision::Deny => pb::AgentDecision::Deny,
        AgentRecordDecision::Defer => pb::AgentDecision::Defer,
    };
    let basis = match r.basis {
        AgentRecordBasis::Policy => pb::AgentDecisionBasis::Policy,
        AgentRecordBasis::ToolUnavailable => pb::AgentDecisionBasis::ToolUnavailable,
        AgentRecordBasis::Failure => pb::AgentDecisionBasis::Failure,
        AgentRecordBasis::Approval => pb::AgentDecisionBasis::Approval,
    };
    let state = match r.screen {
        AgentScreenState::NotNeeded => pb::AgentScreenState::NotNeeded,
        AgentScreenState::On => pb::AgentScreenState::On,
        AgentScreenState::Disabled => pb::AgentScreenState::Disabled,
        AgentScreenState::Failed => pb::AgentScreenState::Failed,
    };
    pb::AgentToolDecisionEvent {
        decision_id: r.decision_id.to_string(),
        decided_at: Some(prost_types::Timestamp::from(r.decided_at)),
        instance_id: r.instance_id.to_string(),
        sequence: r.sequence,
        org_id: r.org.to_string(),
        principal_prn: r.principal_prn.clone(),
        agent_prn: r.agent_prn.clone(),
        run_id: r.run_id.clone(),
        thread_id: r.thread_id.clone(),
        turn: r.turn,
        call_index: r.call_index,
        tool: r.tool.clone(),
        tool_truncated: r.tool_truncated,
        tool_risk: i(risk_to_pb(r.tool_risk.as_deref())),
        decision: i(decision),
        basis: i(basis),
        invoke: r.invoke.as_ref().map(action_to_pb),
        unattended: r.unattended.as_ref().map(action_to_pb),
        screen: Some(pb::AgentScreen {
            state: i(state),
            findings: r
                .findings
                .iter()
                .map(|f| pb::Finding {
                    kind: f.kind.clone(),
                    severity: i(severity_to_pb(f.severity)),
                    detector: f.detector.clone(),
                    detector_version: f.version.clone(),
                })
                .collect(),
            truncated: r.findings_truncated,
        }),
        arguments: r.arguments.as_ref().map(|a| pb::ArgumentDigest {
            hmac_sha256: bytes::Bytes::copy_from_slice(&a.hmac_sha256),
            key_id: a.key_id.clone(),
        }),
        reason_code: r.reason_code.clone(),
        approver_prn: r.approver_prn.clone().unwrap_or_default(),
    }
}

fn uuid(s: &str, field: &'static str) -> Result<Uuid, AgentMapError> {
    Uuid::try_parse(s).map_err(|_| AgentMapError::BadUuid(field))
}

fn action_from(a: pb::AgentActionResult) -> AgentActionRecord {
    let mut r = AgentActionRecord::new(a.permitted, a.determining);
    r.errored_forbids = a.errored_forbids;
    r.truncated = a.truncated;
    r
}

/// Map an event back to a record.
///
/// # Errors
/// `AgentMapError` when a UUID, a required field or an enum value is bad.
pub fn from_agent_event(e: pb::AgentToolDecisionEvent) -> Result<AgentDecisionRecord, AgentMapError> {
    let decided_at = e.decided_at.ok_or(AgentMapError::MissingField("decided_at"))?;
    let decided_at = SystemTime::try_from(decided_at).map_err(|_| AgentMapError::BadValue("decided_at"))?;
    let tool_risk = pb::AgentToolRisk::try_from(e.tool_risk).map_err(|_| AgentMapError::BadEnum("tool_risk"))?;
    let decision = match pb::AgentDecision::try_from(e.decision) {
        Ok(pb::AgentDecision::Allow) => AgentRecordDecision::Allow,
        Ok(pb::AgentDecision::Deny) => AgentRecordDecision::Deny,
        Ok(pb::AgentDecision::Defer) => AgentRecordDecision::Defer,
        _ => return Err(AgentMapError::BadEnum("decision")),
    };
    let basis = match pb::AgentDecisionBasis::try_from(e.basis) {
        Ok(pb::AgentDecisionBasis::Policy) => AgentRecordBasis::Policy,
        Ok(pb::AgentDecisionBasis::ToolUnavailable) => AgentRecordBasis::ToolUnavailable,
        Ok(pb::AgentDecisionBasis::Failure) => AgentRecordBasis::Failure,
        Ok(pb::AgentDecisionBasis::Approval) => AgentRecordBasis::Approval,
        _ => return Err(AgentMapError::BadEnum("basis")),
    };
    let screen = e.screen.ok_or(AgentMapError::MissingField("screen"))?;
    let state = match pb::AgentScreenState::try_from(screen.state) {
        Ok(pb::AgentScreenState::NotNeeded) => AgentScreenState::NotNeeded,
        Ok(pb::AgentScreenState::On) => AgentScreenState::On,
        Ok(pb::AgentScreenState::Disabled) => AgentScreenState::Disabled,
        Ok(pb::AgentScreenState::Failed) => AgentScreenState::Failed,
        _ => return Err(AgentMapError::BadEnum("screen.state")),
    };
    let findings = screen
        .findings
        .into_iter()
        .map(|f| {
            let s = pb::FindingSeverity::try_from(f.severity).map_err(|_| AgentMapError::BadEnum("screen.findings.severity"))?;
            Ok(FindingRecord::new(f.kind, severity_from_pb(s), f.detector, f.detector_version))
        })
        .collect::<Result<Vec<_>, AgentMapError>>()?;
    let arguments = match e.arguments {
        None => None,
        Some(a) => {
            let digest = <[u8; 32]>::try_from(a.hmac_sha256.as_ref()).map_err(|_| AgentMapError::BadValue("arguments.hmac_sha256"))?;
            Some(ArgumentDigest::new(digest, a.key_id))
        }
    };
    Ok(AgentDecisionRecord {
        decision_id: uuid(&e.decision_id, "decision_id")?,
        decided_at,
        instance_id: uuid(&e.instance_id, "instance_id")?,
        sequence: e.sequence,
        org: uuid(&e.org_id, "org_id")?,
        principal_prn: e.principal_prn,
        agent_prn: e.agent_prn,
        run_id: e.run_id,
        thread_id: e.thread_id,
        turn: e.turn,
        call_index: e.call_index,
        tool: e.tool,
        tool_truncated: e.tool_truncated,
        tool_risk: risk_from_pb(tool_risk),
        decision,
        basis,
        invoke: e.invoke.map(action_from),
        unattended: e.unattended.map(action_from),
        screen: state,
        findings,
        findings_truncated: screen.truncated,
        arguments,
        reason_code: e.reason_code,
        approver_prn: Some(e.approver_prn).filter(|p| !p.is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use prost::Message;

    use super::*;

    const ORG: &str = "0190a100-0000-7000-8000-0000000000a1";

    fn record() -> AgentDecisionRecord {
        AgentDecisionRecord {
            decision_id: Uuid::from_u128(1),
            decided_at: SystemTime::UNIX_EPOCH + Duration::new(1_700_000_000, 123_000_000),
            instance_id: Uuid::from_u128(9),
            sequence: 42,
            org: Uuid::try_parse(ORG).unwrap(),
            principal_prn: "prn:pgs:iam:::user/u".into(),
            agent_prn: "prn:pgs:agents:::agent/a".into(),
            run_id: "run-1".into(),
            thread_id: "thread-1".into(),
            turn: 3,
            call_index: 2,
            tool: "get_weather".into(),
            tool_truncated: false,
            tool_risk: Some("external_write".into()),
            decision: AgentRecordDecision::Deny,
            basis: AgentRecordBasis::Policy,
            invoke: Some(AgentActionRecord::new(true, vec!["p1".into()])),
            unattended: Some(AgentActionRecord::new(false, vec!["p2".into(), "p3".into()])),
            screen: AgentScreenState::On,
            findings: vec![
                FindingRecord::new("secret_in_args", Some(Severity::High), "built_in", "v1"),
                FindingRecord::new("judge_unsure", None, "judge", ""),
            ],
            findings_truncated: false,
            arguments: Some(ArgumentDigest::new([7; 32], "k1")),
            reason_code: "policy_deny".into(),
            approver_prn: None,
        }
    }

    fn round_trip(r: &AgentDecisionRecord) -> AgentDecisionRecord {
        let bytes = to_agent_event(r).encode_to_vec();
        from_agent_event(pb::AgentToolDecisionEvent::decode(bytes.as_slice()).unwrap()).unwrap()
    }

    #[test]
    fn the_record_round_trips_through_the_proto() {
        let r = record();
        assert_eq!(round_trip(&r), r);
        let mut none = record();
        none.tool_risk = None;
        none.invoke = None;
        none.unattended = None;
        none.arguments = None;
        none.screen = AgentScreenState::NotNeeded;
        none.findings.clear();
        none.basis = AgentRecordBasis::ToolUnavailable;
        none.decision = AgentRecordDecision::Defer;
        none.tool_truncated = true;
        none.findings_truncated = true;
        assert_eq!(round_trip(&none), none);
        // SMA-793 sweep: the errored forbids and the failed screen state survive the proto.
        let mut failed = record();
        failed.screen = AgentScreenState::Failed;
        failed.invoke = Some(AgentActionRecord {
            errored_forbids: vec!["f1".into(), "f2".into()],
            ..AgentActionRecord::new(false, vec!["p1".into()])
        });
        assert_eq!(round_trip(&failed), failed);
        assert_eq!(to_agent_event(&failed).invoke.unwrap().errored_forbids, ["f1", "f2"]);
        assert_eq!(to_agent_event(&failed).screen.unwrap().state, pb::AgentScreenState::Failed as i32);
    }

    #[test]
    fn the_approval_basis_round_trips() {
        let mut r = record();
        r.decision = AgentRecordDecision::Allow;
        r.basis = AgentRecordBasis::Approval;
        r.approver_prn = Some("prn:pgs:iam:::principal/0190a100-0000-7000-8000-0000000000b1".into());
        assert_eq!(round_trip(&r), r);
        let event = to_agent_event(&r);
        assert_eq!(event.basis, pb::AgentDecisionBasis::Approval as i32);
        assert_eq!(event.approver_prn, "prn:pgs:iam:::principal/0190a100-0000-7000-8000-0000000000b1");
        // No approver: the proto string is empty, and it maps back to `None`.
        let none = record();
        assert_eq!(to_agent_event(&none).approver_prn, "");
        assert_eq!(round_trip(&none).approver_prn, None);
    }

    #[test]
    fn an_unknown_basis_is_still_bad_enum() {
        let mut e = to_agent_event(&record());
        e.basis = 99;
        assert_eq!(from_agent_event(e), Err(AgentMapError::BadEnum("basis")));
    }

    #[test]
    fn the_errored_forbids_are_capped_like_the_determining_ids() {
        // More than 16 ids: cut to 16, flag set.
        let mut r = record();
        r.invoke = Some(AgentActionRecord {
            errored_forbids: (0..17).map(|n| format!("f{n}")).collect(),
            ..AgentActionRecord::new(false, vec![])
        });
        let r = r.capped();
        let a = r.invoke.unwrap();
        assert_eq!(a.errored_forbids.len(), AGENT_MAX_POLICY_IDS);
        assert!(a.truncated);
        // A long id: cut to 126 bytes on a char boundary, flag set, the other action untouched.
        let long = format!("{}\u{20ac}ab", "a".repeat(126));
        let mut r = record();
        r.invoke = Some(AgentActionRecord {
            errored_forbids: vec![long, "ok".into()],
            ..AgentActionRecord::new(false, vec![])
        });
        let r = r.capped();
        let a = r.invoke.unwrap();
        assert_eq!(a.errored_forbids[0].len(), 126);
        assert_eq!(a.errored_forbids[1], "ok");
        assert!(a.truncated);
        assert!(!r.unattended.unwrap().truncated);
    }

    #[test]
    fn a_bad_event_is_rejected_with_the_field_name() {
        let good = to_agent_event(&record());
        let mut e = good.clone();
        e.org_id = "nope".into();
        assert_eq!(from_agent_event(e), Err(AgentMapError::BadUuid("org_id")));
        let mut e = good.clone();
        e.screen = None;
        assert_eq!(from_agent_event(e), Err(AgentMapError::MissingField("screen")));
        let mut e = good;
        e.decision = 0;
        assert_eq!(from_agent_event(e), Err(AgentMapError::BadEnum("decision")));
    }

    #[test]
    fn a_long_tool_name_is_cut_on_a_char_boundary() {
        // 126 bytes of ASCII, then a 3-byte char across byte 128, then 2 bytes of ASCII.
        let mut r = record();
        r.tool = format!("{}\u{20ac}ab", "a".repeat(126));
        assert_eq!(r.tool.len(), 131);
        let r = r.capped();
        assert_eq!(r.tool.len(), 126);
        assert!(r.tool_truncated);
        let short = record().capped();
        assert!(!short.tool_truncated);
    }

    #[test]
    fn seventeen_policy_ids_are_cut_to_sixteen() {
        let mut r = record();
        r.invoke = Some(AgentActionRecord::new(true, (0..17).map(|n| format!("p{n}")).collect()));
        let r = r.capped();
        let a = r.invoke.unwrap();
        assert_eq!(a.determining.len(), AGENT_MAX_POLICY_IDS);
        assert!(a.truncated);
        assert!(!r.unattended.unwrap().truncated);
    }

    #[test]
    fn a_long_policy_id_is_cut_on_a_char_boundary() {
        let long = format!("{}\u{20ac}ab", "a".repeat(126));
        let mut r = record();
        r.invoke = Some(AgentActionRecord::new(true, vec![long.clone(), "ok".into()]));
        r.unattended = Some(AgentActionRecord::new(true, vec!["ok".into()]));
        let r = r.capped();
        let a = r.invoke.unwrap();
        assert_eq!(a.determining[0].len(), 126);
        assert_eq!(a.determining[1], "ok");
        assert!(a.truncated);
        assert!(!r.unattended.unwrap().truncated);
    }

    #[test]
    fn a_long_finding_string_is_cut_on_a_char_boundary() {
        let long = format!("{}\u{20ac}ab", "a".repeat(126));
        for field in 0..3 {
            let mut r = record();
            let f = &mut r.findings[0];
            match field {
                0 => f.kind = long.clone(),
                1 => f.detector = long.clone(),
                _ => f.version = long.clone(),
            }
            let r = r.capped();
            let f = &r.findings[0];
            assert_eq!([&f.kind, &f.detector, &f.version].iter().filter(|s| s.len() == 126).count(), 1);
            assert!(r.findings_truncated, "field {field}");
        }
        assert!(!record().capped().findings_truncated);
    }

    #[test]
    fn thirty_three_findings_are_cut_to_thirty_two() {
        let mut r = record();
        r.findings = (0..33).map(|n| FindingRecord::new(format!("k{n}"), Some(Severity::Low), "d", "")).collect();
        let r = r.capped();
        assert_eq!(r.findings.len(), AGENT_MAX_FINDINGS);
        assert!(r.findings_truncated);
    }

    #[test]
    fn the_agent_subject_has_the_agent_suffix() {
        let org = Uuid::try_parse(ORG).unwrap();
        assert_eq!(agent_subject(org), format!("gateway.decision.{ORG}.agent"));
        assert_eq!(AGENT_SUBJECT_SUFFIX, "agent");
        assert!(AGENT_PROBE_SUBJECT.ends_with(".agent"));
    }

    #[test]
    fn the_largest_agent_record_fits_the_message_size() {
        let s = "x".repeat(128);
        let ids = || (0..AGENT_MAX_POLICY_IDS).map(|_| s.clone()).collect::<Vec<_>>();
        let mut r = record();
        r.principal_prn = s.clone();
        r.agent_prn = s.clone();
        r.run_id = s.clone();
        r.thread_id = s.clone();
        r.tool = s.clone();
        r.tool_truncated = true;
        r.tool_risk = Some("internal_write".into());
        r.invoke = Some(AgentActionRecord {
            errored_forbids: ids(),
            ..AgentActionRecord::new(true, ids())
        });
        r.unattended = Some(AgentActionRecord {
            errored_forbids: ids(),
            ..AgentActionRecord::new(true, ids())
        });
        r.findings = (0..AGENT_MAX_FINDINGS).map(|_| FindingRecord::new(s.clone(), Some(Severity::High), s.clone(), s.clone())).collect();
        r.findings_truncated = true;
        r.reason_code = s.clone();
        r.arguments = Some(ArgumentDigest::new([255; 32], s.clone()));
        r.sequence = u64::MAX;
        r.turn = i64::MIN;
        r.call_index = u64::MAX;
        let capped = r.clone().capped();
        assert_eq!(capped, r, "the largest record is inside every limit");
        // A tenant writes the policy ids and the detector names: 300-byte strings are cut first.
        let big = "y".repeat(300);
        let mut hostile = r.clone();
        hostile.invoke = Some(AgentActionRecord {
            errored_forbids: vec![big.clone(); 20],
            ..AgentActionRecord::new(true, vec![big.clone(); 20])
        });
        hostile.unattended = Some(AgentActionRecord {
            errored_forbids: vec![big.clone(); 20],
            ..AgentActionRecord::new(true, vec![big.clone(); 20])
        });
        hostile.findings = (0..40).map(|_| FindingRecord::new(big.clone(), Some(Severity::High), big.clone(), big.clone())).collect();
        let hostile = hostile.capped();
        let max: usize = include_str!("../../../../../../ops/nats/subjects.env")
            .lines()
            .find_map(|l| l.strip_prefix("DECISIONS_MAX_MSG_SIZE="))
            .expect("subjects.env sets DECISIONS_MAX_MSG_SIZE")
            .trim()
            .parse()
            .expect("a number");
        for (name, rec) in [("full", &r), ("hostile", &hostile)] {
            let size = to_agent_event(rec).encode_to_vec().len();
            eprintln!("agent record size ({name}): {size} bytes");
            assert!(size < 32 * 1024, "the {name} agent record is {size} bytes");
            assert!(size <= max, "{size} bytes exceed DECISIONS_MAX_MSG_SIZE {max}");
        }
    }
}
