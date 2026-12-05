// SPDX-License-Identifier: Apache-2.0

//! The screen client (SMA-793 spec §5.4): it sends one high-risk tool call to the gateway route
//! `POST /v1/agent-tool-calls/screen` and reads the findings.
//!
//! Each message text is cut to [`MAX_MESSAGE_BYTES`] before the send, and a body over
//! [`MAX_REQUEST_BYTES`] is refused with 413 before the send. [`SCREEN_TIMEOUT`] bounds each call,
//! the body read included.
//!
//! The call uses the gateway key of the agent host (`Authorization: Bearer <key>`) and the HTTP
//! client of the gateway model adapter. The org is the org of the key scope; the body has no org.
//! Every failure is an error: a transport error, a status that is not 2xx, a time-out, and an
//! answer that does not parse. The decision turns each one into Deny (A2).
//!
//! The arguments and the message text go to the gateway only. This client writes no log line, and
//! no error text holds the request body, the answer body, the URL or the key.

use std::time::Duration;

use paigasus_agent_host_core::permission::{Detection, ScreenCallError, ScreenFinding, ScreenResult, Severity, ToolCall, ToolCallScreen};
use serde::{Deserialize, Serialize};

use crate::adapters::helikon::gateway_model::GatewayKey;

/// The path of the screen route on the gateway. `GET` on the same path is the health call.
pub const SCREEN_PATH: &str = "/v1/agent-tool-calls/screen";

/// The largest answer that the client reads. A larger answer is a decode error.
pub const MAX_RESPONSE_BYTES: usize = 64 * 1024;

/// The most bytes of each message text in a request. A longer text is cut on a char boundary
/// before the send. It is the gateway's default `judge.max_message_bytes`: the gateway cuts to that
/// value too. Three texts, each at most 6 bytes in JSON for each byte (`\u0001`), take at most
/// 3 * 16384 * 6 = 294912 bytes, which is far below [`MAX_REQUEST_BYTES`]. So a cut text alone never
/// makes a request too large.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024;

/// The most bytes of a request body: the gateway's default `max_request_bytes` (1 MiB). A larger
/// body (large arguments or a large tool schema) is refused before the send with
/// `Refused(413)`, the status that the gateway would send.
pub const MAX_REQUEST_BYTES: usize = 1_048_576;

/// The total time limit of one screen call or one health call, the body read included. The read
/// time-out of the gateway client applies to each read only, so a gateway that sends one byte at a
/// time would never end the call without this bound.
pub const SCREEN_TIMEOUT: Duration = Duration::from_secs(5);

/// The body of one screen request. The gateway refuses an unknown field.
#[derive(Serialize)]
struct ScreenRequest<'a> {
    tool: &'a str,
    args: &'a serde_json::Value,
    tool_schema: Option<&'a serde_json::Value>,
    messages: RequestMessages<'a>,
    session: RequestSession,
    principal: String,
}

#[derive(Serialize)]
struct RequestMessages<'a> {
    instructions: &'a str,
    first_user: &'a str,
    /// `None` (JSON `null`) when the latest turn is empty or is the first turn.
    latest_user: Option<&'a str>,
}

/// `text` cut to at most [`MAX_MESSAGE_BYTES`], on a char boundary.
fn cut(text: &str) -> &str {
    if text.len() <= MAX_MESSAGE_BYTES {
        return text;
    }
    let mut end = MAX_MESSAGE_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[derive(Serialize)]
struct RequestSession {
    thread: String,
    turn: i64,
}

/// The answer of the gateway. Unknown fields are ignored; a missing field is a decode error.
#[derive(Deserialize)]
struct ScreenResponse {
    detection: String,
    findings: Vec<ResponseFinding>,
}

#[derive(Deserialize)]
struct ResponseFinding {
    kind: String,
    severity: String,
    detector: String,
}

fn decode(what: &str) -> ScreenCallError {
    ScreenCallError::Decode(what.to_owned())
}

fn severity_of(text: &str) -> Result<Severity, ScreenCallError> {
    match text {
        "info" => Ok(Severity::Info),
        "low" => Ok(Severity::Low),
        "medium" => Ok(Severity::Medium),
        "high" => Ok(Severity::High),
        _ => Err(decode("a finding has an unknown severity")),
    }
}

/// Parse the answer body. An unknown detection state or severity is an error, never a default.
fn parse_response(body: &[u8]) -> Result<ScreenResult, ScreenCallError> {
    // The serde error text can quote the body, so only a fixed text goes into the error.
    let r: ScreenResponse = serde_json::from_slice(body).map_err(|_| decode("the answer is not the screen JSON"))?;
    let detection = match r.detection.as_str() {
        "on" => Detection::On,
        "disabled" => Detection::Disabled,
        _ => return Err(decode("the answer has an unknown detection state")),
    };
    let findings = r
        .findings
        .into_iter()
        .map(|f| {
            Ok(ScreenFinding {
                severity: severity_of(&f.severity)?,
                kind: f.kind,
                detector: f.detector,
            })
        })
        .collect::<Result<Vec<_>, ScreenCallError>>()?;
    Ok(ScreenResult { detection, findings })
}

/// A transport error with no URL in its text.
fn transport(e: reqwest::Error) -> ScreenCallError {
    if e.is_timeout() {
        return ScreenCallError::Timeout;
    }
    ScreenCallError::Unavailable(e.without_url().to_string())
}

/// The `ToolCallScreen` over the gateway route.
pub struct GatewayToolCallScreen {
    client: reqwest::Client,
    url: String,
    key: GatewayKey,
}

impl std::fmt::Debug for GatewayToolCallScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayToolCallScreen").finish_non_exhaustive()
    }
}

