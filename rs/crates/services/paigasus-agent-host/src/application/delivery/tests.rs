// SPDX-License-Identifier: Apache-2.0

//! The unit tests of `DeliveryAdmin`, with in-module fakes of the IAM port, the delivery store
//! and the secret port.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use async_trait::async_trait;
use jiff::Timestamp;
use jiff::civil::time;
use paigasus_agent_host_core::ids::OutboxMessageId;
use paigasus_agent_host_core::outbox::{ChannelWrite, DeadDelivery, PutChannelOutcome, QuietHours, SealedSecret, SecretError, WebhookSecret};
use paigasus_agent_host_core::ports::{IdSource, RepositoryError};
use paigasus_agent_host_core::registry::{Page, PageRequest};
use paigasus_agent_host_core::timer::BundledTzResolver;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};

use super::*;
use crate::adapters::iam::{CallerCredential, IamError};
use crate::application::auth::{CallerKind, MANAGE_AGENTS_ACTION};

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

/// An OIDC caller that is a member of `orgs`.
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

/// An API key of `principal`, scoped to `scope`.
fn api_key(principal: &PrincipalId, scope: Uuid) -> Caller {
    Caller {
        principal: principal.clone(),
        credential: CallerCredential::ApiKey("key".to_owned()),
        kind: CallerKind::ApiKey {
            scope_prn: org_prn(scope),
            key_id: "key-1".to_owned(),
        },
    }
}

// ---- the fakes ------------------------------------------------------------------------------

/// A fake of the `Iam` port. It grants `ManageAgents` on `manage_on` only, and answers
/// `caller_email` with `email`. It records each self-query as `(action, org PRN)`.
struct FakeIam {
    manage_on: Option<Uuid>,
    email: String,
    self_queries: Mutex<Vec<(String, String)>>,
    email_calls: AtomicUsize,
}

impl FakeIam {
    fn new(manage_on: Option<Uuid>, email: &str) -> Self {
        Self {
            manage_on,
            email: email.to_owned(),
            self_queries: Mutex::new(Vec::new()),
            email_calls: AtomicUsize::new(0),
        }
    }

    fn self_queries(&self) -> Vec<(String, String)> {
        self.self_queries.lock().unwrap().clone()
    }
}

#[async_trait]
impl Iam for FakeIam {
    async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        panic!("DeliveryAdmin must not authenticate");
    }

    async fn introspect_token(&self, _token: &str) -> Result<IntrospectResponse, IamError> {
        panic!("DeliveryAdmin must not authenticate");
    }

    async fn is_authorized_self(&self, _caller: &CallerCredential, _principal_prn: &str, action: &str, resource_prn: &str) -> Result<bool, IamError> {
        self.self_queries.lock().unwrap().push((action.to_owned(), resource_prn.to_owned()));
        Ok(action == MANAGE_AGENTS_ACTION && self.manage_on.is_some_and(|o| resource_prn == org_prn(o)))
    }

    async fn get_compiled_agent_policies(&self, _caller: &CallerCredential, _org_prn: &str) -> Result<crate::adapters::iam::CompiledAgentSet, IamError> {
        panic!("this fake serves no agent policies");
    }

    async fn check_agent_principal(&self, _caller: &CallerCredential, _principal_prn: &str, _org_prn: &str) -> Result<paigasus_agent_host_core::permission::PrincipalStanding, IamError> {
        panic!("this fake serves no principal check");
    }

    async fn check_principal_bind(&self, _caller: &CallerCredential, _principal_prn: &str, _org_prn: &str) -> Result<bool, IamError> {
        panic!("DeliveryAdmin must not check a bind");
    }

    async fn caller_email(&self, _caller: &CallerCredential) -> Result<String, IamError> {
        self.email_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.email.clone())
    }

    async fn list_available_models(&self, _caller: &CallerCredential) -> Result<Vec<crate::adapters::iam::AvailableModel>, IamError> {
        Ok(Vec::new())
    }
}

type Key = (Uuid, Uuid);

/// An in-memory fake of the `DeliveryStore` port. It records each call as `(name, principal)`.
#[derive(Default)]
struct FakeStore {
    inboxes: Mutex<HashSet<Key>>,
    views: Mutex<HashMap<Key, DeliveryView>>,
    sealed: Mutex<HashMap<Uuid, SealedSecret>>,
    dead: Mutex<Vec<(Key, DeadDelivery, RedriveOutcome)>>,
    redriven: Mutex<Vec<Uuid>>,
    calls: Mutex<Vec<(&'static str, Uuid)>>,
}

impl FakeStore {
    fn call(&self, name: &'static str, principal: &PrincipalId) {
        self.calls.lock().unwrap().push((name, principal.uuid()));
    }

    fn calls(&self) -> Vec<(&'static str, Uuid)> {
        self.calls.lock().unwrap().clone()
    }

    fn add_inbox(&self, org: Uuid, principal: &PrincipalId) {
        self.inboxes.lock().unwrap().insert((org, principal.uuid()));
    }

