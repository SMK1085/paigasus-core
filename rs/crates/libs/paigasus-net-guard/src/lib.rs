// SPDX-License-Identifier: Apache-2.0

//! The shared address rules for outbound connections (SMA-756). The agent host uses them for
//! webhooks. The gateway uses them for MCP servers.

pub mod address;
pub mod cidr;
pub mod policy;
#[cfg(feature = "resolver")]
pub mod resolver;

#[cfg(feature = "resolver")]
pub use address::literal_ip;
pub use address::{canonical, is_global, redact_url};
pub use cidr::{Cidr, CidrParseError};
pub use policy::AddressPolicy;
#[cfg(feature = "resolver")]
pub use resolver::{FilteringResolver, Lookup, SystemLookup, TargetRefused};
