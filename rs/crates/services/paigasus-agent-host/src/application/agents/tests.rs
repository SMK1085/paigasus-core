// SPDX-License-Identifier: Apache-2.0

//! The unit tests of `AgentAdmin`, with in-module fakes of the IAM port and the registry port.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use jiff::Timestamp;
use paigasus_agent_host_core::agent::AgentDefinition;
use paigasus_agent_host_core::context::{Compaction, ContextPolicy, ContextPolicyPatch, ModelLimits, PromptCache};
use paigasus_agent_host_core::inbox::Inbox;
use paigasus_agent_host_core::registry::{FieldsCheck, Page, RegistryError};
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use tonic::Status;

use super::page_token::encode;
use super::*;
use crate::adapters::iam::{CallerCredential, IamError};
use crate::application::auth::CallerKind;

const TOKEN: &str = "caller-secret";

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn org() -> Uuid {
    u(0x500)
}

fn other_org() -> Uuid {
    u(0x600)
}

fn caller_id() -> Uuid {
    u(0x10)
}

fn principal_prn(id: Uuid) -> String {
    format!("prn:pgs:iam:::principal/{id}")
}

fn org_prn(id: Uuid) -> String {
    format!("prn:pgs:iam:::organization/{id}")
}

// ---- the fakes ------------------------------------------------------------------------------

type SelfQuery = (CallerCredential, String, String, String);

/// How the fake IAM answers a self-query.
#[derive(Clone, Copy)]
enum Answer {
    /// `true` for the listed actions on `org()` only. Every other org answers `false`.
    Grants(&'static [&'static str]),
    /// `true` for the listed actions on the given org only.
    GrantsOn(&'static [&'static str], Uuid),
    /// `true` for the listed actions on every org, the nil org included: a probe that says yes.
    GrantsEverywhere(&'static [&'static str]),
    /// `Unavailable` for every self-query.
    Outage,
}

/// How the fake IAM answers a bind check (`CheckPrincipalBind`).
#[derive(Clone, Copy)]
enum Bind {
    /// `allowed` for every principal.
    Allow,
    /// Allowed for this principal only. IAM gives the same `false` for a principal that exists
    /// and one that does not.
    Only(Uuid),
    /// `Unavailable` for every bind check.
    Outage,
}

/// One bind check as IAM received it: `(credential, principal PRN, org PRN)`.
type BindQuery = (CallerCredential, String, String);

/// A recording fake of the `Iam` port: the shape of `FakeIam` in `adapters::http::auth`. It
/// records each self-query as `(credential, principal PRN, action, org PRN)`.
struct RecordingIam {
    answer: Answer,
    bind: Bind,
    self_queries: Mutex<Vec<SelfQuery>>,
    bind_queries: Mutex<Vec<BindQuery>>,
}

impl RecordingIam {
    fn new(answer: Answer) -> Self {
        Self {
            answer,
            bind: Bind::Allow,
            self_queries: Mutex::new(Vec::new()),
            bind_queries: Mutex::new(Vec::new()),
        }
    }

    fn with_bind(mut self, bind: Bind) -> Self {
        self.bind = bind;
        self
    }

    fn bind_queries(&self) -> Vec<BindQuery> {
        self.bind_queries.lock().unwrap().clone()
    }

    fn self_queries(&self) -> Vec<SelfQuery> {
        self.self_queries.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.self_queries.lock().unwrap().clear();
    }
}

#[async_trait]
impl Iam for RecordingIam {
    async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        panic!("AgentAdmin must not authenticate");
    }

    async fn introspect_token(&self, _token: &str) -> Result<IntrospectResponse, IamError> {
        panic!("AgentAdmin must not authenticate");
    }

    async fn is_authorized_self(&self, caller: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str) -> Result<bool, IamError> {
        self.self_queries
            .lock()
            .unwrap()
            .push((caller.clone(), principal_prn.to_owned(), action.to_owned(), resource_prn.to_owned()));
        match self.answer {
            Answer::Grants(actions) => Ok(actions.contains(&action) && resource_prn == org_prn(org())),
            Answer::GrantsOn(actions, on) => Ok(actions.contains(&action) && resource_prn == org_prn(on)),
            Answer::GrantsEverywhere(actions) => Ok(actions.contains(&action)),
            Answer::Outage => Err(IamError::Rpc(Status::unavailable("fake"))),
        }
    }

    async fn get_compiled_agent_policies(&self, _caller: &CallerCredential, _org_prn: &str) -> Result<crate::adapters::iam::CompiledAgentSet, IamError> {
        panic!("this fake serves no agent policies");
    }

    async fn check_agent_principal(&self, _caller: &CallerCredential, _principal_prn: &str, _org_prn: &str) -> Result<paigasus_agent_host_core::permission::PrincipalStanding, IamError> {
        panic!("this fake serves no principal check");
    }

    async fn check_principal_bind(&self, caller: &CallerCredential, principal_prn: &str, org_prn: &str) -> Result<bool, IamError> {
        self.bind_queries.lock().unwrap().push((caller.clone(), principal_prn.to_owned(), org_prn.to_owned()));
        match self.bind {
            Bind::Allow => Ok(true),
            Bind::Only(id) => Ok(principal_prn == self::principal_prn(id)),
            Bind::Outage => Err(IamError::Rpc(Status::unavailable("fake"))),
        }
    }

    async fn caller_email(&self, _caller: &CallerCredential) -> Result<String, IamError> {
        unimplemented!("this fake serves no caller email")
    }

    async fn list_available_models(&self, _caller: &CallerCredential) -> Result<Vec<crate::adapters::iam::AvailableModel>, IamError> {
        Ok(Vec::new())
    }
}

/// An in-memory fake of the `AgentRegistry` port. It records the name of each call.
#[derive(Default)]
struct MemRegistry {
    agents: Mutex<Vec<AgentRecord>>,
    inboxes: Mutex<Vec<InboxRecord>>,
    calls: Mutex<Vec<&'static str>>,
}

impl MemRegistry {
    fn call(&self, name: &'static str) {
        self.calls.lock().unwrap().push(name);
    }

    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }

    fn writes(&self) -> Vec<&'static str> {
        self.calls()
            .into_iter()
            .filter(|c| !matches!(*c, "get" | "get_inbox" | "list" | "list_inboxes" | "gateway_org_taken"))
            .collect()
    }

    /// Store an agent directly, with no rule.
    fn seed_agent(&self, org: Uuid, id: Uuid, name: &str) -> AgentId {
        let agent = AgentId::new(org, id);
        self.agents.lock().unwrap().push(AgentRecord {
            definition: AgentDefinition {
                id: agent.clone(),
                name: name.to_owned(),
                model_id: "m1".to_owned(),
                instructions: "Be brief.".to_owned(),
                tool_names: vec![],
                context: ContextPolicy::default(),
            },
            egress_domains: Vec::new(),
            version: 1,
            created_at: Timestamp::UNIX_EPOCH,
            updated_at: Timestamp::UNIX_EPOCH,
            archived_at: None,
        });
        agent
    }

    /// Set the tool list of a stored agent directly, with no rule.
    fn set_tools(&self, agent: &AgentId, tools: &[&str]) {
        let mut agents = self.agents.lock().unwrap();
        let row = agents.iter_mut().find(|r| &r.definition.id == agent).expect("the seeded agent");
        row.definition.tool_names = tools.iter().map(|t| (*t).to_owned()).collect();
    }

    /// Set the model of a stored agent directly, with no rule.
    fn set_model(&self, agent: &AgentId, model: &str) {
        let mut agents = self.agents.lock().unwrap();
        let row = agents.iter_mut().find(|r| &r.definition.id == agent).expect("the seeded agent");
        row.definition.model_id = model.to_owned();
    }

    /// Store an inbox directly, with no rule.
    fn seed_inbox(&self, agent: &AgentId, id: Uuid, principal: Uuid) -> InboxId {
        let inbox = InboxId::new(agent.org(), id);
        self.inboxes.lock().unwrap().push(InboxRecord {
            inbox: Inbox::new(inbox.clone(), agent.clone(), PrincipalId::from_uuid(principal), Timestamp::UNIX_EPOCH).expect("inbox"),
            agent_archived_at: None,
        });
        inbox
    }
}

fn page_of<T: Clone>(mut rows: Vec<T>, page: PageRequest, id_of: impl Fn(&T) -> Uuid) -> Page<T> {
    rows.sort_by_key(&id_of);
    let rows: Vec<T> = rows.into_iter().filter(|r| page.after.is_none_or(|a| id_of(r) > a)).collect();
    let size = page.size as usize;
    let next_after = (rows.len() > size).then(|| id_of(&rows[size - 1]));
    Page {
        items: rows.into_iter().take(size).collect(),
        next_after,
    }
}

/// The one-organization rule of the gateway (SMA-851 D3) over the rows in memory: the orgs of
/// the other active agents on a gateway model.
fn check_gateway(agents: &[AgentRecord], gateway: Option<&GatewayModels>, id: &AgentId) -> Result<(), RegistryError> {
    let Some(gateway) = gateway else { return Ok(()) };
    let others: Vec<Uuid> = agents
        .iter()
        .filter(|a| &a.definition.id != id && a.archived_at.is_none() && gateway.names().contains(&a.definition.model_id))
        .map(|a| a.definition.id.org())
        .collect();
    GatewayModels::check_one_org(id.org(), &others)
}

