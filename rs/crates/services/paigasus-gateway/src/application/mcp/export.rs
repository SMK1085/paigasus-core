// SPDX-License-Identifier: Apache-2.0

//! The tool export of `GET /mcp/{label}/tools` (SMA-756 § 5.1.4). The gateway opens its own session
//! with the server of the route, reads every `tools/list` page and closes the session. It applies no
//! policy, no detector and no hiding: the answer is the document that `ImportTools` takes in the
//! MCP format, so it also holds tools whose names are outside the name grammar.
//!
//! With `modern_enabled`, the export first sends the first `tools/list` page as a 2026-07-28 request
//! (SMA-934 § 5.12): empty client capabilities and no session. If the answer is a valid list, the
//! other pages are read the same way, and a later failure is a failure. On any other first answer,
//! the phase 1 sequence runs.
//!
//! The phase 1 steps: `initialize` (no client capabilities, the newest version), `notifications/initialized`,
//! `tools/list` until `nextCursor` is absent, and `DELETE` for the session. The `DELETE` also runs
//! after a failure. The upstream rules of § 5.2 apply: the address check and the status table are in
//! [`McpClients::send`], and every message is parsed strictly. Over the page or byte limit the answer is
//! 502 `mcp-upstream-unavailable`; the detail is in the log only. The route writes no decision event
//! and no history. It counts `gateway_mcp_tool_exports_total{outcome}` and writes one log line.

use std::sync::Arc;

use bytes::Bytes;
use metrics::counter;
use paigasus_gateway_core::mcp::{
    Era, Kind, LEGACY_VERSIONS, META_CLIENT_CAPABILITIES, META_PROTOCOL_VERSION, MODERN_VERSION, ModernMethod, NEWEST_LEGACY_VERSION, parse_message, parse_modern_message, rewrite_list_result,
};
use paigasus_net_guard::redact_url;
use paigasus_observability::names;
use reqwest::Method;
use reqwest::header::HeaderValue;
use secrecy::SecretString;
use serde_json::{Value, json};
use uuid::Uuid;

use super::proxy::{APPLICATION_JSON, CLOSE_SESSION_TIMEOUT, McpProxy, is_event_stream, is_json, refusal_error, request_id};
use super::sse::{RelayCtx, first_response};
use crate::adapters::http::error::GatewayError;
use crate::adapters::mcp::client::McpParamHeaders;
use crate::adapters::mcp::{McpClients, UpstreamRequest, UpstreamResponse};
use crate::domain::mcp::StatusOutcome;
use crate::domain::tool_policy::McpRoute;

/// The `Accept` header of every POST of the export.
const ACCEPT: &str = "application/json, text/event-stream";

/// Why an export failed, for the log and the metric.
enum Failed {
    /// The gateway error for the client.
    Error(GatewayError),
    /// A page or byte limit. The client gets `McpUpstreamUnavailable`.
    Limit(String),
}

impl From<GatewayError> for Failed {
    fn from(e: GatewayError) -> Self {
        Failed::Error(e)
    }
}

/// The cursor of the page after `result`: `Ok(None)` when `nextCursor` is absent or null. `Err` when
/// it is anything else than a non-empty string.
fn next_cursor(result: &Value) -> Result<Option<&str>, ()> {
    match result.get("nextCursor") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(next)) if !next.is_empty() => Ok(Some(next)),
        Some(_) => Err(()),
    }
}

/// The pages of one export, in either era: the tools so far and the bytes of the answers.
#[derive(Default)]
struct Pages {
    tools: Vec<Value>,
    bytes: usize,
}

impl Pages {
    /// Add the page in `reply`, whose answer had `wire` bytes. Returns the cursor of the next page,
    /// or `None` after the last one.
    fn add(&mut self, reply: &Value, wire: usize, max_bytes: usize) -> Result<Option<String>, Failed> {
        // The bytes of the answer: the JSON body, or the data of the SSE event that holds the response.
        self.bytes += wire;
        if self.bytes > max_bytes {
            return Err(Failed::Limit(format!("the pages are over {max_bytes} bytes")));
        }
        let Some(items) = reply["result"]["tools"].as_array() else {
            return Err(GatewayError::McpUpstreamUnavailable.into());
        };
        self.tools.extend(items.iter().cloned());
        match next_cursor(&reply["result"]) {
            Ok(next) => Ok(next.map(str::to_owned)),
            Err(()) => Err(GatewayError::McpUpstreamUnavailable.into()),
        }
    }
}

