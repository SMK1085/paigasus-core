// SPDX-License-Identifier: Apache-2.0

//! The reply endpoint of a deferred tool call (spec 6.10): `ApprovalDesk` reads an approval by
//! its token and records the decision of the approver. The HTTP routes and the gRPC
//! `ApprovalService` both call it, so the order of the checks cannot differ between them.
//!
//! The order of the checks:
//! 1. The bearer credential is present and IAM accepts it (1a: IAM cannot be reached).
//! 2. The caller is an OIDC user. An API key is refused (C13). Step 2a (SMA-954): the token was
//!    issued to an approver client.
//! 3. The token parses, the row exists and the MAC verifies. Every failure gives the same
//!    [`ReplyError::NotFound`], so the endpoint is no oracle for row ids.
//! 4. The caller is the inbox principal, and the org of the inbox is one of the caller's orgs
//!    (D1, C47). 4a: the agent of the inbox is not archived.
//! 5. The decision of the request is approve or deny (decide only).
//! 6. The conditional update and the decision event, in one transaction (the store).
//!
//! The queue of the console (SMA-799) reaches steps 4 to 6 by the row id, with no token:
//! `decide_pending_with` runs 0, 1, 2, 2a, then 4, then 3, 4a, 5 and 6. Step 4 comes before step 3, so
//! a stranger cannot test which ids exist. Both paths share `admit` (0 to 2a), `entitle` (4) and
//! `record` (5 and 6). `list_pending` lists the approvals that wait in the inboxes of an org.
//!
//! No log line, error text or `Debug` output here holds the token, the prompt or the display copy.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use jiff::Timestamp;
use paigasus_agent_host_core::deferral::{ArgsHash, Decision, PendingToolCallState};
use paigasus_agent_host_core::ids::{CallId, DeferralId, InboxId, PendingCallId, PrincipalId, RunId, ThreadId};
use paigasus_agent_host_core::ports::StoreError;
use uuid::Uuid;

use crate::adapters::approvals::metrics::{RefusalReason, ReplyResult, count_refusal, count_reply, record_wait};
use crate::adapters::approvals::token::{MacFields, TokenKeys, parse, verify};
use crate::adapters::helikon::permissions::log_tool_name;
use crate::adapters::http::auth::authenticate;
use crate::adapters::http::error::ApiError;
use crate::adapters::iam::Iam;
use crate::adapters::persistence::time::to_micros;
use crate::application::agents::{AdminError, page_size_of};
use crate::application::approver_clients::ApproverClients;
use crate::application::auth::{Caller, CallerKind, may_act_in_org};
use crate::application::operator::{Access, AccessRule, Cursor, InboxFacts, cursor, refuse_api_key};

/// A refusal of the reply endpoint. Each transport maps a variant to one answer. A variant holds
/// no caller input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyError {
    /// No bearer credential, or IAM refuses it.
    Unauthenticated,
    /// IAM cannot be reached. The client can retry.
    IamUnavailable,
    /// The caller is not an OIDC user, or not the approver of this approval.
    Forbidden,
    /// The token does not name an approval. Every bad token gives this one answer.
    NotFound,
    /// The approval has another decision, or it ended.
    Closed,
    /// The approval expired before the decision.
    Expired,
    /// The decision of the request is not approve or deny.
    BadRequest,
    /// The store failed. The client can retry.
    StoreUnavailable,
    /// An unexpected fault, for example a principal PRN from IAM that does not parse.
    Internal,
}

/// One `pending_tool_call` row, as the reply endpoint reads it. It holds no token and no raw
/// argument. `Debug` hides the nonce, the prompt and the display copy.
#[derive(Clone)]
pub struct ApprovalRow {
    pub id: PendingCallId,
    pub inbox: InboxId,
    pub thread: ThreadId,
    /// The run that deferred the call. It is for the log line and the metrics only.
    pub run: RunId,
    pub deferral_id: DeferralId,
    pub call_id: CallId,
    pub tool: String,
    pub prompt: String,
    pub display_args: String,
    pub display_truncated: bool,
    pub args_hash: ArgsHash,
    pub token_nonce: [u8; 16],
    pub state: PendingToolCallState,
    pub decision: Option<Decision>,
    pub expires_at: Timestamp,
    /// When the row was written. The wait histogram starts here.
    pub created_at: Timestamp,
    pub decided_at: Option<Timestamp>,
    pub decided_by: Option<String>,
}

