// SPDX-License-Identifier: Apache-2.0

//! The NATS source (spec §9): the channels, the tenancy rule and the pull consumer.

pub mod agent_policy_events;
pub mod channels;
pub mod consumer;
pub mod tenancy;

/// The inbox prefix of the `agent-host-consumer` identity. `ops/nats/subjects.env` holds the same value.
pub const INBOX_PREFIX: &str = "_INBOX_AGH";

/// The inbox prefix of the `agent-host-decision-publisher` identity (SMA-793 spec §5.8). The
/// PubAck of a decision record arrives on this prefix only.
pub const DECISION_INBOX_PREFIX: &str = "_INBOX_AGH_DEC";

/// The name of the durable consumer. `ops/nats/subjects.env` holds the same value.
pub const DURABLE_NAME: &str = "agent-host-inbox";

/// The stream of the durable. `ops/nats/subjects.env` holds the same value.
pub const STREAM_NAME: &str = "IAM_EVENTS";

#[cfg(test)]
mod tests {
    use super::*;

    const SUBJECTS_ENV: &str = include_str!("../../../../../../../ops/nats/subjects.env");

    #[test]
    fn the_rust_constants_match_subjects_env() {
        assert!(SUBJECTS_ENV.contains(&format!("AGENT_HOST_INBOX_PREFIX=\"{INBOX_PREFIX}\"")));
        assert!(SUBJECTS_ENV.contains(&format!("AGENT_HOST_DURABLE_NAME=\"{DURABLE_NAME}\"")));
        assert!(SUBJECTS_ENV.contains(&format!("STREAM_NAME=\"{STREAM_NAME}\"")));
    }
}
