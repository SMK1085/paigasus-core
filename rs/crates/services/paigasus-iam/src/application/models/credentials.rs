// SPDX-License-Identifier: Apache-2.0

//! The vendor keys (credentials) of the model registry: put, replace the secret, delete and list
//! (SMA-986, spec sections 5.1 to 5.3).
//!
//! **The order of a write.** Authorize, validate, mint the correlation id, `uow.begin`,
//! `lock_org`, read the rows of the owner scope, read the time, the duplicate and the limit
//! checks, the seal (when a secret is given), the upsert, one audit entry and one event, commit.
//!
//! **A put does not change the secret** of an existing credential, and does not change its
//! provider or its base URL either: the AAD of the blob binds both, so a change needs a new seal
//! (spec section 5.3). `ReplaceModelCredentialSecret` takes the new secret and, optionally, a new
//! provider and base URL, and raises the generation.
//!
//! **The base URL.** IAM checks the syntax only, with the MCP server rule (`validate_url`). The path
//! must not end in `/v1`: the gateway adds `/v1/...` itself. The gateway enforces the network rules (C20, SSRF). The audit entry shows `scheme://host[:port]`.

use paigasus_iam_core::model_registry::{CredentialRow, ModelProvider, OwnerScope, RecordState, SourceKind, validate_credential_name};
use paigasus_iam_core::{Action, Clock, IdGenerator};
use paigasus_kernel::Prn;
use paigasus_model_seal::{CredentialAad, ScopeRef};
use serde_json::json;
use uuid::Uuid;

use super::{BaseUrlChange, ModelRegistryService, Owner, PutOutcome, SecretInput};
use crate::application::error::TenancyError;
use crate::application::tool_policies::mcp_servers::{audit_url, validate_url};

/// The longest secret in bytes.
pub const MAX_SECRET_BYTES: usize = 8192;

/// The shortest secret that gets a hint. A shorter secret would show too much of itself.
const MIN_HINT_SECRET_CHARS: usize = 8;

/// The number of characters of a hint.
const HINT_CHARS: usize = 4;

const REASON_CHANGE_NEEDS_REPLACE: &str = "change provider or base_url with ReplaceModelCredentialSecret";
const REASON_BASE_URL_HAS_V1: &str = "remove /v1 from the base_url: the gateway adds it";
const REASON_BASE_URL_REQUIRED: &str = "openai_compatible needs a base_url";

/// The last four characters of the secret, or `None` when the secret has fewer than 8
/// characters.
pub(crate) fn secret_hint(secret: &str) -> Option<String> {
    let count = secret.chars().count();
    (count >= MIN_HINT_SECRET_CHARS).then(|| secret.chars().skip(count - HINT_CHARS).collect())
}

/// The credential name rule. Returns the name key (the name in lower case).
fn validate_name(name: &str) -> Result<String, TenancyError> {
    validate_credential_name(name).map_err(|_| TenancyError::ModelNameInvalid)
}

/// The MCP URL rule, with the model error, plus one rule: the path must not end in the `/v1`
/// version segment, because the gateway appends `/v1/...` itself. Returns the stored form.
fn validate_base_url(raw: &str) -> Result<url::Url, TenancyError> {
    let url = validate_url(raw).map_err(|e| match e {
        TenancyError::McpServerUrlInvalid { reason } => TenancyError::ModelBaseUrlInvalid { reason },
        other => other,
    })?;
    if url.path().trim_end_matches('/').ends_with("/v1") {
        return Err(TenancyError::ModelBaseUrlInvalid { reason: REASON_BASE_URL_HAS_V1 });
    }
    Ok(url)
}

/// `openai_compatible` needs a base URL. The others take one as an option.
fn check_base_url_for(provider: ModelProvider, base_url: Option<&url::Url>) -> Result<(), TenancyError> {
    if provider == ModelProvider::OpenAiCompatible && base_url.is_none() {
        return Err(TenancyError::ModelBaseUrlInvalid { reason: REASON_BASE_URL_REQUIRED });
    }
    Ok(())
}

/// Checks the source kind and the secret. Returns the clear secret, borrowed from the input.
fn validate_secret<'a>(secret: &'a SecretInput, allowed: &[String]) -> Result<&'a str, TenancyError> {
    let value = match secret {
        SecretInput::Value(v) if allowed.iter().any(|k| k == SourceKind::Sealed.as_str()) => v.as_str(),
        // A kind with no request field in this IAM, or `sealed` when the list leaves it out.
        SecretInput::Value(_) | SecretInput::Kind(_) => return Err(TenancyError::ModelCredentialSourceUnsupported),
    };
    if value.len() > MAX_SECRET_BYTES {
        return Err(TenancyError::ModelSecretTooLarge);
    }
    // A pasted key with a space or a line break at an end is a mistake, and every vendor call
    // would then fail with 401.
    let edge_space = value.chars().next().is_some_and(char::is_whitespace) || value.chars().next_back().is_some_and(char::is_whitespace);
    if value.is_empty() || edge_space || value.chars().any(char::is_control) {
        return Err(TenancyError::ModelFieldInvalid { field: "secret" });
    }
    Ok(value)
}

fn scope_ref(owner: OwnerScope) -> ScopeRef {
    match owner {
        OwnerScope::Org => ScopeRef::Org,
        OwnerScope::Team(t) => ScopeRef::Team(t),
        OwnerScope::Project(p) => ScopeRef::Project(p),
    }
}

/// The AAD of a credential row: its org, owner scope, id, generation, provider and base URL.
fn aad_of(row: &CredentialRow) -> CredentialAad<'_> {
    CredentialAad {
        org: row.org,
        scope: scope_ref(row.owner),
        credential_id: row.id,
        generation: row.generation,
        provider: row.provider.as_str(),
        base_url: row.base_url.as_deref(),
    }
}

/// The audit detail of a credential: never a secret, a hint or a blob. The base URL is reduced to
/// `scheme://host[:port]`.
pub(super) fn audit_detail(row: &CredentialRow) -> serde_json::Value {
    let base_url = row.base_url.as_deref().and_then(|u| url::Url::parse(u).ok()).map(|u| audit_url(&u));
    json!({
        "name": row.name,
        "provider": row.provider.as_str(),
        "state": row.state.as_str(),
        "base_url": base_url,
        "generation": row.generation,
    })
}

/// A2: a row that a write changes or deletes must belong to the stored owner scope. The rows come
/// from `credentials_in(org, owner)`, so a difference is a defect of the repository.
fn check_owner(row: &CredentialRow, owner: &Owner) -> Result<(), TenancyError> {
    if row.org != owner.org || row.owner != owner.scope {
        tracing::error!(credential_id = %row.id, "a model credential row is not in the owner scope that the write read it from");
        return Err(TenancyError::Internal);
    }
    Ok(())
}

