// SPDX-License-Identifier: Apache-2.0

//! The unit tests of `CredentialAdmin`, with in-module fakes of the IAM port, the vault port and
//! a sealer that holds one test key.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::Utc;
use paigasus_agent_host_core::permission::PrincipalStanding;
use paigasus_egress_core::seal::KeyId;
use paigasus_egress_core::{HeaderFormat, KeyRing, OpenError, Unsealer};
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use zeroize::Zeroizing;

use super::*;
use crate::adapters::http::agents::error::AgentApiError;
use crate::adapters::iam::{CallerCredential, CompiledAgentSet, IamError};
use crate::application::auth::CallerKind;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn org() -> Uuid {
    u(0xA00)
}

fn other_org() -> Uuid {
    u(0xB00)
}

fn me() -> PrincipalId {
    PrincipalId::from_uuid(u(0x10))
}

fn them() -> PrincipalId {
    PrincipalId::from_uuid(u(0x20))
}

fn org_prn(id: Uuid) -> String {
    format!("prn:pgs:iam:::organization/{id}")
}

const ROOT_SCOPE: &str = "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000";

/// An OIDC caller that is a member of `org()`.
fn oidc(principal: &PrincipalId) -> Caller {
    Caller {
        principal: principal.clone(),
        credential: CallerCredential::Bearer("token".to_owned()),
        kind: CallerKind::Oidc {
            member_orgs: vec![org()],
            issuer: String::new(),
            authorized_party: None,
        },
    }
}

/// An API key of `principal` with the scope `scope_prn`.
fn api_key(principal: &PrincipalId, scope_prn: &str) -> Caller {
    Caller {
        principal: principal.clone(),
        credential: CallerCredential::ApiKey("key".to_owned()),
        kind: CallerKind::ApiKey {
            scope_prn: scope_prn.to_owned(),
            key_id: "key-1".to_owned(),
        },
    }
}

fn limits() -> OperatorLimits {
    OperatorLimits {
        allowed_ports: vec![443],
        allow_private_cidrs: vec!["10.0.0.0/8".parse().unwrap()],
        max_credentials_per_principal: 32,
    }
}

const SECRET: &[u8] = b"s3cr3t-value-0123456789";

fn secret() -> CredentialSecret {
    CredentialSecret {
        value: Zeroizing::new(SECRET.to_vec()),
        client_secret: None,
    }
}

fn kind() -> CredentialKind {
    CredentialKind::StaticHeader {
        header: "authorization".to_owned(),
        format: HeaderFormat::Bearer,
    }
}

fn binding() -> Binding {
    Binding {
        hosts: vec!["api.example.com:443".parse().unwrap()],
        allow_wildcard: false,
        allow_private_cidrs: vec![],
        upstream_ca_pem: None,
        placeholder_env: None,
    }
}

fn draft() -> CredentialDraft {
    CredentialDraft {
        name: "gh".to_owned(),
        kind: kind(),
        binding: binding(),
        secret: secret(),
    }
}

fn private_draft(cidr: &str) -> CredentialDraft {
    let mut d = draft();
    d.binding.allow_private_cidrs = vec![cidr.parse().unwrap()];
    d
}

fn replacement() -> ReplaceDraft {
    ReplaceDraft {
        kind: kind(),
        binding: binding(),
        secret: secret(),
    }
}

// ---- the fakes ------------------------------------------------------------------------------

/// A fake of the `Iam` port. It grants the actions of `grants` on `org()` only, and answers
/// every bind check with `bind`. It records each self-query as `(action, org PRN)`.
struct FakeIam {
    grants: Vec<&'static str>,
    bind: bool,
    self_queries: Mutex<Vec<(String, String)>>,
    bind_calls: AtomicUsize,
}

impl FakeIam {
    fn new(grants: &[&'static str], bind: bool) -> Self {
        Self {
            grants: grants.to_vec(),
            bind,
            self_queries: Mutex::new(Vec::new()),
            bind_calls: AtomicUsize::new(0),
        }
    }

    fn none() -> Self {
        Self::new(&[], false)
    }

    fn self_queries(&self) -> Vec<(String, String)> {
        self.self_queries.lock().unwrap().clone()
    }

    fn bind_calls(&self) -> usize {
        self.bind_calls.load(Ordering::SeqCst)
    }

    fn clear(&self) {
        self.self_queries.lock().unwrap().clear();
        self.bind_calls.store(0, Ordering::SeqCst);
    }
}

#[async_trait]
impl Iam for FakeIam {
    async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        panic!("CredentialAdmin must not authenticate");
    }

    async fn introspect_token(&self, _token: &str) -> Result<IntrospectResponse, IamError> {
        panic!("CredentialAdmin must not authenticate");
    }

