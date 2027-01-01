// SPDX-License-Identifier: Apache-2.0

//! The only place that writes the conditions of a view (SMA-1156, ruling R5).
//!
//! Each query on `usage_record` and `usage_hourly` starts its `WHERE` with [`push_view`]. It adds
//! the organization, and for a team or a project view also that id. IAM loads a team and a project
//! by id and does not check the organization slot of the PRN, so one condition alone is not enough:
//! with both, a PRN with a foreign organization reads nothing.
//!
//! The text of a condition is fixed. It depends only on the kind of the view and on which filters
//! are there. Each value is a bind parameter.

use sea_orm::sqlx::{Postgres, QueryBuilder};

use crate::domain::usage::UsageKind;
use crate::domain::usage_read::{ReadFilter, ReadRange, UsageScope, UsageView};

/// `WHERE` and the conditions of the view. It must come first.
pub(super) fn push_view(query: &mut QueryBuilder<Postgres>, view: &UsageView) {
    query.push(" WHERE org_id = ").push_bind(view.scope().org());
    match *view.scope() {
        UsageScope::Organization { .. } => {}
        UsageScope::Team { team, .. } => {
            query.push(" AND team_id = ").push_bind(team);
        }
        UsageScope::Project { project, .. } => {
            query.push(" AND project_id = ").push_bind(project);
        }
    }
    if let Some(principal) = view.own_principal() {
        query.push(" AND kind = 'model' AND principal_prn = ").push_bind(principal.to_owned());
    }
}

/// The filters of a request, each with `AND`, so they only make the result smaller. The calls
/// filter is in [`push_kinds`].
pub(super) fn push_filter(query: &mut QueryBuilder<Postgres>, filter: &ReadFilter) {
    if let Some(team) = filter.team_id {
        query.push(" AND team_id = ").push_bind(team);
    }
    if let Some(project) = filter.project_id {
        query.push(" AND project_id = ").push_bind(project);
    }
    if let Some(key) = filter.api_key_id {
        query.push(" AND api_key_id = ").push_bind(key);
    }
    if let Some(principal) = &filter.principal_prn {
        query.push(" AND principal_prn = ").push_bind(principal.clone());
    }
    match filter.model_name.as_deref() {
        // The unknown model. Both tables hold these calls so: the writer keeps the name that the
        // client sent in a record, and not in an hourly row.
        Some("") => {
            query.push(" AND model_id IS NULL AND kind <> 'judge'");
        }
        Some(model) => {
            query.push(" AND model_name = ").push_bind(model.to_owned());
        }
        None => {}
    }
}

/// An empty list of kinds reads nothing.
pub(super) fn push_kinds(query: &mut QueryBuilder<Postgres>, kinds: &[UsageKind]) {
    let kinds: Vec<String> = kinds.iter().map(|kind| kind.as_str().to_owned()).collect();
    query.push(" AND kind = ANY(").push_bind(kinds).push(")");
}

/// `column` is `hour` or `occurred_at`.
pub(super) fn push_range(query: &mut QueryBuilder<Postgres>, column: &'static str, range: ReadRange) {
    query.push(" AND ").push(column).push(" >= ").push_bind(range.since);
    query.push(" AND ").push(column).push(" < ").push_bind(range.until);
}
