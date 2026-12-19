// SPDX-License-Identifier: Apache-2.0

//! The replay of a dead inbox event (SMA-799). An admin or an owner sends a dead event back to
//! `pending`, and the next claim takes it again. The call refuses an API key first, then reads the
//! facts, then decides the access, and only then calls the store. An admin may replay, but an
//! admin never ends an approval: only the owner can, and only with the confirmation flag.

use paigasus_agent_host_core::ids::InboxId;
use uuid::Uuid;

use super::OperatorAdmin;
use super::access::{Access, refuse_api_key};
use super::lists::EventRow;
use crate::application::agents::AdminError;
use crate::application::auth::Caller;

/// What the store needs to replay one event.
#[derive(Debug, Clone)]
pub struct ReplayCommand {
    pub inbox: InboxId,
    pub event: Uuid,
    /// The PRN of the caller. It goes into `replayed_by`.
    pub by: String,
    /// The replay may end an open approval of the thread of the event.
    pub may_end_approval: bool,
}

/// The answer of the store to a replay.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant, reason = "one short-lived value for each replay; it is not boxed")]
pub enum ReplayResult {
    /// The event is `pending` again. `event` holds the summary only, with no private content.
    /// `waiting_on_approval` means that the next claim parks this event. An event that an earlier
    /// claim bound to a deferred thread can also wait later, after its run: this flag does not tell that.
    Replayed { event: EventRow, waiting_on_approval: bool },
    /// The inbox has no event with this id.
    NotFound,
    /// The event is not `dead`.
    NotDead,
    /// The agent of the inbox is archived.
    Archived,
    /// The replay ends an open approval, and the command did not allow it.
    EndsApproval,
}

/// The view of a replayed event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayedView {
    pub event: EventRow,
    pub access: Access,
    pub waiting_on_approval: bool,
}

impl OperatorAdmin {
    /// Replay one dead event of an inbox. `confirm_end_approval` counts only for the owner. An
    /// event of another inbox gives [`AdminError::NotFound`], as `get_event` does.
    pub async fn replay(&self, caller: &Caller, inbox: &InboxId, event: Uuid, confirm_end_approval: bool) -> Result<ReplayedView, AdminError> {
        refuse_api_key(caller)?;
        let facts = self.store.inbox_facts(inbox).await?;
        let access = self.rule.inbox(caller, facts.as_ref()).await?;
        let cmd = ReplayCommand {
            inbox: inbox.clone(),
            event,
            by: caller.principal.as_prn().canonical(),
            may_end_approval: access == Access::Owner && confirm_end_approval,
        };
        match self.store.replay(&cmd).await? {
            ReplayResult::Replayed { event: row, waiting_on_approval } => {
                // One log line for the write. It holds no event content.
                tracing::info!(
                    action = "ReplayInboxEvent",
                    principal = %cmd.by,
                    inbox = %inbox.as_prn().canonical(),
                    event = %event,
                    "an inbox event was replayed"
                );
                Ok(ReplayedView {
                    event: row,
                    access,
                    waiting_on_approval,
                })
            }
            ReplayResult::NotFound => Err(AdminError::NotFound),
            ReplayResult::NotDead => Err(AdminError::EventNotDead),
            ReplayResult::Archived => Err(AdminError::Archived),
            ReplayResult::EndsApproval => Err(AdminError::ReplayEndsApproval),
        }
    }
}
