// SPDX-License-Identifier: Apache-2.0

//! `POST`, `GET` and `DELETE` on `/mcp/{label}` (SMA-756 § 5.2). The routes exist only with
//! `[mcp] enabled = true`.
//!
//! Order of the checks: the auth layer authenticates the caller and asks `InvokeMcpTool` on the
//! scope with the caller's own credential (`require_iam_auth` with the MCP action); then a scope
//! with no org gets 404 and uses no request rate; then the request rate is checked
//! ([`Limits::admit_request_only`], no token budget); then the label is looked up in the registry
//! of the org; then the proxy runs. So a request for an unknown label also uses the request rate.
//!
//! The refusals of this file, in the gateway envelope:
//! - 404 `mcp-server-not-found`: an unknown, disabled or foreign label, or a root-scope key. All
//!   give the same body.
//! - 503 `mcp-registry-unavailable`: the registry of the org cannot be read now.
//! - 502 `mcp-upstream-unavailable` and `mcp-upstream-unauthorized`: § 5.2.5.
//! - 400 `mcp-protocol-unsupported`: a missing or unsupported `MCP-Protocol-Version`, or a `GET`
//!   with `Last-Event-ID`.
//! - 429 `rate-limited`: the request rate, or a full stream cap (`Retry-After: 1`).
//!
//! A JSON-RPC answer of the gateway carries `mcp-upstream-unavailable` or
//! `mcp-protocol-unsupported` in `error.data.reason` (plan decision P-7).

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Extension, FromRequest, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use secrecy::SecretString;

use super::AppState;
use super::bytes::EnvelopeBytes;
use super::error::GatewayError;
use super::path::StringPath;
use crate::adapters::mcp::client::{MCP_METHOD, MCP_NAME, MCP_PROTOCOL_VERSION, MCP_SESSION_ID, McpParamHeaders};
use crate::application::mcp::{ClientHeaders, ClientSlot, McpAnswer, McpCall, McpProxy};
use crate::domain::{CallerContext, Credential, org_of};

/// The client header that carries the upstream credential (§ 5.2.3).
pub const UPSTREAM_AUTHORIZATION: &str = "paigasus-upstream-authorization";
/// The SSE resume header, refused on `GET` (§ 5.4.6).
pub const LAST_EVENT_ID: &str = "last-event-id";
/// The endpoint name of the request-rate check and of the unscoped warning.
const ENDPOINT: &str = "mcp";

/// `POST /mcp/{label}`: one JSON-RPC message.
pub async fn post(State(state): State<AppState>, StringPath(label): StringPath, caller: Option<Extension<CallerContext>>, request: Request) -> Response {
    let headers = client_headers(request.headers());
    let (proxy, call) = match admit(&state, &label, caller).await {
        Ok(admitted) => admitted,
        Err(err) => return err.into_response(),
    };
    let body = match EnvelopeBytes::from_request(request, &state).await {
        Ok(EnvelopeBytes(body)) => body,
        Err(response) => return response,
    };
    render(proxy.post(&call, headers, body).await)
}

/// `GET /mcp/{label}`: the stream that the server starts.
pub async fn get(State(state): State<AppState>, StringPath(label): StringPath, caller: Option<Extension<CallerContext>>, headers: HeaderMap) -> Response {
    let headers = client_headers(&headers);
    match admit(&state, &label, caller).await {
        Ok((proxy, call)) => render(proxy.get(&call, headers).await),
        Err(err) => err.into_response(),
    }
}

/// `DELETE /mcp/{label}`: the client ends its session.
pub async fn delete(State(state): State<AppState>, StringPath(label): StringPath, caller: Option<Extension<CallerContext>>, headers: HeaderMap) -> Response {
    let headers = client_headers(&headers);
    match admit(&state, &label, caller).await {
        Ok((proxy, call)) => render(proxy.delete(&call, headers).await),
        Err(err) => err.into_response(),
    }
}

