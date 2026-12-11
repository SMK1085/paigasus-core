// SPDX-License-Identifier: Apache-2.0

//! The MCP gateway use cases (SMA-756): the proxy of `/mcp/{label}` ([`proxy`]) and the caps on
//! open streams ([`streams`]).

pub mod proxy;
pub mod streams;

pub use proxy::{ClientHeaders, McpAnswer, McpCall, McpProxy, McpSettings};
pub use streams::{StreamCounter, StreamGuard};
