// SPDX-License-Identifier: Apache-2.0

//! The agent policy set of an organization (SMA-793): save, read and read compiled.
//!
//! The set holds Cedar policies in the namespace `Pgs::Agents`. A save compiles the source with
//! `paigasus_kernel::agent_policy::compile`, with no transaction open. Then one transaction
//! stores the version, enqueues `iam.agent_policy.set_published` and records the audit entry.
//! A read of an organization with no stored set gives version 0 and the default policy.

use chrono::DateTime;
use paigasus_iam_core::agent_policy::AgentPolicyVersion;
use paigasus_iam_core::{Action, AuditEntry, AuditOutcome, Clock, IdGenerator};
use paigasus_kernel::Prn;
use paigasus_kernel::agent_policy::{AGENT_SCHEMA_REVISION, AgentCompileError, DEFAULT_AGENT_POLICY, compile};
use serde_json::json;
use uuid::Uuid;

use super::{Author, RejectionReason, ToolPolicyRejection, ToolPolicyService, WriteResult, events};
use crate::application::error::TenancyError;

/// The rejections of a source that does not compile. An `Invalid` error gives one rejection
/// for each message, so that the caller sees every problem.
fn rejections_of(error: AgentCompileError) -> Vec<ToolPolicyRejection> {
    match error {
        AgentCompileError::Invalid(messages) => messages.into_iter().map(|m| ToolPolicyRejection::new(RejectionReason::PolicyInvalid, m)).collect(),
        AgentCompileError::Parse(message) => vec![ToolPolicyRejection::new(RejectionReason::PolicyInvalid, message)],
        e @ (AgentCompileError::MissingId | AgentCompileError::DuplicateId(_)) => vec![ToolPolicyRejection::new(RejectionReason::IdInvalid, e.to_string())],
        e @ AgentCompileError::Template(_) => vec![ToolPolicyRejection::new(RejectionReason::ShapeUnsupported, e.to_string())],
        // `AgentCompileError` is non-exhaustive. A new kind is a policy problem until it has
        // its own mapping.
        e => vec![ToolPolicyRejection::new(RejectionReason::PolicyInvalid, e.to_string())],
    }
}

/// The answer for an organization with no stored set: version 0.
fn default_version(org: Uuid, cedar: String) -> AgentPolicyVersion {
    AgentPolicyVersion {
        org,
        version: 0,
        source: DEFAULT_AGENT_POLICY.to_owned(),
        cedar,
        schema_revision: AGENT_SCHEMA_REVISION,
        created_by: String::new(),
        created_at: DateTime::UNIX_EPOCH,
    }
}

impl<I: IdGenerator, C: Clock> ToolPolicyService<I, C> {
    /// Saves the agent policy set of `org`. `expected_version` is the live version that the
    /// caller read (0 when the organization has no set). A stale value is a version conflict.
    pub async fn put_agent_set(&self, actor: &Prn, org: Uuid, source: &str, expected_version: u64) -> Result<WriteResult<AgentPolicyVersion>, TenancyError> {
        let org_prn = self.authorize_org(actor, org, Action::ManageToolPolicies).await?;
        if source.len() > self.limits.max_source_bytes {
            return Ok(WriteResult::Rejected(vec![ToolPolicyRejection::new(
                RejectionReason::PolicyInvalid,
                format!("the source is {} bytes; the limit is {} bytes", source.len(), self.limits.max_source_bytes),
            )]));
        }
        // A version number that cannot grow is a stale writer.
        let version = expected_version.checked_add(1).ok_or(TenancyError::ToolPolicyVersionConflict)?;
        let compiled = match compile(source) {
            Ok(compiled) => compiled,
            Err(error) => return Ok(WriteResult::Rejected(rejections_of(error))),
        };

        let author = Author::of(Some(actor));
        let now = self.clock.now();
        let stored = AgentPolicyVersion {
            org,
            version,
            source: source.to_owned(),
            cedar: compiled.cedar,
            schema_revision: compiled.schema_revision,
            created_by: author.created_by.clone(),
            created_at: now,
        };
        let corr = self.ids.new_correlation_id();
        let tx = self.uow.begin().await?;
        self.agent_repo.insert_live_in(&*tx, expected_version, &stored).await?;
        self.outbox.enqueue(&*tx, &events::agent_set_published(&*self.ids, corr, &author, &org_prn, org, &stored, now)).await?;
        let entry = AuditEntry {
            id: self.ids.new_audit_id(),
            occurred_at: now,
            actor_prn: author.actor_prn.clone(),
            action: "PutAgentPolicySet".to_owned(),
            resource_prn: Some(org_prn.canonical()),
            outcome: AuditOutcome::Committed,
            determining_policies: vec![],
            detail: json!({"version": version, "expected_version": expected_version}),
            correlation_id: Some(corr),
        };
        self.audit.record(&*tx, &entry).await?;
        tx.commit().await?;
        Ok(WriteResult::Accepted(stored))
    }

    /// The live agent policy set of `org`. With no stored set: version 0 and the default source.
    pub async fn get_agent_set(&self, actor: &Prn, org: Uuid) -> Result<AgentPolicyVersion, TenancyError> {
        self.authorize_org(actor, org, Action::ReadToolPolicies).await?;
        match self.agent_repo.live(org).await? {
            Some(v) => Ok(v),
            None => Ok(default_version(org, String::new())),
        }
    }

    /// The live compiled agent policies of `org`. With no stored set: version 0 and the compiled
    /// default policy.
    pub async fn get_compiled_agent_set(&self, actor: &Prn, org: Uuid) -> Result<AgentPolicyVersion, TenancyError> {
        self.authorize_org(actor, org, Action::ReadCompiledToolPolicies).await?;
        if let Some(v) = self.agent_repo.live(org).await? {
            return Ok(v);
        }
        let compiled = compile(DEFAULT_AGENT_POLICY).map_err(|error| {
            tracing::error!(%error, "the default agent policy does not compile; this must not happen");
            TenancyError::Internal
        })?;
        Ok(default_version(org, compiled.cedar))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::tool_policies::tests::harness;

    #[tokio::test]
    async fn an_expected_version_of_u64_max_is_a_conflict_and_stores_nothing() {
        let h = harness();
        let got = h.svc.put_agent_set(&h.actor, h.org, DEFAULT_AGENT_POLICY, u64::MAX).await;
        assert!(matches!(got, Err(TenancyError::ToolPolicyVersionConflict)), "{got:?}");
        assert!(h.outbox.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_put_stores_one_version_one_event_and_one_audit_entry() {
        let h = harness();
        let got = h.svc.put_agent_set(&h.actor, h.org, DEFAULT_AGENT_POLICY, 0).await.unwrap();
        let WriteResult::Accepted(v) = got else { panic!("the default policy compiles: {got:?}") };
        assert_eq!(v.version, 1);
        assert_eq!(h.outbox.0.lock().unwrap().len(), 1);
        assert_eq!(h.audit.0.lock().unwrap().len(), 1);
        let again = h.svc.put_agent_set(&h.actor, h.org, DEFAULT_AGENT_POLICY, 0).await;
        assert!(matches!(again, Err(TenancyError::ToolPolicyVersionConflict)), "{again:?}");
    }
}
