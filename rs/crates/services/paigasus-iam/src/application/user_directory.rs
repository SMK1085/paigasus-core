// SPDX-License-Identifier: Apache-2.0

//! `UserDirectoryService`: the user search of the console member picker (SMA-928).
//!
//! `search` does its steps in this order:
//!
//! 1. Trim `scope_prn`. A non-empty value is parsed as a PRN and as a tenancy node (syntax only).
//!    A value that is not a tenancy node is `InvalidPrn`, and no check is made.
//! 2. Authorize. With no scope, the caller needs `SearchUsers` at the root. With a scope, the
//!    caller needs `ListMemberships` on the STORED node (`TenancyNodes::resolve_and_authorize`:
//!    load the node, then check the stored PRN). So a holder of `ListMemberships` on one org
//!    cannot search the whole directory.
//! 3. Check the sort, then the query, then the cursor.
//! 4. Clamp the limit: 0 means 50, and a value above 200 means 200.
//! 5. Ask the directory port with the trimmed query.
//! 6. Set `next_cursor` from the last hit only when the page is full.
//!
//! **One cursor format for each effective sort** (SMA-1134). The default sort (name, ascending)
//! uses its own format, `{"n","p"}`. Each other sort uses the format of
//! `list_cursor`. A cursor of one sort is refused with another sort.
//!
//! **Authorization runs before the sort, the query and the cursor are read.** A denied caller learns
//! nothing about them, and a bad cursor cannot tell a denied caller anything.
//!
//! A cursor holds a sort key only. It never holds a scope, so a cursor taken from one search
//! cannot widen another search: the scope is always the one the caller passes and the service
//! authorizes in the same call.
//!
//! `batch_get` returns the users among a list of principal PRNs that are users in scope (SMA-933).
//! Its order:
//!
//! 1. `authorize_scope`: the scope parse and the check of `search` (steps 1 and 2 above).
//! 2. Count the list. An empty list, or more than `MAX_BATCH_PRNS` (200) entries, is
//!    `InvalidPagination`. The count is on the RAW list, before dedup (D1), so the bound on the
//!    request size does not depend on how many entries repeat.
//! 3. Trim and parse each entry as an IAM principal PRN. The first failure is `InvalidPrn`.
//! 4. Remove duplicates by canonical PRN and keep the first occurrence.
//! 5. Ask the directory port. No audit record is written.
//!
//! Only the scope parse and the node load come before the check (an unknown node is NotFound, as in
//! search). The count and the entries come after it, so a denied caller gets `Forbidden` for any
//! list. The result holds only users in scope. A caller
//! cannot tell "not a user" from "not in your scope": both are left out.
//!
//! `lookup_for_membership` finds one user by email for a member picker (spec 5.3, 6). An exact match
//! wins. Else one match in other ASCII letter case is returned, and two or more are `NotFound`. Its order:
//! parse the node PRN (syntax only), load the node and check `AttachMembership` on the STORED PRN,
//! parse the email, read the user with ONE query that sees only users of the organization of the
//! node (a membership or a role grant on the organization or below it, on any node, archived or not;
//! SMA-974, option B), write one audit record in its own unit of work, return. The choice between the
//! exact email and the one match in other letter case sees only those users, so an account of another
//! organization cannot change the answer. A user of another organization is a miss: the same
//! `NotFound` and the same audit shape without `user_prn`. A platform admin gets no global lookup: the
//! org limit applies to every caller.
//!
//! Timing: a miss and a user of another organization run the same statement. The statement joins no
//! other row for a user outside the organization, but it still looks up the email and tests the
//! organization scope for that row. So a small difference in database time remains. It is not removed.
//! A hit and a miss both write one record. A call that stops before the user read writes none. If the
//! audit write fails, the call fails with `AuditStoreUnavailable` and returns no user. The audit
//! `detail` holds the email, which is personal data. No log line of this service contains it.
//!
//! An archived scope node is searchable. `resolve_and_authorize` adds no status gate (spec 5.1).

use crate::application::authorize::Authorize;
use crate::application::error::TenancyError;
use crate::application::list_args::{SortRequest, resolve_query_text};
use crate::application::list_cursor::{decode_json, decode_sorted, encode_sorted, text_field};
use crate::application::memberships::parse_principal_prn;
use crate::application::pagination::{DEFAULT_LIMIT, MAX_LIMIT};
use crate::application::tenancy_nodes::TenancyNodes;
use crate::application::user_identities::parse_email;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use paigasus_iam_core::authz::model::root_prn;
use paigasus_iam_core::{
    Action, AuditEntry, AuditLog, AuditOutcome, Clock, IdGenerator, OrganizationId, RepositoryError, Sort, TenancyNodeRef, UnitOfWork, UserBatchQuery, UserDirectory, UserSearchQuery, UserSortField,
    UserSortKey, UserSummary,
};
use paigasus_kernel::Prn;
use std::collections::HashSet;
use std::sync::Arc;

/// The audit action name of a lookup. It is a wire string only: the permission check is
/// `AttachMembership`.
pub const LOOKUP_AUDIT_ACTION: &str = "LookupUserForMembership";

/// The most PRNs one `batch_get` accepts, counted on the raw list (D1).
pub const MAX_BATCH_PRNS: usize = 200;

/// The ports `UserDirectoryService` uses.
pub struct UserDirectoryDeps {
    pub authorize: Authorize,
    pub nodes: TenancyNodes,
    pub directory: Arc<dyn UserDirectory>,
    pub uow: Arc<dyn UnitOfWork>,
    pub audit: Arc<dyn AuditLog>,
    pub ids: Arc<dyn IdGenerator>,
    pub clock: Arc<dyn Clock>,
}

#[derive(Clone)]
pub struct UserDirectoryService {
    authorize: Authorize,
    nodes: TenancyNodes,
    directory: Arc<dyn UserDirectory>,
    uow: Arc<dyn UnitOfWork>,
    audit: Arc<dyn AuditLog>,
    ids: Arc<dyn IdGenerator>,
    clock: Arc<dyn Clock>,
}

/// One page of a user search. `next_cursor` is `None` on the last page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSearchPage {
    pub users: Vec<UserSummary>,
    pub next_cursor: Option<String>,
}

/// Encodes a sort key as base64url (no padding) of the JSON `{"n": value, "p": prn}`.
pub(crate) fn encode_cursor(key: &UserSortKey) -> String {
    let json = serde_json::json!({ "n": key.value, "p": key.prn });
    URL_SAFE_NO_PAD.encode(json.to_string())
}

