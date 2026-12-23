// SPDX-License-Identifier: Apache-2.0

//! The MCP 2026-07-28 request path (SMA-934 spec § 5.2, § 5.18): the checks of a modern request,
//! and the answer to a later unknown version (D15). The checks are in the core; this module counts
//! and answers. It forwards nothing yet.

use bytes::Bytes;
use paigasus_gateway_core::mcp::{ALL_VERSIONS, Class, Direction, Era, JsonRpcError, Kind, Message, ModernHeaders, check_modern_request, error_response, unsupported_version_response};
use serde_json::Value;

use super::proxy::{ClientHeaders, McpAnswer, McpCall, McpProxy, count};
use crate::adapters::http::error::GatewayError;

/// The answer to a `POST` with a version after the newest one the gateway supports (D15).
/// `message` is `None` for a body that does not parse.
pub(super) fn later_unknown(message: Option<&Message>, requested: &str) -> McpAnswer {
    let id = message.filter(|m| m.kind == Kind::Request).and_then(|m| m.id.clone()).unwrap_or(Value::Null);
    count(Era::Modern, Direction::ToServer, Class::ModernRefused.as_str(), "refused");
    McpAnswer::json_rpc(400, &unsupported_version_response(&id, &ALL_VERSIONS, requested))
}

impl McpProxy {
    /// One 2026-07-28 `POST`, after admission.
    ///
    /// # Errors
    ///
    /// None yet: every answer is a JSON-RPC body.
    pub(super) async fn post_modern(&self, _call: &McpCall, headers: ClientHeaders, body: Bytes) -> Result<McpAnswer, GatewayError> {
        let checked = ModernHeaders {
            version: headers.version_slot.as_core(),
            method: headers.mcp_method.as_core(),
            name: headers.mcp_name.as_core(),
        };
        match check_modern_request(&checked, &body) {
            Err(refusal) => {
                count(Era::Modern, Direction::ToServer, refusal.class.as_str(), "refused");
                Ok(McpAnswer::json_rpc(refusal.status, &refusal.body()))
            }
            // The modern forward does not exist yet: nothing goes upstream.
            Ok(request) => {
                let id = request.message.id.unwrap_or(Value::Null);
                Ok(McpAnswer::json_rpc(200, &error_response(&id, &JsonRpcError::UPSTREAM_UNAVAILABLE)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use paigasus_observability::names;

    #[test]
    fn a_later_unknown_version_is_counted_as_a_modern_refusal() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || later_unknown(None, "2026-12-01"));
        let series: Vec<_> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter(|(key, _, _, _)| key.key().name() == names::GATEWAY_MCP_MESSAGES_TOTAL)
            .map(|(key, _, _, v)| (key.key().labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect::<Vec<_>>(), v))
            .collect();
        let want = [("era", "modern"), ("direction", "to_server"), ("class", "modern_refused"), ("outcome", "refused")];
        let want: Vec<_> = want.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        assert_eq!(series, [(want, DebugValue::Counter(1))]);
    }
}