    async fn is_authorized_self(&self, _caller: &CallerCredential, _principal_prn: &str, action: &str, resource_prn: &str) -> Result<bool, IamError> {
        self.self_queries.lock().unwrap().push((action.to_owned(), resource_prn.to_owned()));
        Ok(self.grants.contains(&action) && resource_prn == org_prn(org()))
    }

    async fn get_compiled_agent_policies(&self, _caller: &CallerCredential, _org_prn: &str) -> Result<CompiledAgentSet, IamError> {
        panic!("this fake serves no agent policies");
    }

    async fn check_agent_principal(&self, _caller: &CallerCredential, _principal_prn: &str, _org_prn: &str) -> Result<PrincipalStanding, IamError> {
        panic!("this fake serves no principal check");
    }

    async fn check_principal_bind(&self, _caller: &CallerCredential, _principal_prn: &str, _org_prn: &str) -> Result<bool, IamError> {
        self.bind_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.bind)
    }

    async fn caller_email(&self, _caller: &CallerCredential) -> Result<String, IamError> {
        panic!("CredentialAdmin must not read an email");
    }

    async fn list_available_models(&self, _caller: &CallerCredential) -> Result<Vec<crate::adapters::iam::AvailableModel>, IamError> {
        Ok(Vec::new())
    }
}

/// An in-memory fake of the `CredentialVault` port. It keeps each row with its sealed blob and
/// counts the writes. `changed` makes every `update` answer `Changed`.
#[derive(Default)]
struct FakeVault {
    inboxes: Mutex<HashSet<(Uuid, Uuid)>>,
    rows: Mutex<HashMap<Uuid, (CredentialRecord, SealedBlob)>>,
    writes: AtomicUsize,
    changed: AtomicBool,
}

impl FakeVault {
    fn with_inbox(org: Uuid, principal: &PrincipalId) -> Self {
        let vault = Self::default();
        vault.inboxes.lock().unwrap().insert((org, principal.uuid()));
        vault
    }

    /// Put a row in `state` straight into the fake. It counts as no write.
    fn seed(&self, org: Uuid, principal: &PrincipalId, state: CredentialState) -> Uuid {
        let id = mint_uuid();
        let now = Utc::now();
        let record = CredentialRecord {
            id,
            org,
            principal: principal.uuid(),
            name: "seeded".to_owned(),
            kind: "static_header".to_owned(),
            generation: 1,
            display: display_columns(&kind(), &binding()),
            state,
            created_at: now,
            created_by: "seed".to_owned(),
            updated_at: now,
            updated_by: "seed".to_owned(),
        };
        let blob = SealedBlob {
            key_id: "seed".to_owned(),
            bytes: Vec::new(),
        };
        self.rows.lock().unwrap().insert(id, (record, blob));
        id
    }

    fn record(&self, id: Uuid) -> CredentialRecord {
        self.rows.lock().unwrap()[&id].0.clone()
    }

    fn blob(&self, id: Uuid) -> Vec<u8> {
        self.rows.lock().unwrap()[&id].1.bytes.clone()
    }

    fn writes(&self) -> usize {
        self.writes.load(Ordering::SeqCst)
    }

    fn rows(&self) -> usize {
        self.rows.lock().unwrap().len()
    }
}

#[async_trait]
impl CredentialVault for FakeVault {
    async fn has_inbox(&self, org: Uuid, principal: Uuid) -> Result<bool, VaultError> {
        Ok(self.inboxes.lock().unwrap().contains(&(org, principal)))
    }

