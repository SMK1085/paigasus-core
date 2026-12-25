// SPDX-License-Identifier: Apache-2.0

//! The MCP gateway use cases (SMA-756): the proxy of `/mcp/{label}` ([`proxy`]), its tool decisions ([`decisions`]),
//! its SSE relay ([`sse`]), the tool export ([`export`]) and the caps on open streams ([`streams`]).

pub mod decisions;
pub(crate) mod export;
pub mod metrics;
mod modern;
pub mod proxy;
pub(crate) mod session;
pub mod sse;
pub mod streams;

pub use decisions::{CallOutcome, HeldCall, ListOutcome, McpCtx, McpDecisions, McpPolicy, PendingCallEvent};
pub use metrics::prime_mcp_metrics;
pub use proxy::{ClientHeaders, ClientSlot, McpAnswer, McpCall, McpProxy, McpSettings, McpStream, ModernSettings};
pub use sse::{Failure, FailureAnswer, PendingCall, ResultDecider, ResultDecision};
pub use streams::{StreamCounter, StreamGuard};
