// SPDX-License-Identifier: Apache-2.0

//! The tenant export of the agent decision records (SMA-793 5.9). It reads `gateway.decision.<org>.agent`
//! and returns JSON lines: one line for each record, then one summary line. The steps of the trace export
//! (input, limits, audited authorization, read, CPU stage) are shared: this module only supplies the CPU stage.
//!
//! The names of the JSON keys are the names of spec 5.8 (`org`, `principal_prn`, `agent_prn`, `detector_version`).
//!
//! A message that cannot be decoded or mapped is skipped and counted in `skipped` of the summary, as the trace
//! export does with its `unmapped` count. A message of another org is also skipped and counted, and it is logged
//! with `error!` (ruling R10c). The trace export keeps its own rule: there such a message is an error.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use paigasus_gateway_core::decision_log::{AgentActionRecord, AgentDecisionRecord, AgentRecordBasis, AgentRecordDecision, AgentScreenState, from_agent_event};
use paigasus_proto::paigasus::gateway::v1 as pb;
use prost::Message;
use serde::Serialize;
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::adapters::http::error::GatewayError;
use crate::application::decision_export::{ExportError, Exported, Filters, InstanceGaps, RecordStream, TraceQuery, instance_gaps};
use crate::application::decision_trace::{Blocking, DecisionTraceExport, ExportBody, ExportCaller, Plan, rfc3339};

/// The checked query of the route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentExportRequest {
    pub since: SystemTime,
    pub until: SystemTime,
    /// The canonical PRN of the principal, when the export is filtered.
    pub principal: Option<String>,
    /// The canonical PRN of the agent, when the export is filtered.
    pub agent: Option<String>,
}

/// The export use case of the agent records.
pub struct AgentDecisionExport {
    inner: Arc<DecisionTraceExport>,
}

impl AgentDecisionExport {
    /// Make the use case over the trace export. The two exports share its slots and its semaphore, so one
    /// replica holds at most `max_concurrent` reads of both kinds (the consumer budget of SMA-802).
    #[must_use]
    pub fn new(inner: Arc<DecisionTraceExport>) -> Self {
        Self { inner }
    }

    /// The number of orgs with an export in flight (the slot is held).
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.inner.in_flight()
    }

    /// Run one export and return the JSON-lines body.
    ///
    /// # Errors
    ///
    /// The [`GatewayError`] that the route answers with.
    pub async fn run(&self, caller: &ExportCaller, req: AgentExportRequest) -> Result<ExportBody, GatewayError> {
        let started = Instant::now();
        let (since_in, until_in) = (rfc3339(req.since), rfc3339(req.until));
        let mut extra_detail = BTreeMap::new();
        // The audit row tells which stream the caller read.
        extra_detail.insert("records".to_owned(), "agent".to_owned());
        if let Some(agent) = &req.agent {
            extra_detail.insert("agent".to_owned(), agent.clone());
        }
        let agent = req.agent;
        let plan = Plan {
            records: RecordStream::Agent,
            since: req.since,
            until: req.until,
            filters: Filters {
                principal: req.principal,
                api_key: None,
            },
            extra_detail,
            build: Box::new(move |query, events, stopped_at, _recent| build_lines(query, events, stopped_at, agent.as_deref())),
        };
        let result = self.inner.run_plan(caller, plan).await;
        let (outcome, lines) = match &result {
            Ok((_, lines)) => ("ok", *lines),
            Err(f) => (f.outcome, 0),
        };
        info!(
            org = %caller.org,
            since = %since_in,
            until = %until_in,
            lines,
            outcome,
            duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "agent decision export finished"
        );
        result.map(|(body, _)| body).map_err(|f| f.err)
    }
}

/// The JSON line of one record. The record has no serde impl (ruling P1): this view lists each field, in a fixed
/// order. It holds the digest of the arguments and the key id, never the arguments.
#[derive(Serialize)]
struct RecordLine<'a> {
    decision_id: String,
    decided_at: String,
    instance_id: String,
    sequence: u64,
    org: String,
    principal_prn: &'a str,
    agent_prn: &'a str,
    run_id: &'a str,
    thread_id: &'a str,
    turn: i64,
    call_index: u64,
    tool: &'a str,
    tool_truncated: bool,
    tool_risk: Option<&'a str>,
    decision: &'static str,
    basis: &'static str,
    invoke: Option<ActionLine<'a>>,
    unattended: Option<ActionLine<'a>>,
    screen: ScreenLine<'a>,
    arguments: Option<DigestLine<'a>>,
    reason_code: &'a str,
    /// The PRN of the person who approved the call. Only a record with the basis `approval` has
    /// it. The line has no `approver_prn` key when the record has no approver, so a line of every
    /// other basis is the same as before.
    #[serde(skip_serializing_if = "Option::is_none")]
    approver_prn: Option<&'a str>,
}

#[derive(Serialize)]
struct ActionLine<'a> {
    permitted: bool,
    determining: &'a [String],
    errored_forbids: &'a [String],
    truncated: bool,
}

#[derive(Serialize)]
struct ScreenLine<'a> {
    state: &'static str,
    findings: Vec<FindingLine<'a>>,
    truncated: bool,
}

