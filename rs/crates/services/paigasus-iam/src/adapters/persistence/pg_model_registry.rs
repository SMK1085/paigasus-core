// SPDX-License-Identifier: Apache-2.0

//! Postgres-backed `ModelRegistryRepository` (SeaORM). It stores the credentials, models and
//! grants of an organization.
//!
//! `lock_org` takes `pg_advisory_xact_lock` on the organization. A writer calls it first, then
//! reads the rows with `FOR UPDATE`. Two concurrent writers then run one after the other, so
//! both cannot pass a count limit.
//!
//! The four price columns of `model` are `numeric(18,6)`. SeaORM has no decimal feature here.
//! A read casts them with `::text` and drops the trailing zeros, so `0.075000` reads as
//! `"0.075"`. A write casts them with `::numeric`. The `model` statements are therefore raw SQL
//! and the entity of `model` is not used to load a row.

use super::entities::{model_credential as cred, model_grant as grant};
use super::map_err;
use super::uow::recover_txn;
use async_trait::async_trait;
use paigasus_iam_core::model_registry::{
    ApiSupport, CallerScope, CredentialRow, Decimal, GrantFilter, GrantRow, GrantedModelRow, Grantee, ModelProvider, ModelRegistryRepository, ModelRow, ModelView, OwnerScope, Prices, RecordState,
    RouteCredential, RouteGrant, RouteModel, RouteSet, ScopeNames, SealedBlobs, SourceKind, parse_price,
};
use paigasus_iam_core::{RepositoryError, Transaction};
use sea_orm::sea_query::{Expr, OnConflict};
use sea_orm::{
    AccessMode, ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, EntityTrait, IsolationLevel, PaginatorTrait, QueryFilter, QueryOrder, QueryResult,
    QuerySelect, Statement, TransactionTrait, Value,
};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// Cheap to clone: `DatabaseConnection` is an `Arc`-backed pool handle.
#[derive(Clone)]
pub struct PgModelRegistryRepository {
    db: DatabaseConnection,
}

impl PgModelRegistryRepository {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        PgModelRegistryRepository { db }
    }
}

fn corrupt(what: &str) -> RepositoryError {
    RepositoryError::Backend(Box::new(std::io::Error::other(format!("stored model registry row is not valid: {what}"))))
}

/// The `(team_id, project_id)` columns of an owner scope.
fn owner_cols(owner: OwnerScope) -> (Option<Uuid>, Option<Uuid>) {
    match owner {
        OwnerScope::Org => (None, None),
        OwnerScope::Team(t) => (Some(t), None),
        OwnerScope::Project(p) => (None, Some(p)),
    }
}

fn owner_of(team: Option<Uuid>, project: Option<Uuid>) -> Result<OwnerScope, RepositoryError> {
    match (team, project) {
        (None, None) => Ok(OwnerScope::Org),
        (Some(t), None) => Ok(OwnerScope::Team(t)),
        (None, Some(p)) => Ok(OwnerScope::Project(p)),
        (Some(_), Some(_)) => Err(corrupt("two owners")),
    }
}

fn grantee_cols(g: Grantee) -> (Option<Uuid>, Option<Uuid>) {
    match g {
        Grantee::Team(t) => (Some(t), None),
        Grantee::Project(p) => (None, Some(p)),
    }
}

fn grantee_of(team: Option<Uuid>, project: Option<Uuid>) -> Result<Grantee, RepositoryError> {
    match (team, project) {
        (Some(t), None) => Ok(Grantee::Team(t)),
        (None, Some(p)) => Ok(Grantee::Project(p)),
        _ => Err(corrupt("grantee")),
    }
}

fn owner_filter(org: Uuid, owner: OwnerScope) -> sea_orm::Condition {
    use sea_orm::Condition;
    let (team, project) = owner_cols(owner);
    let c = Condition::all().add(cred::Column::OrgId.eq(org));
    let c = match team {
        Some(t) => c.add(cred::Column::TeamId.eq(t)),
        None => c.add(cred::Column::TeamId.is_null()),
    };
    match project {
        Some(p) => c.add(cred::Column::ProjectId.eq(p)),
        None => c.add(cred::Column::ProjectId.is_null()),
    }
}

fn to_credential(m: cred::Model) -> Result<CredentialRow, RepositoryError> {
    Ok(CredentialRow {
        id: m.id,
        org: m.org_id,
        owner: owner_of(m.team_id, m.project_id)?,
        name: m.name,
        provider: ModelProvider::parse(&m.provider).ok_or_else(|| corrupt("provider"))?,
        base_url: m.base_url,
        state: RecordState::parse(&m.state).ok_or_else(|| corrupt("credential state"))?,
        source_kind: SourceKind::parse(&m.source_kind).ok_or_else(|| corrupt("source kind"))?,
        sealed: m.sealed_secret,
        secret_hint: m.secret_hint,
        generation: m.generation,
        created_at: m.created_at,
        updated_at: m.updated_at,
        created_by: m.created_by,
        updated_by: m.updated_by,
    })
}

