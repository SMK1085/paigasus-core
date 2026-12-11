// SPDX-License-Identifier: Apache-2.0

//! The MCP gateway use cases (SMA-756): the proxy of `/mcp/{label}` ([`proxy`]), its SSE relay ([`sse`]) and the caps on
//! open streams ([`streams`]).

pub mod proxy;
pub mod sse;
pub mod streams;

pub use proxy::{ClientHeaders, McpAnswer, McpCall, McpProxy, McpSettings, McpStream};
pub use sse::{PendingCall, ResultDecider, ResultDecision};
pub use streams::{StreamCounter, StreamGuard};
