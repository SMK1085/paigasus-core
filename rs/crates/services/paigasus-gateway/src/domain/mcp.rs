// SPDX-License-Identifier: Apache-2.0

//! The MCP upstream rules that need no I/O (SMA-756): what an upstream status means for the client
//! (§ 5.2.5), and why the upstream client refused a request (§ 5.8).

/// What the gateway does with an upstream HTTP status (§ 5.2.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusOutcome {
    /// 200: the gateway reads the JSON or SSE answer (§ 5.4).
    Handle,
    /// 202: the client gets 202 with no body.
    Accepted202,
    /// 400, 404 or 405: the client gets the same status. The body goes with it only when it is a
    /// strict JSON-RPC message. A 404 means "session expired" in MCP.
    PassThrough(u16),
    /// 401 or 403: 502 `mcp-upstream-unauthorized`. A 401 from the gateway would make the client
    /// blame the Paigasus credential.
    Unauthorized,
    /// 429: 429 with the upstream `Retry-After`.
    TooMany,
    /// Every other status (3xx, 5xx, and the codes that § 5.2.5 does not name): 502
    /// `mcp-upstream-unavailable`.
    Unavailable,
}

/// The § 5.2.5 table. A status that the table does not name (for example 201, 204 or 418) is
/// `Unavailable`: the gateway forwards only the answers that MCP defines.
#[must_use]
pub fn map_status(status: u16) -> StatusOutcome {
    match status {
        200 => StatusOutcome::Handle,
        202 => StatusOutcome::Accepted202,
        400 | 404 | 405 => StatusOutcome::PassThrough(status),
        401 | 403 => StatusOutcome::Unauthorized,
        429 => StatusOutcome::TooMany,
        _ => StatusOutcome::Unavailable,
    }
}

/// Why the MCP upstream client did not return a usable answer. The client gets one reason for all
/// of them except `Status` 401/403 (§ 5.2.5), so it cannot use the gateway to scan ports. The log and
/// the metric keep the detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The address check refused the target: an IP literal, every address of a DNS name, plain
    /// `http` without a private target, or a scheme that is not `http` or `https` (§ 5.8).
    Address,
    /// The server answered 3xx. The gateway follows no redirect.
    Redirect,
    /// The answer body passed `[mcp] max_response_bytes`.
    Cap,
    /// The server answered a status that [`map_status`] maps to `Unauthorized` or `Unavailable`
    /// (not 3xx, which is `Redirect`).
    Status(u16),
    /// The connection to the server failed.
    Connect,
    /// A time limit fired.
    Timeout,
}

impl Refusal {
    /// The `reason` label of `gateway_mcp_upstream_refusals_total`, or `None` for a refusal that
    /// counts only under `gateway_mcp_upstream_duration_seconds{outcome}` (connect, timeout).
    #[must_use]
    pub fn metric_reason(&self) -> Option<&'static str> {
        match self {
            Refusal::Address => Some("address"),
            Refusal::Redirect => Some("redirect"),
            Refusal::Cap => Some("cap"),
            Refusal::Status(_) => Some("status"),
            Refusal::Connect | Refusal::Timeout => None,
        }
    }

    /// The `outcome` label of `gateway_mcp_upstream_duration_seconds` for a request that failed.
    #[must_use]
    pub fn duration_outcome(&self) -> &'static str {
        match self {
            Refusal::Address => "address",
            Refusal::Redirect => "redirect",
            Refusal::Cap => "cap",
            Refusal::Status(_) => "status",
            Refusal::Connect => "connect",
            Refusal::Timeout => "timeout",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_table() {
        let table = [
            (200, StatusOutcome::Handle),
            (202, StatusOutcome::Accepted202),
            (400, StatusOutcome::PassThrough(400)),
            (401, StatusOutcome::Unauthorized),
            (403, StatusOutcome::Unauthorized),
            (404, StatusOutcome::PassThrough(404)),
            (405, StatusOutcome::PassThrough(405)),
            (429, StatusOutcome::TooMany),
            (301, StatusOutcome::Unavailable),
            (302, StatusOutcome::Unavailable),
            (500, StatusOutcome::Unavailable),
            (503, StatusOutcome::Unavailable),
            (204, StatusOutcome::Unavailable),
        ];
        for (status, want) in table {
            assert_eq!(map_status(status), want, "status {status}");
        }
    }

    #[test]
    fn the_metric_reasons() {
        assert_eq!(Refusal::Address.metric_reason(), Some("address"));
        assert_eq!(Refusal::Redirect.metric_reason(), Some("redirect"));
        assert_eq!(Refusal::Cap.metric_reason(), Some("cap"));
        assert_eq!(Refusal::Status(503).metric_reason(), Some("status"));
        assert_eq!(Refusal::Connect.metric_reason(), None);
        assert_eq!(Refusal::Timeout.metric_reason(), None);
    }
}