fn to_grant(m: grant::Model) -> Result<GrantRow, RepositoryError> {
    Ok(GrantRow {
        id: m.id,
        org: m.org_id,
        model_id: m.model_id,
        grantee: grantee_of(m.team_id, m.project_id)?,
        created_at: m.created_at,
        created_by: m.created_by,
    })
}

/// The `WHERE` condition of a grant filter, and its values. `g` is the grant, `m` its model.
fn grant_filter_sql(filter: GrantFilter) -> (&'static str, Vec<Value>) {
    match filter {
        GrantFilter::Model(id) => ("g.model_id = $1", vec![id.into()]),
        GrantFilter::Grantee(Grantee::Team(t)) => ("g.team_id = $1", vec![t.into()]),
        GrantFilter::Grantee(Grantee::Project(p)) => ("g.project_id = $1", vec![p.into()]),
        GrantFilter::Owner { org, owner } => (
            "m.org_id = $1 AND m.team_id IS NOT DISTINCT FROM $2::uuid AND m.project_id IS NOT DISTINCT FROM $3::uuid",
            models_by_owner_values(org, owner),
        ),
    }
}

/// The grant of one row of `grants_with_models`.
fn to_joined_grant(r: &QueryResult) -> Result<GrantRow, RepositoryError> {
    Ok(GrantRow {
        id: r.try_get("", "id").map_err(map_err)?,
        org: r.try_get("", "org_id").map_err(map_err)?,
        model_id: r.try_get("", "model_id").map_err(map_err)?,
        grantee: grantee_of(r.try_get("", "team_id").map_err(map_err)?, r.try_get("", "project_id").map_err(map_err)?)?,
        created_at: r.try_get("", "created_at").map_err(map_err)?,
        created_by: r.try_get("", "created_by").map_err(map_err)?,
    })
}

/// The model of one row of `grants_with_models`.
fn to_granted_model(r: &QueryResult, id: Uuid) -> Result<GrantedModelRow, RepositoryError> {
    let provider: String = r.try_get("", "provider").map_err(map_err)?;
    let state: String = r.try_get("", "state").map_err(map_err)?;
    let credential_state: String = r.try_get("", "credential_state").map_err(map_err)?;
    Ok(GrantedModelRow {
        id,
        org: r.try_get("", "model_org_id").map_err(map_err)?,
        owner: owner_of(r.try_get("", "model_team_id").map_err(map_err)?, r.try_get("", "model_project_id").map_err(map_err)?)?,
        name: r.try_get("", "name").map_err(map_err)?,
        provider: ModelProvider::parse(&provider).ok_or_else(|| corrupt("provider"))?,
        state: RecordState::parse(&state).ok_or_else(|| corrupt("model state"))?,
        credential_state: RecordState::parse(&credential_state).ok_or_else(|| corrupt("credential state"))?,
    })
}

/// The columns of a model read. The prices come as text with no trailing zero.
const MODEL_COLS: &str = "m.id, m.org_id, m.team_id, m.project_id, m.name, m.credential_id, m.vendor_model, m.state, \
     m.max_output_tokens, m.context_window_tokens, m.api_support, m.ask_stream_usage, \
     trim_scale(m.price_input)::text AS price_input, trim_scale(m.price_output)::text AS price_output, \
     trim_scale(m.price_cache_read)::text AS price_cache_read, trim_scale(m.price_cache_write)::text AS price_cache_write, \
     m.created_at, m.updated_at, m.created_by, m.updated_by";

fn price(r: &QueryResult, col: &str) -> Result<Option<Decimal>, RepositoryError> {
    let text: Option<String> = r.try_get("", col).map_err(map_err)?;
    text.map(|t| parse_price(&t).map_err(|_| corrupt("price"))).transpose()
}

fn to_model(r: &QueryResult) -> Result<ModelRow, RepositoryError> {
    let max_out: i32 = r.try_get("", "max_output_tokens").map_err(map_err)?;
    let ctx: i32 = r.try_get("", "context_window_tokens").map_err(map_err)?;
    let state: String = r.try_get("", "state").map_err(map_err)?;
    let api_support: Option<String> = r.try_get("", "api_support").map_err(map_err)?;
    Ok(ModelRow {
        id: r.try_get("", "id").map_err(map_err)?,
        org: r.try_get("", "org_id").map_err(map_err)?,
        owner: owner_of(r.try_get("", "team_id").map_err(map_err)?, r.try_get("", "project_id").map_err(map_err)?)?,
        name: r.try_get("", "name").map_err(map_err)?,
        credential_id: r.try_get("", "credential_id").map_err(map_err)?,
        vendor_model: r.try_get("", "vendor_model").map_err(map_err)?,
        state: RecordState::parse(&state).ok_or_else(|| corrupt("model state"))?,
        max_output_tokens: u32::try_from(max_out).map_err(|_| corrupt("max_output_tokens"))?,
        context_window_tokens: u32::try_from(ctx).map_err(|_| corrupt("context_window_tokens"))?,
        prices: Prices {
            input: price(r, "price_input")?,
            output: price(r, "price_output")?,
            cache_read: price(r, "price_cache_read")?,
            cache_write: price(r, "price_cache_write")?,
        },
        api_support: api_support.map(|s| ApiSupport::parse(&s).ok_or_else(|| corrupt("api_support"))).transpose()?,
        ask_stream_usage: r.try_get("", "ask_stream_usage").map_err(map_err)?,
        created_at: r.try_get("", "created_at").map_err(map_err)?,
        updated_at: r.try_get("", "updated_at").map_err(map_err)?,
        created_by: r.try_get("", "created_by").map_err(map_err)?,
        updated_by: r.try_get("", "updated_by").map_err(map_err)?,
    })
}

