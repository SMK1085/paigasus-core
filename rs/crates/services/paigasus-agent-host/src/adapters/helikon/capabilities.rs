// SPDX-License-Identifier: Apache-2.0

//! What this host can run (SMA-852 spec §6.2, §6.7): the models of the registry and the tools
//! that `build_agent` maps.

use std::sync::Arc;

use paigasus_agent_host_core::context::ModelLimits;
use paigasus_agent_host_core::ports::RunCapabilities;
use paigasus_agent_host_core::timer::TimerToolName;

use super::model_registry::ModelRegistry;
use super::{BASH_TOOL_NAME, MEMORY_TOOL_NAME, SEND_MESSAGE_TOOL_NAME};

/// The tool names that an agent can list. `build_agent` maps each one to a tool.
pub const KNOWN_TOOLS: &[&str] = &[
    MEMORY_TOOL_NAME,
    SEND_MESSAGE_TOOL_NAME,
    BASH_TOOL_NAME,
    TimerToolName::ScheduleFollowUp.as_str(),
    TimerToolName::CreateSchedule.as_str(),
    TimerToolName::ListTimers.as_str(),
    TimerToolName::CancelTimer.as_str(),
];

/// The `RunCapabilities` adapter over the model registry and [`KNOWN_TOOLS`].
pub struct HelikonCapabilities {
    models: Arc<ModelRegistry>,
}

impl HelikonCapabilities {
    #[must_use]
    pub fn new(models: Arc<ModelRegistry>) -> Self {
        Self { models }
    }
}

impl RunCapabilities for HelikonCapabilities {
    fn has_model(&self, model: &str) -> bool {
        self.models.model(model).is_some()
    }

    fn has_tool(&self, tool: &str) -> bool {
        KNOWN_TOOLS.contains(&tool)
    }

    /// The ids of the models, sorted.
    fn model_ids(&self) -> Vec<String> {
        self.models.ids()
    }

    /// [`KNOWN_TOOLS`], in its order.
    fn tool_names(&self) -> Vec<String> {
        KNOWN_TOOLS.iter().map(|tool| (*tool).to_owned()).collect()
    }

    fn model_limits(&self, model: &str) -> Option<ModelLimits> {
        self.models.limits(model)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::helikon::model_registry::SharedModel;
    use crate::adapters::helikon::scripted::ScriptedModel;

    fn capabilities(ids: &[&str]) -> HelikonCapabilities {
        let mut models = ModelRegistry::default();
        for id in ids {
            models.register(*id, SharedModel::new(ScriptedModel::new(vec![])));
        }
        HelikonCapabilities::new(Arc::new(models))
    }

    #[test]
    fn has_model_is_true_only_for_a_registered_id() {
        let caps = capabilities(&["m1"]);
        assert!(caps.has_model("m1"));
        assert!(!caps.has_model("m2"));
        assert!(!caps.has_model(""));
    }

    #[test]
    fn has_tool_knows_the_mapped_tools() {
        let caps = capabilities(&[]);
        assert!(caps.has_tool("memory"));
        assert!(!caps.has_tool("shell"));
        assert!(!caps.has_tool("Memory"));
        assert!(caps.has_tool("Bash"));
        assert!(!caps.has_tool("bash"));
        for name in ["schedule_follow_up", "create_schedule", "list_timers", "cancel_timer"] {
            assert!(caps.has_tool(name), "{name}");
        }
    }

    #[test]
    fn tool_names_are_the_known_tools_in_order() {
        assert_eq!(
            capabilities(&[]).tool_names(),
            ["memory", "send_message", "Bash", "schedule_follow_up", "create_schedule", "list_timers", "cancel_timer"]
        );
    }

    #[test]
    fn model_limits_come_from_the_registry() {
        let limits = ModelLimits {
            max_output_tokens: 512,
            context_window_tokens: 8192,
        };
        let mut models = ModelRegistry::default();
        models.register_with_limits("m", SharedModel::new(ScriptedModel::new(vec![])), limits);
        models.register("plain", SharedModel::new(ScriptedModel::new(vec![])));
        let caps = HelikonCapabilities::new(Arc::new(models));
        assert_eq!(caps.model_limits("m"), Some(limits));
        assert_eq!(caps.model_limits("plain"), None);
        assert_eq!(caps.model_limits("unknown"), None);
    }

    #[test]
    fn model_ids_are_sorted() {
        let caps = capabilities(&["zeta", "alpha", "mid"]);
        assert_eq!(caps.model_ids(), ["alpha", "mid", "zeta"]);
        assert!(capabilities(&[]).model_ids().is_empty());
    }
}