/// Decodes a cursor. An empty string is the first page (`Ok(None)`). Any decode or JSON error is
/// `InvalidCursor("cursor")`.
pub(crate) fn decode_cursor(raw: &str) -> Result<Option<UserSortKey>, TenancyError> {
    if raw.is_empty() {
        return Ok(None);
    }
    let value = decode_json(raw)?;
    Ok(Some(UserSortKey {
        value: text_field(&value, "n")?,
        prn: text_field(&value, "p")?,
    }))
}

/// The default sort reads the cursor of `decode_cursor`. Each other sort reads the sorted format.
fn decode_after(sort: Sort<UserSortField>, raw: &str) -> Result<Option<UserSortKey>, TenancyError> {
    if sort.is_default() {
        return decode_cursor(raw);
    }
    if raw.is_empty() {
        return Ok(None);
    }
    let position = decode_sorted(sort, raw)?;
    Ok(Some(UserSortKey {
        value: position.key,
        prn: position.tiebreak,
    }))
}

/// The cursor after `last`, in the format of `decode_after`.
fn encode_after(sort: Sort<UserSortField>, last: &UserSortKey) -> String {
    if sort.is_default() { encode_cursor(last) } else { encode_sorted(sort, &last.value, &last.prn) }
}

impl UserDirectoryService {
    pub fn new(deps: UserDirectoryDeps) -> Self {
        UserDirectoryService {
            authorize: deps.authorize,
            nodes: deps.nodes,
            directory: deps.directory,
            uow: deps.uow,
            audit: deps.audit,
            ids: deps.ids,
            clock: deps.clock,
        }
    }

    /// Trims `scope_prn`, parses it as a tenancy node (syntax only), and authorizes: an empty
    /// scope needs `SearchUsers` at the root, a set scope needs `ListMemberships` on the STORED
    /// node. `operation` is the RPC name for the mismatch warning line.
    ///
    /// Limit: the pin test `every_role_that_lists_memberships_also_lists_role_grants` covers only the
    /// `system_roles()` templates. A static policy written with `PutPolicy` that permits
    /// `ListMemberships` without `ListRoleGrants` lets its holder see users who hold only a node grant.
    async fn authorize_scope(&self, actor: &Prn, scope_prn: &str, operation: &'static str) -> Result<Option<TenancyNodeRef>, TenancyError> {
        let scope_prn = scope_prn.trim();
        let claimed = if scope_prn.is_empty() {
            None
        } else {
            let prn = Prn::parse(scope_prn).map_err(|e| TenancyError::InvalidPrn(e.kind().to_owned()))?;
            Some(TenancyNodeRef::from_prn(prn)?)
        };
        match &claimed {
            None => {
                self.authorize.check(actor, Action::SearchUsers, &root_prn()).await?;
                Ok(None)
            }
            Some(node) => Ok(Some(self.nodes.resolve_and_authorize(&self.authorize, actor, Action::ListMemberships, node, operation).await?)),
        }
    }

    /// Returns the users among `principal_prns` that are users in scope. The order is not
    /// defined. Module docs give the order of the steps.
    ///
    /// The scope check needs `ListMemberships`, but the result also shows users who hold only a node
    /// grant. The pin test in `paigasus-iam-core` covers only the `system_roles()` templates. A static
    /// policy from `PutPolicy` that permits `ListMemberships` without `ListRoleGrants` shows those users too.
    pub async fn batch_get(&self, actor: &Prn, scope_prn: &str, principal_prns: &[String]) -> Result<Vec<UserSummary>, TenancyError> {
        let scope = self.authorize_scope(actor, scope_prn, "BatchGetUsers").await?;
        if principal_prns.is_empty() || principal_prns.len() > MAX_BATCH_PRNS {
            return Err(TenancyError::InvalidPagination);
        }
        let mut seen = HashSet::new();
        let mut prns = Vec::with_capacity(principal_prns.len());
        for raw in principal_prns {
            let id = parse_principal_prn(raw.trim())?;
            if seen.insert(id.canonical()) {
                prns.push(id);
            }
        }
        Ok(self.directory.get_many(&UserBatchQuery { prns, scope }).await?)
    }

    /// Searches users by name or email, in the default sort. See `search_sorted`.
    pub async fn search(&self, actor: &Prn, query: &str, scope_prn: &str, cursor: &str, limit: u32) -> Result<UserSearchPage, TenancyError> {
        self.search_sorted(actor, query, scope_prn, cursor, limit, SortRequest::default()).await
    }

    /// Searches users by name or email, in the sort of `order`. Module docs give the order of the
    /// steps.
    pub async fn search_sorted(&self, actor: &Prn, query: &str, scope_prn: &str, cursor: &str, limit: u32, order: SortRequest) -> Result<UserSearchPage, TenancyError> {
        let scope = self.authorize_scope(actor, scope_prn, "SearchUsers").await?;
        let sort: Sort<UserSortField> = order.resolve()?;
        // Check the input after authorization, so a denied caller still gets `Forbidden`.
        // The cursor has no length limit: IAM issues a cursor that holds a long display name, and
        // it must accept that cursor again.
        let text = resolve_query_text(query)?.unwrap_or_default();
        let after = decode_after(sort, cursor)?;
        let limit = match u64::from(limit) {
            0 => DEFAULT_LIMIT,
            n => n.min(MAX_LIMIT),
        };
        let hits = self.directory.search(&UserSearchQuery { text, scope, after, limit, sort }).await?;
        let next_cursor = match hits.last() {
            Some(last) if hits.len() as u64 == limit => Some(encode_after(sort, &last.key)),
            _ => None,
        };
        Ok(UserSearchPage {
            users: hits.into_iter().map(|h| h.user).collect(),
            next_cursor,
        })
    }

    /// Finds one user by email for the member picker, and audits the lookup. The exact email comes
    /// first, then the one user whose email differs only in letter case. Module docs give the order
    /// of the steps.
    pub async fn lookup_for_membership(&self, actor: &Prn, node_prn: &str, email: &str) -> Result<UserSummary, TenancyError> {
        let prn = Prn::parse(node_prn.trim()).map_err(|e| TenancyError::InvalidPrn(e.kind().to_owned()))?;
        let claimed = TenancyNodeRef::from_prn(prn)?;
        let stored = self
            .nodes
            .resolve_and_authorize(&self.authorize, actor, Action::AttachMembership, &claimed, LOOKUP_AUDIT_ACTION)
            .await?;
        let email = parse_email(email)?;
        let found = self.find_in_org(&email, &stored).await?;
        let mut detail = serde_json::json!({ "email": email.as_str(), "found": found.is_some() });
        if let Some(view) = &found {
            detail["user_prn"] = serde_json::Value::String(view.principal_id.canonical());
        }
        let entry = AuditEntry {
            id: self.ids.new_audit_id(),
            occurred_at: self.clock.now(),
            actor_prn: Some(actor.canonical()),
            action: LOOKUP_AUDIT_ACTION.to_string(),
            resource_prn: Some(stored.canonical()),
            outcome: AuditOutcome::Committed,
            determining_policies: Vec::new(),
            detail,
            correlation_id: Some(self.ids.new_correlation_id()),
        };
        self.write_audit(&entry).await.map_err(|e| {
            // The cause is logged because the 503 hides it. The entry (which holds the email) is
            // never logged, only the store error and the action name.
            tracing::error!(error = %e, action = LOOKUP_AUDIT_ACTION, "the lookup audit write failed; no user is returned");
            TenancyError::AuditStoreUnavailable
        })?;
        found.ok_or(TenancyError::NotFound)
    }