impl<I: IdGenerator, C: Clock> ModelRegistryService<I, C> {
    /// Makes a credential, renames one, or changes the state of one (spec section 5.2: "makes or
    /// renames"). Authorized as `ManageModels` at `scope`.
    ///
    /// With `id`, the write targets the credential with that id in the stored owner scope
    /// (`model-credential-not-found` when the scope holds no such id, also for an id of another
    /// org or scope, A2). It can rename it: a case-only respelling of its own name is allowed, and
    /// a name key of ANOTHER credential is `model-duplicate-name`. The name is not in the AAD, so
    /// a rename does not reseal and does not raise the generation. Without `id`, the write targets
    /// the credential with the same name key, and another spelling is `model-duplicate-name`.
    ///
    /// A new credential needs `secret`. An existing one refuses a secret, and refuses another
    /// `provider` or `base_url` (`model-base-url-invalid`): use
    /// [`ModelRegistryService::replace_credential_secret`]. A new name when the scope holds
    /// `max_model_credentials` credentials is `model-credential-limit-exceeded`.
    #[expect(clippy::too_many_arguments, reason = "the fields of PutModelCredentialRequest")]
    pub async fn put_credential(
        &self,
        actor: &Prn,
        scope: &Prn,
        id: Option<Uuid>,
        name: &str,
        provider: ModelProvider,
        base_url: Option<&str>,
        state: RecordState,
        secret: Option<SecretInput>,
    ) -> Result<PutOutcome<CredentialRow>, TenancyError> {
        let owner = self.owner_of(actor, scope, Action::ManageModels, "PutModelCredential").await?;
        let name_key = validate_name(name)?;
        let parsed = base_url.map(validate_base_url).transpose()?;
        check_base_url_for(provider, parsed.as_ref())?;
        let stored_url = parsed.as_ref().map(|u| u.as_str().to_owned());
        let clear = secret.as_ref().map(|s| validate_secret(s, &self.allowed_kinds)).transpose()?;

        let corr = self.ids.new_correlation_id();
        let tx = self.uow.begin().await?;
        // The lock first: the checks below must see every committed row of a concurrent write.
        self.repo.lock_org(&*tx, owner.org).await?;
        let current = self.repo.credentials_in(&*tx, owner.org, owner.scope).await?;
        let now = self.clock.now();
        let existing = match id {
            Some(id) => Some(current.iter().find(|c| c.id == id).ok_or(TenancyError::ModelCredentialNotFound)?),
            None => current.iter().find(|c| c.name.to_ascii_lowercase() == name_key),
        };
        // Without an id, the same name key with another spelling is a duplicate. With an id, only
        // a name key of another credential is one.
        let clash = match (id, existing) {
            (None, Some(c)) => c.name != name,
            (_, target) => current.iter().any(|c| target.is_none_or(|t| t.id != c.id) && c.name.to_ascii_lowercase() == name_key),
        };
        if clash {
            return Err(TenancyError::ModelDuplicateName);
        }

        let mut previous_name = None;
        let (row, created) = match existing {
            Some(c) => {
                check_owner(c, &owner)?;
                if clear.is_some() {
                    return Err(TenancyError::ModelFieldInvalid { field: "secret" });
                }
                if c.provider != provider || c.base_url != stored_url {
                    return Err(TenancyError::ModelBaseUrlInvalid { reason: REASON_CHANGE_NEEDS_REPLACE });
                }
                if c.name != name {
                    previous_name = Some(c.name.clone());
                }
                let row = CredentialRow {
                    name: name.to_owned(),
                    state,
                    updated_at: now,
                    updated_by: actor.canonical(),
                    ..c.clone()
                };
                (row, false)
            }
            None => {
                if current.len() >= self.limits.max_model_credentials {
                    return Err(TenancyError::ModelCredentialLimitExceeded);
                }
                let Some(clear) = clear else {
                    return Err(TenancyError::ModelFieldInvalid { field: "secret" });
                };
                let mut row = CredentialRow {
                    id: self.ids.new_model_record_id(),
                    org: owner.org,
                    owner: owner.scope,
                    name: name.to_owned(),
                    provider,
                    base_url: stored_url,
                    state,
                    source_kind: SourceKind::Sealed,
                    sealed: None,
                    secret_hint: secret_hint(clear),
                    generation: 1,
                    created_at: now,
                    updated_at: now,
                    created_by: actor.canonical(),
                    updated_by: actor.canonical(),
                };
                row.sealed = Some(self.seal(&row, clear).await?);
                (row, true)
            }
        };
        self.repo.upsert_credential_in(&*tx, &row).await?;
        let mut detail = audit_detail(&row);
        if let Some(previous) = previous_name {
            detail["previous_name"] = json!(previous);
        }
        self.record_model_write(&*tx, actor, &owner.resource, owner.org, "PutModelCredential", detail, corr, now).await?;
        tx.commit().await?;
        // The clear secret drops here, with `secret`.
        drop(secret);
        Ok(PutOutcome { record: row, created })
    }

    /// Seals a new secret to the credential with the name key of `name`, with `generation + 1`.
    /// A new `provider` or base URL is taken in the same write, because the AAD binds both.
    /// `model-credential-not-found` when no such credential exists. Authorized as `ManageModels`
    /// at `scope`.
    pub async fn replace_credential_secret(
        &self,
        actor: &Prn,
        scope: &Prn,
        name: &str,
        secret: SecretInput,
        provider: Option<ModelProvider>,
        base_url: BaseUrlChange,
    ) -> Result<CredentialRow, TenancyError> {
        let owner = self.owner_of(actor, scope, Action::ManageModels, "ReplaceModelCredentialSecret").await?;
        let name_key = validate_name(name)?;
        let new_url = match &base_url {
            BaseUrlChange::Set(raw) => Some(validate_base_url(raw)?),
            BaseUrlChange::Keep | BaseUrlChange::Clear => None,
        };
        let clear = validate_secret(&secret, &self.allowed_kinds)?;

        let corr = self.ids.new_correlation_id();
        let tx = self.uow.begin().await?;
        self.repo.lock_org(&*tx, owner.org).await?;
        let current = self.repo.credentials_in(&*tx, owner.org, owner.scope).await?;
        let now = self.clock.now();
        let stored = current.into_iter().find(|c| c.name.to_ascii_lowercase() == name_key).ok_or(TenancyError::ModelCredentialNotFound)?;
        check_owner(&stored, &owner)?;

        let provider = provider.unwrap_or(stored.provider);
        let stored_url = match base_url {
            BaseUrlChange::Keep => stored.base_url.clone(),
            BaseUrlChange::Set(_) => new_url.map(|u| u.as_str().to_owned()),
            BaseUrlChange::Clear => None,
        };
        let parsed = stored_url.as_deref().map(url::Url::parse).transpose().map_err(|_| TenancyError::Internal)?;
        check_base_url_for(provider, parsed.as_ref())?;

        let mut row = CredentialRow {
            provider,
            base_url: stored_url,
            source_kind: SourceKind::Sealed,
            sealed: None,
            secret_hint: secret_hint(clear),
            generation: stored.generation + 1,
            updated_at: now,
            updated_by: actor.canonical(),
            ..stored
        };
        row.sealed = Some(self.seal(&row, clear).await?);
        self.repo.upsert_credential_in(&*tx, &row).await?;
        self.record_model_write(&*tx, actor, &owner.resource, owner.org, "ReplaceModelCredentialSecret", audit_detail(&row), corr, now)
            .await?;
        tx.commit().await?;
        drop(secret);
        Ok(row)
    }

