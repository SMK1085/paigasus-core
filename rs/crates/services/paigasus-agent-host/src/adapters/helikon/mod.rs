// SPDX-License-Identifier: Apache-2.0

//! The Helikon adapter: the only place where the agent host meets the agent runtime.

pub mod cache;
pub mod capabilities;
pub mod classify;
pub mod context_metrics;
pub mod gateway_model;
pub mod memory_tool;
pub mod model_registry;
pub mod runner;
pub mod scripted;
pub mod session;
pub mod timer_tools;

use std::sync::Arc;

use paigasus_agent_host_core::agent::AgentDefinition;
use paigasus_agent_host_core::memory::MemoryWorkspace;
use paigasus_helikon::core::{LlmAgent, ModelSettings};
use tokio::sync::Mutex;

use self::memory_tool::MemoryTool;
use self::model_registry::SharedModel;

/// The tool name that gives an agent the `memory` tool. The core crate owns the value.
pub use paigasus_agent_host_core::memory::MEMORY_TOOL_NAME;

/// Build the Helikon agent for a stored agent definition.
///
/// The name and the instructions come from the definition: the system role carries only the
/// instructions (spec §6.4). The agent gets the `memory` tool over `ws` only when its tool names
/// hold `memory`. No other tool name is mapped (timers are out of scope, spec N4). The caller
/// resolves `model_id` through the model registry. With `Some(n)`, the model settings carry
/// `max_output_tokens = n`; the provider sends it as `max_tokens`. The model settings also carry
/// the cache hint of the context policy of the agent: `history_len` is the number of projected
/// items of the stored history that the request holds (see [`cache::cache_hint`]).
pub fn build_agent(def: &AgentDefinition, model: SharedModel, max_output_tokens: Option<u32>, history_len: usize, ws: Arc<Mutex<MemoryWorkspace>>) -> LlmAgent<(), SharedModel, String> {
    let mut settings = ModelSettings::default();
    settings.max_output_tokens = max_output_tokens;
    settings.cache = cache::cache_hint(def.context.prompt_cache, !def.instructions.is_empty(), history_len);
    let builder = LlmAgent::builder::<()>()
        .name(def.name.clone())
        .model(model)
        .instructions(def.instructions.clone())
        .model_settings(settings);
    let builder = if def.tool_names.iter().any(|t| t == MEMORY_TOOL_NAME) {
        builder.tool(MemoryTool::new(ws))
    } else {
        builder
    };
    builder.build()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use paigasus_agent_host_core::agent::AgentDefinition;
    use paigasus_agent_host_core::context::{ContextPolicy, PromptCache};
    use paigasus_agent_host_core::ids::AgentId;
    use paigasus_agent_host_core::memory::conformance::fresh_scope;
    use paigasus_agent_host_core::memory::fake::InMemoryMemoryStore;
    use paigasus_agent_host_core::memory::{MemoryCaps, MemoryWorkspace};
    use paigasus_helikon::core::{Agent, CancellationToken, HookRegistry, MemorySession, RunContext, TracerHandle};
    use tokio::sync::Mutex;

    use super::build_agent;
    use super::cache::cache_hint;
    use super::model_registry::SharedModel;
    use super::scripted::ScriptedModel;

    fn def(tool_names: &[&str]) -> AgentDefinition {
        let id = AgentId::parse("prn:pgs:agents::00000000-0000-0000-0000-000000000001:agent/00000000-0000-0000-0000-000000000002").expect("the PRN is canonical");
        AgentDefinition {
            id,
            name: "triage".to_owned(),
            model_id: "m".to_owned(),
            instructions: "Be brief.".to_owned(),
            tool_names: tool_names.iter().map(|t| (*t).to_owned()).collect(),
            context: ContextPolicy::default(),
        }
    }

    fn workspace() -> Arc<Mutex<MemoryWorkspace>> {
        Arc::new(Mutex::new(MemoryWorkspace::new(Arc::new(InMemoryMemoryStore::default()), fresh_scope(), MemoryCaps::default())))
    }

    fn model() -> SharedModel {
        SharedModel::new(ScriptedModel::new(vec![]))
    }

    #[test]
    fn build_agent_maps_the_name_and_the_instructions() {
        let agent = build_agent(&def(&["t"]), model(), None, 0, workspace());
        assert_eq!(Agent::name(&agent), "triage");
        let ctx = RunContext::<()>::new(Arc::new(()), Arc::new(MemorySession::new()), HookRegistry::new(), TracerHandle::default(), CancellationToken::new());
        assert_eq!(agent.instructions.render(&ctx), "Be brief.");
        assert!(agent.tools.is_empty(), "an unknown tool name maps to no tool");
    }

    #[test]
    fn build_agent_sets_the_output_limit() {
        let agent = build_agent(&def(&[]), model(), Some(512), 0, workspace());
        assert_eq!(agent.model_settings.max_output_tokens, Some(512));
        let agent = build_agent(&def(&[]), model(), None, 0, workspace());
        assert_eq!(agent.model_settings.max_output_tokens, None);
    }

    #[test]
    fn build_agent_sets_the_cache_hint_of_the_policy() {
        let mut d = def(&[]);
        d.context.prompt_cache = PromptCache::OneHour;
        let agent = build_agent(&d, model(), None, 2, workspace());
        assert_eq!(agent.model_settings.cache, cache_hint(PromptCache::OneHour, true, 2));
        assert_eq!(agent.model_settings.cache.and_then(|h| h.breakpoints.after_message), Some(2));
    }

    #[test]
    fn build_agent_sets_no_hint_for_off() {
        let mut d = def(&[]);
        d.context.prompt_cache = PromptCache::Off;
        let agent = build_agent(&d, model(), None, 2, workspace());
        assert!(agent.model_settings.cache.is_none());
    }

    #[test]
    fn the_memory_tool_name_adds_the_memory_tool() {
        let agent = build_agent(&def(&["memory"]), model(), None, 0, workspace());
        let names: Vec<&str> = agent.tools.iter().map(|t| t.name()).collect();
        assert_eq!(names, ["memory"]);
    }
}
