// SPDX-License-Identifier: Apache-2.0

//! The access rule of the operator API (SMA-799 spec §3). It decides who sees private data of an
//! inbox.
//!
//! - **Owner:** the caller is the principal of the inbox and a member of its org. The owner needs
//!   no IAM call.
//! - **Admin:** the caller passes the self-query `ManageAgents` on the org of the inbox. An admin
//!   of an inbox whose principal is a service account gets [`Access::AdminServiceAccount`],
//!   because no person owns such an inbox.
//!
//! Every method refuses an API key first, before any IAM call. An unknown inbox and a refused one
//! give the same answer, also during an IAM outage.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
use paigasus_agent_host_core::permission::PrincipalKind;
use paigasus_agent_host_core::ports::PrincipalCheck;
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::adapters::iam::Iam;
use crate::application::agents::AdminError;
use crate::application::approvals::ApprovalDesk;
use crate::application::auth::{AuthError, Caller, CallerKind, MANAGE_AGENTS_ACTION, authorize_org, deny_unknown, may_act_in_org};
use crate::application::operator::{OperatorAdmin, OperatorMemory, OperatorStore, OperatorTimerStore};

/// The most kind entries that the cache holds. At the limit, the cache clears.
pub(crate) const KIND_CACHE_LIMIT: usize = 10_000;
/// The most kind lookups that run at the same time in one rule.
const KIND_LOOKUPS: usize = 8;

/// What a caller may see of an inbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// The principal of the inbox.
    Owner,
    /// An admin of the org. The admin sees no private data.
    Admin,
    /// An admin of an inbox of a service account. The admin sees the data of the owner.
    AdminServiceAccount,
}

impl Access {
    /// May the caller see the private fields of events, runs and timers (body, subject, output,
    /// notes)? Approvals do not use this method: only the owner decides an approval, and an admin
    /// of a service account never sees its approval data.
    #[must_use]
    pub fn sees_private(self) -> bool {
        matches!(self, Access::Owner | Access::AdminServiceAccount)
    }
}

/// The facts of one inbox that the access rule needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxFacts {
    pub inbox: InboxId,
    pub agent: AgentId,
    pub agent_name: String,
    pub agent_archived: bool,
    pub principal: PrincipalId,
}

/// The standing of a caller in one org. The fields are private and only
/// [`AccessRule::standing`] makes one, so the flag of one org cannot serve another org.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgStanding {
    org: Uuid,
    admin: bool,
}

impl OrgStanding {
    /// Is the caller an admin of the org?
    #[must_use]
    pub fn is_admin(&self) -> bool {
        self.admin
    }
}

/// Refuse an API key. The operator API serves an OIDC user only.
pub fn refuse_api_key(caller: &Caller) -> Result<(), AdminError> {
    match caller.kind {
        CallerKind::ApiKey { .. } => Err(AdminError::Forbidden),
        CallerKind::Oidc { .. } => Ok(()),
    }
}

/// The access rule. One value serves all callers. It holds the cache of the principal kinds.
pub struct AccessRule {
    iam: Arc<dyn Iam>,
    kinds: Option<Arc<dyn PrincipalCheck>>,
    /// `(org, principal)` to "is a service account". It holds a person or a service account,
    /// never an error and never an unspecified kind. The kind of a principal does not change.
    cache: Mutex<HashMap<(Uuid, Uuid), bool>>,
    lookups: Semaphore,
}

