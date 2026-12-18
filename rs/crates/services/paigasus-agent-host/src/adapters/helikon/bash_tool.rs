// SPDX-License-Identifier: Apache-2.0

//! The `Bash` tool of the agent host (SMA-925, spec §5.6).
//!
//! [`SandboxBashTool`] wraps the Helikon `BashTool` over the sandbox backend of one run. It has
//! the tier `Destructive`, so the permission policy decides each call. When the host has no
//! sandbox, `build_agent` gives the refused tool instead: it has the same name, schema and effect,
//! and every call answers [`SANDBOX_UNAVAILABLE`].

use std::sync::Arc;

use async_trait::async_trait;
use paigasus_agent_host_core::permission::RiskTier;
use paigasus_helikon::core::{ProviderToolType, Tool, ToolContext, ToolEffect, ToolError, ToolOutput};
use paigasus_helikon::tools::{BashTool, ExecOutput, ExecRequest, ExecutionBackend, Isolation, SandboxGuarantees};
use serde_json::Value;

use super::permissions::{RunCtx, TieredTool};
use super::refused_tool::RefusedTool;
use crate::adapters::sandbox::SandboxTooling;

/// The answer of a `Bash` call on a host that has no sandbox.
pub const SANDBOX_UNAVAILABLE: &str = "the sandbox is not available on this host";

/// The `Bash` tool of a run that has a sandbox.
pub struct SandboxBashTool {
    inner: BashTool<RunCtx>,
    description: Arc<str>,
}

impl SandboxBashTool {
    /// Build the tool over the backend of `tooling`. The description comes from `tooling`.
    #[must_use]
    pub fn new(tooling: &SandboxTooling) -> Self {
        Self {
            inner: BashTool::builder(Arc::clone(&tooling.backend)).build::<RunCtx>(),
            description: Arc::clone(&tooling.description),
        }
    }
}

impl TieredTool for SandboxBashTool {
    fn risk_tier(&self) -> RiskTier {
        RiskTier::Destructive
    }
}

#[async_trait]
impl Tool<RunCtx> for SandboxBashTool {
    fn name(&self) -> &str {
        Tool::<RunCtx>::name(&self.inner)
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn schema(&self) -> &Value {
        Tool::<RunCtx>::schema(&self.inner)
    }

    fn output_schema(&self) -> Option<&Value> {
        Tool::<RunCtx>::output_schema(&self.inner)
    }

    fn effect(&self) -> ToolEffect {
        Tool::<RunCtx>::effect(&self.inner)
    }

    fn provider_types(&self) -> &[ProviderToolType] {
        Tool::<RunCtx>::provider_types(&self.inner)
    }

    async fn invoke(&self, ctx: &ToolContext<RunCtx>, args: Value) -> Result<ToolOutput, ToolError> {
        self.inner.invoke(ctx, args).await
    }
}

/// The backend of the refused tool. It is never called: the refused tool answers before it.
/// It stays as defence in depth, so a wrong wiring still cannot run a command.
struct UnavailableBackend;

#[async_trait]
impl ExecutionBackend for UnavailableBackend {
    async fn run(&self, _req: ExecRequest) -> Result<ExecOutput, ToolError> {
        Err(ToolError::Denied {
            reason: SANDBOX_UNAVAILABLE.to_owned(),
        })
    }

    /// The most restrictive value of each axis that Helikon has. This backend runs nothing, so no
    /// command can reach the host, the network or a syscall. A weak value would put a false
    /// "no containment" text into the definition of a tool that cannot run a command.
    fn guarantees(&self) -> SandboxGuarantees {
        SandboxGuarantees::new(Isolation::Virtualized, Isolation::Virtualized, Isolation::Virtualized, "unavailable (nothing runs)")
    }
}

/// The refused `Bash` tool: the name, the schema and the effect of the Helikon `BashTool` over a
/// backend that is never called, and the message [`SANDBOX_UNAVAILABLE`].
#[must_use]
pub fn refused_bash() -> RefusedTool {
    let inner = BashTool::builder(Arc::new(UnavailableBackend)).build::<RunCtx>();
    RefusedTool::like::<RunCtx>(&inner, SANDBOX_UNAVAILABLE)
}

/// The refused `Bash` tool with its tier. The tier is `Destructive`, so the policy still decides
/// each call, and a denied call gets the policy answer, not the refusal text.
pub struct RefusedBash(RefusedTool);

impl RefusedBash {
    #[must_use]
    pub fn new() -> Self {
        Self(refused_bash())
    }
}

impl Default for RefusedBash {
    fn default() -> Self {
        Self::new()
    }
}

impl TieredTool for RefusedBash {
    fn risk_tier(&self) -> RiskTier {
        RiskTier::Destructive
    }
}

#[async_trait]
impl Tool<RunCtx> for RefusedBash {
    fn name(&self) -> &str {
        Tool::<RunCtx>::name(&self.0)
    }

