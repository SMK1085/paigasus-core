// SPDX-License-Identifier: Apache-2.0

//! Postgres-backed `UserDirectory` (SMA-928). One scope predicate, shared by `search` and `get_many`.
//!
//! - The match is `lower(col) LIKE lower($1) ESCAPE '\'` on the email and the display name.
//!   `like_pattern` escapes the three LIKE wildcards, so `%`, `_` and `\` match literally.
//! - The scope predicate is `EXISTS` over `"membership"` OR `EXISTS` over `"role_grant"`, not a
//!   join. A user with three memberships and two grants in scope is still one row. A Root grant
//!   never matches a node scope, because its scope id columns are NULL.
//! - `get_many` reads the same rows by PRN (`p.prn = ANY($1)`) with the same scope predicate. The
//!   PRNs bind as one text array, so the parameter count does not grow with the input, and a PRN with a region slot does not match a stored PRN.
//! - The order and the keyset cursor use `COLLATE "C"`, so they compare in byte order. The
//!   in-memory fake sorts by bytes too.
//! - A sort field selects one of two fixed sort expressions. The email expression is the one of
//!   `ix_user_email_lower` (m0022), so it folds only ASCII letters (SMA-1134).
//! - The keyset is `(sort expression, p.prn)`, over two tables, so it cannot be an index
//!   condition. A later page has one more term on the sort expression alone. Only the `EMAIL`
//!   term is an index condition, through `ix_user_email_lower`. `NAME` has the term only because
//!   the SQL template is shared, because `NAME` has no index.
//! - Only the `"user"` table is read, so a service account never matches.
//! - A stored email that does not parse is returned as it is (`UserSummary::email` is a `String`).
//!
//! Case-insensitive matching uses `lower()` on both sides. PostgreSQL applies `lower()` with the
//! database collation. On a database with a UTF-8 locale (or an ICU collation), `lower()` folds
//! non-ASCII letters, so `ÄNNA` matches `änna`. On a `C` or `POSIX` database, `lower()` folds only
//! ASCII letters, and that search misses. The operator must create the IAM database with a UTF-8
//! locale for non-ASCII case-insensitive search.

use super::map_err;
use async_trait::async_trait;
use paigasus_iam_core::{
    OrganizationId, PrincipalId, PrincipalStatus, RepositoryError, Sort, SortDirection, TenancyNodeRef, UserBatchQuery, UserDirectory, UserSearchHit, UserSearchQuery, UserSortField, UserSortKey,
    UserSummary,
};
use paigasus_kernel::Prn;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, Value};

#[derive(Clone)]
pub struct PgUserDirectory {
    db: DatabaseConnection,
}

impl PgUserDirectory {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        PgUserDirectory { db }
    }
}

/// The LIKE pattern for a search text: escapes `\` first, then `%` and `_`, then wraps the
/// result in `%…%`.
pub(crate) fn like_pattern(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
    format!("%{escaped}%")
}

fn backend(message: &'static str) -> RepositoryError {
    RepositoryError::Backend(Box::new(std::io::Error::other(message)))
}

