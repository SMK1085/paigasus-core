// SPDX-License-Identifier: Apache-2.0

//! The one definition of an open approval for the read queries.
//!
//! The approval queue, the counts of an inbox and the replay check all use this text. A change
//! of the rule is then one change. The text needs the table alias `p` for `pending_tool_call`.
//! The decide statement does not use it: it must use the clock of its own transaction.

/// A row of `pending_tool_call` that can still get a decision. The time is the clock of the
/// statement. The only statement that sets `decision` also sets the state `decided`, so an open
/// row has no decision. The schema does not enforce this.
pub(crate) const OPEN_APPROVAL: &str = "p.state = 'open' AND p.expires_at > statement_timestamp()";