    /// The user for this email among the users of the organization that holds `node`, or `None`.
    /// One query reads only users of that organization, so a user of another organization is never
    /// read, and cannot change the choice (SMA-974). The exact email comes first. Without one, the
    /// user whose lower-case key matches, when exactly one does (SMA-930). Two or more matches in
    /// other letter case give `None`, so the lookup never picks one of them.
    async fn find_in_org(&self, email: &paigasus_iam_core::Email, node: &TenancyNodeRef) -> Result<Option<UserSummary>, RepositoryError> {
        let org = match node {
            TenancyNodeRef::Organization(org) => org.clone(),
            TenancyNodeRef::Team(team) => OrganizationId::from_uuid(team.org_uuid()),
            TenancyNodeRef::Project(project) => OrganizationId::from_uuid(project.org_uuid()),
        };
        let mut rows = self.directory.find_for_lookup(&org, email.as_str(), &email.match_key()).await?;
        Ok(match rows.as_slice() {
            [first, ..] if first.email == email.as_str() => Some(rows.swap_remove(0)),
            [_] => rows.pop(),
            _ => None,
        })
    }

    /// Writes one audit entry in its own unit of work.
    async fn write_audit(&self, entry: &AuditEntry) -> Result<(), RepositoryError> {
        let tx = self.uow.begin().await?;
        self.audit.record(&*tx, entry).await?;
        tx.commit().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::fakes::{
        FailingRecord, FakeAuditLog, FakeAuthorizer, FakeUnitOfWork, FixedClock, InMemoryUserDirectory, SeqIds, seed_org, seed_project, seed_team, tenancy_nodes, test_stamp,
    };
    use chrono::{TimeZone, Utc};
    use paigasus_iam_core::{AuditLog, Email, GrantScope, Membership, OrganizationId, PrincipalId, PrincipalStatus, ProjectId, RoleGrant, TeamId, User};
    use uuid::Uuid;

    fn pid(n: u128) -> PrincipalId {
        PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).unwrap())
    }

    fn actor() -> Prn {
        pid(1).prn().clone()
    }

    struct Tree {
        o1: OrganizationId,
        o2: OrganizationId,
        t1: TeamId,
        p1: ProjectId,
        t2: TeamId,
    }

    struct Fixture {
        svc: UserDirectoryService,
        authz: FakeAuthorizer,
        dir: InMemoryUserDirectory,
        audit: FakeAuditLog,
        uow: FakeUnitOfWork,
        tree: Tree,
    }

    /// O1 has T1 (P1). O2 has T2. No user and no membership yet.
    fn fixture() -> Fixture {
        fixture_with(None)
    }

    fn fixture_with(audit_port: Option<Arc<dyn AuditLog>>) -> Fixture {
        let dir = InMemoryUserDirectory::default();
        let store = dir.store.clone();
        let o1 = seed_org(&store, 100);
        let t1 = seed_team(&store, &o1, 101);
        let p1 = seed_project(&store, &t1, 102);
        let o2 = seed_org(&store, 200);
        let t2 = seed_team(&store, &o2, 201);
        let authz = FakeAuthorizer::default();
        let audit = FakeAuditLog::default();
        let uow = FakeUnitOfWork::default();
        let clock = FixedClock::default();
        clock.set(Utc.timestamp_opt(1_700_000_000, 0).unwrap());
        let svc = UserDirectoryService::new(UserDirectoryDeps {
            authorize: Authorize::new(Arc::new(authz.clone())),
            nodes: tenancy_nodes(&store),
            directory: Arc::new(dir.clone()),
            uow: Arc::new(uow.clone()),
            audit: audit_port.unwrap_or_else(|| Arc::new(audit.clone()) as Arc<dyn AuditLog>),
            ids: Arc::new(SeqIds::default()),
            clock: Arc::new(clock),
        });
        Fixture {
            svc,
            authz,
            dir,
            audit,
            uow,
            tree: Tree { o1, o2, t1, p1, t2 },
        }
    }

    impl Fixture {
        fn user(&self, n: u128, email: &str, name: &str) {
            let now = Utc.timestamp_opt(0, 0).unwrap();
            self.dir
                .seed_user(User::new(pid(n), Email::parse(email).unwrap(), name.to_string(), None, None, now, now), PrincipalStatus::Active);
        }

        fn member(&self, n: u128, node: TenancyNodeRef) {
            let stamp = test_stamp(Utc.timestamp_opt(0, 0).unwrap(), 1);
            let m = Membership::new(Uuid::from_u128(900 + n), pid(n), node, &stamp);
            self.dir.store.memberships.lock().unwrap().insert(m.id, m);
        }

        fn allow_root(&self) {
            self.authz.allow(Action::SearchUsers, &root_prn());
        }

        fn grant(&self, n: u128, role: &str, scope: GrantScope) {
            self.dir.seed_grant(RoleGrant {
                id: Uuid::from_u128(5000 + n),
                principal: pid(n),
                role_key: role.to_string(),
                scope,
                linked_policy_id: format!("grant:{n}"),
                created_at: Utc.timestamp_opt(0, 0).unwrap(),
            });
        }
    }

    fn ids(page: &UserSearchPage) -> Vec<PrincipalId> {
        page.users.iter().map(|u| u.principal_id.clone()).collect()
    }

    fn strs(prns: &[PrincipalId]) -> Vec<String> {
        prns.iter().map(PrincipalId::canonical).collect()
    }

    fn sorted(users: Vec<UserSummary>) -> Vec<PrincipalId> {
        let mut v: Vec<PrincipalId> = users.into_iter().map(|u| u.principal_id).collect();
        v.sort_by_key(PrincipalId::canonical);
        v
    }

    #[tokio::test]
    async fn an_unscoped_batch_get_needs_search_users_at_root() {
        let f = fixture();
        f.user(10, "a@x.io", "Amy");
        let ask = strs(&[pid(10)]);
        let err = f.svc.batch_get(&actor(), "", &ask).await.unwrap_err();
        assert_eq!(err, TenancyError::Forbidden);
        assert_eq!(f.authz.checks(), vec![(Action::SearchUsers, root_prn().canonical())]);
        f.allow_root();
        assert_eq!(f.svc.batch_get(&actor(), "", &ask).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_scoped_batch_get_needs_list_memberships_on_the_stored_node() {
        let f = fixture();
        let o1 = TenancyNodeRef::Organization(f.tree.o1.clone());
        f.user(10, "a@x.io", "Amy");
        f.member(10, o1.clone());
        let ask = strs(&[pid(10)]);
        f.authz.allow(Action::ListMemberships, f.tree.o1.prn());
        assert_eq!(f.svc.batch_get(&actor(), &o1.canonical(), &ask).await.unwrap().len(), 1);
        assert_eq!(f.authz.checks(), vec![(Action::ListMemberships, o1.canonical())]);
        assert_eq!(f.svc.batch_get(&actor(), "", &ask).await.unwrap_err(), TenancyError::Forbidden);
    }

    #[tokio::test]
    async fn a_denied_caller_with_bad_input_gets_forbidden() {
        let f = fixture();
        let o1 = f.tree.o1.prn().canonical();
        let valid = pid(10).canonical();
        let inputs: Vec<Vec<String>> = vec![vec![], vec![valid.clone(); 201], vec!["garbage".to_string()], vec![String::new()]];
        for input in inputs {
            assert_eq!(f.svc.batch_get(&actor(), "", &input).await.unwrap_err(), TenancyError::Forbidden);
            assert_eq!(f.svc.batch_get(&actor(), &o1, &input).await.unwrap_err(), TenancyError::Forbidden);
        }
    }

    #[tokio::test]
    async fn zero_or_more_than_two_hundred_prns_is_invalid_pagination() {
        let f = fixture();
        f.allow_root();
        let distinct = |n: u128| -> Vec<String> { (0..n).map(|i| pid(1000 + i).canonical()).collect() };
        assert_eq!(f.svc.batch_get(&actor(), "", &[]).await.unwrap_err(), TenancyError::InvalidPagination);
        assert_eq!(f.svc.batch_get(&actor(), "", &distinct(201)).await.unwrap_err(), TenancyError::InvalidPagination);
        assert!(f.svc.batch_get(&actor(), "", &distinct(200)).await.is_ok());
    }

    #[tokio::test]
    async fn the_limit_counts_the_raw_list_and_duplicates_are_removed() {
        let f = fixture();
        f.allow_root();
        f.user(1000, "a@x.io", "Amy");
        f.user(1001, "b@x.io", "Ben");
        let twice = |n: u128| -> Vec<String> { (0..n).flat_map(|i| [pid(1000 + i).canonical(), pid(1000 + i).canonical()]).collect() };
        assert_eq!(f.svc.batch_get(&actor(), "", &twice(150)).await.unwrap_err(), TenancyError::InvalidPagination);
        let got = f.svc.batch_get(&actor(), "", &twice(100)).await.unwrap();
        assert_eq!(sorted(got), vec![pid(1000), pid(1001)]);
    }

    #[tokio::test]
    async fn a_prn_that_is_not_an_iam_principal_is_invalid_prn() {
        let f = fixture();
        f.allow_root();
        f.user(10, "a@x.io", "Amy");
        let valid = pid(10).canonical();
        for bad in [vec!["not-a-prn".to_string()], vec![f.tree.o1.prn().canonical()], vec![valid.clone(), "  ".to_string()]] {
            let err = f.svc.batch_get(&actor(), "", &bad).await.unwrap_err();
            assert!(matches!(err, TenancyError::InvalidPrn(_)), "{err:?}");
        }
        assert_eq!(f.svc.batch_get(&actor(), "", &[format!("  {valid}  ")]).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_claimed_scope_of_another_orgs_team_is_forbidden_or_a_mismatch() {
        let f = fixture();
        f.user(10, "a@x.io", "Amy");
        f.member(10, TenancyNodeRef::Team(f.tree.t2.clone()));
        let claimed = TeamId::from_parts(f.tree.o1.uuid(), f.tree.t2.uuid());
        let claimed_prn = claimed.prn().canonical();
        let ask = strs(&[pid(10)]);
        f.authz.allow(Action::ListMemberships, f.tree.o1.prn());
        assert_eq!(f.svc.batch_get(&actor(), &claimed_prn, &ask).await.unwrap_err(), TenancyError::Forbidden);
        assert_eq!(f.authz.checks(), vec![(Action::ListMemberships, f.tree.t2.prn().canonical())]);
        f.authz.allow(Action::ListMemberships, f.tree.t2.prn());
        assert_eq!(f.svc.batch_get(&actor(), &claimed_prn, &ask).await.unwrap_err(), TenancyError::PrnMismatch);
    }

    #[tokio::test]
    async fn an_unknown_scope_node_is_not_found_for_batch_get() {
        let f = fixture();
        let unknown = OrganizationId::from_uuid(Uuid::from_u128(999));
        let err = f.svc.batch_get(&actor(), &unknown.prn().canonical(), &strs(&[pid(10)])).await.unwrap_err();
        assert_eq!(err, TenancyError::NotFound);
    }

    #[tokio::test]
    async fn batch_get_returns_grant_only_users_and_leaves_out_the_rest() {
        let f = fixture();
        for (n, e) in [(10, "a"), (11, "b"), (12, "c"), (20, "d")] {
            f.user(n, &format!("{e}@x.io"), e);
        }
        f.dir.seed_service_account(pid(20));
        f.member(10, TenancyNodeRef::Organization(f.tree.o1.clone()));
        f.grant(11, "team_admin", GrantScope::Node(TenancyNodeRef::Team(f.tree.t1.clone())));
        f.member(12, TenancyNodeRef::Organization(f.tree.o2.clone()));
        f.member(20, TenancyNodeRef::Organization(f.tree.o1.clone()));
        f.authz.allow(Action::ListMemberships, f.tree.o1.prn());
        let ask = strs(&[pid(10), pid(11), pid(12), pid(999), pid(20)]);
        let got = f.svc.batch_get(&actor(), &f.tree.o1.prn().canonical(), &ask).await.unwrap();
        assert_eq!(sorted(got), vec![pid(10), pid(11)]);
    }

    #[tokio::test]
    async fn a_scoped_search_finds_a_grant_only_user() {
        let f = fixture();
        f.user(11, "b@x.io", "Ben");
        f.grant(11, "team_admin", GrantScope::Node(TenancyNodeRef::Team(f.tree.t1.clone())));
        f.authz.allow(Action::ListMemberships, f.tree.o1.prn());
        let page = f.svc.search(&actor(), "", &f.tree.o1.prn().canonical(), "", 10).await.unwrap();
        assert_eq!(ids(&page), vec![pid(11)]);
    }

    #[tokio::test]
    async fn batch_get_writes_no_audit_record() {
        let f = fixture();
        f.allow_root();
        f.user(10, "a@x.io", "Amy");
        assert_eq!(f.svc.batch_get(&actor(), "", &strs(&[pid(10)])).await.unwrap().len(), 1);
        assert!(f.audit.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_unscoped_search_needs_search_users_at_root() {
        let f = fixture();
        f.user(10, "a@x.io", "Amy");
        let err = f.svc.search(&actor(), "", "", "", 10).await.unwrap_err();
        assert_eq!(err, TenancyError::Forbidden);
        assert_eq!(f.authz.checks(), vec![(Action::SearchUsers, root_prn().canonical())]);
        // The denial came from the check, not from an empty directory: with the grant it finds the user.
        f.allow_root();
        assert_eq!(f.svc.search(&actor(), "", "", "", 10).await.unwrap().users.len(), 1);
    }

    #[tokio::test]
    async fn a_denied_caller_with_a_bad_cursor_gets_forbidden_not_invalid_cursor() {
        let f = fixture();
        assert_eq!(f.svc.search(&actor(), "", "", "!!", 10).await.unwrap_err(), TenancyError::Forbidden);
    }

    #[tokio::test]
    async fn a_scoped_search_needs_list_memberships_on_the_stored_node() {
        let f = fixture();
        let o1 = TenancyNodeRef::Organization(f.tree.o1.clone());
        f.user(10, "a@x.io", "Amy");
        f.member(10, o1.clone());
        f.authz.allow(Action::ListMemberships, f.tree.o1.prn());
        let page = f.svc.search(&actor(), "", &o1.canonical(), "", 10).await.unwrap();
        assert_eq!(ids(&page), vec![pid(10)]);
        assert_eq!(f.authz.checks(), vec![(Action::ListMemberships, o1.canonical())]);
    }

    #[tokio::test]
    async fn holding_list_memberships_does_not_open_the_directory_search() {
        let f = fixture();
        f.authz.allow(Action::ListMemberships, f.tree.o1.prn());
        assert_eq!(f.svc.search(&actor(), "", "", "", 10).await.unwrap_err(), TenancyError::Forbidden);
    }

    /// Spec 7 scope filter, with child nodes: O1 holds a member on O1, on its team T1 and on its
    /// project P1. A member of O2 and of O2's team T2 must not appear.
    #[tokio::test]
    async fn a_scoped_search_returns_child_node_members_and_not_another_org() {
        let f = fixture();
        f.user(10, "a@x.io", "Amy");
        f.user(11, "b@x.io", "Ben");
        f.user(12, "c@x.io", "Cat");
        f.user(13, "d@x.io", "Dan");
        f.user(14, "e@x.io", "Eve");
        f.member(10, TenancyNodeRef::Organization(f.tree.o1.clone()));
        f.member(11, TenancyNodeRef::Team(f.tree.t1.clone()));
        f.member(12, TenancyNodeRef::Project(f.tree.p1.clone()));
        f.member(13, TenancyNodeRef::Organization(f.tree.o2.clone()));
        f.member(14, TenancyNodeRef::Team(f.tree.t2.clone()));
        f.authz.allow(Action::ListMemberships, f.tree.o1.prn());
        let page = f.svc.search(&actor(), "", &f.tree.o1.prn().canonical(), "", 50).await.unwrap();
        assert_eq!(ids(&page), vec![pid(10), pid(11), pid(12)]);
    }

    #[tokio::test]
    async fn a_scope_that_is_not_a_tenancy_node_is_invalid_argument() {
        let f = fixture();
        let err = f.svc.search(&actor(), "", &pid(10).prn().canonical(), "", 10).await.unwrap_err();
        assert!(matches!(err, TenancyError::InvalidPrn(_)), "{err:?}");
        assert!(f.authz.checks().is_empty());
    }

    #[tokio::test]
    async fn an_unknown_scope_node_is_not_found() {
        let f = fixture();
        let unknown = OrganizationId::from_uuid(Uuid::from_u128(999));
        let err = f.svc.search(&actor(), "", &unknown.prn().canonical(), "", 10).await.unwrap_err();
        assert_eq!(err, TenancyError::NotFound);
    }

    #[tokio::test]
    async fn a_blank_query_lists_every_user_in_scope_and_the_query_is_trimmed() {
        let f = fixture();
        f.allow_root();
        f.user(10, "a@x.io", "Amy");
        f.user(11, "b@x.io", "Ben");
        assert_eq!(f.svc.search(&actor(), "   ", "", "", 10).await.unwrap().users.len(), 2);
        let page = f.svc.search(&actor(), "  amy  ", "  ", "", 10).await.unwrap();
        assert_eq!(ids(&page), vec![pid(10)]);
    }

    #[tokio::test]
    async fn percent_and_underscore_in_the_query_are_literal() {
        let f = fixture();
        f.allow_root();
        f.user(10, "a@x.io", "100% Amy");
        f.user(11, "b@x.io", "Ben_x");
        f.user(12, "c@x.io", "Benzx");
        assert_eq!(ids(&f.svc.search(&actor(), "%", "", "", 10).await.unwrap()), vec![pid(10)]);
        assert_eq!(ids(&f.svc.search(&actor(), "_", "", "", 10).await.unwrap()), vec![pid(11)]);
    }

    #[tokio::test]
    async fn limit_zero_means_fifty_and_a_large_limit_is_clamped_to_two_hundred() {
        let f = fixture();
        f.allow_root();
        for n in 0..210u128 {
            f.user(1000 + n, &format!("u{n}@x.io"), &format!("User {n:03}"));
        }
        assert_eq!(f.svc.search(&actor(), "", "", "", 0).await.unwrap().users.len(), 50);
        assert_eq!(f.svc.search(&actor(), "", "", "", 500).await.unwrap().users.len(), 200);
    }

    #[tokio::test]
    async fn next_cursor_is_set_only_on_a_full_page_and_pages_in_order() {
        let f = fixture();
        f.allow_root();
        for n in 1..=5u128 {
            f.user(10 + n, &format!("u{n}@x.io"), &format!("User {n}"));
        }
        let p1 = f.svc.search(&actor(), "", "", "", 2).await.unwrap();
        assert_eq!(ids(&p1), vec![pid(11), pid(12)]);
        let c1 = p1.next_cursor.expect("a full page has a cursor");
        let p2 = f.svc.search(&actor(), "", "", &c1, 2).await.unwrap();
        assert_eq!(ids(&p2), vec![pid(13), pid(14)]);
        let p3 = f.svc.search(&actor(), "", "", &p2.next_cursor.unwrap(), 2).await.unwrap();
        assert_eq!(ids(&p3), vec![pid(15)]);
        assert_eq!(p3.next_cursor, None, "a short page has no cursor");
    }

    #[tokio::test]
    async fn a_query_over_200_characters_is_refused_and_200_is_accepted() {
        let f = fixture();
        f.allow_root();
        assert!(f.svc.search(&actor(), &"é".repeat(200), "", "", 10).await.is_ok(), "200 chars (400 bytes) pass");
        assert_eq!(f.svc.search(&actor(), &"a".repeat(201), "", "", 10).await.unwrap_err(), TenancyError::InvalidPagination);
    }

    #[tokio::test]
    async fn a_cursor_for_a_very_long_display_name_is_accepted_on_the_next_page() {
        let f = fixture();
        f.allow_root();
        // User 11 sorts first. Its name is 400 characters: "A" and 399 four-byte characters.
        // Its cursor is far over 1024 bytes, and IAM issued it, so IAM must accept it.
        f.user(11, "a@x.io", &format!("A{}", "\u{1F600}".repeat(399)));
        f.user(12, "b@x.io", "Zed");
        f.user(13, "c@x.io", "Zoe");
        let p1 = f.svc.search(&actor(), "", "", "", 1).await.unwrap();
        assert_eq!(ids(&p1), vec![pid(11)]);
        let cursor = p1.next_cursor.expect("a full page has a cursor");
        assert!(cursor.len() > 1024, "the cursor is {} bytes", cursor.len());
        let p2 = f.svc.search(&actor(), "", "", &cursor, 2).await.unwrap();
        assert_eq!(ids(&p2), vec![pid(12), pid(13)]);
    }

    #[tokio::test]
    async fn a_malformed_cursor_is_invalid_cursor() {
        let f = fixture();
        f.allow_root();
        let empty_object = URL_SAFE_NO_PAD.encode("{}");
        for bad in ["!!", empty_object.as_str()] {
            assert_eq!(f.svc.search(&actor(), "", "", bad, 10).await.unwrap_err(), TenancyError::InvalidCursor("cursor"), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_cursor_does_not_widen_the_scope() {
        let f = fixture();
        f.allow_root();
        f.authz.allow(Action::ListMemberships, f.tree.o1.prn());
        f.user(10, "a@x.io", "Amy");
        f.user(11, "b@x.io", "Ben");
        f.user(12, "c@x.io", "Cat");
        f.member(10, TenancyNodeRef::Organization(f.tree.o1.clone()));
        f.member(11, TenancyNodeRef::Organization(f.tree.o2.clone()));
        f.member(12, TenancyNodeRef::Team(f.tree.t1.clone()));
        let root_page = f.svc.search(&actor(), "", "", "", 1).await.unwrap();
        let cursor = root_page.next_cursor.unwrap();
        let page = f.svc.search(&actor(), "", &f.tree.o1.prn().canonical(), &cursor, 10).await.unwrap();
        assert_eq!(ids(&page), vec![pid(12)], "after Amy, only the O1 member Cat remains; Ben of O2 stays out");
    }

    #[tokio::test]
    async fn a_nul_in_the_cursor_is_invalid_cursor() {
        let f = fixture();
        f.allow_root();
        for json in [r#"{"n":"\u0000","p":"x"}"#, r#"{"n":"a","p":"x\u0000y"}"#] {
            let cursor = URL_SAFE_NO_PAD.encode(json);
            assert_eq!(f.svc.search(&actor(), "", "", &cursor, 10).await.unwrap_err(), TenancyError::InvalidCursor("cursor"), "{json}");
        }
        let ok = URL_SAFE_NO_PAD.encode(r#"{"n":"a","p":"x"}"#);
        assert!(f.svc.search(&actor(), "", "", &ok, 10).await.is_ok(), "an ordinary cursor still decodes");
    }

    #[tokio::test]
    async fn a_nul_in_the_query_is_refused_like_a_long_query() {
        let f = fixture();
        f.allow_root();
        assert_eq!(f.svc.search(&actor(), "a\0b", "", "", 10).await.unwrap_err(), TenancyError::InvalidPagination);
    }

    #[test]
    fn cursor_round_trip() {
        let key = UserSortKey {
            value: "zoë \"q\" ünï".to_string(),
            prn: "prn:pgs:iam:::principal/x".to_string(),
        };
        assert_eq!(decode_cursor(&encode_cursor(&key)), Ok(Some(key)));
        assert_eq!(decode_cursor(""), Ok(None));
    }

    const EMAIL_ASC: SortRequest = SortRequest { field: 2, direction: 1 };

    async fn sorted_search(f: &Fixture, cursor: &str, limit: u32, order: SortRequest) -> Result<UserSearchPage, TenancyError> {
        f.svc.search_sorted(&actor(), "", "", cursor, limit, order).await
    }

    #[tokio::test]
    async fn each_cursor_format_belongs_to_its_effective_sort() {
        let f = fixture();
        f.allow_root();
        f.user(10, "a@x.io", "Amy");
        f.user(11, "b@x.io", "Ben");
        f.user(12, "c@x.io", "Cat");
        let bare = f.svc.search(&actor(), "", "", "", 1).await.unwrap().next_cursor.unwrap();
        let explicit = sorted_search(&f, "", 1, SortRequest::new(1, 1)).await.unwrap().next_cursor.unwrap();
        assert_eq!(explicit, bare, "the explicit default sort makes the cursor of the default sort");
        let sorted = sorted_search(&f, "", 1, EMAIL_ASC).await.unwrap().next_cursor.unwrap();

        for (cursor, order) in [(&bare, SortRequest::default()), (&bare, SortRequest::new(1, 1)), (&sorted, EMAIL_ASC)] {
            let page = sorted_search(&f, cursor, 1, order).await.unwrap();
            assert_eq!(ids(&page), vec![pid(11)], "{order:?}");
        }
        for (cursor, order) in [
            (&bare, EMAIL_ASC),
            (&sorted, SortRequest::default()),
            (&sorted, SortRequest::new(1, 1)),
            (&sorted, SortRequest::new(2, 2)),
            (&sorted, SortRequest::new(1, 2)),
        ] {
            assert_eq!(sorted_search(&f, cursor, 1, order).await.unwrap_err(), TenancyError::InvalidCursor("cursor"), "{order:?}");
        }
    }

    #[tokio::test]
    async fn search_authorizes_before_it_checks_the_sort_the_query_and_the_cursor() {
        let f = fixture();
        let long = "a".repeat(201);
        for (query, cursor, order) in [("", "", SortRequest::new(99, 1)), (long.as_str(), "", SortRequest::default()), ("", "!!", SortRequest::default())] {
            let err = f.svc.search_sorted(&actor(), query, "", cursor, 10, order).await.unwrap_err();
            assert_eq!(err, TenancyError::Forbidden);
        }
        f.allow_root();
        // The sort comes before the query, and the query comes before the cursor.
        let err = f.svc.search_sorted(&actor(), &long, "", "!!", 10, SortRequest::new(99, 1)).await.unwrap_err();
        assert_eq!(err, TenancyError::InvalidSort("order_by"));
        let err = f.svc.search_sorted(&actor(), &long, "", "!!", 10, EMAIL_ASC).await.unwrap_err();
        assert_eq!(err, TenancyError::InvalidPagination);
    }

    #[tokio::test]
    async fn a_query_of_spaces_returns_each_user() {
        let f = fixture();
        f.allow_root();
        f.user(10, "a@x.io", "Amy");
        f.user(11, "b@x.io", "Ben");
        let page = f.svc.search_sorted(&actor(), "    ", "", "", 10, EMAIL_ASC).await.unwrap();
        assert_eq!(ids(&page), vec![pid(10), pid(11)]);
    }

    /// The same two users and orders as the Postgres case in `tests/user_directory_pg.rs`.
    #[tokio::test]
    async fn the_fake_name_sort_folds_a_non_ascii_letter_and_its_email_sort_does_not() {
        let f = fixture();
        f.allow_root();
        f.user(14, "\u{e4}nna@x.io", "\u{e4}rger");
        f.user(15, "\u{c4}nna@x.io", "\u{c4}rger");
        for (order, expected) in [
            (SortRequest::new(1, 1), [14, 15]),
            (SortRequest::new(1, 2), [15, 14]),
            (SortRequest::new(2, 1), [15, 14]),
            (SortRequest::new(2, 2), [14, 15]),
        ] {
            let first = sorted_search(&f, "", 1, order).await.unwrap();
            assert_eq!(ids(&first), vec![pid(expected[0])], "{order:?}");
            let second = sorted_search(&f, &first.next_cursor.unwrap(), 1, order).await.unwrap();
            assert_eq!(ids(&second), vec![pid(expected[1])], "{order:?}");
        }
    }

    #[tokio::test]
    async fn a_2003_character_name_goes_through_the_cursor() {
        let f = fixture();
        f.allow_root();
        f.user(14, "a@x.io", "cat");
        f.user(15, "b@x.io", "bob");
        // The long name is a part of the cursor, and the next page accepts it.
        f.user(16, "z@x.io", &format!("\"q\u{201c}{}", "\u{fc}".repeat(2000)));
        let mut got = Vec::new();
        let mut cursor = String::new();
        for _ in 0..4 {
            let page = sorted_search(&f, &cursor, 1, SortRequest::new(1, 2)).await.unwrap();
            got.extend(ids(&page));
            match page.next_cursor {
                Some(next) => cursor = next,
                None => break,
            }
        }
        assert_eq!(got, vec![pid(14), pid(15), pid(16)]);
    }

    fn lookup_user(f: &Fixture, n: u128, email: &str) {
        let now = Utc.timestamp_opt(0, 0).unwrap();
        let user = User::new(pid(n), Email::parse(email).unwrap(), "Anna".to_string(), None, None, now, now);
        f.dir.seed_user(user.clone(), PrincipalStatus::Active);
        // The user is a member of O1, the organization of the lookup node, unless a test says otherwise.
        f.member(n, TenancyNodeRef::Organization(f.tree.o1.clone()));
    }

    fn allow_attach(f: &Fixture) {
        f.authz.allow(Action::AttachMembership, f.tree.o1.prn());
    }

    fn o1(f: &Fixture) -> String {
        f.tree.o1.prn().canonical()
    }

    #[tokio::test]
    async fn a_lookup_needs_attach_membership_on_the_node() {
        let f = fixture();
        lookup_user(&f, 10, "anna@x.io");
        let err = f.svc.lookup_for_membership(&actor(), &o1(&f), "anna@x.io").await.unwrap_err();
        assert_eq!(err, TenancyError::Forbidden);
        assert_eq!(f.authz.checks(), vec![(Action::AttachMembership, o1(&f))]);
        assert_eq!(f.dir.lookup_calls(), 0);
        assert!(f.audit.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn list_memberships_alone_does_not_open_the_lookup() {
        let f = fixture();
        lookup_user(&f, 10, "anna@x.io");
        f.authz.allow(Action::ListMemberships, f.tree.o1.prn());
        assert_eq!(f.svc.lookup_for_membership(&actor(), &o1(&f), "anna@x.io").await.unwrap_err(), TenancyError::Forbidden);
        assert!(f.audit.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_lookup_hit_returns_the_summary_and_writes_one_record() {
        let f = fixture();
        allow_attach(&f);
        lookup_user(&f, 10, "anna@x.io");
        let got = f.svc.lookup_for_membership(&actor(), &o1(&f), "anna@x.io").await.unwrap();
        assert_eq!(got.principal_id, pid(10));
        assert_eq!(got.email, "anna@x.io");
        assert_eq!(got.display_name, "Anna");
        let entries = f.audit.0.lock().unwrap();
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.action, LOOKUP_AUDIT_ACTION);
        assert_eq!(e.resource_prn, Some(o1(&f)));
        assert_eq!(e.actor_prn, Some(actor().canonical()));
        assert_eq!(e.outcome, AuditOutcome::Committed);
        assert!(e.determining_policies.is_empty());
        assert_eq!(e.detail, serde_json::json!({"email": "anna@x.io", "found": true, "user_prn": pid(10).canonical()}));
        assert_eq!(f.uow.commits(), 1);
    }

    #[tokio::test]
    async fn a_user_of_another_organization_is_not_found_and_leaves_no_user_prn() {
        let f = fixture();
        allow_attach(&f);
        let now = Utc.timestamp_opt(0, 0).unwrap();
        let user = User::new(pid(10), Email::parse("anna@x.io").unwrap(), "Anna".to_string(), None, None, now, now);
        f.dir.seed_user(user.clone(), PrincipalStatus::Active);
        f.member(10, TenancyNodeRef::Organization(f.tree.o2.clone()));
        assert_eq!(f.svc.lookup_for_membership(&actor(), &o1(&f), "anna@x.io").await.unwrap_err(), TenancyError::NotFound);
        assert_eq!(f.svc.lookup_for_membership(&actor(), &o1(&f), "nobody@x.io").await.unwrap_err(), TenancyError::NotFound);
        let entries = f.audit.0.lock().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].detail, serde_json::json!({"email": "anna@x.io", "found": false}));
        assert_eq!(entries[1].detail, serde_json::json!({"email": "nobody@x.io", "found": false}));
    }

    fn seed_plain_user(f: &Fixture, n: u128, email: &str) {
        let now = Utc.timestamp_opt(0, 0).unwrap();
        f.dir
            .seed_user(User::new(pid(n), Email::parse(email).unwrap(), "Anna".to_string(), None, None, now, now), PrincipalStatus::Active);
    }

    #[tokio::test]
    async fn a_user_with_no_membership_anywhere_is_not_found() {
        let f = fixture();
        allow_attach(&f);
        seed_plain_user(&f, 10, "anna@x.io");
        assert_eq!(f.svc.lookup_for_membership(&actor(), &o1(&f), "anna@x.io").await.unwrap_err(), TenancyError::NotFound);
    }

    #[tokio::test]
    async fn an_account_of_another_organization_does_not_change_the_answer_for_a_case_variant() {
        let f = fixture();
        allow_attach(&f);
        lookup_user(&f, 10, "anna@x.io");
        seed_plain_user(&f, 11, "Anna@x.io");
        f.member(11, TenancyNodeRef::Organization(f.tree.o2.clone()));
        for email in ["ANNA@x.io", "Anna@x.io", "anna@x.io"] {
            assert_eq!(f.svc.lookup_for_membership(&actor(), &o1(&f), email).await.unwrap().principal_id, pid(10), "{email}");
        }
    }

    #[tokio::test]
    async fn a_member_of_the_organization_is_found_from_a_team_and_a_project() {
        let f = fixture();
        lookup_user(&f, 10, "anna@x.io");
        for node in [f.tree.t1.prn().canonical(), f.tree.p1.prn().canonical()] {
            f.authz.allow(Action::AttachMembership, &Prn::parse(&node).unwrap());
            assert_eq!(f.svc.lookup_for_membership(&actor(), &node, "anna@x.io").await.unwrap().principal_id, pid(10));
        }
    }

    #[tokio::test]
    async fn an_exact_match_wins_over_a_match_in_other_letter_case() {
        let f = fixture();
        allow_attach(&f);
        lookup_user(&f, 10, "anna@x.io");
        lookup_user(&f, 11, "Anna@x.io");
        let got = f.svc.lookup_for_membership(&actor(), &o1(&f), "Anna@x.io").await.unwrap();
        assert_eq!(got.principal_id, pid(11));
    }

    #[tokio::test]
    async fn one_match_in_other_letter_case_is_returned() {
        let f = fixture();
        allow_attach(&f);
        lookup_user(&f, 10, "anna@x.io");
        let got = f.svc.lookup_for_membership(&actor(), &o1(&f), "ANNA@x.io").await.unwrap();
        assert_eq!(got.principal_id, pid(10));
        let entries = f.audit.0.lock().unwrap();
        assert_eq!(entries[0].detail["found"], true);
    }

    #[tokio::test]
    async fn two_matches_in_other_letter_case_are_not_found() {
        let f = fixture();
        allow_attach(&f);
        lookup_user(&f, 10, "anna@x.io");
        lookup_user(&f, 11, "Anna@x.io");
        let err = f.svc.lookup_for_membership(&actor(), &o1(&f), "ANNA@x.io").await.unwrap_err();
        assert_eq!(err, TenancyError::NotFound);
        assert_eq!(f.audit.0.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_lookup_miss_is_not_found_and_still_writes_one_record() {
        let f = fixture();
        allow_attach(&f);
        lookup_user(&f, 10, "anna@x.io");
        let err = f.svc.lookup_for_membership(&actor(), &o1(&f), "nobody@x.io").await.unwrap_err();
        assert_eq!(err, TenancyError::NotFound);
        let entries = f.audit.0.lock().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, LOOKUP_AUDIT_ACTION);
        assert_eq!(entries[0].detail, serde_json::json!({"email": "nobody@x.io", "found": false}));
        assert_eq!(f.uow.commits(), 1);
    }

    #[tokio::test]
    async fn a_malformed_email_is_invalid_and_writes_no_record() {
        let f = fixture();
        allow_attach(&f);
        let err = f.svc.lookup_for_membership(&actor(), &o1(&f), "not-an-email").await.unwrap_err();
        assert!(matches!(err, TenancyError::InvalidEmail(_)), "{err:?}");
        assert!(f.audit.0.lock().unwrap().is_empty());
        assert_eq!(f.uow.commits(), 0);
    }

    #[tokio::test]
    async fn an_unknown_node_is_not_found_and_writes_no_record() {
        let f = fixture();
        let unknown = OrganizationId::from_uuid(Uuid::from_u128(999));
        let err = f.svc.lookup_for_membership(&actor(), &unknown.prn().canonical(), "anna@x.io").await.unwrap_err();
        assert_eq!(err, TenancyError::NotFound);
        assert!(f.audit.0.lock().unwrap().is_empty());
        assert_eq!(f.dir.lookup_calls(), 0);
    }

    #[tokio::test]
    async fn a_failed_audit_write_fails_the_lookup_and_returns_no_user() {
        let f = fixture_with(Some(Arc::new(FailingRecord)));
        allow_attach(&f);
        lookup_user(&f, 10, "anna@x.io");
        let err = f.svc.lookup_for_membership(&actor(), &o1(&f), "anna@x.io").await.unwrap_err();
        assert_eq!(err, TenancyError::AuditStoreUnavailable);
        assert_eq!(f.uow.commits(), 0);
    }

    #[tokio::test]
    async fn a_failed_audit_write_is_logged_at_error_without_the_email() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let f = fixture_with(Some(Arc::new(FailingRecord)));
        allow_attach(&f);
        lookup_user(&f, 10, "anna@x.io");
        f.svc.lookup_for_membership(&actor(), &o1(&f), "anna@x.io").await.unwrap_err();
        let text = logs.text();
        let errors: Vec<&str> = text.lines().filter(|l| l.contains("ERROR") && l.contains(LOOKUP_AUDIT_ACTION)).collect();
        assert_eq!(errors.len(), 1, "{text}");
        assert!(errors[0].contains("backend error"), "{text}");
        assert!(!text.contains("anna@x.io"), "no log line holds the email: {text}");
    }
}