impl std::fmt::Debug for ApprovalRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApprovalRow")
            .field("id", &self.id)
            .field("inbox", &self.inbox)
            .field("thread", &self.thread)
            .field("run", &self.run)
            .field("deferral_id", &self.deferral_id)
            .field("call_id", &self.call_id)
            .field("tool", &self.tool)
            .field("prompt", &"<redacted>")
            .field("display_args", &"<redacted>")
            .field("display_truncated", &self.display_truncated)
            .field("args_hash", &self.args_hash)
            .field("token_nonce", &"<redacted>")
            .field("state", &self.state)
            .field("decision", &self.decision)
            .field("expires_at", &self.expires_at)
            .field("created_at", &self.created_at)
            .field("decided_at", &self.decided_at)
            .field("decided_by", &self.decided_by)
            .finish()
    }
}

impl ApprovalRow {
    /// The fields of the MAC, from the stored row.
    fn mac_fields(&self) -> MacFields<'_> {
        MacFields {
            inbox: &self.inbox,
            thread: self.thread,
            id: self.id,
            deferral_id: &self.deferral_id,
            call_id: &self.call_id,
            args_hash: &self.args_hash,
            expires_at: self.expires_at,
            nonce: &self.token_nonce,
        }
    }
}

/// A row with the facts of its inbox that the checks need.
#[derive(Debug, Clone)]
pub struct StoredApproval {
    pub row: ApprovalRow,
    /// The principal of the inbox: the only approver (D1).
    pub inbox_principal: PrincipalId,
    /// The agent of the inbox is archived (step 4a).
    pub agent_archived: bool,
    pub agent_name: String,
}

/// The result of the conditional update of step 6.
#[derive(Debug, Clone)]
pub enum DecideResult {
    /// The update changed the row from `open` to `decided`, and the decision event is in the
    /// same transaction.
    Recorded(ApprovalRow),
    /// The update changed no row. `expired` is `expires_at <= now()` by the database clock.
    NotOpen { row: ApprovalRow, expired: bool },
    /// The event insert found the agent archived. The transaction rolled back.
    Archived,
}

/// What the store needs to read a page of pending approvals.
#[derive(Debug, Clone)]
pub struct PendingQuery {
    pub org: Uuid,
    /// Only this inbox, or every inbox of the org.
    pub inbox: Option<Uuid>,
    /// Only the inboxes of this principal. `None` for an admin.
    pub principal: Option<Uuid>,
    /// The (expiry, id) of the last row of the page before.
    pub after: Option<Cursor>,
    pub limit: u32,
}

/// One open approval in a list, with the facts of its inbox. It holds no private column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRow {
    pub id: PendingCallId,
    pub facts: InboxFacts,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
}

/// The store of the reply endpoint.
#[async_trait]
pub trait ApprovalStore: Send + Sync {
    /// The row `id` with the facts of its inbox, or `None`. The email path reads by the token.
    async fn load(&self, id: PendingCallId) -> Result<Option<StoredApproval>, StoreError>;

    /// The row `id` of `inbox`, or `None`. The query binds the inbox, so the id of another inbox
    /// gives `None`.
    async fn load_in(&self, inbox: &InboxId, id: PendingCallId) -> Result<Option<StoredApproval>, StoreError>;

    /// The rows of `keys`, in one read. Each key is an (inbox, id) pair, and the query binds the
    /// two together for each row, so a row of another inbox is not read. The org of every key is
    /// `org`. The order of the answer is not defined, and a missing row is missing from it.
    async fn load_batch(&self, org: Uuid, keys: &[(InboxId, PendingCallId)]) -> Result<Vec<StoredApproval>, StoreError>;

    /// The principal of `inbox`, or `None` for an unknown inbox. It reads no approval row.
    async fn inbox_principal(&self, inbox: &InboxId) -> Result<Option<PrincipalId>, StoreError>;

    /// The facts of `inbox`, or `None` for an unknown inbox. The query binds the org of `inbox`.
    async fn inbox_facts(&self, inbox: &InboxId) -> Result<Option<InboxFacts>, StoreError>;

    /// Step 6: the conditional update `open → decided` and the decision event of
    /// `approver_prn`, in one transaction. The update binds the inbox of the row.
    async fn decide(&self, inbox: &InboxId, id: PendingCallId, decision: Decision, approver_prn: &str) -> Result<DecideResult, StoreError>;

