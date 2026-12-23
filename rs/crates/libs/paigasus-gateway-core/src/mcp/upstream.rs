// SPDX-License-Identifier: Apache-2.0
//! The era of an upstream answer (SMA-934 spec § 5.10, D9, D16).
//!
//! The gateway forwards a modern request without knowing the era of the upstream server. The proxy
//! and the export read the answer with [`upstream_era`], so they cannot disagree.

use serde_json::Value;

use super::answer::JsonRpcError;
use super::initialize::MODERN_VERSIONS;
use super::message::{Message, parse_modern_message, parse_null_id_error};
use super::modern::ModernMethod;

/// The error codes of the table that [`JsonRpcError`] does not name.
const MISSING_CAPABILITY: i64 = -32021;
const UNSUPPORTED_VERSION: i64 = -32022;

/// What an upstream answer says about the era of the upstream server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EraSignal {
    /// The server's answer. A stateless legacy server that ignored the version header also reads
    /// as this (D10).
    Modern,
    /// A legacy server. The client gets the legacy answer (D16).
    Legacy,
    /// The status says nothing about the era.
    NotEvidence,
    /// A 200 body that is not JSON-RPC.
    Malformed,
}

/// Read the era of the answer to a `method` request. `body` is one JSON-RPC message. The function
/// does not read it for a status that is not 200, 400, 404 or 405.
#[must_use]
pub fn upstream_era(method: ModernMethod, status: u16, body: &[u8]) -> EraSignal {
    match status {
        200 => success(method, body),
        400 | 404 | 405 => refusal(status, body),
        _ => EraSignal::NotEvidence,
    }
}

fn success(method: ModernMethod, body: &[u8]) -> EraSignal {
    let Ok(message) = parse_modern_message(body) else {
        return EraSignal::Malformed;
    };
    if method != ModernMethod::Discover {
        return EraSignal::Modern;
    }
    let legacy = match message.value.get("result") {
        Some(result) => !names_the_modern_version(result.get("supportedVersions")),
        None => error_code(&message) == Some(JsonRpcError::METHOD_NOT_FOUND.code),
    };
    if legacy { EraSignal::Legacy } else { EraSignal::Modern }
}

/// A 400, 404 or 405: only a recognized modern error is modern (D9).
fn refusal(status: u16, body: &[u8]) -> EraSignal {
    // A server that could not read the request id answers with a `null` id.
    let Ok(message) = parse_modern_message(body).or_else(|_| parse_null_id_error(body)) else {
        return EraSignal::Legacy;
    };
    let modern = match (status, error_code(&message)) {
        (_, Some(code)) if code == JsonRpcError::HEADER_MISMATCH.code || code == MISSING_CAPABILITY => true,
        (400, Some(UNSUPPORTED_VERSION)) => names_the_modern_version(message.value.get("error").and_then(|e| e.get("data")).and_then(|d| d.get("supported"))),
        (404, Some(code)) => code == JsonRpcError::METHOD_NOT_FOUND.code,
        _ => false,
    };
    if modern { EraSignal::Modern } else { EraSignal::Legacy }
}

fn error_code(message: &Message) -> Option<i64> {
    message.value.get("error")?.get("code")?.as_i64()
}