/// Builds the statement text. `$5` is the node uuid when the scope predicate uses it. The sort
/// selects fixed text only. No text from a request goes into the statement.
///
/// `has_cursor` adds one more keyset term, on the sort expression alone. The row comparison
/// implies it, so it does not change the rows. Postgres can use the `EMAIL` term as an index
/// condition (SMA-1134). The term is in the text only when a cursor is present, and it has no
/// `IS NULL` branch. A generic plan cannot use `$2 IS NULL OR …` as an index condition.
fn search_sql(sort: Sort<UserSortField>, has_cursor: bool, scope_predicate: &str) -> String {
    let key = match sort.field {
        UserSortField::Name => r#"lower(u.display_name) COLLATE "C""#,
        // No outer COLLATE: this is the expression of `ix_user_email_lower`.
        UserSortField::Email => r#"lower(u.email COLLATE "C")"#,
    };
    let (after, direction) = match sort.direction {
        SortDirection::Asc => (">", ""),
        SortDirection::Desc => ("<", " DESC"),
    };
    let bound = if has_cursor { format!("\n   AND {key} {after}= $2::text") } else { String::new() };
    format!(
        r#"SELECT p.prn AS prn, u.email AS email, u.display_name AS display_name, p.status AS status, {key} AS sort_key
  FROM "user" u JOIN "principal" p ON p.id = u.principal_id
 WHERE (lower(u.email) LIKE lower($1) ESCAPE '\' OR lower(u.display_name) LIKE lower($1) ESCAPE '\')
   AND ($2::text IS NULL OR ({key}, p.prn COLLATE "C") {after} ($2::text, $3::text)){bound}
   {scope_predicate}
 ORDER BY {key}{direction}, p.prn COLLATE "C"{direction}
 LIMIT $4"#
    )
}

/// The search statement and its binds.
///
/// `pub` but `#[doc(hidden)]`, so `tests/list_sort_plans_pg.rs` can `EXPLAIN` the exact
/// statement, not a copy that can drift.
#[doc(hidden)]
#[must_use]
pub fn search_statement(query: &UserSearchQuery) -> Statement {
    let (after_value, after_prn): (Option<String>, Option<String>) = match &query.after {
        Some(k) => (Some(k.value.clone()), Some(k.prn.clone())),
        None => (None, None),
    };
    let limit = i64::try_from(query.limit).unwrap_or(i64::MAX);
    let mut values: Vec<Value> = vec![like_pattern(&query.text).into(), after_value.into(), after_prn.into(), limit.into()];
    let predicate = match &query.scope {
        None => String::new(),
        Some(node) => {
            values.push(node.resource_uuid().into());
            scope_predicate(node, 5)
        }
    };
    Statement::from_sql_and_values(DbBackend::Postgres, search_sql(query.sort, query.after.is_some(), &predicate), values)
}

/// The scope filter for `u.principal_id`, with `$<param>` as the node uuid. It is
/// `AND (EXISTS membership … OR EXISTS role_grant …)` over the same node set for both tables.
///
/// Limit: the pin test `every_role_that_lists_memberships_also_lists_role_grants` covers only the
/// `system_roles()` templates. A static policy written with `PutPolicy` that permits
/// `ListMemberships` without `ListRoleGrants` lets its holder see users who hold only a node grant.
fn scope_predicate(node: &TenancyNodeRef, param: usize) -> String {
    let n = format!("${param}");
    let node_set = |org: &str, team: &str, project: &str| match node {
        TenancyNodeRef::Organization(_) => {
            format!(r#"{org} = {n} OR {team} IN (SELECT id FROM "team" WHERE org_id = {n}) OR {project} IN (SELECT id FROM "project" WHERE org_id = {n})"#)
        }
        TenancyNodeRef::Team(_) => format!(r#"{team} = {n} OR {project} IN (SELECT id FROM "project" WHERE team_id = {n})"#),
        TenancyNodeRef::Project(_) => format!("{project} = {n}"),
    };
    let membership = node_set("m.org_id", "m.team_id", "m.project_id");
    let grant = node_set("g.scope_org_id", "g.scope_team_id", "g.scope_project_id");
    format!(
        r#"AND (EXISTS (SELECT 1 FROM "membership" m WHERE m.principal_id = u.principal_id AND ({membership}))
    OR EXISTS (SELECT 1 FROM "role_grant" g WHERE g.principal_id = u.principal_id AND ({grant})))"#
    )
}

/// The batch statement: `p.prn = ANY($1)`, where `$1` is one text array. The scope predicate, if
/// any, binds its node uuid at `$2`. The parameter count does not depend on the number of PRNs.
fn batch_sql(scope_predicate: &str) -> String {
    format!(
        r#"SELECT p.prn AS prn, u.email AS email, u.display_name AS display_name, p.status AS status
  FROM "user" u JOIN "principal" p ON p.id = u.principal_id
 WHERE p.prn = ANY($1::text[])
   {scope_predicate}"#
    )
}

/// The lookup statement (SMA-974): the exact email or the match key, in the organization scope,
/// exact first, at most two rows. `$1` is the email, `$2` the match key, `$3` the organization.
fn lookup_sql(scope_predicate: &str) -> String {
    format!(
        r#"SELECT p.prn AS prn, u.email AS email, u.display_name AS display_name, p.status AS status
  FROM "user" u JOIN "principal" p ON p.id = u.principal_id
 WHERE (u.email = $1 OR lower(u.email COLLATE "C") = $2)
   {scope_predicate}
 ORDER BY (u.email = $1) DESC, p.prn COLLATE "C"
 LIMIT 2"#
    )
}

fn summary_from_row(row: &sea_orm::QueryResult) -> Result<UserSummary, RepositoryError> {
    let prn: String = row.try_get("", "prn").map_err(map_err)?;
    let email: String = row.try_get("", "email").map_err(map_err)?;
    let display_name: String = row.try_get("", "display_name").map_err(map_err)?;
    let status: String = row.try_get("", "status").map_err(map_err)?;
    let principal_id = Prn::parse(&prn).map(PrincipalId::from_prn).map_err(|_| backend("a stored principal prn does not parse"))?;
    let status = PrincipalStatus::parse(&status).ok_or_else(|| backend("a stored principal status is unknown"))?;
    Ok(UserSummary {
        principal_id,
        email,
        display_name,
        status,
    })
}

#[async_trait]
impl UserDirectory for PgUserDirectory {
    async fn search(&self, query: &UserSearchQuery) -> Result<Vec<UserSearchHit>, RepositoryError> {
        let stmt = search_statement(query);
        let rows = self.db.query_all_raw(stmt).await.map_err(map_err)?;
        rows.into_iter()
            .map(|row| {
                let value: String = row.try_get("", "sort_key").map_err(map_err)?;
                let user = summary_from_row(&row)?;
                let key = UserSortKey {
                    value,
                    prn: row.try_get("", "prn").map_err(map_err)?,
                };
                Ok(UserSearchHit { user, key })
            })
            .collect()
    }

    async fn get_many(&self, query: &UserBatchQuery) -> Result<Vec<UserSummary>, RepositoryError> {
        if query.prns.is_empty() {
            return Ok(Vec::new());
        }
        let prns: Vec<String> = query.prns.iter().map(PrincipalId::canonical).collect();
        let mut values: Vec<Value> = vec![prns.into()];
        let predicate = match &query.scope {
            None => String::new(),
            Some(node) => {
                values.push(node.resource_uuid().into());
                scope_predicate(node, 2)
            }
        };
        let stmt = Statement::from_sql_and_values(DbBackend::Postgres, batch_sql(&predicate), values);
        let rows = self.db.query_all_raw(stmt).await.map_err(map_err)?;
        rows.iter().map(summary_from_row).collect()
    }

    async fn find_for_lookup(&self, org: &OrganizationId, email: &str, email_key: &str) -> Result<Vec<UserSummary>, RepositoryError> {
        let node = TenancyNodeRef::Organization(org.clone());
        let values: Vec<Value> = vec![email.into(), email_key.into(), node.resource_uuid().into()];
        let stmt = Statement::from_sql_and_values(DbBackend::Postgres, lookup_sql(&scope_predicate(&node, 3)), values);
        let rows = self.db.query_all_raw(stmt).await.map_err(map_err)?;
        rows.iter().map(summary_from_row).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_pattern_escapes_the_three_wildcards() {
        assert_eq!(like_pattern("a%b_c\\d"), r"%a\%b\_c\\d%");
        assert_eq!(like_pattern(""), "%%");
    }

    #[test]
    fn scope_predicate_uses_the_given_param_and_both_tables() {
        let org = TenancyNodeRef::Organization(paigasus_iam_core::OrganizationId::from_uuid(uuid::Uuid::from_u128(1)));
        let team = TenancyNodeRef::Team(paigasus_iam_core::TeamId::from_parts(uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2)));
        let project = TenancyNodeRef::Project(paigasus_iam_core::ProjectId::from_parts(uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(3)));
        for node in [org, team, project] {
            let sql = scope_predicate(&node, 5);
            assert!(sql.contains(r#""membership""#), "{sql}");
            assert!(sql.contains(r#""role_grant""#), "{sql}");
            assert!(sql.contains("$5"), "{sql}");
            assert!(!sql.contains("$4"), "{sql}");
        }
    }

    #[test]
    fn batch_sql_binds_all_prns_as_one_array() {
        let sql = batch_sql("");
        assert!(sql.contains("p.prn = ANY($1::text[])"), "{sql}");
        assert!(!sql.contains("$2"), "{sql}");
    }
}
