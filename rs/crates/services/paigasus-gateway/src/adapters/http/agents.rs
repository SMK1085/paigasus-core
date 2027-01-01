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
use crate::adapters::iam::CallerCredential;
use crate::application::agent_call::{AgentCallDraft, CallFacts, refuse};
use crate::application::agent_run::{AgentCaller, AgentProxy, AgentRun, RunRefusal};
use crate::domain::agent_call::{CallReason, CredentialType};
use crate::domain::agent_routes::AgentRoute;
use crate::domain::{Credential, org_of};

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

/// `GET /agents/{label}`. It calls no agent, so it gives no call record.
pub async fn describe(State(state): State<AppState>, label: Result<StringPath, Response>, caller: Option<Extension<AgentCaller>>) -> Response {
    let Some((proxy, caller)) = parts(&state, caller) else {
        return GatewayError::Internal.into_response();
    };
    let (_, route) = match admit(&state, &proxy, &caller, label, None).await {
        Ok(admitted) => admitted,
        Err(err) => return err.into_response(),
    };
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
    let Some((proxy, caller)) = parts(&state, caller) else {
        return GatewayError::Internal.into_response();
    };
    // The drop of the draft gives the record, so each return and a dropped request give one.
    let mut slot = Some(AgentCallDraft::start(proxy.calls(), facts(&caller)));
    let response = run_call(&state, &proxy, &caller, label, request, &mut slot).await;
    // A call that reached the agent took the draft.
    if let Some(mut draft) = slot {
        draft.returned(response.status().as_u16());
    }
    response
}

/// The steps of a run. Each refusal sets its reason on the draft.
async fn run_call(state: &AppState, proxy: &AgentProxy, caller: &AgentCaller, label: Result<StringPath, Response>, request: Request, slot: &mut Option<AgentCallDraft>) -> Response {
    let (org, route) = match admit(state, proxy, caller, label, slot.as_mut()).await {
        Ok(admitted) => admitted,
        Err(err) => return err.into_response(),
    };
    let body = match EnvelopeBytes::from_request(request, state).await {
        Ok(EnvelopeBytes(body)) => body,
        // The size is a rule of the run input: 400, as each other rule (section 8.8).
        Err(response) if matches!(response.extensions().get(), Some(RenderedError(GatewayError::RequestTooLarge))) => {
            refuse(&mut slot.as_mut(), CallReason::BodyTooLarge);
            return input_refused(&InputError::TooLarge { limit: proxy.max_request_bytes() });
        }
        Err(response) => {
            refuse(&mut slot.as_mut(), CallReason::InputRefused);
            return response;
        }
    };
    match proxy.run(caller, org, &route, &body, slot).await {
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

/// `None` cannot occur: the router mounts the routes only with the proxy, and the auth layer always sets the caller.
fn parts(state: &AppState, caller: Option<Extension<AgentCaller>>) -> Option<(Arc<AgentProxy>, AgentCaller)> {
    Some((state.agents.clone()?, caller?.0))
}

/// What the draft can know of the caller. It never gets the credential.
fn facts(caller: &AgentCaller) -> CallFacts {
    let context = &caller.context;
    CallFacts {
        org: org_of(&context.scope_prn),
        org_confirmed: caller.org_known,
        principal_prn: context.principal_prn.clone(),
        scope_prn: context.scope_prn.clone(),
        credential: match &caller.credential {
            CallerCredential::ApiKey(_) => CredentialType::ApiKey,
            CallerCredential::Bearer(_) => CredentialType::OidcBearer,
            CallerCredential::Dpop { .. } => CredentialType::OidcDpop,
        },
        api_key_id: match &context.credential {
            Credential::ApiKey { key_id } => Some(key_id.clone()),
            Credential::Oidc => None,
        },
    }
}

/// The steps between the authentication and the body: the org and the route. `draft` is absent on the route that
/// gives no record.
async fn admit(
    state: &AppState,
    proxy: &AgentProxy,
    caller: &AgentCaller,
    label: Result<StringPath, Response>,
    mut draft: Option<&mut AgentCallDraft>,
) -> Result<(Uuid, Arc<AgentRoute>), GatewayError> {
    // A label that is not UTF-8 is an unknown label. It takes the same steps.
    let label = label.map_or_else(|_| String::new(), |StringPath(label)| label);
    if let Some(draft) = &mut draft {
        draft.caller_label(&label);
    }
    let Some(org) = org_of(&caller.context.scope_prn) else {
        refuse(&mut draft, CallReason::NoOrg);
        return Err(GatewayError::AgentNotFound);
    };
    if let Some(limits) = &state.limits {
        let admitted = if caller.org_known {
            limits.admit_request_only(&caller.context, ENDPOINT).await
        } else {
            limits.admit_principal_only(&caller.context, ENDPOINT).await
        };
        if let Err(refusal) = admitted {
            let err = GatewayError::from(refusal);
            let limited = matches!(err, GatewayError::RateLimited { .. });
            // `Internal` cannot occur here. `Unscoped` needs a scope with no org, which is `NoOrg` above.
            // `BudgetExhausted` needs a budget, and the request-only check sets none. A store failure admits
            // the call.
            refuse(&mut draft, if limited { CallReason::RateLimit } else { CallReason::Internal });
            return Err(err);
        }
    }
    let route = proxy.admit(caller, org, &label, draft).await?;
    Ok((org, route))
}