#[async_trait]
impl AgentRegistry for MemRegistry {
    async fn create(&self, id: &AgentId, fields: &AgentFields, gateway: Option<&GatewayModels>) -> Result<AgentRecord, RegistryError> {
        self.call("create");
        let mut agents = self.agents.lock().unwrap();
        if agents.iter().any(|a| a.definition.id.org() == id.org() && a.archived_at.is_none() && a.definition.name == fields.name) {
            return Err(RegistryError::NameTaken);
        }
        check_gateway(&agents, gateway, id)?;
        let record = AgentRecord {
            definition: AgentDefinition {
                id: id.clone(),
                name: fields.name.clone(),
                model_id: fields.model_id.clone(),
                instructions: fields.instructions.clone(),
                tool_names: fields.tool_names.clone(),
                context: fields.context,
            },
            egress_domains: fields.egress_domains.clone(),
            version: 1,
            created_at: Timestamp::UNIX_EPOCH,
            updated_at: Timestamp::UNIX_EPOCH,
            archived_at: None,
        };
        agents.push(record.clone());
        Ok(record)
    }

    async fn get(&self, id: Uuid) -> Result<Option<AgentRecord>, RegistryError> {
        self.call("get");
        Ok(self.agents.lock().unwrap().iter().find(|a| a.definition.id.uuid() == id).cloned())
    }

    async fn list(&self, org: Uuid, include_archived: bool, page: PageRequest) -> Result<Page<AgentRecord>, RegistryError> {
        self.call("list");
        let rows = self
            .agents
            .lock()
            .unwrap()
            .iter()
            .filter(|a| a.definition.id.org() == org && (include_archived || a.archived_at.is_none()))
            .cloned()
            .collect();
        Ok(page_of(rows, page, |a| a.definition.id.uuid()))
    }

    async fn update(&self, id: &AgentId, version: u64, write: &AgentWrite, gateway: Option<&GatewayModels>, check: FieldsCheck<'_>) -> Result<AgentRecord, RegistryError> {
        self.call("update");
        let mut agents = self.agents.lock().unwrap();
        let row = agents.iter_mut().find(|a| &a.definition.id == id).ok_or(RegistryError::NotFound)?;
        if row.archived_at.is_some() {
            return Err(RegistryError::Archived);
        }
        if row.version != version {
            return Err(RegistryError::VersionMismatch { current: row.version });
        }
        // The merge and the check run under the lock, as the Postgres registry runs them under a row lock.
        let fields = write.clone().resolve(&row.definition.context, &row.egress_domains);
        check(&fields)?;
        let me = row.definition.id.clone();
        if agents
            .iter()
            .any(|a| a.definition.id != me && a.definition.id.org() == me.org() && a.archived_at.is_none() && a.definition.name == fields.name)
        {
            return Err(RegistryError::NameTaken);
        }
        let mut proposed = agents.clone();
        if let Some(row) = proposed.iter_mut().find(|a| a.definition.id == me) {
            row.definition.model_id = fields.model_id.clone();
        }
        check_gateway(&proposed, gateway, &me)?;
        let row = agents.iter_mut().find(|a| a.definition.id == me).expect("row");
        row.definition.name = fields.name.clone();
        row.definition.model_id = fields.model_id.clone();
        row.definition.instructions = fields.instructions.clone();
        row.definition.tool_names = fields.tool_names.clone();
        row.definition.context = fields.context;
        row.egress_domains = fields.egress_domains.clone();
        row.version += 1;
        Ok(row.clone())
    }

    async fn gateway_org_taken(&self, org: Uuid, gateway: &GatewayModels) -> Result<bool, RegistryError> {
        self.call("gateway_org_taken");
        Ok(self
            .agents
            .lock()
            .unwrap()
            .iter()
            .any(|a| a.definition.id.org() != org && a.archived_at.is_none() && gateway.names().contains(&a.definition.model_id)))
    }

    async fn archive(&self, id: &AgentId) -> Result<AgentRecord, RegistryError> {
        self.call("archive");
        let mut agents = self.agents.lock().unwrap();
        let row = agents.iter_mut().find(|a| &a.definition.id == id).ok_or(RegistryError::NotFound)?;
        let at = *row.archived_at.get_or_insert(Timestamp::UNIX_EPOCH);
        let record = row.clone();
        for i in self.inboxes.lock().unwrap().iter_mut().filter(|i| i.inbox.agent() == id) {
            i.agent_archived_at = Some(at);
        }
        Ok(record)
    }

    async fn create_inbox(&self, id: &InboxId, agent: &AgentId, principal: &PrincipalId) -> Result<InboxRecord, RegistryError> {
        self.call("create_inbox");
        let mut inboxes = self.inboxes.lock().unwrap();
        if let Some(existing) = inboxes.iter().find(|i| i.inbox.agent() == agent && i.inbox.principal() == principal) {
            return Err(RegistryError::InboxExists(existing.inbox.id().clone()));
        }
        let record = InboxRecord {
            inbox: Inbox::new(id.clone(), agent.clone(), principal.clone(), Timestamp::UNIX_EPOCH).map_err(|e| RegistryError::Store(e.to_string()))?,
            agent_archived_at: None,
        };
        inboxes.push(record.clone());
        Ok(record)
    }

    async fn get_inbox(&self, id: Uuid) -> Result<Option<InboxRecord>, RegistryError> {
        self.call("get_inbox");
        Ok(self.inboxes.lock().unwrap().iter().find(|i| i.inbox.id().uuid() == id).cloned())
    }

    async fn list_inboxes(&self, agent: &AgentId, page: PageRequest) -> Result<Page<InboxRecord>, RegistryError> {
        self.call("list_inboxes");
        let rows = self.inboxes.lock().unwrap().iter().filter(|i| i.inbox.agent() == agent).cloned().collect();
        Ok(page_of(rows, page, |i| i.inbox.id().uuid()))
    }
}

/// The capabilities of the tests: the models `m1`, `g1` and `g2`, and the tools `memory`,
/// `Bash` and the four timer tools.
/// [`gateway_harness`] makes `g1` and `g2` the gateway models.
struct FakeCapabilities;

impl RunCapabilities for FakeCapabilities {
    fn has_model(&self, model: &str) -> bool {
        matches!(model, "m1" | "g1" | "g2" | "w10k" | "w2k")
    }

    fn model_limits(&self, model: &str) -> Option<ModelLimits> {
        match model {
            // The room is the window minus the largest output: 10000 and 2000.
            "w10k" => Some(ModelLimits {
                max_output_tokens: 1_000,
                context_window_tokens: 11_000,
            }),
            "w2k" => Some(ModelLimits {
                max_output_tokens: 1_000,
                context_window_tokens: 3_000,
            }),
            _ => None,
        }
    }

    fn has_tool(&self, tool: &str) -> bool {
        matches!(tool, "memory" | "Bash" | "schedule_follow_up" | "create_schedule" | "list_timers" | "cancel_timer")
    }

    fn model_ids(&self) -> Vec<String> {
        vec!["m1".to_owned()]
    }

    fn tool_names(&self) -> Vec<String> {
        vec!["memory".to_owned(), "Bash".to_owned()]
    }
}

/// Increasing ids from `0x1000`.
#[derive(Default)]
struct CountingIds(AtomicU64);

impl IdSource for CountingIds {
    fn new_uuid(&self) -> Uuid {
        u(0x1000 + u128::from(self.0.fetch_add(1, Ordering::SeqCst)))
    }
}

struct Harness {
    admin: AgentAdmin,
    iam: Arc<RecordingIam>,
    registry: Arc<MemRegistry>,
}

fn harness(answer: Answer) -> Harness {
    harness_with(answer, GatewayModels::default())
}

/// A harness whose IAM answers the bind check as `bind` says.
fn bind_harness(bind: Bind) -> Harness {
    let mut h = harness_with(Answer::Grants(BOTH), GatewayModels::default());
    let iam = Arc::new(RecordingIam::new(Answer::Grants(BOTH)).with_bind(bind));
    h.admin = AgentAdmin::new(h.registry.clone(), Arc::new(FakeCapabilities), iam.clone(), Arc::new(CountingIds::default()), GatewayModels::default());
    h.iam = iam;
    h
}

/// A harness whose gateway models are `g1` and `g2` (SMA-851 D3).
fn gateway_harness(answer: Answer) -> Harness {
    harness_with(answer, GatewayModels::new(["g1", "g2"]))
}

fn harness_with(answer: Answer, gateway: GatewayModels) -> Harness {
    let iam = Arc::new(RecordingIam::new(answer));
    let registry = Arc::new(MemRegistry::default());
    let admin = AgentAdmin::new(registry.clone(), Arc::new(FakeCapabilities), iam.clone(), Arc::new(CountingIds::default()), gateway);
    Harness { admin, iam, registry }
}

const BOTH: &[&str] = &["ManageAgents", "ReadAgents"];
const READ_ONLY: &[&str] = &["ReadAgents"];

/// An OIDC caller: no key scope rule applies.
fn user() -> Caller {
    Caller {
        principal: PrincipalId::from_uuid(caller_id()),
        credential: CallerCredential::Bearer(TOKEN.to_owned()),
        kind: CallerKind::Oidc {
            member_orgs: vec![org()],
            issuer: String::new(),
            authorized_party: None,
        },
    }
}