    /// Deletes the credential with the name key of `name`. `Ok(false)` when no such credential
    /// exists; then nothing is written. A credential that a model uses is
    /// `model-credential-in-use`, with the model names in the error. Authorized as `ManageModels`
    /// at `scope`.
    pub async fn delete_credential(&self, actor: &Prn, scope: &Prn, name: &str) -> Result<bool, TenancyError> {
        let owner = self.owner_of(actor, scope, Action::ManageModels, "DeleteModelCredential").await?;
        let name_key = validate_name(name)?;
        let corr = self.ids.new_correlation_id();
        let tx = self.uow.begin().await?;
        self.repo.lock_org(&*tx, owner.org).await?;
        let current = self.repo.credentials_in(&*tx, owner.org, owner.scope).await?;
        let now = self.clock.now();
        let Some(stored) = current.into_iter().find(|c| c.name.to_ascii_lowercase() == name_key) else {
            // Nothing to delete: drop the transaction, with no audit entry and no event.
            return Ok(false);
        };
        check_owner(&stored, &owner)?;
        let models = self.repo.models_using_credential_in(&*tx, stored.id).await?;
        if !models.is_empty() {
            return Err(TenancyError::ModelCredentialInUse { models });
        }
        if !self.repo.delete_credential_in(&*tx, stored.id).await? {
            return Ok(false);
        }
        self.record_model_write(&*tx, actor, &owner.resource, owner.org, "DeleteModelCredential", audit_detail(&stored), corr, now)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// The credentials of one owner scope, sorted by name key. Authorized as `ReadModels` at
    /// `scope`. The rows hold the sealed blob: a transport must not return it.
    pub async fn list_credentials(&self, actor: &Prn, scope: &Prn) -> Result<Vec<CredentialRow>, TenancyError> {
        let owner = self.owner_of(actor, scope, Action::ReadModels, "ListModelCredentials").await?;
        Ok(self.repo.credentials(owner.org, owner.scope).await?)
    }

    /// Seals `clear` to the gateway key, bound to the AAD of `row`. A sealer failure is
    /// `internal`: the sealer logged the cause.
    async fn seal(&self, row: &CredentialRow, clear: &str) -> Result<Vec<u8>, TenancyError> {
        self.sealer.seal(&aad_of(row), clear).await.map_err(|_| TenancyError::Internal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::authorize::Authorize;
    use crate::application::fakes::{
        CountingTransaction, FakeAuditLog, FakeAuthorizer, FakeOutbox, FakeUnitOfWork, FixedClock, InMemoryModelRegistry, SeqIds, TenancyStore, seed_org, seed_project, seed_team, tenancy_nodes,
    };
    use crate::application::models::FileSealer;
    use crate::application::models::models::{ApiSupportInput, ModelInput, PriceInput};
    use crate::application::models::{ModelLimits, ModelRegistryDeps};
    use chrono::DateTime;
    use paigasus_iam_core::model_registry::ModelRegistryRepository;
    use paigasus_iam_core::model_registry::{ApiSupport, ModelRow, Prices};
    use paigasus_iam_core::{EventType, OrganizationId, ProjectId, TeamId};
    use paigasus_model_seal::{CredentialAad, KeyRing, OpenError, RecipientPublicKey, ScopeRef, blob_key_id, open};
    use std::path::PathBuf;
    use std::sync::Arc;
    use uuid::Uuid;
    use zeroize::Zeroizing;

    // RFC 7748 section 6.1 key pairs (Alice and Bob).
    const SK1: &str = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
    const PK1: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
    const SK2: &str = "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb";
    const PK2: &str = "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";

    const SECRET: &str = "sk-ant-TOPSECRET-0123456789-WXYZ";
    const MAX_CREDS: usize = 50;

    fn key(s: &str) -> [u8; 32] {
        let v: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
        v.try_into().unwrap()
    }

    fn ring(sk: &str) -> KeyRing {
        KeyRing::new(vec![Zeroizing::new(key(sk))]).unwrap()
    }

    fn principal(n: u128) -> Prn {
        Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).unwrap()
    }

    struct H {
        svc: ModelRegistryService<SeqIds, FixedClock>,
        repo: InMemoryModelRegistry,
        authz: FakeAuthorizer,
        audit: FakeAuditLog,
        outbox: FakeOutbox,
        uow: FakeUnitOfWork,
        org: OrganizationId,
        org_b: OrganizationId,
        team: TeamId,
        team2: TeamId,
        project: ProjectId,
        actor: Prn,
        key_path: PathBuf,
        _dir: tempfile::TempDir,
    }

    impl H {
        fn org_prn(&self) -> Prn {
            self.org.prn().clone()
        }
    }

    fn build(allowed: &[&str], key_file: bool) -> H {
        let store = TenancyStore::default();
        let org = seed_org(&store, 100);
        let org_b = seed_org(&store, 101);
        let team = seed_team(&store, &org, 200);
        let team2 = seed_team(&store, &org, 201);
        let project = seed_project(&store, &team, 300);
        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("model.pub");
        if key_file {
            std::fs::write(&key_path, key(PK1)).unwrap();
        }
        let repo = InMemoryModelRegistry::default();
        let authz = FakeAuthorizer::default();
        let audit = FakeAuditLog::default();
        let outbox = FakeOutbox::default();
        let uow = FakeUnitOfWork::default();
        let svc = ModelRegistryService::new(ModelRegistryDeps {
            repo: Arc::new(repo.clone()),
            usage_exports: Arc::new(crate::application::fakes::InMemoryUsageExports::new(&Default::default())),
            scopes: tenancy_nodes(&store),
            authorize: Authorize::new(Arc::new(authz.clone())),
            uow: Arc::new(uow.clone()),
            audit: Arc::new(audit.clone()),
            outbox: Arc::new(outbox.clone()),
            sealer: Arc::new(FileSealer::new(key_path.clone())),
            limits: ModelLimits {
                max_model_credentials: MAX_CREDS,
                max_models: 200,
                max_model_grants: 1000,
            },
            allowed_kinds: allowed.iter().map(|s| (*s).to_owned()).collect(),
            ids: SeqIds::default(),
            clock: FixedClock::default(),
        });
        H {
            svc,
            repo,
            authz,
            audit,
            outbox,
            uow,
            org,
            org_b,
            team,
            team2,
            project,
            actor: principal(9),
            key_path,
            _dir: dir,
        }
    }

    /// The actor holds `ManageModels` and `ReadModels` at the org.
    fn harness() -> H {
        let h = build(&["sealed"], true);
        h.authz.allow(Action::ManageModels, &h.org_prn());
        h.authz.allow(Action::ReadModels, &h.org_prn());
        h
    }

    fn value(s: &str) -> Option<SecretInput> {
        Some(SecretInput::Value(Zeroizing::new(s.to_owned())))
    }

    async fn put(h: &H, name: &str, provider: ModelProvider, base_url: Option<&str>, secret: Option<SecretInput>) -> Result<PutOutcome<CredentialRow>, TenancyError> {
        h.svc.put_credential(&h.actor, &h.org_prn(), None, name, provider, base_url, RecordState::Active, secret).await
    }

    async fn put_new(h: &H, name: &str) -> CredentialRow {
        put(h, name, ModelProvider::Anthropic, None, value(SECRET)).await.unwrap().record
    }

    /// The AAD of a stored row, built here on its own, not with the service's helper.
    fn row_aad(row: &CredentialRow) -> CredentialAad<'_> {
        CredentialAad {
            org: row.org,
            scope: match row.owner {
                OwnerScope::Org => ScopeRef::Org,
                OwnerScope::Team(t) => ScopeRef::Team(t),
                OwnerScope::Project(p) => ScopeRef::Project(p),
            },
            credential_id: row.id,
            generation: row.generation,
            provider: row.provider.as_str(),
            base_url: row.base_url.as_deref(),
        }
    }

    async fn stored(h: &H) -> Vec<CredentialRow> {
        h.repo.credentials(h.org.uuid(), OwnerScope::Org).await.unwrap()
    }

    #[tokio::test]
    async fn a_new_credential_needs_a_secret() {
        let h = harness();
        assert_eq!(
            put(&h, "anthropic", ModelProvider::Anthropic, None, None).await,
            Err(TenancyError::ModelFieldInvalid { field: "secret" })
        );
        assert!(stored(&h).await.is_empty());
        assert!(h.audit.0.lock().unwrap().is_empty());
        assert_eq!(h.uow.commits(), 0);
    }

    #[tokio::test]
    async fn the_stored_blob_opens_with_the_gateway_key_and_the_row_aad() {
        let h = harness();
        let got = put(&h, "anthropic", ModelProvider::Anthropic, None, value(SECRET)).await.unwrap();
        assert!(got.created);
        let row = got.record;
        assert_eq!(row.generation, 1);
        assert_eq!(row.org, h.org.uuid());
        assert_eq!(row.owner, OwnerScope::Org);
        assert_eq!(row.secret_hint.as_deref(), Some("WXYZ"));
        assert_eq!(row, stored(&h).await[0]);
        let blob = row.sealed.as_deref().expect("a sealed blob");
        assert!(!blob.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()), "the blob does not hold the clear key");
        let opened = open(&ring(SK1), &row_aad(&row), blob).unwrap();
        assert_eq!(opened.as_str(), SECRET);
        let mut other = row_aad(&row);
        other.generation = 2;
        assert_eq!(open(&ring(SK1), &other, blob), Err(OpenError::AadMismatch));
    }