    async fn create(&self, row: NewCredentialRow, _max_per_principal: u32) -> Result<CredentialRecord, VaultError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        let now = Utc::now();
        let record = CredentialRecord {
            id: row.id,
            org: row.org,
            principal: row.principal,
            name: row.name,
            kind: row.kind.to_owned(),
            generation: 1,
            display: row.display,
            state: CredentialState::Active,
            created_at: now,
            created_by: row.actor.clone(),
            updated_at: now,
            updated_by: row.actor,
        };
        self.rows.lock().unwrap().insert(row.id, (record.clone(), row.sealed));
        Ok(record)
    }

    async fn get(&self, id: Uuid) -> Result<Option<CredentialRecord>, VaultError> {
        Ok(self.rows.lock().unwrap().get(&id).map(|(r, _)| r.clone()))
    }

    async fn list(&self, org: Uuid, principal: Option<Uuid>, after: Option<Uuid>, limit: u32) -> Result<Vec<CredentialRecord>, VaultError> {
        let mut items: Vec<CredentialRecord> = self
            .rows
            .lock()
            .unwrap()
            .values()
            .map(|(r, _)| r.clone())
            .filter(|r| r.org == org && principal.is_none_or(|p| p == r.principal) && after.is_none_or(|a| r.id > a))
            .collect();
        items.sort_by_key(|r| r.id);
        items.truncate(usize::try_from(limit).unwrap());
        Ok(items)
    }

    async fn update(&self, id: Uuid, name: Option<&str>, state: Option<StateChange>, actor: &str) -> Result<CredentialRecord, VaultError> {
        if self.changed.load(Ordering::SeqCst) {
            return Err(VaultError::Changed);
        }
        let mut rows = self.rows.lock().unwrap();
        let (record, _) = rows.get_mut(&id).ok_or(VaultError::NotFound)?;
        if let Some(change) = state {
            if record.state != change.from {
                return Err(VaultError::Changed);
            }
            record.state = change.to;
        }
        if let Some(name) = name {
            name.clone_into(&mut record.name);
        }
        actor.clone_into(&mut record.updated_by);
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(record.clone())
    }

    async fn replace(&self, row: ReplaceCredentialRow, seen_generation: i64) -> Result<CredentialRecord, VaultError> {
        let mut rows = self.rows.lock().unwrap();
        let (record, blob) = rows.get_mut(&row.id).ok_or(VaultError::NotFound)?;
        if record.generation != seen_generation {
            return Err(VaultError::Changed);
        }
        record.generation += 1;
        row.kind.clone_into(&mut record.kind);
        record.display = row.display;
        if record.state != CredentialState::Disabled {
            record.state = CredentialState::Active;
        }
        *blob = row.sealed;
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(record.clone())
    }

    async fn delete(&self, id: Uuid) -> Result<bool, VaultError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(self.rows.lock().unwrap().remove(&id).is_some())
    }
}

/// The test key. It is not a secret.
const TEST_KEY: [u8; 32] = [9; 32];

/// A sealer with one in-memory key. It records the AAD of every call; `fail` makes it answer
/// `Unavailable`, and `refuse` makes it answer `Refused`.
struct RingSealer {
    ring: KeyRing,
    calls: Mutex<Vec<CredentialAad>>,
    fail: AtomicBool,
    refuse: AtomicBool,
}

impl RingSealer {
    fn new() -> Self {
        Self {
            ring: KeyRing::new(vec![Zeroizing::new(TEST_KEY)], &KeyId::of(&TEST_KEY).to_hex()).unwrap(),
            calls: Mutex::new(Vec::new()),
            fail: AtomicBool::new(false),
            refuse: AtomicBool::new(false),
        }
    }

    fn calls(&self) -> Vec<CredentialAad> {
        self.calls.lock().unwrap().clone()
    }

    fn open(&self, aad: &CredentialAad, blob: &[u8]) -> Result<SealedCredential, OpenError> {
        SealedCredential::from_plaintext(&self.ring.open(aad, blob)?)
    }
}

#[async_trait]
impl Sealer for RingSealer {
    async fn seal(&self, aad: &CredentialAad, plaintext: Zeroizing<Vec<u8>>) -> Result<SealedBlob, SealerError> {
        self.calls.lock().unwrap().push(*aad);
        if self.fail.load(Ordering::SeqCst) {
            return Err(SealerError::Unavailable);
        }
        if self.refuse.load(Ordering::SeqCst) {
            return Err(SealerError::Refused("bad_request"));
        }
        paigasus_egress_core::seal::seal(&self.ring, &aad.encode(), &plaintext).map_err(|_| SealerError::Refused("seal_failed"))
    }
}

struct Fixture {
    iam: Arc<FakeIam>,
    vault: Arc<FakeVault>,
    sealer: Arc<RingSealer>,
    admin: CredentialAdmin,
}

fn fixture(iam: FakeIam, vault: FakeVault) -> Fixture {
    let iam = Arc::new(iam);
    let vault = Arc::new(vault);
    let sealer = Arc::new(RingSealer::new());
    let admin = CredentialAdmin::new(iam.clone(), vault.clone(), sealer.clone(), limits());
    Fixture { iam, vault, sealer, admin }
}

fn actions(iam: &FakeIam) -> Vec<String> {
    iam.self_queries().into_iter().map(|(action, _)| action).collect()
}

// ---- the owner path and the admin path ------------------------------------------------------

#[tokio::test]
async fn the_owner_creates_its_own_credential_without_iam_actions() {
    let f = fixture(FakeIam::none(), FakeVault::with_inbox(org(), &me()));
    let record = f.admin.create(&oidc(&me()), org(), me(), draft()).await.unwrap();
    assert_eq!((record.org, record.principal, record.name.as_str()), (org(), me().uuid(), "gh"));
    assert_eq!(record.id.get_version_num(), 7);
    assert!(f.iam.self_queries().is_empty());
    assert_eq!(f.iam.bind_calls(), 0);
    assert_eq!(f.vault.writes(), 1);
}