/// An API key caller scoped to `scope_prn`.
fn key_of(scope_prn: String) -> Caller {
    Caller {
        principal: PrincipalId::from_uuid(caller_id()),
        credential: CallerCredential::ApiKey(TOKEN.to_owned()),
        kind: CallerKind::ApiKey {
            scope_prn,
            key_id: "key-1".to_owned(),
        },
    }
}

fn query(credential: CallerCredential, action: &str, org: Uuid) -> SelfQuery {
    (credential, principal_prn(caller_id()), action.to_owned(), org_prn(org))
}

fn bearer() -> CallerCredential {
    CallerCredential::Bearer(TOKEN.to_owned())
}

fn fields() -> AgentWrite {
    AgentWrite {
        name: "triage".to_owned(),
        model_id: "m1".to_owned(),
        instructions: "Be brief.".to_owned(),
        tool_names: vec!["memory".to_owned()],
        context: ContextPolicyPatch::default(),
        egress_domains: None,
    }
}

fn named(name: &str) -> AgentWrite {
    AgentWrite { name: name.to_owned(), ..fields() }
}

fn key(id: Uuid) -> ResourceKey {
    ResourceKey { id, org: None }
}

// ---- authorization (spec §6.5) --------------------------------------------------------------

#[tokio::test]
async fn create_self_queries_manage_agents_on_the_request_org() {
    let h = harness(Answer::Grants(BOTH));
    let record = h.admin.create(&user(), org(), fields()).await.expect("created");
    assert_eq!(h.iam.self_queries(), vec![query(bearer(), "ManageAgents", org())]);
    assert_eq!(record.definition.id, AgentId::new(org(), u(0x1000)), "the server makes the id in the request org");
    assert_eq!(record.definition.name, "triage");
    assert_eq!(h.registry.calls(), vec!["create"]);
}

#[tokio::test]
async fn list_self_queries_read_agents_on_the_request_org() {
    let h = harness(Answer::Grants(BOTH));
    h.registry.seed_agent(org(), u(0x2000), "a");
    h.registry.seed_agent(other_org(), u(0x2001), "b");
    let (items, next) = h.admin.list(&user(), org(), false, 0, "").await.expect("listed");
    assert_eq!(h.iam.self_queries(), vec![query(bearer(), "ReadAgents", org())]);
    assert_eq!(items.len(), 1);
    assert_eq!(next, None);
}

#[tokio::test]
async fn get_of_an_unknown_id_probes_the_nil_org_with_read_agents_and_is_forbidden() {
    // The probe says yes: the answer is still Forbidden.
    let h = harness(Answer::GrantsEverywhere(BOTH));
    assert_eq!(h.admin.get(&user(), key(u(0x999))).await, Err(AdminError::Forbidden));
    assert_eq!(h.iam.self_queries(), vec![query(bearer(), "ReadAgents", Uuid::nil())]);

    h.iam.clear();
    assert_eq!(h.admin.get_inbox(&user(), key(u(0x999))).await, Err(AdminError::Forbidden));
    assert_eq!(h.iam.self_queries(), vec![query(bearer(), "ReadAgents", Uuid::nil())]);

    // An unknown agent never gives an empty page of inboxes.
    h.iam.clear();
    assert_eq!(h.admin.list_inboxes(&user(), key(u(0x999)), 0, "").await, Err(AdminError::Forbidden));
    assert_eq!(h.iam.self_queries(), vec![query(bearer(), "ReadAgents", Uuid::nil())]);

    // A write probes with the write action.
    for call in ["update", "archive", "create_inbox"] {
        h.iam.clear();
        let got = match call {
            "update" => h.admin.update(&user(), key(u(0x999)), 1, fields()).await.map(|_| ()),
            "archive" => h.admin.archive(&user(), key(u(0x999))).await.map(|_| ()),
            _ => h.admin.create_inbox(&user(), key(u(0x999)), PrincipalId::from_uuid(u(0x77))).await.map(|_| ()),
        };
        assert_eq!(got, Err(AdminError::Forbidden), "{call}");
        assert_eq!(h.iam.self_queries(), vec![query(bearer(), "ManageAgents", Uuid::nil())], "{call}");
    }
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
}

#[tokio::test]
async fn get_of_an_unknown_id_during_an_outage_is_iam_unavailable() {
    let h = harness(Answer::Outage);
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    assert_eq!(h.admin.get(&user(), key(u(0x999))).await, Err(AdminError::IamUnavailable));
    // The same answer as for an agent that exists.
    assert_eq!(h.admin.get(&user(), key(agent.uuid())).await, Err(AdminError::IamUnavailable));
    assert_eq!(h.admin.update(&user(), key(u(0x999)), 1, fields()).await, Err(AdminError::IamUnavailable));
}

#[tokio::test]
async fn get_with_an_agent_key_of_another_org_probes_like_an_unknown_id() {
    // The probe says yes: the answer is still Forbidden.
    let h = harness(Answer::GrantsEverywhere(BOTH));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    let inbox = h.registry.seed_inbox(&agent, u(0x3000), u(0x77));
    let wrong = |id| ResourceKey { id, org: Some(other_org()) };

    assert_eq!(h.admin.get(&user(), wrong(agent.uuid())).await, Err(AdminError::Forbidden));
    assert_eq!(h.iam.self_queries(), vec![query(bearer(), "ReadAgents", Uuid::nil())]);

    h.iam.clear();
    assert_eq!(h.admin.get_inbox(&user(), wrong(inbox.uuid())).await, Err(AdminError::Forbidden));
    assert_eq!(h.iam.self_queries(), vec![query(bearer(), "ReadAgents", Uuid::nil())]);

    h.iam.clear();
    assert_eq!(h.admin.list_inboxes(&user(), wrong(agent.uuid()), 0, "").await, Err(AdminError::Forbidden));
    assert_eq!(h.iam.self_queries(), vec![query(bearer(), "ReadAgents", Uuid::nil())]);

    h.iam.clear();
    assert_eq!(h.admin.archive(&user(), wrong(agent.uuid())).await, Err(AdminError::Forbidden));
    assert_eq!(h.iam.self_queries(), vec![query(bearer(), "ManageAgents", Uuid::nil())]);
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());

    // The control: the right org passes, and the self-query names the row org.
    h.iam.clear();
    let right = ResourceKey { id: agent.uuid(), org: Some(org()) };
    assert_eq!(h.admin.get(&user(), right).await.expect("found").definition.id, agent);
    assert_eq!(h.iam.self_queries(), vec![query(bearer(), "ReadAgents", org())]);
    let right_inbox = ResourceKey { id: inbox.uuid(), org: Some(org()) };
    h.iam.clear();
    assert_eq!(h.admin.get_inbox(&user(), right_inbox).await.expect("found").inbox.id(), &inbox);
    assert_eq!(h.iam.self_queries(), vec![query(bearer(), "ReadAgents", org())]);
}

#[tokio::test]
async fn every_call_on_an_existing_row_self_queries_the_org_of_the_row() {
    let h = harness(Answer::Grants(BOTH));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    let inbox = h.registry.seed_inbox(&agent, u(0x3000), u(0x77));
    // REST keys: no org in the key, so the row decides the org.
    let calls: [(&str, &str); 6] = [
        ("get", "ReadAgents"),
        ("get_inbox", "ReadAgents"),
        ("list_inboxes", "ReadAgents"),
        ("update", "ManageAgents"),
        ("create_inbox", "ManageAgents"),
        ("archive", "ManageAgents"),
    ];
    for (call, action) in calls {
        h.iam.clear();
        let got = match call {
            "get" => h.admin.get(&user(), key(agent.uuid())).await.map(|_| ()),
            "get_inbox" => h.admin.get_inbox(&user(), key(inbox.uuid())).await.map(|_| ()),
            "list_inboxes" => h.admin.list_inboxes(&user(), key(agent.uuid()), 0, "").await.map(|_| ()),
            "update" => h.admin.update(&user(), key(agent.uuid()), 1, fields()).await.map(|_| ()),
            "create_inbox" => h.admin.create_inbox(&user(), key(agent.uuid()), PrincipalId::from_uuid(u(0x78))).await.map(|_| ()),
            _ => h.admin.archive(&user(), key(agent.uuid())).await.map(|_| ()),
        };
        assert_eq!(got, Ok(()), "{call}");
        assert_eq!(h.iam.self_queries(), vec![query(bearer(), action, org())], "{call}");
    }
}