    #[tokio::test]
    async fn the_public_key_file_is_read_again_for_each_seal() {
        let h = harness();
        let first = put_new(&h, "one").await;
        std::fs::write(&h.key_path, key(PK2)).unwrap();
        let second = put_new(&h, "two").await;
        assert_eq!(blob_key_id(first.sealed.as_deref().unwrap()), Some(RecipientPublicKey::from_bytes(key(PK1)).id()));
        assert_eq!(blob_key_id(second.sealed.as_deref().unwrap()), Some(RecipientPublicKey::from_bytes(key(PK2)).id()));
        assert_eq!(open(&ring(SK2), &row_aad(&second), second.sealed.as_deref().unwrap()).unwrap().as_str(), SECRET);
    }

    #[tokio::test]
    async fn a_missing_key_file_fails_the_write_and_logs_the_path_but_no_secret() {
        let h = build(&["sealed"], false);
        h.authz.allow(Action::ManageModels, &h.org_prn());
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        assert_eq!(put(&h, "anthropic", ModelProvider::Anthropic, None, value(SECRET)).await, Err(TenancyError::Internal));
        let text = logs.text();
        assert!(text.contains(&h.key_path.display().to_string()), "{text}");
        assert!(text.contains("io"), "{text}");
        assert!(!text.contains(SECRET) && !text.contains("WXYZ"), "{text}");
        assert!(stored(&h).await.is_empty());
        assert!(h.audit.0.lock().unwrap().is_empty());
        assert!(h.outbox.0.lock().unwrap().is_empty());
        assert_eq!(h.uow.commits(), 0);
    }

    #[tokio::test]
    async fn replace_raises_the_generation_and_reseals() {
        let h = harness();
        let first = put_new(&h, "anthropic").await;
        let new_secret = "sk-ant-NEWSECRET-abcdefgh-QRST";
        let row = h
            .svc
            .replace_credential_secret(
                &h.actor,
                &h.org_prn(),
                "anthropic",
                SecretInput::Value(Zeroizing::new(new_secret.to_owned())),
                None,
                BaseUrlChange::Keep,
            )
            .await
            .unwrap();
        assert_eq!(row.id, first.id);
        assert_eq!(row.generation, 2);
        assert_eq!(row.secret_hint.as_deref(), Some("QRST"));
        assert_eq!(row.created_at, first.created_at);
        let blob = row.sealed.as_deref().unwrap();
        assert_eq!(open(&ring(SK1), &row_aad(&row), blob).unwrap().as_str(), new_secret);
        assert_eq!(
            open(&ring(SK1), &row_aad(&first), blob),
            Err(OpenError::AadMismatch),
            "the blob of generation 2 does not open as generation 1"
        );
        assert_eq!(stored(&h).await, vec![row.clone()]);

        // A new provider and base URL go through a replace, and the AAD binds them.
        let moved = h
            .svc
            .replace_credential_secret(
                &h.actor,
                &h.org_prn(),
                "ANTHROPIC",
                SecretInput::Value(Zeroizing::new(new_secret.to_owned())),
                Some(ModelProvider::OpenAiCompatible),
                BaseUrlChange::Set("https://llm.example.com:8443/llm".to_owned()),
            )
            .await
            .unwrap();
        assert_eq!(moved.generation, 3);
        assert_eq!(moved.provider, ModelProvider::OpenAiCompatible);
        assert_eq!(moved.base_url.as_deref(), Some("https://llm.example.com:8443/llm"));
        assert_eq!(open(&ring(SK1), &row_aad(&moved), moved.sealed.as_deref().unwrap()).unwrap().as_str(), new_secret);
        let audit = h.audit.0.lock().unwrap().clone();
        assert_eq!(
            audit.iter().map(|e| e.action.as_str()).collect::<Vec<_>>(),
            ["PutModelCredential", "ReplaceModelCredentialSecret", "ReplaceModelCredentialSecret"]
        );
        assert_eq!(audit[2].detail["generation"], 3);

        // A cleared base URL is refused for openai_compatible.
        let cleared = h
            .svc
            .replace_credential_secret(
                &h.actor,
                &h.org_prn(),
                "anthropic",
                SecretInput::Value(Zeroizing::new(new_secret.to_owned())),
                None,
                BaseUrlChange::Clear,
            )
            .await;
        assert!(matches!(cleared, Err(TenancyError::ModelBaseUrlInvalid { .. })), "{cleared:?}");
    }