/// The model and the provider of one row of `models`.
fn to_model_view(r: &QueryResult) -> Result<ModelView, RepositoryError> {
    let provider: String = r.try_get("", "provider").map_err(map_err)?;
    Ok(ModelView {
        row: to_model(r)?,
        provider: ModelProvider::parse(&provider).ok_or_else(|| corrupt("provider"))?,
    })
}

/// The sealed blob of each credential, by credential id.
type Blobs = HashMap<Uuid, Vec<u8>>;

/// The router form of credential rows, and the blob of each active credential that has one.
fn route_credentials(rows: Vec<cred::Model>) -> Result<(Vec<RouteCredential>, Blobs), RepositoryError> {
    let mut credentials = Vec::with_capacity(rows.len());
    let mut blobs = HashMap::new();
    for row in rows {
        let c = to_credential(row)?;
        if c.state == RecordState::Active
            && let Some(blob) = c.sealed
        {
            blobs.insert(c.id, blob);
        }
        credentials.push(RouteCredential {
            id: c.id,
            owner: c.owner,
            provider: c.provider,
            base_url: c.base_url,
            state: c.state,
            generation: c.generation,
        });
    }
    Ok((credentials, blobs))
}

/// The router form of a model row.
fn route_model(r: &QueryResult) -> Result<RouteModel, RepositoryError> {
    let m = to_model(r)?;
    Ok(RouteModel {
        id: m.id,
        owner: m.owner,
        name: m.name,
        vendor_model: m.vendor_model,
        credential_id: m.credential_id,
        state: m.state,
        max_output_tokens: m.max_output_tokens,
        context_window_tokens: m.context_window_tokens,
        prices: m.prices,
        api_support: m.api_support,
        ask_stream_usage: m.ask_stream_usage,
        created_at: m.created_at,
    })
}

/// One read-only snapshot, so that a concurrent write cannot give a skewed set.
async fn read_snapshot(db: &DatabaseConnection) -> Result<DatabaseTransaction, RepositoryError> {
    db.begin_with_config(Some(IsolationLevel::RepeatableRead), Some(AccessMode::ReadOnly)).await.map_err(map_err)
}

/// The liveness read of a caller scope. It gives one row when the scope is in organization `$1`
/// and neither the scope nor a parent is archived. A project row holds the parent team.
fn live_caller(org: Uuid, caller: CallerScope) -> Statement {
    let (sql, values) = live_caller_query(org, caller);
    stmt(sql.to_string(), values)
}

