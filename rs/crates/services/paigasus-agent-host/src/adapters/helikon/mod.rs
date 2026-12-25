// SPDX-License-Identifier: Apache-2.0

//! The Helikon adapter: the only place where the agent host meets the agent runtime.

pub mod bash_tool;
pub mod cache;
pub mod call_recorder;
pub mod capabilities;
pub mod classify;
pub mod context_metrics;
pub mod gateway_model;
pub mod memory_tool;
pub mod model_catalog;
pub mod model_registry;
pub mod permissions;
pub mod refused_tool;
pub mod resume;
pub mod runner;
pub mod scripted;
pub mod send_message_tool;
pub mod session;
pub mod summarizer;
pub mod timer_tools;

use std::sync::Arc;

use paigasus_agent_host_core::agent::AgentDefinition;
use paigasus_agent_host_core::compaction::FLUSH_REFUSAL;
use paigasus_agent_host_core::memory::MemoryWorkspace;
use paigasus_agent_host_core::outbox::workspace::{OutboxWorkspace, SEND_MESSAGE_TOOL_NAME};
use paigasus_agent_host_core::timer::{TimerToolName, TimerWorkspace};
use paigasus_helikon::core::{LlmAgent, ModelSettings, Tool};
use tokio::sync::Mutex;

use self::bash_tool::{RefusedBash, SandboxBashTool};
use self::memory_tool::MemoryTool;
use self::model_registry::SharedModel;
use self::permissions::{DuplicateTool, RunCtx, TieredTool, ToolEntry, ToolTiers};
use self::refused_tool::RefusedTool;
use self::send_message_tool::SendMessageTool;
use self::timer_tools::TimerTool;
use crate::adapters::sandbox::SandboxTooling;

pub use crate::application::sandbox::BASH_TOOL_NAME;
/// The tool name that gives an agent the `memory` tool. The core crate owns the value.
pub use paigasus_agent_host_core::memory::MEMORY_TOOL_NAME;

/// The agent of a run and the tiers of its tools.
pub type BuiltAgent = (LlmAgent<RunCtx, SharedModel, String>, Arc<ToolTiers>);

/// Add one tool to the tool list and its tier to the map. A second tool with the same name is
/// refused.
fn add<T: Tool<RunCtx> + TieredTool + 'static>(tools: &mut Vec<Arc<dyn Tool<RunCtx>>>, tiers: &mut ToolTiers, tool: T) -> Result<(), DuplicateTool> {
    let name = Tool::<RunCtx>::name(&tool).to_owned();
    if tiers.contains_key(&name) {
        return Err(DuplicateTool(name));
    }
    let entry = ToolEntry {
        tier: tool.risk_tier(),
        schema: Arc::new(Tool::<RunCtx>::schema(&tool).clone()),
    };
    tiers.insert(name, entry);
    tools.push(Arc::new(tool));
    Ok(())
}

