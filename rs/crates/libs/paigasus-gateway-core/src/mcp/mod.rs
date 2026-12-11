// SPDX-License-Identifier: Apache-2.0
//! The MCP proxy core (SMA-756). No I/O: the service feeds bytes in and acts on the result.

mod message;

pub use message::{Kind, MalformedMcp, Message, parse_message};