/// The text and the values of [`live_caller`]: `$1` is the organization, and `$2` is the team or
/// the project.
fn live_caller_query(org: Uuid, caller: CallerScope) -> (&'static str, Vec<Value>) {
    match caller {
        CallerScope::Org => (r#"SELECT o.id FROM "organization" o WHERE o.id = $1 AND o.status <> 'archived'"#, vec![org.into()]),
        CallerScope::Team(t) => (
            r#"SELECT t.id AS team_id, t.name AS team_name FROM "team" t JOIN "organization" o ON o.id = t.org_id
               WHERE t.org_id = $1 AND t.id = $2 AND t.status <> 'archived' AND o.status <> 'archived'"#,
            vec![org.into(), t.into()],
        ),
        CallerScope::Project(p) => (
            r#"SELECT p.team_id, t.name AS team_name, p.name AS project_name FROM "project" p JOIN "team" t ON t.id = p.team_id JOIN "organization" o ON o.id = p.org_id
               WHERE p.org_id = $1 AND p.id = $2 AND p.status <> 'archived' AND t.status <> 'archived' AND o.status <> 'archived'"#,
            vec![org.into(), p.into()],
        ),
    }
}

/// The models that `caller` needs, by owner (spec section 5.2). `team` is the parent team of a
/// project caller. An org or parent team model is in the result only with a grant to the caller.
fn scope_models(org: Uuid, caller: CallerScope, team: Option<Uuid>) -> Statement {
    let cols = MODEL_COLS.replace("m.", "r.");
    let granted = |col: &str| format!("EXISTS (SELECT 1 FROM model_grant g WHERE g.org_id = $1 AND g.model_id = r.id AND g.{col} = $2)");
    let (owned, values): (String, Vec<Value>) = match caller {
        CallerScope::Org => ("r.team_id IS NULL AND r.project_id IS NULL".to_string(), vec![org.into()]),
        CallerScope::Team(t) => (
            format!("(r.team_id IS NULL AND r.project_id IS NULL AND {}) OR r.team_id = $2", granted("team_id")),
            vec![org.into(), t.into()],
        ),
        CallerScope::Project(p) => (
            format!("(r.project_id IS NULL AND (r.team_id IS NULL OR r.team_id = $3) AND {}) OR r.project_id = $2", granted("project_id")),
            vec![org.into(), p.into(), team.into()],
        ),
    };
    stmt(format!("SELECT {cols} FROM model r WHERE r.org_id = $1 AND ({owned}) ORDER BY r.name, r.id"), values)
}

/// The columns of a `model_credential` read, with `sealed` as the expression of the blob.
fn credential_cols(sealed: &str) -> String {
    format!(
        "id, org_id, team_id, project_id, name, name_key, provider, base_url, state, source_kind, {sealed}, \
         source_ref, secret_hint, generation, created_at, updated_at, created_by, updated_by"
    )
}

/// The credential `id` that `owner` itself owns, when the owner scope is live.
fn owned_credential(org: Uuid, owner: OwnerScope, id: Uuid) -> Statement {
    let (caller, owned) = match owner {
        OwnerScope::Org => (CallerScope::Org, "team_id IS NULL AND project_id IS NULL"),
        OwnerScope::Team(t) => (CallerScope::Team(t), "team_id = $2 AND project_id IS NULL"),
        OwnerScope::Project(p) => (CallerScope::Project(p), "project_id = $2 AND team_id IS NULL"),
    };
    let (live, mut values) = live_caller_query(org, caller);
    values.push(id.into());
    let id_at = values.len();
    stmt(
        format!(
            "SELECT {} FROM model_credential WHERE org_id = $1 AND id = ${id_at} AND {owned} AND EXISTS ({live})",
            credential_cols("sealed_secret")
        ),
        values,
    )
}

/// The credentials `ids` of organization `org`. With `Omit` the statement does not read the
/// blob column.
fn scope_credentials(org: Uuid, ids: Vec<Uuid>, blobs: SealedBlobs) -> Statement {
    let sealed = match blobs {
        SealedBlobs::Include => "sealed_secret",
        SealedBlobs::Omit => "NULL::bytea AS sealed_secret",
    };
    stmt(
        format!("SELECT {} FROM model_credential WHERE org_id = $1 AND id = ANY($2::uuid[]) ORDER BY id", credential_cols(sealed)),
        vec![org.into(), ids.into()],
    )
}

fn stmt(sql: String, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, sql, values)
}

/// The `WHERE` condition of the models that one scope owns. `m` is the model.
const MODELS_BY_OWNER: &str = "m.org_id = $1 AND m.team_id IS NOT DISTINCT FROM $2::uuid AND m.project_id IS NOT DISTINCT FROM $3::uuid";

/// The locked read of a writer.
fn models_by_owner_in_sql() -> String {
    format!("SELECT {MODEL_COLS} FROM model m WHERE {MODELS_BY_OWNER} ORDER BY m.name FOR UPDATE")
}

/// The list read. It joins the credential of each model for the provider.
fn model_views_by_owner_sql() -> String {
    format!("SELECT {MODEL_COLS}, c.provider FROM model m JOIN model_credential c ON c.id = m.credential_id WHERE {MODELS_BY_OWNER} ORDER BY m.name")
}

fn models_by_owner_values(org: Uuid, owner: OwnerScope) -> Vec<Value> {
    let (team, project) = owner_cols(owner);
    vec![org.into(), team.into(), project.into()]
}

#[async_trait]
impl ModelRegistryRepository for PgModelRegistryRepository {
    async fn lock_org(&self, tx: &dyn Transaction, org: Uuid) -> Result<(), RepositoryError> {
        let txn = recover_txn(tx)?;
        txn.execute_raw(stmt(
            "SELECT pg_advisory_xact_lock(hashtextextended('model_registry:' || $1::text, 0))".to_string(),
            vec![org.to_string().into()],
        ))
        .await
        .map_err(map_err)?;
        Ok(())
    }

    async fn credentials_in(&self, tx: &dyn Transaction, org: Uuid, owner: OwnerScope) -> Result<Vec<CredentialRow>, RepositoryError> {
        let txn = recover_txn(tx)?;
        let found = cred::Entity::find()
            .filter(owner_filter(org, owner))
            .order_by_asc(cred::Column::NameKey)
            .lock_exclusive()
            .all(txn)
            .await
            .map_err(map_err)?;
        found.into_iter().map(to_credential).collect()
    }

    async fn credentials(&self, org: Uuid, owner: OwnerScope) -> Result<Vec<CredentialRow>, RepositoryError> {
        let found = cred::Entity::find()
            .filter(owner_filter(org, owner))
            .order_by_asc(cred::Column::NameKey)
            .all(&self.db)
            .await
            .map_err(map_err)?;
        found.into_iter().map(to_credential).collect()
    }