#[tokio::test]
async fn a_right_in_another_org_only_is_forbidden_on_a_row_of_the_org() {
    // The caller holds both actions in other_org() only. The keys are REST keys (no org).
    let h = harness(Answer::GrantsOn(BOTH, other_org()));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    let inbox = h.registry.seed_inbox(&agent, u(0x3000), u(0x77));
    let calls: [(&str, &str); 7] = [
        ("get", "ReadAgents"),
        ("get_inbox", "ReadAgents"),
        ("list_inboxes", "ReadAgents"),
        ("list", "ReadAgents"),
        ("update", "ManageAgents"),
        ("create_inbox", "ManageAgents"),
        ("archive", "ManageAgents"),
    ];
    for (call, action) in calls {
        h.iam.clear();
        let got = match call {
            "get" => h.admin.get(&user(), key(agent.uuid())).await.map(|_| ()),
            "get_inbox" => h.admin.get_inbox(&user(), key(inbox.uuid())).await.map(|_| ()),
            "list_inboxes" => h.admin.list_inboxes(&user(), key(agent.uuid()), 0, "").await.map(|_| ()),
            "list" => h.admin.list(&user(), org(), false, 0, "").await.map(|_| ()),
            "update" => h.admin.update(&user(), key(agent.uuid()), 1, fields()).await.map(|_| ()),
            "create_inbox" => h.admin.create_inbox(&user(), key(agent.uuid()), PrincipalId::from_uuid(u(0x78))).await.map(|_| ()),
            _ => h.admin.archive(&user(), key(agent.uuid())).await.map(|_| ()),
        };
        assert_eq!(got, Err(AdminError::Forbidden), "{call}");
        assert_eq!(h.iam.self_queries(), vec![query(bearer(), action, org())], "{call}");
    }
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
    // The control: the same caller may act in other_org().
    assert!(h.admin.create(&user(), other_org(), fields()).await.is_ok());
}

#[tokio::test]
async fn a_key_scoped_to_another_org_is_forbidden_after_a_probe() {
    let h = harness(Answer::Grants(BOTH));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    let caller = key_of(org_prn(other_org()));
    let key_cred = CallerCredential::ApiKey(TOKEN.to_owned());

    assert_eq!(h.admin.get(&caller, key(agent.uuid())).await, Err(AdminError::Forbidden));
    assert_eq!(h.iam.self_queries(), vec![query(key_cred.clone(), "ReadAgents", org())], "the probe runs against the target org");

    h.iam.clear();
    assert_eq!(h.admin.create(&caller, org(), fields()).await, Err(AdminError::Forbidden));
    assert_eq!(h.iam.self_queries(), vec![query(key_cred.clone(), "ManageAgents", org())]);
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());

    // The controls: a key of the org and a Root key pass.
    for scope in [org_prn(org()), "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000".to_owned()] {
        assert!(h.admin.get(&key_of(scope.clone()), key(agent.uuid())).await.is_ok(), "{scope}");
    }
}

#[tokio::test]
async fn a_key_scoped_to_another_org_during_an_outage_is_iam_unavailable() {
    let h = harness(Answer::Outage);
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    let caller = key_of(org_prn(other_org()));
    assert_eq!(h.admin.get(&caller, key(agent.uuid())).await, Err(AdminError::IamUnavailable));
    assert_eq!(h.admin.create(&caller, org(), fields()).await, Err(AdminError::IamUnavailable));
    assert_eq!(h.admin.list(&caller, org(), false, 0, "").await, Err(AdminError::IamUnavailable));
}

#[tokio::test]
async fn read_agents_without_manage_agents_is_forbidden_on_every_write() {
    let h = harness(Answer::Grants(READ_ONLY));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    assert_eq!(h.admin.create(&user(), org(), fields()).await, Err(AdminError::Forbidden));
    assert_eq!(h.admin.update(&user(), key(agent.uuid()), 1, fields()).await, Err(AdminError::Forbidden));
    assert_eq!(h.admin.archive(&user(), key(agent.uuid())).await, Err(AdminError::Forbidden));
    assert_eq!(h.admin.create_inbox(&user(), key(agent.uuid()), PrincipalId::from_uuid(u(0x77))).await, Err(AdminError::Forbidden));
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
    // Each write asks for ManageAgents on the org of the request or of the row, with the caller's
    // own credential and principal.
    assert_eq!(h.iam.self_queries(), vec![query(bearer(), "ManageAgents", org()); 4]);
    // The read right still reads.
    assert!(h.admin.get(&user(), key(agent.uuid())).await.is_ok());
}

#[tokio::test]
async fn a_refused_caller_gets_forbidden_also_for_invalid_fields() {
    let h = harness(Answer::Grants(READ_ONLY));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    let bad = [
        named(""),
        AgentWrite {
            model_id: "nope".to_owned(),
            ..fields()
        },
        AgentWrite {
            tool_names: vec!["shell".to_owned()],
            ..fields()
        },
    ];
    for f in bad {
        assert_eq!(h.admin.create(&user(), org(), f.clone()).await, Err(AdminError::Forbidden), "{f:?}");
        assert_eq!(h.admin.update(&user(), key(agent.uuid()), 1, f.clone()).await, Err(AdminError::Forbidden), "{f:?}");
    }
    // A refused list gets Forbidden also for a page size or a token that is not valid.
    let refused = harness(Answer::Grants(&[]));
    assert_eq!(refused.admin.list(&user(), org(), false, 101, "garbage").await, Err(AdminError::Forbidden));
}

// ---- the field rules ------------------------------------------------------------------------

#[tokio::test]
async fn each_name_rule_is_invalid_field_name() {
    let h = harness(Answer::Grants(BOTH));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    for name in [
        String::new(),
        "a".repeat(65),
        "é".repeat(65),
        "\u{7}".to_owned(),
        "\0".to_owned(),
        "a\u{85}b".to_owned(),
        " a".to_owned(),
        "a ".to_owned(),
        "a\n".to_owned(),
        "\u{3000}a".to_owned(),
    ] {
        assert_eq!(h.admin.create(&user(), org(), named(&name)).await, Err(AdminError::InvalidField("name")), "{name:?}");
        assert_eq!(h.admin.update(&user(), key(agent.uuid()), 1, named(&name)).await, Err(AdminError::InvalidField("name")), "{name:?}");
    }
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
}

#[tokio::test]
async fn the_name_limits_are_inclusive() {
    let h = harness(Answer::Grants(BOTH));
    for name in ["a".to_owned(), "b".repeat(64), "é".repeat(64), "a b".to_owned()] {
        let record = h.admin.create(&user(), org(), named(&name)).await.unwrap_or_else(|e| panic!("{name:?}: {e:?}"));
        assert_eq!(record.definition.name, name);
    }
}

#[tokio::test]
async fn instructions_over_32768_bytes_or_empty_or_with_nul_are_invalid() {
    let h = harness(Answer::Grants(BOTH));
    let with = |instructions: String| AgentWrite { instructions, ..fields() };
    // 16385 two-byte chars are 32770 bytes: the limit counts bytes, not chars.
    for instructions in [String::new(), "a".repeat(32_769), "é".repeat(16_385), "a\0b".to_owned()] {
        let len = instructions.len();
        assert_eq!(h.admin.create(&user(), org(), with(instructions)).await, Err(AdminError::InvalidField("instructions")), "{len} bytes");
    }
    for (i, instructions) in ["a".repeat(32_768), "é".repeat(16_384), "x".to_owned()].into_iter().enumerate() {
        let f = AgentWrite {
            name: format!("n{i}"),
            ..with(instructions)
        };
        assert!(h.admin.create(&user(), org(), f).await.is_ok(), "row {i}");
    }
}

#[tokio::test]
async fn a_duplicate_tool_is_invalid_field_tools() {
    let h = harness(Answer::Grants(BOTH));
    for tools in [vec!["memory", "memory"], vec!["shell", "shell"]] {
        let f = AgentWrite {
            tool_names: tools.iter().map(|t| (*t).to_owned()).collect(),
            ..fields()
        };
        assert_eq!(h.admin.create(&user(), org(), f).await, Err(AdminError::InvalidField("tools")), "{tools:?}");
    }
    // No tool at all is allowed.
    let f = AgentWrite { tool_names: vec![], ..fields() };
    assert!(h.admin.create(&user(), org(), f).await.is_ok());
}

fn timer_fields(tools: &[&str]) -> AgentWrite {
    AgentWrite {
        tool_names: tools.iter().map(|t| (*t).to_owned()).collect(),
        ..fields()
    }
}

#[tokio::test]
async fn the_four_timer_tools_pass_the_registry() {
    let h = harness(Answer::Grants(BOTH));
    let f = timer_fields(&["memory", "schedule_follow_up", "create_schedule", "list_timers", "cancel_timer"]);
    assert!(h.admin.create(&user(), org(), f).await.is_ok());
}

#[tokio::test]
async fn a_create_tool_without_list_timers_is_invalid_field_tools() {
    for create in ["schedule_follow_up", "create_schedule"] {
        let h = harness(Answer::Grants(BOTH));
        let f = timer_fields(&[create, "cancel_timer"]);
        assert_eq!(h.admin.create(&user(), org(), f).await, Err(AdminError::InvalidField("tools")), "{create}");
        assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
    }
}

#[tokio::test]
async fn a_create_tool_without_cancel_timer_is_invalid_field_tools() {
    for create in ["schedule_follow_up", "create_schedule"] {
        let h = harness(Answer::Grants(BOTH));
        let f = timer_fields(&[create, "list_timers"]);
        assert_eq!(h.admin.create(&user(), org(), f).await, Err(AdminError::InvalidField("tools")), "{create}");
        let f = timer_fields(&[create]);
        assert_eq!(h.admin.create(&user(), org(), f).await, Err(AdminError::InvalidField("tools")), "{create} alone");
        assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
    }
}

