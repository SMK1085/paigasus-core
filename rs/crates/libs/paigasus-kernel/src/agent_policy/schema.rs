// SPDX-License-Identifier: Apache-2.0
//! The Cedar schema of the agent policy set (spec § 5.2).

/// The revision of the agent schema. It changes only when a context attribute is added.
pub const AGENT_SCHEMA_REVISION: u32 = 1;

/// The agent schema. The two empty `Pgs::Iam` entities give the actions their principal and
/// resource types. The agent host never loads the IAM schema.
pub const AGENT_SCHEMA_SRC: &str = r#"namespace Pgs::Iam {
  entity Principal;
  entity Organization;
}

namespace Pgs::Agents {
  type SessionInfo = { thread: String, turn: Long };
  action InvokeTool, InvokeToolUnattended appliesTo {
    principal: [Pgs::Iam::Principal],
    resource: [Pgs::Iam::Organization],
    context: {
      tool: String,
      tool_risk: String,
      agent: String,
      findings: Set<String>,
      max_severity: Long,
      screened: Bool,
      session: SessionInfo,
    }
  };
}
"#;

/// The entity type of the resource: the org of the agent.
pub(crate) const ORG_TYPE: &str = "Pgs::Iam::Organization";
/// The entity type of the action.
pub(crate) const ACTION_TYPE: &str = "Pgs::Agents::Action";
/// The id of the `InvokeTool` action.
pub(crate) const INVOKE: &str = "InvokeTool";
/// The id of the `InvokeToolUnattended` action.
pub(crate) const INVOKE_UNATTENDED: &str = "InvokeToolUnattended";
