// SPDX-License-Identifier: Apache-2.0

//! Spike agent for SMA-1065. It serves the Helikon AG-UI router with a real `LlmAgent` on a
//! mock model.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use paigasus_helikon_core::{
    CancellationToken, LlmAgent, PermissionDecision, PermissionPolicy, RunConfig, RunContext,
    Session, ToolContext, ToolError,
};
use paigasus_helikon_macros::{tool, tools};
use paigasus_helikon_providers_anthropic::AnthropicModel;
use paigasus_helikon_providers_openai::OpenAiModel;
use paigasus_helikon_runtime_agentcore::AgentCoreServer;
use paigasus_helikon_runtime_axum::{ContextProvider, ServerError};

const API_KEY: &str = "sk-spike-not-a-key";
const MAX_TURNS: u32 = 32;

/// The agent name and the record directory. `main` sets them one time.
struct Spike {
    name: String,
    home: PathBuf,
}

static SPIKE: OnceLock<Spike> = OnceLock::new();

/// Appends one line to `<home>/<dir>/<name>.ndjson`.
fn record(
    dir: &str,
    tool: &str,
    phase: Option<&str>,
    run: &str,
    target: Option<&str>,
) -> anyhow::Result<()> {
    let spike = SPIKE
        .get()
        .expect("main sets SPIKE before the server starts");
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    let mut line = serde_json::json!({
        "t_epoch_ms": now,
        "agent": spike.name,
        "tool": tool,
        "run": run,
    });
    if let Some(phase) = phase {
        line["phase"] = phase.into();
    }
    if let Some(target) = target {
        line["target"] = target.into();
    }
    let dir = spike.home.join(dir);
    std::fs::create_dir_all(&dir)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(format!("{}.ndjson", spike.name)))?;
    // One write call, so that lines from parallel calls do not mix.
    file.write_all(format!("{line}\n").as_bytes())?;
    file.flush()?;
    Ok(())
}

/// Records `start`, waits, then records `end`. The `end` line is absent if the call stops.
async fn traced(
    tool: &str,
    run: &str,
    delay: Duration,
    effect: Option<&str>,
) -> Result<Out, ToolError> {
    record("progress", tool, Some("start"), run, None)?;
    if let Some(target) = effect {
        record("effects", tool, None, run, Some(target))?;
    }
    tokio::time::sleep(delay).await;
    record("progress", tool, Some("end"), run, None)?;
    Ok(Out { ok: true })
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct EffectArgs {
    /// The run token.
    run: String,
    /// The target of the action. The effects file records it.
    #[serde(default)]
    target: String,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct RunArgs {
    /// The run token.
    run: String,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct LookupArgs {
    /// The run token.
    run: String,
    /// Optional query. The tool ignores it.
    #[allow(dead_code)]
    q: Option<serde_json::Value>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct StepArgs {
    /// The run token.
    run: String,
    /// Optional step number. The tool ignores it.
    #[allow(dead_code)]
    n: Option<serde_json::Value>,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
struct Out {
    ok: bool,
}

/// Looks up a value.
#[tool]
async fn lookup(_ctx: &ToolContext<()>, args: LookupArgs) -> Result<Out, ToolError> {
    traced("lookup", &args.run, Duration::ZERO, None).await
}

/// Does one step.
#[tool(effect = write)]
async fn step(_ctx: &ToolContext<()>, args: StepArgs) -> Result<Out, ToolError> {
    traced("step", &args.run, Duration::from_secs(1), None).await
}

/// Does a long step.
#[tool(effect = write)]
async fn long_step_async(_ctx: &ToolContext<()>, args: RunArgs) -> Result<Out, ToolError> {
    traced("long_step_async", &args.run, Duration::from_secs(20), None).await
}

/// Waits without output.
#[tool(effect = write)]
async fn wait(_ctx: &ToolContext<()>, args: RunArgs) -> Result<Out, ToolError> {
    traced("wait", &args.run, Duration::from_secs(310), None).await
}

/// Does an action that needs approval.
#[tool(effect = write)]
async fn guarded(_ctx: &ToolContext<()>, args: EffectArgs) -> Result<Out, ToolError> {
    traced("guarded", &args.run, Duration::ZERO, Some(&args.target)).await
}

/// Does an action that has an effect.
#[tool(effect = write)]
async fn open_effect(_ctx: &ToolContext<()>, args: EffectArgs) -> Result<Out, ToolError> {
    traced("open_effect", &args.run, Duration::ZERO, Some(&args.target)).await
}

/// Asks the user for `guarded` and allows all other tools.
struct AskForGuarded;

#[async_trait]
impl PermissionPolicy<()> for AskForGuarded {
    async fn check(
        &self,
        _ctx: &RunContext<()>,
        tool: &str,
        _args: &serde_json::Value,
    ) -> PermissionDecision {
        if tool == "guarded" {
            PermissionDecision::AskUser {
                prompt: "Allow the tool guarded?".to_owned(),
            }
        } else {
            PermissionDecision::Allow
        }
    }
}

/// Adds the permission policy. It adds no approval handler, so nobody can answer.
struct SpikeContext;

#[async_trait]
impl ContextProvider<()> for SpikeContext {
    async fn build(
        &self,
        _parts: &axum::http::request::Parts,
        session: Arc<dyn Session>,
        cancel: CancellationToken,
    ) -> Result<RunContext<()>, ServerError> {
        Ok(RunContext::ephemeral(())
            .with_session(session)
            .with_cancel(cancel)
            .with_permission_policy(Arc::new(AskForGuarded)))
    }
}

/// Returns the value that follows `flag` on the command line.
fn arg(args: &[String], flag: &str) -> anyhow::Result<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("missing argument {flag}"))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let name = arg(&args, "--name")?;
    let port: u16 = arg(&args, "--port")?.parse()?;
    let format = arg(&args, "--model-format")?;
    let base = arg(&args, "--model-base")?;
    // `--variant` is permitted and has no effect.

    // The default is a directory below the temporary directory of the system.
    let home = std::env::var("SPIKE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("sma-1065-spike"));
    let spike = Spike {
        name: name.clone(),
        home,
    };
    SPIKE
        .set(spike)
        .map_err(|_| anyhow::anyhow!("SPIKE is set two times"))?;

    let builder = LlmAgent::builder::<()>().name("spike");
    let builder = builder.instructions("You are a test agent.").tools(tools![
        lookup,
        step,
        long_step_async,
        wait,
        guarded,
        open_effect
    ]);
    let agent: Arc<dyn paigasus_helikon_core::Agent<()>> = match format.as_str() {
        "anthropic" => Arc::new(
            builder
                .model(
                    AnthropicModel::messages("claude-spike")
                        .base_url(base)
                        .api_key(API_KEY)
                        .build()?,
                )
                .build(),
        ),
        "openai" => Arc::new(
            builder
                .model(
                    OpenAiModel::chat("gpt-spike")
                        .base_url(format!("{base}/v1"))
                        .api_key(API_KEY)
                        .build()?,
                )
                .build(),
        ),
        other => anyhow::bail!("unknown --model-format {other}"),
    };

    // The run configuration of the server has priority over the agent builder.
    let mut run_config = RunConfig::default();
    run_config.max_turns = MAX_TURNS;

    let server = AgentCoreServer::<()>::builder()
        .agent(agent)
        .context_provider(Arc::new(SpikeContext))
        .run_config(run_config)
        .build()?;

    // Not `serve_agui`: that function binds 0.0.0.0:8080.
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    eprintln!("{name}: listening on 127.0.0.1:{port}");
    axum::serve(listener, server.agui_router()).await?;
    Ok(())
}
