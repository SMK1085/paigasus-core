// SPDX-License-Identifier: Apache-2.0

//! Hexagonal adapters. `http` is the inbound HTTP surface (G3); `iam` is the outbound IAM gRPC
//! client (G4); `openai` is the outbound OpenAI egress client (G6); `limits` holds the limit-store
//! adapters (SMA-677); `nats` is the tool-policy invalidation subscription (SMA-752); `decision_log`
//! writes the tool decision records to a Redis stream (SMA-755); `history` holds the session history
//! store adapters (SMA-753); `judge` calls the judge model (SMA-857); `mcp` is the upstream MCP
//! client with the address check (SMA-756). `vendor_probe` asks a vendor
//! whether a stored key works (SMA-995). `model_reseal` is the operator command that seals the vendor
//! keys and the credentials of the external agents to a new gateway key (SMA-994, SMA-1045).
//! `agent_host` reads the routes of the external agents (SMA-1063).
//! `grpc` is the inbound `UsageService` (SMA-1158).
//! `agent_call_log` writes the record of each call to an external agent (SMA-1044).
//! `agent_client` calls an external agent, and `deny_list` holds the addresses that no agent URL can
//! use (SMA-1040).

pub mod agent_call_log;
pub mod agent_client;
pub mod agent_host;
pub mod anthropic;
pub mod decision_log;
pub mod deny_list;
pub mod detectors;
pub mod egress_guard;
pub mod grpc;
pub mod history;
pub mod http;
pub mod iam;
pub mod judge;
pub mod key_scrub;
pub mod limits;
pub mod mcp;
pub mod model_reseal;
pub mod model_source;
pub mod nats;
pub mod openai;
pub mod policy_source;
pub mod upstream;
pub mod upstream_pool;
pub mod usage_store;
pub mod vendor_probe;