#[tokio::test]
async fn list_timers_alone_and_list_with_cancel_are_valid() {
    for tools in [&["list_timers"][..], &["list_timers", "cancel_timer"][..]] {
        let h = harness(Answer::Grants(BOTH));
        assert!(h.admin.create(&user(), org(), timer_fields(tools)).await.is_ok(), "{tools:?}");
    }
}

#[tokio::test]
async fn the_timer_tool_set_rule_holds_on_an_update() {
    let h = harness(Answer::Grants(BOTH));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a0");
    let f = timer_fields(&["memory", "create_schedule", "list_timers"]);
    assert_eq!(h.admin.update(&user(), key(agent.uuid()), 1, f).await, Err(AdminError::InvalidField("tools")));
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
    let f = timer_fields(&["memory", "create_schedule", "list_timers", "cancel_timer"]);
    assert!(h.admin.update(&user(), key(agent.uuid()), 1, f).await.is_ok());
}

#[tokio::test]
async fn an_unknown_model_is_unknown_model_with_the_name() {
    let h = harness(Answer::Grants(BOTH));
    let f = AgentWrite {
        model_id: "gpt-x".to_owned(),
        ..fields()
    };
    assert_eq!(h.admin.create(&user(), org(), f.clone()).await, Err(AdminError::UnknownModel("gpt-x".to_owned())));
    // The field rules come first.
    let f = AgentWrite { name: String::new(), ..f };
    assert_eq!(h.admin.create(&user(), org(), f).await, Err(AdminError::InvalidField("name")));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    let f = AgentWrite {
        model_id: "gpt-x".to_owned(),
        ..fields()
    };
    assert_eq!(h.admin.update(&user(), key(agent.uuid()), 1, f).await, Err(AdminError::UnknownModel("gpt-x".to_owned())));
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
}

#[tokio::test]
async fn an_unknown_tool_is_unknown_tool_with_the_name() {
    let h = harness(Answer::Grants(BOTH));
    let f = AgentWrite {
        tool_names: vec!["memory".to_owned(), "shell".to_owned(), "web".to_owned()],
        ..fields()
    };
    assert_eq!(
        h.admin.create(&user(), org(), f.clone()).await,
        Err(AdminError::UnknownTool("shell".to_owned())),
        "the first unknown tool"
    );
    // The model comes before the tools.
    let f = AgentWrite { model_id: "gpt-x".to_owned(), ..f };
    assert_eq!(h.admin.create(&user(), org(), f).await, Err(AdminError::UnknownModel("gpt-x".to_owned())));
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
}

#[tokio::test]
async fn a_bash_agent_is_refused_when_the_host_has_no_sandbox() {
    let h = harness(Answer::Grants(BOTH));
    let f = AgentWrite {
        tool_names: vec!["Bash".to_owned()],
        ..fields()
    };
    assert_eq!(h.admin.create(&user(), org(), f).await, Err(AdminError::SandboxNotConfigured));
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
}

#[tokio::test]
async fn an_update_that_keeps_bash_is_refused_when_the_host_has_no_sandbox() {
    let h = harness(Answer::Grants(BOTH));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a0");
    h.registry.set_tools(&agent, &["Bash"]);
    // The update changes the name only. The full tool list still holds `Bash`.
    let f = AgentWrite {
        name: "renamed".to_owned(),
        tool_names: vec!["memory".to_owned(), "Bash".to_owned()],
        ..fields()
    };
    assert_eq!(h.admin.update(&user(), key(agent.uuid()), 1, f).await, Err(AdminError::SandboxNotConfigured));
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
}

/// The way out for an agent that has `Bash` on a host with no sandbox.
#[tokio::test]
async fn an_update_that_removes_bash_is_accepted_when_the_host_has_no_sandbox() {
    let h = harness(Answer::Grants(BOTH));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a0");
    h.registry.set_tools(&agent, &["memory", "Bash"]);
    let f = AgentWrite {
        tool_names: vec!["memory".to_owned()],
        ..fields()
    };
    let updated = h.admin.update(&user(), key(agent.uuid()), 1, f).await.expect("the update");
    assert_eq!(updated.definition.tool_names, vec!["memory".to_owned()]);
    assert_eq!(h.registry.writes().len(), 1, "{:?}", h.registry.calls());
}

#[tokio::test]
async fn a_bash_agent_is_accepted_with_a_sandbox_config() {
    let mut h = harness(Answer::Grants(BOTH));
    h.admin = h.admin.with_sandbox(true);
    let f = AgentWrite {
        tool_names: vec!["memory".to_owned(), "Bash".to_owned()],
        ..fields()
    };
    let created = h.admin.create(&user(), org(), f).await.expect("created");
    assert_eq!(created.definition.tool_names, vec!["memory".to_owned(), "Bash".to_owned()]);
}

#[tokio::test]
async fn an_agent_without_bash_is_not_affected() {
    let h = harness(Answer::Grants(BOTH));
    let created = h.admin.create(&user(), org(), fields()).await.expect("created");
    let id = key(created.definition.id.uuid());
    h.admin.update(&user(), id, 1, named("renamed")).await.expect("updated");
}

// ---- pages ----------------------------------------------------------------------------------

#[tokio::test]
async fn page_size_0_is_50_and_101_is_invalid_pagination() {
    let h = harness(Answer::Grants(BOTH));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a0");
    for n in 1..60 {
        h.registry.seed_agent(org(), u(0x2000 + n), &format!("a{n}"));
        h.registry.seed_inbox(&agent, u(0x3000 + n), u(0x4000 + n));
    }
    h.registry.seed_inbox(&agent, u(0x3000), u(0x4000));

    let (items, next) = h.admin.list(&user(), org(), false, 0, "").await.expect("listed");
    assert_eq!(items.len(), 50);
    assert!(next.is_some());
    let (items, next) = h.admin.list(&user(), org(), false, 100, "").await.expect("listed");
    assert_eq!((items.len(), next), (60, None));
    let (items, _) = h.admin.list(&user(), org(), false, 1, "").await.expect("listed");
    assert_eq!(items.len(), 1);
    let (items, _) = h.admin.list_inboxes(&user(), key(agent.uuid()), 0, "").await.expect("listed");
    assert_eq!(items.len(), 50);

    for size in [101, u32::MAX] {
        assert_eq!(h.admin.list(&user(), org(), false, size, "").await, Err(AdminError::InvalidPagination), "{size}");
        assert_eq!(h.admin.list_inboxes(&user(), key(agent.uuid()), size, "").await, Err(AdminError::InvalidPagination), "{size}");
    }
}

#[tokio::test]
async fn a_page_token_of_another_org_or_another_filter_is_invalid_page_token() {
    // The list of other_org() must reach the token check, so the right holds on every org.
    let h = harness(Answer::GrantsEverywhere(BOTH));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    let other = h.registry.seed_agent(org(), u(0x2001), "b");
    let token = encode(org(), false, u(0x2000));
    assert!(h.admin.list(&user(), org(), false, 0, &token).await.is_ok(), "the control");
    assert_eq!(h.admin.list(&user(), other_org(), false, 0, &token).await, Err(AdminError::InvalidPageToken));
    assert_eq!(h.admin.list(&user(), org(), true, 0, &token).await, Err(AdminError::InvalidPageToken));
    // An agent list token is not an inbox list token, and an inbox token is per agent.
    assert_eq!(h.admin.list_inboxes(&user(), key(agent.uuid()), 0, &token).await, Err(AdminError::InvalidPageToken));
    let inbox_token = encode(agent.uuid(), false, u(0x3000));
    assert!(h.admin.list_inboxes(&user(), key(agent.uuid()), 0, &inbox_token).await.is_ok(), "the control");
    assert_eq!(h.admin.list_inboxes(&user(), key(other.uuid()), 0, &inbox_token).await, Err(AdminError::InvalidPageToken));
    let archived_flag = encode(agent.uuid(), true, u(0x3000));
    assert_eq!(h.admin.list_inboxes(&user(), key(agent.uuid()), 0, &archived_flag).await, Err(AdminError::InvalidPageToken));
}

#[tokio::test]
async fn a_rename_to_the_name_of_another_active_agent_is_name_taken() {
    let h = harness(Answer::Grants(BOTH));
    h.registry.seed_agent(org(), u(0x2000), "taken");
    let other = h.registry.seed_agent(org(), u(0x2001), "other");
    let result = h.admin.update(&user(), key(other.uuid()), 1, AgentWrite { name: "taken".to_owned(), ..fields() }).await;
    assert_eq!(result, Err(AdminError::NameTaken));
}

#[tokio::test]
async fn a_garbled_page_token_is_invalid_page_token() {
    let h = harness(Answer::Grants(BOTH));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    for token in ["garbage", "v1", "v1...", "v1.x.0.y"] {
        assert_eq!(h.admin.list(&user(), org(), false, 0, token).await, Err(AdminError::InvalidPageToken), "{token:?}");
        assert_eq!(h.admin.list_inboxes(&user(), key(agent.uuid()), 0, token).await, Err(AdminError::InvalidPageToken), "{token:?}");
    }
    let calls = h.registry.calls();
    assert!(!calls.contains(&"list") && !calls.contains(&"list_inboxes"), "a bad token reaches no list: {calls:?}");
}

