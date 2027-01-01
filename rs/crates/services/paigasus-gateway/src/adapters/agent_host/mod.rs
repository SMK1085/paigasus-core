// SPDX-License-Identifier: Apache-2.0

//! The link to the agent host (SMA-1063, ADR-0034): the name lookup, the thread key file and the source
//! of the routes of the external agents.

mod address;
mod link;
mod observations;
mod source;
mod thread_key;

pub use address::{AgentHostAddress, LookupRules};
pub use observations::GrpcAgentObservations;
pub use source::{AGENT_ROUTES_DECODE_LIMIT, GrpcAgentRouteSource, LinkCredential};
pub use thread_key::ThreadKey;
