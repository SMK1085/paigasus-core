// SPDX-License-Identifier: Apache-2.0

//! SeaORM entity for the `usage_export_target` table. Persistence representation only.

use sea_orm::entity::prelude::*;

/// `Debug` shows no blob and no hint.
#[derive(Clone, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "usage_export_target")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub org_id: Uuid,
    pub target_id: Uuid,
    pub kind: String,
    pub endpoint: String,
    pub public_ref: Option<String>,
    pub state: String,
    pub sealed_secret: Vec<u8>,
    pub secret_hint: Option<String>,
    pub generation: i64,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
    pub created_by: String,
    pub updated_by: String,
}

impl std::fmt::Debug for Model {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("usage_export_target::Model")
            .field("org_id", &self.org_id)
            .field("target_id", &self.target_id)
            .finish_non_exhaustive()
    }
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
