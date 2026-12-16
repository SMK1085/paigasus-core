// SPDX-License-Identifier: Apache-2.0

//! Deferred tool call approvals: the args hash, the approval token and the issuer.
//!
//! Every SHA-256 and HMAC call uses `aws_lc_rs`. No log line, metric label, span attribute or
//! error text of this module holds a token, an approval URL path or a key.

pub mod hash;
pub mod issuer;
pub mod token;