/// Make the one [`AccessRule`] of the host and give it to both services: the approval desk and
/// the operator API. The desk is optional, because it needs `[approvals]`. One rule means one
/// cache of the principal kinds and one limit of lookups per host. `timers` is the store of the
/// agent timers of the operator API.
#[must_use]
pub fn wire_access_rule(
    iam: &Arc<dyn Iam>,
    principals: Option<Arc<dyn PrincipalCheck>>,
    desk: Option<ApprovalDesk>,
    store: Arc<dyn OperatorStore>,
    memory: OperatorMemory,
    timers: Option<Arc<dyn OperatorTimerStore>>,
) -> (Option<Arc<ApprovalDesk>>, Arc<OperatorAdmin>) {
    let rule = Arc::new(AccessRule::new(Arc::clone(iam), principals));
    // The console asks the operator API whether the caller can decide an approval. The answer uses
    // the list of the desk, so the two cannot disagree. No desk: nobody can approve.
    let approvers = desk.as_ref().map(|desk| desk.approver_clients().clone());
    let desk = desk.map(|desk| Arc::new(desk.with_access_rule(Arc::clone(&rule))));
    let admin = OperatorAdmin::new(store, rule, memory);
    // No timer store: the timer methods answer `Internal` after the access check.
    let admin = match timers {
        Some(timers) => admin.with_timers(timers),
        None => admin,
    };
    let admin = Arc::new(match approvers {
        Some(approvers) => admin.with_approver_clients(approvers),
        None => admin,
    });
    (desk, admin)
}

impl AccessRule {
    /// `kinds` is `None` on a host with no principal check. Every principal is then a person.
    #[must_use]
    pub fn new(iam: Arc<dyn Iam>, kinds: Option<Arc<dyn PrincipalCheck>>) -> Self {
        Self {
            iam,
            kinds,
            cache: Mutex::new(HashMap::new()),
            lookups: Semaphore::new(KIND_LOOKUPS),
        }
    }

    /// The IAM link of the rule. The gRPC slot authenticates the caller with it.
    #[must_use]
    pub fn iam(&self) -> &Arc<dyn Iam> {
        &self.iam
    }

    /// The org scope: is the caller an admin of `org`? `admin` is false only for a denied action.
    /// An outage and every other error stay errors. An API key is refused.
    pub async fn standing(&self, caller: &Caller, org: Uuid) -> Result<OrgStanding, AdminError> {
        refuse_api_key(caller)?;
        match authorize_org(self.iam.as_ref(), caller, org, MANAGE_AGENTS_ACTION).await {
            Ok(()) => Ok(OrgStanding { org, admin: true }),
            Err(AuthError::Forbidden) => Ok(OrgStanding { org, admin: false }),
            Err(other) => Err(other.into()),
        }
    }

    /// The access to one inbox. `facts` is the row from [`OperatorStore::inbox_facts`], which
    /// binds the org of the request. It is `None` when the inbox does not exist or is of another
    /// org. The org of `facts` is then the org of the request.
    ///
    /// [`OperatorStore::inbox_facts`]: super::OperatorStore::inbox_facts
    pub async fn inbox(&self, caller: &Caller, facts: Option<&InboxFacts>) -> Result<Access, AdminError> {
        refuse_api_key(caller)?;
        let Some(facts) = facts else {
            return Err(deny_unknown(self.iam.as_ref(), caller, MANAGE_AGENTS_ACTION).await.into());
        };
        if is_owner(caller, facts) {
            return Ok(Access::Owner);
        }
        authorize_org(self.iam.as_ref(), caller, facts.inbox.org(), MANAGE_AGENTS_ACTION).await?;
        Ok(self.admin_access(facts).await)
    }

    /// The access to an inbox, with the standing of the caller known. `None` means that the
    /// inbox is not visible to the caller. It is always `None` when the inbox is of another org
    /// than the standing: this check comes before every other decision, the owner path included.
    pub async fn known(&self, caller: &Caller, standing: &OrgStanding, facts: &InboxFacts) -> Option<Access> {
        if facts.inbox.org() != standing.org || refuse_api_key(caller).is_err() {
            return None;
        }
        if is_owner(caller, facts) {
            return Some(Access::Owner);
        }
        if standing.admin { Some(self.admin_access(facts).await) } else { None }
    }

    /// The access of an admin. Only an admin reaches the kind lookup. A service account gives
    /// `AdminServiceAccount`. A person, an unknown kind and a failed lookup give `Admin`.
    async fn admin_access(&self, facts: &InboxFacts) -> Access {
        if self.is_service_account(facts).await { Access::AdminServiceAccount } else { Access::Admin }
    }

