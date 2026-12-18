// SPDX-License-Identifier: Apache-2.0

//! The agent marker: the sidecar sets this header on every request that it forwards. A service
//! that must refuse an agent-driven request reads it with `is_marked`.

use http::HeaderMap;

/// The header name of the agent marker. `tests/core/agent-egress.test.ts` in `paigasus-auth` pins the TypeScript
/// constant with a regex over this line, so keep the declaration on one line.
pub const AGENT_EGRESS_HEADER: &str = "paigasus-agent-egress";

/// A request is marked when the header is present, with any value, the empty value included.
pub fn is_marked(headers: &HeaderMap) -> bool {
    headers.contains_key(AGENT_EGRESS_HEADER)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    #[test]
    fn is_marked_counts_any_value() {
        let mut h = HeaderMap::new();
        assert!(!is_marked(&h));
        h.insert(AGENT_EGRESS_HEADER, HeaderValue::from_static("1"));
        assert!(is_marked(&h));
        h.insert(AGENT_EGRESS_HEADER, HeaderValue::from_static(""));
        assert!(is_marked(&h));
    }
}
