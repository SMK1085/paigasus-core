// SPDX-License-Identifier: Apache-2.0

//! Deferred tool calls and their state machine.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::error::DomainError;
use crate::ids::{CallId, DeferralId, InboxId, PendingCallId, RunId, ThreadId};

pub mod approval;
pub mod classify;
pub mod plan;

/// The progress of a pending tool call. The decision of the person is not part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingToolCallState {
    Open,
    Decided,
    Expired,
    Superseded,
    Executing,
    Resolved,
}

impl PendingToolCallState {
    /// The word that the database stores.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Decided => "decided",
            Self::Expired => "expired",
            Self::Superseded => "superseded",
            Self::Executing => "executing",
            Self::Resolved => "resolved",
        }
    }

    /// Read a stored word. An unknown word gives `None`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "open" => Self::Open,
            "decided" => Self::Decided,
            "expired" => Self::Expired,
            "superseded" => Self::Superseded,
            "executing" => Self::Executing,
            "resolved" => Self::Resolved,
            _ => return None,
        })
    }
}

/// The decision of the approver. It is written once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Approve,
    Deny,
}

impl Decision {
    /// The word that the database stores.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Deny => "deny",
        }
    }

    /// Read a stored word. An unknown word gives `None`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "approve" => Some(Self::Approve),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }
}

/// How a resolved row ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionOutcome {
    Executed,
    Denied,
    Expired,
    Superseded,
    OutcomeUnknown,
    Refused,
    Abandoned,
}

impl ResolutionOutcome {
    /// The word that the database stores.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Executed => "executed",
            Self::Denied => "denied",
            Self::Expired => "expired",
            Self::Superseded => "superseded",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::Refused => "refused",
            Self::Abandoned => "abandoned",
        }
    }

    /// Read a stored word. An unknown word gives `None`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "executed" => Self::Executed,
            "denied" => Self::Denied,
            "expired" => Self::Expired,
            "superseded" => Self::Superseded,
            "outcome_unknown" => Self::OutcomeUnknown,
            "refused" => Self::Refused,
            "abandoned" => Self::Abandoned,
            _ => return None,
        })
    }
}

/// The SHA-256 hash of the canonical arguments of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArgsHash([u8; 32]);

impl ArgsHash {
    #[must_use]
    pub fn from_bytes(b: [u8; 32]) -> Self {
        Self(b)
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// 64 lowercase hex characters.
    #[must_use]
    pub fn to_hex(&self) -> String {
        use std::fmt::Write;
        self.0.iter().fold(String::with_capacity(64), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
    }

    /// Read 64 lowercase hex characters. Any other text gives `None`.
    #[must_use]
    pub fn from_hex(s: &str) -> Option<Self> {
        fn nibble(c: u8) -> Option<u8> {
            match c {
                b'0'..=b'9' => Some(c - b'0'),
                b'a'..=b'f' => Some(c - b'a' + 10),
                _ => None,
            }
        }
        let raw = s.as_bytes();
        if raw.len() != 64 {
            return None;
        }
        let mut out = [0u8; 32];
        for (byte, pair) in out.iter_mut().zip(raw.chunks(2)) {
            *byte = (nibble(pair[0])? << 4) | nibble(pair[1])?;
        }
        Some(Self(out))
    }
}

/// The progress of one row plus the one-time decision. No transition changes the decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallStatus {
    pub state: PendingToolCallState,
    pub decision: Option<Decision>,
    pub outcome: Option<ResolutionOutcome>,
}

impl CallStatus {
    /// A new row.
    #[must_use]
    pub fn open() -> Self {
        Self {
            state: PendingToolCallState::Open,
            decision: None,
            outcome: None,
        }
    }

    fn invalid(self, to: PendingToolCallState) -> DomainError {
        DomainError::InvalidTransition { from: self.state, to }
    }

    /// Open to Decided. This writes the decision once.
    pub fn decide(self, d: Decision) -> Result<Self, DomainError> {
        use PendingToolCallState::{Decided, Open};
        if self.state != Open || self.decision.is_some() {
            return Err(self.invalid(Decided));
        }
        Ok(Self {
            state: Decided,
            decision: Some(d),
            outcome: None,
        })
    }

    /// Open to Expired.
    pub fn expire(self) -> Result<Self, DomainError> {
        self.leave_open(PendingToolCallState::Expired)
    }

    /// Open to Superseded.
    pub fn supersede(self) -> Result<Self, DomainError> {
        self.leave_open(PendingToolCallState::Superseded)
    }

    fn leave_open(self, to: PendingToolCallState) -> Result<Self, DomainError> {
        if self.state == PendingToolCallState::Open {
            Ok(Self { state: to, ..self })
        } else {
            Err(self.invalid(to))
        }
    }

    /// Decided with Approve to Executing.
    pub fn start_executing(self) -> Result<Self, DomainError> {
        use PendingToolCallState::{Decided, Executing};
        if self.state == Decided && self.decision == Some(Decision::Approve) {
            Ok(Self { state: Executing, ..self })
        } else {
            Err(self.invalid(Executing))
        }
    }

    /// Executing, Decided with Deny, Expired or Superseded to Resolved.
    pub fn resolve(self, o: ResolutionOutcome) -> Result<Self, DomainError> {
        use PendingToolCallState::{Decided, Executing, Expired, Resolved, Superseded};
        let allowed = match self.state {
            Executing | Expired | Superseded => true,
            Decided => self.decision == Some(Decision::Deny),
            _ => false,
        };
        if allowed {
            Ok(Self {
                state: Resolved,
                outcome: Some(o),
                ..self
            })
        } else {
            Err(self.invalid(Resolved))
        }
    }

    /// Any state but Resolved to Resolved. The outcome must be Abandoned or Refused.
    pub fn abandon(self, o: ResolutionOutcome) -> Result<Self, DomainError> {
        use PendingToolCallState::Resolved;
        let outcome_ok = matches!(o, ResolutionOutcome::Abandoned | ResolutionOutcome::Refused);
        if self.state == Resolved || !outcome_ok {
            return Err(self.invalid(Resolved));
        }
        Ok(Self {
            state: Resolved,
            outcome: Some(o),
            ..self
        })
    }
}

/// A tool call that waits for a decision.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingToolCall {
    pub id: PendingCallId,
    pub inbox: InboxId,
    pub thread: ThreadId,
    pub run: RunId,
    pub deferral_id: DeferralId,
    pub call_id: CallId,
    pub tool: String,
    pub handoff_path: Vec<String>,
    pub prompt: String,
    pub display_args: String,
    pub display_truncated: bool,
    pub args_hash: ArgsHash,
    pub expires_at: Timestamp,
    pub status: CallStatus,
}
