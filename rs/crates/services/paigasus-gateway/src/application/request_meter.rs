// SPDX-License-Identifier: Apache-2.0

//! The meter of one model request (SMA-1122): the charge guard and the usage draft, carried
//! together through the pipeline and the relays.
//!
//! The guard exists only with `[limits]`, and the draft only with usage on. With both absent the
//! meter is inactive and no answer is parsed. The draft makes its record in its `Drop`, so one
//! request gives at most one record: on a clean end, on an error and on a client that disconnects.
//! `Drop` never panics.
//!
//! The two parts keep their own rules. A request can use no charge and still have a record.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use paigasus_gateway_core::CallAttribution;
use paigasus_iam_core::model_registry::{CallerScope, Prices};
use paigasus_kernel::mint_uuid7;
use paigasus_observability::RequestIds;
use tokio::time::Instant;
use uuid::Uuid;

use crate::adapters::http::usage::StreamUsage;
use crate::application::charge_guard::ChargeGuard;
use crate::application::model_routes::Selected;
use crate::domain::decision_log::Entropy;
use crate::domain::limits::Clock;
use crate::domain::model_routes::caller_scope_of;
use crate::domain::usage::{TokenCounts, UsageKind, UsageOutcome, UsageRecord, UsageSink, UsageSource, clean_model_name};
use crate::domain::usage_cost::{CostStatus, cost_of};
use crate::domain::{CallerContext, Credential};

/// What the pipeline needs to start a draft.
pub struct UsageCapture {
    pub sink: Arc<dyn UsageSink>,
    pub clock: Arc<dyn Clock>,
    pub entropy: Arc<dyn Entropy>,
}

impl UsageCapture {
    /// `None` for a caller scope that names no organization.
    pub fn draft(&self, caller: &CallerContext, endpoint: &'static str, model: &str, stream: bool, request_estimate: u64, ids: Option<RequestIds>) -> Option<UsageDraft> {
        let scope = caller_scope_of(&caller.scope_prn)?;
        let (team_id, project_id) = match scope.caller {
            CallerScope::Org => (None, None),
            CallerScope::Team(team) => (Some(team), None),
            CallerScope::Project(project) => (None, Some(project)),
        };
        let api_key_id = match &caller.credential {
            Credential::ApiKey { key_id } => Uuid::parse_str(key_id).ok(),
            Credential::Oidc => None,
        };
        let millis = self.clock.now().duration_since(UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let record = UsageRecord {
            id: mint_uuid7(millis, self.entropy.bytes10()),
            // The millisecond of the id, so that a read by id finds the partition.
            occurred_at: UNIX_EPOCH + Duration::from_millis(millis),
            kind: UsageKind::Model,
            parent_id: None,
            org_id: scope.org,
            team_id,
            project_id,
            principal_prn: Some(caller.principal_prn.clone()),
            api_key_id,
            endpoint,
            stream,
            model_name: clean_model_name(model),
            model_id: None,
            model_credential_id: None,
            credential_generation: None,
            provider: None,
            vendor_model: None,
            outcome: UsageOutcome::Cancelled,
            http_status: None,
            error_code: None,
            usage_source: UsageSource::None,
            usage_asked: false,
            tokens: TokenCounts::default(),
            prices: Prices::default(),
            cost_usd: None,
            cost_status: CostStatus::NoTokens,
            duration_ms: 0,
            first_byte_ms: None,
            request_id: ids.map(|ids| ids.request_id),
            correlation_id: ids.map(|ids| ids.correlation_id),
            team_name: None,
            project_name: None,
            principal_name: caller.labels.principal_name.clone(),
            key_prefix: caller.labels.key_prefix.clone(),
        };
        Some(UsageDraft {
            sink: Arc::clone(&self.sink),
            record: Some(record),
            started: Instant::now(),
            sent: false,
            no_tokens: false,
            tokens: None,
            request_estimate,
            completion_estimate: 0,
            outcome: None,
            withheld: false,
            ended: false,
        })
    }
}

/// The record of one request while the request runs.
pub struct UsageDraft {
    sink: Arc<dyn UsageSink>,
    /// `Some` until the drop.
    record: Option<UsageRecord>,
    started: Instant,
    sent: bool,
    no_tokens: bool,
    /// The numbers of the vendor, and whether they are final.
    tokens: Option<(TokenCounts, bool)>,
    request_estimate: u64,
    completion_estimate: u64,
    outcome: Option<(UsageOutcome, Option<&'static str>)>,
    /// The relay still holds a part of the answer that the client did not get.
    withheld: bool,
    /// The end marker of the stream arrived: no later record of the answer can follow.
    ended: bool,
}

/// Shows no part of the record.
impl std::fmt::Debug for UsageDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsageDraft").field("record", &self.record).field("sent", &self.sent).finish_non_exhaustive()
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

impl UsageDraft {
    pub fn set_route(&mut self, selected: &Selected) {
        let Some(record) = self.record.as_mut() else { return };
        let (model, credential) = (&selected.route.model, &selected.route.credential);
        // The name of the configured model. It is the name that the client sent.
        record.model_name = model.name.clone();
        record.model_id = Some(model.id);
        record.model_credential_id = Some(credential.id);
        record.credential_generation = Some(credential.generation);
        record.provider = Some(credential.provider.as_str());
        record.vendor_model = Some(model.vendor_model.clone());
        record.prices = model.prices.clone();
        // A project key names its team only here. A scope of a team has its own id already.
        record.team_id = record.team_id.or(selected.names.team_id);
        record.team_name = selected.names.team_name.clone();
        record.project_name = selected.names.project_name.clone();
    }