    /// One page of open approvals, earliest expiry first by (expiry, id). It leaves out an expired
    /// row and a row of an archived agent. No private column.
    async fn list_pending(&self, query: &PendingQuery) -> Result<Vec<PendingRow>, StoreError>;
}

/// The answer of the reply endpoint: the fields of the proto `Approval`. It never holds the
/// token or the raw arguments. `Debug` hides the prompt and the display copy.
#[derive(Clone, PartialEq, Eq)]
pub struct ApprovalView {
    pub deferral_id: String,
    pub tool: String,
    pub prompt: String,
    pub display_args: String,
    pub display_args_truncated: bool,
    /// 64 lowercase hex characters.
    pub args_hash: String,
    pub expires_at: Timestamp,
    pub state: PendingToolCallState,
    pub agent_name: String,
    pub inbox_prn: String,
    pub decision: Option<Decision>,
    pub decided_at: Option<Timestamp>,
}

impl std::fmt::Debug for ApprovalView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApprovalView")
            .field("deferral_id", &self.deferral_id)
            .field("tool", &self.tool)
            .field("prompt", &"<redacted>")
            .field("display_args", &"<redacted>")
            .field("display_args_truncated", &self.display_args_truncated)
            .field("args_hash", &self.args_hash)
            .field("expires_at", &self.expires_at)
            .field("state", &self.state)
            .field("agent_name", &self.agent_name)
            .field("inbox_prn", &self.inbox_prn)
            .field("decision", &self.decision)
            .field("decided_at", &self.decided_at)
            .finish()
    }
}

impl ApprovalView {
    fn of(row: &ApprovalRow, agent_name: &str) -> Self {
        Self {
            deferral_id: row.deferral_id.as_str().to_owned(),
            tool: row.tool.clone(),
            prompt: row.prompt.clone(),
            display_args: row.display_args.clone(),
            display_args_truncated: row.display_truncated,
            args_hash: row.args_hash.to_hex(),
            expires_at: row.expires_at,
            state: row.state,
            agent_name: agent_name.to_owned(),
            inbox_prn: row.inbox.as_prn().canonical(),
            decision: row.decision,
            decided_at: row.decided_at,
        }
    }
}

/// Why a row of the queue holds no approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalHidden {
    /// The caller does not own the inbox.
    NotOwner,
    /// The caller owns the inbox, but the token is not from an approver client.
    ApproverClientRequired,
}

/// One approval of the queue. `approval` holds the private fields. It is `Some` only for the
/// owner of the inbox with an approver client, and then `hidden` is `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingView {
    pub id: PendingCallId,
    pub inbox: InboxId,
    pub agent_name: String,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    pub access: Access,
    pub hidden: Option<ApprovalHidden>,
    pub approval: Option<ApprovalView>,
}

/// The application service of the reply endpoint.
pub struct ApprovalDesk {
    store: Arc<dyn ApprovalStore>,
    keys: Arc<TokenKeys>,
    iam: Arc<dyn Iam>,
    approvers: ApproverClients,
    access: Arc<AccessRule>,
    warnings: RefusalWarnings,
}

/// The least time between two `warn` lines of one refusal reason.
const REFUSAL_WARN_INTERVAL: Duration = Duration::from_secs(60);

/// A rate limit for the refusal `warn` lines: one line for each reason in each interval.
#[derive(Debug, Default)]
pub(crate) struct RefusalWarnings {
    last: Mutex<HashMap<RefusalReason, Instant>>,
}

impl RefusalWarnings {
    /// Whether a line for `reason` may be written at `now`. A `true` starts a new interval.
    fn should_warn(&self, reason: RefusalReason, now: Instant) -> bool {
        let mut last = self.last.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match last.get(&reason) {
            Some(prev) if now.saturating_duration_since(*prev) < REFUSAL_WARN_INTERVAL => false,
            _ => {
                last.insert(reason, now);
                true
            }
        }
    }
}

/// A caller who passed steps 0 to 2a: an OIDC user from an approver client, with no agent marker.
/// It holds the facts that step 4 needs.
#[derive(Debug)]
struct Admitted {
    principal: PrincipalId,
    approver_prn: String,
    member_orgs: Vec<Uuid>,
}

/// The approver of an authorized request: the canonical PRN of the caller, and the row.
struct Authorized {
    approver_prn: String,
    stored: StoredApproval,
    /// The action of the log line: the RPC name.
    action: &'static str,
    /// How the caller came: `email_link` (the token) or `console` (the row id).
    path: &'static str,
}