    fn add_dead(&self, org: Uuid, principal: &PrincipalId, id: Uuid, outcome: RedriveOutcome) {
        let dead = DeadDelivery {
            id,
            message: OutboxMessageId::from_uuid(u(0xF00 + id.as_u128() % 0x100)),
            channel_kind: Some(ChannelKind::Webhook),
            subject: None,
            last_error: Some("boom".to_owned()),
            created_at: Timestamp::UNIX_EPOCH,
            attempts: 3,
        };
        self.dead.lock().unwrap().push(((org, principal.uuid()), dead, outcome));
    }

    fn view(&self, org: Uuid, principal: &PrincipalId) -> DeliveryView {
        self.views
            .lock()
            .unwrap()
            .get(&(org, principal.uuid()))
            .cloned()
            .unwrap_or(DeliveryView { settings: None, channels: Vec::new() })
    }

    fn sealed_for(&self, channel: Uuid) -> Option<SealedSecret> {
        self.sealed.lock().unwrap().get(&channel).cloned()
    }
}

#[async_trait]
impl DeliveryStore for FakeStore {
    async fn has_inbox(&self, org: Uuid, principal: &PrincipalId) -> Result<bool, RepositoryError> {
        self.call("has_inbox", principal);
        Ok(self.inboxes.lock().unwrap().contains(&(org, principal.uuid())))
    }

    async fn get(&self, org: Uuid, principal: &PrincipalId) -> Result<DeliveryView, RepositoryError> {
        self.call("get", principal);
        Ok(self.view(org, principal))
    }

    async fn put_settings(&self, org: Uuid, principal: &PrincipalId, s: &DeliverySettings, by: &str) -> Result<(), RepositoryError> {
        self.call("put_settings", principal);
        let mut views = self.views.lock().unwrap();
        let view = views.entry((org, principal.uuid())).or_insert(DeliveryView { settings: None, channels: Vec::new() });
        view.settings = Some((s.clone(), Timestamp::UNIX_EPOCH, by.to_owned()));
        Ok(())
    }

    async fn put_channel(&self, org: Uuid, principal: &PrincipalId, w: &ChannelWrite, by: &str) -> Result<PutChannelOutcome, RepositoryError> {
        self.call("put_channel", principal);
        let mut views = self.views.lock().unwrap();
        let view = views.entry((org, principal.uuid())).or_insert(DeliveryView { settings: None, channels: Vec::new() });
        if let Some(existing) = view.channels.iter_mut().find(|c| c.kind == w.kind) {
            if let Some(target) = &w.target {
                existing.target = target.clone();
            }
            existing.enabled = w.enabled;
            existing.rate_limit_per_hour = w.rate_limit_per_hour;
            existing.updated_by = by.to_owned();
            return Ok(PutChannelOutcome::Updated(existing.clone()));
        }
        // No target: an update only.
        let Some(target) = w.target.clone() else {
            return Err(RepositoryError::NotFound);
        };
        // The schema CHECK: a webhook channel has a secret.
        if w.kind == ChannelKind::Webhook && w.new_secret.is_none() {
            return Err(RepositoryError::Store("delivery_channel_webhook_secret".to_owned()));
        }
        if let Some(sealed) = &w.new_secret {
            self.sealed.lock().unwrap().insert(w.new_id, sealed.clone());
        }
        let record = ChannelRecord {
            id: w.new_id,
            kind: w.kind,
            target,
            enabled: w.enabled,
            rate_limit_per_hour: w.rate_limit_per_hour,
            updated_at: Timestamp::UNIX_EPOCH,
            updated_by: by.to_owned(),
        };
        view.channels.push(record.clone());
        Ok(PutChannelOutcome::Created(record))
    }

    async fn delete_channel(&self, org: Uuid, principal: &PrincipalId, kind: ChannelKind) -> Result<bool, RepositoryError> {
        self.call("delete_channel", principal);
        let mut views = self.views.lock().unwrap();
        let Some(view) = views.get_mut(&(org, principal.uuid())) else {
            return Ok(false);
        };
        let before = view.channels.len();
        view.channels.retain(|c| c.kind != kind);
        Ok(view.channels.len() != before)
    }

    async fn rotate_secret(&self, org: Uuid, principal: &PrincipalId, channel: Uuid, sealed: &SealedSecret, _by: &str) -> Result<bool, RepositoryError> {
        self.call("rotate_secret", principal);
        let found = self.view(org, principal).channels.iter().any(|c| c.kind == ChannelKind::Webhook && c.id == channel);
        if found {
            self.sealed.lock().unwrap().insert(channel, sealed.clone());
        }
        Ok(found)
    }

    async fn channel_id(&self, org: Uuid, principal: &PrincipalId, kind: ChannelKind) -> Result<Option<Uuid>, RepositoryError> {
        self.call("channel_id", principal);
        Ok(self.view(org, principal).channels.iter().find(|c| c.kind == kind).map(|c| c.id))
    }

    async fn list_dead(&self, org: Uuid, principal: &PrincipalId, page: PageRequest) -> Result<Page<DeadDelivery>, RepositoryError> {
        self.call("list_dead", principal);
        let mut items: Vec<DeadDelivery> = self
            .dead
            .lock()
            .unwrap()
            .iter()
            .filter(|(key, d, _)| *key == (org, principal.uuid()) && page.after.is_none_or(|a| d.id > a))
            .map(|(_, d, _)| d.clone())
            .collect();
        items.sort_by_key(|d| d.id);
        let size = page.size as usize;
        let next_after = (items.len() > size).then(|| items[size - 1].id);
        items.truncate(size);
        Ok(Page { items, next_after })
    }

