// SPDX-License-Identifier: Apache-2.0

//! The lists of the operator API (SMA-799): inboxes, events and runs. Each method refuses an API
//! key first, then reads the facts, then decides the access, and only then reads the page size
//! and the page token. A caller without the right learns nothing from a bad token.
//!
//! The store removes the private fields in SQL, by the access level of each row. An admin never
//! gets a private text out of Postgres. `Debug` of each view that can hold a private field hides it.

use std::collections::HashMap;
use std::sync::Arc;

use jiff::Timestamp;
use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
use uuid::Uuid;

use super::OperatorStore;
use super::access::{Access, AccessRule, InboxFacts, refuse_api_key};
use super::cursor::{self, Cursor};
use crate::adapters::persistence::time::to_micros;
use crate::application::agents::{AdminError, page_size_of};
use crate::application::auth::{Caller, may_act_in_org};

/// The most bytes of `data_json` of one event. A longer body is cut on a character border.
pub const DATA_JSON_MAX_BYTES: usize = 262_144;
/// The most runs that `get_event` returns.
pub const EVENT_RUNS_MAX: u32 = 20;

/// The state of an inbox event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxEventStatus {
    Pending,
    Done,
    Dead,
}

impl InboxEventStatus {
    /// The value of the column `inbox_event.status`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            InboxEventStatus::Pending => "pending",
            InboxEventStatus::Done => "done",
            InboxEventStatus::Dead => "dead",
        }
    }
}

/// Why an event is dead. A dead event with no reason has an unknown one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventDeadReason {
    MaxAttempts,
    Screened,
}

/// One inbox with its counts. No field is private.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperatedInboxView {
    pub inbox: InboxId,
    pub agent: AgentId,
    pub agent_name: String,
    pub principal: PrincipalId,
    pub access: Access,
    pub dead_events: u64,
    pub open_approvals: u64,
    pub agent_archived: bool,
}

/// One inbox as the store reads it: the facts and the exact counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxRow {
    pub facts: InboxFacts,
    pub dead_events: u64,
    pub open_approvals: u64,
}

/// One event in a list. It holds no event body. No field is private.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventSummary {
    pub id: Uuid,
    pub event_type: String,
    pub source: String,
    pub received_at: Timestamp,
    pub status: InboxEventStatus,
    pub attempts: u32,
    pub dead_reason: Option<EventDeadReason>,
    /// The event is pending and waits for an approval in its thread.
    pub waiting_on_approval: bool,
    pub replay_count: u32,
    pub replayed_at: Option<Timestamp>,
    pub replayed_by: Option<String>,
}

/// The body of an event. All fields are private.
#[derive(Clone, PartialEq, Eq)]
pub struct EventContent {
    pub subject: String,
    /// The `data` member of the envelope as compact JSON text. A body over
    /// [`DATA_JSON_MAX_BYTES`] is cut, and the cut text is not valid JSON.
    pub data_json: String,
    pub data_truncated: bool,
    pub last_error: String,
}

impl std::fmt::Debug for EventContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventContent")
            .field("subject", &"<redacted>")
            .field("data_json", &"<redacted>")
            .field("data_truncated", &self.data_truncated)
            .field("last_error", &"<redacted>")
            .finish()
    }
}

/// One event as the store reads it. `content` is `Some` only when the caller sees private data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRow {
    pub summary: EventSummary,
    pub content: Option<EventContent>,
}

/// One page of events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventPage {
    pub events: Vec<EventSummary>,
    pub next_page_token: Option<String>,
    pub access: Access,
}

/// One event with the last runs that claimed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventDetail {
    pub event: EventSummary,
    pub access: Access,
    /// `None` when the caller does not see private data.
    pub content: Option<EventContent>,
    pub runs: Vec<RunView>,
}

/// One run as the store reads it. `final_output` and `error` are `Some` only when the store
/// selected them for a caller who sees private data.
#[derive(Clone, PartialEq, Eq)]
pub struct RunRow {
    pub id: Uuid,
    pub inbox: InboxId,
    pub status: String,
    pub report: Option<String>,
    pub error_class: Option<String>,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// Private.
    pub final_output: Option<String>,
    /// Private.
    pub error: Option<String>,
}

impl std::fmt::Debug for RunRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunRow")
            .field("id", &self.id)
            .field("inbox", &self.inbox)
            .field("status", &self.status)
            .field("report", &self.report)
            .field("error_class", &self.error_class)
            .field("started_at", &self.started_at)
            .field("finished_at", &self.finished_at)
            .field("input_tokens", &self.input_tokens)
            .field("output_tokens", &self.output_tokens)
            .field("final_output", &self.final_output.as_ref().map(|_| "<redacted>"))
            .field("error", &self.error.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// One run with the access of the caller to its inbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunView {
    pub run: RunRow,
    pub access: Access,
}

