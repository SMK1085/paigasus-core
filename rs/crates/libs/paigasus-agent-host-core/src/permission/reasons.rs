// SPDX-License-Identifier: Apache-2.0

//! The fixed deny texts (spec §5.7, A5) and the reason codes of the decision record.
//!
//! A deny text never contains a policy id, a detector name, a judge text or a finding detail.

/// The text when the agent does not have the tool.
pub const TOOL_NOT_AVAILABLE: &str = "this tool is not available";
/// The text for a failure of the decision path.
pub const CHECK_FAILED: &str = "the permission check failed";
/// The text when `InvokeTool` denies and no finding is at or above `high`.
pub const POLICY_DENIED: &str = "the tool-call policy of your organization does not permit this call";
/// The text for a finding at or above `high` with no table row.
pub const UNSAFE_CALL: &str = "the call looks unsafe; try a different way";
/// The text for a Defer. SMA-795 changes this path.
pub const APPROVAL_NEEDED: &str = "this call needs a human approval, and approval is not available yet";

/// The reason codes of the decision record: the row of the deny-reason table, not the text.
pub mod code {
    /// An Allow has no reason.
    pub const ALLOW: &str = "";
    /// A finding with a table row.
    pub const FINDING: &str = "finding";
    /// A finding with no table row.
    pub const FINDING_UNKNOWN: &str = "finding_unknown";
    /// `InvokeTool` denies, with no such finding.
    pub const POLICY: &str = "policy";
    /// The agent does not have the tool.
    pub const TOOL_UNAVAILABLE: &str = "tool_unavailable";
    /// A failure of the decision path.
    pub const CHECK_FAILED: &str = "check_failed";
    /// A Defer.
    pub const APPROVAL_NEEDED: &str = "approval_needed";
}

/// The table text for a finding kind. `None` if the kind has no row.
#[must_use]
pub(crate) fn finding_text(kind: &str) -> Option<&'static str> {
    match kind {
        "secret_in_args" => Some("the arguments seem to contain a secret; remove it and try again"),
        "injection_markers" => Some("the arguments seem to contain instructions for the model; remove them and try again"),
        "invalid_args" => Some("the arguments do not match the tool schema; fix them and try again"),
        "undeclared_tool" => Some(TOOL_NOT_AVAILABLE),
        _ => None,
    }
}

/// The deny text for a finding kind. An unknown kind gives [`UNSAFE_CALL`].
#[must_use]
pub fn deny_reason_for_finding(kind: &str) -> &'static str {
    finding_text(kind).unwrap_or(UNSAFE_CALL)
}
