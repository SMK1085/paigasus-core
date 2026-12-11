// SPDX-License-Identifier: Apache-2.0

//! The MCP adapters (SMA-756). `client` is the upstream MCP client with the address check of § 5.8.

pub mod client;

pub use client::{McpClients, McpResponseHead, UpstreamRequest, UpstreamResponse};
