// SPDX-License-Identifier: Apache-2.0
//! The MCP allowlists: the legacy table (spec § 5.4.2) and the 2026-07-28 table (SMA-934 § 5.6). One
//! `match` on (era, direction, kind, method). No default arm forwards.

use super::era::Era;
use super::message::{Kind, Message};

/// Which way a message travels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    ToServer,
    ToClient,
}

/// A row of the allowlist tables. `as_str` is a metric label value: keep it snake case and stable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Class {
    Initialize,
    InitializeResult,
    Initialized,
    Ping,
    Cancelled,
    Progress,
    ToolsList,
    ToolsCall,
    ToolsListChanged,
    ClientRefused,
    ServerRequestRefused,
    OtherNotification,
    Response,
    Discover,
    ModernRefused,
    ServerRequestOnModernStream,
}

impl Class {
    /// Every class, for a metric primer. A new variant fails `as_str` to compile; add it here too
    /// (the `every_class_is_listed_once` test counts them).
    pub const ALL: [Class; 16] = [
        Self::Initialize,
        Self::InitializeResult,
        Self::Initialized,
        Self::Ping,
        Self::Cancelled,
        Self::Progress,
        Self::ToolsList,
        Self::ToolsCall,
        Self::ToolsListChanged,
        Self::ClientRefused,
        Self::ServerRequestRefused,
        Self::OtherNotification,
        Self::Response,
        Self::Discover,
        Self::ModernRefused,
        Self::ServerRequestOnModernStream,
    ];

    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Initialize => "initialize",
            Self::InitializeResult => "initialize_result",
            Self::Initialized => "initialized",
            Self::Ping => "ping",
            Self::Cancelled => "cancelled",
            Self::Progress => "progress",
            Self::ToolsList => "tools_list",
            Self::ToolsCall => "tools_call",
            Self::ToolsListChanged => "tools_list_changed",
            Self::ClientRefused => "client_refused",
            Self::ServerRequestRefused => "server_request_refused",
            Self::OtherNotification => "other_notification",
            Self::Response => "response",
            Self::Discover => "discover",
            Self::ModernRefused => "modern_refused",
            Self::ServerRequestOnModernStream => "server_request_on_modern_stream",
        }
    }
}

/// What the gateway does with a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Send the original bytes on.
    Forward,
    /// Re-serialise a rewritten value and send it on.
    Rewrite,
    /// Decide, then forward or refuse (`tools/call`).
    Decide,
    /// Answer the client `-32601`. Do not forward.
    AnswerMethodNotFound,
    /// Answer the server's `ping` with `{"result":{}}`.
    AnswerPingToServer,
    /// Answer the server `-32601`. Do not forward.
    AnswerMethodNotFoundToServer,
    /// Answer HTTP 202. Drop the message.
    Accept202,
    /// Drop the message and count it.
    Drop,
    /// Answer the client `-32600`. Do not forward.
    AnswerInvalidRequest,
    /// Do not answer and do not forward. End the held call as a malformed upstream result.
    EndCall,
}

/// Classify one parsed legacy message. See [`classify_in`].
#[must_use]
pub fn classify(direction: Direction, m: &Message, pending_initialize: bool) -> (Class, Route) {
    classify_in(Era::Legacy, direction, m, pending_initialize)
}

