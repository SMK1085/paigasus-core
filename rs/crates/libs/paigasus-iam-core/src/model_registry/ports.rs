// SPDX-License-Identifier: Apache-2.0

//! The repository port of the model registry (spec section 5.1a). Rows here are the stored
//! form of the domain types. A write method takes the open transaction `tx`; a read method
//! without `_in` runs on its own.

use std::collections::HashMap;
use std::fmt;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{ApiSupport, CallerScope, Grantee, ModelProvider, OwnerScope, Prices, RecordState, RouteCredential, RouteSet, SourceKind, effective_api_support, effective_ask_stream_usage};
use crate::{RepositoryError, Transaction};

/// A stored credential. `sealed` is the HPKE blob. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct CredentialRow {
    pub id: Uuid,
    pub org: Uuid,
    pub owner: OwnerScope,
    pub name: String,
    pub provider: ModelProvider,
    pub base_url: Option<String>,
    pub state: RecordState,
    pub source_kind: SourceKind,
    pub sealed: Option<Vec<u8>>,
    pub secret_hint: Option<String>,
    pub generation: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub created_by: String,
    pub updated_by: String,
}

impl fmt::Debug for CredentialRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sealed = self.sealed.as_ref().map(|b| format!("<sealed {} bytes>", b.len()));
        f.debug_struct("CredentialRow")
            .field("id", &self.id)
            .field("org", &self.org)
            .field("owner", &self.owner)
            .field("name", &self.name)
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("state", &self.state)
            .field("source_kind", &self.source_kind)
            .field("sealed", &format_args!("{}", sealed.as_deref().unwrap_or("None")))
            .field("secret_hint", &self.secret_hint)
            .field("generation", &self.generation)
            .field("created_at", &self.created_at)
            .field("updated_at", &self.updated_at)
            .field("created_by", &self.created_by)
            .field("updated_by", &self.updated_by)
            .finish()
    }
}

/// A stored model.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModelRow {
    pub id: Uuid,
    pub org: Uuid,
    pub owner: OwnerScope,
    pub name: String,
    pub credential_id: Uuid,
    pub vendor_model: String,
    pub state: RecordState,
    pub max_output_tokens: u32,
    pub context_window_tokens: u32,
    pub prices: Prices,
    /// The stored value. [`ModelView::api_support`] gives the value that applies.
    pub api_support: Option<ApiSupport>,
    /// The stored value. [`ModelView::ask_stream_usage`] gives the value that applies.
    pub ask_stream_usage: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub created_by: String,
    pub updated_by: String,
}

/// A stored model and the provider of its credential.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModelView {
    pub row: ModelRow,
    pub provider: ModelProvider,
}

impl ModelView {
    /// The value that applies to the model. `None` means that the setting does not apply to
    /// the provider.
    pub fn api_support(&self) -> Option<ApiSupport> {
        effective_api_support(self.provider, self.row.api_support)
    }

    /// The value of `ask_stream_usage` that applies to the model.
    pub fn ask_stream_usage(&self) -> bool {
        effective_ask_stream_usage(self.provider, self.row.ask_stream_usage)
    }
}

/// A stored grant of a model.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GrantRow {
    pub id: Uuid,
    pub org: Uuid,
    pub model_id: Uuid,
    pub grantee: Grantee,
    pub created_at: DateTime<Utc>,
    pub created_by: String,
}

/// Whether a read returns the sealed blobs of the credentials.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SealedBlobs {
    Include,
    /// The read does not load the blobs, and it returns an empty blob map.
    Omit,
}

/// What a reader of a grant can know about the model. It holds no key name, base URL or vendor
/// detail.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GrantedModelRow {
    pub id: Uuid,
    pub org: Uuid,
    pub owner: OwnerScope,
    pub name: String,
    pub provider: ModelProvider,
    pub state: RecordState,
    pub credential_state: RecordState,
}

/// Which grants [`ModelRegistryRepository::grants_with_models`] reads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GrantFilter {
    /// The grants of one model.
    Model(Uuid),
    /// The grants that one team or project received.
    Grantee(Grantee),
    /// The grants of the models that one scope of `org` owns.
    Owner { org: Uuid, owner: OwnerScope },
}