    #[tokio::test]
    async fn a_provider_change_hides_and_shows_api_support_again() {
        let h = harness();
        let cred = put(&h, "vendor", ModelProvider::OpenAi, None, value(SECRET)).await.unwrap().record;
        let input = ModelInput {
            name: "m".to_owned(),
            credential_id: cred.id,
            vendor_model: "gpt-4o".to_owned(),
            state: RecordState::Active,
            max_output_tokens: 8192,
            context_window_tokens: 200_000,
            prices: PriceInput::default(),
            api_support: ApiSupportInput::Set(ApiSupport::Responses),
            ask_stream_usage: None,
        };
        h.svc.put_model(&h.actor, &h.org_prn(), input).await.unwrap();

        for (provider, expected) in [(ModelProvider::Anthropic, None), (ModelProvider::OpenAi, Some(ApiSupport::Responses))] {
            let secret = SecretInput::Value(Zeroizing::new(SECRET.to_owned()));
            h.svc
                .replace_credential_secret(&h.actor, &h.org_prn(), "vendor", secret, Some(provider), BaseUrlChange::Keep)
                .await
                .unwrap();
            let listed = h.svc.list_models(&h.actor, &h.org_prn()).await.unwrap();
            assert_eq!(listed[0].api_support(), expected, "{provider:?}");
            assert_eq!(listed[0].row.api_support, Some(ApiSupport::Responses), "the stored value stays");
        }
    }

    #[tokio::test]
    async fn replace_of_an_absent_credential_is_not_found() {
        let h = harness();
        let got = h
            .svc
            .replace_credential_secret(&h.actor, &h.org_prn(), "absent", SecretInput::Value(Zeroizing::new(SECRET.to_owned())), None, BaseUrlChange::Keep)
            .await;
        assert_eq!(got, Err(TenancyError::ModelCredentialNotFound));
        assert_eq!(h.uow.commits(), 0);
    }