#[tokio::test]
async fn the_owner_cannot_set_private_cidrs() {
    let f = fixture(FakeIam::none(), FakeVault::with_inbox(org(), &me()));
    let err = f.admin.create(&oidc(&me()), org(), me(), private_draft("10.1.0.0/16")).await.unwrap_err();
    assert_eq!(err, AdminError::Forbidden);
    assert!(f.sealer.calls().is_empty());
    assert_eq!(f.vault.writes(), 0);
}

#[tokio::test]
async fn an_admin_owner_with_private_cidrs_uses_the_admin_path() {
    let f = fixture(FakeIam::new(&[MANAGE_CREDENTIALS_ACTION], true), FakeVault::with_inbox(org(), &me()));
    let caller = oidc(&me());
    // Every other owner condition holds, so only `sets_private_cidrs` keeps the caller off the
    // owner path.
    assert_eq!(caller.principal, me());
    assert!(may_act_in_org(&caller, org()));
    assert!(f.vault.has_inbox(org(), me().uuid()).await.unwrap());
    assert!(!is_root_scoped(&caller));

    let record = f.admin.create(&caller, org(), me(), private_draft("10.1.0.0/16")).await.unwrap();
    assert_eq!(record.display.allow_private_cidrs, vec!["10.1.0.0/16".parse::<ipnet::IpNet>().unwrap()]);
    assert_eq!(actions(&f.iam), vec![MANAGE_CREDENTIALS_ACTION.to_owned()]);
    assert_eq!(f.iam.bind_calls(), 1);
}

#[tokio::test]
async fn a_root_scoped_key_never_uses_the_owner_path() {
    let f = fixture(FakeIam::none(), FakeVault::with_inbox(org(), &me()));
    let caller = api_key(&me(), ROOT_SCOPE);
    // Every other owner condition holds, so only `is_root_scoped` keeps the caller off the owner
    // path.
    assert_eq!(caller.principal, me());
    assert!(may_act_in_org(&caller, org()));
    assert!(f.vault.has_inbox(org(), me().uuid()).await.unwrap());
    assert!(is_root_scoped(&caller));

    let err = f.admin.create(&caller, org(), me(), draft()).await.unwrap_err();
    assert_eq!(err, AdminError::Forbidden);
    assert_eq!(actions(&f.iam), vec![MANAGE_CREDENTIALS_ACTION.to_owned()]);
    assert_eq!(f.vault.writes(), 0);

    // An org-scoped key of the same principal uses the owner path.
    f.iam.clear();
    f.admin.create(&api_key(&me(), &org_prn(org())), org(), me(), draft()).await.unwrap();
    assert!(f.iam.self_queries().is_empty());
}

#[tokio::test]
async fn the_owner_path_needs_an_inbox_in_the_org() {
    let f = fixture(FakeIam::none(), FakeVault::with_inbox(other_org(), &me()));
    let err = f.admin.create(&oidc(&me()), org(), me(), draft()).await.unwrap_err();
    assert_eq!(err, AdminError::Forbidden);
    assert_eq!(actions(&f.iam), vec![MANAGE_CREDENTIALS_ACTION.to_owned()]);
    assert_eq!(f.vault.writes(), 0);
}

#[tokio::test]
async fn an_admin_create_needs_the_bind_check() {
    let f = fixture(FakeIam::new(&[MANAGE_CREDENTIALS_ACTION], false), FakeVault::with_inbox(org(), &them()));
    let err = f.admin.create(&oidc(&me()), org(), them(), draft()).await.unwrap_err();
    assert_eq!(err, AdminError::Forbidden);
    assert_eq!(f.iam.bind_calls(), 1);
    assert!(f.sealer.calls().is_empty());
    assert_eq!(f.vault.writes(), 0);

    let f = fixture(FakeIam::new(&[MANAGE_CREDENTIALS_ACTION], true), FakeVault::with_inbox(org(), &them()));
    let record = f.admin.create(&oidc(&me()), org(), them(), draft()).await.unwrap();
    assert_eq!(record.principal, them().uuid());
    assert_eq!(record.created_by, me().as_prn().canonical());
}

#[tokio::test]
async fn an_admin_disable_needs_only_manage_credentials() {
    let f = fixture(FakeIam::new(&[MANAGE_CREDENTIALS_ACTION], false), FakeVault::default());
    let id = f.vault.seed(org(), &them(), CredentialState::Active);
    let record = f.admin.update(&oidc(&me()), id, None, Some(CredentialState::Disabled)).await.unwrap();
    assert_eq!(record.state, CredentialState::Disabled);
    assert_eq!(f.iam.bind_calls(), 0);

    // A rename needs ManageCredentials only, too.
    let record = f.admin.update(&oidc(&me()), id, Some("renamed".to_owned()), None).await.unwrap();
    assert_eq!(record.name, "renamed");
    assert_eq!(f.iam.bind_calls(), 0);
}

