// SPDX-License-Identifier: Apache-2.0
//! The MCP proxy core (SMA-756). No I/O: the service feeds bytes in and acts on the result.

mod answer;
mod classify;
mod initialize;
mod message;

pub use answer::{JsonRpcError, error_response, ping_result};
pub use classify::{Class, Direction, Route, classify};
pub use initialize::{NEWEST_VERSION, SUPPORTED_VERSIONS, VersionError, check_version_header, rewrite_initialize_request, rewrite_initialize_result};
pub use message::{Kind, MalformedMcp, Message, parse_message};