impl GatewayToolCallScreen {
    /// `client` is the gateway client (`gateway_client`), `base_url` the `[gateway] base_url` and
    /// `key` the gateway key (`read_key`).
    #[must_use]
    pub fn new(client: reqwest::Client, base_url: String, key: GatewayKey) -> Self {
        let url = format!("{}{SCREEN_PATH}", base_url.trim_end_matches('/'));
        Self { client, url, key }
    }

    /// The boot health call: `GET` on the route. The gateway answers 204 after the authentication
    /// and the `ScreenToolCalls` check.
    ///
    /// # Errors
    ///
    /// [`ScreenCallError`] for a transport error, a time-out or a status that is not 2xx.
    pub async fn health(&self) -> Result<(), ScreenCallError> {
        let response = self.client.get(&self.url).bearer_auth(self.key.as_str()).timeout(SCREEN_TIMEOUT).send().await.map_err(transport)?;
        let status = response.status();
        if !status.is_success() {
            return Err(ScreenCallError::Refused(status.as_u16()));
        }
        Ok(())
    }

    /// Read the answer body, at most [`MAX_RESPONSE_BYTES`].
    async fn body(mut response: reqwest::Response) -> Result<Vec<u8>, ScreenCallError> {
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport)? {
            if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(decode("the answer is too large"));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }
}

#[async_trait::async_trait]
impl ToolCallScreen for GatewayToolCallScreen {
    async fn screen(&self, call: &ToolCall) -> Result<ScreenResult, ScreenCallError> {
        let m = &call.messages;
        let latest = (!m.latest_user.is_empty() && m.latest_user != m.first_user).then(|| cut(&m.latest_user));
        let request = ScreenRequest {
            tool: &call.tool,
            args: &call.args,
            tool_schema: call.schema.as_deref(),
            messages: RequestMessages {
                instructions: cut(&m.instructions),
                first_user: cut(&m.first_user),
                latest_user: latest,
            },
            session: RequestSession {
                thread: call.thread.uuid().hyphenated().to_string(),
                turn: call.turn,
            },
            principal: call.principal.as_prn().canonical(),
        };
        // A `Value` always serializes. The size check comes before the send: a body that the
        // gateway would refuse never leaves the host.
        let body = serde_json::to_vec(&request).map_err(|_| decode("the request does not serialize"))?;
        if body.len() > MAX_REQUEST_BYTES {
            return Err(ScreenCallError::Refused(413));
        }
        let response = self
            .client
            .post(&self.url)
            .bearer_auth(self.key.as_str())
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .timeout(SCREEN_TIMEOUT)
            .body(body)
            .send()
            .await
            .map_err(transport)?;
        let status = response.status();
        if !status.is_success() {
            return Err(ScreenCallError::Refused(status.as_u16()));
        }
        let body = Self::body(response).await?;
        parse_response(&body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_state_or_severity_is_a_decode_error() {
        let ok = parse_response(br#"{"detection":"on","findings":[{"kind":"k","severity":"high","detector":"d"}],"max_severity":3}"#).unwrap();
        assert_eq!(ok.detection, Detection::On);
        assert_eq!(
            ok.findings,
            vec![ScreenFinding {
                kind: "k".into(),
                severity: Severity::High,
                detector: "d".into()
            }]
        );
        let off = parse_response(br#"{"detection":"disabled","findings":[],"max_severity":-1}"#).unwrap();
        assert_eq!(off.detection, Detection::Disabled);
        for (bad, why) in [
            (r#"{"detection":"maybe","findings":[]}"#, "state"),
            (r#"{"detection":"on","findings":[{"kind":"k","severity":"critical","detector":"d"}]}"#, "severity"),
            (r#"{"detection":"on","findings":[{"kind":"k","severity":"","detector":"d"}]}"#, "severity"),
            (r#"{"detection":"on"}"#, "missing findings"),
            (r#"{"findings":[]}"#, "missing detection"),
            (r#"{"detection":"on","findings":[{"kind":"k","severity":"low"}]}"#, "missing detector"),
            ("not json", "not JSON"),
            ("", "empty"),
        ] {
            assert!(matches!(parse_response(bad.as_bytes()), Err(ScreenCallError::Decode(_))), "{why}: {bad}");
        }
    }

    #[test]
    fn a_decode_error_does_not_quote_the_body() {
        let err = parse_response(br#"{"detection":"zq-body-marker","findings":[]}"#).unwrap_err();
        assert!(!err.to_string().contains("zq-body-marker"), "{err}");
        let err = parse_response(br#"{"detection": 7, "x": "zq-body-marker"}"#).unwrap_err();
        assert!(!err.to_string().contains("zq-body-marker"), "{err}");
    }
}