    async fn credential_by_id_in(&self, tx: &dyn Transaction, org: Uuid, id: Uuid) -> Result<Option<CredentialRow>, RepositoryError> {
        let txn = recover_txn(tx)?;
        let found = cred::Entity::find_by_id(id).filter(cred::Column::OrgId.eq(org)).lock_exclusive().one(txn).await.map_err(map_err)?;
        found.map(to_credential).transpose()
    }

    async fn upsert_credential_in(&self, tx: &dyn Transaction, row: &CredentialRow) -> Result<(), RepositoryError> {
        let txn = recover_txn(tx)?;
        let (team, project) = owner_cols(row.owner);
        let active = cred::ActiveModel {
            id: Set(row.id),
            org_id: Set(row.org),
            team_id: Set(team),
            project_id: Set(project),
            name: Set(row.name.clone()),
            name_key: Set(row.name.to_ascii_lowercase()),
            provider: Set(row.provider.as_str().to_string()),
            base_url: Set(row.base_url.clone()),
            state: Set(row.state.as_str().to_string()),
            source_kind: Set(row.source_kind.as_str().to_string()),
            sealed_secret: Set(row.sealed.clone()),
            source_ref: Set(None),
            secret_hint: Set(row.secret_hint.clone()),
            generation: Set(row.generation),
            created_at: Set(row.created_at),
            updated_at: Set(row.updated_at),
            created_by: Set(row.created_by.clone()),
            updated_by: Set(row.updated_by.clone()),
        };
        // The org, the owner and the creation stamp are not in the update list.
        cred::Entity::insert(active)
            .on_conflict(
                OnConflict::column(cred::Column::Id)
                    .update_columns([
                        cred::Column::Name,
                        cred::Column::NameKey,
                        cred::Column::Provider,
                        cred::Column::BaseUrl,
                        cred::Column::State,
                        cred::Column::SourceKind,
                        cred::Column::SealedSecret,
                        cred::Column::SecretHint,
                        cred::Column::Generation,
                        cred::Column::UpdatedAt,
                        cred::Column::UpdatedBy,
                    ])
                    .to_owned(),
            )
            .exec_without_returning(txn)
            .await
            .map_err(map_err)?;
        Ok(())
    }

    async fn delete_credential_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<bool, RepositoryError> {
        let txn = recover_txn(tx)?;
        let res = cred::Entity::delete_by_id(id).exec(txn).await.map_err(map_err)?;
        Ok(res.rows_affected > 0)
    }

    async fn reseal_candidates(&self, header: &[u8; 9], after: Option<Uuid>, limit: u32) -> Result<Vec<CredentialRow>, RepositoryError> {
        // `substring` gives a short blob whole, so a short blob is never equal to the header.
        let mut query = cred::Entity::find()
            .filter(cred::Column::SealedSecret.is_not_null())
            .filter(Expr::cust_with_values("substring(sealed_secret from 1 for 9) <> $1", [header.to_vec()]));
        if let Some(after) = after {
            query = query.filter(cred::Column::Id.gt(after));
        }
        let found = query.order_by_asc(cred::Column::Id).limit(u64::from(limit)).all(&self.db).await.map_err(map_err)?;
        found.into_iter().map(to_credential).collect()
    }

    async fn models_in(&self, tx: &dyn Transaction, org: Uuid, owner: OwnerScope) -> Result<Vec<ModelRow>, RepositoryError> {
        let txn = recover_txn(tx)?;
        let rows = txn.query_all_raw(stmt(models_by_owner_in_sql(), models_by_owner_values(org, owner))).await.map_err(map_err)?;
        rows.iter().map(to_model).collect()
    }

    async fn models(&self, org: Uuid, owner: OwnerScope) -> Result<Vec<ModelView>, RepositoryError> {
        let rows = self.db.query_all_raw(stmt(model_views_by_owner_sql(), models_by_owner_values(org, owner))).await.map_err(map_err)?;
        rows.iter().map(to_model_view).collect()
    }

    async fn models_using_credential_in(&self, tx: &dyn Transaction, credential_id: Uuid) -> Result<Vec<String>, RepositoryError> {
        let txn = recover_txn(tx)?;
        let rows = txn
            .query_all_raw(stmt("SELECT name FROM model WHERE credential_id = $1 ORDER BY name".to_string(), vec![credential_id.into()]))
            .await
            .map_err(map_err)?;
        rows.iter().map(|r| r.try_get::<String>("", "name").map_err(map_err)).collect()
    }

    async fn model_by_id(&self, id: Uuid) -> Result<Option<ModelRow>, RepositoryError> {
        let row = self
            .db
            .query_one_raw(stmt(format!("SELECT {MODEL_COLS} FROM model m WHERE m.id = $1"), vec![id.into()]))
            .await
            .map_err(map_err)?;
        row.as_ref().map(to_model).transpose()
    }

