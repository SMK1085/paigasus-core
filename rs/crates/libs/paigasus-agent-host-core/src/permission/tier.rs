// SPDX-License-Identifier: Apache-2.0

//! The risk tier of a tool (spec §5.1). This file is the one place that holds the tier wire
//! strings. The policy context and the decision record use them.

/// The risk tier of a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskTier {
    /// The tool reads data only.
    ReadOnly,
    /// The tool changes state inside the agent host only (the memory workspace, timers).
    InternalWrite,
    /// The tool changes state outside Paigasus (an email, a ticket, a repository).
    ExternalWrite,
    /// The tool deletes or overwrites data, or the change cannot be undone.
    Destructive,
}

impl RiskTier {
    /// All tiers, in order of risk.
    pub const ALL: [RiskTier; 4] = [Self::ReadOnly, Self::InternalWrite, Self::ExternalWrite, Self::Destructive];

    /// The wire string of the tier.
    #[must_use]
    pub fn as_wire(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::InternalWrite => "internal_write",
            Self::ExternalWrite => "external_write",
            Self::Destructive => "destructive",
        }
    }

    /// Parse a wire string. `None` for an unknown string.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_wire() == s)
    }

    /// True for `ExternalWrite` and `Destructive`. Only these tiers go to the screen.
    #[must_use]
    pub fn is_high_risk(self) -> bool {
        matches!(self, Self::ExternalWrite | Self::Destructive)
    }
}
