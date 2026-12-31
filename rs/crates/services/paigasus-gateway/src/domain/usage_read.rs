// SPDX-License-Identifier: Apache-2.0

//! The read side of the usage store (SMA-1156): the checked view of a caller, the four queries, the
//! answers and the port [`UsageReader`].
//!
//! Each method of the port takes a [`UsageView`] as its first argument. A view exists only for a
//! scope that IAM allowed, so no query can run without one. The fields of the answers are the fields
//! of the messages of `usage.proto`, with domain types.
//!
//! [`BreakdownOrder`] is a domain type of the gateway. The service maps the request field of the
//! proto to it.

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use paigasus_kernel::Prn;
use uuid::Uuid;

use super::usage::{UsageKind, UsageOutcome, UsageSource};
use super::usage_cost::CostStatus;

/// The rows of one breakdown, when the request gives no number.
pub const DEFAULT_BREAKDOWN_LIMIT: u32 = 10;
/// The most rows of one breakdown, without the `other` row.
pub const MAX_BREAKDOWN_LIMIT: u32 = 50;
/// The most entries of each list of the facets.
pub const MAX_FACETS: u32 = 200;
/// The records of one page, when the request gives no number.
pub const DEFAULT_PAGE_SIZE: u32 = 50;
/// The most records of one page.
pub const MAX_PAGE_SIZE: u32 = 200;
/// The longest rounded range that has hour buckets.
const HOUR_BUCKETS_UP_TO: TimeDelta = TimeDelta::hours(48);

const IAM_SERVICE: &str = "iam";
const ORGANIZATION: &str = "organization";
const TEAM: &str = "team";
const PROJECT: &str = "project";

/// The node whose usage a caller asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageScope {
    Organization { org: Uuid },
    Team { org: Uuid, team: Uuid },
    Project { org: Uuid, project: Uuid },
}

impl UsageScope {
    /// `None` when the PRN is not canonical, or is not an organization, a team or a project.
    #[must_use]
    pub fn parse(prn: &str) -> Option<Self> {
        let parsed = Prn::parse(prn).ok()?;
        if parsed.canonical() != prn || parsed.service() != IAM_SERVICE || !parsed.region().is_empty() {
            return None;
        }
        let id = parsed.resource_id();
        match (parsed.resource_type(), parsed.org()) {
            (ORGANIZATION, None) => Some(UsageScope::Organization { org: id }),
            (TEAM, Some(org)) => Some(UsageScope::Team { org, team: id }),
            (PROJECT, Some(org)) => Some(UsageScope::Project { org, project: id }),
            _ => None,
        }
    }

    #[must_use]
    pub fn org(&self) -> Uuid {
        match *self {
            UsageScope::Organization { org } | UsageScope::Team { org, .. } | UsageScope::Project { org, .. } => org,
        }
    }

    /// The canonical PRN of the node.
    #[must_use]
    pub fn prn(&self) -> String {
        let (org, kind, id) = match *self {
            UsageScope::Organization { org } => (None, ORGANIZATION, org),
            UsageScope::Team { org, team } => (Some(org), TEAM, team),
            UsageScope::Project { org, project } => (Some(org), PROJECT, project),
        };
        Prn::build(IAM_SERVICE, "", org, kind, id).expect("static parts of a tenancy PRN are valid").canonical()
    }
}

/// What a caller can see of a scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    /// Each record of the scope.
    Scope,
    /// Only the calls of the caller.
    Own,
}

/// A scope that IAM allowed. The fields are private, and there is no `Default` and no `From`. Only
/// the two constructors make one, and only the use case that asked IAM can call them.
#[derive(Clone, PartialEq, Eq)]
pub struct UsageView {
    scope: UsageScope,
    own: Option<String>,
}

impl UsageView {
    /// IAM allowed `ReadUsage` on `scope`.
    #[must_use]
    pub fn after_read_usage(scope: UsageScope) -> Self {
        UsageView { scope, own: None }
    }

    /// IAM allowed `ReadOwnUsage` on the organization `org` for the person `principal_prn`.
    #[must_use]
    pub fn after_read_own_usage(org: Uuid, principal_prn: String) -> Self {
        UsageView {
            scope: UsageScope::Organization { org },
            own: Some(principal_prn),
        }
    }

