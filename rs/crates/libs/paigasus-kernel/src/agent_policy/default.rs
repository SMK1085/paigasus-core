// SPDX-License-Identifier: Apache-2.0
//! The default agent policy text (spec § 5.3). It applies when an org has no agent set.

/// The default agent policy set. IAM and the agent host use this one text.
pub const DEFAULT_AGENT_POLICY: &str = r#"@id("default-invoke")
permit(principal, action == Pgs::Agents::Action::"InvokeTool", resource)
when { ["read_only", "internal_write", "external_write"].contains(context.tool_risk) };

@id("default-unattended")
permit(principal, action == Pgs::Agents::Action::"InvokeToolUnattended", resource)
when { ["read_only", "internal_write"].contains(context.tool_risk) };

@id("default-unattended-send-message")
permit(principal, action == Pgs::Agents::Action::"InvokeToolUnattended", resource)
when { context.tool == "send_message" && context.tool_risk == "external_write" };

@id("default-detector-block")
forbid(principal, action == Pgs::Agents::Action::"InvokeTool", resource)
when { context.max_severity >= 3 };
"#;