#[tokio::test]
async fn an_admin_enable_needs_the_bind_check() {
    let f = fixture(FakeIam::new(&[MANAGE_CREDENTIALS_ACTION], false), FakeVault::default());
    let id = f.vault.seed(org(), &them(), CredentialState::Disabled);
    let err = f.admin.update(&oidc(&me()), id, None, Some(CredentialState::Active)).await.unwrap_err();
    assert_eq!(err, AdminError::Forbidden);
    assert_eq!(f.iam.bind_calls(), 1);
    assert_eq!(f.vault.record(id).state, CredentialState::Disabled);

    let f = fixture(FakeIam::new(&[MANAGE_CREDENTIALS_ACTION], true), FakeVault::default());
    let id = f.vault.seed(org(), &them(), CredentialState::Disabled);
    let record = f.admin.update(&oidc(&me()), id, None, Some(CredentialState::Active)).await.unwrap();
    assert_eq!(record.state, CredentialState::Active);
    assert_eq!(f.iam.bind_calls(), 1);
}

#[tokio::test]
async fn org_admin_reads_but_cannot_write() {
    let f = fixture(FakeIam::new(&[READ_CREDENTIALS_ACTION], true), FakeVault::with_inbox(org(), &them()));
    let id = f.vault.seed(org(), &them(), CredentialState::Active);
    let caller = oidc(&me());

    assert_eq!(f.admin.get(&caller, id).await.unwrap().id, id);
    let page = f.admin.list(&caller, org(), None, PageRequest { size: 10, after: None }).await.unwrap();
    assert_eq!(page.items.len(), 1);
    let page = f.admin.list(&caller, org(), Some(them()), PageRequest { size: 10, after: None }).await.unwrap();
    assert_eq!(page.items.len(), 1);

    assert_eq!(f.admin.create(&caller, org(), them(), draft()).await.unwrap_err(), AdminError::Forbidden);
    assert_eq!(f.admin.update(&caller, id, None, Some(CredentialState::Disabled)).await.unwrap_err(), AdminError::Forbidden);
    assert_eq!(f.admin.update(&caller, id, Some("x".to_owned()), None).await.unwrap_err(), AdminError::Forbidden);
    assert_eq!(f.admin.replace(&caller, id, replacement()).await.unwrap_err(), AdminError::Forbidden);
    assert_eq!(f.admin.delete(&caller, id).await.unwrap_err(), AdminError::Forbidden);
    assert_eq!(f.vault.writes(), 0);
    assert!(f.sealer.calls().is_empty());
}

#[tokio::test]
async fn the_owner_reads_and_deletes_its_own_credential() {
    let f = fixture(FakeIam::none(), FakeVault::with_inbox(org(), &me()));
    let caller = oidc(&me());
    let id = f.admin.create(&caller, org(), me(), draft()).await.unwrap().id;
    assert_eq!(f.admin.get(&caller, id).await.unwrap().id, id);
    let page = f.admin.list(&caller, org(), Some(me()), PageRequest { size: 10, after: None }).await.unwrap();
    assert_eq!(page.items.len(), 1);
    f.admin.delete(&caller, id).await.unwrap();
    assert_eq!(f.vault.rows(), 0);
    assert!(f.iam.self_queries().is_empty());

    // A list of every principal of the org is the admin path only.
    assert_eq!(f.admin.list(&caller, org(), None, PageRequest { size: 10, after: None }).await.unwrap_err(), AdminError::Forbidden);
}

#[tokio::test]
async fn a_list_pages_in_order_of_id() {
    let f = fixture(FakeIam::new(&[READ_CREDENTIALS_ACTION], true), FakeVault::default());
    let mut ids: Vec<Uuid> = (0..3).map(|_| f.vault.seed(org(), &them(), CredentialState::Active)).collect();
    ids.sort();
    let caller = oidc(&me());
    let first = f.admin.list(&caller, org(), None, PageRequest { size: 2, after: None }).await.unwrap();
    assert_eq!(first.items.iter().map(|r| r.id).collect::<Vec<_>>(), ids[..2]);
    assert_eq!(first.next_after, Some(ids[1]));
    let last = f.admin.list(&caller, org(), None, PageRequest { size: 2, after: first.next_after }).await.unwrap();
    assert_eq!(last.items.iter().map(|r| r.id).collect::<Vec<_>>(), ids[2..]);
    assert_eq!(last.next_after, None);
}