    async fn redrive(&self, org: Uuid, principal: &PrincipalId, delivery: Uuid) -> Result<RedriveOutcome, RepositoryError> {
        self.call("redrive", principal);
        let outcome = self
            .dead
            .lock()
            .unwrap()
            .iter()
            .find(|(key, d, _)| *key == (org, principal.uuid()) && d.id == delivery)
            .map_or(RedriveOutcome::NotFound, |(_, _, o)| *o);
        if outcome == RedriveOutcome::Redriven {
            self.redriven.lock().unwrap().push(delivery);
        }
        Ok(outcome)
    }
}

/// A fake of the secret port. A secret is 32 bytes of a counter. A sealed secret is the channel
/// ID and then the secret, so a test can read which channel it was sealed for.
#[derive(Default)]
struct FakeSecrets {
    next: AtomicU64,
}

impl WebhookSecrets for FakeSecrets {
    fn generate(&self) -> Result<WebhookSecret, SecretError> {
        let n = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(WebhookSecret::new(vec![u8::try_from(n).unwrap(); 32]))
    }

    fn seal(&self, channel: Uuid, secret: &WebhookSecret) -> Result<SealedSecret, SecretError> {
        let mut ciphertext = channel.as_bytes().to_vec();
        ciphertext.extend_from_slice(secret.as_bytes());
        Ok(SealedSecret { ciphertext, key_id: "k1".to_owned() })
    }

