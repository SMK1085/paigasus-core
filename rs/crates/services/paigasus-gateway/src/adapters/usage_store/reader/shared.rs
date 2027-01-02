// SPDX-License-Identifier: Apache-2.0

//! The names and the losses, which a report and the record list both read (SMA-1156).

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use sea_orm::sqlx::postgres::{PgArguments, PgConnection};
use sea_orm::sqlx::query::Query;
use sea_orm::sqlx::{self, AssertSqlSafe, Connection as _, Error, Postgres, Row as _};
use tokio::time::Instant;
use uuid::Uuid;

use super::super::sql_error::sqlstate;
use crate::domain::usage::UsageKind;
use crate::domain::usage_read::{CallsFilter, Losses, ReadRange, UsageScope, UsageView, kinds};

/// The newest names of the ids of one answer. An id is unique only inside its organization.
const NAMES: &str = "SELECT kind, id, name FROM usage_label WHERE org_id = $1 AND ( \
    (kind = 'team' AND id = ANY($2)) OR (kind = 'project' AND id = ANY($3)) \
    OR (kind = 'service_account' AND id = ANY($4)) OR (kind = 'api_key' AND id = ANY($5)))";

/// The records that the store lost. The table has no team, no project, no person and no kind.
/// `system_shed` is a reason of judge records only, so a read with no system call leaves it out
/// (SMA-1173). A judge record that is lost for another reason counts in each view.
const LOSSES: &str = "SELECT least(coalesce(sum(records), 0), 9223372036854775807)::bigint AS records FROM usage_loss \
    WHERE org_id = $1 AND sink = 'store' AND hour >= $2 AND hour < $3 AND ($4 OR reason <> 'system_shed')";

/// The longest time of one statement that the answer can do without: a proof of a loss, or the
/// check of the model filter.
const OPTIONAL_LIMIT: Duration = Duration::from_secs(1);

/// The limit of a statement when the budget of the read is used up. Postgres reads 0 as no limit.
const STATEMENT_FLOOR: Duration = Duration::from_millis(100);

/// The time that stays free after such a statement, for the rest of the read.
const OPTIONAL_RESERVE: Duration = Duration::from_millis(500);

/// The SQLSTATE `query_canceled`, which the statement timeout gives.
pub(super) const QUERY_CANCELED: &str = "57014";

/// The end of the budget of one read, which starts when the read has its connection. Each
/// statement gets the time that is left as its server limit, so the server stops a slow read, and
/// the connection stays usable. A statement that the answer can do without gets only a part of
/// that time, so it cannot make the read fail.
#[derive(Clone, Copy)]
pub(super) struct Deadline(pub(super) Instant);

impl Deadline {
    /// Sets the server limit of the next statements of the snapshot to the time that is left.
    pub(super) async fn arm(self, connection: &mut PgConnection) -> Result<(), Error> {
        set_limit(connection, self.0.saturating_duration_since(Instant::now()).max(STATEMENT_FLOOR)).await
    }

    /// `None`: no time is left for such a statement.
    fn optional_limit(self) -> Option<Duration> {
        let left = self.0.saturating_duration_since(Instant::now()).saturating_sub(OPTIONAL_RESERVE);
        // A timeout of 0 ms is no limit for Postgres.
        Some(left.min(OPTIONAL_LIMIT)).filter(|limit| limit.as_millis() > 0)
    }
}

/// The server limit of each next statement of the transaction.
async fn set_limit(connection: &mut PgConnection, limit: Duration) -> Result<(), Error> {
    // The text holds one number of the gateway.
    sqlx::raw_sql(AssertSqlSafe(format!("SET LOCAL statement_timeout = '{}ms'", limit.as_millis())))
        .execute(connection)
        .await?;
    Ok(())
}