/// The error of `decide_pending_with`: a refusal of the desk, or the error of the caller's parse
/// of the ids. The parse runs after steps 0 to 2a, so a bad id never comes before them.
#[derive(Debug, PartialEq, Eq)]
pub enum PendingError<E> {
    Reply(ReplyError),
    Ids(E),
}

impl ApprovalDesk {
    #[must_use]
    pub fn new(store: Arc<dyn ApprovalStore>, keys: Arc<TokenKeys>, iam: Arc<dyn Iam>, approvers: ApproverClients) -> Self {
        let iam_for_access = Arc::clone(&iam);
        Self {
            store,
            keys,
            iam,
            approvers,
            access: Arc::new(AccessRule::new(iam_for_access, None)),
            warnings: RefusalWarnings::default(),
        }
    }

    /// Use `access` for the queue. `new` makes a rule with no principal check. Pass an `Arc` to
    /// share one rule (one cache) with the operator API.
    #[must_use]
    pub fn with_access_rule(mut self, access: impl Into<Arc<AccessRule>>) -> Self {
        self.access = access.into();
        self
    }

    /// The access rule of the queue.
    #[must_use]
    pub fn access_rule(&self) -> &Arc<AccessRule> {
        &self.access
    }

    /// The IAM link that authenticates the caller.
    #[must_use]
    pub fn iam(&self) -> &Arc<dyn Iam> {
        &self.iam
    }

    /// Steps 0 to 4a, then the approval. `marked` is true when the request carries the agent marker.
    ///
    /// # Errors
    /// The [`ReplyError`] of the first check that fails.
    pub async fn get(&self, bearer: Option<&str>, token: &str, marked: bool) -> Result<ApprovalView, ReplyError> {
        let auth = self.authorize(bearer, token, marked).await?;
        Ok(ApprovalView::of(&auth.stored.row, &auth.stored.agent_name))
    }

    /// Steps 1 to 6. `decision` is `None` when the request holds no valid decision; that is step
    /// 5, after the checks of the caller and the token. A repeat of the decision that the same
    /// approver recorded is a success (C14). The answer reads `decision`, never `state`.
    ///
    /// # Errors
    /// The [`ReplyError`] of the first check that fails.
    pub async fn decide(&self, bearer: Option<&str>, token: &str, decision: Option<Decision>, marked: bool) -> Result<ApprovalView, ReplyError> {
        let outcome = async {
            let auth = self.authorize(bearer, token, marked).await?;
            self.record(auth, decision).await
        }
        .await;
        counted(outcome)
    }

    /// Decide an approval of the queue by its row id (SMA-799 spec 5.3). The order is 0, 1, 2, 2a,
    /// then 4, then 3, then 4a, 5 and 6. Step 4 comes first: an admin, a stranger and an unknown
    /// inbox get the same [`ReplyError::Forbidden`], and no approval row is read for them. Only the
    /// owner of the inbox learns that an id is not in it ([`ReplyError::NotFound`]).
    ///
    /// No MAC is checked, because no token exists. The row id alone decides nothing: the caller
    /// is the owner, with an approver client, and the update binds the inbox.
    ///
    /// The ids come as a closure, `ids`, so a transport can parse them. It runs after steps 0 to
    /// 2a: a marked request, a request with no credential and a wrong client get their own
    /// answer, whatever the ids are.
    ///
    /// # Errors
    /// [`PendingError::Reply`] for a refusal of the desk, [`PendingError::Ids`] for the error of `ids`.
    pub async fn decide_pending_with<E>(
        &self,
        bearer: Option<&str>,
        marked: bool,
        ids: impl FnOnce() -> Result<(InboxId, PendingCallId), E>,
        decision: Option<Decision>,
    ) -> Result<ApprovalView, PendingError<E>> {
        let mut bad = None;
        let outcome = async {
            let admitted = self.admit(bearer, marked).await?;
            match ids() {
                Ok((inbox, id)) => self.decide_pending_after_admit(admitted, &inbox, id, decision).await,
                Err(e) => {
                    bad = Some(e);
                    Err(ReplyError::BadRequest)
                }
            }
        }
        .await;
        // `BadRequest` has no result label, so a bad id is not counted.
        match (counted(outcome), bad) {
            (Err(_), Some(e)) => Err(PendingError::Ids(e)),
            (result, _) => result.map_err(PendingError::Reply),
        }
    }

