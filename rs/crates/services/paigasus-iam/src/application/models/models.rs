// SPDX-License-Identifier: Apache-2.0

//! The models of the model registry: put, delete and list (SMA-986, spec sections 5.1 to 5.3).
//!
//! **The order of a write.** Authorize, validate, mint the correlation id, `uow.begin`,
//! `lock_org`, read the models of the owner scope, read the credential, the limit check, the
//! upsert, one audit entry and one event, commit.
//!
//! **A2.** `upsert_model_in` and `delete_model_in` take only an id. So a write finds the existing
//! model in `models_in(org, owner)` of the STORED owner scope, and checks its org and owner again
//! before it changes or deletes it. The credential comes from `credential_by_id_in(org, id)`, so
//! the credential of another organization is `model-credential-not-found`.
//!
//! **C21.** A model uses only a credential of the same owner scope
//! (`model-credential-scope-mismatch`).
//!
//! **Names.** A model name is case-sensitive: only the exact name updates a model.

use paigasus_iam_core::model_registry::{ApiSupport, Decimal, ModelProvider, ModelRow, ModelView, Prices, RecordState, parse_price, validate_model_name, validate_token_limits, validate_vendor_model};
use paigasus_iam_core::{Action, Clock, IdGenerator};
use paigasus_kernel::Prn;
use serde_json::json;
use uuid::Uuid;

use super::{ModelRegistryService, Owner, PutOutcome};
use crate::application::error::TenancyError;

/// The prices of a model, as the request gave them: USD for each million tokens, as decimal text.
/// `None` is "not set", which is not the same as `"0"`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PriceInput {
    pub input: Option<String>,
    pub output: Option<String>,
    pub cache_read: Option<String>,
    pub cache_write: Option<String>,
}

/// The `api_support` of a model write (D13).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ApiSupportInput {
    /// The request has no value. An update keeps the stored value, a create stores none.
    #[default]
    Absent,
    /// Store no value.
    Unset,
    /// Store this value. An `anthropic` credential refuses it.
    Set(ApiSupport),
}

/// The fields of a model write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInput {
    pub name: String,
    pub credential_id: Uuid,
    pub vendor_model: String,
    pub state: RecordState,
    pub max_output_tokens: u32,
    pub context_window_tokens: u32,
    pub prices: PriceInput,
    pub api_support: ApiSupportInput,
    /// `None` keeps the stored value on an update and stores `false` on a create (SMA-1124).
    pub ask_stream_usage: Option<bool>,
}

fn parse_one(raw: Option<&str>, field: &'static str) -> Result<Option<Decimal>, TenancyError> {
    raw.map(|s| parse_price(s).map_err(|_| TenancyError::ModelFieldInvalid { field })).transpose()
}

fn parse_prices(p: &PriceInput) -> Result<Prices, TenancyError> {
    Ok(Prices {
        input: parse_one(p.input.as_deref(), "prices.input")?,
        output: parse_one(p.output.as_deref(), "prices.output")?,
        cache_read: parse_one(p.cache_read.as_deref(), "prices.cache_read")?,
        cache_write: parse_one(p.cache_write.as_deref(), "prices.cache_write")?,
    })
}

/// The audit detail of a model. It never holds a secret.
fn audit_detail(row: &ModelRow) -> serde_json::Value {
    let price = |p: &Option<Decimal>| p.as_ref().map(|d| d.as_str().to_owned());
    json!({
        "name": row.name,
        "vendor_model": row.vendor_model,
        "state": row.state.as_str(),
        "credential_id": row.credential_id,
        "max_output_tokens": row.max_output_tokens,
        "context_window_tokens": row.context_window_tokens,
        "api_support": row.api_support.map(ApiSupport::as_str),
        "ask_stream_usage": row.ask_stream_usage,
        "prices": {
            "input": price(&row.prices.input),
            "output": price(&row.prices.output),
            "cache_read": price(&row.prices.cache_read),
            "cache_write": price(&row.prices.cache_write),
        },
    })
}

/// A2: a row that a write changes or deletes must belong to the stored owner scope.
fn check_owner(row: &ModelRow, owner: &Owner) -> Result<(), TenancyError> {
    if row.org != owner.org || row.owner != owner.scope {
        tracing::error!(model_id = %row.id, "a model row is not in the owner scope that the write read it from");
        return Err(TenancyError::Internal);
    }
    Ok(())
}