    #[tokio::test]
    async fn a_base_url_change_without_a_new_secret_is_refused() {
        let h = harness();
        put(&h, "local", ModelProvider::OpenAiCompatible, Some("https://a.example.com/llm"), value(SECRET)).await.unwrap();
        let reason = "change provider or base_url with ReplaceModelCredentialSecret";
        assert_eq!(
            put(&h, "local", ModelProvider::OpenAiCompatible, Some("https://b.example.com/llm"), None).await,
            Err(TenancyError::ModelBaseUrlInvalid { reason })
        );
        assert_eq!(
            put(&h, "local", ModelProvider::OpenAi, Some("https://a.example.com/llm"), None).await,
            Err(TenancyError::ModelBaseUrlInvalid { reason })
        );
        assert_eq!(
            put(&h, "local", ModelProvider::OpenAiCompatible, Some("https://a.example.com/llm"), value(SECRET)).await,
            Err(TenancyError::ModelFieldInvalid { field: "secret" })
        );
        // The same provider and base URL with no secret: a state change.
        let updated = h
            .svc
            .put_credential(
                &h.actor,
                &h.org_prn(),
                None,
                "local",
                ModelProvider::OpenAiCompatible,
                Some("https://a.example.com/llm"),
                RecordState::Disabled,
                None,
            )
            .await
            .unwrap();
        assert!(!updated.created);
        assert_eq!(updated.record.state, RecordState::Disabled);
        assert_eq!(updated.record.generation, 1, "a put does not change the generation");
        assert_eq!(h.audit.0.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn openai_compatible_needs_a_base_url_and_the_url_rules_apply() {
        let h = harness();
        assert!(matches!(
            put(&h, "local", ModelProvider::OpenAiCompatible, None, value(SECRET)).await,
            Err(TenancyError::ModelBaseUrlInvalid { .. })
        ));
        for bad in ["ftp://x.example/v1", "https://x.example/v1?k=v", "https://u:p@x.example/v1", "not a url"] {
            assert!(
                matches!(put(&h, "local", ModelProvider::OpenAi, Some(bad), value(SECRET)).await, Err(TenancyError::ModelBaseUrlInvalid { .. })),
                "{bad}"
            );
        }
        assert!(stored(&h).await.is_empty());
    }

    #[tokio::test]
    async fn a_base_url_that_ends_in_v1_is_refused_with_a_reason_that_says_remove_it() {
        let h = harness();
        for bad in ["https://x.example/v1", "https://x.example/v1/", "https://x.example/gw/v1", "https://x.example/gw/v1/"] {
            assert_eq!(
                put(&h, "local", ModelProvider::OpenAiCompatible, Some(bad), value(SECRET)).await,
                Err(TenancyError::ModelBaseUrlInvalid { reason: REASON_BASE_URL_HAS_V1 }),
                "{bad}"
            );
        }
        // A prefix without the version segment, and a path that only holds "v1" inside a word, pass.
        for (i, ok) in ["https://x.example", "https://x.example/gw", "https://x.example/gw/", "https://x.example/v10", "https://x.example/v1/gw"]
            .into_iter()
            .enumerate()
        {
            let name = format!("c{i}");
            put(&h, &name, ModelProvider::OpenAiCompatible, Some(ok), value(SECRET)).await.unwrap_or_else(|e| panic!("{ok}: {e:?}"));
        }
    }

    #[tokio::test]
    async fn a_secret_of_8193_bytes_is_refused_with_model_secret_too_large() {
        let h = harness();
        assert_eq!(put(&h, "big", ModelProvider::Anthropic, None, value(&"a".repeat(8193))).await, Err(TenancyError::ModelSecretTooLarge));
        let at_limit = put(&h, "big", ModelProvider::Anthropic, None, value(&"a".repeat(8192))).await.unwrap().record;
        assert_eq!(open(&ring(SK1), &row_aad(&at_limit), at_limit.sealed.as_deref().unwrap()).unwrap().len(), 8192);
        for bad in ["", "sk-ant\n-x", "sk\u{7}xxxxxx", " sk-ant-xxxxxxxx", "sk-ant-xxxxxxxx ", "sk-ant-xxxxxxxx\u{a0}", "\tsk-ant-xxxxxxxx"] {
            assert_eq!(
                put(&h, "other", ModelProvider::Anthropic, None, value(bad)).await,
                Err(TenancyError::ModelFieldInvalid { field: "secret" }),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn the_secret_hint_is_the_last_four_characters_from_eight_on() {
        assert_eq!(secret_hint("1234567"), None);
        assert_eq!(secret_hint("12345678"), Some("5678".to_owned()));
        assert_eq!(secret_hint("abcdéfgh€xyz"), Some("€xyz".to_owned()));
    }

    #[tokio::test]
    async fn a_source_kind_outside_the_allowed_list_is_refused() {
        let h = harness();
        assert_eq!(
            put(&h, "vaulted", ModelProvider::Anthropic, None, Some(SecretInput::Kind("vault".to_owned()))).await,
            Err(TenancyError::ModelCredentialSourceUnsupported)
        );
        let h = build(&["other"], true);
        h.authz.allow(Action::ManageModels, &h.org_prn());
        assert_eq!(
            put(&h, "sealed", ModelProvider::Anthropic, None, value(SECRET)).await,
            Err(TenancyError::ModelCredentialSourceUnsupported)
        );
        assert!(stored(&h).await.is_empty());
    }

    #[tokio::test]
    async fn the_51st_credential_of_a_scope_is_refused_and_an_update_at_the_limit_is_accepted() {
        let h = harness();
        for i in 0..MAX_CREDS {
            put_new(&h, &format!("k{i}")).await;
        }
        assert_eq!(put(&h, "k50", ModelProvider::Anthropic, None, value(SECRET)).await, Err(TenancyError::ModelCredentialLimitExceeded));
        let updated = h
            .svc
            .put_credential(&h.actor, &h.org_prn(), None, "k7", ModelProvider::Anthropic, None, RecordState::Disabled, None)
            .await
            .unwrap();
        assert!(!updated.created);
        // Another scope has its own limit.
        h.authz.allow(Action::ManageModels, h.team.prn());
        h.svc
            .put_credential(&h.actor, h.team.prn(), None, "k50", ModelProvider::Anthropic, None, RecordState::Active, value(SECRET))
            .await
            .unwrap();
        assert_eq!(stored(&h).await.len(), MAX_CREDS);
    }

    #[tokio::test]
    async fn a_case_variant_name_is_a_duplicate() {
        let h = harness();
        put_new(&h, "openai").await;
        assert_eq!(put(&h, "OpenAI", ModelProvider::Anthropic, None, value(SECRET)).await, Err(TenancyError::ModelDuplicateName));
        assert_eq!(h.audit.0.lock().unwrap().len(), 1);
        assert_eq!(stored(&h).await.len(), 1);
        assert_eq!(put(&h, "open.ai", ModelProvider::Anthropic, None, value(SECRET)).await, Err(TenancyError::ModelNameInvalid));
    }

    #[tokio::test]
    async fn deleting_a_used_credential_fails_with_model_credential_in_use_and_names_the_models() {
        let h = harness();
        let cred = put_new(&h, "anthropic").await;
        for (n, name) in [(1u128, "sonnet"), (2, "haiku")] {
            let model = ModelRow {
                id: Uuid::from_u128(0xAB00 + n),
                org: h.org.uuid(),
                owner: OwnerScope::Org,
                name: name.to_owned(),
                credential_id: cred.id,
                vendor_model: "claude".to_owned(),
                state: RecordState::Active,
                max_output_tokens: 1000,
                context_window_tokens: 10_000,
                prices: Prices::default(),
                api_support: None,
                ask_stream_usage: false,
                created_at: DateTime::UNIX_EPOCH,
                updated_at: DateTime::UNIX_EPOCH,
                created_by: "x".to_owned(),
                updated_by: "x".to_owned(),
            };
            h.repo.upsert_model_in(&CountingTransaction::detached(), &model).await.unwrap();
        }
        let got = h.svc.delete_credential(&h.actor, &h.org_prn(), "anthropic").await;
        assert_eq!(
            got,
            Err(TenancyError::ModelCredentialInUse {
                models: vec!["haiku".to_owned(), "sonnet".to_owned()]
            })
        );
        assert_eq!(stored(&h).await.len(), 1);
        assert_eq!(h.audit.0.lock().unwrap().len(), 1, "a refused delete writes no audit entry");
        assert_eq!(h.uow.commits(), 1);
    }

    #[tokio::test]
    async fn a_delete_writes_one_audit_entry_and_one_event_and_an_absent_name_writes_nothing() {
        let h = harness();
        assert_eq!(h.svc.delete_credential(&h.actor, &h.org_prn(), "absent").await, Ok(false));
        assert_eq!(h.uow.commits(), 0);
        put_new(&h, "anthropic").await;
        assert_eq!(h.svc.delete_credential(&h.actor, &h.org_prn(), "Anthropic").await, Ok(true));
        assert!(stored(&h).await.is_empty());
        let audit = h.audit.0.lock().unwrap().clone();
        assert_eq!(audit.len(), 2);
        assert_eq!(audit[1].action, "DeleteModelCredential");
        assert_eq!(audit[1].detail["name"], "anthropic");
        let events = h.outbox.0.lock().unwrap().clone();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].correlation_id, audit[1].correlation_id);
        assert_eq!(h.uow.commits(), 2);
    }

    #[tokio::test]
    async fn a_write_records_one_audit_entry_and_one_event_with_one_correlation_id() {
        let h = harness();
        put_new(&h, "anthropic").await;
        assert_eq!(h.uow.commits(), 1);
        let audit = h.audit.0.lock().unwrap().clone();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action, "PutModelCredential");
        assert_eq!(audit[0].resource_prn.as_deref(), Some(h.org.canonical().as_str()));
        assert_eq!(audit[0].actor_prn.as_deref(), Some(h.actor.canonical().as_str()));
        let events = h.outbox.0.lock().unwrap().clone();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, EventType::ModelsChanged);
        assert_eq!(events[0].payload, serde_json::json!({"org_id": h.org.uuid().to_string()}));
        assert_eq!(events[0].aggregate_prn, h.org.canonical());
        assert!(audit[0].correlation_id.is_some());
        assert_eq!(events[0].correlation_id, audit[0].correlation_id);

        // A write in a project names the project as the resource and the org in the event.
        h.authz.allow(Action::ManageModels, h.project.prn());
        h.svc
            .put_credential(&h.actor, h.project.prn(), None, "p", ModelProvider::Anthropic, None, RecordState::Active, value(SECRET))
            .await
            .unwrap();
        let audit = h.audit.0.lock().unwrap().clone();
        let events = h.outbox.0.lock().unwrap().clone();
        assert_eq!(audit[1].resource_prn.as_deref(), Some(h.project.canonical().as_str()));
        assert_eq!(events[1].payload, serde_json::json!({"org_id": h.org.uuid().to_string()}));
        assert_ne!(audit[1].correlation_id, audit[0].correlation_id);
    }

    #[tokio::test]
    async fn the_audit_detail_has_no_secret_hint_or_blob_and_a_reduced_url() {
        let h = harness();
        assert!(matches!(
            put(&h, "local", ModelProvider::OpenAiCompatible, Some("https://u:p@x.example:8443/llm"), value(SECRET)).await,
            Err(TenancyError::ModelBaseUrlInvalid { .. })
        ));
        let row = put(&h, "local", ModelProvider::OpenAiCompatible, Some("https://x.example:8443/llm"), value(SECRET))
            .await
            .unwrap()
            .record;
        let audit = h.audit.0.lock().unwrap().clone();
        assert_eq!(audit.len(), 1);
        assert_eq!(
            audit[0].detail,
            serde_json::json!({"name": "local", "provider": "openai_compatible", "state": "active", "base_url": "https://x.example:8443", "generation": 1})
        );
        let text = format!("{:?} {}", audit[0], audit[0].detail);
        let events = format!("{:?}", h.outbox.0.lock().unwrap());
        let hint = row.secret_hint.clone().unwrap();
        let blob_hex: String = row.sealed.as_deref().unwrap().iter().map(|b| format!("{b:02x}")).collect();
        for leak in [SECRET, hint.as_str(), &blob_hex[..16], "/llm"] {
            assert!(!text.contains(leak), "audit holds {leak:?}: {text}");
            assert!(!events.contains(leak), "event holds {leak:?}: {events}");
        }
    }

    #[tokio::test]
    async fn an_org_member_cannot_put_a_credential() {
        let h = build(&["sealed"], true);
        h.authz.allow(Action::ReadModels, &h.org_prn());
        assert_eq!(put(&h, "anthropic", ModelProvider::Anthropic, None, value(SECRET)).await, Err(TenancyError::Forbidden));
        assert_eq!(
            h.svc
                .replace_credential_secret(&h.actor, &h.org_prn(), "anthropic", SecretInput::Value(Zeroizing::new(SECRET.to_owned())), None, BaseUrlChange::Keep)
                .await,
            Err(TenancyError::Forbidden)
        );
        assert_eq!(h.svc.delete_credential(&h.actor, &h.org_prn(), "anthropic").await, Err(TenancyError::Forbidden));
        assert_eq!(h.svc.list_credentials(&h.actor, &h.org_prn()).await, Ok(vec![]));
        assert_eq!(h.uow.commits(), 0);
        // The write action alone does not list.
        let h = build(&["sealed"], true);
        h.authz.allow(Action::ManageModels, &h.org_prn());
        assert_eq!(h.svc.list_credentials(&h.actor, &h.org_prn()).await, Err(TenancyError::Forbidden));
    }

    #[tokio::test]
    async fn a_team_admin_can_put_in_its_team_and_its_projects_but_not_in_another_team_or_the_org() {
        let h = build(&["sealed"], true);
        // The fake authorizer has no hierarchy: the grants stand for the Cedar decisions of a
        // team admin of `team`.
        h.authz.allow(Action::ManageModels, h.team.prn());
        h.authz.allow(Action::ManageModels, h.project.prn());
        h.authz.allow(Action::ReadModels, h.team.prn());
        let in_team = h
            .svc
            .put_credential(&h.actor, h.team.prn(), None, "k", ModelProvider::Anthropic, None, RecordState::Active, value(SECRET))
            .await
            .unwrap();
        assert_eq!(in_team.record.owner, OwnerScope::Team(h.team.uuid()));
        assert_eq!(in_team.record.org, h.org.uuid());
        let in_project = h
            .svc
            .put_credential(&h.actor, h.project.prn(), None, "k", ModelProvider::Anthropic, None, RecordState::Active, value(SECRET))
            .await
            .unwrap();
        assert_eq!(in_project.record.owner, OwnerScope::Project(h.project.uuid()));
        assert_eq!(open(&ring(SK1), &row_aad(&in_project.record), in_project.record.sealed.as_deref().unwrap()).unwrap().as_str(), SECRET);
        for scope in [h.team2.prn(), h.org.prn()] {
            assert_eq!(
                h.svc
                    .put_credential(&h.actor, scope, None, "k", ModelProvider::Anthropic, None, RecordState::Active, value(SECRET))
                    .await,
                Err(TenancyError::Forbidden),
                "{}",
                scope.canonical()
            );
        }
        let listed = h.svc.list_credentials(&h.actor, h.team.prn()).await.unwrap();
        assert_eq!(listed.iter().map(|c| c.owner).collect::<Vec<_>>(), [OwnerScope::Team(h.team.uuid())]);
        // The checks ran at the PRN of each scope, never at the org in place of a team.
        let checks = h.authz.checks();
        assert!(checks.contains(&(Action::ManageModels, h.team.canonical())));
        assert!(checks.contains(&(Action::ManageModels, h.project.canonical())));
    }

    /// A2: a caller of org B never touches a credential of org A, by name or by a forged PRN.
    #[tokio::test]
    async fn a_caller_of_another_org_cannot_update_replace_or_delete_a_credential() {
        // The fake authorizer keys on the action and the resource only. So nothing is granted
        // at org A, and the row of org A goes straight into the repository.
        let h = build(&["sealed"], true);
        let a_row = CredentialRow {
            id: Uuid::from_u128(0xA1),
            org: h.org.uuid(),
            owner: OwnerScope::Org,
            name: "shared".to_owned(),
            provider: ModelProvider::Anthropic,
            base_url: None,
            state: RecordState::Active,
            source_kind: SourceKind::Sealed,
            sealed: Some(vec![1, 2, 3]),
            secret_hint: None,
            generation: 1,
            created_at: DateTime::UNIX_EPOCH,
            updated_at: DateTime::UNIX_EPOCH,
            created_by: "a".to_owned(),
            updated_by: "a".to_owned(),
        };
        h.repo.upsert_credential_in(&CountingTransaction::detached(), &a_row).await.unwrap();
        let b = principal(77);
        h.authz.allow(Action::ManageModels, h.org_b.prn());
        h.authz.allow(Action::ReadModels, h.org_b.prn());
        let secret = || SecretInput::Value(Zeroizing::new("sk-org-b-0000000000".to_owned()));

        // At the PRN of org A: refused.
        assert_eq!(
            h.svc
                .put_credential(&b, &h.org_prn(), None, "shared", ModelProvider::Anthropic, None, RecordState::Disabled, None)
                .await,
            Err(TenancyError::Forbidden)
        );
        assert_eq!(
            h.svc.replace_credential_secret(&b, &h.org_prn(), "shared", secret(), None, BaseUrlChange::Keep).await,
            Err(TenancyError::Forbidden)
        );
        assert_eq!(h.svc.delete_credential(&b, &h.org_prn(), "shared").await, Err(TenancyError::Forbidden));

        // A forged PRN: the team of org A with the org slot of org B. The stored node decides.
        let forged = TeamId::from_parts(h.org_b.uuid(), h.team.uuid());
        assert_ne!(forged.canonical(), h.team.canonical());
        assert_eq!(
            h.svc
                .put_credential(&b, forged.prn(), None, "shared", ModelProvider::Anthropic, None, RecordState::Active, Some(secret()))
                .await,
            Err(TenancyError::Forbidden)
        );

        // At the PRN of org B: the name is looked up in org B only.
        assert_eq!(
            h.svc.replace_credential_secret(&b, h.org_b.prn(), "shared", secret(), None, BaseUrlChange::Keep).await,
            Err(TenancyError::ModelCredentialNotFound)
        );
        assert_eq!(h.svc.delete_credential(&b, h.org_b.prn(), "shared").await, Ok(false));
        let b_row = h
            .svc
            .put_credential(&b, h.org_b.prn(), None, "shared", ModelProvider::Anthropic, None, RecordState::Active, Some(secret()))
            .await
            .unwrap();
        assert!(b_row.created);
        assert_ne!(b_row.record.id, a_row.id);
        assert_eq!(b_row.record.org, h.org_b.uuid());

        // The row of org A did not change.
        assert_eq!(stored(&h).await, vec![a_row]);
    }

    async fn rename(h: &H, actor: &Prn, scope: &Prn, id: Uuid, name: &str) -> Result<PutOutcome<CredentialRow>, TenancyError> {
        h.svc.put_credential(actor, scope, Some(id), name, ModelProvider::Anthropic, None, RecordState::Active, None).await
    }

    #[tokio::test]
    async fn a_rename_keeps_the_blob_and_the_generation() {
        let h = harness();
        let row = put_new(&h, "old-name").await;
        let got = rename(&h, &h.actor, &h.org_prn(), row.id, "new-name").await.unwrap();
        assert!(!got.created);
        assert_eq!(got.record.id, row.id);
        assert_eq!(got.record.name, "new-name");
        assert_eq!(got.record.generation, row.generation);
        assert_eq!(got.record.sealed, row.sealed, "a rename does not reseal: the name is not in the AAD");
        assert_eq!(got.record.secret_hint, row.secret_hint);
        assert_eq!(open(&ring(SK1), &row_aad(&got.record), got.record.sealed.as_deref().unwrap()).unwrap().as_str(), SECRET);
        assert_eq!(stored(&h).await, vec![got.record.clone()]);
        let audit = h.audit.0.lock().unwrap().clone();
        assert_eq!(audit.len(), 2);
        assert_eq!(audit[1].action, "PutModelCredential");
        assert_eq!(audit[1].detail["name"], "new-name");
        assert_eq!(audit[1].detail["previous_name"], "old-name");
        let events = h.outbox.0.lock().unwrap().clone();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].event_type, EventType::ModelsChanged);
        assert_eq!(events[1].correlation_id, audit[1].correlation_id);
        assert_eq!(h.uow.commits(), 2);
    }

    #[tokio::test]
    async fn a_case_only_respelling_of_the_own_name_is_a_rename() {
        let h = harness();
        let row = put_new(&h, "openai").await;
        let got = rename(&h, &h.actor, &h.org_prn(), row.id, "OpenAI").await.unwrap();
        assert_eq!(got.record.name, "OpenAI");
        assert_eq!(got.record.generation, 1);
        assert_eq!(stored(&h).await.len(), 1);
    }

    #[tokio::test]
    async fn a_rename_onto_another_credential_is_a_duplicate() {
        let h = harness();
        let one = put_new(&h, "one").await;
        put_new(&h, "two").await;
        assert_eq!(rename(&h, &h.actor, &h.org_prn(), one.id, "TWO").await, Err(TenancyError::ModelDuplicateName));
        assert_eq!(rename(&h, &h.actor, &h.org_prn(), Uuid::from_u128(0xDEAD), "three").await, Err(TenancyError::ModelCredentialNotFound));
        // A rename keeps the rule that the provider and the base URL change only with a new secret.
        assert_eq!(
            h.svc
                .put_credential(&h.actor, &h.org_prn(), Some(one.id), "three", ModelProvider::OpenAi, None, RecordState::Active, None)
                .await,
            Err(TenancyError::ModelBaseUrlInvalid {
                reason: "change provider or base_url with ReplaceModelCredentialSecret"
            })
        );
        assert_eq!(stored(&h).await.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["one", "two"]);
        assert_eq!(h.audit.0.lock().unwrap().len(), 2, "a refused rename writes no audit entry");
    }

    /// A2: the id of a credential of org A, sent at the scope of org B, is not found there.
    #[tokio::test]
    async fn a_caller_of_another_org_cannot_rename_a_credential() {
        let h = build(&["sealed"], true);
        let a_row = CredentialRow {
            id: Uuid::from_u128(0xA1),
            org: h.org.uuid(),
            owner: OwnerScope::Org,
            name: "shared".to_owned(),
            provider: ModelProvider::Anthropic,
            base_url: None,
            state: RecordState::Active,
            source_kind: SourceKind::Sealed,
            sealed: Some(vec![1, 2, 3]),
            secret_hint: None,
            generation: 1,
            created_at: DateTime::UNIX_EPOCH,
            updated_at: DateTime::UNIX_EPOCH,
            created_by: "a".to_owned(),
            updated_by: "a".to_owned(),
        };
        h.repo.upsert_credential_in(&CountingTransaction::detached(), &a_row).await.unwrap();
        let b = principal(77);
        h.authz.allow(Action::ManageModels, h.org_b.prn());
        assert_eq!(rename(&h, &b, &h.org_prn(), a_row.id, "stolen").await, Err(TenancyError::Forbidden));
        assert_eq!(rename(&h, &b, h.org_b.prn(), a_row.id, "stolen").await, Err(TenancyError::ModelCredentialNotFound));
        // A team scope of org A with the org slot of org B (a forged PRN) is refused too.
        let forged = TeamId::from_parts(h.org_b.uuid(), h.team.uuid());
        assert_eq!(rename(&h, &b, forged.prn(), a_row.id, "stolen").await, Err(TenancyError::Forbidden));
        assert_eq!(stored(&h).await, vec![a_row]);
        assert!(h.audit.0.lock().unwrap().is_empty());
    }

    /// A1: a whole put and replace flow, and the errors it can give, print no key.
    #[tokio::test]
    async fn a_full_put_and_replace_flow_logs_no_key() {
        let h = harness();
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let row = put_new(&h, "anthropic").await;
        let replaced = h
            .svc
            .replace_credential_secret(&h.actor, &h.org_prn(), "anthropic", SecretInput::Value(Zeroizing::new(SECRET.to_owned())), None, BaseUrlChange::Keep)
            .await
            .unwrap();
        let errors = [
            put(&h, "anthropic", ModelProvider::Anthropic, None, value(SECRET)).await.unwrap_err(),
            put(&h, "x", ModelProvider::Anthropic, None, value(&format!("{SECRET}\n"))).await.unwrap_err(),
        ];
        std::fs::remove_file(&h.key_path).unwrap();
        let failed = put(&h, "y", ModelProvider::Anthropic, None, value(SECRET)).await.unwrap_err();
        let debug = format!("{:?} {:?} {:?} {:?} {:?} {:?}", value(SECRET), row, replaced, errors, failed, h.outbox.0.lock().unwrap());
        let text = format!("{} {debug} {}", logs.text(), errors.iter().map(|e| e.to_string()).collect::<String>());
        assert!(!text.contains(SECRET), "{text}");
        assert!(!text.contains("TOPSECRET"), "{text}");
    }
}