    #[must_use]
    pub fn scope(&self) -> &UsageScope {
        &self.scope
    }

    /// The person whose calls the view holds, or `None` for a view of the whole scope.
    #[must_use]
    pub fn own_principal(&self) -> Option<&str> {
        self.own.as_deref()
    }

    #[must_use]
    pub fn visibility(&self) -> Visibility {
        if self.own.is_some() { Visibility::Own } else { Visibility::Scope }
    }
}

/// Manual, so that no `{:?}` shows the scope or the principal.
impl std::fmt::Debug for UsageView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsageView").field("visibility", &self.visibility()).finish_non_exhaustive()
    }
}

/// The kinds of calls that a request asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CallsFilter {
    #[default]
    User,
    System,
    All,
}

/// The kinds that a query reads, and that the answer names. A call of the judge is never an own
/// call. The kinds `mcp` and `agent` of the table are never read.
#[must_use]
pub fn kinds(view: &UsageView, calls: CallsFilter) -> &'static [UsageKind] {
    match (view.visibility(), calls) {
        (Visibility::Scope, CallsFilter::User) | (Visibility::Own, CallsFilter::User | CallsFilter::All) => &[UsageKind::Model],
        (Visibility::Scope, CallsFilter::System) => &[UsageKind::Judge],
        (Visibility::Scope, CallsFilter::All) => &UsageKind::ALL,
        (Visibility::Own, CallsFilter::System) => &[],
    }
}

/// The time unit of the series of a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bucket {
    Hour,
    /// One UTC day.
    Day,
}

impl Bucket {
    fn length(self) -> TimeDelta {
        match self {
            Bucket::Hour => TimeDelta::hours(1),
            Bucket::Day => TimeDelta::days(1),
        }
    }
}

/// `since` is inclusive and `until` is exclusive. The caller of the port checks that `since` is
/// before `until` and that the range is at most 366 days.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadRange {
    pub since: DateTime<Utc>,
    pub until: DateTime<Utc>,
}

/// The start of the UTC unit of `length` that holds `time`. An hour and a UTC day start at a whole
/// multiple of their length after the epoch.
fn floor(time: DateTime<Utc>, length: TimeDelta) -> DateTime<Utc> {
    let seconds = time.timestamp() - time.timestamp().rem_euclid(length.num_seconds());
    DateTime::from_timestamp(seconds, 0).unwrap_or(time)
}

impl ReadRange {
    /// The range in whole hours: `since` goes down and `until` goes up. A report and the facets
    /// read the hourly sums, which have no smaller unit.
    #[must_use]
    pub fn rounded(&self) -> ReadRange {
        let hour = Bucket::Hour.length();
        let until = floor(self.until, hour);
        ReadRange {
            since: floor(self.since, hour),
            until: if until < self.until { until + hour } else { until },
        }
    }

    /// Hours when the rounded range is at most 48 hours, else days.
    #[must_use]
    pub fn bucket(&self) -> Bucket {
        let rounded = self.rounded();
        if rounded.until - rounded.since <= HOUR_BUCKETS_UP_TO { Bucket::Hour } else { Bucket::Day }
    }

    /// The start of each bucket of the range, also of one with no calls. The first one is the start
    /// of the unit that holds `since`.
    #[must_use]
    pub fn starts(&self) -> Vec<DateTime<Utc>> {
        let rounded = self.rounded();
        if rounded.since >= rounded.until {
            return Vec::new();
        }
        let length = self.bucket().length();
        std::iter::successors(Some(floor(rounded.since, length)), |start| Some(*start + length))
            .take_while(|start| *start < rounded.until)
            .collect()
    }
}

/// The filters of a report and of the record list. `None` is "no filter". A filter comes with AND on
/// top of the view, so it can only make the result smaller.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ReadFilter {
    pub calls: CallsFilter,
    pub team_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub api_key_id: Option<Uuid>,
    pub principal_prn: Option<String>,
    pub model_name: Option<String>,
}

/// Manual, so that no `{:?}` shows a filter value.
impl std::fmt::Debug for ReadFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadFilter").field("calls", &self.calls).finish_non_exhaustive()
    }
}

