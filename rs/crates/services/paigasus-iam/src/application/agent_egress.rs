// SPDX-License-Identifier: Apache-2.0

//! The agent marker in IAM (SMA-954 §6.9). The bearer layers (`require_bearer` for REST,
//! `AuthEnforce` for gRPC) read the header `paigasus-agent-egress` and run the rest of the
//! request inside [`scope`]. `Authorize::check` reads [`is_marked`] and refuses the actions of
//! `Action::REFUSED_FOR_AGENT_EGRESS` for a marked request. That is the one site of the refusal.

use std::future::Future;

/// The header name of the agent marker. The egress sidecar sets it on every request that it
/// forwards. A test pins it to `paigasus_egress_core::AGENT_EGRESS_HEADER`.
pub const AGENT_EGRESS_HEADER: &str = "paigasus-agent-egress";

tokio::task_local! {
    /// `true` when the current request carries the agent marker. A `tokio::spawn` drops it;
    /// authorize before spawning.
    static AGENT_EGRESS: bool;
}

/// Runs `f` with the agent-egress flag set to `marked`.
pub async fn scope<F: Future>(marked: bool, f: F) -> F::Output {
    AGENT_EGRESS.scope(marked, f).await
}

/// `true` when the current task runs inside a marked [`scope`]. `false` outside a scope.
pub fn is_marked() -> bool {
    AGENT_EGRESS.try_with(|marked| *marked).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn is_marked_is_false_outside_a_scope() {
        assert!(!is_marked());
    }

    #[tokio::test]
    async fn is_marked_is_true_inside_a_marked_scope_and_false_inside_an_unmarked_one() {
        assert!(scope(true, async { is_marked() }).await);
        assert!(!scope(false, async { is_marked() }).await);
        assert!(!is_marked());
    }

    #[test]
    fn the_header_name_equals_the_egress_core_name() {
        assert_eq!(AGENT_EGRESS_HEADER, paigasus_egress_core::AGENT_EGRESS_HEADER);
    }
}
