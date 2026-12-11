// SPDX-License-Identifier: Apache-2.0

//! The shared address rules for outbound connections (SMA-756). The agent host uses them for
//! webhooks. The gateway uses them for MCP servers.

pub mod address;
pub mod cidr;
pub mod policy;
pub mod resolver;

pub use address::{canonical, is_global, literal_ip, redact_url};
pub use cidr::{Cidr, CidrParseError};
pub use policy::AddressPolicy;
pub use resolver::{FilteringResolver, Lookup, SystemLookup, TargetRefused};
