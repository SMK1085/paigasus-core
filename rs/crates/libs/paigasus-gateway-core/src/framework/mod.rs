// SPDX-License-Identifier: Apache-2.0
//! The framework classifier (SMA-1051, spec SMA-1038 part 1, section 10.3).
//!
//! A pure function with no I/O and no clock: [`classify`] reads the signals that a caller saw
//! and applies the rule table [`RULES`]. The caller adds the time of the observation.
//!
//! **The result is a hint.** An agent can forge each signal. The result must never go into a
//! policy, a grant, a limit, a routing decision or a route answer.
//!
//! The input is hostile. Each input has a size limit, and an input over its limit is ignored,
//! not cut. Each match is a comparison of whole values or a single pass, with no regular
//! expression. The result holds no text of the agent, except a version that passed a character
//! check.

use serde_json::Value;

mod rules;

pub use rules::{Match, ProbePath, RULES, Rule};

/// The largest body of a probe answer (spec 10.3).
pub const MAX_BODY_BYTES: usize = 256 * 1024;
/// The largest data of one AG-UI event.
pub const MAX_EVENT_BYTES: usize = 64 * 1024;
/// The number of AG-UI events that the classifier reads.
pub const MAX_EVENTS: usize = 1024;
/// The total size of the AG-UI events that the classifier reads.
pub const MAX_EVENTS_TOTAL_BYTES: usize = 1024 * 1024;
/// The number of `User-Agent` values that the classifier reads.
pub const MAX_USER_AGENTS: usize = 8;
/// The largest `User-Agent` value.
pub const MAX_USER_AGENT_BYTES: usize = 512;
/// The largest version that the result holds.
pub const MAX_VERSION_BYTES: usize = 64;

/// A framework that the rules know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framework {
    Helikon,
    Strands,
    LangGraph,
    LangChain,
}

impl Framework {
    /// The stable framework id.
    pub fn id(self) -> &'static str {
        match self {
            Framework::Helikon => "helikon",
            Framework::Strands => "strands",
            Framework::LangGraph => "langgraph",
            Framework::LangChain => "langchain",
        }
    }
}

/// How strong a rule is. `Low < Medium < High`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Confidence {
    Low,
    Medium,
    High,
}

impl Confidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Confidence::Low => "low",
            Confidence::Medium => "medium",
            Confidence::High => "high",
        }
    }
}

/// Where a rule reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalKind {
    Probe,
    Card,
    AgUiStream,
    UserAgent,
}

/// The approval format that an interrupt form suggests (spec part 2, 6.4). An admin selects the
/// format of an agent. This value is only a suggestion for the console.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalFormat {
    ApprovedFlag,
    DecisionsList,
}

impl ApprovalFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            ApprovalFormat::ApprovedFlag => "approved-flag",
            ApprovalFormat::DecisionsList => "decisions-list",
        }
    }
}

/// The answer to one GET. It holds input of the agent, so it has no `Debug`.
#[derive(Clone, Copy)]
pub struct Answer<'a> {
    pub status: u16,
    /// Empty when the caller did not keep the body. The path rules use only the status.
    pub body: &'a [u8],
}

/// The answers of the known endpoints. `None` means that the caller did not ask, or that no
/// HTTP answer came.
#[derive(Clone, Copy, Default)]
pub struct Answers<'a> {
    pub ping: Option<Answer<'a>>,
    pub health: Option<Answer<'a>>,
    pub docs: Option<Answer<'a>>,
    /// `GET /openapi.json`.
    pub openapi: Option<Answer<'a>>,
    pub info: Option<Answer<'a>>,
    /// No rule reads it yet.
    pub ok: Option<Answer<'a>>,
    /// `GET /.well-known/paigasus-helikon.json`.
    pub helikon_marker: Option<Answer<'a>>,
    /// `GET /.well-known/agent-card.json`, in the A2A 0.3 shape or the 1.0 shape.
    pub agent_card: Option<Answer<'a>>,
    /// `GET /.well-known/agent.json`.
    pub agent_card_legacy: Option<Answer<'a>>,
}