    async fn is_service_account(&self, facts: &InboxFacts) -> bool {
        let Some(kinds) = &self.kinds else {
            return false;
        };
        let key = (facts.inbox.org(), facts.principal.uuid());
        if let Some(known) = self.cached(key) {
            return known;
        }
        // The semaphore is never closed, so `acquire` cannot fail.
        let Ok(_permit) = self.lookups.acquire().await else {
            return false;
        };
        // A call that waited for the permit can find the answer of an earlier call.
        if let Some(known) = self.cached(key) {
            return known;
        }
        match kinds.check(&facts.principal, key.0).await {
            Ok(standing) => match standing.kind {
                PrincipalKind::ServiceAccount => self.remember(key, true),
                PrincipalKind::User => self.remember(key, false),
                // An unknown kind is not cached and counts as a person.
                PrincipalKind::Unspecified => false,
            },
            Err(_) => {
                // The error text can hold private data, so the line has none of it.
                tracing::warn!("the principal kind lookup failed; the principal counts as a person");
                false
            }
        }
    }

    fn cached(&self, key: (Uuid, Uuid)) -> Option<bool> {
        self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key).copied()
    }

    /// Store a kind and return it. At the limit, the cache clears first. The guard never lives
    /// over an await.
    fn remember(&self, key: (Uuid, Uuid), service_account: bool) -> bool {
        let mut cache = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.len() >= KIND_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(key, service_account);
        service_account
    }
}