/// Classify one parsed message of `era`. `pending_initialize` marks a response to the `initialize`
/// request that the gateway forwarded. The modern table has no `initialize`, so it ignores it.
#[must_use]
pub fn classify_in(era: Era, direction: Direction, m: &Message, pending_initialize: bool) -> (Class, Route) {
    use Direction::{ToClient, ToServer};
    use Era::{Legacy, Modern};
    let method = m.method.as_deref();
    match (era, direction, m.kind, method) {
        (Legacy, ToServer, Kind::Request, Some("initialize")) => (Class::Initialize, Route::Rewrite),
        (Legacy, ToClient, Kind::Response, None) if pending_initialize => (Class::InitializeResult, Route::Rewrite),
        (Legacy, ToServer, Kind::Notification, Some("notifications/initialized")) => (Class::Initialized, Route::Forward),
        (Legacy, ToServer, Kind::Request, Some("ping")) => (Class::Ping, Route::Forward),
        (Legacy, ToClient, Kind::Request, Some("ping")) => (Class::Ping, Route::AnswerPingToServer),
        (Legacy, _, Kind::Notification, Some("notifications/cancelled")) => (Class::Cancelled, Route::Forward),
        (Legacy, _, Kind::Notification, Some("notifications/progress")) => (Class::Progress, Route::Forward),
        (Legacy, ToServer, Kind::Request, Some("tools/list")) => (Class::ToolsList, Route::Forward),
        (Legacy, ToServer, Kind::Request, Some("tools/call")) => (Class::ToolsCall, Route::Decide),
        (Legacy, ToClient, Kind::Notification, Some("notifications/tools/list_changed")) => (Class::ToolsListChanged, Route::Forward),
        (Legacy, ToServer, Kind::Request, _) => (Class::ClientRefused, Route::AnswerMethodNotFound),
        (Legacy, ToClient, Kind::Request, _) => (Class::ServerRequestRefused, Route::AnswerMethodNotFoundToServer),
        (Legacy, ToServer, Kind::Notification, _) => (Class::OtherNotification, Route::Accept202),
        (Legacy, ToClient, Kind::Notification, _) => (Class::OtherNotification, Route::Drop),
        (Legacy, ToServer, Kind::Response, _) => (Class::Response, Route::Accept202),
        // A server response to a request the gateway forwarded. The service screens a `tools/list`
        // and a `tools/call` result itself, and drops a response whose id it did not issue.
        (Legacy, ToClient, Kind::Response, _) => (Class::Response, Route::Forward),
        (Modern, ToServer, Kind::Request, Some("server/discover")) => (Class::Discover, Route::Forward),
        (Modern, ToServer, Kind::Request, Some("tools/list")) => (Class::ToolsList, Route::Forward),
        (Modern, ToServer, Kind::Request, Some("tools/call")) => (Class::ToolsCall, Route::Decide),
        (Modern, ToServer, Kind::Request, _) => (Class::ModernRefused, Route::AnswerMethodNotFound),
        (Modern, ToServer, Kind::Notification | Kind::Response, _) => (Class::ModernRefused, Route::AnswerInvalidRequest),
        (Modern, ToClient, Kind::Notification, Some("notifications/progress")) => (Class::Progress, Route::Forward),
        (Modern, ToClient, Kind::Notification, _) => (Class::OtherNotification, Route::Drop),
        (Modern, ToClient, Kind::Request, _) => (Class::ServerRequestOnModernStream, Route::EndCall),
        // As on the legacy path, the service matches the response id itself.
        (Modern, ToClient, Kind::Response, _) => (Class::Response, Route::Forward),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    #[test]
    fn every_class_is_listed_once() {
        let labels: BTreeSet<&str> = Class::ALL.iter().map(Class::as_str).collect();
        assert_eq!(labels.len(), 16, "{labels:?}");
        // An exhaustive match: a new variant does not compile until it is placed here and in `ALL`.
        for c in Class::ALL {
            match c {
                Class::Initialize
                | Class::InitializeResult
                | Class::Initialized
                | Class::Ping
                | Class::Cancelled
                | Class::Progress
                | Class::ToolsList
                | Class::ToolsCall
                | Class::ToolsListChanged
                | Class::ClientRefused
                | Class::ServerRequestRefused
                | Class::OtherNotification
                | Class::Response
                | Class::Discover
                | Class::ModernRefused
                | Class::ServerRequestOnModernStream => {}
            }
        }
    }
    use super::*;
    use crate::mcp::parse_message;
    use Direction::{ToClient, ToServer};

    fn msg(raw: &str) -> Message {
        parse_message(raw.as_bytes()).unwrap()
    }
    fn req(method: &str) -> Message {
        msg(&format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}"}}"#))
    }
    fn note(method: &str) -> Message {
        msg(&format!(r#"{{"jsonrpc":"2.0","method":"{method}"}}"#))
    }
    fn resp() -> Message {
        msg(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#)
    }

    // Row numbers follow the order of the `Class` variants (13 rows).
    #[test]
    fn row_1_initialize() {
        assert_eq!(classify(ToServer, &req("initialize"), false), (Class::Initialize, Route::Rewrite));
    }
    #[test]
    fn row_2_initialize_result() {
        assert_eq!(classify(ToClient, &resp(), true), (Class::InitializeResult, Route::Rewrite));
        assert_eq!(classify(ToClient, &resp(), false), (Class::Response, Route::Forward));
    }
    #[test]
    fn row_3_initialized() {
        assert_eq!(classify(ToServer, &note("notifications/initialized"), false), (Class::Initialized, Route::Forward));
    }
    #[test]
    fn row_4_ping() {
        assert_eq!(classify(ToServer, &req("ping"), false), (Class::Ping, Route::Forward));
        assert_eq!(classify(ToClient, &req("ping"), false), (Class::Ping, Route::AnswerPingToServer));
    }
    #[test]
    fn row_5_cancelled() {
        for d in [ToServer, ToClient] {
            assert_eq!(classify(d, &note("notifications/cancelled"), false), (Class::Cancelled, Route::Forward));
        }
    }
    #[test]
    fn row_6_progress() {
        for d in [ToServer, ToClient] {
            assert_eq!(classify(d, &note("notifications/progress"), false), (Class::Progress, Route::Forward));
        }
    }
    #[test]
    fn row_7_tools_list() {
        assert_eq!(classify(ToServer, &req("tools/list"), false), (Class::ToolsList, Route::Forward));
    }
    #[test]
    fn row_8_tools_call() {
        assert_eq!(classify(ToServer, &req("tools/call"), false), (Class::ToolsCall, Route::Decide));
    }
    #[test]
    fn row_9_tools_list_changed() {
        assert_eq!(classify(ToClient, &note("notifications/tools/list_changed"), false), (Class::ToolsListChanged, Route::Forward));
        // From the client it is an unknown notification.
        assert_eq!(classify(ToServer, &note("notifications/tools/list_changed"), false), (Class::OtherNotification, Route::Accept202));
    }
    #[test]
    fn row_10_client_refused() {
        for m in ["resources/read", "prompts/list", "completion/complete", "logging/setLevel", "tasks/get", "Tools/Call", "whatever"] {
            assert_eq!(classify(ToServer, &req(m), false), (Class::ClientRefused, Route::AnswerMethodNotFound), "{m}");
        }
    }
    #[test]
    fn row_11_server_request_refused() {
        for m in ["sampling/createMessage", "elicitation/create", "roots/list", "tools/call", "initialize", "whatever"] {
            assert_eq!(classify(ToClient, &req(m), false), (Class::ServerRequestRefused, Route::AnswerMethodNotFoundToServer), "{m}");
        }
    }
    #[test]
    fn row_12_other_notification() {
        assert_eq!(classify(ToServer, &note("notifications/roots/list_changed"), false), (Class::OtherNotification, Route::Accept202));
        assert_eq!(classify(ToClient, &note("notifications/message"), false), (Class::OtherNotification, Route::Drop));
        assert_eq!(classify(ToClient, &note("notifications/initialized"), false), (Class::OtherNotification, Route::Drop));
    }
    #[test]
    fn row_13_response() {
        assert_eq!(classify(ToServer, &resp(), false), (Class::Response, Route::Accept202));
        // A client cannot answer the gateway's initialize.
        assert_eq!(classify(ToServer, &resp(), true), (Class::Response, Route::Accept202));
    }

    // The modern tables (SMA-934 § 5.6): rows 1 to 5 are client to server, rows 6 to 9 are server to
    // client. `pending_initialize` must not change a row.
    fn modern(direction: Direction, m: &Message) -> (Class, Route) {
        let got = classify_in(Era::Modern, direction, m, false);
        assert_eq!(classify_in(Era::Modern, direction, m, true), got, "pending_initialize changed a modern row");
        got
    }

    #[test]
    fn modern_row_1_discover() {
        assert_eq!(modern(ToServer, &req("server/discover")), (Class::Discover, Route::Forward));
    }
    #[test]
    fn modern_row_2_tools_list() {
        assert_eq!(modern(ToServer, &req("tools/list")), (Class::ToolsList, Route::Forward));
    }
    #[test]
    fn modern_row_3_tools_call() {
        assert_eq!(modern(ToServer, &req("tools/call")), (Class::ToolsCall, Route::Decide));
    }
    #[test]
    fn modern_row_4_modern_refused() {
        for m in [
            note("notifications/cancelled"),
            note("notifications/progress"),
            note("notifications/initialized"),
            note("tools/call"),
            resp(),
        ] {
            assert_eq!(modern(ToServer, &m), (Class::ModernRefused, Route::AnswerInvalidRequest), "{:?}", m.method);
        }
    }
    #[test]
    fn modern_row_5_modern_refused() {
        for m in ["subscriptions/listen", "resources/list", "tasks/get", "skills/list", "initialize", "ping", "Tools/Call", "whatever"] {
            assert_eq!(modern(ToServer, &req(m)), (Class::ModernRefused, Route::AnswerMethodNotFound), "{m}");
        }
    }
    #[test]
    fn modern_row_6_progress() {
        assert_eq!(modern(ToClient, &note("notifications/progress")), (Class::Progress, Route::Forward));
    }
    #[test]
    fn modern_row_7_other_notification() {
        for m in ["notifications/cancelled", "notifications/message", "notifications/initialized", "whatever"] {
            assert_eq!(modern(ToClient, &note(m)), (Class::OtherNotification, Route::Drop), "{m}");
        }
    }
    #[test]
    fn modern_row_8_server_request_on_modern_stream() {
        for m in ["ping", "sampling/createMessage", "elicitation/create", "roots/list", "tools/call", "whatever"] {
            assert_eq!(modern(ToClient, &req(m)), (Class::ServerRequestOnModernStream, Route::EndCall), "{m}");
        }
    }
    #[test]
    fn modern_row_9_response() {
        assert_eq!(modern(ToClient, &resp()), (Class::Response, Route::Forward));
    }
    #[test]
    fn modern_list_changed_is_dropped() {
        assert_eq!(modern(ToClient, &note("notifications/tools/list_changed")), (Class::OtherNotification, Route::Drop));
    }

    #[test]
    fn labels_are_snake_case_and_distinct() {
        use std::collections::HashSet;
        let all = [
            Class::Initialize,
            Class::InitializeResult,
            Class::Initialized,
            Class::Ping,
            Class::Cancelled,
            Class::Progress,
            Class::ToolsList,
            Class::ToolsCall,
            Class::ToolsListChanged,
            Class::ClientRefused,
            Class::ServerRequestRefused,
            Class::OtherNotification,
            Class::Response,
        ];
        let set: HashSet<_> = all.iter().map(Class::as_str).collect();
        assert_eq!(set.len(), 13);
        assert!(set.iter().all(|s| s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')));
    }

    mod allowlist {
        use super::*;
        use proptest::prelude::*;

        const POOL: [&str; 40] = [
            "initialize",
            "ping",
            "tools/list",
            "tools/call",
            "notifications/initialized",
            "notifications/cancelled",
            "notifications/progress",
            "notifications/tools/list_changed",
            "notifications/resources/list_changed",
            "notifications/prompts/list_changed",
            "notifications/roots/list_changed",
            "notifications/message",
            "notifications/tasks/status",
            "resources/list",
            "resources/read",
            "resources/subscribe",
            "resources/templates/list",
            "prompts/list",
            "prompts/get",
            "completion/complete",
            "logging/setLevel",
            "tasks/get",
            "tasks/result",
            "tasks/list",
            "tasks/cancel",
            "sampling/createMessage",
            "elicitation/create",
            "roots/list",
            "Tools/Call",
            "TOOLS/LIST",
            "tools/call ",
            " tools/list",
            "tools/calI",
            "tools\\/call",
            "initialize\\u0000",
            "ping\n",
            "",
            "x",
            "tools/",
            "notifications/",
        ];

        // The allowlist, written a second time from the spec table, not from `classify`.
        fn allowed(direction: Direction, kind: Kind, method: Option<&str>) -> bool {
            matches!(
                (direction, kind, method),
                (ToServer, Kind::Request, Some("initialize" | "ping" | "tools/list" | "tools/call"))
                    | (ToServer, Kind::Notification, Some("notifications/initialized"))
                    | (_, Kind::Notification, Some("notifications/cancelled" | "notifications/progress"))
                    | (ToClient, Kind::Notification, Some("notifications/tools/list_changed"))
                    | (ToClient, Kind::Response, None)
            )
        }

        fn escape_key(k: &str, mode: u8) -> String {
            match mode % 3 {
                0 => k.to_owned(),
                1 => k.chars().map(|c| format!("\\u{:04x}", c as u32)).collect(),
                _ => k.to_uppercase(),
            }
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(2048))]
            #[test]
            fn no_message_outside_the_allowlist_is_forwarded(
                idx in 0usize..42,
                random in "[ -~]{0,12}",
                shape in 0u8..4,
                esc in 0u8..3,
                to_client in any::<bool>(),
                pending in any::<bool>(),
            ) {
                let method = if idx < POOL.len() { POOL[idx].to_owned() } else { random.replace(['"', '\\'], "") };
                let (jsonrpc, id, mk) = (escape_key("jsonrpc", esc), escape_key("id", esc), escape_key("method", esc));
                let raw = match shape {
                    0 => format!(r#"{{"{jsonrpc}":"2.0","{id}":7,"{mk}":"{method}"}}"#),
                    1 => format!(r#"{{"{jsonrpc}":"2.0","{mk}":"{method}"}}"#),
                    2 => format!(r#"{{"{jsonrpc}":"2.0","{id}":"a","result":{{}}}}"#),
                    _ => format!(r#"{{"{jsonrpc}":"2.0","{id}":"a","error":{{"code":1,"message":"m"}}}}"#),
                };
                // A refused parse never reaches `classify`.
                if let Ok(m) = parse_message(raw.as_bytes()) {
                    let direction = if to_client { ToClient } else { ToServer };
                    let (_, route) = classify(direction, &m, pending);
                    if matches!(route, Route::Forward | Route::Rewrite | Route::Decide) {
                        prop_assert!(allowed(direction, m.kind, m.method.as_deref()), "{raw} {direction:?}");
                    }
                    if m.kind == Kind::Response && direction == ToServer {
                        prop_assert_eq!(route, Route::Accept202);
                    }
                }
            }
        }

        const MODERN_EXTRA: [&str; 3] = ["server/discover", "subscriptions/listen", "skills/list"];

        // The modern allowlist, written a second time from the SMA-934 § 5.6 tables.
        fn allowed_modern(direction: Direction, kind: Kind, method: Option<&str>) -> bool {
            matches!(
                (direction, kind, method),
                (ToServer, Kind::Request, Some("server/discover" | "tools/list" | "tools/call")) | (ToClient, Kind::Notification, Some("notifications/progress")) | (ToClient, Kind::Response, None)
            )
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(2048))]
            #[test]
            fn no_modern_message_outside_the_tables_is_forwarded(
                idx in 0usize..45,
                random in "[ -~]{0,12}",
                shape in 0u8..4,
                esc in 0u8..3,
                to_client in any::<bool>(),
                pending in any::<bool>(),
            ) {
                let method = POOL.iter().chain(MODERN_EXTRA.iter()).nth(idx).map_or_else(|| random.replace(['"', '\\'], ""), |m| (*m).to_owned());
                let (jsonrpc, id, mk) = (escape_key("jsonrpc", esc), escape_key("id", esc), escape_key("method", esc));
                let raw = match shape {
                    0 => format!(r#"{{"{jsonrpc}":"2.0","{id}":7,"{mk}":"{method}"}}"#),
                    1 => format!(r#"{{"{jsonrpc}":"2.0","{mk}":"{method}"}}"#),
                    2 => format!(r#"{{"{jsonrpc}":"2.0","{id}":"a","result":{{}}}}"#),
                    _ => format!(r#"{{"{jsonrpc}":"2.0","{id}":"a","error":{{"code":1,"message":"m"}}}}"#),
                };
                // A refused parse never reaches `classify_in`.
                if let Ok(m) = parse_message(raw.as_bytes()) {
                    let direction = if to_client { ToClient } else { ToServer };
                    let (_, route) = classify_in(Era::Modern, direction, &m, pending);
                    prop_assert_ne!(route, Route::Rewrite);
                    if matches!(route, Route::Forward | Route::Decide) {
                        prop_assert!(allowed_modern(direction, m.kind, m.method.as_deref()), "{raw} {direction:?}");
                    }
                }
            }
        }
    }
}
