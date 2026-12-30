// SPDX-License-Identifier: Apache-2.0

//! The error answer of the agent API (SMA-852 spec §6.6): `{"error":{"code","message"}}` and, when
//! the error has metadata, `"metadata":{…}`. A reason that ingress already has is answered by
//! [`ApiError`], so its code, status and message exist once. Only the reasons of the agent API
//! have their own arms here. The caller's value goes only into the metadata, never into the
//! message.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};

use crate::adapters::http::error::ApiError;
use crate::application::agents::AdminError;
use crate::application::delivery::TARGET_NOT_ALLOWED;

/// An answer of the agent API that is not a success.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentApiError(pub AdminError);

/// The metadata of an error: pairs of a key and a value.
pub type Metadata = Vec<(&'static str, String)>;

/// The answer of a reason that ingress has too. It has no metadata.
fn shared(error: ApiError) -> (StatusCode, &'static str, &'static str, Metadata) {
    let (status, code, message) = error.parts();
    (status, code, message, Vec::new())
}

impl AgentApiError {
    /// The status, the registered code, the fixed message and the metadata (spec §6.6).
    #[must_use]
    pub fn parts(&self) -> (StatusCode, &'static str, &'static str, Metadata) {
        match &self.0 {
            AdminError::InvalidToken => shared(ApiError::InvalidToken),
            AdminError::Forbidden => shared(ApiError::Forbidden),
            AdminError::IamUnavailable => shared(ApiError::IamUnavailable),
            AdminError::StoreUnavailable => shared(ApiError::StoreUnavailable),
            AdminError::Internal => shared(ApiError::Internal),
            AdminError::Archived => shared(ApiError::AgentArchived),
            AdminError::InvalidRequestBody => shared(ApiError::BadRequestBody),
            AdminError::InvalidRequestSchema => shared(ApiError::InvalidRequestSchema),
            AdminError::InvalidUuid => shared(ApiError::InvalidUuid),
            AdminError::InvalidQueryParameter => shared(ApiError::InvalidQueryParameter),
            AdminError::NameTaken => (StatusCode::CONFLICT, "agent-name-taken", "an active agent of the organization has this name", Vec::new()),
            AdminError::NameTakenByExternal => (
                StatusCode::CONFLICT,
                "agent-name-taken",
                "an active external agent of the organization has this name; the list of agents does not show it",
                Vec::new(),
            ),
            AdminError::ExternalAgentLimit(limit) => (
                StatusCode::CONFLICT,
                "external-agent-limit-reached",
                "the organization has the maximum number of active external agents",
                vec![("limit", limit.to_string())],
            ),
            AdminError::InboxExists(inbox) => (
                StatusCode::CONFLICT,
                "inbox-exists",
                "the agent already has an inbox for this principal",
                vec![("inbox", inbox.as_prn().canonical())],
            ),
            AdminError::VersionMismatch { current } => (
                StatusCode::CONFLICT,
                "agent-version-mismatch",
                "the version is not the current version of the agent",
                vec![("version", current.to_string())],
            ),
            AdminError::UnknownModel(model) => (StatusCode::BAD_REQUEST, "unknown-model", "the host does not serve the model", vec![("model", model.clone())]),
            AdminError::ModelProviderUnsupported(provider) => (
                StatusCode::BAD_REQUEST,
                "model-provider-unsupported",
                "the host does not support the provider of the model",
                vec![("provider", provider.clone())],
            ),
            AdminError::ModelRegistryUnavailable => (StatusCode::SERVICE_UNAVAILABLE, "model-registry-unavailable", "the model list is not available", Vec::new()),
            AdminError::UnknownTool(tool) => (StatusCode::BAD_REQUEST, "unknown-tool", "the host does not have the tool", vec![("tool", tool.clone())]),
            AdminError::InvalidField(field) => (
                StatusCode::BAD_REQUEST,
                "invalid-agent-field",
                "a field of the agent is not valid",
                vec![("field", (*field).to_owned())],
            ),
            AdminError::GatewayOrgTaken => (
                StatusCode::CONFLICT,
                "gateway-org-taken",
                "the model gateway serves one organization, and another organization has agents on a gateway model",
                Vec::new(),
            ),
            AdminError::InvalidPagination => (StatusCode::BAD_REQUEST, "invalid-pagination", "the page size is out of range", Vec::new()),
            AdminError::InvalidPageToken => (StatusCode::BAD_REQUEST, "invalid-cursor", "the page token is not valid for this list", Vec::new()),
            // The three delivery answers (SMA-792).
            AdminError::NotFound => (StatusCode::NOT_FOUND, "not-found", "the resource does not exist", Vec::new()),
            AdminError::FailedPrecondition(message) => (StatusCode::PRECONDITION_FAILED, "delivery-precondition-failed", message, Vec::new()),
            AdminError::TargetNotAllowed => (StatusCode::BAD_REQUEST, "target-not-allowed", TARGET_NOT_ALLOWED, Vec::new()),
            // The credential answers (SMA-919). The metadata holds a field name, never a value.
            AdminError::CredentialConflict(field) => (
                StatusCode::CONFLICT,
                "credential-conflict",
                "another credential of the principal has this value",
                vec![("field", (*field).to_owned())],
            ),
            AdminError::CredentialLimit => (StatusCode::CONFLICT, "credential-limit-reached", "the principal has the maximum number of credentials", Vec::new()),
            AdminError::InvalidCredentialField(field) => (
                StatusCode::BAD_REQUEST,
                "invalid-credential-field",
                "a field of the credential is not valid",
                vec![("field", (*field).to_owned())],
            ),
            AdminError::CredentialChanged => (StatusCode::CONFLICT, "credential-changed", "the credential changed during the call", Vec::new()),
            AdminError::VaultUnavailable => (StatusCode::SERVICE_UNAVAILABLE, "vault-unavailable", "the credential vault is not available", Vec::new()),
            AdminError::SandboxNotConfigured => (StatusCode::CONFLICT, "sandbox-not-configured", "the host has no sandbox for the Bash tool", Vec::new()),
            // The two replay answers (SMA-799). Neither holds an event value.
            AdminError::EventNotDead => (StatusCode::CONFLICT, "event-not-dead", "the event is not dead, so it cannot be replayed", Vec::new()),
            AdminError::ReplayEndsApproval => (
                StatusCode::CONFLICT,
                "replay-ends-approval",
                "the replay ends an approval that waits in the thread, and the caller did not confirm it",
                Vec::new(),
            ),
            // The three memory answers (SMA-799 D1). The metadata holds a rule or a limit, never a
            // path, a content or a version.
            AdminError::MemoryConflict => (StatusCode::CONFLICT, "memory-conflict", "the memory file changed or does not exist", Vec::new()),
            AdminError::InvalidMemoryFile(rule) => (
                StatusCode::BAD_REQUEST,
                "invalid-memory-file",
                "the memory file breaks a rule",
                vec![("rule", rule.as_str().to_owned())],
            ),
            AdminError::MemoryLimit(limit) => (
                StatusCode::CONFLICT,
                "memory-limit-reached",
                "a memory limit refuses the change",
                vec![("limit", limit.as_str().to_owned())],
            ),
            AdminError::TimerNotActive => (StatusCode::CONFLICT, "timer-not-active", "the timer is not in a status that allows this change", Vec::new()),
            // The answers of the credential of an external agent (SMA-1045).
            AdminError::AgentCredentialDecisionRequired => (
                StatusCode::BAD_REQUEST,
                "agent-credential-decision-required",
                "the URL changes and a credential is stored: send a new credential or remove the stored one",
                Vec::new(),
            ),
            AdminError::AgentCredentialNotConfigured => (
                StatusCode::BAD_REQUEST,
                "agent-credential-not-configured",
                "the host has no public key to seal the credential of an agent",
                Vec::new(),
            ),
            AdminError::AgentCredentialSealingFailed => (
                StatusCode::SERVICE_UNAVAILABLE,
                "agent-credential-sealing-failed",
                "the host could not seal the credential of the agent",
                Vec::new(),
            ),
            AdminError::AgentCredentialChanged => (StatusCode::CONFLICT, "agent-credential-changed", "the credential of the agent changed during the call", Vec::new()),
        }
    }
}

impl IntoResponse for AgentApiError {
    fn into_response(self) -> Response {
        let (status, code, message, metadata) = self.parts();
        let mut error = Map::new();
        error.insert("code".to_owned(), json!(code));
        error.insert("message".to_owned(), json!(message));
        if !metadata.is_empty() {
            let map: Map<String, Value> = metadata.into_iter().map(|(k, v)| (k.to_owned(), Value::String(v))).collect();
            error.insert("metadata".to_owned(), Value::Object(map));
        }
        (status, Json(json!({ "error": Value::Object(error) }))).into_response()
    }
}

#[cfg(test)]
mod tests {
    use paigasus_agent_host_core::ids::InboxId;
    use paigasus_agent_host_core::memory::FileRule;
    use paigasus_proto::paigasus::common::v1::ErrorReason;
    use uuid::Uuid;

    use super::*;
    use crate::application::agents::MemoryLimit;

    fn inbox() -> InboxId {
        InboxId::new(Uuid::from_u128(1), Uuid::from_u128(2))
    }

    #[test]
    fn every_agent_api_code_is_in_the_registry() {
        for (error, reason) in [
            (AdminError::InvalidToken, ErrorReason::InvalidToken),
            (AdminError::Forbidden, ErrorReason::Forbidden),
            (AdminError::IamUnavailable, ErrorReason::IamUnavailable),
            (AdminError::StoreUnavailable, ErrorReason::StoreUnavailable),
            (AdminError::Internal, ErrorReason::Internal),
            (AdminError::NameTaken, ErrorReason::AgentNameTaken),
            (AdminError::NameTakenByExternal, ErrorReason::AgentNameTaken),
            (AdminError::ExternalAgentLimit(50), ErrorReason::ExternalAgentLimitReached),
            (AdminError::InboxExists(inbox()), ErrorReason::InboxExists),
            (AdminError::VersionMismatch { current: 3 }, ErrorReason::AgentVersionMismatch),
            (AdminError::Archived, ErrorReason::AgentArchived),
            (AdminError::UnknownModel("m".to_owned()), ErrorReason::UnknownModel),
            (AdminError::UnknownTool("t".to_owned()), ErrorReason::UnknownTool),
            (AdminError::ModelProviderUnsupported("p".to_owned()), ErrorReason::ModelProviderUnsupported),
            (AdminError::ModelRegistryUnavailable, ErrorReason::ModelRegistryUnavailable),
            (AdminError::InvalidField("name"), ErrorReason::InvalidAgentField),
            (AdminError::GatewayOrgTaken, ErrorReason::GatewayOrgTaken),
            (AdminError::InvalidPagination, ErrorReason::InvalidPagination),
            (AdminError::InvalidPageToken, ErrorReason::InvalidCursor),
            (AdminError::InvalidRequestBody, ErrorReason::InvalidRequestBody),
            (AdminError::InvalidRequestSchema, ErrorReason::InvalidRequestSchema),
            (AdminError::InvalidUuid, ErrorReason::InvalidUuid),
            (AdminError::InvalidQueryParameter, ErrorReason::InvalidQueryParameter),
            (AdminError::NotFound, ErrorReason::NotFound),
            (AdminError::FailedPrecondition("no IAM email for this principal"), ErrorReason::DeliveryPreconditionFailed),
            (AdminError::TargetNotAllowed, ErrorReason::TargetNotAllowed),
            (AdminError::CredentialConflict("hosts"), ErrorReason::CredentialConflict),
            (AdminError::CredentialLimit, ErrorReason::CredentialLimitReached),
            (AdminError::InvalidCredentialField("secret"), ErrorReason::InvalidCredentialField),
            (AdminError::CredentialChanged, ErrorReason::CredentialChanged),
            (AdminError::VaultUnavailable, ErrorReason::VaultUnavailable),
            (AdminError::SandboxNotConfigured, ErrorReason::SandboxNotConfigured),
            (AdminError::EventNotDead, ErrorReason::EventNotDead),
            (AdminError::ReplayEndsApproval, ErrorReason::ReplayEndsApproval),
            (AdminError::MemoryConflict, ErrorReason::MemoryConflict),
            (AdminError::InvalidMemoryFile(FileRule::PathInvalid), ErrorReason::InvalidMemoryFile),
            (AdminError::MemoryLimit(MemoryLimit::FileBytes), ErrorReason::MemoryLimitReached),
            (AdminError::TimerNotActive, ErrorReason::TimerNotActive),
            (AdminError::AgentCredentialDecisionRequired, ErrorReason::AgentCredentialDecisionRequired),
            (AdminError::AgentCredentialNotConfigured, ErrorReason::AgentCredentialNotConfigured),
            (AdminError::AgentCredentialSealingFailed, ErrorReason::AgentCredentialSealingFailed),
            (AdminError::AgentCredentialChanged, ErrorReason::AgentCredentialChanged),
        ] {
            let (_status, code, _message, _metadata) = AgentApiError(error).parts();
            assert_eq!(ErrorReason::from_wire_reason(code), Some(reason), "{code} is not declared in common/v1/error.proto");
        }
    }

    #[test]
    fn the_memory_answers_have_their_status_and_metadata() {
        let (status, code, _, metadata) = AgentApiError(AdminError::MemoryConflict).parts();
        assert_eq!((status, code), (StatusCode::CONFLICT, "memory-conflict"));
        assert!(metadata.is_empty());
        for rule in FileRule::ALL {
            let (status, code, _, metadata) = AgentApiError(AdminError::InvalidMemoryFile(rule)).parts();
            assert_eq!((status, code), (StatusCode::BAD_REQUEST, "invalid-memory-file"));
            assert_eq!(metadata, vec![("rule", rule.as_str().to_owned())]);
        }
        for limit in MemoryLimit::ALL {
            let (status, code, _, metadata) = AgentApiError(AdminError::MemoryLimit(limit)).parts();
            assert_eq!((status, code), (StatusCode::CONFLICT, "memory-limit-reached"));
            assert_eq!(metadata, vec![("limit", limit.as_str().to_owned())]);
        }
    }

    #[test]
    fn the_model_answers_have_their_status_and_metadata() {
        let (status, code, _, metadata) = AgentApiError(AdminError::ModelProviderUnsupported("acme".to_owned())).parts();
        assert_eq!((status, code), (StatusCode::BAD_REQUEST, "model-provider-unsupported"));
        assert_eq!(metadata, vec![("provider", "acme".to_owned())]);
        let (status, code, _, metadata) = AgentApiError(AdminError::ModelRegistryUnavailable).parts();
        assert_eq!((status, code), (StatusCode::SERVICE_UNAVAILABLE, "model-registry-unavailable"));
        assert!(metadata.is_empty());
    }

    /// SMA-1039: `ListAgents` does not show the external agent that holds the name, so the text says it.
    #[test]
    fn a_name_of_an_external_agent_has_its_own_text_and_the_limit_is_in_the_metadata() {
        let (status, code, message, _) = AgentApiError(AdminError::NameTakenByExternal).parts();
        assert_eq!((status, code), (StatusCode::CONFLICT, "agent-name-taken"));
        assert!(message.contains("external agent"), "{message}");
        let (status, code, _, metadata) = AgentApiError(AdminError::ExternalAgentLimit(50)).parts();
        assert_eq!((status, code), (StatusCode::CONFLICT, "external-agent-limit-reached"));
        assert_eq!(metadata, vec![("limit", "50".to_owned())]);
    }

    #[test]
    fn the_timer_not_active_answer_is_409_with_no_metadata() {
        let (status, code, _, metadata) = AgentApiError(AdminError::TimerNotActive).parts();
        assert_eq!((status, code), (StatusCode::CONFLICT, "timer-not-active"));
        assert!(metadata.is_empty());
    }

    /// SMA-1045 spec 5.5.
    #[test]
    fn the_answers_of_the_agent_credential_have_their_status_and_no_metadata() {
        for (error, want) in [
            (AdminError::AgentCredentialDecisionRequired, (StatusCode::BAD_REQUEST, "agent-credential-decision-required")),
            (AdminError::AgentCredentialNotConfigured, (StatusCode::BAD_REQUEST, "agent-credential-not-configured")),
            (AdminError::AgentCredentialSealingFailed, (StatusCode::SERVICE_UNAVAILABLE, "agent-credential-sealing-failed")),
            (AdminError::AgentCredentialChanged, (StatusCode::CONFLICT, "agent-credential-changed")),
        ] {
            let (status, code, _, metadata) = AgentApiError(error).parts();
            assert_eq!((status, code), want);
            assert!(metadata.is_empty(), "{code}");
        }
    }

    #[test]
    fn a_missing_sandbox_is_409() {
        let (status, code, _message, metadata) = AgentApiError(AdminError::SandboxNotConfigured).parts();
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(code, "sandbox-not-configured");
        assert!(metadata.is_empty());
    }

    #[test]
    fn no_agent_api_message_holds_caller_input() {
        let existing = inbox();
        for error in [
            AdminError::UnknownModel("secret".to_owned()),
            AdminError::UnknownTool("secret".to_owned()),
            AdminError::InboxExists(existing.clone()),
        ] {
            let (_status, _code, message, metadata) = AgentApiError(error).parts();
            assert!(!message.contains("secret"), "{message}");
            assert!(!message.contains(&existing.as_prn().canonical()), "{message}");
            assert!(!metadata.is_empty());
        }
    }

    #[test]
    fn the_delivery_answers_have_their_status_and_fixed_text() {
        let (status, _, message, metadata) = AgentApiError(AdminError::TargetNotAllowed).parts();
        assert_eq!((status, message), (StatusCode::BAD_REQUEST, "target not allowed or not reachable"));
        assert!(metadata.is_empty());
        let (status, _, message, _) = AgentApiError(AdminError::FailedPrecondition("the delivery is not dead")).parts();
        assert_eq!((status, message), (StatusCode::PRECONDITION_FAILED, "the delivery is not dead"));
        assert_eq!(AgentApiError(AdminError::NotFound).parts().0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_metadata_key_is_present_only_when_the_metadata_is_not_empty() {
        let with = AgentApiError(AdminError::VersionMismatch { current: 7 }).into_response();
        assert_eq!(with.status(), StatusCode::CONFLICT);
        let bytes = axum::body::to_bytes(with.into_body(), 64 * 1024).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["metadata"], json!({ "version": "7" }));

        let without = AgentApiError(AdminError::Forbidden).into_response();
        let bytes = axum::body::to_bytes(without.into_body(), 64 * 1024).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(body["error"].get("metadata").is_none());
    }

    #[test]
    fn a_shared_reason_has_the_answer_of_ingress() {
        for (error, shared) in [
            (AdminError::Forbidden, ApiError::Forbidden),
            (AdminError::InvalidToken, ApiError::InvalidToken),
            (AdminError::IamUnavailable, ApiError::IamUnavailable),
            (AdminError::StoreUnavailable, ApiError::StoreUnavailable),
            (AdminError::Archived, ApiError::AgentArchived),
            (AdminError::InvalidRequestBody, ApiError::BadRequestBody),
        ] {
            let (status, code, message, _) = AgentApiError(error).parts();
            assert_eq!((status, code, message), shared.parts());
        }
    }
}
