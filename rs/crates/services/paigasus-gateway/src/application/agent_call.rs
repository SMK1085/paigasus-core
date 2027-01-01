// SPDX-License-Identifier: Apache-2.0

//! The recorder and the draft of the call record (SMA-1044). The handler makes a draft first, each
//! later step adds what it knows, and the drop of the draft gives exactly one record.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use paigasus_gateway_core::agui::DroppedFields;
use paigasus_kernel::mint_uuid7;
use paigasus_observability::RequestIds;
use tokio::time::Instant;
use uuid::Uuid;

use crate::application::decision_log::unix_ms;
use crate::domain::agent_call::{AgentCallLog, AgentCallRecord, CallProtocol, CallReason, CredentialType, StreamEnd, caller_label, without_control};
use crate::domain::agent_routes::{AgentRoute, EntryPath};
use crate::domain::decision_log::Entropy;
use crate::domain::limits::Clock;

/// The limits of the values that IAM gives. With them, the size of a record has a bound for each answer
/// of IAM.
pub(crate) const MAX_KEY_ID_BYTES: usize = 128;
pub(crate) const MAX_PRN_BYTES: usize = 512;
pub(crate) const MAX_DROPPED_NAMES: usize = 16;
pub(crate) const MAX_DROPPED_NAME_BYTES: usize = 64;

/// Gives each record its sequence number and hands it to the log.
pub struct AgentCallRecorder {
    log: Arc<dyn AgentCallLog>,
    clock: Arc<dyn Clock>,
    entropy: Arc<dyn Entropy>,
    instance_id: Uuid,
    /// One counter for each confirmed org, and one for each record with no confirmed org. So a
    /// caller that selects org ids cannot grow the map.
    sequences: Mutex<HashMap<Option<Uuid>, u64>>,
}

impl AgentCallRecorder {
    #[must_use]
    pub fn new(log: Arc<dyn AgentCallLog>, clock: Arc<dyn Clock>, entropy: Arc<dyn Entropy>) -> Self {
        let instance_id = mint_uuid7(unix_ms(clock.now()), entropy.bytes10());
        Self {
            log,
            clock,
            entropy,
            instance_id,
            sequences: Mutex::new(HashMap::new()),
        }
    }

    #[must_use]
    pub fn instance_id(&self) -> Uuid {
        self.instance_id
    }

    fn emit(&self, mut record: AgentCallRecord) {
        // The clock is read inside the sequence lock, so `ended_at` order equals `sequence` order per org.
        {
            let mut map = self.sequences.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            record.ended_at = self.clock.now();
            let next = map.entry(record.org_id).or_insert(0);
            *next += 1;
            record.sequence = *next;
        }
        self.log.record(record);
    }
}

/// What the handler knows of a call when it starts. It never holds the credential.
pub struct CallFacts {
    pub org: Option<Uuid>,
    /// False when `org` is only the claim of the caller.
    pub org_confirmed: bool,
    pub principal_prn: String,
    pub scope_prn: String,
    pub credential: CredentialType,
    pub api_key_id: Option<String>,
}

/// The record of one call while the call runs.
pub struct AgentCallDraft {
    recorder: Arc<AgentCallRecorder>,
    record: AgentCallRecord,
    started: Instant,
    /// The handler gave an answer.
    returned: bool,
}

