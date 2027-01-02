// SPDX-License-Identifier: Apache-2.0

//! The framework of an external agent (SMA-1050): what the gateway detected, what an admin declared,
//! and the value to show.
//!
//! **Each value here is for display only.** An agent can forge each signal. No value goes into a
//! policy, a grant, a limit, a route answer or a request to IAM. So [`RouteRecord`] has no field for
//! it.
//!
//! [`RouteRecord`]: crate::external_agent::RouteRecord

use jiff::Timestamp;

use crate::ids::AgentId;

/// The framework id for "no framework is known".
pub const UNKNOWN: &str = "unknown";

/// The framework ids that a report can hold. The ids are those of the classifier of the gateway
/// (`paigasus-gateway-core`, `framework`). A test of the agent host compares the two lists.
pub const KNOWN_FRAMEWORKS: [&str; 5] = ["helikon", "strands", "langgraph", "langchain", UNKNOWN];

/// The most earlier values that the history holds.
pub const HISTORY_MAX: usize = 10;

/// How sure a detection is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameworkConfidence {
    Low,
    Medium,
    High,
}

impl FrameworkConfidence {
    /// The stored word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    /// Read a stored word.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        [Self::Low, Self::Medium, Self::High].into_iter().find(|c| c.as_str() == raw)
    }
}

/// Where a detection rule read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameworkSignal {
    Probe,
    Card,
    AgUiStream,
    UserAgent,
}

impl FrameworkSignal {
    /// The stored word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Probe => "probe",
            Self::Card => "card",
            Self::AgUiStream => "ag_ui_stream",
            Self::UserAgent => "user_agent",
        }
    }

    /// Read a stored word.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        [Self::Probe, Self::Card, Self::AgUiStream, Self::UserAgent].into_iter().find(|s| s.as_str() == raw)
    }
}

/// One signal that matched a detection rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameworkEvidence {
    pub signal: FrameworkSignal,
    pub rule_id: String,
    /// Text of the agent side.
    pub value: String,
}

/// A detected value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedFramework {
    /// One of [`KNOWN_FRAMEWORKS`]. A newer release can store a different id.
    pub framework: String,
    pub version: Option<String>,
    /// `None` only for [`UNKNOWN`].
    pub confidence: Option<FrameworkConfidence>,
}

impl DetectedFramework {
    /// Do the two name the same framework and version? The confidence does not count: a different
    /// signal for the same value is no change of the agent.
    #[must_use]
    pub fn same_value(&self, other: &Self) -> bool {
        self.framework == other.framework && self.version == other.version
    }
}

/// The report of a detection. `route_generation` is the value of the route or of the probe that gave
/// the signals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameworkReport {
    pub agent: AgentId,
    pub route_generation: i64,
    /// The claim of the detection probe. `None` for a result with no claim: it does not change the
    /// schedule of the probe.
    pub claim_seq: Option<i64>,
    pub detected: DetectedFramework,
    pub evidence: Vec<FrameworkEvidence>,
}

/// A detected value with the times of its first and its last report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameworkPeriod {
    pub detected: DetectedFramework,
    pub first_at: Timestamp,
    pub last_at: Timestamp,
}

/// What the gateway detected.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrameworkDetection {
    /// The value of the last report. `None` when no report came since the registration or since the
    /// last change of the URL.
    pub current: Option<FrameworkPeriod>,
    /// The evidence of the last report.
    pub evidence: Vec<FrameworkEvidence>,
    /// The values before `current`, newest first, at most [`HISTORY_MAX`].
    pub history: Vec<FrameworkPeriod>,
}

impl FrameworkDetection {
    /// The state after a report at the time `at`.
    #[must_use]
    pub fn after(self, detected: DetectedFramework, evidence: Vec<FrameworkEvidence>, at: Timestamp) -> Self {
        let mut history = self.history;
        let first_at = match self.current {
            Some(current) if current.detected.same_value(&detected) => current.first_at,
            Some(current) => {
                history.insert(0, current);
                history.truncate(HISTORY_MAX);
                at
            }
            None => at,
        };
        Self {
            current: Some(FrameworkPeriod { detected, first_at, last_at: at }),
            evidence,
            history,
        }
    }
}

/// Where the effective framework comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameworkSource {
    /// No admin set a value, and no report came.
    None,
    Detected,
    Declared,
}

impl FrameworkSource {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Detected => "detected",
            Self::Declared => "declared",
        }
    }
}

/// The framework to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveFramework<'a> {
    pub framework: &'a str,
    pub source: FrameworkSource,
    /// Why no value is known. Empty when there is nothing to say.
    pub unknown_reason: &'static str,
}