/// The order of the rows of each breakdown of a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BreakdownOrder {
    /// Requests, the largest number first.
    #[default]
    Requests,
    /// The cost of the priced calls, the largest first. A row with no priced call comes after each
    /// row that has one.
    Cost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dimension {
    Model,
    ApiKey,
    Team,
    Project,
    Principal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportQuery {
    pub range: ReadRange,
    pub filter: ReadFilter,
    pub breakdowns: Vec<Dimension>,
    /// The most rows of one breakdown, from 1 to [`MAX_BREAKDOWN_LIMIT`].
    pub breakdown_limit: u32,
    pub breakdown_order: BreakdownOrder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FacetsQuery {
    pub range: ReadRange,
    pub calls: CallsFilter,
}

/// The place of one record in the order of the record list, newest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordKey {
    pub occurred_at: DateTime<Utc>,
    pub id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordsQuery {
    pub range: ReadRange,
    pub filter: ReadFilter,
    pub outcome: Option<UsageOutcome>,
    pub only_no_price: bool,
    pub only_estimated: bool,
    pub request_id: Option<Uuid>,
    /// From 1 to [`MAX_PAGE_SIZE`].
    pub page_size: u32,
    /// The last record of the page before, or `None` for the first page.
    pub before: Option<RecordKey>,
}

/// The sums of a set of calls. A sum above `i64::MAX` is `i64::MAX`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Totals {
    pub requests: i64,
    pub succeeded: i64,
    pub upstream_errors: i64,
    pub gateway_errors: i64,
    pub cancelled: i64,
    pub refused: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    /// USD as exact decimal text. `None` when no request is priced.
    pub cost_usd: Option<String>,
    /// The part of `cost_usd` of the estimated requests.
    pub estimated_cost_usd: Option<String>,
    pub priced_requests: i64,
    pub no_price_requests: i64,
    pub estimated_requests: i64,
}

/// One bucket of the series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Point {
    pub start: DateTime<Utc>,
    pub totals: Totals,
}

/// One row of a breakdown. The names are data: they are as stored, with each hidden character.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakdownRow {
    /// The model id, key id, team id, project id or principal PRN. Empty when it is not known.
    pub id: String,
    /// The model name, the service account name (for a key or a principal), the team name or the
    /// project name. Empty when the gateway has no name.
    pub name: String,
    /// For a key only.
    pub key_prefix: String,
    pub totals: Totals,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Breakdown {
    pub dimension: Dimension,
    pub rows: Vec<BreakdownRow>,
    /// The sum of all rows that are not in `rows`. `None` when `rows` is complete.
    pub other: Option<Totals>,
}

/// The records that the store did not get.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Losses {
    pub some_missing: bool,
    /// Only at organization scope in a view of the whole scope. The losses have no team, no
    /// project and no person, so a number would count the calls of others.
    pub records: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageReport {
    pub included_kinds: &'static [UsageKind],
    pub bucket: Bucket,
    pub totals: Totals,
    /// Each bucket of the range, also an empty one, the oldest first.
    pub series: Vec<Point>,
    /// One for each asked dimension, in the order of the query.
    pub breakdowns: Vec<Breakdown>,
    pub losses: Losses,
    /// The system calls that [`CallsFilter::User`] left out. `None` in the own view and for the
    /// other values of the filter.
    pub excluded_system_requests: Option<i64>,
}

/// One value of a filter list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facet {
    /// Empty for a model with no model id.
    pub id: String,
    pub name: String,
    pub key_prefix: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facets {
    pub included_kinds: &'static [UsageKind],
    pub models: Vec<Facet>,
    pub api_keys: Vec<Facet>,
    pub teams: Vec<Facet>,
    pub projects: Vec<Facet>,
}

