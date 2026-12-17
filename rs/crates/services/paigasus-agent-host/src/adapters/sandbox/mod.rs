// SPDX-License-Identifier: Apache-2.0

//! The sandbox adapter of the bash tool (SMA-925).

#[cfg(unix)]
pub mod fs;

pub mod description;
pub mod env;