/// The scope of a run list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunScope {
    Inbox(InboxId),
    Agent(AgentId),
}

/// What the store needs to read a page of inboxes.
#[derive(Debug, Clone)]
pub struct InboxQuery {
    pub org: Uuid,
    /// Only the inboxes of this principal. `None` for an admin.
    pub principal: Option<Uuid>,
    pub agent: Option<Uuid>,
    pub needs_attention: bool,
    pub after: Option<Uuid>,
    pub limit: u32,
}

/// What the store needs to read a page of events.
#[derive(Debug, Clone)]
pub struct EventQuery {
    pub inbox: InboxId,
    pub status: Option<InboxEventStatus>,
    pub after: Option<Cursor>,
    pub limit: u32,
}

/// What the store needs to read a page of runs. A row of an inbox that is in `private` keeps its
/// private columns. A row of an inbox that is only in `visible` loses them in SQL.
#[derive(Debug, Clone)]
pub struct RunQuery {
    pub visible: Vec<Uuid>,
    pub private: Vec<Uuid>,
    pub after: Option<Cursor>,
    pub limit: u32,
}

/// The operator lists. One value serves all callers.
pub struct OperatorAdmin {
    store: Arc<dyn OperatorStore>,
    rule: AccessRule,
}

impl OperatorAdmin {
    #[must_use]
    pub fn new(store: Arc<dyn OperatorStore>, rule: AccessRule) -> Self {
        Self { store, rule }
    }

    /// The inboxes of an org, in order of inbox id. An admin gets every inbox. Another member gets
    /// the own inboxes. A caller who is not a member and not an admin gets an empty list.
    pub async fn list_inboxes(
        &self,
        caller: &Caller,
        org: Uuid,
        agent: Option<AgentId>,
        needs_attention: bool,
        page_size: u32,
        page_token: &str,
    ) -> Result<(Vec<OperatedInboxView>, Option<String>), AdminError> {
        refuse_api_key(caller)?;
        let standing = self.rule.standing(caller, org).await?;
        if !standing.is_admin() && !may_act_in_org(caller, org) {
            return Ok((Vec::new(), None));
        }
        let size = page_size_of(page_size)?;
        let agent_text = agent.as_ref().map(|a| a.uuid().to_string()).unwrap_or_default();
        let scope = cursor::scope("inboxes", &[&org.to_string(), &agent_text, if needs_attention { "attention" } else { "all" }]);
        let after = cursor::decode(page_token, &scope)?.map(|c| c.id);
        // An agent of another org is an unknown agent: the list is empty.
        if agent.as_ref().is_some_and(|a| a.org() != org) {
            return Ok((Vec::new(), None));
        }
        let query = InboxQuery {
            org,
            principal: (!standing.is_admin()).then(|| caller.principal.uuid()),
            agent: agent.as_ref().map(AgentId::uuid),
            needs_attention,
            after,
            limit: size + 1,
        };
        let mut rows = self.store.list_inboxes(&query).await?;
        let more = rows.len() > size as usize;
        rows.truncate(size as usize);
        let next = match (more, rows.last()) {
            (true, Some(last)) => Some(cursor::encode(
                &scope,
                &Cursor {
                    micros: 0,
                    id: last.facts.inbox.uuid(),
                },
            )),
            _ => None,
        };
        // One page resolves its accesses together, not one row after the other.
        let accesses = futures::future::join_all(rows.iter().map(|row| self.rule.known(caller, &standing, &row.facts))).await;
        let views = rows.into_iter().zip(accesses).filter_map(|(row, access)| access.map(|access| inbox_view(row, access))).collect();
        Ok((views, next))
    }

    /// One inbox with its counts.
    pub async fn get_inbox(&self, caller: &Caller, inbox: &InboxId) -> Result<OperatedInboxView, AdminError> {
        refuse_api_key(caller)?;
        let facts = self.store.inbox_facts(inbox).await?;
        let access = self.rule.inbox(caller, facts.as_ref()).await?;
        let facts = facts.ok_or(AdminError::Internal)?;
        let (dead_events, open_approvals) = self.store.inbox_counts(inbox).await?;
        Ok(inbox_view(InboxRow { facts, dead_events, open_approvals }, access))
    }

    /// The events of an inbox, newest first.
    pub async fn list_events(&self, caller: &Caller, inbox: &InboxId, status: Option<InboxEventStatus>, page_size: u32, page_token: &str) -> Result<EventPage, AdminError> {
        refuse_api_key(caller)?;
        let facts = self.store.inbox_facts(inbox).await?;
        let access = self.rule.inbox(caller, facts.as_ref()).await?;
        let size = page_size_of(page_size)?;
        let scope = cursor::scope("events", &[&inbox.org().to_string(), &inbox.uuid().to_string(), status.map_or("", InboxEventStatus::as_str)]);
        let after = cursor::decode(page_token, &scope)?;
        let mut events = self
            .store
            .list_events(&EventQuery {
                inbox: inbox.clone(),
                status,
                after,
                limit: size + 1,
            })
            .await?;
        let more = events.len() > size as usize;
        events.truncate(size as usize);
        let next = match (more, events.last()) {
            (true, Some(last)) => Some(cursor::encode(
                &scope,
                &Cursor {
                    micros: to_micros(last.received_at),
                    id: last.id,
                },
            )),
            _ => None,
        };
        Ok(EventPage {
            events,
            next_page_token: next,
            access,
        })
    }