/// One stored record. The four names are the newest ones that the gateway saw, not the names at the
/// time of the call.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredRecord {
    pub id: Uuid,
    pub occurred_at: DateTime<Utc>,
    pub kind: UsageKind,
    pub parent_id: Option<Uuid>,
    pub org_id: Uuid,
    pub team_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub principal_prn: Option<String>,
    pub api_key_id: Option<Uuid>,
    pub endpoint: String,
    pub stream: bool,
    pub model_name: String,
    pub model_id: Option<Uuid>,
    pub model_credential_id: Option<Uuid>,
    pub credential_generation: Option<i64>,
    pub provider: Option<String>,
    pub vendor_model: Option<String>,
    pub outcome: UsageOutcome,
    pub http_status: Option<i16>,
    pub error_code: Option<String>,
    pub usage_source: UsageSource,
    pub usage_asked: bool,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    /// The four prices and the cost are exact decimal text.
    pub price_input: Option<String>,
    pub price_output: Option<String>,
    pub price_cache_read: Option<String>,
    pub price_cache_write: Option<String>,
    pub cost_usd: Option<String>,
    pub cost_status: CostStatus,
    pub duration_ms: i64,
    pub first_byte_ms: Option<i64>,
    pub request_id: Option<Uuid>,
    pub correlation_id: Option<Uuid>,
    pub team_name: Option<String>,
    pub project_name: Option<String>,
    pub principal_name: Option<String>,
    pub key_prefix: Option<String>,
}

/// Shows the id, the kind and the outcome only, so that no log line can hold a part of a record.
impl std::fmt::Debug for StoredRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredRecord")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("outcome", &self.outcome)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordPage {
    pub included_kinds: &'static [UsageKind],
    /// The newest first.
    pub records: Vec<StoredRecord>,
    /// The key for the next page, or `None` on the last page.
    pub next: Option<RecordKey>,
    pub losses: Losses,
}

/// Why a read gave no answer. No variant holds a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum UsageReadError {
    /// Not migrated, no connection, no free connection, or a missing table.
    #[error("the usage store is not available")]
    Unavailable,
    /// The statement timeout stopped the query.
    #[error("the usage query took too long")]
    TooSlow,
    /// The database returned a value that the reader cannot read.
    #[error("the usage store holds a value that the gateway cannot read")]
    InvalidData,
}

/// The read side of the store.
#[async_trait]
pub trait UsageReader: Send + Sync {
    async fn report(&self, view: &UsageView, query: &ReportQuery) -> Result<UsageReport, UsageReadError>;
    async fn facets(&self, view: &UsageView, query: &FacetsQuery) -> Result<Facets, UsageReadError>;
    async fn records(&self, view: &UsageView, query: &RecordsQuery) -> Result<RecordPage, UsageReadError>;
    /// `Ok(None)`: no such record in this view.
    async fn record(&self, view: &UsageView, id: Uuid) -> Result<Option<StoredRecord>, UsageReadError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORG: Uuid = Uuid::from_u128(0x0a);
    const NODE: Uuid = Uuid::from_u128(0x0b);

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    fn range(since: &str, until: &str) -> ReadRange {
        ReadRange { since: at(since), until: at(until) }
    }

