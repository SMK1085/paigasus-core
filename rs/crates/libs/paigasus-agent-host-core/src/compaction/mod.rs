// SPDX-License-Identifier: Apache-2.0

//! The pure compaction rules: when to compact, where to cut the history and how to render the
//! summary. This module does no I/O.

pub mod cut;
pub mod summary;
pub mod trigger;

pub use cut::{Cut, Ineffective, estimate_tokens, plan_cut};
pub use summary::{FLUSH_REFUSAL, FLUSH_REQUEST, SUMMARY_HEADER, SUMMARY_KIND, SUMMARY_REQUEST, render_summary};
pub use trigger::{Decision, MAX_COMPACTION_FAILURES, Mode, TriggerInput, decide};