impl<I: IdGenerator, C: Clock> ModelRegistryService<I, C> {
    /// Makes a model, or updates the model with the same exact name. Authorized as `ManageModels`
    /// at `scope`. The credential must exist in the organization (`model-credential-not-found`)
    /// and have the same owner scope (`model-credential-scope-mismatch`). A new name when the
    /// scope holds `max_models` models is `model-limit-exceeded`. A set `api_support` with an
    /// `anthropic` credential is `model-field-invalid`, and so is `ask_stream_usage` = `true`.
    pub async fn put_model(&self, actor: &Prn, scope: &Prn, input: ModelInput) -> Result<PutOutcome<ModelView>, TenancyError> {
        let owner = self.owner_of(actor, scope, Action::ManageModels, "PutModel").await?;
        validate_model_name(&input.name).map_err(|_| TenancyError::ModelNameInvalid)?;
        validate_vendor_model(&input.vendor_model).map_err(|_| TenancyError::ModelFieldInvalid { field: "vendor_model" })?;
        validate_token_limits(input.max_output_tokens, input.context_window_tokens).map_err(|e| {
            use paigasus_iam_core::model_registry::LimitError;
            TenancyError::ModelFieldInvalid {
                field: match e {
                    LimitError::MaxOutputOutOfRange => "max_output_tokens",
                    LimitError::ContextWindowOutOfRange => "context_window_tokens",
                },
            }
        })?;
        let prices = parse_prices(&input.prices)?;

        let corr = self.ids.new_correlation_id();
        let tx = self.uow.begin().await?;
        self.repo.lock_org(&*tx, owner.org).await?;
        let current = self.repo.models_in(&*tx, owner.org, owner.scope).await?;
        let now = self.clock.now();
        let credential = self
            .repo
            .credential_by_id_in(&*tx, owner.org, input.credential_id)
            .await?
            .ok_or(TenancyError::ModelCredentialNotFound)?;
        if credential.org != owner.org {
            return Err(TenancyError::ModelCredentialNotFound);
        }
        if credential.owner != owner.scope {
            return Err(TenancyError::ModelCredentialScopeMismatch);
        }

        let existing = current.iter().find(|m| m.name == input.name);
        let api_support = match input.api_support {
            ApiSupportInput::Absent => existing.and_then(|m| m.api_support),
            ApiSupportInput::Unset => None,
            ApiSupportInput::Set(_) if credential.provider == ModelProvider::Anthropic => {
                return Err(TenancyError::ModelFieldInvalid { field: "api_support" });
            }
            ApiSupportInput::Set(value) => Some(value),
        };
        let ask_stream_usage = match input.ask_stream_usage {
            None => existing.is_some_and(|m| m.ask_stream_usage),
            Some(true) if credential.provider == ModelProvider::Anthropic => {
                return Err(TenancyError::ModelFieldInvalid { field: "ask_stream_usage" });
            }
            Some(value) => value,
        };
        let (row, created) = match existing {
            Some(m) => {
                check_owner(m, &owner)?;
                let row = ModelRow {
                    credential_id: input.credential_id,
                    vendor_model: input.vendor_model,
                    state: input.state,
                    max_output_tokens: input.max_output_tokens,
                    context_window_tokens: input.context_window_tokens,
                    prices,
                    api_support,
                    ask_stream_usage,
                    updated_at: now,
                    updated_by: actor.canonical(),
                    ..m.clone()
                };
                (row, false)
            }
            None => {
                if current.len() >= self.limits.max_models {
                    return Err(TenancyError::ModelLimitExceeded);
                }
                let row = ModelRow {
                    id: self.ids.new_model_record_id(),
                    org: owner.org,
                    owner: owner.scope,
                    name: input.name,
                    credential_id: input.credential_id,
                    vendor_model: input.vendor_model,
                    state: input.state,
                    max_output_tokens: input.max_output_tokens,
                    context_window_tokens: input.context_window_tokens,
                    prices,
                    api_support,
                    ask_stream_usage,
                    created_at: now,
                    updated_at: now,
                    created_by: actor.canonical(),
                    updated_by: actor.canonical(),
                };
                (row, true)
            }
        };
        self.repo.upsert_model_in(&*tx, &row).await?;
        self.record_model_write(&*tx, actor, &owner.resource, owner.org, "PutModel", audit_detail(&row), corr, now).await?;
        tx.commit().await?;
        let record = ModelView { row, provider: credential.provider };
        Ok(PutOutcome { record, created })
    }

