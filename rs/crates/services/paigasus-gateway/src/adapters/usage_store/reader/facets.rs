// SPDX-License-Identifier: Apache-2.0

//! The filter lists of a scope, from the hourly sums (SMA-1156): the models, keys, teams and
//! projects that have calls in the range, the ones with the most requests first.

use sea_orm::sqlx::postgres::PgConnection;
use sea_orm::sqlx::{Error, Postgres, QueryBuilder, Row as _};

use super::scope::{push_kinds, push_range, push_view};
use super::shared::{Deadline, NameIds, names};
use crate::domain::usage_read::{Facet, Facets, FacetsQuery, MAX_FACETS, UsageView, kinds};

const PART_MODEL: i32 = 2;
const PART_KEY: i32 = 3;
const PART_TEAM: i32 = 4;

/// One statement for the four lists. An entry with no id is not in a list, except a model with a
/// name, because the model filter uses the name.
fn statement(view: &UsageView, query: &FacetsQuery) -> QueryBuilder<Postgres> {
    let mut sql = QueryBuilder::new(
        "WITH grouped AS (SELECT CASE WHEN GROUPING(model_id) = 0 THEN 2 WHEN GROUPING(api_key_id) = 0 THEN 3 \
         WHEN GROUPING(team_id) = 0 THEN 4 ELSE 5 END AS part, \
         coalesce(model_id::text, api_key_id::text, team_id::text, project_id::text, '') AS id, \
         coalesce(model_name, '') AS name, max(principal_prn) AS key_principal, sum(requests) AS requests FROM usage_hourly",
    );
    push_view(&mut sql, view);
    push_range(&mut sql, "hour", query.range.rounded());
    push_kinds(&mut sql, kinds(view, query.calls));
    sql.push(
        " GROUP BY GROUPING SETS ((model_id, model_name), (api_key_id), (team_id), (project_id))), \
         ranked AS (SELECT *, row_number() OVER (PARTITION BY part ORDER BY requests DESC, id COLLATE \"C\", name COLLATE \"C\") AS rank \
         FROM grouped WHERE id <> '' OR (part = 2 AND name <> '')) \
         SELECT part, id, name, key_principal FROM ranked WHERE rank <= ",
    );
    sql.push_bind(i64::from(MAX_FACETS)).push(" ORDER BY part, rank");
    sql
}

/// The lists of one view. The caller holds one snapshot around it.
pub(super) async fn read(connection: &mut PgConnection, deadline: Deadline, view: &UsageView, query: &FacetsQuery) -> Result<Facets, Error> {
    deadline.arm(connection).await?;
    let rows = statement(view, query).build().persistent(false).fetch_all(&mut *connection).await?;
    let mut facets = Facets {
        included_kinds: kinds(view, query.calls),
        models: Vec::new(),
        api_keys: Vec::new(),
        teams: Vec::new(),
        projects: Vec::new(),
    };
    let mut ids = NameIds::default();
    let mut key_principals = Vec::new();
    for row in &rows {
        let part: i32 = row.try_get("part")?;
        let id: String = row.try_get("id")?;
        let facet = Facet {
            id: id.clone(),
            name: row.try_get("name")?,
            key_prefix: String::new(),
        };
        match part {
            PART_MODEL => facets.models.push(facet),
            PART_KEY => {
                let principal: Option<String> = row.try_get("key_principal")?;
                ids.keys.insert(id);
                ids.accounts.extend(principal.clone());
                key_principals.push(principal.unwrap_or_default());
                facets.api_keys.push(facet);
            }
            PART_TEAM => {
                ids.teams.insert(id);
                facets.teams.push(facet);
            }
            _ => {
                ids.projects.insert(id);
                facets.projects.push(facet);
            }
        }
    }
    let names = names(connection, deadline, view, ids).await?;
    for (key, principal) in facets.api_keys.iter_mut().zip(&key_principals) {
        key.name = names.account(principal);
        key.key_prefix = names.key(&key.id);
    }
    for team in &mut facets.teams {
        team.name = names.team(&team.id);
    }
    for project in &mut facets.projects {
        project.name = names.project(&project.id);
    }
    Ok(facets)
}