#[tokio::test]
async fn the_next_page_token_round_trips() {
    let h = harness(Answer::Grants(BOTH));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a0");
    for n in 1..5 {
        h.registry.seed_agent(org(), u(0x2000 + n), &format!("a{n}"));
    }
    for n in 0..3 {
        h.registry.seed_inbox(&agent, u(0x3000 + n), u(0x4000 + n));
    }

    // Five rows at size two take exactly three calls: a token on the first two, none on the third.
    // A cursor that does not advance fails here, and does not loop.
    let mut seen = Vec::new();
    let mut token = String::new();
    for page in 0..3 {
        let (items, next) = h.admin.list(&user(), org(), false, 2, &token).await.expect("listed");
        seen.extend(items.iter().map(|a| a.definition.id.uuid()));
        match (page, next) {
            (0 | 1, Some(next)) => token = next,
            (2, None) => {}
            (page, next) => panic!("page {page} gave next token {next:?}"),
        }
    }
    assert_eq!(seen, (0..5).map(|n| u(0x2000 + n)).collect::<Vec<_>>());

    let (first, next) = h.admin.list_inboxes(&user(), key(agent.uuid()), 2, "").await.expect("listed");
    let next = next.expect("a second page");
    assert_eq!(next, encode(agent.uuid(), false, u(0x3001)));
    let (second, last) = h.admin.list_inboxes(&user(), key(agent.uuid()), 2, &next).await.expect("listed");
    assert_eq!(first.len() + second.len(), 3);
    assert_eq!(second[0].inbox.id().uuid(), u(0x3002));
    assert_eq!(last, None);
}

// ---- the registry outcomes ------------------------------------------------------------------

#[tokio::test]
async fn the_writes_pass_the_registry_refusals_through() {
    let h = harness(Answer::Grants(BOTH));
    let created = h.admin.create(&user(), org(), fields()).await.expect("created");
    let id = key(created.definition.id.uuid());
    assert_eq!(h.admin.create(&user(), org(), fields()).await, Err(AdminError::NameTaken));
    assert_eq!(h.admin.update(&user(), id, 9, fields()).await, Err(AdminError::VersionMismatch { current: 1 }));
    let updated = h.admin.update(&user(), id, 1, named("renamed")).await.expect("updated");
    assert_eq!((updated.version, updated.definition.name.as_str()), (2, "renamed"));

    let principal = PrincipalId::from_uuid(u(0x77));
    let inbox = h.admin.create_inbox(&user(), id, principal.clone()).await.expect("bound");
    assert_eq!(
        inbox.inbox.id(),
        &InboxId::new(org(), u(0x1002)),
        "the server makes the inbox id in the agent org (the refused create used 0x1001)"
    );
    assert_eq!(inbox.inbox.agent(), &created.definition.id);
    assert_eq!(h.admin.create_inbox(&user(), id, principal).await, Err(AdminError::InboxExists(inbox.inbox.id().clone())));

    let archived = h.admin.archive(&user(), id).await.expect("archived");
    assert!(archived.archived_at.is_some());
    assert_eq!(h.admin.update(&user(), id, 2, fields()).await, Err(AdminError::Archived));
}

// ---- the one-organization rule of the gateway (SMA-851 D3) ------------------------------------

fn on(model: &str, name: &str) -> AgentWrite {
    AgentWrite {
        model_id: model.to_owned(),
        ..named(name)
    }
}

/// The models of the active agents of `org` in the registry.
fn models_of(h: &Harness, org: Uuid) -> Vec<String> {
    let agents = h.registry.agents.lock().unwrap();
    agents.iter().filter(|a| a.definition.id.org() == org).map(|a| a.definition.model_id.clone()).collect()
}

#[tokio::test]
async fn a_create_on_a_gateway_model_in_a_second_org_is_refused_and_writes_nothing() {
    let h = gateway_harness(Answer::GrantsEverywhere(BOTH));
    h.admin.create(&user(), org(), on("g1", "a")).await.expect("the first org");
    assert_eq!(h.admin.create(&user(), other_org(), on("g1", "b")).await, Err(AdminError::GatewayOrgTaken));
    // Another gateway model counts too: one key serves all of them.
    assert_eq!(h.admin.create(&user(), other_org(), on("g2", "b")).await, Err(AdminError::GatewayOrgTaken));
    assert!(models_of(&h, other_org()).is_empty());
}

#[tokio::test]
async fn a_create_in_the_same_org_or_on_a_non_gateway_model_passes() {
    let h = gateway_harness(Answer::GrantsEverywhere(BOTH));
    h.admin.create(&user(), org(), on("g1", "a")).await.expect("the first org");
    h.admin.create(&user(), org(), on("g2", "b")).await.expect("the same org");
    h.admin.create(&user(), other_org(), on("m1", "c")).await.expect("a non-gateway model");
    assert_eq!(models_of(&h, other_org()), vec!["m1".to_owned()]);
}

#[tokio::test]
async fn with_no_gateway_models_the_rule_never_runs() {
    let h = harness(Answer::GrantsEverywhere(BOTH));
    h.admin.create(&user(), org(), on("g1", "a")).await.expect("the first org");
    h.admin.create(&user(), other_org(), on("g1", "b")).await.expect("no gateway: no rule");
}

#[tokio::test]
async fn an_update_to_a_gateway_model_in_a_second_org_is_refused_and_changes_nothing() {
    let h = gateway_harness(Answer::GrantsEverywhere(BOTH));
    h.admin.create(&user(), org(), on("g1", "a")).await.expect("the first org");
    let other = h.admin.create(&user(), other_org(), on("m1", "b")).await.expect("a non-gateway model");
    let id = key(other.definition.id.uuid());
    assert_eq!(h.admin.update(&user(), id, 1, on("g1", "b")).await, Err(AdminError::GatewayOrgTaken));
    let row = h.admin.get(&user(), id).await.expect("read");
    assert_eq!((row.version, row.definition.model_id.as_str()), (1, "m1"));
    // An update that keeps a non-gateway model passes.
    h.admin.update(&user(), id, 1, on("m1", "renamed")).await.expect("a non-gateway model");
}

#[tokio::test]
async fn an_update_in_the_org_of_the_gateway_agents_passes() {
    let h = gateway_harness(Answer::GrantsEverywhere(BOTH));
    let first = h.admin.create(&user(), org(), on("g1", "a")).await.expect("the first org");
    let id = key(first.definition.id.uuid());
    h.admin.update(&user(), id, 1, on("g2", "a")).await.expect("the same org");
    let second = h.admin.create(&user(), org(), on("m1", "b")).await.expect("a non-gateway model");
    h.admin.update(&user(), key(second.definition.id.uuid()), 1, on("g1", "b")).await.expect("the same org");
}

#[tokio::test]
async fn an_archived_gateway_agent_does_not_hold_the_gateway() {
    let h = gateway_harness(Answer::GrantsEverywhere(BOTH));
    let first = h.admin.create(&user(), org(), on("g1", "a")).await.expect("the first org");
    h.admin.archive(&user(), key(first.definition.id.uuid())).await.expect("archived");
    h.admin.create(&user(), other_org(), on("g1", "b")).await.expect("no active gateway agent in another org");
}

// ---- the context policy (SMA-883) -------------------------------------------------------------

fn with_policy(model: &str, prompt_cache: Option<PromptCache>, overhead_budget_tokens: Option<u32>) -> AgentWrite {
    AgentWrite {
        model_id: model.to_owned(),
        context: ContextPolicyPatch {
            prompt_cache,
            overhead_budget_tokens,
            ..ContextPolicyPatch::default()
        },
        ..fields()
    }
}

/// A write that sets only the budget and turns compaction off. The threshold rule does not apply to `off`.
/// The summary size 256 is below the `max_output_tokens` 1000 of `w10k` and `w2k`.
fn with_budget_only(model: &str, overhead_budget_tokens: Option<u32>) -> AgentWrite {
    AgentWrite {
        model_id: model.to_owned(),
        context: ContextPolicyPatch {
            overhead_budget_tokens,
            compaction: Some(Compaction::Off),
            summary_max_tokens: Some(256),
            ..ContextPolicyPatch::default()
        },
        ..fields()
    }
}

fn stored(h: &Harness, id: Uuid) -> AgentRecord {
    h.registry.agents.lock().unwrap().iter().find(|a| a.definition.id.uuid() == id).cloned().expect("a row")
}

#[tokio::test]
async fn a_create_without_context_stores_the_defaults() {
    let h = harness(Answer::Grants(BOTH));
    let record = h.admin.create(&user(), org(), fields()).await.expect("created");
    assert_eq!(record.definition.context, ContextPolicy::default());
}

#[tokio::test]
async fn the_default_budget_above_the_room_is_invalid() {
    let h = harness(Answer::Grants(BOTH));
    // The default budget 16000 is not below the room 10000.
    assert_eq!(
        h.admin.create(&user(), org(), with_policy("w10k", None, None)).await,
        Err(AdminError::InvalidField("overhead_budget_tokens"))
    );
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
}

#[tokio::test]
async fn a_create_with_context_stores_it() {
    let h = harness(Answer::Grants(BOTH));
    let record = h.admin.create(&user(), org(), with_policy("m1", Some(PromptCache::OneHour), Some(900))).await.expect("created");
    assert_eq!(
        record.definition.context,
        ContextPolicy {
            prompt_cache: PromptCache::OneHour,
            overhead_budget_tokens: 900,
            ..ContextPolicy::default()
        }
    );
}

