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
/// The text for a Defer when the run cannot defer: approvals are not configured.
pub const APPROVAL_NEEDED: &str = "this call needs a human approval, and approval is not available yet";
/// The text for a Defer when the inbox principal is not a user.
pub const APPROVAL_NO_APPROVER: &str = "no approver available: the inbox principal cannot sign in";
/// The text for a Defer when a number in the arguments does not survive an `f64` round trip.
pub const APPROVAL_UNHASHABLE: &str = "this call cannot wait for an approval: an argument holds a number that the host cannot check";
/// The text for a Defer when the principal has no enabled delivery channel.
pub const APPROVAL_NO_CHANNEL: &str = "this call needs a human approval, and the principal has no delivery channel";
/// The text for a Defer when the inbox has too many open approval requests.
pub const APPROVAL_LIMIT: &str = "this call needs a human approval, and the inbox has too many open approval requests";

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
    /// A Defer, and a Deny because approvals are not configured.
    pub const APPROVAL_NEEDED: &str = "approval_needed";
    /// A Deny because the inbox principal is not a user.
    pub const APPROVAL_NO_APPROVER: &str = "approval_no_approver";
    /// A Deny because the arguments cannot be hashed.
    pub const APPROVAL_UNHASHABLE: &str = "approval_unhashable";
    /// A Deny because the principal has no delivery channel.
    pub const APPROVAL_NO_CHANNEL: &str = "approval_no_channel";
    /// A Deny because the inbox has too many open approval requests.
    pub const APPROVAL_LIMIT: &str = "approval_limit";
    /// The Allow of an approved call on the re-check.
    pub const APPROVAL: &str = "approval";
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The deny texts and the codes of the deferral preconditions, byte for byte.
    #[test]
    fn the_approval_texts_are_fixed() {
        assert_eq!(APPROVAL_NEEDED, "this call needs a human approval, and approval is not available yet");
        assert_eq!(APPROVAL_NO_APPROVER, "no approver available: the inbox principal cannot sign in");
        assert_eq!(APPROVAL_UNHASHABLE, "this call cannot wait for an approval: an argument holds a number that the host cannot check");
        assert_eq!(APPROVAL_NO_CHANNEL, "this call needs a human approval, and the principal has no delivery channel");
        assert_eq!(APPROVAL_LIMIT, "this call needs a human approval, and the inbox has too many open approval requests");
        assert_eq!(code::APPROVAL_NEEDED, "approval_needed");
        assert_eq!(code::APPROVAL_NO_APPROVER, "approval_no_approver");
        assert_eq!(code::APPROVAL_UNHASHABLE, "approval_unhashable");
        assert_eq!(code::APPROVAL_NO_CHANNEL, "approval_no_channel");
        assert_eq!(code::APPROVAL_LIMIT, "approval_limit");
        assert_eq!(code::APPROVAL, "approval");
    }
}
