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
use crate::application::approver_clients::ApproverClients;
use crate::application::auth::CallerKind;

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

/// The store of the reply endpoint.
#[async_trait]
pub trait ApprovalStore: Send + Sync {
    /// The row `id` with the facts of its inbox, or `None`.
    async fn load(&self, id: PendingCallId) -> Result<Option<StoredApproval>, StoreError>;

    /// Step 6: the conditional update `open → decided` and the decision event of
    /// `approver_prn`, in one transaction.
    async fn decide(&self, id: PendingCallId, decision: Decision, approver_prn: &str) -> Result<DecideResult, StoreError>;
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

/// The application service of the reply endpoint.
pub struct ApprovalDesk {
    store: Arc<dyn ApprovalStore>,
    keys: Arc<TokenKeys>,
    iam: Arc<dyn Iam>,
    approvers: ApproverClients,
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

/// The approver of an authorized request: the canonical PRN of the caller, and the row.
struct Authorized {
    approver_prn: String,
    stored: StoredApproval,
}

impl ApprovalDesk {
    #[must_use]
    pub fn new(store: Arc<dyn ApprovalStore>, keys: Arc<TokenKeys>, iam: Arc<dyn Iam>, approvers: ApproverClients) -> Self {
        Self {
            store,
            keys,
            iam,
            approvers,
            warnings: RefusalWarnings::default(),
        }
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
        // The replies counter holds the six answers of spec 6.15. A refusal that no result names
        // (no credential, IAM down, a bad body, a store fault) is not counted.
        match self.decide_inner(bearer, token, decision, marked).await {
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

    /// Steps 1 to 6, with the result label of a reply that the store answered.
    async fn decide_inner(&self, bearer: Option<&str>, token: &str, decision: Option<Decision>, marked: bool) -> Result<(ApprovalView, ReplyResult), ReplyError> {
        let auth = self.authorize(bearer, token, marked).await?;
        let decision = decision.ok_or(ReplyError::BadRequest)?;
        let id = auth.stored.row.id;
        let result = self.store.decide(id, decision, &auth.approver_prn).await.map_err(|e| {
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
                    row = %row.id.uuid(),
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

    /// Steps 0 to 4a.
    async fn authorize(&self, bearer: Option<&str>, token: &str, marked: bool) -> Result<Authorized, ReplyError> {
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
        if !party.is_some_and(|c| self.approvers.allows(issuer, c)) {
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
        // 4. The approver is the inbox principal, in the org of the inbox (D1, C47).
        let org: Uuid = stored.row.inbox.org();
        if caller.principal.uuid() != stored.inbox_principal.uuid() || !member_orgs.contains(&org) {
            return Err(ReplyError::Forbidden);
        }
        // 4a. An archived agent never resumes, so its approvals are closed (C43).
        if stored.agent_archived {
            return Err(ReplyError::Closed);
        }
        Ok(Authorized {
            approver_prn: caller.principal.as_prn().canonical(),
            stored,
        })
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