/// Build the Helikon agent for a stored agent definition, and the tiers of its tools.
///
/// The name and the instructions come from the definition: the system role carries only the
/// instructions (spec §6.4). Each tool name of the definition maps to one tool, in the order of
/// the definition: `memory` gives the `memory` tool over `ws`, and `send_message` gives the
/// `send_message` tool over `outbox`, and `Bash` gives the sandbox tool over `sandbox`, or the
/// refused tool when `sandbox` is `None`. Each timer tool name (`schedule_follow_up`,
/// `create_schedule`, `list_timers`, `cancel_timer`) gives that timer tool over `timers`; the
/// timer tools of one agent share the one workspace. With the `test-model` feature,
/// `test_external_write` gives the test tool of `adapters::test_model`. No other tool name is
/// mapped. The caller resolves `model_id` through the model
/// registry. With `Some(n)`, the model settings carry `max_output_tokens = n`; the provider sends
/// it as `max_tokens`. The model settings also carry the cache hint of the context policy of the
/// agent: `history_len` is the number of projected items of the stored history that the request
/// holds (see [`cache::cache_hint`]).
///
/// # Errors
///
/// [`DuplicateTool`] when two tool names of the definition map to tools with one name.
#[expect(clippy::too_many_arguments, reason = "the run gives one workspace for each kind of tool")]
pub fn build_agent(
    def: &AgentDefinition,
    model: SharedModel,
    max_output_tokens: Option<u32>,
    history_len: usize,
    ws: Arc<Mutex<MemoryWorkspace>>,
    outbox: Arc<Mutex<OutboxWorkspace>>,
    timers: Arc<Mutex<TimerWorkspace>>,
    sandbox: Option<&SandboxTooling>,
) -> Result<BuiltAgent, DuplicateTool> {
    let mut settings = ModelSettings::default();
    settings.max_output_tokens = max_output_tokens;
    settings.cache = cache::cache_hint(def.context.prompt_cache, !def.instructions.is_empty(), history_len);
    let mut tools: Vec<Arc<dyn Tool<RunCtx>>> = Vec::new();
    let mut tiers = ToolTiers::new();
    for name in &def.tool_names {
        match name.as_str() {
            MEMORY_TOOL_NAME => add(&mut tools, &mut tiers, MemoryTool::new(Arc::clone(&ws)))?,
            SEND_MESSAGE_TOOL_NAME => add(&mut tools, &mut tiers, SendMessageTool::new(Arc::clone(&outbox)))?,
            BASH_TOOL_NAME => match sandbox {
                Some(tooling) => add(&mut tools, &mut tiers, SandboxBashTool::new(tooling))?,
                None => add(&mut tools, &mut tiers, RefusedBash::new())?,
            },
            n if n == TimerToolName::ScheduleFollowUp.as_str() => add(&mut tools, &mut tiers, TimerTool::new(TimerToolName::ScheduleFollowUp, Arc::clone(&timers)))?,
            n if n == TimerToolName::CreateSchedule.as_str() => add(&mut tools, &mut tiers, TimerTool::new(TimerToolName::CreateSchedule, Arc::clone(&timers)))?,
            n if n == TimerToolName::ListTimers.as_str() => add(&mut tools, &mut tiers, TimerTool::new(TimerToolName::ListTimers, Arc::clone(&timers)))?,
            n if n == TimerToolName::CancelTimer.as_str() => add(&mut tools, &mut tiers, TimerTool::new(TimerToolName::CancelTimer, Arc::clone(&timers)))?,
            #[cfg(feature = "test-model")]
            crate::adapters::test_model::TEST_EXTERNAL_TOOL_NAME => add(&mut tools, &mut tiers, crate::adapters::test_model::TestExternalTool)?,
            _ => {}
        }
    }
    let mut agent = LlmAgent::builder::<RunCtx>()
        .name(def.name.clone())
        .model(model)
        .instructions(def.instructions.clone())
        .model_settings(settings)
        .build();
    agent.tools = tools;
    Ok((agent, Arc::new(tiers)))
}

/// Keep the `memory` tool and replace every other tool by a [`RefusedTool`] with the same
/// definition, in the same order. The flush request then has the same tool array as the run
/// request, so the cache of the tools stays valid, and no other tool can run in the flush turn.
#[must_use]
pub fn refuse_all_but_memory<Ctx: Send + Sync + 'static>(tools: Vec<Arc<dyn Tool<Ctx>>>) -> Vec<Arc<dyn Tool<Ctx>>> {
    tools
        .into_iter()
        .map(|tool| {
            if tool.name() == MEMORY_TOOL_NAME {
                tool
            } else {
                Arc::new(RefusedTool::like(tool.as_ref(), FLUSH_REFUSAL)) as Arc<dyn Tool<Ctx>>
            }
        })
        .collect()
}

