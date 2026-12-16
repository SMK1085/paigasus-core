// SPDX-License-Identifier: Apache-2.0

//! Deferred tool call approvals: the args hash, the approval token, the issuer and the deferral
//! gate of a run.
//!
//! Every SHA-256 and HMAC call uses `aws_lc_rs`. No log line, metric label, span attribute or
//! error text of this module holds a token, an approval URL path or a key.

pub mod decision_data;
pub mod gate;
pub mod hash;
pub mod issuer;
pub mod metrics;
pub mod settled;
pub mod token;
