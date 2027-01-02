// SPDX-License-Identifier: Apache-2.0

//! The usage export target of an organization (SMA-1178): an organization sends its usage records
//! to a server of its own. IAM stores the target, with its secret sealed to the gateway. Nothing
//! sends a record yet.

#[allow(dead_code, reason = "the use cases of the next commit read the checked target")]
pub mod input;