// ---- sealing --------------------------------------------------------------------------------

#[tokio::test]
async fn the_sealed_blob_holds_the_whole_binding_and_opens_only_with_its_aad() {
    let f = fixture(FakeIam::none(), FakeVault::with_inbox(org(), &me()));
    let mut d = draft();
    d.binding.hosts = vec!["*.example.com:443".parse().unwrap(), "api.example.org:443".parse().unwrap()];
    d.binding.allow_wildcard = true;
    d.binding.placeholder_env = Some("GITHUB_TOKEN".to_owned());
    let want = d.binding.clone();
    let record = f.admin.create(&oidc(&me()), org(), me(), d).await.unwrap();

    let aad = CredentialAad {
        id: record.id,
        org: org(),
        principal: me().uuid(),
        generation: 1,
    };
    assert_eq!(f.sealer.calls(), vec![aad]);
    let blob = f.vault.blob(record.id);
    let opened = f.sealer.open(&aad, &blob).unwrap();
    assert_eq!(opened.binding.hosts, want.hosts);
    assert_eq!(opened.binding.allow_wildcard, want.allow_wildcard);
    assert_eq!(opened.binding.placeholder_env, want.placeholder_env);
    assert_eq!(opened.binding, want);
    assert_eq!(opened.kind, kind());
    assert_eq!(&opened.secret.value[..], SECRET);

    // Another generation, another principal or another id does not open it.
    for other in [
        CredentialAad { generation: 2, ..aad },
        CredentialAad { principal: them().uuid(), ..aad },
        CredentialAad { id: u(1), ..aad },
    ] {
        assert_eq!(f.sealer.open(&other, &blob).unwrap_err(), OpenError::AuthFailed);
    }
}

#[tokio::test]
async fn an_oauth_client_credentials_secret_round_trips_through_the_seal() {
    let f = fixture(FakeIam::none(), FakeVault::with_inbox(org(), &me()));
    let mut d = draft();
    d.kind = CredentialKind::OAuthClientCredentials {
        token_url: "https://idp.example.com/token".to_owned(),
        client_id: "client-1".to_owned(),
        scopes: vec!["read".to_owned()],
        audience: Some("https://api.example.com".to_owned()),
        client_auth: Default::default(),
    };
    let want = d.kind.clone();
    let record = f.admin.create(&oidc(&me()), org(), me(), d).await.unwrap();
    assert_eq!(record.kind, "oauth_client_credentials");
    let aad = CredentialAad {
        id: record.id,
        org: org(),
        principal: me().uuid(),
        generation: 1,
    };
    let opened = f.sealer.open(&aad, &f.vault.blob(record.id)).unwrap();
    assert_eq!(opened.kind, want);
    assert_eq!(&opened.secret.value[..], SECRET);
    assert!(opened.secret.client_secret.is_none());
}

#[tokio::test]
async fn replace_seals_with_the_next_generation() {
    let f = fixture(FakeIam::none(), FakeVault::with_inbox(org(), &me()));
    let caller = oidc(&me());
    let id = f.admin.create(&caller, org(), me(), draft()).await.unwrap().id;
    let mut next = replacement();
    next.binding.hosts = vec!["api.example.net:443".parse().unwrap()];
    let record = f.admin.replace(&caller, id, next).await.unwrap();
    assert_eq!(record.generation, 2);
    assert_eq!(record.name, "gh");
    assert_eq!(record.display.hosts, vec!["api.example.net:443".parse().unwrap()]);

    let aad = CredentialAad {
        id,
        org: org(),
        principal: me().uuid(),
        generation: 2,
    };
    assert_eq!(f.sealer.calls().last(), Some(&aad));
    let opened = f.sealer.open(&aad, &f.vault.blob(id)).unwrap();
    assert_eq!(opened.binding.hosts, vec!["api.example.net:443".parse().unwrap()]);
    assert_eq!(f.sealer.open(&CredentialAad { generation: 1, ..aad }, &f.vault.blob(id)).unwrap_err(), OpenError::AuthFailed);
}