    /// The ids and labels of this request, for a system call that it causes (SMA-1173). Its
    /// `parent_id` is the id of the record of this draft. Call it after [`UsageDraft::set_route`],
    /// which finds the team of a project key. The principal does not go with it.
    #[must_use]
    pub fn attribution(&self) -> Option<CallAttribution> {
        self.record.as_ref().map(|r| CallAttribution {
            parent_id: Some(r.id),
            org_id: r.org_id,
            team_id: r.team_id,
            project_id: r.project_id,
            api_key_id: r.api_key_id,
            request_id: r.request_id,
            correlation_id: r.correlation_id,
            team_name: r.team_name.clone(),
            project_name: r.project_name.clone(),
            key_prefix: r.key_prefix.clone(),
        })
    }

    pub fn mark_sent(&mut self) {
        self.sent = true;
    }

    /// The gateway added `include_usage` to the vendor request (SMA-1155).
    pub fn set_usage_asked(&mut self) {
        if let Some(record) = self.record.as_mut() {
            record.usage_asked = true;
        }
    }

    /// The request used no tokens: a refusal, a connect failure, a non-2xx answer.
    pub fn mark_no_tokens(&mut self) {
        self.no_tokens = true;
    }

    pub fn set_tokens(&mut self, tokens: TokenCounts, is_final: bool) {
        self.tokens = Some((tokens, is_final));
    }

    /// Whether the end marker of the stream arrived. A client that leaves after it has the whole
    /// answer, also when the vendor sent no usage.
    pub fn set_ended(&mut self, ended: bool) {
        self.ended = ended;
    }

    pub fn set_completion_estimate(&mut self, tokens: u64) {
        self.completion_estimate = tokens;
    }

    pub fn set_status(&mut self, status: u16) {
        if let Some(record) = self.record.as_mut() {
            record.http_status = Some(status);
        }
    }

    /// The first call wins.
    pub fn finish(&mut self, outcome: UsageOutcome, error_code: Option<&'static str>) {
        self.outcome.get_or_insert((outcome, error_code));
    }

    /// The relay still holds a part of the answer, or it does not any more. A client that leaves
    /// while the relay holds a part did not get the whole answer.
    pub fn set_withheld(&mut self, withheld: bool) {
        self.withheld = withheld;
    }

    /// The first chunk goes to the client. The first call wins.
    pub fn first_byte(&mut self) {
        let started = self.started;
        if let Some(record) = self.record.as_mut() {
            record.first_byte_ms.get_or_insert_with(|| elapsed_ms(started));
        }
    }