    fn description(&self) -> &str {
        Tool::<RunCtx>::description(&self.0)
    }

    fn schema(&self) -> &Value {
        Tool::<RunCtx>::schema(&self.0)
    }

    fn output_schema(&self) -> Option<&Value> {
        Tool::<RunCtx>::output_schema(&self.0)
    }

    fn effect(&self) -> ToolEffect {
        Tool::<RunCtx>::effect(&self.0)
    }

    fn provider_types(&self) -> &[ProviderToolType] {
        Tool::<RunCtx>::provider_types(&self.0)
    }

    async fn invoke(&self, ctx: &ToolContext<RunCtx>, args: Value) -> Result<ToolOutput, ToolError> {
        Tool::<RunCtx>::invoke(&self.0, ctx, args).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;

    use paigasus_helikon::core::{CancellationToken, TracerHandle};
    use serde_json::json;

    use super::*;
    use crate::adapters::helikon::permissions::{ToolTiers, test_run_ctx};

    /// A backend that records each command and answers `hi`.
    struct Recorder {
        commands: Arc<StdMutex<Vec<String>>>,
    }

    #[async_trait]
    impl ExecutionBackend for Recorder {
        async fn run(&self, req: ExecRequest) -> Result<ExecOutput, ToolError> {
            self.commands.lock().expect("lock").push(req.command);
            Ok(ExecOutput::new("hi".to_owned(), String::new(), Some(0), false, false))
        }

        fn guarantees(&self) -> SandboxGuarantees {
            SandboxGuarantees::new(Isolation::OsKernel, Isolation::Proxied, Isolation::OsKernel, "stub")
        }
    }

    fn context() -> ToolContext<RunCtx> {
        ToolContext::new(Arc::new(test_run_ctx(Arc::new(ToolTiers::new()))), TracerHandle::default(), CancellationToken::new(), 0, 3)
    }

    #[tokio::test]
    async fn the_sandbox_bash_tool_is_destructive_and_delegates() {
        let commands = Arc::new(StdMutex::new(Vec::new()));
        let tooling = SandboxTooling {
            backend: Arc::new(Recorder { commands: commands.clone() }),
            description: Arc::from("the run description"),
        };
        let tool = SandboxBashTool::new(&tooling);
        assert_eq!(tool.risk_tier(), RiskTier::Destructive);
        assert_eq!(Tool::<RunCtx>::name(&tool), "Bash");
        assert_eq!(Tool::<RunCtx>::description(&tool), "the run description");
        let helikon = BashTool::builder(Arc::new(UnavailableBackend)).build::<RunCtx>();
        assert_eq!(
            serde_json::to_vec(Tool::<RunCtx>::schema(&tool)).expect("json"),
            serde_json::to_vec(Tool::<RunCtx>::schema(&helikon)).expect("json")
        );
        assert_eq!(Tool::<RunCtx>::effect(&tool), Tool::<RunCtx>::effect(&helikon));
        let out = Tool::<RunCtx>::invoke(&tool, &context(), json!({"command": "echo hi"})).await.expect("the call runs");
        assert_eq!(out.content["stdout"], json!("hi"));
        assert_eq!(out.content["exit_code"], json!(0));
        assert_eq!(*commands.lock().expect("lock"), vec!["echo hi".to_owned()]);
    }

    #[tokio::test]
    async fn the_refused_bash_answers_the_unavailable_text_and_runs_nothing() {
        let refused = RefusedBash::new();
        assert_eq!(refused.risk_tier(), RiskTier::Destructive);
        assert_eq!(Tool::<RunCtx>::name(&refused), "Bash");
        let helikon = BashTool::builder(Arc::new(UnavailableBackend)).build::<RunCtx>();
        assert_eq!(
            serde_json::to_vec(Tool::<RunCtx>::schema(&refused)).expect("json"),
            serde_json::to_vec(Tool::<RunCtx>::schema(&helikon)).expect("json")
        );
        assert_eq!(Tool::<RunCtx>::effect(&refused), Tool::<RunCtx>::effect(&helikon));
        let out = Tool::<RunCtx>::invoke(&refused, &context(), json!({"command": "echo hi"})).await.expect("the refusal is an Ok answer");
        assert_eq!(out.content, Value::String(SANDBOX_UNAVAILABLE.to_owned()));
        // The backend of the refused tool denies even when it is called by a wrong wiring.
        let err = UnavailableBackend.run(ExecRequest::new("echo hi")).await.expect_err("the backend denies");
        assert!(matches!(err, ToolError::Denied { ref reason } if reason == SANDBOX_UNAVAILABLE), "{err:?}");
    }
}
