// SPDX-License-Identifier: Apache-2.0

//! The model registry domain: owner scopes, credentials, models, grants and the resolved set
//! of models that one caller can use (spec section 5.1a). No I/O.

use std::collections::HashMap;
use std::fmt;

use chrono::{DateTime, Utc};
use uuid::Uuid;

mod api_support;
pub mod ports;
pub mod resolve;
pub mod validate;

pub use api_support::*;
pub use ports::{CredentialRow, GrantFilter, GrantRow, GrantedModelRow, ModelRegistryRepository, ModelRow, ModelView, SealedBlobs};
pub use resolve::{Resolved, resolve};
pub use validate::{LimitError, NameError, PriceError, parse_price, validate_credential_name, validate_model_name, validate_token_limits, validate_vendor_model};

/// The owner of a credential or a model, within one organization.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum OwnerScope {
    Org,
    Team(Uuid),
    Project(Uuid),
}

/// The vendor API of a credential.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ModelProvider {
    Anthropic,
    OpenAi,
    OpenAiCompatible,
}

impl ModelProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
            Self::OpenAiCompatible => "openai_compatible",
        }
    }

    /// The inverse of [`ModelProvider::as_str`].
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "anthropic" => Some(Self::Anthropic),
            "openai" => Some(Self::OpenAi),
            "openai_compatible" => Some(Self::OpenAiCompatible),
            _ => None,
        }
    }
}

/// The state of a credential.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RecordState {
    Active,
    Disabled,
}

impl RecordState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Disabled => "disabled",
        }
    }

    /// The inverse of [`RecordState::as_str`].
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "active" => Some(Self::Active),
            "disabled" => Some(Self::Disabled),
            _ => None,
        }
    }
}

/// Where the secret of a credential comes from.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SourceKind {
    Sealed,
}

impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sealed => "sealed",
        }
    }

    /// The inverse of [`SourceKind::as_str`].
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "sealed" => Some(Self::Sealed),
            _ => None,
        }
    }
}

/// The holder of a grant on a model.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Grantee {
    Team(Uuid),
    Project(Uuid),
}

/// The scope of the caller that asks for a resolved set.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CallerScope {
    Org,
    Team(Uuid),
    Project(Uuid),
}

/// A price in USD for each million tokens, as canonical decimal text: no sign, no exponent and
/// no trailing zero in the fraction. [`parse_price`] checks the text.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Decimal(String);

impl Decimal {
    pub(crate) fn from_canonical(s: String) -> Self {
        Self(s)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The four prices of a model. `None` means "not set", which is not the same as zero.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Prices {
    pub input: Option<Decimal>,
    pub output: Option<Decimal>,
    pub cache_read: Option<Decimal>,
    pub cache_write: Option<Decimal>,
}

/// A model, as the router sees it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RouteModel {
    pub id: Uuid,
    pub owner: OwnerScope,
    pub name: String,
    pub vendor_model: String,
    pub credential_id: Uuid,
    pub state: RecordState,
    pub max_output_tokens: u32,
    pub context_window_tokens: u32,
    pub prices: Prices,
    /// The stored value. [`effective_api_support`] gives the value that applies.
    pub api_support: Option<ApiSupport>,
    /// The stored value. [`effective_ask_stream_usage`] gives the value that applies.
    pub ask_stream_usage: bool,
    pub created_at: DateTime<Utc>,
}

/// A credential, as the router sees it. It holds no secret.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RouteCredential {
    pub id: Uuid,
    pub owner: OwnerScope,
    pub provider: ModelProvider,
    pub base_url: Option<String>,
    pub state: RecordState,
    pub generation: i64,
}

/// A grant of a model to a team or a project.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct RouteGrant {
    pub model_id: Uuid,
    pub grantee: Grantee,
}

/// The team and the display names of a caller scope. Each value is `None` when it does not apply.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ScopeNames {
    pub team_id: Option<Uuid>,
    pub team_name: Option<String>,
    pub project_name: Option<String>,
}

/// Manual, so that no `{:?}` of a route set prints a team name or a project name (SMA-1121).
impl std::fmt::Debug for ScopeNames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ScopeNames { team_id, team_name, project_name } = self;
        f.debug_struct("ScopeNames")
            .field("team_id", team_id)
            .field("team_name", &team_name.as_deref().map(crate::authn::redacted_name))
            .field("project_name", &project_name.as_deref().map(crate::authn::redacted_name))
            .finish()
    }
}

/// All records of one organization that the resolver needs.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RouteSet {
    pub org: Uuid,
    pub credentials: Vec<RouteCredential>,
    pub models: Vec<RouteModel>,
    pub grants: Vec<RouteGrant>,
    /// The team of each project.
    pub project_teams: HashMap<Uuid, Uuid>,
    /// The team and the names of the caller scope. Only a scope read sets it. The full set of an
    /// organization and a scope that is not live keep the default.
    pub scope_names: ScopeNames,
}

#[cfg(test)]
mod scope_names_tests {
    use super::ScopeNames;

    /// SMA-1121: a `{:?}` of the scope names has no name.
    #[test]
    fn debug_never_prints_a_name() {
        let names = ScopeNames {
            team_id: Some(uuid::Uuid::from_u128(7)),
            team_name: Some("MARKER-team".to_string()),
            project_name: Some("MARKER-project".to_string()),
        };
        let text = format!("{names:?}");
        assert!(!text.contains("MARKER"), "{text}");
        assert!(text.contains("<redacted>") && text.contains("00000000-0000-0000-0000-000000000007"), "{text}");
    }
}