    /// Steps 4, 3, 4a, 5 and 6 of the decision by id.
    async fn decide_pending_after_admit(&self, admitted: Admitted, inbox: &InboxId, id: PendingCallId, decision: Option<Decision>) -> Result<(ApprovalView, ReplyResult), ReplyError> {
        // 4. Before the row, so a stranger cannot test which ids exist. An unknown inbox has no
        // principal, and it gets the same answer as a caller who is not the owner.
        let principal = self
            .store
            .inbox_principal(inbox)
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "the inbox of an approval cannot be read");
                ReplyError::StoreUnavailable
            })?
            .ok_or(ReplyError::Forbidden)?;
        Self::entitle(&admitted, inbox, &principal)?;
        // 3. The row of this inbox. No MAC: the owner is known and no token exists.
        let stored = self
            .store
            .load_in(inbox, id)
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "the approval cannot be read");
                ReplyError::StoreUnavailable
            })?
            .ok_or(ReplyError::NotFound)?;
        // 4a. An archived agent never resumes, so its approvals are closed (C43).
        if stored.agent_archived {
            return Err(ReplyError::Closed);
        }
        // 5 and 6.
        self.record(
            Authorized {
                approver_prn: admitted.approver_prn,
                stored,
                action: "DecidePendingApproval",
                path: "console",
            },
            decision,
        )
        .await
    }

    /// The approvals that wait in the inboxes of `org`, earliest expiry first (SMA-799 spec 5.3).
    /// `caller` is authenticated, and the transport refused a request with the agent marker.
    ///
    /// The order: refuse an API key; the access (one inbox: the rule of the inbox; no inbox: the
    /// standing in the org); the page size and the token; the page query. An admin sees the rows
    /// of the org. Another member sees the own inboxes. A caller who is no member of the org and
    /// no admin gets an empty list. The page query reads no private column: the rows that give
    /// the approval are read after it, one by one, by the inbox and the id.
    ///
    /// # Errors
    /// [`AdminError::Forbidden`] for an API key, and for an inbox that the caller may not see. An
    /// IAM outage is an error, never a shorter list.
    pub async fn list_pending(&self, caller: &Caller, org: Uuid, inbox: Option<&InboxId>, page_size: u32, page_token: &str) -> Result<(Vec<PendingView>, Option<String>), AdminError> {
        refuse_api_key(caller)?;
        // The access: the rule of one inbox, or the standing in the org.
        let (standing, one_access) = match inbox {
            Some(inbox) => {
                // An inbox of another org is an unknown inbox.
                let facts = if inbox.org() == org {
                    self.store.inbox_facts(inbox).await.map_err(store_unavailable)?
                } else {
                    None
                };
                (None, Some(self.access.inbox(caller, facts.as_ref()).await?))
            }
            None => {
                let standing = self.access.standing(caller, org).await?;
                if !standing.is_admin() && !may_act_in_org(caller, org) {
                    return Ok((Vec::new(), None));
                }
                (Some(standing), None)
            }
        };
        let size = page_size_of(page_size)?;
        let scope = cursor::scope("approvals", &[&org.to_string(), &inbox.map(|i| i.uuid().to_string()).unwrap_or_default()]);
        let after = cursor::decode(page_token, &scope)?;
        let query = PendingQuery {
            org,
            inbox: inbox.map(InboxId::uuid),
            principal: standing.as_ref().is_some_and(|s| !s.is_admin()).then(|| caller.principal.uuid()),
            after,
            limit: size + 1,
        };
        let mut rows = self.store.list_pending(&query).await.map_err(store_unavailable)?;
        let more = rows.len() > size as usize;
        rows.truncate(size as usize);
        let next = match (more, rows.last()) {
            (true, Some(last)) => Some(cursor::encode(
                &scope,
                &Cursor {
                    micros: to_micros(last.expires_at),
                    id: last.id.uuid(),
                },
            )),
            _ => None,
        };
        // The access of each row of this page, all at the same time.
        let accesses: Vec<Option<Access>> = match (&standing, one_access) {
            (Some(standing), _) => futures::future::join_all(rows.iter().map(|row| self.access.known(caller, standing, &row.facts))).await,
            (None, access) => rows.iter().map(|_| access).collect(),
        };
        // A row with no access is a fault, and it is an error and never a shorter page.
        if accesses.iter().any(Option::is_none) {
            tracing::error!("an approval page holds an inbox with no access for the caller");
            return Err(AdminError::Internal);
        }
        let with_client = self.caller_has_approver_client(caller);
        // The rows that give the approval are read in one query, by (inbox, id) pairs. A row that
        // is missing is an error and never a shorter page.
        let rows: Vec<(PendingRow, Access)> = rows.into_iter().zip(accesses).map(|(row, access)| (row, access.unwrap_or(Access::Admin))).collect();
        let keys: Vec<(InboxId, PendingCallId)> = rows
            .iter()
            .filter(|(_, access)| gives_approval(*access, with_client))
            .map(|(row, _)| (row.facts.inbox.clone(), row.id))
            .collect();
        let mut stored: HashMap<PendingCallId, StoredApproval> = if keys.is_empty() {
            HashMap::new()
        } else {
            self.store.load_batch(org, &keys).await.map_err(store_unavailable)?.into_iter().map(|s| (s.row.id, s)).collect()
        };
        let mut views = Vec::with_capacity(rows.len());
        for (row, access) in rows {
            let hidden = match (access, with_client) {
                (Access::Owner, true) => None,
                (Access::Owner, false) => Some(ApprovalHidden::ApproverClientRequired),
                (Access::Admin | Access::AdminServiceAccount, _) => Some(ApprovalHidden::NotOwner),
            };
            let approval = if hidden.is_none() {
                let s = stored.remove(&row.id).ok_or_else(|| {
                    tracing::error!("an approval of the page is gone");
                    AdminError::Internal
                })?;
                Some(ApprovalView::of(&s.row, &s.agent_name))
            } else {
                None
            };
            views.push(PendingView {
                id: row.id,
                inbox: row.facts.inbox,
                agent_name: row.facts.agent_name,
                created_at: row.created_at,
                expires_at: row.expires_at,
                access,
                hidden,
                approval,
            });
        }
        Ok((views, next))
    }

    /// Is the token of `caller` from an approver client? An API key never is.
    fn caller_has_approver_client(&self, caller: &Caller) -> bool {
        self.approvers.admits(caller)
    }

    /// The approver clients of the desk. The operator API uses the same list to tell the console
    /// whether the caller can decide an approval.
    #[must_use]
    pub fn approver_clients(&self) -> &ApproverClients {
        &self.approvers
    }

    /// Is `client` of `issuer` an approver client? Step 2a uses this check. The queue and the
    /// operator API use `ApproverClients::admits`, the other path of the same client rule.
    fn is_approver_client(&self, issuer: &str, client: Option<&str>) -> bool {
        client.is_some_and(|c| self.approvers.allows(issuer, c))
    }

    /// Steps 5 and 6: the decision of the request, then the conditional update and the event.
    /// The result is the answer and its label for the replies counter.
    async fn record(&self, auth: Authorized, decision: Option<Decision>) -> Result<(ApprovalView, ReplyResult), ReplyError> {
        let decision = decision.ok_or(ReplyError::BadRequest)?;
        let id = auth.stored.row.id;
        let result = self.store.decide(&auth.stored.row.inbox, id, decision, &auth.approver_prn).await.map_err(|e| {
            tracing::error!(error = %e, row = %id.uuid(), "the approval decision cannot be recorded");
            ReplyError::StoreUnavailable
        })?;
        match result {
            DecideResult::Recorded(row) => {
                // The store committed the decision. The wait is the time a person took.
                if let Some(decided_at) = row.decided_at {
                    let wait = decided_at.duration_since(row.created_at);
                    record_wait(wait.as_secs_f64());
                }
                tracing::info!(
                    action = auth.action,
                    path = auth.path,
                    row = %row.id.uuid(),
                    inbox = %row.inbox.as_prn().canonical(),
                    approver = %auth.approver_prn,
                    deferral_id = row.deferral_id.as_str(),
                    run = %row.run.uuid(),
                    tool = log_tool_name(&row.tool),
                    decision = decision.as_str(),
                    "an approver recorded a decision on a deferred tool call"
                );
                Ok((ApprovalView::of(&row, &auth.stored.agent_name), ReplyResult::Recorded))
            }
            DecideResult::Archived => Err(ReplyError::Closed),
            // A row with a decision answers by that decision, also after its expiry time: the same
            // decision is a repeat, and every other answer is closed. Only a row with no decision
            // can be expired.
            DecideResult::NotOpen { row, expired } => {
                if row.decision.is_some() {
                    if row.decision == Some(decision) && row.decided_by.as_deref() == Some(auth.approver_prn.as_str()) {
                        Ok((ApprovalView::of(&row, &auth.stored.agent_name), ReplyResult::Repeated))
                    } else {
                        Err(ReplyError::Closed)
                    }
                } else if expired || row.state == PendingToolCallState::Expired {
                    Err(ReplyError::Expired)
                } else {
                    Err(ReplyError::Closed)
                }
            }
        }
    }

    /// Steps 0 to 2a: the agent marker, the credential, an OIDC user, an approver client.
    async fn admit(&self, bearer: Option<&str>, marked: bool) -> Result<Admitted, ReplyError> {
        // 0. A request through the egress sidecar is never an approval (SMA-954, §6.7).
        if marked {
            count_refusal(RefusalReason::AgentMarker);
            if self.warnings.should_warn(RefusalReason::AgentMarker, Instant::now()) {
                tracing::warn!(reason = "agent_marker", "approval refused: the request came through the egress sidecar");
            }
            return Err(ReplyError::Forbidden);
        }
        // 1. The bearer credential, and IAM (1a).
        let bearer = bearer.ok_or(ReplyError::Unauthenticated)?;
        let caller = authenticate(self.iam.as_ref(), bearer).await.map_err(|e| match e {
            ApiError::InvalidToken => ReplyError::Unauthenticated,
            ApiError::IamUnavailable => ReplyError::IamUnavailable,
            _ => ReplyError::Internal,
        })?;
        // 2. Only an OIDC user decides (C13).
        let CallerKind::Oidc {
            member_orgs,
            issuer,
            authorized_party,
        } = &caller.kind
        else {
            return Err(ReplyError::Forbidden);
        };
        // 2a. The token was issued to an approver client (SMA-954). Before the token check, so a
        // wrong client learns nothing about the token, the row or the MAC.
        let party = authorized_party.as_deref();
        if !self.is_approver_client(issuer, party) {
            count_refusal(RefusalReason::Client);
            if self.warnings.should_warn(RefusalReason::Client, Instant::now()) {
                tracing::warn!(
                    principal = %caller.principal.as_prn().canonical(),
                    issuer = %issuer,
                    client_id = %party.unwrap_or("none"),
                    "approval refused: the token is not from an approver client"
                );
            }
            return Err(ReplyError::Forbidden);
        }
        Ok(Admitted {
            approver_prn: caller.principal.as_prn().canonical(),
            principal: caller.principal.clone(),
            member_orgs: member_orgs.clone(),
        })
    }

    /// Step 4: the approver is the inbox principal, in the org of the inbox (D1, C47).
    fn entitle(admitted: &Admitted, inbox: &InboxId, principal: &PrincipalId) -> Result<(), ReplyError> {
        if admitted.principal.uuid() != principal.uuid() || !admitted.member_orgs.contains(&inbox.org()) {
            return Err(ReplyError::Forbidden);
        }
        Ok(())
    }

    /// Steps 0 to 4a of the email path.
    async fn authorize(&self, bearer: Option<&str>, token: &str, marked: bool) -> Result<Authorized, ReplyError> {
        let admitted = self.admit(bearer, marked).await?;
        // 3. The token, the row and the MAC. Each failure is the same `NotFound`.
        let parsed = parse(token).ok_or(ReplyError::NotFound)?;
        let stored = self
            .store
            .load(parsed.id)
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "the approval cannot be read");
                ReplyError::StoreUnavailable
            })?
            .ok_or(ReplyError::NotFound)?;
        if !verify(&self.keys, &parsed, &stored.row.mac_fields()) {
            return Err(ReplyError::NotFound);
        }
        // 4.
        Self::entitle(&admitted, &stored.row.inbox, &stored.inbox_principal)?;
        // 4a. An archived agent never resumes, so its approvals are closed (C43).
        if stored.agent_archived {
            return Err(ReplyError::Closed);
        }
        Ok(Authorized {
            approver_prn: admitted.approver_prn,
            stored,
            action: "DecideApproval",
            path: "email_link",
        })
    }
}

