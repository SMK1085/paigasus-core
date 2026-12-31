// SPDX-License-Identifier: Apache-2.0

//! SeaORM entity for the `model` table. Persistence representation only.
//!
//! The four price columns are `numeric(18,6)`. SeaORM has no decimal feature here, so the
//! entity holds them as text. A query that reads them casts with `::text` and a query that
//! writes them casts with `::numeric`.

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "model")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub org_id: Uuid,
    pub team_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub name: String,
    pub credential_id: Uuid,
    pub vendor_model: String,
    pub state: String,
    pub max_output_tokens: i32,
    pub context_window_tokens: i32,
    #[sea_orm(column_type = "Text", nullable)]
    pub price_input: Option<String>,
    #[sea_orm(column_type = "Text", nullable)]
    pub price_output: Option<String>,
    #[sea_orm(column_type = "Text", nullable)]
    pub price_cache_read: Option<String>,
    #[sea_orm(column_type = "Text", nullable)]
    pub price_cache_write: Option<String>,
    #[sea_orm(column_type = "Text", nullable)]
    pub api_support: Option<String>,
    pub ask_stream_usage: bool,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
    pub created_by: String,
    pub updated_by: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