    /// One event of an inbox, with the last runs that claimed it. An event of another inbox is
    /// [`AdminError::NotFound`].
    pub async fn get_event(&self, caller: &Caller, inbox: &InboxId, event: Uuid) -> Result<EventDetail, AdminError> {
        refuse_api_key(caller)?;
        let facts = self.store.inbox_facts(inbox).await?;
        let access = self.rule.inbox(caller, facts.as_ref()).await?;
        let sees = access.sees_private();
        let row = self.store.get_event(inbox, event, sees).await?.ok_or(AdminError::NotFound)?;
        let runs = self.store.event_runs(inbox, event, sees, EVENT_RUNS_MAX).await?;
        Ok(EventDetail {
            event: row.summary,
            access,
            content: row.content,
            runs: runs.into_iter().map(|run| RunView { run, access }).collect(),
        })
    }

    /// The runs of an inbox or of an agent, newest first. By agent, an admin of the org sees every
    /// inbox and another caller sees the own inboxes of the agent. A caller with none gets
    /// [`AdminError::Forbidden`], the answer for an unknown agent.
    pub async fn list_runs(&self, caller: &Caller, scope: RunScope, page_size: u32, page_token: &str) -> Result<(Vec<RunView>, Option<String>), AdminError> {
        refuse_api_key(caller)?;
        // The access of each visible inbox. For one inbox the access rule decides. For an agent
        // the standing of the caller in the org decides, and one inbox can differ from another.
        let (list, accesses): (String, Vec<(Uuid, Access)>) = match &scope {
            RunScope::Inbox(inbox) => {
                let facts = self.store.inbox_facts(inbox).await?;
                let access = self.rule.inbox(caller, facts.as_ref()).await?;
                (format!("{}/{}", inbox.org(), inbox.uuid()), vec![(inbox.uuid(), access)])
            }
            RunScope::Agent(agent) => {
                let standing = self.rule.standing(caller, agent.org()).await?;
                let principal = (!standing.is_admin()).then(|| caller.principal.uuid());
                let inboxes = self.store.agent_inboxes(agent, principal).await?;
                let known = futures::future::join_all(inboxes.iter().map(|facts| self.rule.known(caller, &standing, facts))).await;
                let accesses: Vec<(Uuid, Access)> = inboxes.iter().zip(known).filter_map(|(facts, access)| access.map(|access| (facts.inbox.uuid(), access))).collect();
                if accesses.is_empty() && !standing.is_admin() {
                    return Err(AdminError::Forbidden);
                }
                (format!("{}/{}", agent.org(), agent.uuid()), accesses)
            }
        };
        let list_name = if matches!(scope, RunScope::Inbox(_)) { "runs-inbox" } else { "runs-agent" };
        let size = page_size_of(page_size)?;
        let token_scope = cursor::scope(list_name, &[&list]);
        let after = cursor::decode(page_token, &token_scope)?;
        let access_of: HashMap<Uuid, Access> = accesses.iter().copied().collect();
        let query = RunQuery {
            visible: accesses.iter().map(|(id, _)| *id).collect(),
            private: accesses.iter().filter(|(_, access)| access.sees_private()).map(|(id, _)| *id).collect(),
            after,
            limit: size + 1,
        };
        let mut runs = self.store.list_runs(&query).await?;
        let more = runs.len() > size as usize;
        runs.truncate(size as usize);
        let next = match (more, runs.last()) {
            (true, Some(last)) => Some(cursor::encode(
                &token_scope,
                &Cursor {
                    micros: to_micros(last.started_at),
                    id: last.id,
                },
            )),
            _ => None,
        };
        let mut views = Vec::with_capacity(runs.len());
        for run in runs {
            // The query reads only visible inboxes, so a missing access is a fault.
            let access = *access_of.get(&run.inbox.uuid()).ok_or(AdminError::Internal)?;
            views.push(RunView { run, access });
        }
        Ok((views, next))
    }
}

fn inbox_view(row: InboxRow, access: Access) -> OperatedInboxView {
    OperatedInboxView {
        inbox: row.facts.inbox,
        agent: row.facts.agent,
        agent_name: row.facts.agent_name,
        principal: row.facts.principal,
        access,
        dead_events: row.dead_events,
        open_approvals: row.open_approvals,
        agent_archived: row.facts.agent_archived,
    }
}
