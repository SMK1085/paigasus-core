// SPDX-License-Identifier: Apache-2.0
//! The rules of an AG-UI 1.0 run that need no I/O (SMA-1040, spec SMA-1038 part 1, sections 8.3
//! and 8.4).
//!
//! The agent route uses the parts in this order:
//!
//! 1. [`parse_run_input`] checks the body of the client and keeps only the known fields.
//! 2. [`ThreadKey::bind`] makes the thread id that the agent sees.
//! 3. [`RunInput::to_body`] gives the body for the agent. It needs the bound id, so the thread id of
//!    the client cannot go to the agent.
//! 4. [`EventFilter`] reads the answer of the agent and gives the frames for the client.

mod events;
mod input;
mod thread;

pub use events::{DroppedEvent, EventFilter, FilterItem, RUN_ERROR_TEXT, RunEnd, SUBAGENT_ERROR_TEXT, StreamFailure};
pub use input::{DROPPED_FIELDS_HEADER, DroppedFields, InputError, InputRules, MAX_ID_BYTES, RunInput, parse_run_input};
pub use thread::{BoundThreadId, EntryPath, ThreadKey, ThreadKeyError, ThreadParts};