    async fn model_by_id_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<Option<ModelRow>, RepositoryError> {
        let txn = recover_txn(tx)?;
        let row = txn
            .query_one_raw(stmt(format!("SELECT {MODEL_COLS} FROM model m WHERE m.id = $1"), vec![id.into()]))
            .await
            .map_err(map_err)?;
        row.as_ref().map(to_model).transpose()
    }

    async fn upsert_model_in(&self, tx: &dyn Transaction, row: &ModelRow) -> Result<(), RepositoryError> {
        let txn = recover_txn(tx)?;
        let (team, project) = owner_cols(row.owner);
        let p = |d: &Option<Decimal>| -> Value { d.as_ref().map(|d| d.as_str().to_string()).into() };
        let max_out = i32::try_from(row.max_output_tokens).map_err(|_| corrupt("max_output_tokens"))?;
        let ctx = i32::try_from(row.context_window_tokens).map_err(|_| corrupt("context_window_tokens"))?;
        // The org, the owner and the creation stamp are not in the update list.
        let sql = "INSERT INTO model (id, org_id, team_id, project_id, name, credential_id, vendor_model, state, max_output_tokens, \
             context_window_tokens, price_input, price_output, price_cache_read, price_cache_write, created_at, updated_at, created_by, updated_by, api_support, ask_stream_usage) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11::numeric, $12::numeric, $13::numeric, $14::numeric, $15, $16, $17, $18, $19, $20) \
             ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, credential_id = EXCLUDED.credential_id, vendor_model = EXCLUDED.vendor_model, \
             state = EXCLUDED.state, max_output_tokens = EXCLUDED.max_output_tokens, context_window_tokens = EXCLUDED.context_window_tokens, \
             price_input = EXCLUDED.price_input, price_output = EXCLUDED.price_output, price_cache_read = EXCLUDED.price_cache_read, \
             price_cache_write = EXCLUDED.price_cache_write, updated_at = EXCLUDED.updated_at, updated_by = EXCLUDED.updated_by, \
             api_support = EXCLUDED.api_support, ask_stream_usage = EXCLUDED.ask_stream_usage";
        let values: Vec<Value> = vec![
            row.id.into(),
            row.org.into(),
            team.into(),
            project.into(),
            row.name.clone().into(),
            row.credential_id.into(),
            row.vendor_model.clone().into(),
            row.state.as_str().to_string().into(),
            max_out.into(),
            ctx.into(),
            p(&row.prices.input),
            p(&row.prices.output),
            p(&row.prices.cache_read),
            p(&row.prices.cache_write),
            row.created_at.into(),
            row.updated_at.into(),
            row.created_by.clone().into(),
            row.updated_by.clone().into(),
            row.api_support.map(|a| a.as_str().to_string()).into(),
            row.ask_stream_usage.into(),
        ];
        txn.execute_raw(stmt(sql.to_string(), values)).await.map_err(map_err)?;
        Ok(())
    }

    async fn delete_model_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<bool, RepositoryError> {
        let txn = recover_txn(tx)?;
        let res = txn.execute_raw(stmt("DELETE FROM model WHERE id = $1".to_string(), vec![id.into()])).await.map_err(map_err)?;
        Ok(res.rows_affected() > 0)
    }

    async fn grants_with_models(&self, filter: GrantFilter) -> Result<(Vec<GrantRow>, Vec<GrantedModelRow>), RepositoryError> {
        let (condition, values) = grant_filter_sql(filter);
        // One statement, so one snapshot gives the grants and their models.
        let sql = format!(
            "SELECT g.id, g.org_id, g.model_id, g.team_id, g.project_id, g.created_at, g.created_by, \
             m.org_id AS model_org_id, m.team_id AS model_team_id, m.project_id AS model_project_id, m.name, m.state, \
             c.provider, c.state AS credential_state \
             FROM model_grant g JOIN model m ON m.id = g.model_id JOIN model_credential c ON c.id = m.credential_id \
             WHERE {condition} ORDER BY g.created_at, g.id"
        );
        let rows = self.db.query_all_raw(stmt(sql, values)).await.map_err(map_err)?;
        let mut grants = Vec::with_capacity(rows.len());
        let mut models = BTreeMap::new();
        for r in &rows {
            let grant = to_joined_grant(r)?;
            if let Entry::Vacant(slot) = models.entry(grant.model_id) {
                slot.insert(to_granted_model(r, grant.model_id)?);
            }
            grants.push(grant);
        }
        let mut models: Vec<GrantedModelRow> = models.into_values().collect();
        // A stable sort: two models with one name stay in the order of their ids.
        models.sort_by(|a, b| a.name.cmp(&b.name));
        Ok((grants, models))
    }