#[derive(Serialize)]
struct FindingLine<'a> {
    kind: &'a str,
    severity: Option<&'static str>,
    detector: &'a str,
    detector_version: &'a str,
}

#[derive(Serialize)]
struct DigestLine<'a> {
    hmac_sha256: String,
    key_id: &'a str,
}

fn action_line(a: &Option<AgentActionRecord>) -> Option<ActionLine<'_>> {
    a.as_ref().map(|a| ActionLine {
        permitted: a.permitted,
        determining: &a.determining,
        errored_forbids: &a.errored_forbids,
        truncated: a.truncated,
    })
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn record_line(r: &AgentDecisionRecord) -> RecordLine<'_> {
    RecordLine {
        decision_id: r.decision_id.hyphenated().to_string(),
        decided_at: rfc3339(r.decided_at),
        instance_id: r.instance_id.hyphenated().to_string(),
        sequence: r.sequence,
        org: r.org.hyphenated().to_string(),
        principal_prn: &r.principal_prn,
        agent_prn: &r.agent_prn,
        run_id: &r.run_id,
        thread_id: &r.thread_id,
        turn: r.turn,
        call_index: r.call_index,
        tool: &r.tool,
        tool_truncated: r.tool_truncated,
        tool_risk: r.tool_risk.as_deref(),
        decision: match r.decision {
            AgentRecordDecision::Allow => "allow",
            AgentRecordDecision::Deny => "deny",
            AgentRecordDecision::Defer => "defer",
            _ => "unknown",
        },
        basis: match r.basis {
            AgentRecordBasis::Policy => "policy",
            AgentRecordBasis::ToolUnavailable => "tool_unavailable",
            AgentRecordBasis::Failure => "failure",
            AgentRecordBasis::Approval => "approval",
            _ => "unknown",
        },
        invoke: action_line(&r.invoke),
        unattended: action_line(&r.unattended),
        screen: ScreenLine {
            state: match r.screen {
                AgentScreenState::NotNeeded => "not_needed",
                AgentScreenState::On => "on",
                AgentScreenState::Disabled => "disabled",
                AgentScreenState::Failed => "failed",
                _ => "unknown",
            },
            findings: r
                .findings
                .iter()
                .map(|f| FindingLine {
                    kind: &f.kind,
                    severity: f.severity.map(|s| s.as_str()),
                    detector: &f.detector,
                    detector_version: &f.version,
                })
                .collect(),
            truncated: r.findings_truncated,
        },
        arguments: r.arguments.as_ref().map(|a| DigestLine {
            hmac_sha256: hex(&a.hmac_sha256),
            key_id: &a.key_id,
        }),
        reason_code: &r.reason_code,
        approver_prn: r.approver_prn.as_deref(),
    }
}

#[derive(Serialize)]
struct GapLine {
    instance_id: String,
    missing: u64,
    listed: Vec<u64>,
}

#[derive(Serialize)]
struct SummaryLine {
    count: usize,
    gaps: Vec<GapLine>,
    truncated: bool,
    /// Messages that could not be decoded or mapped. They are not in the lines.
    skipped: usize,
}

#[derive(Serialize)]
struct SummaryWrapper {
    summary: SummaryLine,
}

fn gap_lines(gaps: Vec<InstanceGaps>) -> Vec<GapLine> {
    gaps.into_iter()
        .map(|g| GapLine {
            instance_id: g.instance.hyphenated().to_string(),
            missing: g.missing,
            listed: g.listed,
        })
        .collect()
}