#[tokio::test]
async fn an_update_without_context_keeps_the_stored_policy() {
    let h = harness(Answer::Grants(BOTH));
    let created = h.admin.create(&user(), org(), with_policy("m1", Some(PromptCache::Off), Some(900))).await.expect("created");
    let id = key(created.definition.id.uuid());
    let updated = h.admin.update(&user(), id, 1, named("renamed")).await.expect("updated");
    assert_eq!(
        updated.definition.context,
        ContextPolicy {
            prompt_cache: PromptCache::Off,
            overhead_budget_tokens: 900,
            ..ContextPolicy::default()
        }
    );
}

#[tokio::test]
async fn an_update_with_one_field_changes_only_that_field() {
    let h = harness(Answer::Grants(BOTH));
    let created = h.admin.create(&user(), org(), with_policy("m1", Some(PromptCache::Off), Some(900))).await.expect("created");
    let id = key(created.definition.id.uuid());
    let updated = h.admin.update(&user(), id, 1, with_policy("m1", Some(PromptCache::OneHour), None)).await.expect("updated");
    assert_eq!(
        updated.definition.context,
        ContextPolicy {
            prompt_cache: PromptCache::OneHour,
            overhead_budget_tokens: 900,
            ..ContextPolicy::default()
        }
    );
}

/// Ruling A15: a field that one update set survives a later update that leaves it out. The merge
/// base is the stored row at the time of the write, never a copy that the admin read before. This fake
/// has no concurrent writer. The proof of the row lock is the Postgres test
/// `an_update_merges_into_the_policy_that_a_concurrent_writer_committed` in `agent_registry_pg`.
#[tokio::test]
async fn a_field_changed_by_one_update_survives_a_second_update_that_leaves_it_out() {
    let h = harness(Answer::Grants(BOTH));
    let created = h.admin.create(&user(), org(), fields()).await.expect("created");
    let id = key(created.definition.id.uuid());
    h.admin.update(&user(), id, 1, with_policy("m1", Some(PromptCache::OneHour), None)).await.expect("first");
    h.admin.update(&user(), id, 2, with_policy("m1", None, Some(900))).await.expect("second");
    assert_eq!(
        stored(&h, id.id).definition.context,
        ContextPolicy {
            prompt_cache: PromptCache::OneHour,
            overhead_budget_tokens: 900,
            ..ContextPolicy::default()
        }
    );
    // A stale version still fails, and it changes nothing.
    assert_eq!(
        h.admin.update(&user(), id, 1, with_policy("m1", Some(PromptCache::Off), None)).await,
        Err(AdminError::VersionMismatch { current: 3 })
    );
    assert_eq!(stored(&h, id.id).definition.context.prompt_cache, PromptCache::OneHour);
}

#[tokio::test]
async fn an_out_of_range_budget_is_invalid() {
    let h = harness(Answer::Grants(BOTH));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    for budget in [0, 200_001] {
        assert_eq!(
            h.admin.create(&user(), org(), with_policy("m1", None, Some(budget))).await,
            Err(AdminError::InvalidField("overhead_budget_tokens")),
            "{budget}"
        );
        assert_eq!(
            h.admin.update(&user(), key(agent.uuid()), 1, with_policy("m1", None, Some(budget))).await,
            Err(AdminError::InvalidField("overhead_budget_tokens")),
            "{budget}"
        );
    }
    assert!(!h.registry.writes().contains(&"create"), "{:?}", h.registry.calls());
    let row = stored(&h, agent.uuid());
    assert_eq!((row.version, row.definition.context), (1, ContextPolicy::default()));
}

#[tokio::test]
async fn a_budget_at_the_room_of_the_model_is_invalid() {
    let h = harness(Answer::Grants(BOTH));
    assert_eq!(
        h.admin.create(&user(), org(), with_budget_only("w10k", Some(10_000))).await,
        Err(AdminError::InvalidField("overhead_budget_tokens"))
    );
    h.admin.create(&user(), org(), with_budget_only("w10k", Some(9_999))).await.expect("below the room");
}

#[tokio::test]
async fn a_model_change_checks_the_stored_budget_against_the_new_room() {
    let h = harness(Answer::Grants(BOTH));
    let created = h.admin.create(&user(), org(), with_budget_only("w10k", Some(5_000))).await.expect("created");
    let id = key(created.definition.id.uuid());
    // The update names no context. The stored budget 5000 is above the room 2000 of `w2k`.
    assert_eq!(
        h.admin.update(&user(), id, 1, with_budget_only("w2k", None)).await,
        Err(AdminError::InvalidField("overhead_budget_tokens"))
    );
    let row = stored(&h, id.id);
    assert_eq!((row.version, row.definition.model_id.as_str(), row.definition.context.overhead_budget_tokens), (1, "w10k", 5_000));
    // A budget below the new room passes.
    h.admin.update(&user(), id, 1, with_budget_only("w2k", Some(1_999))).await.expect("updated");
}

/// A write with the default compaction (`summarize`, threshold unset) and a budget and summary size that fit `w10k`.
fn with_default_threshold(model: &str) -> AgentWrite {
    AgentWrite {
        model_id: model.to_owned(),
        context: ContextPolicyPatch {
            overhead_budget_tokens: Some(1_000),
            summary_max_tokens: Some(256),
            ..ContextPolicyPatch::default()
        },
        ..fields()
    }
}

#[tokio::test]
async fn a_model_change_checks_the_default_threshold_against_the_new_room() {
    let h = harness(Answer::Grants(BOTH));
    // The room 10000 gives the default threshold 6000, which is above 1000 + 256.
    let created = h.admin.create(&user(), org(), with_default_threshold("w10k")).await.expect("created");
    assert_eq!(created.definition.context.compaction, Compaction::Summarize);
    let id = key(created.definition.id.uuid());
    // The room 2000 gives the default threshold 1200, which is not above 1000 + 256 = 1256.
    // The update changes only the model. The patch is empty, so the stored budget and summary size must be checked.
    let model_only = AgentWrite {
        model_id: "w2k".to_owned(),
        context: ContextPolicyPatch::default(),
        ..fields()
    };
    assert_eq!(h.admin.update(&user(), id, 1, model_only).await, Err(AdminError::InvalidField("compact_at_tokens")));
    let row = stored(&h, id.id);
    assert_eq!((row.version, row.definition.model_id.as_str()), (1, "w10k"));
}

/// m0008 gives an existing agent `summarize` and a summary size of 4096. On `w10k` (an output of 1000)
/// that size is above the model bound. An update to `off` or `rotate` must still pass, so that the
/// operator can change the agent. An update that keeps `summarize` is still refused.
#[tokio::test]
async fn a_migrated_agent_with_a_small_model_output_can_turn_summarize_off() {
    let h = harness(Answer::Grants(BOTH));
    let agent = h.registry.seed_agent(org(), u(0x2100), "migrated");
    {
        let mut agents = h.registry.agents.lock().unwrap();
        let row = agents.iter_mut().find(|a| a.definition.id == agent).expect("the seeded row");
        row.definition.model_id = "w10k".to_owned();
        // The m0008 defaults, with a budget that fits the room 10000.
        row.definition.context = ContextPolicy {
            overhead_budget_tokens: 1_000,
            ..ContextPolicy::default()
        };
    }
    let id = key(agent.uuid());
    let write = |compaction| AgentWrite {
        model_id: "w10k".to_owned(),
        context: ContextPolicyPatch {
            compaction,
            ..ContextPolicyPatch::default()
        },
        ..fields()
    };
    assert_eq!(h.admin.update(&user(), id, 1, write(None)).await, Err(AdminError::InvalidField("summary_max_tokens")));
    let updated = h.admin.update(&user(), id, 1, write(Some(Compaction::Off))).await.expect("off passes");
    assert_eq!((updated.definition.context.compaction, updated.definition.context.summary_max_tokens), (Compaction::Off, 4096));
    let updated = h.admin.update(&user(), id, 2, write(Some(Compaction::Rotate))).await.expect("rotate passes");
    assert_eq!(updated.definition.context.compaction, Compaction::Rotate);
}

#[tokio::test]
async fn a_caller_without_the_right_gets_forbidden_for_a_bad_budget() {
    let h = harness(Answer::Grants(READ_ONLY));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    let bad = with_policy("m1", None, Some(0));
    assert_eq!(h.admin.create(&user(), org(), bad.clone()).await, Err(AdminError::Forbidden));
    assert_eq!(h.admin.update(&user(), key(agent.uuid()), 1, bad).await, Err(AdminError::Forbidden));
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
}

// ---- the principal check at the inbox bind (SMA-793 spec 5.11) --------------------------------

#[tokio::test]
async fn binding_the_caller_itself_succeeds() {
    let h = bind_harness(Bind::Only(caller_id()));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    let inbox = h.admin.create_inbox(&user(), key(agent.uuid()), PrincipalId::from_uuid(caller_id())).await.expect("bound");
    assert_eq!(inbox.inbox.principal(), &PrincipalId::from_uuid(caller_id()));
    assert_eq!(h.iam.bind_queries(), vec![(bearer(), principal_prn(caller_id()), org_prn(org()))]);
}