    /// Deletes the model with the exact name `name`, and its grants. `Ok(false)` when no such
    /// model exists; then nothing is written. Authorized as `ManageModels` at `scope`.
    pub async fn delete_model(&self, actor: &Prn, scope: &Prn, name: &str) -> Result<bool, TenancyError> {
        let owner = self.owner_of(actor, scope, Action::ManageModels, "DeleteModel").await?;
        validate_model_name(name).map_err(|_| TenancyError::ModelNameInvalid)?;
        let corr = self.ids.new_correlation_id();
        let tx = self.uow.begin().await?;
        self.repo.lock_org(&*tx, owner.org).await?;
        let current = self.repo.models_in(&*tx, owner.org, owner.scope).await?;
        let now = self.clock.now();
        let Some(stored) = current.into_iter().find(|m| m.name == name) else {
            // Nothing to delete: drop the transaction, with no audit entry and no event.
            return Ok(false);
        };
        check_owner(&stored, &owner)?;
        if !self.repo.delete_model_in(&*tx, stored.id).await? {
            return Ok(false);
        }
        self.record_model_write(&*tx, actor, &owner.resource, owner.org, "DeleteModel", audit_detail(&stored), corr, now)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// The models of one owner scope, sorted by name. Authorized as `ReadModels` at `scope`.
    pub async fn list_models(&self, actor: &Prn, scope: &Prn) -> Result<Vec<ModelView>, TenancyError> {
        let owner = self.owner_of(actor, scope, Action::ReadModels, "ListModels").await?;
        Ok(self.repo.models(owner.org, owner.scope).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::authorize::Authorize;
    use crate::application::fakes::{
        FakeAuditLog, FakeAuthorizer, FakeOutbox, FakeUnitOfWork, FixedClock, InMemoryModelRegistry, SeqIds, TenancyStore, seed_org, seed_project, seed_team, tenancy_nodes,
    };
    use crate::application::models::{FileSealer, ModelLimits, ModelRegistryDeps, SecretInput};
    use async_trait::async_trait;
    use paigasus_iam_core::model_registry::{CallerScope, CredentialRow, GrantFilter, GrantRow, GrantedModelRow, Grantee, ModelRegistryRepository, OwnerScope, RouteCredential, RouteSet, SealedBlobs};
    use paigasus_iam_core::{EventType, OrganizationId, ProjectId, TeamId};
    use paigasus_iam_core::{RepositoryError, Transaction};
    use std::collections::HashMap;
    use std::sync::Arc;
    use zeroize::Zeroizing;

    const PK1: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
    const FORGED: TenancyError = TenancyError::Forbidden;
    const SECRET: &str = "sk-ant-TOPSECRET-0123456789-WXYZ";

    struct H {
        svc: ModelRegistryService<SeqIds, FixedClock>,
        authz: FakeAuthorizer,
        audit: FakeAuditLog,
        outbox: FakeOutbox,
        uow: FakeUnitOfWork,
        org: OrganizationId,
        org_b: OrganizationId,
        team: TeamId,
        project: ProjectId,
        actor: Prn,
        _dir: tempfile::TempDir,
    }

    impl H {
        fn org_prn(&self) -> Prn {
            self.org.prn().clone()
        }
    }

    fn harness() -> H {
        harness_with(|repo| Arc::new(repo))
    }

    fn harness_with(wrap: impl FnOnce(InMemoryModelRegistry) -> Arc<dyn ModelRegistryRepository>) -> H {
        let store = TenancyStore::default();
        let org = seed_org(&store, 100);
        let org_b = seed_org(&store, 101);
        let team = seed_team(&store, &org, 200);
        let project = seed_project(&store, &team, 300);
        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("model.pub");
        let bytes: Vec<u8> = (0..PK1.len()).step_by(2).map(|i| u8::from_str_radix(&PK1[i..i + 2], 16).unwrap()).collect();
        std::fs::write(&key_path, bytes).unwrap();
        let authz = FakeAuthorizer::default();
        let audit = FakeAuditLog::default();
        let outbox = FakeOutbox::default();
        let uow = FakeUnitOfWork::default();
        let svc = ModelRegistryService::new(ModelRegistryDeps {
            repo: wrap(InMemoryModelRegistry::default()),
            usage_exports: Arc::new(crate::application::fakes::InMemoryUsageExports::new(&Default::default())),
            scopes: tenancy_nodes(&store),
            authorize: Authorize::new(Arc::new(authz.clone())),
            uow: Arc::new(uow.clone()),
            audit: Arc::new(audit.clone()),
            outbox: Arc::new(outbox.clone()),
            sealer: Arc::new(FileSealer::new(key_path)),
            limits: ModelLimits {
                max_model_credentials: 50,
                max_models: 200,
                max_model_grants: 1000,
            },
            allowed_kinds: vec!["sealed".to_owned()],
            ids: SeqIds::default(),
            clock: FixedClock::default(),
        });
        let h = H {
            svc,
            authz,
            audit,
            outbox,
            uow,
            org,
            org_b,
            team,
            project,
            actor: Prn::build("iam", "", None, "principal", Uuid::from_u128(9)).unwrap(),
            _dir: dir,
        };
        h.authz.allow(Action::ManageModels, &h.org_prn());
        h.authz.allow(Action::ReadModels, &h.org_prn());
        h
    }

    async fn credential_in(h: &H, scope: &Prn, name: &str) -> Uuid {
        h.svc
            .put_credential(
                &h.actor,
                scope,
                None,
                name,
                ModelProvider::Anthropic,
                None,
                RecordState::Active,
                Some(SecretInput::Value(Zeroizing::new(SECRET.to_owned()))),
            )
            .await
            .unwrap()
            .record
            .id
    }

    fn input(name: &str, credential_id: Uuid) -> ModelInput {
        ModelInput {
            name: name.to_owned(),
            credential_id,
            vendor_model: "claude-sonnet-4-5".to_owned(),
            state: RecordState::Active,
            max_output_tokens: 8192,
            context_window_tokens: 200_000,
            prices: PriceInput::default(),
            api_support: ApiSupportInput::Absent,
            ask_stream_usage: None,
        }
    }

    fn asking(name: &str, credential_id: Uuid, value: bool) -> ModelInput {
        ModelInput {
            ask_stream_usage: Some(value),
            ..input(name, credential_id)
        }
    }

    /// One credential of each OpenAI-family provider.
    async fn openai_family(h: &H) -> [Uuid; 2] {
        let compatible = h
            .svc
            .put_credential(
                &h.actor,
                &h.org_prn(),
                None,
                "oc",
                ModelProvider::OpenAiCompatible,
                Some("https://llm.example.test"),
                RecordState::Active,
                Some(SecretInput::Value(Zeroizing::new(SECRET.to_owned()))),
            )
            .await
            .unwrap()
            .record
            .id;
        [openai_credential(h).await, compatible]
    }

    fn input_with(name: &str, credential_id: Uuid, api_support: ApiSupportInput) -> ModelInput {
        ModelInput {
            api_support,
            ..input(name, credential_id)
        }
    }

    async fn openai_credential(h: &H) -> Uuid {
        h.svc
            .put_credential(
                &h.actor,
                &h.org_prn(),
                None,
                "oa",
                ModelProvider::OpenAi,
                None,
                RecordState::Active,
                Some(SecretInput::Value(Zeroizing::new(SECRET.to_owned()))),
            )
            .await
            .unwrap()
            .record
            .id
    }

    #[tokio::test]
    async fn a_create_without_api_support_stores_none_and_reads_both() {
        let h = harness();
        let cred = openai_credential(&h).await;
        let put = h.svc.put_model(&h.actor, &h.org_prn(), input("m", cred)).await.unwrap().record;
        assert_eq!(put.row.api_support, None);
        assert_eq!(put.api_support(), Some(ApiSupport::Both));
        let listed = h.svc.list_models(&h.actor, &h.org_prn()).await.unwrap();
        assert_eq!(listed[0], put);
    }

    #[tokio::test]
    async fn an_update_without_api_support_keeps_the_stored_value() {
        let h = harness();
        let cred = openai_credential(&h).await;
        let set = input_with("m", cred, ApiSupportInput::Set(ApiSupport::Responses));
        h.svc.put_model(&h.actor, &h.org_prn(), set).await.unwrap();
        let updated = h.svc.put_model(&h.actor, &h.org_prn(), input("m", cred)).await.unwrap();
        assert!(!updated.created);
        assert_eq!(updated.record.row.api_support, Some(ApiSupport::Responses));
        let listed = h.svc.list_models(&h.actor, &h.org_prn()).await.unwrap();
        assert_eq!(listed[0].row.api_support, Some(ApiSupport::Responses));
    }

    #[tokio::test]
    async fn an_update_without_api_support_that_moves_a_model_to_anthropic_keeps_the_stored_value() {
        let h = harness();
        let openai = openai_credential(&h).await;
        let anthropic = credential_in(&h, &h.org_prn(), "k").await;
        let set = input_with("m", openai, ApiSupportInput::Set(ApiSupport::Responses));
        h.svc.put_model(&h.actor, &h.org_prn(), set).await.unwrap();

        let moved = h.svc.put_model(&h.actor, &h.org_prn(), input("m", anthropic)).await.unwrap();
        assert!(!moved.created);
        assert_eq!(moved.record.row.api_support, Some(ApiSupport::Responses), "the stored value stays");
        assert_eq!(moved.record.api_support(), None, "an Anthropic model has no value");
        let listed = h.svc.list_models(&h.actor, &h.org_prn()).await.unwrap();
        assert_eq!(listed[0], moved.record);
    }

    #[tokio::test]
    async fn unset_stores_none() {
        let h = harness();
        let cred = openai_credential(&h).await;
        let set = input_with("m", cred, ApiSupportInput::Set(ApiSupport::Responses));
        h.svc.put_model(&h.actor, &h.org_prn(), set).await.unwrap();
        let unset = input_with("m", cred, ApiSupportInput::Unset);
        let updated = h.svc.put_model(&h.actor, &h.org_prn(), unset).await.unwrap().record;
        assert_eq!(updated.row.api_support, None);
        assert_eq!(h.svc.list_models(&h.actor, &h.org_prn()).await.unwrap()[0].row.api_support, None);
    }

    #[tokio::test]
    async fn a_set_value_on_an_anthropic_credential_is_model_field_invalid() {
        let h = harness();
        let cred = credential_in(&h, &h.org_prn(), "k").await;
        let commits = h.uow.commits();
        for value in [ApiSupport::ChatCompletions, ApiSupport::Responses, ApiSupport::Both] {
            let set = input_with("m", cred, ApiSupportInput::Set(value));
            assert_eq!(h.svc.put_model(&h.actor, &h.org_prn(), set).await, Err(TenancyError::ModelFieldInvalid { field: "api_support" }));
        }
        assert_eq!(h.uow.commits(), commits);
        assert!(h.svc.list_models(&h.actor, &h.org_prn()).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn unset_on_an_anthropic_credential_is_accepted() {
        let h = harness();
        let cred = credential_in(&h, &h.org_prn(), "k").await;
        let unset = input_with("m", cred, ApiSupportInput::Unset);
        let put = h.svc.put_model(&h.actor, &h.org_prn(), unset).await.unwrap().record;
        assert_eq!(put.row.api_support, None);
        assert_eq!(put.api_support(), None);
    }

    #[tokio::test]
    async fn the_audit_detail_carries_api_support() {
        let h = harness();
        let cred = openai_credential(&h).await;
        let last_detail = || h.audit.0.lock().unwrap().last().unwrap().detail.clone();
        let set = input_with("m", cred, ApiSupportInput::Set(ApiSupport::Responses));
        h.svc.put_model(&h.actor, &h.org_prn(), set).await.unwrap();
        assert_eq!(last_detail()["api_support"], "responses");
        let unset = input_with("m", cred, ApiSupportInput::Unset);
        h.svc.put_model(&h.actor, &h.org_prn(), unset).await.unwrap();
        assert_eq!(last_detail().get("api_support"), Some(&serde_json::Value::Null));
    }

    /// SMA-1124: the four inputs on each OpenAI-family provider.
    #[tokio::test]
    async fn ask_stream_usage_on_an_openai_family_credential() {
        let h = harness();
        for (n, cred) in openai_family(&h).await.into_iter().enumerate() {
            let put = |input: ModelInput| {
                let h = &h;
                async move {
                    let got = h.svc.put_model(&h.actor, &h.org_prn(), input).await.unwrap().record;
                    (got.row.ask_stream_usage, got.ask_stream_usage())
                }
            };
            let (absent, set) = (format!("absent-{n}"), format!("set-{n}"));
            assert_eq!(put(input(&absent, cred)).await, (false, false), "absent, create");
            assert_eq!(put(asking(&set, cred, true)).await, (true, true), "Some(true), create");
            assert_eq!(put(input(&set, cred)).await, (true, true), "absent, update keeps true");
            assert_eq!(put(asking(&set, cred, false)).await, (false, false), "Some(false), update");
            assert_eq!(put(input(&set, cred)).await, (false, false), "absent, update keeps false");
            assert_eq!(put(asking(&set, cred, true)).await, (true, true), "Some(true), update");
        }
    }

    #[tokio::test]
    async fn ask_stream_usage_on_an_anthropic_credential() {
        let h = harness();
        let cred = credential_in(&h, &h.org_prn(), "k").await;
        for (name, input) in [("absent", input("absent", cred)), ("off", asking("off", cred, false))] {
            let got = h.svc.put_model(&h.actor, &h.org_prn(), input).await.unwrap().record;
            assert_eq!((got.row.ask_stream_usage, got.ask_stream_usage()), (false, false), "{name}");
        }
        let commits = h.uow.commits();
        for name in ["new", "off"] {
            assert_eq!(
                h.svc.put_model(&h.actor, &h.org_prn(), asking(name, cred, true)).await,
                Err(TenancyError::ModelFieldInvalid { field: "ask_stream_usage" }),
                "{name}"
            );
        }
        assert_eq!(h.uow.commits(), commits, "nothing is written");
        let listed = h.svc.list_models(&h.actor, &h.org_prn()).await.unwrap();
        assert_eq!(
            listed.iter().map(|m| (m.row.name.as_str(), m.row.ask_stream_usage)).collect::<Vec<_>>(),
            [("absent", false), ("off", false)]
        );
    }

    #[tokio::test]
    async fn a_provider_change_hides_and_keeps_the_setting() {
        let h = harness();
        let openai = openai_credential(&h).await;
        let anthropic = credential_in(&h, &h.org_prn(), "k").await;
        h.svc.put_model(&h.actor, &h.org_prn(), asking("m", openai, true)).await.unwrap();

        let moved = h.svc.put_model(&h.actor, &h.org_prn(), input("m", anthropic)).await.unwrap().record;
        assert!(moved.row.ask_stream_usage, "the stored value stays");
        assert!(!moved.ask_stream_usage(), "an Anthropic model reads false");

        let back = h.svc.put_model(&h.actor, &h.org_prn(), input("m", openai)).await.unwrap().record;
        assert!(back.ask_stream_usage());
    }

    #[tokio::test]
    async fn the_audit_row_holds_the_ask_stream_usage_setting() {
        let h = harness();
        let cred = openai_credential(&h).await;
        let last_detail = || h.audit.0.lock().unwrap().last().unwrap().detail.clone();
        h.svc.put_model(&h.actor, &h.org_prn(), asking("m", cred, true)).await.unwrap();
        assert_eq!(last_detail()["ask_stream_usage"], serde_json::json!(true));
        h.svc.put_model(&h.actor, &h.org_prn(), asking("m", cred, false)).await.unwrap();
        assert_eq!(last_detail()["ask_stream_usage"], serde_json::json!(false));
    }

    #[tokio::test]
    async fn a_model_with_a_credential_of_another_scope_fails_with_scope_mismatch() {
        let h = harness();
        let org_cred = credential_in(&h, &h.org_prn(), "shared").await;
        h.authz.allow(Action::ManageModels, h.team.prn());
        assert_eq!(h.svc.put_model(&h.actor, h.team.prn(), input("m", org_cred)).await, Err(TenancyError::ModelCredentialScopeMismatch));
        assert!(h.svc.list_models(&h.actor, &h.org_prn()).await.unwrap().is_empty());
        h.authz.allow(Action::ReadModels, h.team.prn());
        assert!(h.svc.list_models(&h.actor, h.team.prn()).await.unwrap().is_empty());
        assert_eq!(h.uow.commits(), 1, "only the credential committed");
    }

    #[tokio::test]
    async fn an_unknown_credential_is_not_found() {
        let h = harness();
        assert_eq!(
            h.svc.put_model(&h.actor, &h.org_prn(), input("m", Uuid::from_u128(77))).await,
            Err(TenancyError::ModelCredentialNotFound)
        );
    }

    #[tokio::test]
    async fn a_bad_price_fails_with_model_field_invalid_and_names_the_field() {
        let h = harness();
        let cred = credential_in(&h, &h.org_prn(), "k").await;
        for (field, set) in [
            ("prices.input", (|p: &mut PriceInput| p.input = Some("-1".into())) as fn(&mut PriceInput)),
            ("prices.output", |p| p.output = Some("1e3".into())),
            ("prices.cache_read", |p| p.cache_read = Some("1.1234567".into())),
            ("prices.cache_write", |p| p.cache_write = Some("".into())),
        ] {
            let mut i = input("m", cred);
            set(&mut i.prices);
            assert_eq!(h.svc.put_model(&h.actor, &h.org_prn(), i).await, Err(TenancyError::ModelFieldInvalid { field }));
        }
        assert!(h.svc.list_models(&h.actor, &h.org_prn()).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_model_named_scripted_is_refused() {
        let h = harness();
        let cred = credential_in(&h, &h.org_prn(), "k").await;
        assert_eq!(h.svc.put_model(&h.actor, &h.org_prn(), input("scripted", cred)).await, Err(TenancyError::ModelNameInvalid));
        assert_eq!(h.svc.put_model(&h.actor, &h.org_prn(), input("-x", cred)).await, Err(TenancyError::ModelNameInvalid));
    }

    #[tokio::test]
    async fn a_bad_vendor_model_is_refused() {
        let h = harness();
        let cred = credential_in(&h, &h.org_prn(), "k").await;
        let mut i = input("m", cred);
        i.vendor_model = "a b".to_owned();
        assert_eq!(h.svc.put_model(&h.actor, &h.org_prn(), i).await, Err(TenancyError::ModelFieldInvalid { field: "vendor_model" }));
    }

    #[tokio::test]
    async fn the_201st_model_is_refused() {
        let h = harness();
        let cred = credential_in(&h, &h.org_prn(), "k").await;
        for n in 0..200 {
            h.svc.put_model(&h.actor, &h.org_prn(), input(&format!("m{n}"), cred)).await.unwrap();
        }
        assert_eq!(h.svc.put_model(&h.actor, &h.org_prn(), input("m200", cred)).await, Err(TenancyError::ModelLimitExceeded));
        // An update of an existing name is not a new model.
        assert!(!h.svc.put_model(&h.actor, &h.org_prn(), input("m0", cred)).await.unwrap().created);
    }

    #[tokio::test]
    async fn max_output_128001_is_refused() {
        let h = harness();
        let cred = credential_in(&h, &h.org_prn(), "k").await;
        let mut i = input("m", cred);
        i.max_output_tokens = 128_001;
        i.context_window_tokens = 200_000;
        assert_eq!(h.svc.put_model(&h.actor, &h.org_prn(), i).await, Err(TenancyError::ModelFieldInvalid { field: "max_output_tokens" }));
        let mut i = input("m", cred);
        i.max_output_tokens = 100;
        i.context_window_tokens = 101;
        assert_eq!(
            h.svc.put_model(&h.actor, &h.org_prn(), i).await,
            Err(TenancyError::ModelFieldInvalid { field: "context_window_tokens" })
        );
    }

    #[tokio::test]
    async fn an_absent_price_stays_absent_and_zero_stays_zero() {
        let h = harness();
        let cred = credential_in(&h, &h.org_prn(), "k").await;
        let mut i = input("m", cred);
        i.prices.input = Some("0".into());
        i.prices.output = Some("15.500".into());
        let row = h.svc.put_model(&h.actor, &h.org_prn(), i).await.unwrap().record.row;
        assert_eq!(row.prices.input.as_ref().map(Decimal::as_str), Some("0"));
        assert_eq!(row.prices.output.as_ref().map(Decimal::as_str), Some("15.5"));
        assert_eq!(row.prices.cache_read, None);
        assert_eq!(row.prices.cache_write, None);
        let listed = h.svc.list_models(&h.actor, &h.org_prn()).await.unwrap();
        assert_eq!(listed[0].row.prices, row.prices);
    }

    #[tokio::test]
    async fn a_project_admin_can_put_a_model_in_its_project() {
        let h = harness();
        h.authz.allow(Action::ManageModels, h.project.prn());
        let cred = h
            .svc
            .put_credential(
                &h.actor,
                h.project.prn(),
                None,
                "pk",
                ModelProvider::Anthropic,
                None,
                RecordState::Active,
                Some(SecretInput::Value(Zeroizing::new(SECRET.to_owned()))),
            )
            .await
            .unwrap()
            .record
            .id;
        let got = h.svc.put_model(&h.actor, h.project.prn(), input("pm", cred)).await.unwrap();
        assert!(got.created);
        assert_eq!(got.record.row.owner, OwnerScope::Project(h.project.uuid()));
        assert_eq!(h.audit.0.lock().unwrap().last().unwrap().resource_prn.as_deref(), Some(h.project.canonical().as_str()));
    }

    #[tokio::test]
    async fn a_put_model_writes_one_audit_entry_and_one_event() {
        let h = harness();
        let cred = credential_in(&h, &h.org_prn(), "k").await;
        let commits = h.uow.commits();
        let audit_before = h.audit.0.lock().unwrap().len();
        let events_before = h.outbox.0.lock().unwrap().len();
        let mut i = input("m", cred);
        i.prices.input = Some("3".into());
        h.svc.put_model(&h.actor, &h.org_prn(), i).await.unwrap();
        assert_eq!(h.uow.commits(), commits + 1);
        let audit = h.audit.0.lock().unwrap().clone();
        assert_eq!(audit.len(), audit_before + 1);
        let entry = audit.last().unwrap();
        assert_eq!(entry.action, "PutModel");
        assert_eq!(entry.detail["name"], "m");
        assert_eq!(entry.detail["vendor_model"], "claude-sonnet-4-5");
        assert_eq!(entry.detail["state"], "active");
        assert_eq!(entry.detail["credential_id"], cred.to_string());
        assert_eq!(entry.detail["prices"]["input"], "3");
        assert_eq!(entry.detail["prices"]["output"], serde_json::Value::Null);
        assert!(!entry.detail.to_string().contains("TOPSECRET"));
        let events = h.outbox.0.lock().unwrap().clone();
        assert_eq!(events.len(), events_before + 1);
        let ev = events.last().unwrap();
        assert_eq!(ev.event_type, EventType::ModelsChanged);
        assert_eq!(ev.correlation_id, entry.correlation_id);
    }

    #[tokio::test]
    async fn the_same_exact_name_updates_and_another_case_is_a_new_model() {
        let h = harness();
        let cred = credential_in(&h, &h.org_prn(), "k").await;
        let first = h.svc.put_model(&h.actor, &h.org_prn(), input("Mod", cred)).await.unwrap();
        assert!(first.created);
        let mut i = input("Mod", cred);
        i.vendor_model = "other".to_owned();
        let second = h.svc.put_model(&h.actor, &h.org_prn(), i).await.unwrap();
        assert!(!second.created);
        assert_eq!(second.record.row.id, first.record.row.id);
        assert_eq!(second.record.row.created_at, first.record.row.created_at);
        assert!(h.svc.put_model(&h.actor, &h.org_prn(), input("mod", cred)).await.unwrap().created);
        assert_eq!(h.svc.list_models(&h.actor, &h.org_prn()).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn delete_removes_the_model_and_an_absent_name_writes_nothing() {
        let h = harness();
        let cred = credential_in(&h, &h.org_prn(), "k").await;
        assert_eq!(h.svc.delete_model(&h.actor, &h.org_prn(), "m").await, Ok(false));
        h.svc.put_model(&h.actor, &h.org_prn(), input("m", cred)).await.unwrap();
        let commits = h.uow.commits();
        assert_eq!(h.svc.delete_model(&h.actor, &h.org_prn(), "m").await, Ok(true));
        assert_eq!(h.uow.commits(), commits + 1);
        assert_eq!(h.audit.0.lock().unwrap().last().unwrap().action, "DeleteModel");
        assert!(h.svc.list_models(&h.actor, &h.org_prn()).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn org_b_cannot_change_or_delete_a_model_of_org_a() {
        let h = harness();
        let cred_a = credential_in(&h, &h.org_prn(), "k").await;
        let a = h.svc.put_model(&h.actor, &h.org_prn(), input("shared", cred_a)).await.unwrap().record.row;
        h.authz.allow(Action::ManageModels, h.org_b.prn());
        h.authz.allow(Action::ReadModels, h.org_b.prn());
        // Org B names the credential of org A: not found.
        assert_eq!(h.svc.put_model(&h.actor, h.org_b.prn(), input("shared", cred_a)).await, Err(TenancyError::ModelCredentialNotFound));
        // Org B has no model of that name: nothing to delete.
        assert_eq!(h.svc.delete_model(&h.actor, h.org_b.prn(), "shared").await, Ok(false));
        // A forged team PRN that carries org B and a team of org A resolves against storage.
        let forged = TeamId::from_parts(h.org_b.uuid(), h.team.uuid());
        assert_eq!(h.svc.delete_model(&h.actor, forged.prn(), "shared").await, Err(FORGED));
        let still = h.svc.list_models(&h.actor, &h.org_prn()).await.unwrap();
        assert_eq!(still.into_iter().map(|v| v.row).collect::<Vec<_>>(), vec![a]);
        assert!(h.svc.list_models(&h.actor, h.org_b.prn()).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_caller_without_the_grant_is_refused() {
        let h = harness();
        let cred = credential_in(&h, &h.org_prn(), "k").await;
        let other = Prn::build("iam", "", None, "principal", Uuid::from_u128(11)).unwrap();
        // The team has no grant: the fake allows by (action, resource) only.
        assert_eq!(h.svc.put_model(&other, h.team.prn(), input("m", cred)).await, Err(TenancyError::Forbidden));
        assert_eq!(h.svc.delete_model(&other, h.team.prn(), "m").await, Err(TenancyError::Forbidden));
        assert_eq!(h.svc.list_models(&other, h.team.prn()).await, Err(TenancyError::Forbidden));
    }

    #[tokio::test]
    async fn an_org_or_project_model_with_a_team_credential_is_a_scope_mismatch() {
        let h = harness();
        h.authz.allow(Action::ManageModels, h.team.prn());
        h.authz.allow(Action::ManageModels, h.project.prn());
        let team_cred = credential_in(&h, h.team.prn(), "tk").await;
        assert_eq!(h.svc.put_model(&h.actor, &h.org_prn(), input("m", team_cred)).await, Err(TenancyError::ModelCredentialScopeMismatch));
        assert_eq!(h.svc.put_model(&h.actor, h.project.prn(), input("m", team_cred)).await, Err(TenancyError::ModelCredentialScopeMismatch));
        assert!(h.svc.list_models(&h.actor, &h.org_prn()).await.unwrap().is_empty());
        h.authz.allow(Action::ReadModels, h.project.prn());
        assert!(h.svc.list_models(&h.actor, h.project.prn()).await.unwrap().is_empty());
    }

    /// Delegates to the in-memory repository, and rewrites the org of the rows that `models_in`
    /// returns: a repository defect that the A2 guard in the service must catch.
    struct WrongOrgModels(InMemoryModelRegistry);

    #[async_trait]
    impl ModelRegistryRepository for WrongOrgModels {
        async fn lock_org(&self, tx: &dyn Transaction, org: Uuid) -> Result<(), RepositoryError> {
            self.0.lock_org(tx, org).await
        }
        async fn credentials_in(&self, tx: &dyn Transaction, org: Uuid, owner: OwnerScope) -> Result<Vec<CredentialRow>, RepositoryError> {
            self.0.credentials_in(tx, org, owner).await
        }
        async fn credentials(&self, org: Uuid, owner: OwnerScope) -> Result<Vec<CredentialRow>, RepositoryError> {
            self.0.credentials(org, owner).await
        }
        async fn credential_by_id_in(&self, tx: &dyn Transaction, org: Uuid, id: Uuid) -> Result<Option<CredentialRow>, RepositoryError> {
            self.0.credential_by_id_in(tx, org, id).await
        }
        async fn upsert_credential_in(&self, tx: &dyn Transaction, row: &CredentialRow) -> Result<(), RepositoryError> {
            self.0.upsert_credential_in(tx, row).await
        }
        async fn delete_credential_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<bool, RepositoryError> {
            self.0.delete_credential_in(tx, id).await
        }
        async fn reseal_candidates(&self, header: &[u8; 9], after: Option<Uuid>, limit: u32) -> Result<Vec<CredentialRow>, RepositoryError> {
            self.0.reseal_candidates(header, after, limit).await
        }
        async fn models_in(&self, tx: &dyn Transaction, org: Uuid, owner: OwnerScope) -> Result<Vec<ModelRow>, RepositoryError> {
            let mut rows = self.0.models_in(tx, org, owner).await?;
            for r in &mut rows {
                r.org = Uuid::from_u128(999);
            }
            Ok(rows)
        }
        async fn models(&self, org: Uuid, owner: OwnerScope) -> Result<Vec<ModelView>, RepositoryError> {
            self.0.models(org, owner).await
        }
        async fn models_using_credential_in(&self, tx: &dyn Transaction, credential_id: Uuid) -> Result<Vec<String>, RepositoryError> {
            self.0.models_using_credential_in(tx, credential_id).await
        }
        async fn model_by_id(&self, id: Uuid) -> Result<Option<ModelRow>, RepositoryError> {
            self.0.model_by_id(id).await
        }
        async fn model_by_id_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<Option<ModelRow>, RepositoryError> {
            self.0.model_by_id_in(tx, id).await
        }
        async fn upsert_model_in(&self, tx: &dyn Transaction, row: &ModelRow) -> Result<(), RepositoryError> {
            self.0.upsert_model_in(tx, row).await
        }
        async fn delete_model_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<bool, RepositoryError> {
            self.0.delete_model_in(tx, id).await
        }
        async fn grants_of_model_in(&self, tx: &dyn Transaction, model_id: Uuid) -> Result<Vec<GrantRow>, RepositoryError> {
            self.0.grants_of_model_in(tx, model_id).await
        }
        async fn grants_with_models(&self, filter: GrantFilter) -> Result<(Vec<GrantRow>, Vec<GrantedModelRow>), RepositoryError> {
            self.0.grants_with_models(filter).await
        }
        async fn grant_count_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<usize, RepositoryError> {
            self.0.grant_count_in(tx, org).await
        }
        async fn insert_grant_in(&self, tx: &dyn Transaction, row: &GrantRow) -> Result<bool, RepositoryError> {
            self.0.insert_grant_in(tx, row).await
        }
        async fn delete_grant_in(&self, tx: &dyn Transaction, model_id: Uuid, grantee: Grantee) -> Result<bool, RepositoryError> {
            self.0.delete_grant_in(tx, model_id, grantee).await
        }
        async fn route_set(&self, org: Uuid) -> Result<(RouteSet, HashMap<Uuid, Vec<u8>>), RepositoryError> {
            self.0.route_set(org).await
        }
        async fn scope_route_set(&self, org: Uuid, caller: CallerScope, blobs: SealedBlobs) -> Result<(RouteSet, HashMap<Uuid, Vec<u8>>), RepositoryError> {
            self.0.scope_route_set(org, caller, blobs).await
        }
        async fn route_credential(&self, org: Uuid, owner: OwnerScope, id: Uuid) -> Result<Option<(RouteCredential, Option<Vec<u8>>)>, RepositoryError> {
            self.0.route_credential(org, owner, id).await
        }
    }

    #[tokio::test]
    async fn a_row_of_another_org_from_the_repository_is_refused_on_update_and_delete() {
        let h = harness_with(|repo| Arc::new(WrongOrgModels(repo)));
        let cred = credential_in(&h, &h.org_prn(), "k").await;
        h.svc.put_model(&h.actor, &h.org_prn(), input("m", cred)).await.unwrap();
        let commits = h.uow.commits();
        let audit = h.audit.0.lock().unwrap().len();
        assert_eq!(h.svc.put_model(&h.actor, &h.org_prn(), input("m", cred)).await, Err(TenancyError::Internal));
        assert_eq!(h.svc.delete_model(&h.actor, &h.org_prn(), "m").await, Err(TenancyError::Internal));
        assert_eq!(h.uow.commits(), commits);
        assert_eq!(h.audit.0.lock().unwrap().len(), audit);
        assert_eq!(h.svc.list_models(&h.actor, &h.org_prn()).await.unwrap().len(), 1, "the model is not deleted");
    }
}