    fn usage(&self) -> (UsageSource, TokenCounts) {
        if !self.sent || self.no_tokens {
            return (UsageSource::None, TokenCounts::default());
        }
        match self.tokens {
            Some((tokens, true)) => (UsageSource::Reported, tokens),
            Some((tokens, false)) => (
                UsageSource::Estimated,
                TokenCounts {
                    output: Some(tokens.output.unwrap_or(0).max(self.completion_estimate)),
                    ..tokens
                },
            ),
            None => (
                UsageSource::Estimated,
                TokenCounts {
                    input: Some(self.request_estimate),
                    output: Some(self.completion_estimate),
                    ..TokenCounts::default()
                },
            ),
        }
    }
}

impl Drop for UsageDraft {
    fn drop(&mut self) {
        let (usage_source, tokens) = self.usage();
        let Some(mut record) = self.record.take() else { return };
        // A client can close the connection after the last record of the vendor and before the end
        // of the stream. The answer was complete then: the end marker arrived, or the final usage
        // did. A stream with no usage of the vendor stays an estimate. A non-stream answer has no
        // such case: the handler ends the record when it has the answer for the client. An
        // intercepting relay can have both while it still holds a tool call.
        let complete = record.stream && !self.withheld && (self.ended || matches!(self.tokens, Some((_, true))));
        let (outcome, error_code) = self.outcome.unwrap_or((if complete { UsageOutcome::Succeeded } else { UsageOutcome::Cancelled }, None));
        record.outcome = outcome;
        record.error_code = error_code;
        record.usage_source = usage_source;
        record.tokens = tokens;
        (record.cost_usd, record.cost_status) = cost_of(&tokens, &record.prices);
        record.duration_ms = elapsed_ms(self.started);
        let sink = &self.sink;
        // A sink must not panic. A panic here would abort the process during an unwind.
        if catch_unwind(AssertUnwindSafe(|| sink.record(record))).is_err() {
            tracing::error!("the usage sink panicked; one record is lost");
        }
    }
}

/// The guard and the draft of one request. With both absent, nothing is parsed.
pub struct RequestMeter {
    pub guard: Option<ChargeGuard>,
    pub usage: Option<UsageDraft>,
}

impl RequestMeter {
    pub fn is_active(&self) -> bool {
        self.guard.is_some() || self.usage.is_some()
    }