/// What an AG-UI answer showed. It holds input of the agent, so it has no `Debug`.
#[derive(Clone, Copy, Default)]
pub struct AgUi<'a> {
    /// The answer headers. No rule reads them: the spike found no marker in them. The field is
    /// here so that a later marker needs no change of the interface.
    pub headers: &'a [(&'a str, &'a str)],
    /// The JSON data of the events, with no `data:` prefix.
    pub events: &'a [&'a [u8]],
    /// The period between the comment lines, when the caller saw more than one.
    pub comment_period_ms: Option<u64>,
}

/// All signals that a caller saw. Each field is optional. It has no `Debug`.
#[derive(Clone, Copy, Default)]
pub struct Signals<'a> {
    pub answers: Answers<'a>,
    pub ag_ui: AgUi<'a>,
    /// The `User-Agent` values of model calls of the agent.
    pub user_agents: &'a [&'a str],
    /// `x-stainless-lang`. No rule reads it: a vendor SDK alone names no framework.
    pub stainless_lang: Option<&'a str>,
    /// `x-stainless-package-version`. No rule reads it.
    pub stainless_package_version: Option<&'a str>,
    /// No rule reads it yet.
    pub mcp_server_name: Option<&'a str>,
    /// No rule reads them: no OTLP receiver exists (spec 10.3).
    pub otel_scopes: &'a [&'a str],
}

#[cfg(test)]
crate::debug_guard::assert_no_debug!(Answer<'static>, Answers<'static>, AgUi<'static>, Signals<'static>);

/// One rule that matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    pub rule: &'static str,
    pub signal: SignalKind,
    pub framework: Framework,
    pub confidence: Confidence,
    /// The version that this signal showed.
    pub version: Option<String>,
    pub note: &'static str,
}

/// The framework that the signals name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detected {
    pub framework: Framework,
    pub version: Option<String>,
    pub confidence: Confidence,
}

/// The result. The default value is `unknown` with no evidence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Classification {
    /// `None` is `unknown`.
    pub detected: Option<Detected>,
    /// Each rule that matched, the highest confidence first. At most one entry for each rule.
    pub evidence: Vec<Evidence>,
    /// Set when exactly one interrupt form matched.
    pub approval_format_hint: Option<ApprovalFormat>,
}

/// Applies the rule table to the signals.
///
/// The highest confidence of the matched rules decides. When rules of that confidence name more
/// than one framework, the result is `unknown`. One exception: when the evidence names only
/// LangGraph and LangChain, the result is LangGraph.
pub fn classify(signals: &Signals<'_>) -> Classification {
    let parsed = Parsed::new(signals);
    let mut evidence: Vec<Evidence> = RULES
        .iter()
        .filter_map(|rule| {
            let version = parsed.matches(signals, rule.matcher)?;
            Some(Evidence {
                rule: rule.id,
                signal: rule.signal,
                framework: rule.framework,
                confidence: rule.confidence,
                version,
                note: rule.note,
            })
        })
        .collect();
    // A stable sort: the order of the table stays inside one confidence.
    evidence.sort_by_key(|e| std::cmp::Reverse(e.confidence));

    let detected = winner(&evidence).map(|winner| Detected {
        framework: winner.framework,
        version: evidence.iter().filter(|e| e.framework == winner.framework).find_map(|e| e.version.clone()),
        confidence: winner.confidence,
    });

    let mut forms = RULES.iter().filter_map(|r| match r.matcher {
        Match::Interrupt(form) if evidence.iter().any(|e| e.rule == r.id) => Some(form),
        _ => None,
    });
    let approval_format_hint = match (forms.next(), forms.next()) {
        (Some(form), None) => Some(form),
        _ => None,
    };

    Classification {
        detected,
        evidence,
        approval_format_hint,
    }
}