/// The session of one export.
struct Upstream {
    clients: Arc<McpClients>,
    org: Uuid,
    url: reqwest::Url,
    credential: Option<SecretString>,
    session: Option<HeaderValue>,
    version: Option<HeaderValue>,
}

impl Upstream {
    /// `DELETE` for the session, at most [`CLOSE_SESSION_TIMEOUT`]. A failure is logged only. The
    /// version is known after `initialize`; before it the newest one is sent. The credential goes to
    /// the route URL only.
    async fn close(&mut self) {
        if let Some(session) = self.session.take() {
            close_session_detached(Arc::clone(&self.clients), self.org, self.url.clone(), self.credential.clone(), self.version.clone(), session).await;
        }
    }
}

impl Drop for Upstream {
    /// A client that aborts drops the handler future with the session still open. The close then
    /// runs on its own task, so the server session does not stay open.
    fn drop(&mut self) {
        let Some(session) = self.session.take() else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let (clients, org, url, credential, version) = (Arc::clone(&self.clients), self.org, self.url.clone(), self.credential.clone(), self.version.clone());
        runtime.spawn(close_session(clients, org, url, credential, version, session));
    }
}

/// Run [`close_session`] on its own task and wait for it: a caller that drops this future does not
/// cancel the `DELETE`. The wait is at most [`CLOSE_SESSION_TIMEOUT`].
pub(super) async fn close_session_detached(clients: Arc<McpClients>, org: Uuid, url: reqwest::Url, credential: Option<SecretString>, version: Option<HeaderValue>, session: HeaderValue) {
    let _ = tokio::spawn(close_session(clients, org, url, credential, version, session)).await;
}

/// Send `DELETE` for `session`. The credential goes to `url` only. A failure is logged only.
async fn close_session(clients: Arc<McpClients>, org: Uuid, url: reqwest::Url, credential: Option<SecretString>, version: Option<HeaderValue>, session: HeaderValue) {
    let request = UpstreamRequest {
        method: Method::DELETE,
        body: None,
        accept: None,
        content_type: None,
        session: Some(session),
        version: version.or_else(|| Some(HeaderValue::from_static(NEWEST_LEGACY_VERSION))),
        authorization: credential,
        mcp_method: None,
        mcp_name: None,
        mcp_params: McpParamHeaders::default(),
        request_id: request_id(),
    };
    match tokio::time::timeout(CLOSE_SESSION_TIMEOUT, clients.send(org, &url, request)).await {
        Ok(Ok(_)) => {}
        Ok(Err(refusal)) => tracing::debug!(target_url = %redact_url(url.as_str()), refusal = ?refusal, "MCP session DELETE failed"),
        Err(_) => tracing::debug!(target_url = %redact_url(url.as_str()), "MCP session DELETE timed out"),
    }
}

impl McpProxy {
    /// Read every tool of the server of `route` and return `{"tools": [...]}`, unfiltered.
    ///
    /// # Errors
    ///
    /// 502 `McpUpstreamUnauthorized` when the server answers 401 or 403, and 502
    /// `McpUpstreamUnavailable` for every other upstream failure, a page or byte limit, and a
    /// message that is not the expected answer.
    pub(crate) async fn export_tools(&self, org: Uuid, route: &McpRoute, credential: Option<SecretString>) -> Result<Value, GatewayError> {
        let mut upstream = Upstream {
            clients: Arc::clone(&self.clients),
            org,
            url: route.url.clone(),
            credential,
            session: None,
            version: None,
        };
        let result = self.read_either_era(&mut upstream).await;
        // The session ends after a success and after a failure.
        upstream.close().await;
        let (outcome, answer) = match result {
            Ok(tools) => {
                tracing::info!(org = %org, label = %route.label, tools = tools.len(), "MCP tool export");
                ("ok", Ok(json!({ "tools": tools })))
            }
            Err(Failed::Limit(detail)) => {
                tracing::warn!(org = %org, label = %route.label, target_url = %redact_url(route.url.as_str()), detail = %detail, "MCP tool export over a limit");
                ("limit", Err(GatewayError::McpUpstreamUnavailable))
            }
            Err(Failed::Error(err)) => {
                tracing::warn!(org = %org, label = %route.label, target_url = %redact_url(route.url.as_str()), error = ?err, "MCP tool export failed");
                let outcome = match err {
                    GatewayError::McpUpstreamUnauthorized => "unauthorized",
                    GatewayError::RateLimited { .. } => "too_many",
                    _ => "unavailable",
                };
                (outcome, Err(err))
            }
        };
        counter!(names::GATEWAY_MCP_TOOL_EXPORTS_TOTAL, "outcome" => outcome).increment(1);
        answer
    }