/// `text`, cut to at most `max` bytes at a character boundary.
fn cut(mut text: String, max: usize) -> String {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl AgentCallDraft {
    /// Start the draft in the request task: the request ids exist only there.
    #[must_use]
    pub fn start(recorder: &Arc<AgentCallRecorder>, facts: CallFacts) -> Self {
        let now: SystemTime = recorder.clock.now();
        let ids = paigasus_observability::current_ids();
        let (org_id, claimed_org_id) = if facts.org_confirmed { (facts.org, None) } else { (None, facts.org) };
        let record = AgentCallRecord {
            call_id: mint_uuid7(unix_ms(now), recorder.entropy.bytes10()),
            ended_at: now,
            started_at: now,
            org_id,
            claimed_org_id,
            principal_prn: cut(facts.principal_prn, MAX_PRN_BYTES),
            credential_type: facts.credential,
            api_key_id: facts.api_key_id.map(|id| cut(id, MAX_KEY_ID_BYTES)),
            scope_prn: cut(facts.scope_prn, MAX_PRN_BYTES),
            agent_id: None,
            label: String::new(),
            protocol: CallProtocol::AgUi,
            route_generation: None,
            entry_path: EntryPath::Interactive,
            agent_run_id: None,
            operation: "run",
            resume: false,
            approval_id: None,
            dropped_fields: Vec::new(),
            dropped_fields_omitted: 0,
            status: 0,
            reason: None,
            stream: false,
            stream_end: None,
            first_byte_ms: None,
            duration_ms: 0,
            request_bytes: None,
            response_bytes: 0,
            events: 0,
            dropped_events: 0,
            client_run_id: String::new(),
            bound_thread_id: String::new(),
            request_id: ids.map(|ids| ids.request_id),
            correlation_id: ids.map(|ids| ids.correlation_id),
            instance_id: recorder.instance_id,
            sequence: 0,
        };
        Self {
            recorder: Arc::clone(recorder),
            record,
            started: Instant::now(),
            returned: false,
        }
    }

    #[must_use]
    pub fn call_id(&self) -> Uuid {
        self.record.call_id
    }

    #[must_use]
    pub fn request_ids(&self) -> Option<RequestIds> {
        Some(RequestIds {
            request_id: self.record.request_id?,
            correlation_id: self.record.correlation_id?,
        })
    }

    /// The label of the request path. The label of a route replaces it.
    pub fn caller_label(&mut self, text: &str) {
        if self.record.agent_id.is_none() {
            caller_label(text).unwrap_or_default().clone_into(&mut self.record.label);
        }
    }

    pub fn confirm_org(&mut self) {
        self.record.org_id = self.record.claimed_org_id.take().or(self.record.org_id);
    }

    pub fn route(&mut self, route: &AgentRoute) {
        self.record.agent_id = Some(route.agent_id);
        self.record.label.clone_from(&route.label);
        self.record.route_generation = Some(route.generation);
    }

    /// The first reason stays.
    pub fn refuse(&mut self, reason: CallReason) {
        self.record.reason.get_or_insert(reason);
    }

    pub fn body_read(&mut self, bytes: u64) {
        self.record.request_bytes = Some(bytes);
    }

    pub fn input(&mut self, client_run_id: &str, dropped: &DroppedFields) {
        self.record.client_run_id = without_control(client_run_id);
        let names = dropped.names();
        self.record.dropped_fields = names.iter().take(MAX_DROPPED_NAMES).map(|name| cut(name.clone(), MAX_DROPPED_NAME_BYTES)).collect();
        let omitted = dropped.omitted() + names.len().saturating_sub(MAX_DROPPED_NAMES);
        self.record.dropped_fields_omitted = u32::try_from(omitted).unwrap_or(u32::MAX);
    }

    /// The body has a `resume` key. The reason of the refusal is a separate call.
    pub fn resume_refused(&mut self) {
        self.record.resume = true;
    }

    pub fn bound(&mut self, agent_run_id: Uuid, thread: &str) {
        self.record.agent_run_id = Some(agent_run_id);
        thread.clone_into(&mut self.record.bound_thread_id);
    }

    pub fn status(&mut self, status: u16) {
        self.record.status = status;
    }

    pub fn stream_started(&mut self) {
        self.record.status = 200;
        self.record.stream = true;
        let started = self.started;
        self.record.first_byte_ms.get_or_insert_with(|| millis(started.elapsed()));
    }

    pub fn stream_ended(&mut self, end: StreamEnd) {
        self.record.stream_end.get_or_insert(end);
    }

    pub fn sent(&mut self, bytes: u64) {
        self.record.response_bytes = self.record.response_bytes.saturating_add(bytes);
    }

    /// The event counts of the whole call so far.
    pub fn counted(&mut self, events: u64, dropped: u64) {
        self.record.events = events;
        self.record.dropped_events = dropped;
    }

    /// The handler gave an answer.
    pub fn returned(&mut self, status: u16) {
        self.record.status = status;
        self.returned = true;
    }
}

/// Set the reason of a refusal, on a route that keeps a record.
pub(crate) fn refuse(draft: &mut Option<&mut AgentCallDraft>, reason: CallReason) {
    if let Some(draft) = draft {
        draft.refuse(reason);
    }
}

impl Drop for AgentCallDraft {
    fn drop(&mut self) {
        let mut record = self.record.clone();
        record.duration_ms = millis(self.started.elapsed());
        if record.stream {
            record.reason = None;
            record.stream_end.get_or_insert(StreamEnd::Broken);
        } else {
            record.stream_end = None;
            if record.reason.is_none() {
                record.reason = Some(if std::thread::panicking() {
                    record.status = 0;
                    CallReason::Internal
                } else if self.returned && record.status >= 400 {
                    tracing::error!(call_id = %record.call_id, status = record.status, "an agent call gave an error answer with no reason");
                    CallReason::Unclassified
                } else {
                    record.status = 0;
                    CallReason::ClientClosed
                });
            }
        }
        let recorder = &self.recorder;
        let call_id = record.call_id;
        // A log must not panic. A panic here would abort the process during an unwind.
        if catch_unwind(AssertUnwindSafe(|| recorder.emit(record))).is_err() {
            tracing::error!(%call_id, "the agent call log panicked; one record is lost");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use paigasus_gateway_core::agui::{InputRules, parse_run_input};
    use paigasus_logging::test_support::capture_logs_at;

    use super::*;
    use crate::domain::agent_routes::AgentProtocol;
    use crate::domain::decision_log::OsEntropy;
    use crate::test_support::{FixedClock, MemoryAgentCallLog, ORG_A, at};

    const ORG_B: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000b2);
    const NOW: &str = "2027-01-01T10:00:00Z";

    fn recorder_of(log: Arc<dyn AgentCallLog>) -> Arc<AgentCallRecorder> {
        Arc::new(AgentCallRecorder::new(log, Arc::new(FixedClock(at(NOW))), Arc::new(OsEntropy)))
    }

    fn setup() -> (Arc<MemoryAgentCallLog>, Arc<AgentCallRecorder>) {
        let log = Arc::new(MemoryAgentCallLog::default());
        let recorder = recorder_of(log.clone());
        (log, recorder)
    }

    fn facts(org: Option<Uuid>, org_confirmed: bool) -> CallFacts {
        CallFacts {
            org,
            org_confirmed,
            principal_prn: "prn:pgs:iam:::principal/p".to_owned(),
            scope_prn: "prn:pgs:iam:::organization/o".to_owned(),
            credential: CredentialType::ApiKey,
            api_key_id: Some("key-1".to_owned()),
        }
    }

    fn draft(recorder: &Arc<AgentCallRecorder>) -> AgentCallDraft {
        AgentCallDraft::start(recorder, facts(Some(ORG_A), true))
    }

    fn one(log: &MemoryAgentCallLog) -> AgentCallRecord {
        let mut records = log.records();
        assert_eq!(records.len(), 1, "exactly one record");
        records.remove(0)
    }

    /// Drops the draft that `prepare` made while a panic unwinds.
    fn drop_in_panic(recorder: &Arc<AgentCallRecorder>, prepare: impl FnOnce(&mut AgentCallDraft)) {
        let result = catch_unwind(AssertUnwindSafe(|| {
            let mut d = draft(recorder);
            prepare(&mut d);
            panic!("a handler that breaks");
        }));
        assert!(result.is_err());
    }

    #[test]
    fn a_dropped_draft_says_that_the_client_closed() {
        let (log, recorder) = setup();
        drop(draft(&recorder));
        let r = one(&log);
        assert_eq!((r.reason, r.status, r.stream, r.stream_end), (Some(CallReason::ClientClosed), 0, false, None));
        assert_eq!((r.started_at, r.ended_at, r.instance_id), (at(NOW), at(NOW), recorder.instance_id()));
        assert_eq!((r.operation, r.entry_path, r.protocol), ("run", EntryPath::Interactive, CallProtocol::AgUi));
        assert_eq!(r.call_id.get_version_num(), 7);
    }

    #[test]
    fn a_draft_that_drops_in_a_panic_says_internal() {
        let (log, recorder) = setup();
        drop_in_panic(&recorder, |_| {});
        let r = one(&log);
        assert_eq!((r.reason, r.status), (Some(CallReason::Internal), 0));
    }

    #[test]
    fn an_error_answer_with_no_reason_is_unclassified() {
        let (log, recorder) = setup();
        let (logs, _guard) = capture_logs_at(tracing::Level::ERROR);
        let mut d = draft(&recorder);
        d.returned(404);
        drop(d);
        let r = one(&log);
        assert_eq!((r.reason, r.status), (Some(CallReason::Unclassified), 404));
        let text = logs.text();
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.contains("ERROR") && text.contains(&r.call_id.to_string()), "{text}");
    }

    #[test]
    fn a_reason_wins_over_each_default() {
        let (log, recorder) = setup();
        let (logs, _guard) = capture_logs_at(tracing::Level::ERROR);
        let mut closed = draft(&recorder);
        closed.refuse(CallReason::NoRight);
        drop(closed);
        drop_in_panic(&recorder, |d| d.refuse(CallReason::NoRight));
        let mut answered = draft(&recorder);
        answered.refuse(CallReason::NoRight);
        answered.returned(404);
        drop(answered);
        let got: Vec<(Option<CallReason>, u16)> = log.records().iter().map(|r| (r.reason, r.status)).collect();
        let no_right = Some(CallReason::NoRight);
        assert_eq!(got, vec![(no_right, 0), (no_right, 0), (no_right, 404)]);
        assert_eq!(logs.text(), "");
    }

    #[test]
    fn the_first_reason_stays() {
        let (log, recorder) = setup();
        let mut d = draft(&recorder);
        d.refuse(CallReason::RateLimit);
        d.refuse(CallReason::Internal);
        drop(d);
        assert_eq!(one(&log).reason, Some(CallReason::RateLimit));
    }

    #[test]
    fn a_started_stream_has_an_end_and_no_reason() {
        for end in StreamEnd::ALL {
            // A reason that a step set before or after the start does not stay.
            for reason_first in [true, false] {
                let (log, recorder) = setup();
                let mut d = draft(&recorder);
                if reason_first {
                    d.refuse(CallReason::Internal);
                }
                d.stream_started();
                if !reason_first {
                    d.refuse(CallReason::Internal);
                }
                d.stream_ended(end);
                drop(d);
                let r = one(&log);
                assert_eq!((r.reason, r.stream, r.stream_end, r.status), (None, true, Some(end), 200));
            }
        }
    }

    #[test]
    fn an_answer_with_no_error_and_no_stream_is_client_closed() {
        let (log, recorder) = setup();
        let mut d = draft(&recorder);
        d.returned(200);
        drop(d);
        let r = one(&log);
        assert_eq!((r.reason, r.status), (Some(CallReason::ClientClosed), 0));
    }

    #[test]
    fn client_closed_replaces_an_earlier_status() {
        let (log, recorder) = setup();
        let mut d = draft(&recorder);
        d.status(502);
        drop(d);
        let r = one(&log);
        assert_eq!((r.reason, r.status), (Some(CallReason::ClientClosed), 0));
    }

    #[test]
    fn a_panic_replaces_an_earlier_status() {
        let (log, recorder) = setup();
        drop_in_panic(&recorder, |d| d.status(502));
        let r = one(&log);
        assert_eq!((r.reason, r.status), (Some(CallReason::Internal), 0));
    }

    #[test]
    fn a_stream_end_with_no_stream_is_not_in_the_record() {
        let (log, recorder) = setup();
        let mut d = draft(&recorder);
        d.stream_ended(StreamEnd::Completed);
        drop(d);
        let r = one(&log);
        assert_eq!((r.stream, r.stream_end), (false, None));
    }

    #[test]
    fn the_first_stream_end_stays() {
        let (log, recorder) = setup();
        let mut d = draft(&recorder);
        d.stream_started();
        d.stream_ended(StreamEnd::AgentError);
        d.stream_ended(StreamEnd::Completed);
        drop(d);
        assert_eq!(one(&log).stream_end, Some(StreamEnd::AgentError));
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_byte_time_is_the_time_of_the_first_stream_start() {
        let (log, recorder) = setup();
        let mut d = draft(&recorder);
        tokio::time::advance(Duration::from_millis(250)).await;
        d.stream_started();
        tokio::time::advance(Duration::from_millis(100)).await;
        d.stream_started();
        drop(d);
        let r = one(&log);
        assert_eq!((r.first_byte_ms, r.duration_ms), (Some(250), 350));
    }

    #[test]
    fn a_started_stream_with_no_end_is_broken() {
        let (log, recorder) = setup();
        let mut d = draft(&recorder);
        d.stream_started();
        drop(d);
        drop_in_panic(&recorder, AgentCallDraft::stream_started);
        let got: Vec<(Option<CallReason>, Option<StreamEnd>)> = log.records().iter().map(|r| (r.reason, r.stream_end)).collect();
        assert_eq!(got, vec![(None, Some(StreamEnd::Broken)); 2]);
    }

    #[test]
    fn a_panic_of_the_port_does_not_leave_the_drop() {
        struct Panics;
        impl AgentCallLog for Panics {
            fn record(&self, _record: AgentCallRecord) {
                panic!("a log that breaks its rule");
            }
        }
        let (logs, _guard) = capture_logs_at(tracing::Level::ERROR);
        let d = draft(&recorder_of(Arc::new(Panics)));
        let call_id = d.call_id();
        drop(d);
        let text = logs.text();
        assert!(text.contains("one record is lost") && text.contains(&call_id.to_string()), "{text}");
    }

    #[test]
    fn the_steps_of_a_call_are_in_the_record() {
        let (log, recorder) = setup();
        let mut d = draft(&recorder);
        let call_id = d.call_id();
        d.caller_label("Support-Bot");
        d.route(&AgentRoute {
            agent_id: Uuid::from_u128(5),
            label: "support-bot".to_owned(),
            description: String::new(),
            url: "https://agent.example.test/".to_owned(),
            protocol: AgentProtocol::AgUi,
            protocol_version: String::new(),
            generation: 4,
            entry_paths: Default::default(),
            allow_system_messages: false,
            sealed_credential: None,
        });
        // The label of the registry stays.
        d.caller_label("SUPPORT-BOT");
        d.body_read(321);
        d.resume_refused();
        d.bound(Uuid::from_u128(6), "thread-1");
        d.status(200);
        d.stream_started();
        d.sent(10);
        d.sent(5);
        d.counted(3, 1);
        d.stream_ended(StreamEnd::Completed);
        drop(d);
        let r = one(&log);
        assert_eq!(
            (r.call_id, r.label.as_str(), r.agent_id, r.route_generation),
            (call_id, "support-bot", Some(Uuid::from_u128(5)), Some(4))
        );
        assert_eq!(
            (r.request_bytes, r.resume, r.agent_run_id, r.bound_thread_id.as_str()),
            (Some(321), true, Some(Uuid::from_u128(6)), "thread-1")
        );
        assert_eq!((r.response_bytes, r.events, r.dropped_events, r.approval_id), (15, 3, 1, None));
        assert_eq!((r.api_key_id.as_deref(), r.credential_type), (Some("key-1"), CredentialType::ApiKey));
    }

    #[test]
    fn a_label_of_the_caller_with_no_route_stays_only_with_the_pattern() {
        for (text, want) in [("no-such-agent", "no-such-agent"), ("a b", "")] {
            let (log, recorder) = setup();
            let mut d = draft(&recorder);
            d.caller_label(text);
            drop(d);
            assert_eq!(one(&log).label, want);
        }
    }

    #[tokio::test]
    async fn the_draft_copies_the_request_ids() {
        let (log, recorder) = setup();
        let ids = RequestIds {
            request_id: Uuid::from_u128(1),
            correlation_id: Uuid::from_u128(2),
        };
        let d = paigasus_observability::correlation::scope_for_test(ids, async { draft(&recorder) }).await;
        assert_eq!(d.request_ids().map(|i| (i.request_id, i.correlation_id)), Some((ids.request_id, ids.correlation_id)));
        drop(d);
        let r = one(&log);
        assert_eq!((r.request_id, r.correlation_id), (Some(ids.request_id), Some(ids.correlation_id)));
    }

    #[test]
    fn the_sequence_counts_for_each_confirmed_org_and_one_time_for_no_org() {
        let (log, recorder) = setup();
        let (c, e) = (Uuid::from_u128(0xC), Uuid::from_u128(0xE));
        for (org, confirmed) in [(ORG_A, true), (ORG_B, true), (ORG_A, true), (c, false), (e, false)] {
            drop(AgentCallDraft::start(&recorder, facts(Some(org), confirmed)));
        }
        let got: Vec<u64> = log.records().iter().map(|r| r.sequence).collect();
        assert_eq!(got, vec![1, 1, 2, 1, 2]);
        assert_eq!(recorder.sequences.lock().unwrap().len(), 3);
    }

    #[test]
    fn two_recorders_have_two_instance_ids() {
        assert_ne!(setup().1.instance_id(), setup().1.instance_id());
    }

    #[test]
    fn an_unconfirmed_org_is_a_claim() {
        let (log, recorder) = setup();
        drop(AgentCallDraft::start(&recorder, facts(Some(ORG_A), false)));
        let r = one(&log);
        assert_eq!((r.org_id, r.claimed_org_id), (None, Some(ORG_A)));
    }

    #[test]
    fn confirm_org_moves_the_claim() {
        let (log, recorder) = setup();
        let mut d = AgentCallDraft::start(&recorder, facts(Some(ORG_A), false));
        d.confirm_org();
        d.confirm_org();
        drop(d);
        let r = one(&log);
        assert_eq!((r.org_id, r.claimed_org_id), (Some(ORG_A), None));
    }

    #[test]
    fn the_dropped_names_are_cut() {
        // 20 names that stay, two of them longer than 64 bytes. The 3 keys after them do not fit the
        // limit of the parser.
        let long = |c: char| c.to_string().repeat(100);
        let mut keys = vec![long('a'), long('b')];
        keys.extend((0..18).map(|i| format!("k{i:039}")));
        keys.extend(['c', 'd', 'e'].map(long));
        let extra: String = keys.iter().map(|k| format!(r#","{k}":1"#)).collect();
        let body = format!(r#"{{"threadId":"t","runId":"r\u0085\n1","messages":[]{extra}}}"#);
        let input = parse_run_input(body.as_bytes(), &InputRules::default()).expect("a valid input");
        assert_eq!((input.dropped().names().len(), input.dropped().omitted()), (20, 3));

        let (log, recorder) = setup();
        let mut d = draft(&recorder);
        d.input(input.run_id(), input.dropped());
        drop(d);
        let r = one(&log);
        assert_eq!((r.dropped_fields.len(), r.dropped_fields_omitted), (16, 7));
        assert_eq!(r.dropped_fields[0], "a".repeat(64));
        assert_eq!(r.dropped_fields[1], "b".repeat(64));
        assert!(r.dropped_fields.iter().all(|n| n.len() <= 64));
        assert_eq!(r.client_run_id, "r1");
    }

    #[test]
    fn the_values_of_iam_have_a_limit() {
        let (log, recorder) = setup();
        let mut f = facts(Some(ORG_A), true);
        // `é` has 2 bytes, so each limit is in the middle of a character.
        f.api_key_id = Some(format!("{}é", "k".repeat(127)));
        f.principal_prn = format!("p{}", "é".repeat(600));
        f.scope_prn = format!("s{}", "é".repeat(600));
        drop(AgentCallDraft::start(&recorder, f));
        let r = one(&log);
        assert_eq!(r.api_key_id, Some("k".repeat(127)));
        assert_eq!(r.principal_prn, format!("p{}", "é".repeat(255)));
        assert_eq!(r.scope_prn, format!("s{}", "é".repeat(255)));
    }

    struct MovingClock(Mutex<SystemTime>);

    impl Clock for MovingClock {
        fn now(&self) -> SystemTime {
            *self.0.lock().unwrap()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_duration_does_not_follow_the_wall_clock() {
        let log = Arc::new(MemoryAgentCallLog::default());
        let clock = Arc::new(MovingClock(Mutex::new(at(NOW))));
        let recorder = Arc::new(AgentCallRecorder::new(log.clone(), clock.clone(), Arc::new(OsEntropy)));
        let d = draft(&recorder);
        tokio::time::advance(Duration::from_millis(1500)).await;
        *clock.0.lock().unwrap() = at(NOW) - Duration::from_secs(3600);
        drop(d);
        let r = one(&log);
        assert_eq!((r.duration_ms, r.started_at, r.ended_at), (1500, at(NOW), at(NOW) - Duration::from_secs(3600)));
    }
}
