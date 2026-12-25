// SPDX-License-Identifier: Apache-2.0
//! The MCP proxy core (SMA-756). No I/O: the service feeds bytes in and acts on the result.

mod answer;
mod classify;
mod decide;
mod era;
mod header;
mod initialize;
mod message;
mod modern;
mod modern_result;
mod result;
mod tools;
mod upstream;

pub use answer::{CAPABILITY_REMOVED, JsonRpcError, error_response, ping_result, unsupported_version_response, with_capability_removed};
pub use classify::{Class, Direction, Route, classify, classify_in};
pub use decide::{ListDecision, ResultPair, call_hold, call_reported, decide_list, decide_result};
pub use era::{Era, RequestEra, check_legacy_meta, request_era};
pub use header::{HeaderSlot, HeaderValueError, decode_header_value, encode_header_value};
pub use initialize::{
    ALL_VERSIONS, LEGACY_VERSIONS, MODERN_VERSION, MODERN_VERSIONS, NEWEST_LEGACY_VERSION, VersionError, check_version_header, rewrite_initialize_request, rewrite_initialize_result,
};
pub use message::{Kind, MalformedMcp, Message, parse_message, parse_modern_message, parse_null_id_error};
pub use modern::{META_CLIENT_CAPABILITIES, META_PROTOCOL_VERSION, ModernHeaders, ModernMethod, ModernRefusal, ModernRequest, check_modern_request, rewrite_modern_request};
pub use modern_result::{CallResultKind, DiscoverOutcome, call_result_kind, clamp_ttl, mark_complete, rewrite_discover_result, rewrite_list_result};
pub use result::{ResultScan, scan_error, scan_modern_result, scan_result};
pub use tools::{CallRequest, ListItem, call_invocation, call_request, collisions, filter_list, list_items, notice_result, qualified, valid_call_name};
pub use upstream::{EraSignal, upstream_era};