    /// The 2026-07-28 list when `modern_enabled` and the server has one, else the phase 1 sequence.
    async fn read_either_era(&self, up: &mut Upstream) -> Result<Vec<Value>, Failed> {
        if self.modern.enabled
            && let Some(tools) = self.read_tools_modern(up).await?
        {
            return Ok(tools);
        }
        self.read_tools(up).await
    }

    /// Read every page as 2026-07-28 requests (SMA-934 § 5.12). `Ok(None)`: the first answer is not
    /// a valid list, so the server is read with the phase 1 sequence.
    ///
    /// # Errors
    ///
    /// A failure after a valid first page, and a page or byte limit.
    async fn read_tools_modern(&self, up: &Upstream) -> Result<Option<Vec<Value>>, Failed> {
        let (max_pages, max_bytes) = (self.settings.export_max_pages, self.settings.export_max_bytes);
        let mut pages = Pages::default();
        let mut cursor: Option<String> = None;
        for page in 0..max_pages {
            let (reply, wire) = match self.list_modern(up, u64::from(page) + 1, cursor.as_deref()).await {
                // A first page with a bad cursor is not a valid list (P-7).
                Ok((reply, _)) if page == 0 && next_cursor(&reply["result"]).is_err() => {
                    tracing::debug!(target_url = %redact_url(up.url.as_str()), "bad nextCursor in the first MCP 2026-07-28 page; the export uses initialize");
                    return Ok(None);
                }
                Ok(answer) => answer,
                // The first page decides (P-7): no answer of the probe is a failure of the export.
                Err(Failed::Error(err)) if page == 0 => {
                    tracing::debug!(target_url = %redact_url(up.url.as_str()), error = ?err, "no MCP 2026-07-28 list; the export uses initialize");
                    return Ok(None);
                }
                Err(failed) => return Err(failed),
            };
            cursor = pages.add(&reply, wire, max_bytes)?;
            if cursor.is_none() {
                return Ok(Some(pages.tools));
            }
        }
        Err(Failed::Limit(format!("the list has more than {max_pages} pages")))
    }

    /// One 2026-07-28 `tools/list` request. No session goes out, and none of the answer is kept.
    /// Returns the response object and its bytes. An answer that is not a valid list is
    /// `McpUpstreamUnavailable`.
    async fn list_modern(&self, up: &Upstream, id: u64, cursor: Option<&str>) -> Result<(Value, usize), Failed> {
        let id = Value::from(id);
        let mut params = json!({
            "_meta": {
                (META_PROTOCOL_VERSION): MODERN_VERSION,
                "io.modelcontextprotocol/clientInfo": {"name": "paigasus-gateway", "version": env!("CARGO_PKG_VERSION")},
                (META_CLIENT_CAPABILITIES): {},
            },
        });
        if let Some(cursor) = cursor {
            params["cursor"] = Value::from(cursor);
        }
        let method = ModernMethod::ToolsList.wire();
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let request = UpstreamRequest {
            session: None,
            version: Some(HeaderValue::from_static(MODERN_VERSION)),
            mcp_method: Some(HeaderValue::from_static(method)),
            ..self.request(up, Some(Bytes::from(body.to_string())), Method::POST)
        };
        let response = self.clients.send(up.org, &up.url, request).await.map_err(refusal_error)?;
        handled(&response)?;
        let bytes = self.answer_bytes(up, response, &id, Era::Modern, None).await?;
        let reply = parse_modern_message(&bytes).map_err(|_| GatewayError::McpUpstreamUnavailable)?;
        // The core rule says what a finished list is (`resultType`, D10); the rewrite is not used.
        let valid = reply.kind == Kind::Response && reply.id.as_ref() == Some(&id) && reply.value.get("result").is_some_and(|r| r["tools"].is_array() && rewrite_list_result(r, 0).is_some());
        if !valid {
            return Err(GatewayError::McpUpstreamUnavailable.into());
        }
        Ok((reply.value, bytes.len()))
    }