#[tokio::test]
async fn validation_errors_name_the_field_only() {
    let f = fixture(FakeIam::none(), FakeVault::with_inbox(org(), &me()));
    let caller = oidc(&me());

    let mut d = draft();
    d.binding.placeholder_env = Some("LEAKY_VALUE_PROXY".to_owned());
    let err = f.admin.create(&caller, org(), me(), d).await.unwrap_err();
    assert_eq!(err, AdminError::InvalidCredentialField("placeholder_env"));
    assert_text_free_of(&err, &["LEAKY_VALUE"]);

    let mut d = draft();
    d.secret = CredentialSecret {
        value: Zeroizing::new(b"short-leak".to_vec()),
        client_secret: None,
    };
    let err = f.admin.create(&caller, org(), me(), d).await.unwrap_err();
    assert_eq!(err, AdminError::InvalidCredentialField("secret"));
    assert_text_free_of(&err, &["short-leak"]);

    let mut d = draft();
    d.name = "Leaky Name".to_owned();
    let err = f.admin.create(&caller, org(), me(), d).await.unwrap_err();
    assert_eq!(err, AdminError::InvalidCredentialField("name"));
    assert_text_free_of(&err, &["Leaky"]);

    let id = f.admin.create(&caller, org(), me(), draft()).await.unwrap().id;
    let err = f.admin.update(&caller, id, Some("Leaky Name".to_owned()), None).await.unwrap_err();
    assert_eq!(err, AdminError::InvalidCredentialField("name"));
    assert_eq!(f.vault.writes(), 1);
    assert_eq!(f.sealer.calls().len(), 1);
}

#[tokio::test]
async fn a_cookie_header_is_an_invalid_credential_field() {
    let f = fixture(FakeIam::none(), FakeVault::with_inbox(org(), &me()));
    let mut d = draft();
    d.kind = CredentialKind::StaticHeader {
        header: "Cookie".to_owned(),
        format: HeaderFormat::Raw,
    };
    let err = f.admin.create(&oidc(&me()), org(), me(), d).await.unwrap_err();
    assert_eq!(err, AdminError::InvalidCredentialField("header"));
}

/// Neither the `Debug` of the error nor its API answer holds any of `values`.
fn assert_text_free_of(err: &AdminError, values: &[&str]) {
    let (_status, code, message, metadata) = AgentApiError(err.clone()).parts();
    let text = format!("{err:?} {code} {message} {metadata:?}");
    for value in values {
        assert!(!text.contains(value), "{text}");
    }
}

#[tokio::test]
async fn a_private_cidr_with_host_bits_is_a_field_error() {
    let f = fixture(FakeIam::new(&[MANAGE_CREDENTIALS_ACTION], true), FakeVault::with_inbox(org(), &them()));
    let err = f.admin.create(&oidc(&me()), org(), them(), private_draft("10.1.2.3/16")).await.unwrap_err();
    assert_eq!(err, AdminError::InvalidCredentialField("allow_private_cidrs"));
    assert_text_free_of(&err, &["10.1.2.3"]);
    assert!(f.sealer.calls().is_empty());
    assert_eq!(f.vault.writes(), 0);
}

#[tokio::test]
async fn a_sealer_outage_is_vault_unavailable_and_writes_nothing() {
    let f = fixture(FakeIam::none(), FakeVault::with_inbox(org(), &me()));
    let caller = oidc(&me());
    let id = f.admin.create(&caller, org(), me(), draft()).await.unwrap().id;
    f.sealer.fail.store(true, Ordering::SeqCst);

    let mut d = draft();
    d.name = "other".to_owned();
    d.binding.hosts = vec!["api.example.net:443".parse().unwrap()];
    assert_eq!(f.admin.create(&caller, org(), me(), d).await.unwrap_err(), AdminError::VaultUnavailable);
    assert_eq!(f.admin.replace(&caller, id, replacement()).await.unwrap_err(), AdminError::VaultUnavailable);
    assert_eq!(f.vault.writes(), 1);
    assert_eq!(f.vault.rows(), 1);
    assert_eq!(f.vault.record(id).generation, 1);

    // A refusal is a fault.
    f.sealer.fail.store(false, Ordering::SeqCst);
    f.sealer.refuse.store(true, Ordering::SeqCst);
    assert_eq!(f.admin.replace(&caller, id, replacement()).await.unwrap_err(), AdminError::Internal);
    assert_eq!(f.vault.writes(), 1);
}

// ---- state, unknown ids and races -----------------------------------------------------------

#[tokio::test]
async fn state_transitions() {
    use CredentialState::{Active, Disabled, NeedsReauthorization, Unreadable};
    let all = [Active, Disabled, NeedsReauthorization, Unreadable];
    for from in all {
        for to in all {
            let f = fixture(FakeIam::new(&[MANAGE_CREDENTIALS_ACTION], true), FakeVault::default());
            let id = f.vault.seed(org(), &them(), from);
            let result = f.admin.update(&oidc(&me()), id, None, Some(to)).await;
            if matches!((from, to), (Active, Disabled) | (Disabled, Active)) {
                assert_eq!(result.unwrap().state, to, "{from:?} -> {to:?}");
                assert_eq!(f.vault.writes(), 1);
            } else {
                assert_eq!(result.unwrap_err(), AdminError::InvalidCredentialField("state"), "{from:?} -> {to:?}");
                assert_eq!(f.vault.writes(), 0, "{from:?} -> {to:?}");
                assert_eq!(f.vault.record(id).state, from);
            }
        }
    }
}