/// Runs one `EXISTS ... AS found` of the snapshot with its own short limit. `None`: it passed the
/// limit, and the read goes on. The savepoint keeps the snapshot usable after that, and takes the
/// limit away again.
pub(super) async fn optional_exists(connection: &mut PgConnection, deadline: Deadline, query: Query<'_, Postgres, PgArguments>) -> Result<Option<bool>, Error> {
    let Some(limit) = deadline.optional_limit() else { return Ok(None) };
    let mut savepoint = connection.begin().await?;
    set_limit(&mut savepoint, limit).await?;
    let found = query.persistent(false).fetch_one(&mut *savepoint).await;
    savepoint.rollback().await?;
    match found {
        Ok(row) => row.try_get("found").map(Some),
        Err(e) if sqlstate(&e).as_deref() == Some(QUERY_CANCELED) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The proofs that the organization had a call of this team or project, the cheapest first. A call
/// with no name makes no label. `usage_record` has an index for the node. No index of
/// `usage_hourly` starts with the organization and the node, so it can read each hourly row of the
/// organization, and it is last: its rows stay longer than
/// the records. Each proof has a short limit.
const TEAM_PROOFS: [&str; 3] = [
    "SELECT EXISTS(SELECT 1 FROM usage_label WHERE org_id = $1 AND kind = 'team' AND id = $2::text) AS found",
    "SELECT EXISTS(SELECT 1 FROM usage_record WHERE org_id = $1 AND team_id = $2) AS found",
    "SELECT EXISTS(SELECT 1 FROM usage_hourly WHERE org_id = $1 AND team_id = $2) AS found",
];
const PROJECT_PROOFS: [&str; 3] = [
    "SELECT EXISTS(SELECT 1 FROM usage_label WHERE org_id = $1 AND kind = 'project' AND id = $2::text) AS found",
    "SELECT EXISTS(SELECT 1 FROM usage_record WHERE org_id = $1 AND project_id = $2) AS found",
    "SELECT EXISTS(SELECT 1 FROM usage_hourly WHERE org_id = $1 AND project_id = $2) AS found",
];

/// Whether a stored row proves that the node `id` is in the organization of the view. A proof
/// that is too slow gives `false`: a view then shows no loss, which tells a foreign caller nothing.
async fn has_row(connection: &mut PgConnection, deadline: Deadline, view: &UsageView, proofs: [&'static str; 3], id: Uuid) -> Result<bool, Error> {
    for proof in proofs {
        let query = sqlx::query(proof).bind(view.scope().org()).bind(id);
        match optional_exists(connection, deadline, query).await? {
            Some(true) => return Ok(true),
            Some(false) => {}
            // The next proof costs more than this one.
            None => break,
        }
    }
    Ok(false)
}

/// The ids that need a name.
#[derive(Default)]
pub(super) struct NameIds {
    pub(super) teams: BTreeSet<String>,
    pub(super) projects: BTreeSet<String>,
    pub(super) accounts: BTreeSet<String>,
    pub(super) keys: BTreeSet<String>,
}

/// The names of each kind, by id. A missing name is an empty text.
#[derive(Default)]
pub(super) struct Names {
    teams: HashMap<String, String>,
    projects: HashMap<String, String>,
    accounts: HashMap<String, String>,
    keys: HashMap<String, String>,
}

fn name(map: &HashMap<String, String>, id: &str) -> String {
    map.get(id).cloned().unwrap_or_default()
}

impl Names {
    pub(super) fn team(&self, id: &str) -> String {
        name(&self.teams, id)
    }

    pub(super) fn project(&self, id: &str) -> String {
        name(&self.projects, id)
    }

    /// The name of a service account. A person has none.
    pub(super) fn account(&self, principal_prn: &str) -> String {
        name(&self.accounts, principal_prn)
    }

    /// The prefix of a key.
    pub(super) fn key(&self, id: &str) -> String {
        name(&self.keys, id)
    }
}

/// One query for all names, always inside the organization of the view.
pub(super) async fn names(connection: &mut PgConnection, deadline: Deadline, view: &UsageView, ids: NameIds) -> Result<Names, Error> {
    let mut names = Names::default();
    if ids.teams.is_empty() && ids.projects.is_empty() && ids.accounts.is_empty() && ids.keys.is_empty() {
        return Ok(names);
    }
    deadline.arm(connection).await?;
    let list = |set: BTreeSet<String>| set.into_iter().collect::<Vec<_>>();
    let rows = sqlx::query(NAMES)
        .persistent(false)
        .bind(view.scope().org())
        .bind(list(ids.teams))
        .bind(list(ids.projects))
        .bind(list(ids.accounts))
        .bind(list(ids.keys))
        .fetch_all(connection)
        .await?;
    for row in rows {
        let map = match row.try_get::<String, _>("kind")?.as_str() {
            "team" => &mut names.teams,
            "project" => &mut names.projects,
            "service_account" => &mut names.accounts,
            _ => &mut names.keys,
        };
        map.insert(row.try_get("id")?, row.try_get("name")?);
    }
    Ok(names)
}

/// The losses of the view (rulings R6 and R7). A number is only for a whole organization. A team or
/// a project view says "some" only with a proof that the id is in the organization: the view is
/// verified, or a stored row has both ids. Without that, a PRN with a foreign organization would
/// show one bit of that organization.
///
/// The proof comes first. A view with no proof does not read the losses, so its time does not
/// depend on whether the organization lost records.
pub(super) async fn losses(connection: &mut PgConnection, deadline: Deadline, view: &UsageView, calls: CallsFilter, range: ReadRange) -> Result<Losses, Error> {
    let node: Option<([&str; 3], Uuid)> = match *view.scope() {
        UsageScope::Organization { .. } => None,
        UsageScope::Team { team, .. } => Some((TEAM_PROOFS, team)),
        UsageScope::Project { project, .. } => Some((PROJECT_PROOFS, project)),
    };
    let proven = match node {
        None => true,
        Some(_) if view.verified_in_organization() => true,
        Some((proofs, id)) => has_row(connection, deadline, view, proofs, id).await?,
    };
    if !proven {
        return Ok(Losses::default());
    }
    deadline.arm(connection).await?;
    let records: i64 = sqlx::query(LOSSES)
        .persistent(false)
        .bind(view.scope().org())
        .bind(range.since)
        .bind(range.until)
        .bind(kinds(view, calls).contains(&UsageKind::Judge))
        .fetch_one(connection)
        .await?
        .try_get("records")?;
    Ok(Losses {
        some_missing: records > 0,
        records: (node.is_none() && view.own_principal().is_none()).then_some(records),
    })
}