/// The evidence that gives the framework and the confidence. `evidence` is sorted, the highest
/// confidence first.
fn winner(evidence: &[Evidence]) -> Option<&Evidence> {
    // A LangGraph agent sends LangChain signals too. With no signal of another framework, the
    // LangGraph evidence decides, and the LangChain evidence adds no confidence.
    if evidence.iter().all(|e| matches!(e.framework, Framework::LangGraph | Framework::LangChain))
        && let Some(langgraph) = evidence.iter().find(|e| e.framework == Framework::LangGraph)
    {
        return Some(langgraph);
    }
    let first = evidence.first()?;
    evidence
        .iter()
        .take_while(|e| e.confidence == first.confidence)
        .all(|e| e.framework == first.framework)
        .then_some(first)
}

/// The JSON of the inputs, parsed one time.
struct Parsed {
    marker: Option<Value>,
    openapi: Option<Value>,
    info: Option<Value>,
    cards: Vec<Value>,
    events: Vec<Value>,
}

impl Parsed {
    fn new(signals: &Signals<'_>) -> Self {
        let a = &signals.answers;
        let mut total = 0;
        let events = signals
            .ag_ui
            .events
            .iter()
            .take(MAX_EVENTS)
            .filter(|e| e.len() <= MAX_EVENT_BYTES)
            .take_while(|e| {
                total += e.len();
                total <= MAX_EVENTS_TOTAL_BYTES
            })
            // serde_json has a recursion limit, so deep nesting is an error and not a stack
            // overflow.
            .filter_map(|e| serde_json::from_slice(e).ok())
            .collect();
        Parsed {
            marker: body_json(a.helikon_marker),
            openapi: body_json(a.openapi),
            info: body_json(a.info),
            cards: [a.agent_card, a.agent_card_legacy].into_iter().filter_map(body_json).collect(),
            events,
        }
    }

    /// `None` when the rule does not match. `Some(version)` when it does.
    fn matches(&self, signals: &Signals<'_>, matcher: Match) -> Option<Option<String>> {
        let found = |yes: bool| yes.then_some(None);
        match matcher {
            Match::Paths { answer, absent } => {
                let status = |p: &ProbePath| {
                    let a = &signals.answers;
                    match p {
                        ProbePath::Ping => a.ping,
                        ProbePath::Health => a.health,
                        ProbePath::Docs => a.docs,
                        ProbePath::OpenApi => a.openapi,
                    }
                    .map(|answer| answer.status)
                };
                // A status that is not 2xx and not 404, such as 401, shows neither.
                found(answer.iter().all(|p| status(p).is_some_and(is_success)) && absent.iter().all(|p| status(p) == Some(404)))
            }
            Match::HelikonMarker(name) => {
                let marker = self.marker.as_ref()?;
                (marker["framework"].as_str() == Some(name)).then(|| version(&marker["version"]))
            }
            Match::OpenApiTitle(title) => found(self.openapi.as_ref()?["info"]["title"].as_str() == Some(title)),
            Match::OpenApiInfoVersion(field) => version(&self.openapi.as_ref()?["info"][field]).map(Some),
            Match::InfoVersion(field) => {
                let value = &self.info.as_ref()?[field];
                value.is_string().then(|| version(value))
            }
            Match::CardExtension(uri) => found(self.cards.iter().any(|c| array(&c["capabilities"]["extensions"]).any(|e| e["uri"].as_str() == Some(uri)))),
            Match::CardSkillTags(tags) => found(
                self.cards
                    .iter()
                    .any(|c| array(&c["skills"]).any(|skill| tags.iter().all(|tag| array(&skill["tags"]).any(|t| t.as_str() == Some(tag))))),
            ),
            Match::CardNameVersion(name, card_version) => found(self.cards.iter().any(|c| c["name"].as_str() == Some(name) && c["version"].as_str() == Some(card_version))),
            Match::CustomName(name) => found(self.events_of("CUSTOM").any(|e| e["name"].as_str() == Some(name))),
            Match::RunErrorCode(code) => found(self.events_of("RUN_ERROR").any(|e| e["code"].as_str() == Some(code))),
            Match::EventTypePrefix(prefix) => found(self.events.iter().any(|e| e["type"].as_str().is_some_and(|t| t.starts_with(prefix)))),
            Match::CommentPeriod(low, high) => found(signals.ag_ui.comment_period_ms.is_some_and(|p| (low..=high).contains(&p))),
            Match::Interrupt(ApprovalFormat::ApprovedFlag) => found(self.events_of("RUN_FINISHED").any(|e| is_approved_flag(&e["outcome"]))),
            Match::Interrupt(ApprovalFormat::DecisionsList) => {
                let mut interrupts = self.events_of("CUSTOM").filter(|e| e["name"].as_str() == Some("on_interrupt"));
                match (interrupts.next(), interrupts.next()) {
                    (Some(event), None) => found(is_decisions_list(&event["value"])),
                    _ => None,
                }
            }
            Match::UserAgentToken { name, version_required } => signals.user_agents.iter().take(MAX_USER_AGENTS).filter(|ua| ua.len() <= MAX_USER_AGENT_BYTES).find_map(|ua| {
                without_comments(ua).split_ascii_whitespace().find_map(|token| {
                    let (product, raw) = token.split_once('/').map_or((token, None), |(p, v)| (p, Some(v)));
                    if product != name || (version_required && raw.is_none_or(str::is_empty)) {
                        return None;
                    }
                    Some(raw.and_then(checked_version))
                })
            }),
        }
    }