#[tokio::test]
async fn an_update_with_neither_name_nor_state_writes_nothing() {
    let f = fixture(FakeIam::new(&[MANAGE_CREDENTIALS_ACTION], true), FakeVault::default());
    let id = f.vault.seed(org(), &them(), CredentialState::Active);
    let result = f.admin.update(&oidc(&me()), id, None, None).await;
    assert_eq!(result.unwrap_err(), AdminError::InvalidCredentialField("state"));
    assert_eq!(f.vault.writes(), 0);
    // A caller without access still gets the same answer as for any refused id.
    let f = fixture(FakeIam::none(), FakeVault::default());
    let id = f.vault.seed(org(), &them(), CredentialState::Active);
    assert_ne!(f.admin.update(&oidc(&me()), id, None, None).await.unwrap_err(), AdminError::InvalidCredentialField("state"));
}

#[tokio::test]
async fn an_unknown_id_is_permission_denied_like_a_refused_id() {
    let nil_org = org_prn(Uuid::nil());
    let f = fixture(FakeIam::none(), FakeVault::default());
    let caller = oidc(&me());
    let refused = f.vault.seed(org(), &them(), CredentialState::Active);
    let foreign = f.vault.seed(other_org(), &them(), CredentialState::Active);
    let unknown = u(0xDEAD);

    for id in [unknown, refused, foreign] {
        let cases = [
            ("get", f.admin.get(&caller, id).await.map(|_| ())),
            ("update", f.admin.update(&caller, id, None, Some(CredentialState::Disabled)).await.map(|_| ())),
            ("replace", f.admin.replace(&caller, id, replacement()).await.map(|_| ())),
            ("delete", f.admin.delete(&caller, id).await),
        ];
        for (op, result) in cases {
            assert_eq!(result.unwrap_err(), AdminError::Forbidden, "{op} {id}");
        }
    }
    assert_eq!(f.vault.writes(), 0);
    assert!(f.sealer.calls().is_empty());

    // The probe of an unknown id asks the action of the call, against the nil org.
    for (op, action) in [
        ("get", READ_CREDENTIALS_ACTION),
        ("update", MANAGE_CREDENTIALS_ACTION),
        ("replace", MANAGE_CREDENTIALS_ACTION),
        ("delete", MANAGE_CREDENTIALS_ACTION),
    ] {
        f.iam.clear();
        let result = match op {
            "get" => f.admin.get(&caller, unknown).await.map(|_| ()),
            "update" => f.admin.update(&caller, unknown, None, Some(CredentialState::Disabled)).await.map(|_| ()),
            "replace" => f.admin.replace(&caller, unknown, replacement()).await.map(|_| ()),
            _ => f.admin.delete(&caller, unknown).await,
        };
        assert_eq!(result.unwrap_err(), AdminError::Forbidden);
        assert_eq!(f.iam.self_queries(), vec![(action.to_owned(), nil_org.clone())], "{op}");
    }
}

#[tokio::test]
async fn an_update_from_a_stale_state_is_credential_changed() {
    let f = fixture(FakeIam::new(&[MANAGE_CREDENTIALS_ACTION], true), FakeVault::default());
    let id = f.vault.seed(org(), &them(), CredentialState::Active);
    f.vault.changed.store(true, Ordering::SeqCst);
    let err = f.admin.update(&oidc(&me()), id, None, Some(CredentialState::Disabled)).await.unwrap_err();
    assert_eq!(err, AdminError::CredentialChanged);
}

#[test]
fn a_vault_error_maps_to_its_answer() {
    let cases = [
        (VaultError::NameTaken, AdminError::CredentialConflict("name")),
        (VaultError::HostsOverlap, AdminError::CredentialConflict("hosts")),
        (VaultError::PlaceholderTaken, AdminError::CredentialConflict("placeholder_env")),
        (VaultError::LimitReached, AdminError::CredentialLimit),
        (VaultError::Changed, AdminError::CredentialChanged),
        (VaultError::NotFound, AdminError::NotFound),
        (VaultError::Store("boom".to_owned()), AdminError::StoreUnavailable),
    ];
    for (from, want) in cases {
        assert_eq!(vault_error(from), want);
    }
}

#[test]
fn only_a_root_scope_is_root_scoped() {
    assert!(is_root_scoped(&api_key(&me(), ROOT_SCOPE)));
    assert!(!is_root_scoped(&api_key(&me(), &org_prn(org()))));
    assert!(!is_root_scoped(&api_key(&me(), "not a prn")));
    assert!(!is_root_scoped(&oidc(&me())));
}