/// Storage of credentials, models and grants.
#[async_trait]
pub trait ModelRegistryRepository: Send + Sync {
    /// Takes the registry lock of one organization for the rest of `tx`. A writer calls it
    /// first, so two writers run one after the other and both cannot pass a count limit.
    async fn lock_org(&self, tx: &dyn Transaction, org: Uuid) -> Result<(), RepositoryError>;
    /// The credentials of one owner scope. It locks the rows. Call `lock_org` first.
    async fn credentials_in(&self, tx: &dyn Transaction, org: Uuid, owner: OwnerScope) -> Result<Vec<CredentialRow>, RepositoryError>;
    async fn credentials(&self, org: Uuid, owner: OwnerScope) -> Result<Vec<CredentialRow>, RepositoryError>;
    async fn credential_by_id_in(&self, tx: &dyn Transaction, org: Uuid, id: Uuid) -> Result<Option<CredentialRow>, RepositoryError>;
    /// Inserts a credential, or updates the one with the same id. The org, the owner and the
    /// creation stamp of an existing row do not change.
    async fn upsert_credential_in(&self, tx: &dyn Transaction, row: &CredentialRow) -> Result<(), RepositoryError>;
    async fn delete_credential_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<bool, RepositoryError>;
    /// The sealed credentials of every organization whose blob does not start with `header` (the
    /// blob version and the key id), by id, after the id `after`. At most `limit` rows. It
    /// includes disabled credentials and credentials of archived scopes.
    async fn reseal_candidates(&self, header: &[u8; 9], after: Option<Uuid>, limit: u32) -> Result<Vec<CredentialRow>, RepositoryError>;
    /// The models of one owner scope, in every state. It locks the rows.
    async fn models_in(&self, tx: &dyn Transaction, org: Uuid, owner: OwnerScope) -> Result<Vec<ModelRow>, RepositoryError>;
    async fn models(&self, org: Uuid, owner: OwnerScope) -> Result<Vec<ModelView>, RepositoryError>;
    /// The names of the models that use one credential.
    async fn models_using_credential_in(&self, tx: &dyn Transaction, credential_id: Uuid) -> Result<Vec<String>, RepositoryError>;
    async fn model_by_id(&self, id: Uuid) -> Result<Option<ModelRow>, RepositoryError>;
    /// [`ModelRegistryRepository::model_by_id`] on the connection of `tx`. A writer that holds
    /// the org lock reads with it, so it needs no second pool connection.
    async fn model_by_id_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<Option<ModelRow>, RepositoryError>;
    async fn upsert_model_in(&self, tx: &dyn Transaction, row: &ModelRow) -> Result<(), RepositoryError>;
    async fn delete_model_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<bool, RepositoryError>;
    /// The grants that `filter` selects, oldest first, and each granted model one time, by name.
    /// It is one read, so a grant never comes without its model.
    async fn grants_with_models(&self, filter: GrantFilter) -> Result<(Vec<GrantRow>, Vec<GrantedModelRow>), RepositoryError>;
    /// The grants of one model, oldest first, on the connection of `tx`.
    async fn grants_of_model_in(&self, tx: &dyn Transaction, model_id: Uuid) -> Result<Vec<GrantRow>, RepositoryError>;
    async fn grant_count_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<usize, RepositoryError>;
    /// Returns false when the grant exists.
    async fn insert_grant_in(&self, tx: &dyn Transaction, row: &GrantRow) -> Result<bool, RepositoryError>;
    async fn delete_grant_in(&self, tx: &dyn Transaction, model_id: Uuid, grantee: Grantee) -> Result<bool, RepositoryError>;
    /// Everything the resolver needs for one organization, and the sealed blob of each active
    /// credential. A model of any state is in the set, so that a disabled model shadows the
    /// lower levels. A scope that is archived, or has an archived parent, is left out.
    async fn route_set(&self, org: Uuid) -> Result<(RouteSet, HashMap<Uuid, Vec<u8>>), RepositoryError>;
    /// The part of [`ModelRegistryRepository::route_set`] that `caller` needs, so that
    /// [`super::resolve`] gives the same result for `caller`. The credentials are only those
    /// that the models in the set name. A caller scope that does not exist, is archived, has an
    /// archived parent or is in another organization gives an empty set, not an error.
    async fn scope_route_set(&self, org: Uuid, caller: CallerScope, blobs: SealedBlobs) -> Result<(RouteSet, HashMap<Uuid, Vec<u8>>), RepositoryError>;

    /// The credential `id` that the scope `owner` of `org` itself owns, with its sealed blob when
    /// it is active. Models and grants have no effect. `None` for an unknown id, a credential of
    /// another scope or organization, and a scope that is not live (the archive rules of
    /// [`Self::scope_route_set`]).
    async fn route_credential(&self, org: Uuid, owner: OwnerScope, id: Uuid) -> Result<Option<(RouteCredential, Option<Vec<u8>>)>, RepositoryError>;
}