/// The declared value if an admin set one, else the detected value, else [`UNKNOWN`].
#[must_use]
pub fn effective<'a>(declared: Option<&'a str>, detection: &'a FrameworkDetection) -> EffectiveFramework<'a> {
    let (framework, source, unknown_reason) = match (declared, &detection.current) {
        (Some(declared), _) => (declared, FrameworkSource::Declared, ""),
        (None, Some(current)) if current.detected.framework == UNKNOWN => (UNKNOWN, FrameworkSource::Detected, "not-identified"),
        (None, Some(current)) => (current.detected.framework.as_str(), FrameworkSource::Detected, ""),
        (None, None) => (UNKNOWN, FrameworkSource::None, "no-observation"),
    };
    EffectiveFramework { framework, source, unknown_reason }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(second).expect("in range")
    }

    fn value(framework: &str, version: Option<&str>, confidence: Option<FrameworkConfidence>) -> DetectedFramework {
        DetectedFramework {
            framework: framework.to_owned(),
            version: version.map(str::to_owned),
            confidence,
        }
    }

    #[test]
    fn a_report_with_the_same_value_keeps_the_first_time_and_adds_no_history() {
        let state = FrameworkDetection::default()
            .after(value("strands", Some("1.0"), Some(FrameworkConfidence::Low)), Vec::new(), at(1))
            .after(value("strands", Some("1.0"), Some(FrameworkConfidence::High)), Vec::new(), at(2));
        let current = state.current.expect("a value");
        assert_eq!((current.first_at, current.last_at), (at(1), at(2)));
        assert_eq!(current.detected.confidence, Some(FrameworkConfidence::High), "the last report gives the confidence");
        assert_eq!(state.history, []);
    }

    #[test]
    fn a_new_framework_and_a_new_version_each_add_the_old_value_to_the_history() {
        let first = value("strands", Some("1.0"), Some(FrameworkConfidence::Low));
        let second = value("strands", Some("1.1"), Some(FrameworkConfidence::Low));
        let state = FrameworkDetection::default()
            .after(first.clone(), Vec::new(), at(1))
            .after(first.clone(), Vec::new(), at(2))
            .after(second.clone(), Vec::new(), at(3))
            .after(value(UNKNOWN, None, None), Vec::new(), at(4));
        let period = |detected, first, last| FrameworkPeriod {
            detected,
            first_at: at(first),
            last_at: at(last),
        };
        assert_eq!(state.current, Some(period(value(UNKNOWN, None, None), 4, 4)));
        assert_eq!(state.history, [period(second, 3, 3), period(first, 1, 2)]);
    }

    #[test]
    fn the_history_keeps_the_newest_values() {
        let mut state = FrameworkDetection::default();
        for n in 0..=(HISTORY_MAX as i64 + 3) {
            state = state.after(value("helikon", Some(&n.to_string()), Some(FrameworkConfidence::High)), Vec::new(), at(n));
        }
        assert_eq!(state.history.len(), HISTORY_MAX);
        assert_eq!(state.history[0].first_at, at(HISTORY_MAX as i64 + 2));
        assert_eq!(state.history[HISTORY_MAX - 1].first_at, at(3));
    }

    #[test]
    fn the_declared_value_comes_before_the_detected_value() {
        let none = FrameworkDetection::default();
        let found = none.clone().after(value("strands", None, Some(FrameworkConfidence::Low)), Vec::new(), at(1));
        let unknown = none.clone().after(value(UNKNOWN, None, None), Vec::new(), at(1));
        let rows = [
            (None, &none, (UNKNOWN, FrameworkSource::None, "no-observation")),
            (None, &unknown, (UNKNOWN, FrameworkSource::Detected, "not-identified")),
            (None, &found, ("strands", FrameworkSource::Detected, "")),
            (Some("My own"), &none, ("My own", FrameworkSource::Declared, "")),
            (Some("My own"), &found, ("My own", FrameworkSource::Declared, "")),
            (Some(UNKNOWN), &found, (UNKNOWN, FrameworkSource::Declared, "")),
        ];
        for (declared, detection, want) in rows {
            let got = effective(declared, detection);
            assert_eq!((got.framework, got.source, got.unknown_reason), want);
        }
    }

    #[test]
    fn each_stored_word_reads_back() {
        for c in [FrameworkConfidence::Low, FrameworkConfidence::Medium, FrameworkConfidence::High] {
            assert_eq!(FrameworkConfidence::parse(c.as_str()), Some(c));
        }
        for s in [FrameworkSignal::Probe, FrameworkSignal::Card, FrameworkSignal::AgUiStream, FrameworkSignal::UserAgent] {
            assert_eq!(FrameworkSignal::parse(s.as_str()), Some(s));
        }
        assert_eq!((FrameworkConfidence::parse("future"), FrameworkSignal::parse("future")), (None, None));
    }
}
