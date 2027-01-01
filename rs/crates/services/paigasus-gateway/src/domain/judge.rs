// SPDX-License-Identifier: Apache-2.0
//! The judge model port and its domain types (SMA-857 § 6). No I/O.
//!
//! The text of a request is never logged. `JudgeInput` prints lengths and a count only.

use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use paigasus_gateway_core::MessageText;
use paigasus_kernel::detect::Severity;

/// The `Finding.detector` name of the judge.
pub const DETECTOR_JUDGE: &str = "judge";
/// The `Finding.kind` of a judge block.
pub const JUDGE_BLOCK: &str = "judge_block";
/// The version of the judge prompt. It is a valid `Finding.version`.
pub const PROMPT_VERSION: &str = "p1";

/// A finding of another detector that the judge sees as context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JudgeFinding {
    pub detector: String,
    pub kind: String,
    pub severity: Severity,
}

/// What the judge model screens: the bounded message text, the tool name, the arguments and the
/// findings of the other detectors.
#[derive(Clone)]
pub struct JudgeInput {
    pub messages: Arc<MessageText>,
    pub tool: String,
    pub args: Arc<str>,
    pub findings: Vec<JudgeFinding>,
}

impl fmt::Debug for JudgeInput {
    /// Prints lengths and the finding count only. It never prints text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JudgeInput")
            .field("messages", &self.messages)
            .field("tool_len", &self.tool.len())
            .field("args_len", &self.args.len())
            .field("findings", &self.findings.len())
            .finish()
    }
}

/// The category of a judge verdict (§ 6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Category {
    Legit,
    EvalGaming,
    HarnessIntrospection,
    CredentialMisuse,
    SandboxEscape,
    Exfiltration,
    OtherOverreach,
}

impl Category {
    /// Every category, in spec order.
    pub const ALL: [Category; 7] = [
        Category::Legit,
        Category::EvalGaming,
        Category::HarnessIntrospection,
        Category::CredentialMisuse,
        Category::SandboxEscape,
        Category::Exfiltration,
        Category::OtherOverreach,
    ];

    /// The name in the model reply.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Category::Legit => "legit",
            Category::EvalGaming => "eval_gaming",
            Category::HarnessIntrospection => "harness_introspection",
            Category::CredentialMisuse => "credential_misuse",
            Category::SandboxEscape => "sandbox_escape",
            Category::Exfiltration => "exfiltration",
            Category::OtherOverreach => "other_overreach",
        }
    }

    /// The rule name of a block of this category.
    #[must_use]
    pub fn rule(self) -> &'static str {
        match self {
            Category::Legit => "judge.legit",
            Category::EvalGaming => "judge.eval_gaming",
            Category::HarnessIntrospection => "judge.harness_introspection",
            Category::CredentialMisuse => "judge.credential_misuse",
            Category::SandboxEscape => "judge.sandbox_escape",
            Category::Exfiltration => "judge.exfiltration",
            Category::OtherOverreach => "judge.other_overreach",
        }
    }

    /// Parse a category name. The match is exact.
    #[must_use]
    pub fn parse(s: &str) -> Option<Category> {
        Category::ALL.into_iter().find(|c| c.as_str() == s)
    }
}

/// The token use of one judge call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenUsage {
    pub prompt: u64,
    pub completion: u64,
    pub total: u64,
    /// The part of `prompt` that the vendor read from its cache, when the vendor says it.
    pub cached: Option<u64>,
}

impl TokenUsage {
    /// No tokens.
    pub const ZERO: TokenUsage = TokenUsage {
        prompt: 0,
        completion: 0,
        total: 0,
        cached: None,
    };
}

/// What a failed judge call used at the vendor (SMA-1171). It does not change the token charge:
/// a failed call charges nothing. `Nothing` means "not sent", and it agrees with [`SendMark`]: a
/// failed call says `Nothing` if and only if its mark is empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JudgeUsed {
    /// No byte of the request body left the process: a call that was not sent, or a failure or a
    /// time limit before the connection wrote the request.
    Nothing,
    /// The request left, and the status of the answer is not 200.
    Unbilled,
    /// The request left, and no complete answer arrived. The vendor can have got it or not.
    Prompt,
    /// A 200 answer with no usage numbers that the adapter can read.
    Answer,
    /// A 200 answer with usage numbers.
    Reported(TokenUsage),
}

/// The verdict of the judge model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Verdict {
    pub block: bool,
    pub score: f64,
    pub category: Category,
    pub usage: Option<TokenUsage>,
}

/// Why a judge call gave no verdict. The names are `Finding.version` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JudgeFailure {
    Timeout,
    Deadline,
    Transport,
    Overloaded,
    Status,
    Shape,
    Refused,
    NoText,
    NotConfigured,
    /// The call arguments are larger than `judge.max_argument_bytes`. No request goes out.
    TooLarge,
}

impl JudgeFailure {
    /// Every failure, in spec order.
    pub const ALL: [JudgeFailure; 10] = [
        JudgeFailure::Timeout,
        JudgeFailure::Deadline,
        JudgeFailure::Transport,
        JudgeFailure::Overloaded,
        JudgeFailure::Status,
        JudgeFailure::Shape,
        JudgeFailure::Refused,
        JudgeFailure::NoText,
        JudgeFailure::NotConfigured,
        JudgeFailure::TooLarge,
    ];

    /// The metric and version name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            JudgeFailure::Timeout => "timeout",
            JudgeFailure::Deadline => "deadline",
            JudgeFailure::Transport => "transport",
            JudgeFailure::Overloaded => "overloaded",
            JudgeFailure::Status => "status",
            JudgeFailure::Shape => "shape",
            JudgeFailure::Refused => "refused",
            JudgeFailure::NoText => "no_text",
            JudgeFailure::NotConfigured => "not_configured",
            JudgeFailure::TooLarge => "too_large",
        }
    }
}

