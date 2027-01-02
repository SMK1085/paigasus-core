// SPDX-License-Identifier: Apache-2.0

//! NATS adapters. One client holds two core subscriptions: `policy_events` on `iam.policy.>`, which
//! invalidates the tool-policy cache (SMA-752 § 6.3.5, Q1-A), and `route_events` on
//! `agents.route.changed`, which tells the agent route cache of a change (SMA-1175 § 8.9). `client`
//! holds the connection, its event callback and the loop of the two subscriptions.

mod client;
pub mod policy_events;
pub mod route_events;

pub use client::{INBOX_PREFIX, NatsError};
pub use policy_events::{POLICY_SUBJECT, PolicyEvents, connect_iam_events};
pub use route_events::{ROUTE_SUBJECT, RouteEvents, notice_of};