#[tokio::test]
async fn binding_another_user_is_forbidden() {
    let h = bind_harness(Bind::Only(caller_id()));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    let got = h.admin.create_inbox(&user(), key(agent.uuid()), PrincipalId::from_uuid(u(0x77))).await;
    assert_eq!(got, Err(AdminError::Forbidden));
    assert_eq!(h.iam.bind_queries(), vec![(bearer(), principal_prn(u(0x77)), org_prn(org()))]);
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
}

#[tokio::test]
async fn a_refused_and_a_missing_principal_give_the_same_error() {
    // IAM answers `false` for a principal that exists and is refused, and for one that does not
    // exist. The caller must not tell the two apart.
    let h = bind_harness(Bind::Only(u(0x78)));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    let refused = h.admin.create_inbox(&user(), key(agent.uuid()), PrincipalId::from_uuid(u(0x77))).await;
    let missing = h.admin.create_inbox(&user(), key(agent.uuid()), PrincipalId::from_uuid(u(0x79))).await;
    assert_eq!(refused, Err(AdminError::Forbidden));
    assert_eq!(missing, refused);
    assert_eq!(h.iam.bind_queries().len(), 2);
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
}

#[tokio::test]
async fn the_bind_check_uses_the_callers_credential() {
    let h = bind_harness(Bind::Allow);
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    h.admin.create_inbox(&user(), key(agent.uuid()), PrincipalId::from_uuid(u(0x77))).await.expect("bound");
    h.admin.create_inbox(&key_of(org_prn(org())), key(agent.uuid()), PrincipalId::from_uuid(u(0x78))).await.expect("bound");
    let credentials: Vec<CallerCredential> = h.iam.bind_queries().into_iter().map(|(credential, _, _)| credential).collect();
    assert_eq!(credentials, vec![bearer(), CallerCredential::ApiKey(TOKEN.to_owned())]);
}

#[tokio::test]
async fn a_bind_check_outage_is_iam_unavailable_and_binds_nothing() {
    let h = bind_harness(Bind::Outage);
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    let got = h.admin.create_inbox(&user(), key(agent.uuid()), PrincipalId::from_uuid(u(0x77))).await;
    assert_eq!(got, Err(AdminError::IamUnavailable));
    assert!(h.registry.writes().is_empty(), "{:?}", h.registry.calls());
}

#[tokio::test]
async fn no_manage_right_means_no_bind_check() {
    let h = harness(Answer::Grants(READ_ONLY));
    let agent = h.registry.seed_agent(org(), u(0x2000), "a");
    assert_eq!(h.admin.create_inbox(&user(), key(agent.uuid()), PrincipalId::from_uuid(u(0x77))).await, Err(AdminError::Forbidden));
    assert!(h.iam.bind_queries().is_empty());
}

// ---- the options of a new agent (SMA-1001) --------------------------------------------------

/// Capabilities with a given list of models and the three tools of the host. `has_model` and
/// `has_tool` accept exactly the listed values, so `create` and `options` read one source.
struct ListedCapabilities(Vec<(&'static str, Option<ModelLimits>)>);

/// The tool list of the real host, so that `every_option_passes_create` covers each tool of it.
const HOST_TOOLS: &[&str] = crate::adapters::helikon::capabilities::KNOWN_TOOLS;

impl RunCapabilities for ListedCapabilities {
    fn has_model(&self, model: &str) -> bool {
        self.0.iter().any(|(id, _)| *id == model)
    }

    fn has_tool(&self, tool: &str) -> bool {
        HOST_TOOLS.contains(&tool)
    }

    fn model_ids(&self) -> Vec<String> {
        self.0.iter().map(|(id, _)| (*id).to_owned()).collect()
    }

    fn tool_names(&self) -> Vec<String> {
        HOST_TOOLS.iter().map(|t| (*t).to_owned()).collect()
    }

    fn model_limits(&self, model: &str) -> Option<ModelLimits> {
        self.0.iter().find(|(id, _)| *id == model).and_then(|(_, limits)| *limits)
    }
}

const BIG: ModelLimits = ModelLimits {
    max_output_tokens: 8_192,
    context_window_tokens: 200_000,
};
const SMALL: ModelLimits = ModelLimits {
    max_output_tokens: 512,
    context_window_tokens: 8_192,
};

/// An admin over `models` for a caller who holds both actions on `org()`.
fn listed_admin(models: Vec<(&'static str, Option<ModelLimits>)>) -> AgentAdmin {
    AgentAdmin::new(
        Arc::new(MemRegistry::default()),
        Arc::new(ListedCapabilities(models)),
        Arc::new(RecordingIam::new(Answer::Grants(BOTH))),
        Arc::new(CountingIds::default()),
        GatewayModels::default(),
    )
}

#[tokio::test]
async fn options_need_manage_agents() {
    let h = gateway_harness(Answer::Grants(READ_ONLY));
    assert_eq!(h.admin.options(&user(), org()).await, Err(AdminError::Forbidden));
    assert_eq!(h.iam.self_queries(), vec![query(bearer(), "ManageAgents", org())]);
    assert!(h.registry.calls().is_empty(), "{:?}", h.registry.calls());
}

#[tokio::test]
async fn options_leave_out_a_model_that_is_too_small() {
    let admin = listed_admin(vec![("big", Some(BIG)), ("small", Some(SMALL))]);
    let options = admin.options(&user(), org()).await.expect("options");
    assert_eq!(options.models, ["big"]);
}

#[tokio::test]
async fn options_keep_a_model_with_no_limits() {
    let admin = listed_admin(vec![("plain", None)]);
    let options = admin.options(&user(), org()).await.expect("options");
    assert_eq!(options.models, ["plain"]);
}

#[tokio::test]
async fn options_leave_out_bash_without_a_sandbox() {
    let without = listed_admin(vec![]).options(&user(), org()).await.expect("options");
    assert_eq!(without.tools, ["memory", "send_message", "schedule_follow_up", "create_schedule", "list_timers", "cancel_timer"]);
    let with = listed_admin(vec![]).with_sandbox(true).options(&user(), org()).await.expect("options");
    assert_eq!(with.tools, HOST_TOOLS);
}

#[tokio::test]
async fn options_give_the_egress_limit_as_patterns() {
    let entries = ["*.example.com", "api.example.org"];
    let limit = entries.iter().map(|e| parse_domain_pattern(e).expect("pattern")).collect();
    let options = listed_admin(vec![]).with_egress_limit(limit).options(&user(), org()).await.expect("options");
    assert_eq!(options.egress_allow_domains, entries);
    for entry in &options.egress_allow_domains {
        assert!(parse_domain_pattern(entry).is_ok(), "{entry}");
    }
    let none = listed_admin(vec![]).options(&user(), org()).await.expect("options");
    assert!(none.egress_allow_domains.is_empty());
}

#[tokio::test]
async fn options_give_each_egress_domain_once_in_config_order() {
    let entries = ["b.example.org", "*.example.com", "b.example.org", "a.example.org", "*.example.com"];
    let limit = entries.iter().map(|e| parse_domain_pattern(e).expect("pattern")).collect();
    let options = listed_admin(vec![]).with_egress_limit(limit).options(&user(), org()).await.expect("options");
    assert_eq!(options.egress_allow_domains, ["b.example.org", "*.example.com", "a.example.org"]);
}

#[tokio::test]
async fn options_report_a_taken_gateway() {
    let taken = |h: Harness| async move { h.admin.options(&user(), org()).await.expect("options").gateway_org_taken };
    let with_agent = |agent_org: Uuid, h: Harness| {
        let agent = h.registry.seed_agent(agent_org, u(0x2000), "a");
        h.registry.set_model(&agent, "g1");
        (h, agent)
    };

    let (h, _) = with_agent(other_org(), gateway_harness(Answer::Grants(BOTH)));
    assert!(taken(h).await, "another org holds the gateway");

    let (h, _) = with_agent(org(), gateway_harness(Answer::Grants(BOTH)));
    assert!(!taken(h).await, "the same org");

    let (h, agent) = with_agent(other_org(), gateway_harness(Answer::Grants(BOTH)));
    h.registry.archive(&agent).await.expect("archived");
    assert!(!taken(h).await, "an archived agent");

    let (h, _) = with_agent(other_org(), harness(Answer::Grants(BOTH)));
    let registry = h.registry.clone();
    assert!(!taken(h).await, "no gateway models");
    assert!(registry.calls().is_empty(), "with no gateway, the registry is not read: {:?}", registry.calls());
}

#[tokio::test]
async fn every_option_passes_create() {
    let limit = ["*.example.com", "api.example.org"].iter().map(|e| parse_domain_pattern(e).expect("pattern")).collect();
    let admin = listed_admin(vec![("big", Some(BIG)), ("plain", None), ("small", Some(SMALL))])
        .with_sandbox(true)
        .with_egress_limit(limit);
    let options = admin.options(&user(), org()).await.expect("options");
    assert_eq!(options.models, ["big", "plain"]);
    for model in &options.models {
        let write = AgentWrite {
            name: format!("agent-{model}"),
            model_id: model.clone(),
            tool_names: options.tools.clone(),
            egress_domains: Some(options.egress_allow_domains.clone()),
            ..fields()
        };
        let got = admin.create(&user(), org(), write).await.map(|_| ());
        assert_eq!(got, Ok(()), "{model}");
    }
}
