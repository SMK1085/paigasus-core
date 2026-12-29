// SPDX-License-Identifier: Apache-2.0

//! `GET /agents/{label}` and `POST /agents/{label}/ag-ui` (SMA-1040, spec SMA-1038 section 8). The routes
//! exist only with `[agents] enabled = true`.
//!
//! The order of the checks (section 8.2): the auth layer authenticates the caller
//! ([`require_agent_caller`](super::auth::require_agent_caller)). Then the org, the request rate, the route
//! of the label, the entry path and `InvokeAgent` on the agent. Then the body. A caller without the right
//! gets the same 404 as for a label that does not exist.

use std::convert::Infallible;
use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{Extension, FromRequest, Request, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use paigasus_gateway_core::agui::{DROPPED_FIELDS_HEADER, InputError};
use serde::Serialize;
use uuid::Uuid;

use super::AppState;
use super::bytes::EnvelopeBytes;
use super::error::{GatewayError, RenderedError};
use super::path::StringPath;
use crate::application::agent_run::{AgentCaller, AgentProxy, AgentRun, RunRefusal};
use crate::domain::agent_routes::AgentRoute;
use crate::domain::org_of;

/// The endpoint name of the request rate.
const ENDPOINT: &str = "agents";
/// The name of the protocol in the descriptor and in the path.
const AG_UI: &str = "ag-ui";

/// What a caller can know about an agent. It holds no address of the agent and no framework.
#[derive(Serialize)]
struct Descriptor<'a> {
    label: &'a str,
    description: &'a str,
    protocol: &'static str,
    /// The path of the gateway for each protocol.
    routes: Routes,
}

#[derive(Serialize)]
struct Routes {
    #[serde(rename = "ag-ui")]
    ag_ui: String,
}

/// `GET /agents/{label}`.
pub async fn describe(State(state): State<AppState>, label: Result<StringPath, Response>, caller: Option<Extension<AgentCaller>>) -> Response {
    let admitted = match admit(&state, label, caller).await {
        Ok(admitted) => admitted,
        Err(err) => return err.into_response(),
    };
    let route = &admitted.route;
    let mut response = Json(Descriptor {
        label: &route.label,
        description: &route.description,
        protocol: AG_UI,
        routes: Routes {
            ag_ui: format!("/agents/{}/{AG_UI}", route.label),
        },
    })
    .into_response();
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// `POST /agents/{label}/ag-ui`: one AG-UI run.
pub async fn run_ag_ui(State(state): State<AppState>, label: Result<StringPath, Response>, caller: Option<Extension<AgentCaller>>, request: Request) -> Response {
    let Admitted { proxy, caller, org, route } = match admit(&state, label, caller).await {
        Ok(admitted) => admitted,
        Err(err) => return err.into_response(),
    };
    let body = match EnvelopeBytes::from_request(request, &state).await {
        Ok(EnvelopeBytes(body)) => body,
        // The size is a rule of the run input: 400, as each other rule (section 8.8).
        Err(response) if matches!(response.extensions().get(), Some(RenderedError(GatewayError::RequestTooLarge))) => {
            return input_refused(&InputError::TooLarge { limit: proxy.max_request_bytes() });
        }
        Err(response) => return response,
    };
    match proxy.run(&caller, org, &route, &body).await {
        Ok(run) => stream(run),
        Err(RunRefusal::Input(rule)) => input_refused(&rule),
        Err(RunRefusal::Gateway(err)) => err.into_response(),
    }
}

/// The text of the rule is safe: `paigasus-gateway-core` cuts and cleans each name in it.
fn input_refused(rule: &InputError) -> Response {
    GatewayError::AgentInputRefused.into_response_with(format!("The run input is not valid: {rule}."))
}

/// The answer of a run. No header of the agent is in it.
fn stream(run: AgentRun) -> Response {
    let mut response = Body::from_stream(run.events.map(Ok::<_, Infallible>)).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Some(names) = run.dropped_fields.and_then(|v| HeaderValue::from_str(&v).ok()) {
        headers.insert(DROPPED_FIELDS_HEADER, names);
    }
    response
}

struct Admitted {
    proxy: Arc<AgentProxy>,
    caller: AgentCaller,
    org: Uuid,
    route: Arc<AgentRoute>,
}

/// The steps between the authentication and the body.
async fn admit(state: &AppState, label: Result<StringPath, Response>, caller: Option<Extension<AgentCaller>>) -> Result<Admitted, GatewayError> {
    // The router mounts the routes only with the proxy, and the auth layer always sets the caller.
    let (Some(proxy), Some(Extension(caller))) = (state.agents.clone(), caller) else {
        return Err(GatewayError::Internal);
    };
    let org = org_of(&caller.context.scope_prn).ok_or(GatewayError::AgentNotFound)?;
    if let Some(limits) = &state.limits {
        if caller.org_known {
            limits.admit_request_only(&caller.context, ENDPOINT).await?;
        } else {
            limits.admit_principal_only(&caller.context, ENDPOINT).await?;
        }
    }
    // A label that is not UTF-8 is an unknown label. It takes the same steps.
    let label = label.map_or_else(|_| String::new(), |StringPath(label)| label);
    let route = proxy.admit(&caller, org, &label).await?;
    Ok(Admitted { proxy, caller, org, route })
}