    async fn grants_of_model_in(&self, tx: &dyn Transaction, model_id: Uuid) -> Result<Vec<GrantRow>, RepositoryError> {
        let txn = recover_txn(tx)?;
        let found = grant::Entity::find()
            .filter(grant::Column::ModelId.eq(model_id))
            .order_by_asc(grant::Column::CreatedAt)
            .order_by_asc(grant::Column::Id)
            .all(txn)
            .await
            .map_err(map_err)?;
        found.into_iter().map(to_grant).collect()
    }

    async fn grant_count_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<usize, RepositoryError> {
        let txn = recover_txn(tx)?;
        let n = grant::Entity::find().filter(grant::Column::OrgId.eq(org)).count(txn).await.map_err(map_err)?;
        usize::try_from(n).map_err(|_| corrupt("grant count"))
    }

    async fn insert_grant_in(&self, tx: &dyn Transaction, row: &GrantRow) -> Result<bool, RepositoryError> {
        let txn = recover_txn(tx)?;
        let (team, project) = grantee_cols(row.grantee);
        // `ON CONFLICT DO NOTHING` with no target covers both partial unique indexes.
        let res = txn
            .execute_raw(stmt(
                "INSERT INTO model_grant (id, org_id, model_id, team_id, project_id, created_at, created_by) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT DO NOTHING"
                    .to_string(),
                vec![
                    row.id.into(),
                    row.org.into(),
                    row.model_id.into(),
                    team.into(),
                    project.into(),
                    row.created_at.into(),
                    row.created_by.clone().into(),
                ],
            ))
            .await
            .map_err(map_err)?;
        Ok(res.rows_affected() > 0)
    }

    async fn delete_grant_in(&self, tx: &dyn Transaction, model_id: Uuid, grantee: Grantee) -> Result<bool, RepositoryError> {
        let txn = recover_txn(tx)?;
        let (team, project) = grantee_cols(grantee);
        let res = txn
            .execute_raw(stmt(
                "DELETE FROM model_grant WHERE model_id = $1 AND team_id IS NOT DISTINCT FROM $2::uuid AND project_id IS NOT DISTINCT FROM $3::uuid".to_string(),
                vec![model_id.into(), team.into(), project.into()],
            ))
            .await
            .map_err(map_err)?;
        Ok(res.rows_affected() > 0)
    }

    async fn route_set(&self, org: Uuid) -> Result<(RouteSet, HashMap<Uuid, Vec<u8>>), RepositoryError> {
        // A record is live when its organization, its team and its project are not archived.
        // `own` is the alias of the record table. The project joins its team.
        let live = |own: &str| {
            format!(
                "FROM {own} r JOIN \"organization\" o ON o.id = r.org_id \
                 LEFT JOIN \"team\" t ON t.id = r.team_id \
                 LEFT JOIN \"project\" p ON p.id = r.project_id \
                 LEFT JOIN \"team\" pt ON pt.id = p.team_id \
                 WHERE r.org_id = $1 AND o.status <> 'archived' AND COALESCE(t.status, 'active') <> 'archived' \
                 AND COALESCE(p.status, 'active') <> 'archived' AND COALESCE(pt.status, 'active') <> 'archived'"
            )
        };
        let txn = read_snapshot(&self.db).await?;
        let credentials = cred::Entity::find()
            .from_raw_sql(stmt(format!("SELECT r.* {}", live("model_credential")), vec![org.into()]))
            .all(&txn)
            .await
            .map_err(map_err)?;
        let model_sql = MODEL_COLS.replace("m.", "r.");
        let model_rows = txn
            .query_all_raw(stmt(format!("SELECT {model_sql} {} ORDER BY r.name", live("model")), vec![org.into()]))
            .await
            .map_err(map_err)?;

        let (credentials, blobs) = route_credentials(credentials)?;
        let models = model_rows.iter().map(route_model).collect::<Result<Vec<_>, _>>()?;
        let model_ids: std::collections::HashSet<Uuid> = models.iter().map(|m| m.id).collect();
        // A grant to an archived team or project is left out, with the grants of a model that is not in the set.
        let grant_rows = txn
            .query_all_raw(stmt(
                "SELECT r.model_id, r.team_id, r.project_id \
                 FROM model_grant r \
                 LEFT JOIN \"team\" t ON t.id = r.team_id \
                 LEFT JOIN \"project\" p ON p.id = r.project_id \
                 LEFT JOIN \"team\" pt ON pt.id = p.team_id \
                 WHERE r.org_id = $1 AND COALESCE(t.status, 'active') <> 'archived' \
                 AND COALESCE(p.status, 'active') <> 'archived' AND COALESCE(pt.status, 'active') <> 'archived'"
                    .to_string(),
                vec![org.into()],
            ))
            .await
            .map_err(map_err)?;
        let mut grants = Vec::new();
        for r in &grant_rows {
            let model_id: Uuid = r.try_get("", "model_id").map_err(map_err)?;
            if model_ids.contains(&model_id) {
                let grantee = grantee_of(r.try_get("", "team_id").map_err(map_err)?, r.try_get("", "project_id").map_err(map_err)?)?;
                grants.push(RouteGrant { model_id, grantee });
            }
        }

        // The parent team of each project that owns a model or receives a grant.
        let mut projects: Vec<Uuid> = models.iter().filter_map(|m| if let OwnerScope::Project(p) = m.owner { Some(p) } else { None }).collect();
        projects.extend(grants.iter().filter_map(|g| if let Grantee::Project(p) = g.grantee { Some(p) } else { None }));
        projects.sort();
        projects.dedup();
        let mut project_teams = HashMap::new();
        if !projects.is_empty() {
            let rows = txn
                .query_all_raw(stmt(
                    "SELECT id, team_id FROM \"project\" WHERE org_id = $1 AND id = ANY($2::uuid[])".to_string(),
                    vec![org.into(), projects.into()],
                ))
                .await
                .map_err(map_err)?;
            for r in rows {
                let id: Uuid = r.try_get("", "id").map_err(map_err)?;
                let team: Uuid = r.try_get("", "team_id").map_err(map_err)?;
                project_teams.insert(id, team);
            }
        }
        txn.commit().await.map_err(map_err)?;
        Ok((
            RouteSet {
                org,
                credentials,
                models,
                grants,
                project_teams,
                scope_names: ScopeNames::default(),
            },
            blobs,
        ))
    }