    /// The stream so far, for the charge and for the record.
    pub fn set_stream_progress(&mut self, scan: &StreamUsage) {
        if let Some(guard) = self.guard.as_mut() {
            guard.set_stream_progress(scan.completion_records(), scan.reported_total());
            guard.set_cache_tokens(scan.cache_tokens());
        }
        if let Some(usage) = self.usage.as_mut() {
            usage.set_completion_estimate(scan.completion_records());
            if let Some(tokens) = scan.token_counts() {
                usage.set_tokens(tokens, scan.is_final());
            }
            usage.set_ended(scan.ended());
            // The vendor reported a failure in the stream. It counts from here on: the stream can
            // still end cleanly, and the client can leave before that.
            if scan.failed() {
                usage.finish(UsageOutcome::UpstreamError, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use paigasus_iam_core::model_registry::{ModelProvider, OwnerScope, RecordState, RouteCredential, RouteModel, parse_price};

    use super::*;
    use crate::domain::decision_log::OsEntropy;
    use crate::domain::model_routes::ResolvedRoute;
    use crate::test_support::{FixedClock, MemorySink, ORG_A, ORG_A_PRN, TEAM_IN_A, at, caller};

    const NOW: &str = "2026-10-02T12:00:00.123456Z";

    fn capture(sink: &Arc<MemorySink>) -> UsageCapture {
        UsageCapture {
            sink: sink.clone(),
            clock: Arc::new(FixedClock(at(NOW))),
            entropy: Arc::new(OsEntropy),
        }
    }

    fn draft(sink: &Arc<MemorySink>) -> UsageDraft {
        capture(sink).draft(&caller(ORG_A_PRN), "chat_completions", "fast", true, 12, None).expect("an org scope")
    }

    fn tokens() -> TokenCounts {
        TokenCounts {
            input: Some(1_000),
            output: Some(200),
            cache_read: Some(4_000),
            cache_write: Some(100),
        }
    }

    #[test]
    fn one_drop_gives_one_record() {
        let sink = Arc::new(MemorySink::default());
        drop(draft(&sink));
        let r = sink.only();
        assert_eq!(
            (r.org_id, r.kind, r.endpoint, r.stream, r.model_name.as_str()),
            (ORG_A, UsageKind::Model, "chat_completions", true, "fast")
        );
    }

    #[test]
    fn the_id_and_the_time_agree() {
        let sink = Arc::new(MemorySink::default());
        drop(draft(&sink));
        let r = sink.only();
        let millis = r.occurred_at.duration_since(UNIX_EPOCH).unwrap();
        assert_eq!(millis, Duration::from_millis(u64::try_from(at(NOW).duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap()));
        assert_eq!(millis.as_millis(), u128::from(u64::try_from(r.id.as_u128() >> 80).unwrap()), "the first 48 bits of a UUIDv7");
    }

    #[test]
    fn a_draft_with_no_finish_is_cancelled_and_the_first_finish_wins() {
        let sink = Arc::new(MemorySink::default());
        drop(draft(&sink));
        assert_eq!(sink.only().outcome, UsageOutcome::Cancelled);
        let sink = Arc::new(MemorySink::default());
        let mut d = draft(&sink);
        d.finish(UsageOutcome::UpstreamError, Some("a-test-code"));
        d.finish(UsageOutcome::Succeeded, None);
        drop(d);
        assert_eq!((sink.only().outcome, sink.only().error_code), (UsageOutcome::UpstreamError, Some("a-test-code")));
    }

    #[test]
    fn a_drop_after_the_final_usage_is_succeeded() {
        let sink = Arc::new(MemorySink::default());
        let mut d = draft(&sink);
        d.mark_sent();
        d.set_tokens(tokens(), true);
        drop(d);
        assert_eq!(sink.only().outcome, UsageOutcome::Succeeded);
    }

    #[test]
    fn a_request_that_was_not_sent_has_no_tokens() {
        let sink = Arc::new(MemorySink::default());
        let mut d = draft(&sink);
        d.set_tokens(tokens(), true);
        drop(d);
        let r = sink.only();
        assert_eq!(
            (r.usage_source, r.tokens, r.cost_status, r.cost_usd),
            (UsageSource::None, TokenCounts::default(), CostStatus::NoTokens, None)
        );
    }

    #[test]
    fn a_request_marked_with_no_tokens_has_none() {
        let sink = Arc::new(MemorySink::default());
        let mut d = draft(&sink);
        d.mark_sent();
        d.set_completion_estimate(3);
        d.mark_no_tokens();
        drop(d);
        let r = sink.only();
        assert_eq!((r.usage_source, r.tokens), (UsageSource::None, TokenCounts::default()));
    }

    #[test]
    fn the_final_usage_is_reported() {
        let sink = Arc::new(MemorySink::default());
        let mut d = draft(&sink);
        d.mark_sent();
        d.set_completion_estimate(999);
        d.set_tokens(tokens(), true);
        drop(d);
        let r = sink.only();
        assert_eq!((r.usage_source, r.tokens), (UsageSource::Reported, tokens()));
    }

    #[test]
    fn a_usage_that_is_not_final_is_estimated_with_the_larger_output() {
        for (vendor, estimate, want) in [(1, 3, 3), (7, 3, 7)] {
            let sink = Arc::new(MemorySink::default());
            let mut d = draft(&sink);
            d.mark_sent();
            d.set_completion_estimate(estimate);
            d.set_tokens(TokenCounts { output: Some(vendor), ..tokens() }, false);
            drop(d);
            let r = sink.only();
            assert_eq!(
                (r.usage_source, r.tokens.input, r.tokens.output, r.tokens.cache_read),
                (UsageSource::Estimated, Some(1_000), Some(want), Some(4_000))
            );
        }
    }

    #[test]
    fn a_sent_request_with_no_usage_is_estimated() {
        let sink = Arc::new(MemorySink::default());
        let mut d = draft(&sink);
        d.mark_sent();
        d.set_completion_estimate(3);
        drop(d);
        let r = sink.only();
        assert_eq!(
            (r.usage_source, r.tokens.input, r.tokens.output, r.tokens.cache_read),
            (UsageSource::Estimated, Some(12), Some(3), None)
        );
        assert!(!r.usage_asked);
    }

    #[test]
    fn the_draft_says_that_the_gateway_asked_for_usage() {
        let sink = Arc::new(MemorySink::default());
        let mut d = draft(&sink);
        d.set_usage_asked();
        drop(d);
        assert!(sink.only().usage_asked);
    }

    #[test]
    fn the_scope_and_the_key_give_the_ids() {
        let sink = Arc::new(MemorySink::default());
        let capture = capture(&sink);
        let project = "prn:pgs:iam::0190a100-0000-7000-8000-0000000000a1:project/0190a1c3-0000-7000-8000-0000000000d4";
        drop(capture.draft(&caller(project), "responses", "m", false, 0, None));
        drop(capture.draft(&caller(TEAM_IN_A), "responses", "m", false, 0, None));
        let mut uuid_key = caller(ORG_A_PRN);
        uuid_key.credential = Credential::ApiKey {
            key_id: "0190a1d4-0000-7000-8000-0000000000e5".to_owned(),
        };
        drop(capture.draft(&uuid_key, "responses", "m", false, 0, None));
        let mut person = caller(ORG_A_PRN);
        person.credential = Credential::Oidc;
        drop(capture.draft(&person, "responses", "m", false, 0, None));
        let r = sink.records();
        assert_eq!((r[0].team_id, r[0].project_id.is_some()), (None, true));
        assert_eq!((r[1].team_id.is_some(), r[1].project_id), (true, None));
        // `caller()` has the key id "key-1".
        assert_eq!(r[0].api_key_id, None);
        assert_eq!(r[2].api_key_id, Some(Uuid::parse_str("0190a1d4-0000-7000-8000-0000000000e5").unwrap()));
        assert_eq!(r[3].api_key_id, None);
        assert!(
            capture
                .draft(&caller("prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000"), "responses", "m", false, 0, None)
                .is_none()
        );
        assert_eq!(sink.records().len(), 4);
    }

    /// A route of the model `fast` with all four prices.
    fn selected() -> Selected {
        let price = |p| Some(parse_price(p).unwrap());
        let credential = Arc::new(RouteCredential {
            id: Uuid::from_u128(7),
            owner: OwnerScope::Org,
            provider: ModelProvider::OpenAi,
            base_url: None,
            state: RecordState::Active,
            generation: 3,
        });
        let model = RouteModel {
            id: Uuid::from_u128(8),
            owner: OwnerScope::Org,
            name: "fast".to_owned(),
            vendor_model: "gpt-test".to_owned(),
            credential_id: credential.id,
            state: RecordState::Active,
            max_output_tokens: 1,
            context_window_tokens: 10,
            prices: Prices {
                input: price("2.5"),
                output: price("10"),
                cache_read: price("0.25"),
                cache_write: price("3.75"),
            },
            api_support: None,
            ask_stream_usage: false,
            created_at: Default::default(),
        };
        Selected {
            route: ResolvedRoute { model, credential },
            org: ORG_A,
            caller: CallerScope::Org,
            sealed: None,
            names: Default::default(),
        }
    }

    #[test]
    fn the_prices_of_the_route_give_the_cost() {
        let selected = selected();
        let sink = Arc::new(MemorySink::default());
        let mut d = draft(&sink);
        d.set_route(&selected);
        d.mark_sent();
        d.set_tokens(tokens(), true);
        drop(d);
        let r = sink.only();
        assert_eq!((r.cost_status, r.cost_usd.unwrap().to_string()), (CostStatus::Priced, "0.005875".to_owned()));
        assert_eq!(
            (r.model_id, r.model_credential_id, r.credential_generation, r.provider, r.vendor_model.as_deref()),
            (Some(Uuid::from_u128(8)), Some(Uuid::from_u128(7)), Some(3), Some("openai"), Some("gpt-test"))
        );
    }

    #[test]
    fn a_sink_that_panics_does_not_unwind_from_drop() {
        struct Panics;
        impl UsageSink for Panics {
            fn record(&self, _record: UsageRecord) {
                panic!("a sink that breaks its rule");
            }
        }
        let capture = UsageCapture {
            sink: Arc::new(Panics),
            clock: Arc::new(FixedClock(at(NOW))),
            entropy: Arc::new(OsEntropy),
        };
        drop(capture.draft(&caller(ORG_A_PRN), "responses", "m", false, 0, None));
    }

    /// SMA-1173: the attribution of a model call names its record, and the team that the route
    /// found for a project key.
    #[test]
    fn the_attribution_names_the_record_and_its_team() {
        let project = "prn:pgs:iam::0190a100-0000-7000-8000-0000000000a1:project/0190a1c3-0000-7000-8000-0000000000d4";
        let (team, key) = (Uuid::from_u128(0x7ea), Uuid::from_u128(0x0190a1d4_0000_7000_8000_0000000000e5));
        let ids = RequestIds {
            request_id: Uuid::from_u128(11),
            correlation_id: Uuid::from_u128(12),
        };
        let mut caller = caller(project);
        caller.credential = Credential::ApiKey { key_id: key.to_string() };
        caller.labels.key_prefix = Some("pgs_1a2b".to_owned());
        let sink = Arc::new(MemorySink::default());
        let mut draft = capture(&sink).draft(&caller, "responses", "fast", true, 0, Some(ids)).expect("an org scope");
        let mut selected = selected();
        selected.names = paigasus_iam_core::model_registry::ScopeNames {
            team_id: Some(team),
            team_name: Some("core".to_owned()),
            project_name: Some("chat".to_owned()),
        };
        draft.set_route(&selected);
        let call = draft.attribution().expect("the draft has its record");
        drop(draft);
        let record = sink.only();
        assert_eq!(
            call,
            paigasus_gateway_core::CallAttribution {
                parent_id: Some(record.id),
                org_id: ORG_A,
                team_id: Some(team),
                project_id: record.project_id,
                api_key_id: Some(key),
                request_id: Some(ids.request_id),
                correlation_id: Some(ids.correlation_id),
                team_name: Some("core".to_owned()),
                project_name: Some("chat".to_owned()),
                key_prefix: Some("pgs_1a2b".to_owned()),
            }
        );
        assert!(record.project_id.is_some());
    }
}