    fn events_of<'a>(&'a self, kind: &'static str) -> impl Iterator<Item = &'a Value> {
        self.events.iter().filter(move |e| e["type"].as_str() == Some(kind))
    }
}

/// A `User-Agent` without its comments (RFC 9110, section 5.6.5). A comment can nest and can
/// hold escaped characters. Text in a comment names no product. A comment with no end runs to
/// the end of the value.
fn without_comments(user_agent: &str) -> String {
    let mut depth = 0_usize;
    let mut escaped = false;
    user_agent
        .chars()
        .filter_map(|c| {
            if escaped {
                escaped = false;
                return None;
            }
            match c {
                '(' => depth += 1,
                ')' if depth > 0 => depth -= 1,
                '\\' if depth > 0 => escaped = true,
                _ => return (depth == 0).then_some(c),
            }
            // A space keeps apart the tokens on the two sides of a comment.
            Some(' ')
        })
        .collect()
}

fn is_success(status: u16) -> bool {
    (200..300).contains(&status)
}

/// The JSON body of a 2xx answer that is not over the limit.
fn body_json(answer: Option<Answer<'_>>) -> Option<Value> {
    let answer = answer.filter(|a| is_success(a.status) && a.body.len() <= MAX_BODY_BYTES)?;
    serde_json::from_slice(answer.body).ok()
}

/// The items of an array. Nothing for each other value.
fn array(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn version(value: &Value) -> Option<String> {
    value.as_str().and_then(checked_version)
}

/// A version of an agent is untrusted text. Only a short version with version characters passes.
fn checked_version(text: &str) -> Option<String> {
    let allowed = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_');
    (!text.is_empty() && text.len() <= MAX_VERSION_BYTES && text.bytes().all(allowed)).then(|| text.to_owned())
}

/// The Strands adapter form: an interrupt outcome, and each entry is a tool call with a name.
fn is_approved_flag(outcome: &Value) -> bool {
    outcome["type"].as_str() == Some("interrupt")
        && array(&outcome["interrupts"]).next().is_some()
        && array(&outcome["interrupts"]).all(|i| i["reason"].as_str() == Some("tool_call") && i["toolCallId"].is_string() && i["metadata"]["tool_name"].is_string())
}

/// The LangGraph adapter form. The value of the event is a JSON text.
fn is_decisions_list(value: &Value) -> bool {
    let Some(value) = value.as_str().and_then(|text| serde_json::from_str::<Value>(text).ok()) else {
        return false;
    };
    let requests = array(&value["action_requests"]).count();
    requests > 0
        && requests == array(&value["review_configs"]).count()
        && array(&value["review_configs"]).all(|config| ["approve", "reject"].iter().all(|d| array(&config["allowed_decisions"]).any(|a| a.as_str() == Some(d))))
}