/// The agent of the flush turn: [`build_agent`] with every tool but `memory` refused. The model
/// settings, with the cache hint, are those of the run, for the same `history_len`. The caller
/// passes the length of the stored history that the flush turn reads, which includes the last run.
///
/// The timer tools of the definition are built over [`TimerWorkspace::closed`], so the tool array
/// is that of the run (spec D10 of SMA-790), and each stub replaces a timer tool that refuses
/// every call.
///
/// The tier map holds the `memory` entry only (T15-2). A call to a refused name then gets the
/// local Deny "this tool is not available" and a record, so a high-risk stub is never screened.
/// The `RefusedTool` stubs stay for the bytes of the tool array, as a second barrier.
///
/// # Errors
///
/// [`DuplicateTool`], as for [`build_agent`].
pub fn build_flush_agent(def: &AgentDefinition, model: SharedModel, max_output_tokens: Option<u32>, history_len: usize, ws: Arc<Mutex<MemoryWorkspace>>) -> Result<BuiltAgent, DuplicateTool> {
    // A closed outbox: even a `send_message` stub that ran would queue nothing.
    let outbox = Arc::new(Mutex::new(OutboxWorkspace::closed()));
    // A closed timer workspace: even a timer stub that ran would change no timer.
    let timers = Arc::new(Mutex::new(TimerWorkspace::closed()));
    let (mut agent, tiers) = build_agent(def, model, max_output_tokens, history_len, ws, outbox, timers, None)?;
    agent.tools = refuse_all_but_memory(agent.tools);
    let memory_only: ToolTiers = tiers
        .iter()
        .filter(|(name, _)| name.as_str() == MEMORY_TOOL_NAME)
        .map(|(name, entry)| (name.clone(), entry.clone()))
        .collect();
    Ok((agent, Arc::new(memory_only)))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use paigasus_agent_host_core::agent::AgentDefinition;
    use paigasus_agent_host_core::context::{ContextPolicy, PromptCache};
    use paigasus_agent_host_core::ids::AgentId;
    use paigasus_agent_host_core::memory::conformance::fresh_scope;
    use paigasus_agent_host_core::memory::fake::InMemoryMemoryStore;
    use paigasus_agent_host_core::memory::{MemoryCaps, MemoryWorkspace};
    use paigasus_helikon::core::{Agent, CancellationToken, HookRegistry, MemorySession, ProviderToolType, RunContext, Tool, ToolContext, ToolDef, ToolError, ToolOutput, TracerHandle};
    use serde_json::{Value, json};
    use tokio::sync::Mutex;

    use paigasus_agent_host_core::outbox::workspace::OutboxWorkspace;
    use paigasus_agent_host_core::permission::RiskTier;
    use paigasus_agent_host_core::timer::TimerWorkspace;
    use paigasus_agent_host_core::timer::fake::SeqIds;

    use super::cache::cache_hint;
    use super::capabilities::KNOWN_TOOLS;
    use super::model_registry::SharedModel;
    use super::permissions::{RunCtx, ToolTiers, test_run_ctx};
    use super::scripted::ScriptedModel;
    use super::{build_agent, build_flush_agent, refuse_all_but_memory};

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

    fn outbox() -> Arc<Mutex<OutboxWorkspace>> {
        Arc::new(Mutex::new(OutboxWorkspace::new(5, true, Arc::new(SeqIds::default()))))
    }

    fn timers() -> Arc<Mutex<TimerWorkspace>> {
        Arc::new(Mutex::new(TimerWorkspace::closed()))
    }

    const TIMER_TOOLS: [&str; 4] = ["schedule_follow_up", "create_schedule", "list_timers", "cancel_timer"];

    /// Check one node of a strict schema and every node under it.
    fn assert_strict(node: &serde_json::Value, path: &str) {
        // The keywords that the host tools use and that OpenAI strict mode accepts. A new keyword
        // fails here: check it against the OpenAI rules for strict schemas before you add it.
        // Live check (2026-12-25): a non-streamed Chat Completions call to `gpt-4.1-mini` took the
        // schemas of all host tools with `strict: true`, with the root `$schema` and `title` keys.
        // Other models, streams and `openai_compatible` servers are not checked.
        const ACCEPTED: [&str; 11] = [
            "$schema",
            "title",
            "description",
            "type",
            "properties",
            "required",
            "additionalProperties",
            "items",
            "enum",
            "minItems",
            "maxItems",
        ];
        let map = node.as_object().unwrap_or_else(|| panic!("{path}: a schema is an object: {node}"));
        for key in map.keys() {
            assert!(ACCEPTED.contains(&key.as_str()), "{path}: strict mode does not accept or has not checked `{key}`");
        }
        if map.get("type").and_then(|t| t.as_str()) == Some("object") || map.contains_key("properties") {
            assert_eq!(map.get("type").and_then(|t| t.as_str()), Some("object"), "{path}: an object schema has the type object");
            assert_eq!(map.get("additionalProperties"), Some(&json!(false)), "{path}");
            let mut properties: Vec<&str> = map.get("properties").and_then(|p| p.as_object()).map(|p| p.keys().map(String::as_str).collect()).unwrap_or_default();
            let mut required: Vec<&str> = map
                .get("required")
                .and_then(|r| r.as_array())
                .map(|r| r.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();
            properties.sort_unstable();
            required.sort_unstable();
            assert_eq!(required, properties, "{path}: every property is required");
        }
        for (name, child) in map.get("properties").and_then(|p| p.as_object()).into_iter().flatten() {
            assert_strict(child, &format!("{path}.{name}"));
        }
        if let Some(items) = map.get("items") {
            assert_strict(items, &format!("{path}[]"));
        }
    }

    /// Whether a model can send `null` for the value of this schema.
    fn permits_null(node: &serde_json::Value) -> bool {
        let type_has_null = node["type"] == "null" || node["type"].as_array().is_some_and(|t| t.contains(&json!("null")));
        let enum_has_null = node.get("enum").is_none_or(|e| e.as_array().is_some_and(|e| e.contains(&serde_json::Value::Null)));
        (type_has_null && enum_has_null) || node["anyOf"].as_array().is_some_and(|branches| branches.iter().any(permits_null))
    }

    /// Add to `found` the path of each property that `original` does not require and that does
    /// not permit `null` in `strict`.
    fn optional_without_null(original: &serde_json::Value, strict: &serde_json::Value, path: &str, found: &mut Vec<String>) {
        let required = original["required"].as_array().cloned().unwrap_or_default();
        for (name, child) in original["properties"].as_object().into_iter().flatten() {
            let child_path = format!("{path}.{name}");
            let converted = &strict["properties"][name];
            if !required.contains(&json!(name)) && !permits_null(converted) {
                found.push(child_path.clone());
            }
            optional_without_null(child, converted, &child_path, found);
        }
        if original.get("items").is_some() {
            optional_without_null(&original["items"], &strict["items"], &format!("{path}[]"), found);
        }
    }

    /// The OpenAI provider sends every tool with `strict: true` and the schema of
    /// `schema::strict` (spec § 5.4.4). Each host tool schema must pass the strict rules after that
    /// conversion. `strict: true` in a request body proves nothing about the schema.
    ///
    /// The conversion requires every property. So a property that the tool does not require must
    /// permit `null`, or a model cannot leave it out.
    #[test]
    fn every_host_tool_schema_passes_the_strict_rules() {
        let (_, tiers) = build_agent(&def(KNOWN_TOOLS), model(), None, 0, workspace(), outbox(), timers(), None).expect("the tools have distinct names");
        assert_eq!(tiers.len(), KNOWN_TOOLS.len(), "every known tool is checked");
        let mut not_nullable = Vec::new();
        for name in KNOWN_TOOLS {
            let strict = paigasus_helikon::schema::strict(&tiers[*name].schema);
            assert_eq!(strict["type"], "object", "{name}: the root of a strict schema is an object");
            assert_strict(&strict, name);
            optional_without_null(&tiers[*name].schema, &strict, name, &mut not_nullable);
        }
        assert_eq!(not_nullable, Vec::<String>::new(), "these optional arguments do not permit null");
    }

    #[test]
    fn build_agent_registers_the_listed_timer_tools_in_order() {
        let (agent, tiers) = build_agent(&def(&["cancel_timer", "list_timers"]), model(), None, 0, workspace(), outbox(), timers(), None).expect("the tools have distinct names");
        let names: Vec<&str> = agent.tools.iter().map(|t| t.name()).collect();
        assert_eq!(names, ["cancel_timer", "list_timers"]);
        assert_eq!(tiers["cancel_timer"].tier, RiskTier::InternalWrite);
        assert_eq!(tiers["list_timers"].tier, RiskTier::ReadOnly);
        let all = build_agent(&def(&TIMER_TOOLS), model(), None, 0, workspace(), outbox(), timers(), None)
            .expect("the tools have distinct names")
            .0;
        let names: Vec<&str> = all.tools.iter().map(|t| t.name()).collect();
        assert_eq!(names, TIMER_TOOLS);
    }

    #[test]
    fn a_run_without_timer_tools_has_none() {
        let (agent, tiers) = build_agent(&def(&["memory", "send_message"]), model(), None, 0, workspace(), outbox(), timers(), None).expect("the tools have distinct names");
        assert!(agent.tools.iter().all(|t| !TIMER_TOOLS.contains(&t.name())));
        assert!(TIMER_TOOLS.iter().all(|n| !tiers.contains_key(*n)));
    }

    #[tokio::test]
    async fn the_flush_agent_keeps_the_timer_tools_and_refuses_them() {
        let d = def(&["memory", "schedule_follow_up", "create_schedule", "list_timers", "cancel_timer"]);
        let run = build_agent(&d, model(), None, 1, workspace(), outbox(), timers(), None).expect("the tools have distinct names").0;
        let (flush, tiers) = build_flush_agent(&d, model(), None, 1, workspace()).expect("the tools have distinct names");
        assert_eq!(
            serde_json::to_vec(&defs(&run.tools)).expect("json"),
            serde_json::to_vec(&defs(&flush.tools)).expect("json"),
            "the tool array bytes are equal"
        );
        let list = flush.tools.iter().find(|t| t.name() == "list_timers").expect("the stub stays in the tool array");
        let out = list.invoke(&tool_ctx(), json!({})).await.expect("the refusal is an Ok answer");
        assert_eq!(out.content, Value::String(paigasus_agent_host_core::compaction::FLUSH_REFUSAL.to_owned()));
        let mut names: Vec<&str> = tiers.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, ["memory"]);
    }

    #[test]
    fn build_agent_maps_the_name_and_the_instructions() {
        let agent = build_agent(&def(&["t"]), model(), None, 0, workspace(), outbox(), timers(), None)
            .expect("the tools have distinct names")
            .0;
        assert_eq!(Agent::name(&agent), "triage");
        let ctx = RunContext::new(
            Arc::new(test_run_ctx(Arc::default())),
            Arc::new(MemorySession::new()),
            HookRegistry::new(),
            TracerHandle::default(),
            CancellationToken::new(),
        );
        assert_eq!(agent.instructions.render(&ctx), "Be brief.");
        assert!(agent.tools.is_empty(), "an unknown tool name maps to no tool");
    }

    #[test]
    fn build_agent_sets_the_output_limit() {
        let agent = build_agent(&def(&[]), model(), Some(512), 0, workspace(), outbox(), timers(), None)
            .expect("the tools have distinct names")
            .0;
        assert_eq!(agent.model_settings.max_output_tokens, Some(512));
        let agent = build_agent(&def(&[]), model(), None, 0, workspace(), outbox(), timers(), None)
            .expect("the tools have distinct names")
            .0;
        assert_eq!(agent.model_settings.max_output_tokens, None);
    }

    #[test]
    fn build_agent_sets_the_cache_hint_of_the_policy() {
        let mut d = def(&[]);
        d.context.prompt_cache = PromptCache::OneHour;
        let agent = build_agent(&d, model(), None, 2, workspace(), outbox(), timers(), None).expect("the tools have distinct names").0;
        assert_eq!(agent.model_settings.cache, cache_hint(PromptCache::OneHour, true, 2));
        assert_eq!(agent.model_settings.cache.and_then(|h| h.breakpoints.after_message), Some(2));
    }

    #[test]
    fn build_agent_sets_no_hint_for_off() {
        let mut d = def(&[]);
        d.context.prompt_cache = PromptCache::Off;
        let agent = build_agent(&d, model(), None, 2, workspace(), outbox(), timers(), None).expect("the tools have distinct names").0;
        assert!(agent.model_settings.cache.is_none());
    }

    #[test]
    fn the_memory_tool_name_adds_the_memory_tool() {
        let agent = build_agent(&def(&["memory"]), model(), None, 0, workspace(), outbox(), timers(), None)
            .expect("the tools have distinct names")
            .0;
        let names: Vec<&str> = agent.tools.iter().map(|t| t.name()).collect();
        assert_eq!(names, ["memory"]);
    }

    /// A second tool, with a provider type, to see that the refusal keeps the whole definition.
    struct Second {
        schema: Value,
        provider_types: Vec<ProviderToolType>,
    }

    impl Second {
        fn new() -> Self {
            Self {
                schema: json!({"type": "object", "properties": {"z": {"type": "string"}, "a": {"type": "integer"}}}),
                provider_types: vec![ProviderToolType::new("anthropic", "second_20260101")],
            }
        }
    }

    #[async_trait]
    impl Tool<()> for Second {
        fn name(&self) -> &str {
            "second"
        }
        fn description(&self) -> &str {
            "The second tool."
        }
        fn schema(&self) -> &Value {
            &self.schema
        }
        fn provider_types(&self) -> &[ProviderToolType] {
            &self.provider_types
        }
        async fn invoke(&self, _ctx: &ToolContext<()>, _args: Value) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput::new(Value::String("ran".to_owned())))
        }
    }

    fn defs<Ctx: Send + Sync + 'static>(tools: &[Arc<dyn Tool<Ctx>>]) -> Vec<ToolDef> {
        tools.iter().map(|t| ToolDef::from_tool::<Ctx, _>(t.as_ref())).collect()
    }

    #[test]
    fn the_flush_agent_keeps_the_memory_tool_and_the_tool_order() {
        let run = build_agent(&def(&["memory"]), model(), None, 2, workspace(), outbox(), timers(), None)
            .expect("the tools have distinct names")
            .0;
        let flush = build_flush_agent(&def(&["memory"]), model(), None, 2, workspace()).expect("the tools have distinct names").0;
        let names: Vec<&str> = flush.tools.iter().map(|t| t.name()).collect();
        assert_eq!(names, ["memory"]);
        assert_eq!(serde_json::to_vec(&defs(&run.tools)).expect("json"), serde_json::to_vec(&defs(&flush.tools)).expect("json"));
    }

    #[test]
    fn refuse_all_but_memory_keeps_the_order_the_names_and_the_definitions() {
        let ws = workspace();
        let tools: Vec<Arc<dyn Tool<()>>> = vec![Arc::new(Second::new()), Arc::new(super::MemoryTool::new(ws.clone())), Arc::new(Second::new())];
        let before = defs(&tools);
        let after_tools = refuse_all_but_memory(tools);
        let names: Vec<&str> = after_tools.iter().map(|t| t.name()).collect();
        assert_eq!(names, ["second", "memory", "second"]);
        let after = defs(&after_tools);
        assert_eq!(serde_json::to_vec(&before).expect("json"), serde_json::to_vec(&after).expect("json"), "the tool array bytes are equal");
        assert_eq!(after[0].provider_types, vec![ProviderToolType::new("anthropic", "second_20260101")]);
    }

    #[test]
    fn the_flush_agent_sets_the_run_cache_hint() {
        for policy in [PromptCache::FiveMinutes, PromptCache::OneHour, PromptCache::Off] {
            let mut d = def(&["memory"]);
            d.context.prompt_cache = policy;
            let run = build_agent(&d, model(), Some(100), 3, workspace(), outbox(), timers(), None).expect("the tools have distinct names").0;
            let flush = build_flush_agent(&d, model(), Some(100), 3, workspace()).expect("the tools have distinct names").0;
            assert_eq!(flush.model_settings.cache, run.model_settings.cache, "{policy:?}");
            assert_eq!(flush.model_settings.max_output_tokens, Some(100));
        }
        let flush = build_flush_agent(&def(&["memory"]), model(), None, 3, workspace()).expect("the tools have distinct names").0;
        assert_eq!(flush.model_settings.cache.and_then(|h| h.breakpoints.after_message), Some(3));
    }

    #[test]
    fn the_send_message_name_adds_the_tool() {
        let (agent, tiers) = build_agent(&def(&["send_message"]), model(), None, 0, workspace(), outbox(), timers(), None).expect("the tools have distinct names");
        let names: Vec<&str> = agent.tools.iter().map(|t| t.name()).collect();
        assert_eq!(names, ["send_message"]);
        assert_eq!(tiers["send_message"].tier, RiskTier::ExternalWrite);
    }

    #[test]
    fn an_agent_without_send_message_cannot_send() {
        let (agent, tiers) = build_agent(&def(&["memory"]), model(), None, 0, workspace(), outbox(), timers(), None).expect("the tools have distinct names");
        assert!(agent.tools.iter().all(|t| t.name() != "send_message"));
        assert!(!tiers.contains_key("send_message"));
    }

    #[test]
    fn the_flush_agent_refuses_send_message() {
        let d = def(&["memory", "send_message"]);
        let run = build_agent(&d, model(), None, 1, workspace(), outbox(), timers(), None).expect("the tools have distinct names").0;
        let (flush, tiers) = build_flush_agent(&d, model(), None, 1, workspace()).expect("the tools have distinct names");
        assert_eq!(
            serde_json::to_vec(&defs(&run.tools)).expect("json"),
            serde_json::to_vec(&defs(&flush.tools)).expect("json"),
            "the tool array bytes are equal"
        );
        let mut names: Vec<&str> = tiers.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, ["memory"]);
    }

    #[test]
    fn known_tools_lists_send_message() {
        assert!(KNOWN_TOOLS.contains(&"send_message"));
        assert!(KNOWN_TOOLS.contains(&"Bash"));
    }

    /// A backend that answers `ran` and a description for the tooling of a test.
    struct OkBackend;

    #[async_trait]
    impl paigasus_helikon::tools::ExecutionBackend for OkBackend {
        async fn run(&self, _req: paigasus_helikon::tools::ExecRequest) -> Result<paigasus_helikon::tools::ExecOutput, ToolError> {
            Ok(paigasus_helikon::tools::ExecOutput::new("ran".to_owned(), String::new(), Some(0), false, false))
        }
        fn guarantees(&self) -> paigasus_helikon::tools::SandboxGuarantees {
            paigasus_helikon::tools::SandboxGuarantees::new(
                paigasus_helikon::tools::Isolation::OsKernel,
                paigasus_helikon::tools::Isolation::Proxied,
                paigasus_helikon::tools::Isolation::OsKernel,
                "stub",
            )
        }
    }

    fn tooling() -> crate::adapters::sandbox::SandboxTooling {
        crate::adapters::sandbox::SandboxTooling {
            backend: Arc::new(OkBackend),
            description: Arc::from("the run description"),
        }
    }

    fn tool_ctx() -> ToolContext<RunCtx> {
        ToolContext::new(Arc::new(test_run_ctx(Arc::new(ToolTiers::new()))), TracerHandle::default(), CancellationToken::new(), 0, 3)
    }

    #[tokio::test]
    async fn bash_with_tooling_is_the_sandbox_tool() {
        let t = tooling();
        let (agent, tiers) = build_agent(&def(&["Bash"]), model(), None, 0, workspace(), outbox(), timers(), Some(&t)).expect("the tools have distinct names");
        let names: Vec<&str> = agent.tools.iter().map(|t| t.name()).collect();
        assert_eq!(names, ["Bash"]);
        assert_eq!(tiers["Bash"].tier, RiskTier::Destructive);
        assert_eq!(agent.tools[0].description(), "the run description");
        let out = agent.tools[0].invoke(&tool_ctx(), json!({"command": "echo"})).await.expect("the call runs");
        assert_eq!(out.content["stdout"], json!("ran"));
    }

    #[tokio::test]
    async fn bash_without_tooling_is_the_refused_tool() {
        let (agent, tiers) = build_agent(&def(&["Bash"]), model(), None, 0, workspace(), outbox(), timers(), None).expect("the tools have distinct names");
        assert_eq!(tiers["Bash"].tier, RiskTier::Destructive);
        let out = agent.tools[0].invoke(&tool_ctx(), json!({"command": "echo"})).await.expect("the refusal is an Ok answer");
        assert_eq!(out.content, Value::String(super::bash_tool::SANDBOX_UNAVAILABLE.to_owned()));
        assert_eq!(super::bash_tool::SANDBOX_UNAVAILABLE, "the sandbox is not available on this host");
    }

    #[tokio::test]
    async fn the_flush_agent_refuses_bash() {
        let d = def(&["memory", "Bash"]);
        let (flush, tiers) = build_flush_agent(&d, model(), None, 1, workspace()).expect("the tools have distinct names");
        let bash = flush.tools.iter().find(|t| t.name() == "Bash").expect("the Bash stub stays in the tool array");
        let out = bash.invoke(&tool_ctx(), json!({"command": "echo"})).await.expect("the refusal is an Ok answer");
        assert_eq!(out.content, Value::String(paigasus_agent_host_core::compaction::FLUSH_REFUSAL.to_owned()));
        let mut names: Vec<&str> = tiers.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, ["memory"]);
    }
}
