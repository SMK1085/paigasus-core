// SPDX-License-Identifier: Apache-2.0

//! SeaORM entity for the `model_credential` table. Persistence representation only.

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "model_credential")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub org_id: Uuid,
    pub team_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub name: String,
    pub name_key: String,
    pub provider: String,
    pub base_url: Option<String>,
    pub state: String,
    pub source_kind: String,
    pub sealed_secret: Option<Vec<u8>>,
    pub source_ref: Option<Json>,
    pub secret_hint: Option<String>,
    pub generation: i64,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
    pub created_by: String,
    pub updated_by: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