    fn open(&self, _channel: Uuid, _sealed: &[u8]) -> Result<WebhookSecret, SecretError> {
        panic!("DeliveryAdmin never opens a secret");
    }
}

/// IDs from a counter, from `0x1000` up.
#[derive(Default)]
struct CountingIds(AtomicU64);

impl IdSource for CountingIds {
    fn new_uuid(&self) -> Uuid {
        u(0x1000 + u128::from(self.0.fetch_add(1, Ordering::SeqCst)))
    }
}

struct Rig {
    admin: DeliveryAdmin,
    store: Arc<FakeStore>,
    iam: Arc<FakeIam>,
}

/// A rig with secrets and email delivery. `me()` has an inbox in `org()`.
fn rig(iam: FakeIam) -> Rig {
    rig_with(iam, true, true)
}

fn rig_with(iam: FakeIam, secrets: bool, email_enabled: bool) -> Rig {
    let store = Arc::new(FakeStore::default());
    store.add_inbox(org(), &me());
    let iam = Arc::new(iam);
    let secrets: Option<Arc<dyn WebhookSecrets>> = if secrets { Some(Arc::new(FakeSecrets::default())) } else { None };
    let admin = DeliveryAdmin::new(
        store.clone(),
        iam.clone(),
        secrets,
        Arc::new(BundledTzResolver::new()),
        Arc::new(CountingIds::default()),
        DeliveryAdminSettings {
            allow_private_targets: false,
            email_enabled,
        },
    );
    Rig { admin, store, iam }
}

fn berlin_night() -> DeliverySettings {
    DeliverySettings {
        time_zone: "Europe/Berlin".to_owned(),
        quiet: Some(QuietHours {
            start: time(22, 0, 0, 0),
            end: time(7, 0, 0, 0),
        }),
    }
}

const HOOK: &str = "https://hooks.example.com/T0/B1/secret?x=1";

// ---- the access decision --------------------------------------------------------------------

#[tokio::test]
async fn the_principal_reads_its_own_settings() {
    let r = rig(FakeIam::new(None, ""));
    r.admin.put_settings(&oidc(&me(), &[org()]), org(), &me(), berlin_night()).await.unwrap();
    let view = r.admin.get(&oidc(&me(), &[org()]), org(), &me()).await.unwrap();
    let (settings, _, by) = view.settings.unwrap();
    assert_eq!(settings, berlin_night());
    assert_eq!(by, me().as_prn().canonical());
    assert!(r.iam.self_queries().is_empty(), "the self path calls no IsAuthorized");
}

#[tokio::test]
async fn an_oidc_caller_that_is_not_a_member_cannot_use_the_self_path() {
    let r = rig(FakeIam::new(None, ""));
    let err = r.admin.get(&oidc(&me(), &[other_org()]), org(), &me()).await.unwrap_err();
    assert_eq!(err, AdminError::Forbidden);
    assert_eq!(r.iam.self_queries(), vec![(MANAGE_AGENTS_ACTION.to_owned(), org_prn(org()))]);
}

#[tokio::test]
async fn an_api_key_scoped_to_another_org_cannot_use_the_self_path() {
    let r = rig(FakeIam::new(None, ""));
    let err = r.admin.get(&api_key(&me(), other_org()), org(), &me()).await.unwrap_err();
    assert_eq!(err, AdminError::Forbidden);
    assert!(!r.store.calls().iter().any(|(name, _)| *name == "get"));
}

#[tokio::test]
async fn an_api_key_scoped_to_the_org_uses_the_self_path() {
    let r = rig(FakeIam::new(None, ""));
    r.admin.get(&api_key(&me(), org()), org(), &me()).await.unwrap();
    assert!(r.iam.self_queries().is_empty());
}

#[tokio::test]
async fn the_self_path_needs_an_inbox_in_the_org() {
    // `me()` is a member of `other_org()` but has no inbox there, and is not an admin there.
    let r = rig(FakeIam::new(None, ""));
    let err = r.admin.get(&oidc(&me(), &[other_org()]), other_org(), &me()).await.unwrap_err();
    assert_eq!(err, AdminError::Forbidden);
}

#[tokio::test]
async fn an_admin_with_manage_agents_reads_another_principals_settings() {
    let r = rig(FakeIam::new(Some(org()), ""));
    r.store.add_inbox(org(), &them());
    r.admin.put_settings(&oidc(&them(), &[org()]), org(), &them(), berlin_night()).await.unwrap();
    let view = r.admin.get(&oidc(&me(), &[org()]), org(), &them()).await.unwrap();
    assert_eq!(view.settings.unwrap().0, berlin_night());
}

#[tokio::test]
async fn an_admin_change_records_the_admin() {
    let r = rig(FakeIam::new(Some(org()), ""));
    r.store.add_inbox(org(), &them());
    r.admin.put_settings(&oidc(&me(), &[org()]), org(), &them(), berlin_night()).await.unwrap();
    let view = r.admin.get(&oidc(&them(), &[org()]), org(), &them()).await.unwrap();
    assert_eq!(view.settings.unwrap().2, me().as_prn().canonical());
}

#[tokio::test]
async fn an_admin_gets_not_found_for_a_principal_with_no_inbox() {
    let r = rig(FakeIam::new(Some(org()), ""));
    let err = r.admin.get(&oidc(&me(), &[org()]), org(), &them()).await.unwrap_err();
    assert_eq!(err, AdminError::NotFound);
    assert!(!r.store.calls().iter().any(|(name, _)| *name == "get"));
}

#[tokio::test]
async fn another_principal_is_denied_with_no_leak() {
    let r = rig(FakeIam::new(None, ""));
    r.store.add_inbox(org(), &them());
    r.admin.put_settings(&oidc(&them(), &[org()]), org(), &them(), berlin_night()).await.unwrap();
    r.store.calls.lock().unwrap().clear();
    let err = r.admin.get(&oidc(&me(), &[org()]), org(), &them()).await.unwrap_err();
    assert_eq!(err, AdminError::Forbidden);
    // No read of B happened: not the settings, and not even the inbox check.
    assert_eq!(r.store.calls(), vec![]);
    // A principal with no inbox gives the same answer.
    let err = r.admin.get(&oidc(&me(), &[org()]), org(), &PrincipalId::from_uuid(u(0x99))).await.unwrap_err();
    assert_eq!(err, AdminError::Forbidden);
}

#[tokio::test]
async fn every_method_denies_another_principal() {
    let r = rig(FakeIam::new(None, ""));
    r.store.add_inbox(org(), &them());
    let c = oidc(&me(), &[org()]);
    let p = them();
    assert_eq!(r.admin.put_settings(&c, org(), &p, berlin_night()).await.unwrap_err(), AdminError::Forbidden);
    assert_eq!(
        r.admin.put_channel(&c, org(), &p, ChannelKind::Webhook, Some(HOOK.to_owned()), true, None).await.unwrap_err(),
        AdminError::Forbidden
    );
    assert_eq!(r.admin.delete_channel(&c, org(), &p, ChannelKind::Email).await.unwrap_err(), AdminError::Forbidden);
    assert_eq!(r.admin.rotate_webhook_secret(&c, org(), &p).await.unwrap_err(), AdminError::Forbidden);
    assert_eq!(r.admin.list_dead(&c, org(), &p, 0, "").await.unwrap_err(), AdminError::Forbidden);
    assert_eq!(r.admin.redrive(&c, org(), &p, u(1)).await.unwrap_err(), AdminError::Forbidden);
    assert_eq!(r.store.calls(), vec![]);
}

// ---- settings -------------------------------------------------------------------------------

#[tokio::test]
async fn an_unknown_time_zone_is_invalid() {
    let r = rig(FakeIam::new(None, ""));
    let s = DeliverySettings {
        time_zone: "Mars/Olympus".to_owned(),
        quiet: None,
    };
    let err = r.admin.put_settings(&oidc(&me(), &[org()]), org(), &me(), s).await.unwrap_err();
    assert_eq!(err, AdminError::InvalidField("time_zone"));
}

#[tokio::test]
async fn equal_quiet_hours_are_invalid() {
    let r = rig(FakeIam::new(None, ""));
    let s = DeliverySettings {
        time_zone: "UTC".to_owned(),
        quiet: Some(QuietHours {
            start: time(8, 0, 0, 0),
            end: time(8, 0, 0, 0),
        }),
    };
    let err = r.admin.put_settings(&oidc(&me(), &[org()]), org(), &me(), s).await.unwrap_err();
    assert_eq!(err, AdminError::InvalidField("quiet_hours"));
    assert!(!r.store.calls().iter().any(|(name, _)| *name == "put_settings"));
}

// ---- email channels -------------------------------------------------------------------------

#[tokio::test]
async fn self_email_uses_the_iam_email() {
    let r = rig(FakeIam::new(None, "me@x.test"));
    let saved = r.admin.put_channel(&oidc(&me(), &[org()]), org(), &me(), ChannelKind::Email, None, true, None).await.unwrap();
    assert_eq!(saved.channel.target, "me@x.test");
    assert_eq!(saved.channel.rate_limit_per_hour, 10);
    assert_eq!(saved.secret, None);
}

#[tokio::test]
async fn self_email_with_a_target_is_invalid() {
    let r = rig(FakeIam::new(None, "me@x.test"));
    let err = r
        .admin
        .put_channel(&oidc(&me(), &[org()]), org(), &me(), ChannelKind::Email, Some("other@x.test".to_owned()), true, None)
        .await
        .unwrap_err();
    assert_eq!(err, AdminError::InvalidField("target"));
    assert_eq!(r.iam.email_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn self_email_with_no_iam_email_is_a_failed_precondition() {
    let r = rig(FakeIam::new(None, ""));
    let err = r.admin.put_channel(&oidc(&me(), &[org()]), org(), &me(), ChannelKind::Email, None, true, None).await.unwrap_err();
    assert_eq!(err, AdminError::FailedPrecondition("no IAM email for this principal"));
}

#[tokio::test]
async fn an_admin_sets_any_valid_address() {
    let r = rig(FakeIam::new(Some(org()), "admin@x.test"));
    r.store.add_inbox(org(), &them());
    let c = oidc(&me(), &[org()]);
    let saved = r.admin.put_channel(&c, org(), &them(), ChannelKind::Email, Some("ops@corp.test".to_owned()), true, None).await.unwrap();
    assert_eq!(saved.channel.target, "ops@corp.test");
    assert_eq!(r.iam.email_calls.load(Ordering::SeqCst), 0, "the admin path does not read an IAM email");
    let err = r
        .admin
        .put_channel(&c, org(), &them(), ChannelKind::Email, Some("not an address".to_owned()), true, None)
        .await
        .unwrap_err();
    assert_eq!(err, AdminError::InvalidField("target"));
    // No address and no channel: a create needs an address.
    let sa = PrincipalId::from_uuid(u(0x30));
    r.store.add_inbox(org(), &sa);
    let err = r.admin.put_channel(&c, org(), &sa, ChannelKind::Email, None, true, None).await.unwrap_err();
    assert_eq!(err, AdminError::InvalidField("target"));
    assert!(r.store.view(org(), &sa).channels.is_empty());
}

#[tokio::test]
async fn a_service_account_email_is_set_only_by_an_admin() {
    let sa = PrincipalId::from_uuid(u(0x30));
    let r = rig(FakeIam::new(Some(org()), ""));
    r.store.add_inbox(org(), &sa);
    // The self path: the key of the service account has no IAM email.
    let err = r.admin.put_channel(&api_key(&sa, org()), org(), &sa, ChannelKind::Email, None, true, None).await.unwrap_err();
    assert_eq!(err, AdminError::FailedPrecondition("no IAM email for this principal"));
    // The admin path.
    let saved = r
        .admin
        .put_channel(&oidc(&me(), &[org()]), org(), &sa, ChannelKind::Email, Some("bot-owner@corp.test".to_owned()), true, None)
        .await
        .unwrap();
    assert_eq!(saved.channel.target, "bot-owner@corp.test");
    // The service account can now disable its own channel: the empty IAM email keeps the
    // address that the admin set.
    let saved = r.admin.put_channel(&api_key(&sa, org()), org(), &sa, ChannelKind::Email, None, false, None).await.unwrap();
    assert_eq!(saved.channel.target, "bot-owner@corp.test");
    assert!(!saved.channel.enabled);
}

#[tokio::test]
async fn no_smtp_gives_failed_precondition_for_email() {
    let r = rig_with(FakeIam::new(None, "me@x.test"), true, false);
    let err = r.admin.put_channel(&oidc(&me(), &[org()]), org(), &me(), ChannelKind::Email, None, true, None).await.unwrap_err();
    assert_eq!(err, AdminError::FailedPrecondition("email delivery is not configured"));
}

#[tokio::test]
async fn the_rate_limit_has_a_range() {
    let r = rig(FakeIam::new(None, "me@x.test"));
    let c = oidc(&me(), &[org()]);
    for (value, ok) in [(0_u32, false), (1, true), (120, true), (121, false)] {
        let got = r.admin.put_channel(&c, org(), &me(), ChannelKind::Email, None, true, Some(value)).await;
        if ok {
            assert_eq!(got.unwrap().channel.rate_limit_per_hour, value);
        } else {
            assert_eq!(got.unwrap_err(), AdminError::InvalidField("rate_limit_per_hour"), "{value}");
        }
    }
}

// ---- webhook channels -----------------------------------------------------------------------

#[tokio::test]
async fn the_webhook_secret_is_shown_once() {
    let r = rig(FakeIam::new(None, ""));
    let (c, p) = (oidc(&me(), &[org()]), me());
    let first = r
        .admin
        .put_channel(&c, org(), &p, ChannelKind::Webhook, Some("https://hooks.example.com/x".into()), true, None)
        .await
        .unwrap();
    assert!(first.secret.as_deref().unwrap().starts_with("whsec_"));
    // The secret is sealed for the ID of the new channel.
    let sealed = r.store.sealed_for(first.channel.id).expect("a sealed secret");
    assert_eq!(&sealed.ciphertext[..16], first.channel.id.as_bytes());
    let again = r
        .admin
        .put_channel(&c, org(), &p, ChannelKind::Webhook, Some("https://hooks.example.com/y".into()), true, None)
        .await
        .unwrap();
    assert!(again.secret.is_none());
    assert_eq!(again.channel.target, "https://hooks.example.com/y");
}

#[tokio::test]
async fn no_key_file_gives_failed_precondition_for_webhook() {
    let r = rig_with(FakeIam::new(None, ""), false, true);
    let (c, p) = (oidc(&me(), &[org()]), me());
    let err = r.admin.put_channel(&c, org(), &p, ChannelKind::Webhook, Some(HOOK.into()), true, None).await.unwrap_err();
    assert_eq!(err, AdminError::FailedPrecondition("webhook secrets are not configured"));
    let err = r.admin.rotate_webhook_secret(&c, org(), &p).await.unwrap_err();
    assert_eq!(err, AdminError::FailedPrecondition("webhook secrets are not configured"));
    assert!(!r.store.calls().iter().any(|(name, _)| *name == "put_channel"));
}

/// PR review: an update with no target needs the key too. A webhook channel made while the host
/// had a key cannot be enabled again after a restart without one.
#[tokio::test]
async fn no_key_file_refuses_a_webhook_update_with_no_target() {
    let keyed = rig(FakeIam::new(None, ""));
    let (c, p) = (oidc(&me(), &[org()]), me());
    keyed.admin.put_channel(&c, org(), &p, ChannelKind::Webhook, Some(HOOK.into()), false, None).await.unwrap();
    // The host restarts with no key file, on the same store.
    let keyless = DeliveryAdmin::new(
        keyed.store.clone(),
        keyed.iam.clone(),
        None,
        Arc::new(BundledTzResolver::new()),
        Arc::new(CountingIds::default()),
        DeliveryAdminSettings {
            allow_private_targets: false,
            email_enabled: true,
        },
    );
    let err = keyless.put_channel(&c, org(), &p, ChannelKind::Webhook, None, true, None).await.unwrap_err();
    assert_eq!(err, AdminError::FailedPrecondition("webhook secrets are not configured"));
    assert!(!keyed.store.view(org(), &p).channels[0].enabled, "the channel stays disabled");
}

#[tokio::test]
async fn a_private_webhook_target_is_refused_before_the_store() {
    let r = rig(FakeIam::new(None, ""));
    let err = r
        .admin
        .put_channel(&oidc(&me(), &[org()]), org(), &me(), ChannelKind::Webhook, Some("https://10.0.0.1/h".into()), true, None)
        .await
        .unwrap_err();
    assert_eq!(err, AdminError::TargetNotAllowed);
    assert!(!r.store.calls().iter().any(|(name, _)| *name == "put_channel"));
    // No target and no channel: nothing to update, and a create needs a target.
    let err = r.admin.put_channel(&oidc(&me(), &[org()]), org(), &me(), ChannelKind::Webhook, None, true, None).await.unwrap_err();
    assert_eq!(err, AdminError::TargetNotAllowed);
    assert!(r.store.view(org(), &me()).channels.is_empty());
}

#[tokio::test]
async fn an_admin_update_with_no_target_keeps_the_webhook_url() {
    let r = rig(FakeIam::new(Some(org()), ""));
    r.store.add_inbox(org(), &them());
    let owner = oidc(&them(), &[org()]);
    r.admin.put_channel(&owner, org(), &them(), ChannelKind::Webhook, Some(HOOK.into()), true, None).await.unwrap();
    // The admin disables the channel and sends no target.
    let admin = oidc(&me(), &[org()]);
    let saved = r.admin.put_channel(&admin, org(), &them(), ChannelKind::Webhook, None, false, Some(5)).await.unwrap();
    assert!(!saved.channel.enabled);
    assert_eq!(saved.channel.rate_limit_per_hour, 5);
    assert_eq!(saved.channel.target, "https://hooks.example.com", "the admin sees scheme and host");
    assert!(saved.secret.is_none());
    // The owner still reads the whole URL.
    let view = r.admin.get(&owner, org(), &them()).await.unwrap();
    assert_eq!(view.channels[0].target, HOOK);
    assert!(!view.channels[0].enabled);
}

#[tokio::test]
async fn an_admin_update_with_no_target_keeps_the_email_address() {
    let r = rig(FakeIam::new(Some(org()), ""));
    r.store.add_inbox(org(), &them());
    let admin = oidc(&me(), &[org()]);
    r.admin.put_channel(&admin, org(), &them(), ChannelKind::Email, Some("ops@corp.test".into()), true, None).await.unwrap();
    let saved = r.admin.put_channel(&admin, org(), &them(), ChannelKind::Email, None, false, None).await.unwrap();
    assert_eq!(saved.channel.target, "ops@corp.test");
    assert!(!saved.channel.enabled);
}

#[tokio::test]
async fn an_admin_sees_the_webhook_target_as_scheme_and_host() {
    let r = rig(FakeIam::new(Some(org()), ""));
    r.store.add_inbox(org(), &them());
    let admin = oidc(&me(), &[org()]);
    let saved = r.admin.put_channel(&admin, org(), &them(), ChannelKind::Webhook, Some(HOOK.into()), true, None).await.unwrap();
    assert_eq!(saved.channel.target, "https://hooks.example.com");
    assert!(saved.secret.is_some());
    let view = r.admin.get(&admin, org(), &them()).await.unwrap();
    assert_eq!(view.channels[0].target, "https://hooks.example.com");
    // The owner reads the whole target.
    let view = r.admin.get(&oidc(&them(), &[org()]), org(), &them()).await.unwrap();
    assert_eq!(view.channels[0].target, HOOK);
}

#[tokio::test]
async fn an_admin_sees_the_email_target_whole() {
    let r = rig(FakeIam::new(Some(org()), ""));
    r.store.add_inbox(org(), &them());
    let admin = oidc(&me(), &[org()]);
    r.admin.put_channel(&admin, org(), &them(), ChannelKind::Email, Some("ops@corp.test".into()), true, None).await.unwrap();
    assert_eq!(r.admin.get(&admin, org(), &them()).await.unwrap().channels[0].target, "ops@corp.test");
}

#[tokio::test]
async fn rotate_seals_for_the_channel_and_returns_a_new_secret() {
    let r = rig(FakeIam::new(None, ""));
    let (c, p) = (oidc(&me(), &[org()]), me());
    assert_eq!(r.admin.rotate_webhook_secret(&c, org(), &p).await.unwrap_err(), AdminError::NotFound);
    let first = r.admin.put_channel(&c, org(), &p, ChannelKind::Webhook, Some(HOOK.into()), true, None).await.unwrap();
    let rotated = r.admin.rotate_webhook_secret(&c, org(), &p).await.unwrap();
    assert!(rotated.starts_with("whsec_"));
    assert_ne!(Some(rotated), first.secret);
    let sealed = r.store.sealed_for(first.channel.id).unwrap();
    assert_eq!(&sealed.ciphertext[..16], first.channel.id.as_bytes());
    assert_eq!(sealed.ciphertext[16], 2, "the second generated secret");
}

#[tokio::test]
async fn delete_of_a_missing_channel_is_not_found() {
    let r = rig(FakeIam::new(None, "me@x.test"));
    let c = oidc(&me(), &[org()]);
    assert_eq!(r.admin.delete_channel(&c, org(), &me(), ChannelKind::Email).await.unwrap_err(), AdminError::NotFound);
    r.admin.put_channel(&c, org(), &me(), ChannelKind::Email, None, true, None).await.unwrap();
    r.admin.delete_channel(&c, org(), &me(), ChannelKind::Email).await.unwrap();
    assert!(r.admin.get(&c, org(), &me()).await.unwrap().channels.is_empty());
}

// ---- dead deliveries ------------------------------------------------------------------------

#[tokio::test]
async fn list_dead_pages_with_a_token_of_the_principal() {
    let r = rig(FakeIam::new(None, ""));
    let c = oidc(&me(), &[org()]);
    for n in 1..=3 {
        r.store.add_dead(org(), &me(), u(n), RedriveOutcome::Redriven);
    }
    let (items, next) = r.admin.list_dead(&c, org(), &me(), 2, "").await.unwrap();
    assert_eq!(items.iter().map(|d| d.id).collect::<Vec<_>>(), vec![u(1), u(2)]);
    let next = next.expect("a next page");
    let (items, after) = r.admin.list_dead(&c, org(), &me(), 2, &next).await.unwrap();
    assert_eq!(items.iter().map(|d| d.id).collect::<Vec<_>>(), vec![u(3)]);
    assert_eq!(after, None);
    // Local review: the token is bound to the org too. The same principal's list in another org
    // refuses it.
    r.store.add_inbox(other_org(), &me());
    let both = oidc(&me(), &[org(), other_org()]);
    assert_eq!(r.admin.list_dead(&both, other_org(), &me(), 2, &next).await.unwrap_err(), AdminError::InvalidPageToken);
    assert_eq!(r.admin.list_dead(&both, org(), &me(), 2, &next).await.unwrap().0.len(), 1);
    // The plain principal token of the agent API form is not valid here.
    let plain = crate::application::agents::page_token::encode(me().uuid(), false, u(2));
    assert_eq!(r.admin.list_dead(&c, org(), &me(), 2, &plain).await.unwrap_err(), AdminError::InvalidPageToken);
    // A token of another principal's list is not valid here.
    let foreign = crate::application::agents::page_token::encode(them().uuid(), false, u(2));
    assert_eq!(r.admin.list_dead(&c, org(), &me(), 2, &foreign).await.unwrap_err(), AdminError::InvalidPageToken);
    assert_eq!(r.admin.list_dead(&c, org(), &me(), 101, "").await.unwrap_err(), AdminError::InvalidPagination);
}

#[tokio::test]
async fn redrive_maps_each_outcome() {
    let r = rig(FakeIam::new(None, ""));
    let c = oidc(&me(), &[org()]);
    r.store.add_dead(org(), &me(), u(1), RedriveOutcome::Redriven);
    r.store.add_dead(org(), &me(), u(2), RedriveOutcome::ChannelDeleted);
    r.store.add_dead(org(), &me(), u(3), RedriveOutcome::NotDead);
    r.admin.redrive(&c, org(), &me(), u(1)).await.unwrap();
    assert_eq!(
        r.admin.redrive(&c, org(), &me(), u(2)).await.unwrap_err(),
        AdminError::FailedPrecondition("the channel of the delivery was deleted")
    );
    assert_eq!(r.admin.redrive(&c, org(), &me(), u(3)).await.unwrap_err(), AdminError::FailedPrecondition("the delivery is not dead"));
    assert_eq!(r.admin.redrive(&c, org(), &me(), u(4)).await.unwrap_err(), AdminError::NotFound);
}

#[tokio::test]
async fn redrive_by_an_admin_of_another_org_is_denied() {
    // The admin has ManageAgents on org B only. The delivery is in org A.
    let r = rig(FakeIam::new(Some(other_org()), ""));
    r.store.add_inbox(org(), &them());
    r.store.add_inbox(other_org(), &them());
    r.store.add_dead(org(), &them(), u(7), RedriveOutcome::Redriven);
    let admin_b = oidc(&me(), &[org(), other_org()]);
    let err = r.admin.redrive(&admin_b, org(), &them(), u(7)).await.unwrap_err();
    assert_eq!(err, AdminError::Forbidden);
    assert!(r.store.redriven.lock().unwrap().is_empty());
    assert!(!r.store.calls().iter().any(|(name, _)| *name == "redrive"));
    // Through org B, the delivery of org A is not found.
    assert_eq!(r.admin.redrive(&admin_b, other_org(), &them(), u(7)).await.unwrap_err(), AdminError::NotFound);
    assert!(r.store.redriven.lock().unwrap().is_empty());
}

// ---- the target rules -----------------------------------------------------------------------

#[test]
fn webhook_target_rules() {
    for ok in ["https://hooks.example.com/x?token=1", "https://8.8.8.8/h"] {
        assert!(parse_webhook_target(ok, false).is_ok(), "{ok}");
    }
    for bad in [
        "http://hooks.example.com/",
        "https://user:pw@hooks.example.com/",
        "https://user@hooks.example.com/",
        "https://127.0.0.1/",
        "https://[::1]/",
        "https://10.1.2.3/",
        "ftp://x.test/",
        "https://",
        "https://:443/",
        "not a url",
        "",
    ] {
        assert_eq!(parse_webhook_target(bad, false).unwrap_err(), AdminError::TargetNotAllowed, "{bad}");
    }
    assert!(parse_webhook_target("https://127.0.0.1/", true).is_ok());
    // The flag does not lift the other rules.
    assert_eq!(parse_webhook_target("http://127.0.0.1/", true).unwrap_err(), AdminError::TargetNotAllowed);
}

#[test]
fn obfuscated_ip_literals_are_refused() {
    for bad in ["https://2130706433/", "https://0x7f.1/", "https://[::ffff:10.0.0.1]/", "https://[::10.0.0.1]/", "https://0177.0.0.1/"] {
        assert_eq!(parse_webhook_target(bad, false).unwrap_err(), AdminError::TargetNotAllowed, "{bad}");
    }
}

#[test]
fn the_refusal_has_the_generic_text() {
    assert_eq!(TARGET_NOT_ALLOWED, "target not allowed or not reachable");
}

#[test]
fn the_url_is_redacted_to_scheme_and_host() {
    assert_eq!(redact_url("https://hooks.example.com/T0/B1/secret?x=1"), "https://hooks.example.com");
}

#[test]
fn email_target_rules() {
    for ok in ["ops@corp.test", "a.b+c@sub.example.com"] {
        assert_eq!(parse_email_target(ok).unwrap(), ok);
    }
    let long = format!("{}@x.test", "a".repeat(250));
    for bad in [
        "",
        "not an address",
        "@corp.test",
        "ops@",
        "ops",
        "a@b@c.test",
        "ops @corp.test",
        "ops@corp.test\n",
        "ops@corp\u{7}.test",
        // PR review: the send parses the target with `lettre`, which refuses an empty label.
        "ops@corp..test",
        "ops@.corp.test",
        long.as_str(),
    ] {
        assert_eq!(parse_email_target(bad).unwrap_err(), AdminError::InvalidField("target"), "{bad:?}");
    }
    // 254 bytes is the limit: a 64-byte local part and a long domain.
    let domain = format!("{}.{}.{}.test", "d".repeat(61), "e".repeat(61), "f".repeat(60));
    let longest = format!("{}@{domain}", "a".repeat(64));
    assert_eq!(longest.len(), 254);
    assert!(parse_email_target(&longest).is_ok(), "254 bytes is the limit");
    // Local review: SMTP limits the local part to 64 octets (RFC 5321 4.5.3.1.1).
    assert_eq!(parse_email_target(&format!("{}@x.test", "a".repeat(65))).unwrap_err(), AdminError::InvalidField("target"));
    assert_eq!(parse_email_target(&format!("{}@x.test", "a".repeat(247))).unwrap_err(), AdminError::InvalidField("target"));
}