/// The CPU stage: decode, check the org, filter, remove duplicates, sort, and write the lines and the summary.
fn build_lines(query: &TraceQuery, events: Vec<Exported>, stopped_at: Option<SystemTime>, agent: Option<&str>) -> Result<(Vec<u8>, usize), Blocking> {
    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut sequences: BTreeMap<Uuid, BTreeSet<u64>> = BTreeMap::new();
    let mut kept: Vec<AgentDecisionRecord> = Vec::new();
    let mut skipped = 0usize;
    for ev in events {
        // A message that cannot be decoded or mapped is counted and skipped. The raw `org_id` check comes
        // first, so a message of another org is counted even when the rest of it cannot be mapped.
        let Ok(event) = pb::AgentToolDecisionEvent::decode(ev.bytes.as_ref()) else {
            skipped += 1;
            continue;
        };
        // R10c: a message of another org on this subject is forged or misrouted. It is counted, logged and not
        // exported, and it does not stop the export of the org of the caller.
        if let Ok(message_org) = Uuid::try_parse(&event.org_id)
            && message_org != query.org
        {
            // The message is not validated yet: log its decision id only as a parsed UUID, else a fixed marker.
            let decision_id = Uuid::try_parse(&event.decision_id).map_or_else(|_| "not_a_uuid".to_owned(), |id| id.hyphenated().to_string());
            error!(%decision_id, stream_org = %query.org, %message_org, "an agent decision of another org is in the stream of this org; skipped");
            skipped += 1;
            continue;
        }
        let Ok(record) = from_agent_event(event) else {
            skipped += 1;
            continue;
        };
        if record.org != query.org {
            error!(decision_id = %record.decision_id, stream_org = %query.org, message_org = %record.org, "an agent decision of another org is in the stream of this org; skipped");
            skipped += 1;
            continue;
        }
        if record.decided_at < query.since || record.decided_at >= query.until {
            continue;
        }
        if !seen.insert(record.decision_id) {
            continue;
        }
        if seen.len() > query.max_events {
            return Err(Blocking::Export(ExportError::TooMany));
        }
        sequences.entry(record.instance_id).or_default().insert(record.sequence);
        if query.principal.as_deref().is_some_and(|p| p != record.principal_prn) || agent.is_some_and(|a| a != record.agent_prn) {
            continue;
        }
        kept.push(record);
    }
    if skipped > 0 {
        warn!(org = %query.org, skipped, "the agent decision stream holds messages that could not be read");
    }
    kept.sort_by_key(|r| (r.decided_at, r.instance_id, r.sequence));
    let mut buf = Vec::new();
    for record in &kept {
        serde_json::to_writer(&mut buf, &record_line(record)).map_err(|_| Blocking::Json)?;
        buf.push(b'\n');
    }
    let summary = SummaryWrapper {
        summary: SummaryLine {
            count: kept.len(),
            gaps: gap_lines(instance_gaps(&sequences)),
            truncated: stopped_at.is_some(),
            skipped,
        },
    };
    serde_json::to_writer(&mut buf, &summary).map_err(|_| Blocking::Json)?;
    buf.push(b'\n');
    Ok((buf, kept.len()))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bytes::Bytes;

    use super::*;
    use crate::application::decision_export::RecordStream;

    const ORG: Uuid = Uuid::from_u128(0xa1);
    const OTHER: Uuid = Uuid::from_u128(0xb2);

    fn query() -> TraceQuery {
        TraceQuery {
            records: RecordStream::Agent,
            org: ORG,
            since: SystemTime::UNIX_EPOCH,
            until: SystemTime::UNIX_EPOCH + Duration::from_secs(4_000_000_000),
            principal: None,
            api_key: None,
            max_lag: Duration::from_secs(1),
            max_events: 10,
        }
    }

    fn event(decision_id: &str) -> Exported {
        let event = pb::AgentToolDecisionEvent {
            org_id: OTHER.to_string(),
            decision_id: decision_id.to_owned(),
            ..Default::default()
        };
        Exported {
            stored_at: SystemTime::UNIX_EPOCH,
            bytes: Bytes::from(event.encode_to_vec()),
        }
    }

    /// An approval record exports the basis `approval` and the PRN of the approver. A record of
    /// another basis has no `approver_prn` key.
    #[test]
    fn an_approval_record_exports_its_basis_and_its_approver() {
        const APPROVER: &str = "prn:pgs:iam:::principal/0190a100-0000-7000-8000-0000000000b1";
        let event = |basis: pb::AgentDecisionBasis, approver: &str| pb::AgentToolDecisionEvent {
            decision_id: Uuid::from_u128(0xd1).to_string(),
            instance_id: Uuid::from_u128(0xe1).to_string(),
            org_id: ORG.to_string(),
            decided_at: Some(prost_types::Timestamp { seconds: 1_700_000_000, nanos: 0 }),
            decision: pb::AgentDecision::Allow as i32,
            basis: basis as i32,
            screen: Some(pb::AgentScreen {
                state: pb::AgentScreenState::NotNeeded as i32,
                ..Default::default()
            }),
            approver_prn: approver.to_owned(),
            ..Default::default()
        };
        let line = |e: pb::AgentToolDecisionEvent| {
            let record = from_agent_event(e).expect("a valid record");
            serde_json::to_value(record_line(&record)).expect("the line")
        };

        let approved = line(event(pb::AgentDecisionBasis::Approval, APPROVER));
        assert_eq!(approved["basis"], "approval");
        assert_eq!(approved["approver_prn"], APPROVER);

        let policy = line(event(pb::AgentDecisionBasis::Policy, ""));
        assert_eq!(policy["basis"], "policy");
        assert!(policy.get("approver_prn").is_none(), "{policy}");
    }

    /// A message of another org is skipped and counted. The log names its decision id only when the id is a
    /// UUID; any other text of the message is never logged.
    #[test]
    fn a_message_of_another_org_logs_a_parsed_decision_id_or_a_fixed_marker() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let id = Uuid::from_u128(0xd1);
        let forged = "forged\nline-INJECTED-by-the-sender";
        let Ok((buf, count)) = build_lines(&query(), vec![event(&id.to_string()), event(forged)], None, None) else {
            panic!("the export goes on")
        };
        assert_eq!(count, 0);
        let summary = String::from_utf8(buf).unwrap();
        assert!(summary.contains("\"skipped\":2"), "{summary}");
        let text = logs.text();
        assert!(text.contains(&id.hyphenated().to_string()), "the parsed id is logged: {text}");
        assert!(!text.contains("INJECTED"), "the raw id of the message is never logged: {text}");
        assert!(text.contains("not_a_uuid"), "an id that is not a UUID gives the fixed marker: {text}");
    }
}
