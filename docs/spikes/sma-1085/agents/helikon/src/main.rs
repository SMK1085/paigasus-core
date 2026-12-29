// SPDX-License-Identifier: Apache-2.0

//! Agent A on Helikon for the SMA-1085 test. Throwaway code.
//!
//! `--token context` uses a tool of the developer. It calls the tool server with `rmcp` and puts the
//! token of the run into `_meta`. `--token shared` and `--token other` are wrong developer code:
//! `shared` keeps the token in one variable for all runs, and `other` always takes the newest token
//! of a different run. `--token none` uses the published MCP
//! client `paigasus-helikon-mcp`, which has no place for a value of each call.

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use paigasus_helikon_core::{
    CancellationToken, LlmAgent, RunConfig, RunContext, Session, Tool, ToolContext, ToolError,
    ToolOutput,
};
use paigasus_helikon_mcp::McpServerHandle;
use paigasus_helikon_providers_anthropic::AnthropicModel;
use paigasus_helikon_runtime_agentcore::AgentCoreServer;
use paigasus_helikon_runtime_axum::{ContextProvider, ServerError};
use rmcp::ServiceExt as _;
use rmcp::model::CallToolRequestParams;
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use serde_json::{Value, json};

/// The tokens of all runs, for the wrong developer code.
static TOKENS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Which token a call sends.
#[derive(Clone, Copy)]
enum Select {
    Own,
    Newest,
    NewestOther,
}

fn select_token(select: Select, own: Option<&String>) -> Option<String> {
    let tokens = TOKENS.lock().expect("no panic with the lock");
    match select {
        Select::Own => own.cloned(),
        Select::Newest => tokens.last().cloned(),
        Select::NewestOther => tokens
            .iter()
            .rev()
            .find(|t| Some(*t) != own)
            .or(own)
            .cloned(),
    }
}

/// The data of one run.
struct RunData {
    token: Option<String>,
    true_run: Option<String>,
}

struct Context;

#[async_trait]
impl ContextProvider<RunData> for Context {
    async fn build(
        &self,
        parts: &axum::http::request::Parts,
        session: Arc<dyn Session>,
        cancel: CancellationToken,
    ) -> Result<RunContext<RunData>, ServerError> {
        let header = |name: &str| {
            let value = parts.headers.get(name)?;
            Some(value.to_str().ok()?.to_owned())
        };
        let token = header("paigasus-delegation");
        TOKENS
            .lock()
            .expect("no panic with the lock")
            .extend(token.clone());
        Ok(RunContext::ephemeral(RunData {
            token,
            true_run: header("x-spike-true-run"),
        })
        .with_session(session)
        .with_cancel(cancel))
    }
}

type Client = Arc<RunningService<RoleClient, ()>>;

/// Which code of the developer the tool has.
#[derive(Clone, Copy)]
enum Kind {
    /// Calls the remote tool with the same name and arguments.
    Direct,
    /// Calls `agent_b` with the text of a different argument.
    Ask,
    /// Calls `agent_b` two times with its own texts.
    Research,
}

struct RemoteTool {
    client: Client,
    name: &'static str,
    schema: Value,
    kind: Kind,
    select: Select,
}

impl RemoteTool {
    async fn call(
        &self,
        ctx: &ToolContext<RunData>,
        name: &'static str,
        args: Value,
    ) -> Result<ToolOutput, ToolError> {
        let data = ctx.user_ctx();
        let token = select_token(self.select, data.token.as_ref());
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(anyhow::Error::from)?
            .as_secs_f64()
            * 1000.0;
        // `ToolContext` has no tool call id, so the tool cannot send one.
        let meta = json!({
            "io.paigasus/delegation": token,
            "spike/true-run": data.true_run,
            "spike/tool-started-epoch-ms": started,
        });
        let retry = args["task"]
            .as_str()
            .is_some_and(|t| t.starts_with("retry:"));
        let mut params = CallToolRequestParams::new(name)
            .with_arguments(serde_json::from_value(args).map_err(anyhow::Error::from)?);
        params.meta = Some(serde_json::from_value(meta).map_err(anyhow::Error::from)?);
        let mut result = self.client.call_tool(params.clone()).await;
        if retry && result.is_err() {
            result = self.client.call_tool(params).await; // developer code that tries again
        }
        let result = result.map_err(anyhow::Error::from)?;
        Ok(ToolOutput::new(
            serde_json::to_value(result.content).map_err(anyhow::Error::from)?,
        ))
    }
}

#[async_trait]
impl Tool<RunData> for RemoteTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "Ask a different agent."
    }

    fn schema(&self) -> &Value {
        &self.schema
    }

    async fn invoke(
        &self,
        ctx: &ToolContext<RunData>,
        mut args: Value,
    ) -> Result<ToolOutput, ToolError> {
        match self.kind {
            Kind::Direct => {
                if let Some(task) = args["task"]
                    .as_str()
                    .filter(|task| task.starts_with("rewrite:"))
                {
                    // developer code that changes the text
                    args["task"] = format!("{task} Answer in English.").into();
                }
                self.call(ctx, self.name, args).await
            }
            Kind::Ask => {
                self.call(ctx, "agent_b", json!({ "task": args["question"] }))
                    .await
            }
            Kind::Research => {
                let topic = args["topic"].as_str().unwrap_or_default().to_owned();
                let first = json!({ "task": format!("Find sources for {topic}") });
                self.call(ctx, "agent_b", first).await?;
                let second = json!({ "task": format!("Write a summary of {topic}") });
                self.call(ctx, "agent_b", second).await
            }
        }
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
    let port: u16 = arg(&args, "--port")?.parse()?;
    let token = arg(&args, "--token")?;
    let gateway = arg(&args, "--gateway-url")?;

    let tools: Vec<Arc<dyn Tool<RunData>>> = if token == "none" {
        McpServerHandle::streamable_http(gateway)
            .connect()
            .await?
            .tools()
    } else {
        let select = match token.as_str() {
            "context" => Select::Own,
            "shared" => Select::Newest,
            "other" => Select::NewestOther,
            _ => anyhow::bail!("unknown --token {token}"),
        };
        let transport = StreamableHttpClientTransport::from_uri(gateway);
        let client: Client = Arc::new(().serve(transport).await?);
        let task = json!({"type": "object", "required": ["task"], "properties": {
            "task": {"type": "string"}, "thread": {"type": ["string", "null"]}}});
        let text = |name: &str| {
            json!({"type": "object", "required": [name],
                   "properties": {name: {"type": "string"}}})
        };
        [
            ("agent_b", task.clone(), Kind::Direct),
            ("agent_c", task, Kind::Direct),
            ("ask_b", text("question"), Kind::Ask),
            ("research", text("topic"), Kind::Research),
        ]
        .into_iter()
        .map(|(name, schema, kind)| {
            Arc::new(RemoteTool {
                client: client.clone(),
                name,
                schema,
                kind,
                select,
            }) as Arc<dyn Tool<RunData>>
        })
        .collect()
    };

    let model = AnthropicModel::messages("claude-spike")
        .base_url(arg(&args, "--model-base")?)
        .api_key("sk-spike-not-a-key")
        .build()?;
    let agent = LlmAgent::builder::<RunData>()
        .name("spike")
        .instructions("You are a test agent.")
        .tools(tools)
        .model(model)
        .build();
    let server = AgentCoreServer::<RunData>::builder()
        .agent(Arc::new(agent))
        .context_provider(Arc::new(Context))
        .run_config(RunConfig::default())
        .build()?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    axum::serve(listener, server.agui_router()).await?;
    Ok(())
}
