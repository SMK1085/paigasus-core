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
use crate::application::auth::{AuthError, Caller, CallerKind, MANAGE_AGENTS_ACTION, authorize_org, deny_unknown, may_act_in_org};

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
    /// May the caller see the private fields (body, subject, output, prompt)?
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

    /// The org scope: is the caller an admin of `org`? `Ok(false)` only for a denied action. An
    /// outage and every other error stay errors.
    pub async fn is_admin(&self, caller: &Caller, org: Uuid) -> Result<bool, AdminError> {
        refuse_api_key(caller)?;
        match authorize_org(self.iam.as_ref(), caller, org, MANAGE_AGENTS_ACTION).await {
            Ok(()) => Ok(true),
            Err(AuthError::Forbidden) => Ok(false),
            Err(other) => Err(other.into()),
        }
    }

    /// The access to one inbox. `facts` is the row, or `None` when it does not exist or is of
    /// another org.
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

    /// The access to an inbox of an org in which `is_admin` is already known. `None` means that
    /// the inbox is not visible to the caller.
    pub async fn known(&self, caller: &Caller, admin: bool, facts: &InboxFacts) -> Option<Access> {
        if refuse_api_key(caller).is_err() {
            return None;
        }
        if is_owner(caller, facts) {
            return Some(Access::Owner);
        }
        if admin { Some(self.admin_access(facts).await) } else { None }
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
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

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
            kind: CallerKind::ApiKey { scope_prn: org_prn(org()) },
        }
    }

    /// A fake IAM. It grants the pairs `(action, org)` of `grants`. With `outage` every
    /// self-query fails with a connect error.
    struct FakeIam {
        grants: HashSet<(&'static str, Uuid)>,
        outage: bool,
        queries: AtomicUsize,
    }

    impl FakeIam {
        fn new(grants: &[(&'static str, Uuid)], outage: bool) -> Arc<Self> {
            Arc::new(Self {
                grants: grants.iter().copied().collect(),
                outage,
                queries: AtomicUsize::new(0),
            })
        }

        fn queries(&self) -> usize {
            self.queries.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl Iam for FakeIam {
        async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
            panic!("the access rule must not authenticate");
        }
        async fn introspect_token(&self, _token: &str) -> Result<IntrospectResponse, IamError> {
            panic!("the access rule must not authenticate");
        }
        async fn is_authorized_self(&self, _caller: &CallerCredential, _principal_prn: &str, action: &str, resource_prn: &str) -> Result<bool, IamError> {
            self.queries.fetch_add(1, Ordering::SeqCst);
            if self.outage {
                return Err(IamError::Connect("down".to_owned()));
            }
            Ok(self.grants.iter().any(|(a, o)| *a == action && resource_prn == org_prn(*o)))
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
    }

    /// A fake principal check. `None` is a failed lookup.
    struct FakeKinds {
        answer: Option<PrincipalKind>,
        calls: AtomicUsize,
        running: AtomicUsize,
        peak: AtomicUsize,
        slow: bool,
    }

    impl FakeKinds {
        fn build(answer: Option<PrincipalKind>, slow: bool) -> Arc<Self> {
            Arc::new(Self {
                answer,
                calls: AtomicUsize::new(0),
                running: AtomicUsize::new(0),
                peak: AtomicUsize::new(0),
                slow,
            })
        }

        fn new(answer: Option<PrincipalKind>) -> Arc<Self> {
            Self::build(answer, false)
        }

        /// A fake whose lookup yields to the runtime, so lookups overlap.
        fn slow(answer: PrincipalKind) -> Arc<Self> {
            Self::build(Some(answer), true)
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl PrincipalCheck for FakeKinds {
        async fn check(&self, _principal: &PrincipalId, _org: Uuid) -> Result<PrincipalStanding, PrincipalCheckError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(now, Ordering::SeqCst);
            if self.slow {
                for _ in 0..5 {
                    tokio::task::yield_now().await;
                }
            }
            self.running.fetch_sub(1, Ordering::SeqCst);
            match self.answer {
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
        grants: Vec<(&'static str, Uuid)>,
        /// `None`: no principal check. `Some(None)`: a failed lookup.
        kinds: Option<Option<PrincipalKind>>,
        want: Result<Access, AdminError>,
        /// The exact count of IAM calls, when the row fixes it.
        iam_queries: Option<usize>,
    }

    fn rows() -> Vec<Row> {
        let manage = vec![(MANAGE_AGENTS_ACTION, org())];
        let user = Some(Some(PrincipalKind::User));
        let sa = Some(Some(PrincipalKind::ServiceAccount));
        vec![
            Row {
                name: "owner",
                caller: oidc(&owner(), &[org()]),
                known: true,
                grants: vec![],
                kinds: user,
                want: Ok(Access::Owner),
                iam_queries: Some(0),
            },
            Row {
                name: "owner who is also admin",
                caller: oidc(&owner(), &[org()]),
                known: true,
                grants: manage.clone(),
                kinds: sa,
                want: Ok(Access::Owner),
                iam_queries: Some(0),
            },
            Row {
                name: "principal who left the org",
                caller: oidc(&owner(), &[]),
                known: true,
                grants: vec![],
                kinds: None,
                want: Err(AdminError::Forbidden),
                iam_queries: None,
            },
            Row {
                name: "admin of a person",
                caller: oidc(&stranger(), &[org()]),
                known: true,
                grants: manage.clone(),
                kinds: user,
                want: Ok(Access::Admin),
                iam_queries: None,
            },
            Row {
                name: "admin of a service account",
                caller: oidc(&stranger(), &[org()]),
                known: true,
                grants: manage.clone(),
                kinds: sa,
                want: Ok(Access::AdminServiceAccount),
                iam_queries: None,
            },
            Row {
                name: "admin with no principal check",
                caller: oidc(&stranger(), &[org()]),
                known: true,
                grants: manage.clone(),
                kinds: None,
                want: Ok(Access::Admin),
                iam_queries: None,
            },
            Row {
                name: "admin with a failed lookup",
                caller: oidc(&stranger(), &[org()]),
                known: true,
                grants: manage.clone(),
                kinds: Some(None),
                want: Ok(Access::Admin),
                iam_queries: None,
            },
            Row {
                name: "admin with an unspecified kind",
                caller: oidc(&stranger(), &[org()]),
                known: true,
                grants: manage.clone(),
                kinds: Some(Some(PrincipalKind::Unspecified)),
                want: Ok(Access::Admin),
                iam_queries: None,
            },
            Row {
                name: "org_admin with ReadAgents only",
                caller: oidc(&stranger(), &[org()]),
                known: true,
                grants: vec![(READ_AGENTS_ACTION, org())],
                kinds: user,
                want: Err(AdminError::Forbidden),
                iam_queries: None,
            },
            Row {
                name: "member",
                caller: oidc(&stranger(), &[org()]),
                known: true,
                grants: vec![],
                kinds: user,
                want: Err(AdminError::Forbidden),
                iam_queries: None,
            },
            Row {
                name: "api key of the owner",
                caller: api_key(&owner()),
                known: true,
                grants: manage.clone(),
                kinds: user,
                want: Err(AdminError::Forbidden),
                iam_queries: Some(0),
            },
            Row {
                name: "unknown inbox, admin of another org",
                caller: oidc(&stranger(), &[other_org()]),
                known: false,
                grants: vec![(MANAGE_AGENTS_ACTION, other_org())],
                kinds: None,
                want: Err(AdminError::Forbidden),
                iam_queries: None,
            },
            Row {
                name: "api key, unknown inbox",
                caller: api_key(&owner()),
                known: false,
                grants: manage,
                kinds: None,
                want: Err(AdminError::Forbidden),
                iam_queries: Some(0),
            },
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
        let iam = FakeIam::new(&[(MANAGE_AGENTS_ACTION, org())], false);
        let got = rule(&iam, None).inbox(&oidc(&owner(), &[]), Some(&facts(org(), &owner()))).await;
        assert_eq!(got, Ok(Access::Admin));
        assert_eq!(iam.queries(), 1);
    }

    #[tokio::test]
    async fn an_unknown_inbox_and_a_refused_one_give_the_same_answer() {
        let iam = FakeIam::new(&[], false);
        let caller = oidc(&stranger(), &[org()]);
        let f = facts(org(), &owner());
        let refused = rule(&iam, None).inbox(&caller, Some(&f)).await;
        let unknown = rule(&iam, None).inbox(&caller, None).await;
        assert_eq!(refused, unknown);
        assert_eq!(refused, Err(AdminError::Forbidden));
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
    async fn is_admin_is_false_only_for_a_denied_action() {
        let caller = oidc(&stranger(), &[org()]);
        let granted = FakeIam::new(&[(MANAGE_AGENTS_ACTION, org())], false);
        assert_eq!(rule(&granted, None).is_admin(&caller, org()).await, Ok(true));
        let denied = FakeIam::new(&[], false);
        assert_eq!(rule(&denied, None).is_admin(&caller, org()).await, Ok(false));
        let outage = FakeIam::new(&[], true);
        assert_eq!(rule(&outage, None).is_admin(&caller, org()).await, Err(AdminError::IamUnavailable));
        let before = granted.queries();
        assert_eq!(rule(&granted, None).is_admin(&api_key(&stranger()), org()).await, Err(AdminError::Forbidden));
        assert_eq!(granted.queries(), before, "the API key causes no IAM call");
    }

    #[tokio::test]
    async fn known_gives_the_access_for_a_known_admin_flag() {
        let iam = FakeIam::new(&[], false);
        let sa = FakeKinds::new(Some(PrincipalKind::ServiceAccount));
        let access = rule(&iam, Some(&sa));
        let f = facts(org(), &owner());
        assert_eq!(access.known(&oidc(&owner(), &[org()]), false, &f).await, Some(Access::Owner));
        assert_eq!(access.known(&oidc(&owner(), &[org()]), true, &f).await, Some(Access::Owner));
        assert_eq!(access.known(&oidc(&stranger(), &[org()]), true, &f).await, Some(Access::AdminServiceAccount));
        assert_eq!(access.known(&oidc(&stranger(), &[org()]), false, &f).await, None);
        assert_eq!(access.known(&api_key(&owner()), true, &f).await, None);
        assert_eq!(iam.queries(), 0);
    }

    #[tokio::test]
    async fn the_kind_is_cached_and_a_failure_is_not() {
        let iam = FakeIam::new(&[(MANAGE_AGENTS_ACTION, org())], false);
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
    async fn the_cache_clears_at_its_limit() {
        let iam = FakeIam::new(&[(MANAGE_AGENTS_ACTION, org())], false);
        let kinds = FakeKinds::new(Some(PrincipalKind::User));
        let access = rule(&iam, Some(&kinds));
        let caller = oidc(&stranger(), &[org()]);
        for n in 0..=KIND_CACHE_LIMIT {
            access.known(&caller, true, &facts(org(), &PrincipalId::from_uuid(u(0x1000 + n as u128)))).await;
        }
        assert_eq!(kinds.calls(), KIND_CACHE_LIMIT + 1);
        // The cleared cache holds only the last principal, so the first one needs a new lookup.
        access.known(&caller, true, &facts(org(), &PrincipalId::from_uuid(u(0x1000)))).await;
        assert_eq!(kinds.calls(), KIND_CACHE_LIMIT + 2);
    }

    #[tokio::test]
    async fn at_most_eight_kind_lookups_run_at_the_same_time() {
        let iam = FakeIam::new(&[(MANAGE_AGENTS_ACTION, org())], false);
        let kinds = FakeKinds::slow(PrincipalKind::User);
        let access = Arc::new(rule(&iam, Some(&kinds)));
        let mut set = tokio::task::JoinSet::new();
        for n in 0..40u128 {
            let access = access.clone();
            set.spawn(async move { access.known(&oidc(&stranger(), &[org()]), true, &facts(org(), &PrincipalId::from_uuid(u(0x2000 + n)))).await });
        }
        while let Some(done) = set.join_next().await {
            assert_eq!(done.unwrap(), Some(Access::Admin));
        }
        assert_eq!(kinds.calls(), 40);
        let peak = kinds.peak.load(Ordering::SeqCst);
        assert!(peak <= 8, "peak {peak}");
        assert!(peak > 1, "the lookups did not overlap, so the test proves nothing");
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