/// `GET /mcp/{label}/tools`: every tool of the server, for `ImportTools` (§ 5.1.4). The auth layer of
/// this route asks `ManageToolCatalog`; the caller needs no `InvokeMcpTool`. The checks after it are
/// the same as for the other MCP routes: the org, the request rate, the label.
pub async fn export(State(state): State<AppState>, StringPath(label): StringPath, caller: Option<Extension<CallerContext>>, headers: HeaderMap) -> Response {
    let credential = client_headers(&headers).authorization;
    let (proxy, call) = match admit(&state, &label, caller).await {
        Ok(admitted) => admitted,
        Err(err) => return err.into_response(),
    };
    match proxy.export_tools(call.org, &call.route, credential).await {
        Ok(document) => {
            let mut response = axum::Json(document).into_response();
            response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Err(err) => err.into_response(),
    }
}

/// The steps after the auth layer: the org, the request rate, the route.
async fn admit(state: &AppState, label: &str, caller: Option<Extension<CallerContext>>) -> Result<(Arc<McpProxy>, McpCall), GatewayError> {
    // The router mounts the routes only with the proxy; this is a defence, not a path.
    let proxy = state.mcp.clone().ok_or(GatewayError::McpServerNotFound)?;
    // The auth layer always sets the caller; without it the request is not served.
    let Some(Extension(caller)) = caller else {
        return Err(GatewayError::Internal);
    };
    // A scope that names no org (a root key) has no registry: every label is not found.
    let org = org_of(&caller.scope_prn).ok_or(GatewayError::McpServerNotFound)?;
    // The request rate comes before the label lookup, so a caller cannot try labels with no limit.
    // The 429 does not depend on the label. A scope with no org was refused above and uses no rate.
    if let Some(limits) = &state.limits {
        limits.admit_request_only(&caller, ENDPOINT).await?;
    }
    let route = proxy.route(org, label).await?;
    Ok((
        proxy,
        McpCall {
            org,
            principal: caller.principal_prn,
            scope: caller.scope_prn,
            api_key_id: match caller.credential {
                Credential::ApiKey { key_id } => Some(key_id),
                _ => None,
            },
            request_id: paigasus_observability::current_ids().map(|ids| ids.request_id.to_string()),
            route,
        },
    ))
}

/// The § 5.2.4 headers of the client. Only the first value of each header is read. A credential
/// that is not visible ASCII is not forwarded. The 2026-07-28 path (SMA-934 § 5.2) also learns
/// whether `MCP-Protocol-Version`, `Mcp-Method` and `Mcp-Name` are there more than one time, and
/// gets every `Mcp-Param-*` value.
fn client_headers(headers: &HeaderMap) -> ClientHeaders {
    let mut mcp_params = McpParamHeaders::default();
    for (name, value) in headers {
        // `push` keeps the `Mcp-Param-*` headers only.
        mcp_params.push(name, value.clone());
    }
    ClientHeaders {
        version_slot: slot(headers, MCP_PROTOCOL_VERSION),
        mcp_method: slot(headers, MCP_METHOD),
        mcp_name: slot(headers, MCP_NAME),
        mcp_params,
        accept: headers.get(header::ACCEPT).cloned(),
        content_type: headers.get(header::CONTENT_TYPE).cloned(),
        session: headers.get(MCP_SESSION_ID).cloned(),
        version: headers.get(MCP_PROTOCOL_VERSION).cloned(),
        authorization: headers.get(UPSTREAM_AUTHORIZATION).and_then(|v| v.to_str().ok()).map(|v| SecretString::from(v.to_owned())),
        last_event_id: headers.contains_key(LAST_EVENT_ID),
    }
}

/// The values of the header `name`.
fn slot(headers: &HeaderMap, name: &str) -> ClientSlot {
    let mut values = headers.get_all(name).iter();
    match (values.next(), values.next()) {
        (None, _) => ClientSlot::Absent,
        (Some(value), None) => ClientSlot::One(value.clone()),
        (Some(_), Some(_)) => ClientSlot::Duplicate,
    }
}

/// The client response. Only `Content-Type`, `Mcp-Session-Id` and, on 429, `Retry-After` come
/// from the server (§ 5.2.4).
fn render(answer: Result<McpAnswer, GatewayError>) -> Response {
    let answer = match answer {
        Ok(answer) => answer,
        Err(err) => return err.into_response(),
    };
    let (status, content_type, body, session, retry_after) = match answer {
        McpAnswer::MethodNotAllowed => {
            return (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST"), (header::CACHE_CONTROL, "no-store")]).into_response();
        }
        McpAnswer::Body { status, content_type, body, session } => (status, Some(content_type), Body::from(body), session, None),
        McpAnswer::Empty { status, session } => (status, None, Body::empty(), session, None),
        McpAnswer::TooMany { retry_after } => (429, None, Body::empty(), None, retry_after),
        McpAnswer::Stream { session, body } => (
            200,
            Some(HeaderValue::from_static("text/event-stream")),
            Body::from_stream(body.map(Ok::<_, std::convert::Infallible>)),
            session,
            None,
        ),
    };
    let mut response = (StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY), body).into_response();
    let out = response.headers_mut();
    out.remove(header::CONTENT_TYPE);
    for (name, value) in [(header::CONTENT_TYPE.as_str(), content_type), (MCP_SESSION_ID, session), (header::RETRY_AFTER.as_str(), retry_after)] {
        if let Some(value) = value {
            out.insert(axum::http::HeaderName::from_static(name), value);
        }
    }
    out.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use paigasus_gateway_core::mcp::{CAPABILITY_REMOVED, JsonRpcError};
    use paigasus_proto::paigasus::common::v1::ErrorReason;

    /// Every reason that this route puts on the wire: the envelope errors and the JSON-RPC
    /// `error.data.reason` values.
    #[test]
    fn every_mcp_code_is_declared_in_the_canonical_registry() {
        let envelope = [
            GatewayError::McpServerNotFound,
            GatewayError::McpRegistryUnavailable,
            GatewayError::McpUpstreamUnavailable,
            GatewayError::McpUpstreamUnauthorized,
            GatewayError::McpProtocolUnsupported,
            GatewayError::RateLimited { retry_after_secs: 1 },
        ];
        let mut codes = Vec::new();
        for err in envelope {
            let (_, _, code, _, _) = err.parts();
            codes.push(code.expect("every MCP refusal has a code"));
        }
        for e in [JsonRpcError::UPSTREAM_UNAVAILABLE, JsonRpcError::PROTOCOL_UNSUPPORTED] {
            codes.push(e.reason.expect("a gateway JSON-RPC error carries a reason"));
        }
        // The reason that the gateway adds to an upstream `-32021` answer (SMA-934).
        codes.push(CAPABILITY_REMOVED);
        // The set this route puts on the wire, pinned, so a new refusal has to be added here.
        assert_eq!(
            codes,
            [
                "mcp-server-not-found",
                "mcp-registry-unavailable",
                "mcp-upstream-unavailable",
                "mcp-upstream-unauthorized",
                "mcp-protocol-unsupported",
                "rate-limited",
                "mcp-upstream-unavailable",
                "mcp-protocol-unsupported",
                "mcp-capability-removed",
            ]
        );
        for code in codes {
            assert!(ErrorReason::from_wire_reason(code).is_some(), "{code} is not declared in common/v1/error.proto");
        }
    }

    #[test]
    fn only_the_allowlisted_client_headers_are_read() {
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer pgs_sk_caller"));
        headers.insert(header::COOKIE, HeaderValue::from_static("a=b"));
        headers.insert(UPSTREAM_AUTHORIZATION, HeaderValue::from_static("Bearer up"));
        headers.insert(MCP_PROTOCOL_VERSION, HeaderValue::from_static("2025-11-25"));
        let read = client_headers(&headers);
        assert!(read.authorization.is_some());
        assert_eq!(read.version.as_ref().map(HeaderValue::as_bytes), Some(&b"2025-11-25"[..]));
        assert!(read.accept.is_none() && read.session.is_none() && !read.last_event_id);
    }

    #[test]
    fn duplicate_modern_headers_are_seen() {
        let mut headers = HeaderMap::new();
        headers.append("mcp-name", HeaderValue::from_static("a"));
        headers.append("mcp-name", HeaderValue::from_static("b"));
        headers.insert("mcp-method", HeaderValue::from_static("tools/call"));
        headers.insert("mcp-param-region", HeaderValue::from_static("secret-v"));
        headers.insert("x-other", HeaderValue::from_static("o"));
        let read = client_headers(&headers);
        assert_eq!(read.mcp_name, ClientSlot::Duplicate);
        assert_eq!(read.mcp_method, ClientSlot::One(HeaderValue::from_static("tools/call")));
        assert_eq!(read.version_slot, ClientSlot::Absent);
        let text = format!("{read:?}");
        assert!(text.contains("mcp-param-region"), "{text}");
        assert!(!text.contains("secret-v") && !text.contains("x-other"), "{text}");
    }

    #[test]
    fn a_rendered_answer_carries_only_the_server_headers() {
        let response = render(Ok(McpAnswer::Body {
            status: 200,
            content_type: HeaderValue::from_static("application/json"),
            body: bytes::Bytes::from_static(b"{}"),
            session: Some(HeaderValue::from_static("s-1")),
        }));
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        assert_eq!(response.headers()[MCP_SESSION_ID], "s-1");
        let too_many = render(Ok(McpAnswer::TooMany {
            retry_after: Some(HeaderValue::from_static("7")),
        }));
        assert_eq!(too_many.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(too_many.headers()[header::RETRY_AFTER], "7");
    }
}