    async fn scope_route_set(&self, org: Uuid, caller: CallerScope, blobs: SealedBlobs) -> Result<(RouteSet, HashMap<Uuid, Vec<u8>>), RepositoryError> {
        let mut set = RouteSet {
            org,
            credentials: Vec::new(),
            models: Vec::new(),
            grants: Vec::new(),
            project_teams: HashMap::new(),
            scope_names: ScopeNames::default(),
        };
        let txn = read_snapshot(&self.db).await?;
        let Some(live) = txn.query_one_raw(live_caller(org, caller)).await.map_err(map_err)? else {
            txn.commit().await.map_err(map_err)?;
            return Ok((set, HashMap::new()));
        };
        let team = match caller {
            CallerScope::Project(p) => {
                let team: Uuid = live.try_get("", "team_id").map_err(map_err)?;
                set.project_teams.insert(p, team);
                Some(team)
            }
            CallerScope::Org | CallerScope::Team(_) => None,
        };
        // The names come from the row that proves that the scope is live, so from the same snapshot.
        set.scope_names = match caller {
            CallerScope::Org => ScopeNames::default(),
            CallerScope::Team(_) => ScopeNames {
                team_id: Some(live.try_get("", "team_id").map_err(map_err)?),
                team_name: Some(live.try_get("", "team_name").map_err(map_err)?),
                project_name: None,
            },
            CallerScope::Project(_) => ScopeNames {
                team_id: team,
                team_name: Some(live.try_get("", "team_name").map_err(map_err)?),
                project_name: Some(live.try_get("", "project_name").map_err(map_err)?),
            },
        };
        let rows = txn.query_all_raw(scope_models(org, caller, team)).await.map_err(map_err)?;
        set.models = rows.iter().map(route_model).collect::<Result<_, _>>()?;

        // An organization caller receives no grant.
        let grantee = match caller {
            CallerScope::Org => None,
            CallerScope::Team(t) => Some(("team_id", Grantee::Team(t), t)),
            CallerScope::Project(p) => Some(("project_id", Grantee::Project(p), p)),
        };
        if let Some((col, grantee, id)) = grantee {
            let model_ids: Vec<Uuid> = set.models.iter().map(|m| m.id).collect();
            let rows = txn
                .query_all_raw(stmt(
                    format!("SELECT model_id FROM model_grant WHERE org_id = $1 AND {col} = $2 AND model_id = ANY($3::uuid[])"),
                    vec![org.into(), id.into(), model_ids.into()],
                ))
                .await
                .map_err(map_err)?;
            for r in &rows {
                set.grants.push(RouteGrant {
                    model_id: r.try_get("", "model_id").map_err(map_err)?,
                    grantee,
                });
            }
        }

        let mut credential_ids: Vec<Uuid> = set.models.iter().map(|m| m.credential_id).collect();
        credential_ids.sort();
        credential_ids.dedup();
        let rows = cred::Entity::find().from_raw_sql(scope_credentials(org, credential_ids, blobs)).all(&txn).await.map_err(map_err)?;
        let (credentials, sealed) = route_credentials(rows)?;
        set.credentials = credentials;
        txn.commit().await.map_err(map_err)?;
        Ok((set, sealed))
    }

    async fn route_credential(&self, org: Uuid, owner: OwnerScope, id: Uuid) -> Result<Option<(RouteCredential, Option<Vec<u8>>)>, RepositoryError> {
        // One statement, so it reads one snapshot.
        let row = cred::Entity::find().from_raw_sql(owned_credential(org, owner, id)).one(&self.db).await.map_err(map_err)?;
        let (mut credentials, mut blobs) = route_credentials(row.into_iter().collect())?;
        Ok(credentials.pop().map(|c| {
            let blob = blobs.remove(&c.id);
            (c, blob)
        }))
    }
}
