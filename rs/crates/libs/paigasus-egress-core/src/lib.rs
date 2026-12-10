// SPDX-License-Identifier: Apache-2.0

//! Shared model of the credential egress proxy: host patterns and the Public Suffix List checks.

pub mod host;
mod psl;

pub use host::{HostError, HostPattern, HostRules, covered_by, overlaps, parse_domain_pattern, parse_host_pattern};