/// The owner is the principal of the inbox, and a member of its org.
fn is_owner(caller: &Caller, facts: &InboxFacts) -> bool {
    caller.principal == facts.principal && may_act_in_org(caller, facts.inbox.org())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
    use paigasus_agent_host_core::permission::{PrincipalKind, PrincipalStanding};
    use paigasus_agent_host_core::ports::{PrincipalCheck, PrincipalCheckError};
    use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
    use uuid::Uuid;

    use super::*;
    use crate::adapters::iam::{CallerCredential, Iam, IamError};
    use crate::application::auth::{CallerKind, MANAGE_AGENTS_ACTION, READ_AGENTS_ACTION};

    fn u(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn org() -> Uuid {
        u(0xA00)
    }

    fn other_org() -> Uuid {
        u(0xB00)
    }

    fn owner() -> PrincipalId {
        PrincipalId::from_uuid(u(0x10))
    }

    fn stranger() -> PrincipalId {
        PrincipalId::from_uuid(u(0x20))
    }

    fn org_prn(id: Uuid) -> String {
        format!("prn:pgs:iam:::organization/{id}")
    }

    fn facts(org: Uuid, principal: &PrincipalId) -> InboxFacts {
        InboxFacts {
            inbox: InboxId::new(org, u(1)),
            agent: AgentId::new(org, u(2)),
            agent_name: "agent".to_owned(),
            agent_archived: false,
            principal: principal.clone(),
        }
    }

    fn oidc(principal: &PrincipalId, orgs: &[Uuid]) -> Caller {
        Caller {
            principal: principal.clone(),
            credential: CallerCredential::Bearer("token".to_owned()),
            kind: CallerKind::Oidc {
                member_orgs: orgs.to_vec(),
                issuer: String::new(),
                authorized_party: None,
            },
        }
    }

    fn api_key(principal: &PrincipalId) -> Caller {
        Caller {
            principal: principal.clone(),
            credential: CallerCredential::ApiKey("key".to_owned()),
            kind: CallerKind::ApiKey {
                scope_prn: org_prn(org()),
                key_id: "key-1".to_owned(),
            },
        }
    }

    /// One grant of the fake IAM: the principal, the action and the org.
    type Grant = (PrincipalId, &'static str, Uuid);

    /// A fake IAM. A self-query is true only when a grant matches the principal PRN, the action
    /// and the org PRN together. With `outage` every self-query fails with a connect error.
    struct FakeIam {
        grants: Vec<Grant>,
        outage: bool,
        queries: AtomicUsize,
    }

    impl FakeIam {
        fn new(grants: &[Grant], outage: bool) -> Arc<Self> {
            Arc::new(Self {
                grants: grants.to_vec(),
                outage,
                queries: AtomicUsize::new(0),
            })
        }

        fn queries(&self) -> usize {
            self.queries.load(Ordering::SeqCst)
        }
    }

    fn manage(principal: &PrincipalId, org: Uuid) -> Grant {
        (principal.clone(), MANAGE_AGENTS_ACTION, org)
    }

    #[async_trait]
    impl Iam for FakeIam {
        async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
            panic!("the access rule must not authenticate");
        }
        async fn introspect_token(&self, _token: &str) -> Result<IntrospectResponse, IamError> {
            panic!("the access rule must not authenticate");
        }
        async fn is_authorized_self(&self, _caller: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str) -> Result<bool, IamError> {
            self.queries.fetch_add(1, Ordering::SeqCst);
            if self.outage {
                return Err(IamError::Connect("down".to_owned()));
            }
            Ok(self
                .grants
                .iter()
                .any(|(p, a, o)| p.as_prn().canonical() == principal_prn && *a == action && org_prn(*o) == resource_prn))
        }
        async fn get_compiled_agent_policies(&self, _caller: &CallerCredential, _org_prn: &str) -> Result<crate::adapters::iam::CompiledAgentSet, IamError> {
            panic!("not used");
        }
        async fn check_agent_principal(&self, _caller: &CallerCredential, _principal_prn: &str, _org_prn: &str) -> Result<PrincipalStanding, IamError> {
            panic!("not used");
        }
        async fn check_principal_bind(&self, _caller: &CallerCredential, _principal_prn: &str, _org_prn: &str) -> Result<bool, IamError> {
            panic!("not used");
        }
        async fn caller_email(&self, _caller: &CallerCredential) -> Result<String, IamError> {
            panic!("not used");
        }

        async fn list_available_models(&self, _caller: &CallerCredential) -> Result<Vec<crate::adapters::iam::AvailableModel>, IamError> {
            Ok(Vec::new())
        }
    }

    /// A fake principal check. It answers by `(principal, org)`. A pair with no answer is a
    /// failed lookup. It records each call.
    struct FakeKinds {
        answers: HashMap<(Uuid, Uuid), PrincipalKind>,
        /// The answer for every pair that `answers` does not hold, or `None` for a failed lookup.
        default: Option<PrincipalKind>,
        calls: Mutex<Vec<(Uuid, Uuid)>>,
        running: AtomicUsize,
        peak: AtomicUsize,
        slow: bool,
    }

    impl FakeKinds {
        fn build(answers: HashMap<(Uuid, Uuid), PrincipalKind>, default: Option<PrincipalKind>, slow: bool) -> Arc<Self> {
            Arc::new(Self {
                answers,
                default,
                calls: Mutex::new(Vec::new()),
                running: AtomicUsize::new(0),
                peak: AtomicUsize::new(0),
                slow,
            })
        }

        /// The same answer for every principal and org. `None` is a failed lookup.
        fn new(default: Option<PrincipalKind>) -> Arc<Self> {
            Self::build(HashMap::new(), default, false)
        }

        /// A fake whose lookup yields to the runtime, so lookups overlap.
        fn slow(default: PrincipalKind) -> Arc<Self> {
            Self::build(HashMap::new(), Some(default), true)
        }

        /// Answers by `(principal, org)`. Every other pair is a failed lookup.
        fn by_pair(answers: &[((PrincipalId, Uuid), PrincipalKind)]) -> Arc<Self> {
            Self::build(answers.iter().map(|((p, o), k)| ((p.uuid(), *o), *k)).collect(), None, false)
        }

        fn calls(&self) -> usize {
            self.calls.lock().unwrap().len()
        }

        fn recorded(&self) -> Vec<(Uuid, Uuid)> {
            self.calls.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl PrincipalCheck for FakeKinds {
        async fn check(&self, principal: &PrincipalId, org: Uuid) -> Result<PrincipalStanding, PrincipalCheckError> {
            self.calls.lock().unwrap().push((principal.uuid(), org));
            let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(now, Ordering::SeqCst);
            if self.slow {
                for _ in 0..5 {
                    tokio::task::yield_now().await;
                }
            }
            self.running.fetch_sub(1, Ordering::SeqCst);
            match self.answers.get(&(principal.uuid(), org)).copied().or(self.default) {
                Some(kind) => Ok(PrincipalStanding { in_org: true, active: true, kind }),
                None => Err(PrincipalCheckError("secret detail".to_owned())),
            }
        }
    }

    fn rule(iam: &Arc<FakeIam>, kinds: Option<&Arc<FakeKinds>>) -> AccessRule {
        AccessRule::new(iam.clone(), kinds.map(|k| k.clone() as Arc<dyn PrincipalCheck>))
    }

    struct Row {
        name: &'static str,
        caller: Caller,
        known: bool,
        grants: Vec<Grant>,
        /// `None`: no principal check. `Some(None)`: a failed lookup.
        kinds: Option<Option<PrincipalKind>>,
        want: Result<Access, AdminError>,
        /// The exact count of IAM calls, when the row fixes it.
        iam_queries: Option<usize>,
    }

    fn rows() -> Vec<Row> {
        let s_manage = vec![manage(&stranger(), org())];
        let user = Some(Some(PrincipalKind::User));
        let sa = Some(Some(PrincipalKind::ServiceAccount));
        let row = |name, caller, known, grants, kinds, want, iam_queries| Row {
            name,
            caller,
            known,
            grants,
            kinds,
            want,
            iam_queries,
        };
        let forbidden = Err(AdminError::Forbidden);
        vec![
            row("owner", oidc(&owner(), &[org()]), true, vec![], user, Ok(Access::Owner), Some(0)),
            row("owner who is also admin", oidc(&owner(), &[org()]), true, vec![manage(&owner(), org())], sa, Ok(Access::Owner), Some(0)),
            row("principal who left the org", oidc(&owner(), &[]), true, vec![], None, forbidden.clone(), None),
            row("admin of a person", oidc(&stranger(), &[org()]), true, s_manage.clone(), user, Ok(Access::Admin), None),
            row(
                "admin of a service account",
                oidc(&stranger(), &[org()]),
                true,
                s_manage.clone(),
                sa,
                Ok(Access::AdminServiceAccount),
                None,
            ),
            row("admin with no principal check", oidc(&stranger(), &[org()]), true, s_manage.clone(), None, Ok(Access::Admin), None),
            row("admin with a failed lookup", oidc(&stranger(), &[org()]), true, s_manage.clone(), Some(None), Ok(Access::Admin), None),
            row(
                "admin with an unspecified kind",
                oidc(&stranger(), &[org()]),
                true,
                s_manage.clone(),
                Some(Some(PrincipalKind::Unspecified)),
                Ok(Access::Admin),
                None,
            ),
            row(
                "org_admin with ReadAgents only",
                oidc(&stranger(), &[org()]),
                true,
                vec![(stranger(), READ_AGENTS_ACTION, org())],
                user,
                forbidden.clone(),
                None,
            ),
            row("member", oidc(&stranger(), &[org()]), true, vec![], user, forbidden.clone(), None),
            row("api key of the owner", api_key(&owner()), true, vec![manage(&owner(), org())], user, forbidden.clone(), Some(0)),
            row(
                "unknown inbox, admin of another org",
                oidc(&stranger(), &[other_org()]),
                false,
                vec![manage(&stranger(), other_org())],
                None,
                forbidden.clone(),
                None,
            ),
            row("api key, unknown inbox", api_key(&owner()), false, vec![manage(&owner(), org())], None, forbidden, Some(0)),
        ]
    }

    #[tokio::test]
    async fn the_table_of_access() {
        for row in rows() {
            let iam = FakeIam::new(&row.grants, false);
            let kinds = row.kinds.map(FakeKinds::new);
            let access = rule(&iam, kinds.as_ref());
            let f = facts(org(), &owner());
            let got = access.inbox(&row.caller, row.known.then_some(&f)).await;
            assert_eq!(got, row.want, "{}", row.name);
            if let Some(n) = row.iam_queries {
                assert_eq!(iam.queries(), n, "{}: IAM calls", row.name);
            }
            if matches!(row.caller.kind, CallerKind::ApiKey { .. }) {
                assert_eq!(kinds.as_ref().map_or(0, |k| k.calls()), 0, "{}: kind lookups", row.name);
            }
        }
    }

    #[tokio::test]
    async fn an_owner_causes_no_kind_lookup() {
        let iam = FakeIam::new(&[], false);
        let kinds = FakeKinds::new(Some(PrincipalKind::User));
        let got = rule(&iam, Some(&kinds)).inbox(&oidc(&owner(), &[org()]), Some(&facts(org(), &owner()))).await;
        assert_eq!(got, Ok(Access::Owner));
        assert_eq!(kinds.calls(), 0);
    }

    #[tokio::test]
    async fn a_principal_outside_the_org_goes_on_to_the_admin_check() {
        let iam = FakeIam::new(&[manage(&owner(), org())], false);
        let got = rule(&iam, None).inbox(&oidc(&owner(), &[]), Some(&facts(org(), &owner()))).await;
        assert_eq!(got, Ok(Access::Admin));
        assert_eq!(iam.queries(), 1);
    }

    #[tokio::test]
    async fn an_unknown_inbox_and_a_refused_one_give_the_same_answer_and_the_same_iam_calls() {
        let f = facts(org(), &owner());
        // member, org_admin, admin of another org, and a caller with no org.
        let cases: Vec<(&str, Caller, Vec<Grant>)> = vec![
            ("member", oidc(&stranger(), &[org()]), vec![]),
            ("org_admin", oidc(&stranger(), &[org()]), vec![(stranger(), READ_AGENTS_ACTION, org())]),
            ("admin of another org", oidc(&stranger(), &[org(), other_org()]), vec![manage(&stranger(), other_org())]),
            ("no org", oidc(&stranger(), &[]), vec![]),
        ];
        for (name, caller, grants) in cases {
            let iam_refused = FakeIam::new(&grants, false);
            let iam_unknown = FakeIam::new(&grants, false);
            let refused = rule(&iam_refused, None).inbox(&caller, Some(&f)).await;
            let unknown = rule(&iam_unknown, None).inbox(&caller, None).await;
            assert_eq!(refused, Err(AdminError::Forbidden), "{name}");
            assert_eq!(refused, unknown, "{name}");
            assert_eq!(iam_refused.queries(), iam_unknown.queries(), "{name}: IAM calls");
        }
    }

    #[tokio::test]
    async fn an_iam_outage_gives_the_same_answer_for_a_known_and_an_unknown_inbox() {
        let iam = FakeIam::new(&[], true);
        let caller = oidc(&stranger(), &[org()]);
        let f = facts(org(), &owner());
        assert_eq!(rule(&iam, None).inbox(&caller, Some(&f)).await, Err(AdminError::IamUnavailable));
        assert_eq!(rule(&iam, None).inbox(&caller, None).await, Err(AdminError::IamUnavailable));
        // An owner needs no IAM call, so an outage does not touch the owner.
        assert_eq!(rule(&iam, None).inbox(&oidc(&owner(), &[org()]), Some(&f)).await, Ok(Access::Owner));
    }

    #[tokio::test]
    async fn standing_is_not_admin_only_for_a_denied_action() {
        let caller = oidc(&stranger(), &[org()]);
        let granted = FakeIam::new(&[manage(&stranger(), org())], false);
        let standing = rule(&granted, None).standing(&caller, org()).await.unwrap();
        assert!(standing.is_admin());
        let denied = FakeIam::new(&[], false);
        assert!(!rule(&denied, None).standing(&caller, org()).await.unwrap().is_admin());
        // A grant of the principal on another org does not make an admin of this org.
        let other = FakeIam::new(&[manage(&stranger(), other_org())], false);
        assert!(!rule(&other, None).standing(&caller, org()).await.unwrap().is_admin());
        let outage = FakeIam::new(&[], true);
        assert_eq!(rule(&outage, None).standing(&caller, org()).await, Err(AdminError::IamUnavailable));
        let before = granted.queries();
        assert_eq!(rule(&granted, None).standing(&api_key(&stranger()), org()).await, Err(AdminError::Forbidden));
        assert_eq!(granted.queries(), before, "the API key causes no IAM call");
    }

    #[tokio::test]
    async fn known_gives_the_access_for_a_known_standing() {
        let admin = FakeIam::new(&[manage(&stranger(), org()), manage(&owner(), org())], false);
        let sa = FakeKinds::new(Some(PrincipalKind::ServiceAccount));
        let access = rule(&admin, Some(&sa));
        let f = facts(org(), &owner());
        let stranger_caller = oidc(&stranger(), &[org()]);
        let owner_caller = oidc(&owner(), &[org()]);
        let yes = access.standing(&stranger_caller, org()).await.unwrap();
        let owner_yes = access.standing(&owner_caller, org()).await.unwrap();
        let none = rule(&FakeIam::new(&[], false), None).standing(&stranger_caller, org()).await.unwrap();
        assert_eq!(access.known(&owner_caller, &owner_yes, &f).await, Some(Access::Owner));
        assert_eq!(access.known(&owner_caller, &none, &f).await, Some(Access::Owner));
        assert_eq!(access.known(&stranger_caller, &yes, &f).await, Some(Access::AdminServiceAccount));
        assert_eq!(access.known(&stranger_caller, &none, &f).await, None);
        assert_eq!(access.known(&api_key(&owner()), &yes, &f).await, None);
    }

    #[tokio::test]
    async fn known_gives_none_for_an_inbox_of_another_org() {
        let iam = FakeIam::new(&[manage(&stranger(), org()), manage(&owner(), org())], false);
        let kinds = FakeKinds::new(Some(PrincipalKind::ServiceAccount));
        let access = rule(&iam, Some(&kinds));
        let admin = access.standing(&oidc(&stranger(), &[org()]), org()).await.unwrap();
        assert!(admin.is_admin());
        // An admin of org A, and a service-account inbox of org B.
        let of_b = facts(other_org(), &owner());
        assert_eq!(access.known(&oidc(&stranger(), &[org()]), &admin, &of_b).await, None);
        assert_eq!(kinds.calls(), 0, "no kind lookup for an inbox of another org");
        // The owner path does not skip the org compare: the owner of B, with the standing of A.
        let owner_standing = access.standing(&oidc(&owner(), &[org(), other_org()]), org()).await.unwrap();
        assert_eq!(access.known(&oidc(&owner(), &[org(), other_org()]), &owner_standing, &of_b).await, None);
    }

    #[tokio::test]
    async fn the_kind_is_cached_and_a_failure_is_not() {
        let iam = FakeIam::new(&[manage(&stranger(), org())], false);
        let caller = oidc(&stranger(), &[org()]);
        let f = facts(org(), &owner());
        let ok = FakeKinds::new(Some(PrincipalKind::ServiceAccount));
        let access = rule(&iam, Some(&ok));
        for _ in 0..3 {
            assert_eq!(access.inbox(&caller, Some(&f)).await, Ok(Access::AdminServiceAccount));
        }
        assert_eq!(ok.calls(), 1);
        for kind in [None, Some(PrincipalKind::Unspecified)] {
            let bad = FakeKinds::new(kind);
            let access = rule(&iam, Some(&bad));
            for _ in 0..3 {
                assert_eq!(access.inbox(&caller, Some(&f)).await, Ok(Access::Admin));
            }
            assert_eq!(bad.calls(), 3, "an error and an unspecified kind are not cached");
        }
    }

    #[tokio::test]
    async fn the_kind_and_the_cache_are_separate_for_each_org() {
        let p = owner();
        let iam = FakeIam::new(&[manage(&stranger(), org()), manage(&stranger(), other_org())], false);
        // The principal is a service account in `other_org()` only.
        let kinds = FakeKinds::by_pair(&[((p.clone(), org()), PrincipalKind::User), ((p.clone(), other_org()), PrincipalKind::ServiceAccount)]);
        let access = rule(&iam, Some(&kinds));
        let caller = oidc(&stranger(), &[org(), other_org()]);
        for _ in 0..2 {
            assert_eq!(access.inbox(&caller, Some(&facts(org(), &p))).await, Ok(Access::Admin));
            assert_eq!(access.inbox(&caller, Some(&facts(other_org(), &p))).await, Ok(Access::AdminServiceAccount));
        }
        assert_eq!(kinds.recorded(), vec![(p.uuid(), org()), (p.uuid(), other_org())], "each lookup names its own org, and each is cached");
    }

    #[tokio::test]
    async fn the_cache_clears_at_its_limit() {
        let iam = FakeIam::new(&[manage(&stranger(), org())], false);
        let kinds = FakeKinds::new(Some(PrincipalKind::User));
        let access = rule(&iam, Some(&kinds));
        let caller = oidc(&stranger(), &[org()]);
        let standing = access.standing(&caller, org()).await.unwrap();
        for n in 0..=KIND_CACHE_LIMIT {
            access.known(&caller, &standing, &facts(org(), &PrincipalId::from_uuid(u(0x1000 + n as u128)))).await;
        }
        assert_eq!(kinds.calls(), KIND_CACHE_LIMIT + 1);
        // The cleared cache holds only the last principal, so the first one needs a new lookup.
        access.known(&caller, &standing, &facts(org(), &PrincipalId::from_uuid(u(0x1000)))).await;
        assert_eq!(kinds.calls(), KIND_CACHE_LIMIT + 2);
    }

    #[tokio::test]
    async fn at_most_eight_kind_lookups_run_at_the_same_time() {
        let iam = FakeIam::new(&[manage(&stranger(), org())], false);
        let kinds = FakeKinds::slow(PrincipalKind::User);
        let access = Arc::new(rule(&iam, Some(&kinds)));
        let standing = Arc::new(access.standing(&oidc(&stranger(), &[org()]), org()).await.unwrap());
        let mut set = tokio::task::JoinSet::new();
        for n in 0..40u128 {
            let (access, standing) = (access.clone(), standing.clone());
            set.spawn(async move { access.known(&oidc(&stranger(), &[org()]), &standing, &facts(org(), &PrincipalId::from_uuid(u(0x2000 + n)))).await });
        }
        while let Some(done) = set.join_next().await {
            assert_eq!(done.unwrap(), Some(Access::Admin));
        }
        assert_eq!(kinds.calls(), 40);
        let peak = kinds.peak.load(Ordering::SeqCst);
        assert!(peak <= 8, "peak {peak}");
        assert!(peak > 1, "the lookups did not overlap, so the test proves nothing");
    }

    #[tokio::test]
    async fn twenty_calls_for_one_uncached_principal_make_at_most_eight_lookups() {
        let iam = FakeIam::new(&[manage(&stranger(), org())], false);
        let kinds = FakeKinds::slow(PrincipalKind::ServiceAccount);
        let access = Arc::new(rule(&iam, Some(&kinds)));
        let standing = Arc::new(access.standing(&oidc(&stranger(), &[org()]), org()).await.unwrap());
        let mut set = tokio::task::JoinSet::new();
        for _ in 0..20 {
            let (access, standing) = (access.clone(), standing.clone());
            set.spawn(async move { access.known(&oidc(&stranger(), &[org()]), &standing, &facts(org(), &owner())).await });
        }
        while let Some(done) = set.join_next().await {
            assert_eq!(done.unwrap(), Some(Access::AdminServiceAccount));
        }
        assert!(kinds.calls() <= 8, "lookups: {}", kinds.calls());
        let after = kinds.calls();
        access.known(&oidc(&stranger(), &[org()]), &standing, &facts(org(), &owner())).await;
        assert_eq!(kinds.calls(), after, "a later call reads the cache");
    }

    #[test]
    fn only_the_owner_and_the_service_account_admin_see_private_data() {
        assert!(Access::Owner.sees_private());
        assert!(Access::AdminServiceAccount.sees_private());
        assert!(!Access::Admin.sees_private());
    }

    #[test]
    fn refuse_api_key_refuses_a_key_and_passes_a_user() {
        assert_eq!(refuse_api_key(&api_key(&owner())), Err(AdminError::Forbidden));
        assert_eq!(refuse_api_key(&oidc(&owner(), &[org()])), Ok(()));
    }
}
