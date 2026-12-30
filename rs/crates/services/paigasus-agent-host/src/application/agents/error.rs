// SPDX-License-Identifier: Apache-2.0

//! The error of [`super::AgentAdmin`] (SMA-852 spec §6.6). Each variant is one answer of the
//! agent API. The transports map it to a status, a registered reason and a fixed message. A
//! caller value (a model name, a tool name, a field name) goes only into the error metadata.

use paigasus_agent_host_core::ids::InboxId;
use paigasus_agent_host_core::memory::FileRule;
use paigasus_agent_host_core::ports::RepositoryError;
use paigasus_agent_host_core::registry::RegistryError;

use crate::application::auth::AuthError;

/// The limit that refuses a memory write (SMA-799 D1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryLimit {
    FileBytes,
    StoreBytes,
    StoreFiles,
}

impl MemoryLimit {
    /// Every limit.
    pub const ALL: [Self; 3] = [Self::FileBytes, Self::StoreBytes, Self::StoreFiles];

    /// The value in the error metadata.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FileBytes => "file-bytes",
            Self::StoreBytes => "store-bytes",
            Self::StoreFiles => "store-files",
        }
    }
}

/// An answer of the agent API that is not a success.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminError {
    /// IAM refused the caller's credential.
    InvalidToken,
    /// The caller may not do this, or the id has no row that the caller can see.
    Forbidden,
    /// IAM cannot be reached.
    IamUnavailable,
    /// The database failed.
    StoreUnavailable,
    /// An unexpected fault. The detail stays in the logs.
    Internal,
    /// Another active agent of the org has the name.
    NameTaken,
    /// An active external agent of the org has the name of a hosted agent (SMA-1039).
    NameTakenByExternal,
    /// The org has the maximum number of active external agents. The value is the limit.
    ExternalAgentLimit(u32),
    /// The agent already has an inbox for the principal. The value is the existing inbox.
    InboxExists(InboxId),
    /// The caller sent an old version. The value is the current version.
    VersionMismatch { current: u64 },
    /// The agent is archived.
    Archived,
    /// The host does not serve the model. The value is the model name.
    UnknownModel(String),
    /// The host does not have the tool. The value is the tool name.
    UnknownTool(String),
    /// A model uses a provider that the host does not know; no current provider gives it
    /// (SMA-986, SMA-996). The value is the provider name only.
    ModelProviderUnsupported(String),
    /// The model list of IAM cannot be read, so the host cannot say which models it serves
    /// (SMA-986). The client can retry.
    ModelRegistryUnavailable,
    /// Another organization has an active agent on a gateway model, and the gateway serves one
    /// organization (SMA-851 D3).
    GatewayOrgTaken,
    /// A field breaks a rule. The value is the field name only.
    InvalidField(&'static str),
    /// The page size is out of range.
    InvalidPagination,
    /// The page token does not parse, or it belongs to another list.
    InvalidPageToken,
    /// The request body is not valid JSON (a transport sets this).
    InvalidRequestBody,
    /// The request body does not have the expected shape (a transport sets this).
    InvalidRequestSchema,
    /// A path segment or an id is not a valid UUID (a transport sets this).
    InvalidUuid,
    /// A query parameter is not valid (the REST transport sets this).
    InvalidQueryParameter,
    /// The row does not exist for a caller that may see it (delivery settings, SMA-792). The
    /// delivery service returns it only after the authorisation.
    NotFound,
    /// The host or the principal is not in a state that allows the call. The value is the fixed
    /// message, never a caller value.
    FailedPrecondition(&'static str),
    /// A webhook target breaks the target rules. The answer has the one generic text
    /// (`TARGET_NOT_ALLOWED`) and never says which rule.
    TargetNotAllowed,
    /// A credential breaks a uniqueness rule of its principal (SMA-919). The value is the field
    /// name only: `name`, `hosts` or `placeholder_env`.
    CredentialConflict(&'static str),
    /// The principal has the maximum number of credentials.
    CredentialLimit,
    /// A field of a credential breaks a rule. The value is the field name only, never a value.
    InvalidCredentialField(&'static str),
    /// The credential changed after the service read it: its generation or its state.
    CredentialChanged,
    /// The sealer cannot be reached. The client can retry.
    VaultUnavailable,
    /// The agent lists `Bash`, and the host has no `[sandbox]` section.
    SandboxNotConfigured,
    /// The event is not `dead`, so it cannot be replayed (SMA-799).
    EventNotDead,
    /// The replay would end an approval that waits in the thread, and the caller did not confirm
    /// it (SMA-799).
    ReplayEndsApproval,
    /// A memory file has another version than the client sent, or it does not exist (SMA-799).
    /// The answer holds no path and no version.
    MemoryConflict,
    /// A memory change breaks a file rule (SMA-799). The value is the rule only.
    InvalidMemoryFile(FileRule),
    /// A memory limit refuses the change (SMA-799). The value is the limit only.
    MemoryLimit(MemoryLimit),
    /// The timer is not in a status that allows the change. The answer holds no timer text.
    TimerNotActive,
    /// The URL of an external agent changes, a credential is stored, and the request does not say
    /// what to do with it (SMA-1045).
    AgentCredentialDecisionRequired,
    /// The host has no public key setting, so it cannot seal the credential of an external agent.
    AgentCredentialNotConfigured,
    /// The public key file cannot be used, or the seal failed. The client can retry.
    AgentCredentialSealingFailed,
    /// The credential of an external agent changed during the call.
    AgentCredentialChanged,
}

impl From<AuthError> for AdminError {
    fn from(err: AuthError) -> Self {
        match err {
            AuthError::InvalidToken => AdminError::InvalidToken,
            AuthError::Forbidden => AdminError::Forbidden,
            AuthError::IamUnavailable => AdminError::IamUnavailable,
            AuthError::Internal => AdminError::Internal,
        }
    }
}

impl From<RepositoryError> for AdminError {
    fn from(err: RepositoryError) -> Self {
        match err {
            RepositoryError::Store(detail) => {
                tracing::error!(error = %detail, "the operator store failed");
                AdminError::StoreUnavailable
            }
            // Most reads of the operator store give `None` for a missing row. `inbox_counts` gives
            // `NotFound` when the inbox vanished after the facts were read. The caller then gets
            // `Internal`, and not `Forbidden` or `NotFound`, because the access was already decided.
            RepositoryError::NotFound => {
                tracing::error!("the operator store returned NotFound");
                AdminError::Internal
            }
        }
    }
}

impl From<RegistryError> for AdminError {
    fn from(err: RegistryError) -> Self {
        match err {
            RegistryError::Store(detail) => {
                tracing::error!(error = %detail, "the agent registry store failed");
                AdminError::StoreUnavailable
            }
            // `AgentAdmin` reads the row before every write, and no row is ever deleted. So a
            // `NotFound` from a write is a fault.
            RegistryError::NotFound => {
                tracing::error!("the agent registry returned NotFound for a row that the service read");
                AdminError::Internal
            }
            RegistryError::NameTaken => AdminError::NameTaken,
            RegistryError::NameTakenByExternal => AdminError::NameTakenByExternal,
            RegistryError::ExternalAgentLimit(limit) => AdminError::ExternalAgentLimit(limit),
            RegistryError::InboxExists(inbox) => AdminError::InboxExists(inbox),
            RegistryError::VersionMismatch { current } => AdminError::VersionMismatch { current },
            RegistryError::Archived => AdminError::Archived,
            RegistryError::Invalid(field) => AdminError::InvalidField(field),
            RegistryError::UnknownModel(model) => AdminError::UnknownModel(model),
            RegistryError::UnknownTool(tool) => AdminError::UnknownTool(tool),
            RegistryError::GatewayOrgTaken => AdminError::GatewayOrgTaken,
            RegistryError::AgentCredentialDecisionRequired => AdminError::AgentCredentialDecisionRequired,
            RegistryError::AgentCredentialChanged => AdminError::AgentCredentialChanged,
        }
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    #[test]
    fn an_auth_error_maps_one_to_one() {
        assert_eq!(AdminError::from(AuthError::InvalidToken), AdminError::InvalidToken);
        assert_eq!(AdminError::from(AuthError::Forbidden), AdminError::Forbidden);
        assert_eq!(AdminError::from(AuthError::IamUnavailable), AdminError::IamUnavailable);
        assert_eq!(AdminError::from(AuthError::Internal), AdminError::Internal);
    }

    #[test]
    fn a_registry_error_maps_store_to_unavailable_and_not_found_to_internal() {
        let inbox = InboxId::new(Uuid::from_u128(1), Uuid::from_u128(2));
        let cases = [
            (RegistryError::Store("boom".to_owned()), AdminError::StoreUnavailable),
            (RegistryError::NotFound, AdminError::Internal),
            (RegistryError::NameTaken, AdminError::NameTaken),
            (RegistryError::NameTakenByExternal, AdminError::NameTakenByExternal),
            (RegistryError::ExternalAgentLimit(50), AdminError::ExternalAgentLimit(50)),
            (RegistryError::InboxExists(inbox.clone()), AdminError::InboxExists(inbox)),
            (RegistryError::VersionMismatch { current: 7 }, AdminError::VersionMismatch { current: 7 }),
            (RegistryError::Archived, AdminError::Archived),
            (RegistryError::Invalid("name"), AdminError::InvalidField("name")),
            (RegistryError::UnknownModel("m".to_owned()), AdminError::UnknownModel("m".to_owned())),
            (RegistryError::UnknownTool("t".to_owned()), AdminError::UnknownTool("t".to_owned())),
            (RegistryError::GatewayOrgTaken, AdminError::GatewayOrgTaken),
            (RegistryError::AgentCredentialDecisionRequired, AdminError::AgentCredentialDecisionRequired),
            (RegistryError::AgentCredentialChanged, AdminError::AgentCredentialChanged),
        ];
        for (from, want) in cases {
            assert_eq!(AdminError::from(from), want);
        }
    }
}