    async fn read_tools(&self, up: &mut Upstream) -> Result<Vec<Value>, Failed> {
        let init = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": NEWEST_LEGACY_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "paigasus-gateway", "version": env!("CARGO_PKG_VERSION")},
            },
        });
        // `call` stores the session before it checks the reply, so a bad reply still closes it.
        let (reply, _, _) = self.call(up, &init, &Value::from(1)).await?;
        let version = reply["result"]["protocolVersion"]
            .as_str()
            .filter(|v| LEGACY_VERSIONS.contains(v))
            .ok_or(GatewayError::McpUpstreamUnavailable)?;
        up.version = Some(HeaderValue::from_str(version).map_err(|_| GatewayError::McpUpstreamUnavailable)?);

        self.notify(up, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await?;

        let (max_pages, max_bytes) = (self.settings.export_max_pages, self.settings.export_max_bytes);
        let mut pages = Pages::default();
        let mut cursor: Option<String> = None;
        for page in 0..max_pages {
            let id = Value::from(u64::from(page) + 2);
            let params = cursor.as_ref().map_or_else(|| json!({}), |c| json!({ "cursor": c }));
            let request = json!({"jsonrpc": "2.0", "id": id, "method": "tools/list", "params": params});
            let (reply, _, wire) = self.call(up, &request, &id).await?;
            cursor = pages.add(&reply, wire, max_bytes)?;
            if cursor.is_none() {
                return Ok(pages.tools);
            }
        }
        Err(Failed::Limit(format!("the list has more than {max_pages} pages")))
    }

    fn request(&self, up: &Upstream, body: Option<Bytes>, method: Method) -> UpstreamRequest {
        UpstreamRequest {
            method,
            body,
            accept: Some(HeaderValue::from_static(ACCEPT)),
            content_type: Some(HeaderValue::from_static(APPLICATION_JSON)),
            session: up.session.clone(),
            version: up.version.clone(),
            authorization: up.credential.clone(),
            mcp_method: None,
            mcp_name: None,
            mcp_params: McpParamHeaders::default(),
            request_id: request_id(),
        }
    }

    /// One JSON-RPC request. The answer is one JSON body or an SSE answer that holds the response.
    /// Returns the response object and the session of the answer. An error response, a response
    /// with another id and a message that is not a response give `McpUpstreamUnavailable`.
    async fn call(&self, up: &mut Upstream, body: &Value, id: &Value) -> Result<(Value, Option<HeaderValue>, usize), Failed> {
        let request = self.request(up, Some(Bytes::from(body.to_string())), Method::POST);
        let response = self.clients.send(up.org, &up.url, request).await.map_err(refusal_error)?;
        handled(&response)?;
        let session = response.head.session.clone();
        // The session is known from here: a later failure closes it, also a bad `initialize` reply.
        if up.session.is_none() {
            up.session = session.clone();
        }
        let bytes = self.answer_bytes(up, response, id, Era::Legacy, session.clone().or_else(|| up.session.clone())).await?;
        let message = parse_message(&bytes).map_err(|_| GatewayError::McpUpstreamUnavailable)?;
        if message.kind != Kind::Response || message.id.as_ref() != Some(id) || message.value.get("result").is_none() {
            return Err(GatewayError::McpUpstreamUnavailable.into());
        }
        Ok((message.value, session, bytes.len()))
    }

    /// The bytes of the message that answers request `id`: the JSON body, or the data of the SSE
    /// event that holds the response.
    async fn answer_bytes(&self, up: &Upstream, response: UpstreamResponse, id: &Value, era: Era, session: Option<HeaderValue>) -> Result<Bytes, Failed> {
        let content_type = response.head.content_type.clone();
        if is_event_stream(content_type.as_ref()) {
            let ctx = RelayCtx {
                clients: self.clients.clone(),
                org: up.org,
                url: up.url.clone(),
                session,
                version: match era {
                    Era::Legacy => up.version.clone(),
                    Era::Modern => Some(HeaderValue::from_static(MODERN_VERSION)),
                },
                authorization: up.credential.clone(),
                idle_timeout: self.settings.sse_idle_timeout,
                // The SSE answer is one response, so it ends at the `json_timeout_ms` deadline of
                // the request.
                max_stream: response.time_left(),
                max_event_bytes: self.settings.max_event_bytes,
                era,
                _guard: None,
            };
            Ok(first_response(response.into_stream(), id.clone(), ctx).await.ok_or(GatewayError::McpUpstreamUnavailable)?)
        } else if is_json(content_type.as_ref()) {
            Ok(response.read_capped(self.settings.max_response_bytes).await.map_err(refusal_error)?)
        } else {
            Err(GatewayError::McpUpstreamUnavailable.into())
        }
    }

    /// A notification. The server answers 202; any other success status is accepted, and its body is dropped.
    async fn notify(&self, up: &Upstream, body: &Value) -> Result<(), Failed> {
        let request = self.request(up, Some(Bytes::from(body.to_string())), Method::POST);
        let response = self.clients.send(up.org, &up.url, request).await.map_err(refusal_error)?;
        match response.outcome {
            StatusOutcome::Handle | StatusOutcome::Accepted202 => Ok(()),
            StatusOutcome::TooMany => Err(too_many(response.head.retry_after.as_ref())),
            _ => Err(GatewayError::McpUpstreamUnavailable.into()),
        }
    }
}