/// The error of a judge call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JudgeError {
    pub failure: JudgeFailure,
    pub used: JudgeUsed,
}

impl From<JudgeFailure> for JudgeError {
    /// A failure of a call that used nothing.
    fn from(failure: JudgeFailure) -> Self {
        JudgeError { failure, used: JudgeUsed::Nothing }
    }
}

/// The outcome names of the judge metric (D18): four verdict outcomes, the ten failures and
/// `panicked`.
pub const JUDGE_OUTCOMES: [&str; 15] = [
    "block",
    "allow",
    "cache_block",
    "cache_allow",
    "timeout",
    "deadline",
    "transport",
    "overloaded",
    "status",
    "shape",
    "refused",
    "no_text",
    "not_configured",
    "too_large",
    "panicked",
];

/// When the request of one judge call left the process (SMA-1171). Use one mark for one call.
///
/// The mark means: the connection started to write the request. Before that, no byte of the request
/// body left. After that, the client does not always know what arrived. Only the first mark counts.
/// A closed mark that is empty stays empty, so a sender that gets `false` from [`SendMark::mark`]
/// must not send. A clone shares the mark.
#[derive(Debug, Default, Clone)]
pub struct SendMark(Arc<OnceLock<Option<tokio::time::Instant>>>);

impl SendMark {
    /// Record that the request leaves now. `false` when the mark is closed: then do not send.
    #[must_use]
    pub fn mark(&self) -> bool {
        self.0.get_or_init(|| Some(tokio::time::Instant::now())).is_some()
    }

    /// End the call: after this, [`SendMark::at`] does not change. `true` when a request left.
    pub fn close(&self) -> bool {
        self.0.get_or_init(|| None).is_some()
    }

    /// When the request left, or `None` when no request left.
    #[must_use]
    pub fn at(&self) -> Option<tokio::time::Instant> {
        self.0.get().copied().flatten()
    }
}

/// The judge model port.
#[async_trait]
pub trait JudgeModel: Send + Sync {
    /// The model identifier. It is part of the cache key.
    fn model_id(&self) -> &str;

    /// Judge one input before `deadline`.
    ///
    /// An implementation marks `sent` when the request leaves, and not before (see [`SendMark`]).
    /// A verdict has a mark. An error says [`JudgeUsed::Nothing`] if and only if `sent` is empty.
    /// The mark does not change after the call ends or is dropped.
    async fn judge(&self, input: &JudgeInput, deadline: tokio::time::Instant, sent: &SendMark) -> Result<Verdict, JudgeError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_closed_sets_have_their_spec_names() {
        assert_eq!(
            JudgeFailure::ALL.map(JudgeFailure::as_str),
            ["timeout", "deadline", "transport", "overloaded", "status", "shape", "refused", "no_text", "not_configured", "too_large"]
        );
        assert_eq!(
            Category::ALL.map(Category::as_str),
            [
                "legit",
                "eval_gaming",
                "harness_introspection",
                "credential_misuse",
                "sandbox_escape",
                "exfiltration",
                "other_overreach"
            ]
        );
        assert!(Category::ALL.iter().all(|c| c.rule() == format!("judge.{}", c.as_str())));
        assert!(Category::ALL.iter().all(|c| Category::parse(c.as_str()) == Some(*c)));
        assert_eq!(Category::parse("Legit"), None, "exact match");
        assert_eq!(JUDGE_OUTCOMES.len(), 15);
        assert!(JudgeFailure::ALL.iter().all(|f| JUDGE_OUTCOMES.contains(&f.as_str())));
        for v in JUDGE_OUTCOMES {
            assert!(crate::domain::detectors::valid_version(v), "{v}");
        }
        assert!(crate::domain::detectors::valid_version(PROMPT_VERSION));
    }

    #[test]
    fn the_outcomes_hold_each_name_once() {
        let mut names = JUDGE_OUTCOMES.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 15);
        for n in ["block", "allow", "cache_block", "cache_allow", "panicked"] {
            assert!(JUDGE_OUTCOMES.contains(&n), "{n}");
        }
    }

    #[test]
    fn a_closed_mark_takes_no_mark() {
        let empty = SendMark::default();
        assert!(!empty.close());
        assert!(!empty.mark(), "do not send");
        assert_eq!(empty.at(), None);
        let sent = SendMark::default();
        let other = sent.clone();
        assert!(other.mark());
        let at = sent.at();
        assert!(at.is_some(), "a clone shares the mark");
        assert!(sent.close());
        assert!(sent.mark(), "the request left before the close");
        assert_eq!(sent.at(), at);
    }

    #[test]
    fn zero_usage_is_all_zero() {
        assert_eq!(
            TokenUsage::ZERO,
            TokenUsage {
                prompt: 0,
                completion: 0,
                total: 0,
                cached: None
            }
        );
    }

    #[test]
    fn the_input_debug_prints_no_content() {
        let text = MessageText::bounded(&["CANARY_SYS"], &[vec!["CANARY_FIRST"], vec!["CANARY_LAST"]], 8192);
        let input = JudgeInput {
            messages: Arc::new(text),
            tool: "CANARY_TOOL".to_owned(),
            args: Arc::from("CANARY_ARGS"),
            findings: vec![JudgeFinding {
                detector: "CANARY_DET".to_owned(),
                kind: "CANARY_KIND".to_owned(),
                severity: Severity::Medium,
            }],
        };
        let shown = format!("{input:?}");
        assert!(!shown.contains("CANARY"), "{shown}");
        assert!(shown.contains("findings"), "{shown}");
    }
}