/// Does a row give the approval? Only the owner with an approver client gets it.
fn gives_approval(access: Access, with_client: bool) -> bool {
    access == Access::Owner && with_client
}

/// The answer for a failed store read of the queue. The detail stays in the log.
fn store_unavailable(e: StoreError) -> AdminError {
    tracing::error!(error = %e, "the approval queue cannot be read");
    AdminError::StoreUnavailable
}

/// Count the answer of a decision in the replies counter, and return the view. The counter holds
/// the six answers of spec 6.15. A refusal that no result names (no credential, IAM down, a bad
/// body, a store fault) is not counted. Both paths count through this one function.
fn counted(outcome: Result<(ApprovalView, ReplyResult), ReplyError>) -> Result<ApprovalView, ReplyError> {
    match outcome {
        Ok((view, result)) => {
            count_reply(result);
            Ok(view)
        }
        Err(e) => {
            let result = match e {
                ReplyError::Closed => Some(ReplyResult::Closed),
                ReplyError::Expired => Some(ReplyResult::Expired),
                ReplyError::Forbidden => Some(ReplyResult::Forbidden),
                ReplyError::NotFound => Some(ReplyResult::NotFound),
                ReplyError::Unauthenticated | ReplyError::IamUnavailable | ReplyError::BadRequest | ReplyError::StoreUnavailable | ReplyError::Internal => None,
            };
            if let Some(result) = result {
                count_reply(result);
            }
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> ApprovalRow {
        ApprovalRow {
            id: PendingCallId::from_uuid(Uuid::from_u128(7)),
            inbox: InboxId::new(Uuid::from_u128(1), Uuid::from_u128(2)),
            thread: ThreadId::from_uuid(Uuid::from_u128(3)),
            run: RunId::new(Uuid::from_u128(1), Uuid::from_u128(8)),
            deferral_id: DeferralId::parse("def-1").unwrap(),
            call_id: CallId::parse("call_1").unwrap(),
            tool: "send_mail".into(),
            prompt: "PROMPT-MARKER".into(),
            display_args: "DISPLAY-MARKER".into(),
            display_truncated: false,
            args_hash: ArgsHash::from_bytes([0xab; 32]),
            token_nonce: [0x5a; 16],
            state: PendingToolCallState::Open,
            decision: None,
            expires_at: "2026-12-18T10:00:01Z".parse().unwrap(),
            created_at: "2026-12-15T10:00:01Z".parse().unwrap(),
            decided_at: None,
            decided_by: None,
        }
    }

    #[test]
    fn refusal_warnings_limit_one_line_per_reason_per_interval() {
        let warnings = RefusalWarnings::default();
        let t0 = Instant::now();
        assert!(warnings.should_warn(RefusalReason::Client, t0));
        assert!(!warnings.should_warn(RefusalReason::Client, t0 + Duration::from_secs(59)));
        assert!(warnings.should_warn(RefusalReason::Client, t0 + Duration::from_secs(60)));
    }

    #[test]
    fn no_debug_output_holds_the_prompt_the_display_copy_or_the_nonce() {
        let row = row();
        let view = ApprovalView::of(&row, "Helper");
        let stored = StoredApproval {
            row: row.clone(),
            inbox_principal: PrincipalId::from_uuid(Uuid::from_u128(4)),
            agent_archived: false,
            agent_name: "Helper".into(),
        };
        for text in [
            format!("{row:?}"),
            format!("{view:?}"),
            format!("{stored:?}"),
            format!("{:?}", DecideResult::Recorded(row.clone())),
            format!("{:?}", DecideResult::NotOpen { row: row.clone(), expired: true }),
        ] {
            assert!(!text.contains("PROMPT-MARKER"), "{text}");
            assert!(!text.contains("DISPLAY-MARKER"), "{text}");
            assert!(!text.contains("90, 90"), "{text}");
            assert!(text.contains("def-1"), "{text}");
        }
    }

    #[test]
    fn the_view_holds_the_fields_of_the_row() {
        let mut row = row();
        row.decision = Some(Decision::Approve);
        let view = ApprovalView::of(&row, "Helper");
        assert_eq!(view.deferral_id, "def-1");
        assert_eq!(view.prompt, "PROMPT-MARKER");
        assert_eq!(view.display_args, "DISPLAY-MARKER");
        assert_eq!(view.args_hash, "ab".repeat(32));
        assert_eq!(view.inbox_prn, InboxId::new(Uuid::from_u128(1), Uuid::from_u128(2)).as_prn().canonical());
        assert_eq!(view.agent_name, "Helper");
        assert_eq!(view.decision, Some(Decision::Approve));
    }
}