/// The answer to a request must be a 200: a 429 passes, every other status is `McpUpstreamUnavailable`.
fn handled(response: &UpstreamResponse) -> Result<(), Failed> {
    match response.outcome {
        StatusOutcome::Handle => Ok(()),
        StatusOutcome::TooMany => Err(too_many(response.head.retry_after.as_ref())),
        _ => Err(GatewayError::McpUpstreamUnavailable.into()),
    }
}

/// § 5.2.5: a 429 passes with the server's `Retry-After` (whole seconds; a date or no value gives 1).
fn too_many(retry_after: Option<&HeaderValue>) -> Failed {
    let secs = retry_after.and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(1);
    GatewayError::RateLimited { retry_after_secs: secs }.into()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures::FutureExt;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    use super::*;
    use crate::config::{McpConfig, PrivateTarget};

    /// A caller that drops the close future after one poll does not cancel the `DELETE`.
    #[tokio::test]
    async fn a_dropped_close_still_sends_the_delete() {
        let listener = TcpListener::bind("[::1]:0").await.expect("bind a loopback listener");
        let url = reqwest::Url::parse(&format!("http://{}/mcp", listener.local_addr().unwrap())).unwrap();
        let org = Uuid::from_u128(7);
        let cfg = McpConfig {
            enabled: true,
            private_target: vec![PrivateTarget {
                org,
                cidrs: vec!["::1/128".to_owned()],
            }],
            ..McpConfig::default()
        };
        let clients = Arc::new(McpClients::build(&cfg, Vec::new(), Arc::new(paigasus_net_guard::SystemLookup)).expect("the MCP clients build"));
        let mut close = Box::pin(close_session_detached(clients, org, url, None, None, HeaderValue::from_static("s-dropped")));
        assert!(close.as_mut().now_or_never().is_none(), "the close waits for the answer");
        drop(close);
        let (mut conn, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept()).await.expect("a connection in 2 s").expect("accept");
        let mut buf = vec![0u8; 2048];
        let n = tokio::time::timeout(Duration::from_secs(2), conn.read(&mut buf)).await.expect("bytes in 2 s").expect("read");
        let text = String::from_utf8_lossy(&buf[..n]).to_lowercase();
        assert!(text.starts_with("delete "), "{text}");
        assert!(text.contains("s-dropped"), "{text}");
    }
}