fn names_the_modern_version(versions: Option<&Value>) -> bool {
    versions
        .and_then(Value::as_array)
        .is_some_and(|a| a.iter().filter_map(Value::as_str).any(|v| MODERN_VERSIONS.contains(&v)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const METHODS: [ModernMethod; 3] = [ModernMethod::Discover, ModernMethod::ToolsList, ModernMethod::ToolsCall];

    fn result(result: &str) -> String {
        format!(r#"{{"jsonrpc":"2.0","id":1,"result":{result}}}"#)
    }

    fn error(code: i64) -> String {
        format!(r#"{{"jsonrpc":"2.0","id":1,"error":{{"code":{code},"message":"m"}}}}"#)
    }

    fn unsupported(data: &str) -> String {
        format!(r#"{{"jsonrpc":"2.0","id":1,"error":{{"code":-32022,"message":"m"{data}}}}}"#)
    }

    /// Check the signal of `body` for every method.
    fn all(status: u16, body: &str, want: &EraSignal) {
        for method in METHODS {
            assert_eq!(&upstream_era(method, status, body.as_bytes()), want, "{method:?} {status} {body}");
        }
    }

    #[test]
    fn row_1_200_result() {
        for method in [ModernMethod::ToolsList, ModernMethod::ToolsCall] {
            for r in [
                r#"{"content":[]}"#,
                r#"{"content":[],"resultType":"complete"}"#,
                r#"{"tools":[]}"#,
                r#"{"tools":[],"resultType":"complete"}"#,
            ] {
                assert_eq!(upstream_era(method, 200, result(r).as_bytes()), EraSignal::Modern, "{method:?} {r}");
            }
        }
        let discover = |r: &str| upstream_era(ModernMethod::Discover, 200, result(r).as_bytes());
        assert_eq!(discover(r#"{"supportedVersions":["2026-07-28"]}"#), EraSignal::Modern);
        assert_eq!(discover(r#"{"supportedVersions":["2025-11-25","2026-07-28"]}"#), EraSignal::Modern);
        for r in [
            r#"{"supportedVersions":["2025-11-25"]}"#,
            r#"{"supportedVersions":[]}"#,
            r#"{"supportedVersions":"2026-07-28"}"#,
            r#"{}"#,
        ] {
            assert_eq!(discover(r), EraSignal::Legacy, "{r}");
        }
    }

    #[test]
    fn row_2_200_error() {
        let signal = |method, code| upstream_era(method, 200, error(code).as_bytes());
        assert_eq!(signal(ModernMethod::ToolsCall, -32602), EraSignal::Modern);
        assert_eq!(signal(ModernMethod::Discover, -32601), EraSignal::Legacy);
        assert_eq!(signal(ModernMethod::Discover, -32602), EraSignal::Modern);
        assert_eq!(signal(ModernMethod::ToolsList, -32601), EraSignal::Modern);
        assert_eq!(signal(ModernMethod::ToolsCall, -32601), EraSignal::Modern);
    }

    #[test]
    fn row_3_32022_with_the_modern_version() {
        all(400, &unsupported(r#","data":{"supported":["2025-11-25","2026-07-28"]}"#), &EraSignal::Modern);
    }

    #[test]
    fn row_4_32022_with_legacy_versions() {
        for data in [
            r#","data":{"supported":["2025-11-25","2025-06-18"]}"#,
            r#","data":{"supported":[]}"#,
            r#","data":{"supported":"2026-07-28"}"#,
            r#","data":{}"#,
            "",
        ] {
            all(400, &unsupported(data), &EraSignal::Legacy);
        }
    }

    #[test]
    fn row_5_32020_32021_and_404_32601() {
        for (status, code) in [(400, -32020), (400, -32021), (404, -32020), (404, -32021), (405, -32020), (405, -32021), (404, -32601)] {
            all(status, &error(code), &EraSignal::Modern);
            all(status, &error(code).replace(r#""id":1"#, r#""id":null"#), &EraSignal::Modern);
        }
    }

    #[test]
    fn row_6_other_bodies_on_400_404_405() {
        for status in [400, 404, 405] {
            for body in ["", "Bad Request: text/plain", r#"{"error":"x"}"#, "[]", &error(-32600), &error(-32602), &error(-32000), &result("{}")] {
                all(status, body, &EraSignal::Legacy);
            }
        }
        // A modern code on another status is another body.
        for (status, code) in [(400, -32601), (405, -32601)] {
            all(status, &error(code), &EraSignal::Legacy);
        }
        all(404, &unsupported(r#","data":{"supported":["2026-07-28"]}"#), &EraSignal::Legacy);
    }

    #[test]
    fn row_7_not_evidence() {
        for status in [401, 403, 429, 418, 301, 202, 500, 503] {
            for body in [String::new(), error(-32020), error(-32601), result("{}")] {
                all(status, &body, &EraSignal::NotEvidence);
            }
        }
    }

    #[test]
    fn row_8_200_not_json_rpc() {
        for body in ["", "<html>", r#"{"error":"x"}"#, "[]", r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32601,"message":"m"}}"#] {
            all(200, body, &EraSignal::Malformed);
        }
    }
}