    #[test]
    fn a_scope_parses_only_the_canonical_form() {
        let org = "prn:pgs:iam:::organization/00000000-0000-0000-0000-00000000000a";
        let team = "prn:pgs:iam::00000000-0000-0000-0000-00000000000a:team/00000000-0000-0000-0000-00000000000b";
        let project = "prn:pgs:iam::00000000-0000-0000-0000-00000000000a:project/00000000-0000-0000-0000-00000000000b";
        for (text, want) in [
            (org, UsageScope::Organization { org: ORG }),
            (team, UsageScope::Team { org: ORG, team: NODE }),
            (project, UsageScope::Project { org: ORG, project: NODE }),
        ] {
            assert_eq!(UsageScope::parse(text), Some(want), "{text}");
            assert_eq!(want.prn(), text);
            assert_eq!(want.org(), ORG);
        }
        for text in [
            "",
            "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000",
            "prn:pgs:iam:::principal/00000000-0000-0000-0000-00000000000a",
            "prn:pgs:iam:eu::organization/00000000-0000-0000-0000-00000000000a",
            "prn:pgs:iam:::organization/00000000-0000-0000-0000-00000000000A",
            "prn:pgs:agents:::organization/00000000-0000-0000-0000-00000000000a",
            "prn:pgs:iam:::team/00000000-0000-0000-0000-00000000000b",
            "prn:pgs:iam:::project/00000000-0000-0000-0000-00000000000b",
            "prn:pgs:iam::00000000-0000-0000-0000-00000000000a:organization/00000000-0000-0000-0000-00000000000a",
        ] {
            assert_eq!(UsageScope::parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_range_rounds_to_whole_hours() {
        let got = range("2026-12-01T10:30:00Z", "2026-12-01T11:30:00Z").rounded();
        assert_eq!(got, range("2026-12-01T10:00:00Z", "2026-12-01T12:00:00Z"));
        // A part of a second after the hour also gives the next hour.
        let got = range("2026-12-01T10:00:00.000001Z", "2026-12-01T11:00:00.000001Z").rounded();
        assert_eq!(got, range("2026-12-01T10:00:00Z", "2026-12-01T12:00:00Z"));
        let whole = range("2026-12-01T10:00:00Z", "2026-12-01T11:00:00Z");
        assert_eq!(whole.rounded(), whole);
    }

    #[test]
    fn the_bucket_is_an_hour_up_to_48_hours() {
        assert_eq!(range("2026-12-01T00:00:00Z", "2026-12-03T00:00:00Z").bucket(), Bucket::Hour);
        assert_eq!(range("2026-12-01T00:00:00Z", "2026-12-03T00:00:01Z").bucket(), Bucket::Day);
    }

    #[test]
    fn the_starts_cover_each_bucket() {
        let day = range("2026-12-01T00:00:00Z", "2026-12-02T00:00:00Z").starts();
        assert_eq!(day.len(), 24);
        assert_eq!(day[0], at("2026-12-01T00:00:00Z"));
        assert_eq!(day[23], at("2026-12-01T23:00:00Z"));
        assert_eq!(range("2026-01-01T00:00:00Z", "2027-01-02T00:00:00Z").starts().len(), 366);
        let two = range("2026-12-01T10:30:00Z", "2026-12-01T11:30:00Z").starts();
        assert_eq!(two, [at("2026-12-01T10:00:00Z"), at("2026-12-01T11:00:00Z")]);
        // A day range that does not start at midnight starts at the day of `since`.
        let days = range("2026-12-01T10:00:00Z", "2026-12-04T10:00:00Z").starts();
        assert_eq!(days.len(), 4);
        assert_eq!(days[0], at("2026-12-01T00:00:00Z"));
        assert!(range("2026-12-02T00:00:00Z", "2026-12-01T00:00:00Z").starts().is_empty());
    }

    #[test]
    fn the_own_view_reads_only_model_calls() {
        use UsageKind::{Judge, Model};
        let scope = UsageView::after_read_usage(UsageScope::Organization { org: ORG });
        let own = UsageView::after_read_own_usage(ORG, "prn:pgs:iam:::principal/00000000-0000-0000-0000-00000000000b".to_owned());
        for (view, calls, want) in [
            (&scope, CallsFilter::User, vec![Model]),
            (&scope, CallsFilter::System, vec![Judge]),
            (&scope, CallsFilter::All, vec![Model, Judge]),
            (&own, CallsFilter::User, vec![Model]),
            (&own, CallsFilter::System, vec![]),
            (&own, CallsFilter::All, vec![Model]),
        ] {
            assert_eq!(kinds(view, calls), want.as_slice(), "{calls:?} own={}", view.own_principal().is_some());
        }
    }

    #[test]
    fn the_own_view_is_the_organization_of_the_caller() {
        let own = UsageView::after_read_own_usage(ORG, "someone".to_owned());
        assert_eq!(own.scope(), &UsageScope::Organization { org: ORG });
        assert_eq!(own.own_principal(), Some("someone"));
        assert_eq!(own.visibility(), Visibility::Own);
        assert_eq!(UsageView::after_read_usage(UsageScope::Organization { org: ORG }).visibility(), Visibility::Scope);
    }

    #[test]
    fn debug_hides_the_principal_and_the_names() {
        let own = UsageView::after_read_own_usage(ORG, "canary".to_owned());
        let filter = ReadFilter {
            principal_prn: Some("canary".to_owned()),
            model_name: Some("canary".to_owned()),
            ..ReadFilter::default()
        };
        let text = format!("{own:?} {filter:?}");
        assert!(!text.contains("canary"), "{text}");
    }
}
