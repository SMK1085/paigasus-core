// SPDX-License-Identifier: Apache-2.0

//! Helpers for the tests of deferred tool calls: the callers of the fake IAM, the token of a row,
//! an in-memory `ApprovalStore`, and the issuer, committer and deferred calls of a defer commit.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use jiff::Timestamp;
use paigasus_agent_host::adapters::approvals::hash::args_hash;
use paigasus_agent_host::adapters::approvals::issuer::{HmacApprovalIssuer, IssuerSettings, NonceSource};
use paigasus_agent_host::adapters::approvals::token::{MacFields, TokenKeys, sign};
use paigasus_agent_host::adapters::helikon::session::to_session_row;
use paigasus_agent_host::adapters::iam::{Iam, IamClient};
use paigasus_agent_host::adapters::id::MintIds;
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::run_commit::PgRunCommitter;
use paigasus_agent_host::adapters::persistence::session_store::prepare_rows;
use paigasus_agent_host::application::approvals::{ApprovalRow, ApprovalStore, DecideResult, PendingQuery, PendingRow, StoredApproval};
use paigasus_agent_host::application::operator::InboxFacts;
use paigasus_agent_host::config::{IamClientConfig, IamTlsConfig};
use paigasus_agent_host_core::deferral::approval::DeferredCall;
use paigasus_agent_host_core::deferral::{ArgsHash, Decision, PendingToolCallState};
use paigasus_agent_host_core::fault::NoFaults;
use paigasus_agent_host_core::ids::{AgentId, CallId, DeferralId, InboxId, PendingCallId, PrincipalId, RunId, ThreadId};
use paigasus_agent_host_core::memory::MemoryCaps;
use paigasus_agent_host_core::ports::StoreError;
use paigasus_agent_host_core::run::SessionRow;
use paigasus_helikon::core::{PendingToolCall, SessionEvent};
use sea_orm::DatabaseConnection;
use serde_json::Value;
use tokio::task::JoinHandle;
use uuid::Uuid;

use paigasus_agent_host::application::approver_clients::ApproverClients;

use super::fake_iam::{APPROVER_CLIENT, FAKE_ISSUER, FakeIam, serve_grpc};

/// The token key of the tests.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const KEY: &[u8; 32] = b"0123456789abcdef0123456789abcdef";
/// Another key, for a token that must not verify.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const OTHER_KEY: &[u8; 32] = b"fedcba9876543210fedcba9876543210";

/// The org of the inbox.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const ORG: Uuid = Uuid::from_u128(0xa1);
/// Another org.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const OTHER_ORG: Uuid = Uuid::from_u128(0xa9);
/// The inbox principal: the only approver.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const OWNER: Uuid = Uuid::from_u128(0xb1);
/// Another user of the org.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const OTHER_USER: Uuid = Uuid::from_u128(0xb2);

/// The OIDC token of the owner, a member of [`ORG`].
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const OWNER_TOKEN: &str = "oidc-owner";
/// The OIDC token of [`OTHER_USER`], a member of [`ORG`].
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const OTHER_USER_TOKEN: &str = "oidc-other-user";
/// An OIDC token of the owner principal with a membership of [`OTHER_ORG`] only (C47).
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const OWNER_OUTSIDE_TOKEN: &str = "oidc-owner-outside";
/// An API key of the owner (C13).
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const OWNER_KEY: &str = "sk-owner-key";

/// The PRN of a principal.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn principal_prn(id: Uuid) -> String {
    PrincipalId::from_uuid(id).as_prn().canonical()
}

/// The approver clients of the desk in the tests: the pair that `FakeIam::add_oidc_user` reports.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn approver_clients() -> ApproverClients {
    ApproverClients::new(vec![(FAKE_ISSUER.to_owned(), APPROVER_CLIENT.to_owned())]).expect("a valid approver list")
}

/// A fake IAM on a loopback port with the four callers above, and an IAM client of it.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn fake_iam() -> (Arc<FakeIam>, Arc<dyn Iam>, JoinHandle<()>) {
    let fake = FakeIam::new(OWNER_KEY, OWNER);
    fake.add_oidc_user(OWNER_TOKEN, OWNER, &[ORG]);
    fake.add_oidc_user(OTHER_USER_TOKEN, OTHER_USER, &[ORG]);
    fake.add_oidc_user(OWNER_OUTSIDE_TOKEN, OWNER, &[OTHER_ORG]);
    let (addr, task) = serve_grpc(fake.clone()).await;
    let client = IamClient::connect(&IamClientConfig {
        grpc_addr: format!("http://{addr}"),
        tls: IamTlsConfig::LoopbackInsecure,
        call_timeout_ms: 2000,
    })
    .expect("connect the IAM client");
    (fake, Arc::new(client), task)
}

/// A row of [`ORG`]: open, no decision, expiry in one day. `n` makes the ids.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn open_row(n: u128) -> ApprovalRow {
    ApprovalRow {
        id: PendingCallId::from_uuid(Uuid::from_u128(0x1000 + n)),
        inbox: InboxId::new(ORG, Uuid::from_u128(0x2000 + n)),
        thread: ThreadId::from_uuid(Uuid::from_u128(0x3000 + n)),
        run: RunId::new(ORG, Uuid::from_u128(0x4001)),
        deferral_id: DeferralId::parse(&format!("def-{n}")).unwrap(),
        call_id: CallId::parse(&format!("call_{n}")).unwrap(),
        tool: "send_mail".to_owned(),
        prompt: "The agent wants to run the tool `send_mail`.".to_owned(),
        display_args: "{\"to\":\"a@b.test\"}".to_owned(),
        display_truncated: false,
        args_hash: ArgsHash::from_bytes([u8::try_from(n % 251).unwrap(); 32]),
        token_nonce: [u8::try_from(n % 251).unwrap().wrapping_add(1); 16],
        state: PendingToolCallState::Open,
        decision: None,
        expires_at: Timestamp::from_second(Timestamp::now().as_second() + 86_400).unwrap(),
        created_at: Timestamp::now(),
        decided_at: None,
        decided_by: None,
    }
}

/// The token of `row` under `key`.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn token_of(key: &[u8], row: &ApprovalRow) -> String {
    sign(
        &TokenKeys::from_bytes(key, None),
        &MacFields {
            inbox: &row.inbox,
            thread: row.thread,
            id: row.id,
            deferral_id: &row.deferral_id,
            call_id: &row.call_id,
            args_hash: &row.args_hash,
            expires_at: row.expires_at,
            nonce: &row.token_nonce,
        },
    )
}

/// An in-memory `ApprovalStore`. The owner of every row is [`OWNER`]. `decide` follows the
/// conditional update of the Postgres store and counts the decision events. It counts the reads
/// of an approval row (`load`, `load_in`) apart from the reads of an inbox, so a test can show
/// that a refused caller made no read of a row.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[derive(Default)]
pub struct MemoryApprovals {
    rows: Mutex<HashMap<PendingCallId, StoredApproval>>,
    events: Mutex<usize>,
    fails: AtomicBool,
    row_reads: AtomicUsize,
    inbox_reads: AtomicUsize,
}

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
impl MemoryApprovals {
    /// Add a row of an active agent.
    pub fn insert(&self, row: ApprovalRow) {
        self.rows.lock().unwrap().insert(
            row.id,
            StoredApproval {
                row,
                inbox_principal: PrincipalId::from_uuid(OWNER),
                agent_archived: false,
                agent_name: "Helper".to_owned(),
            },
        );
    }

    /// Add a row of an agent that is archived.
    pub fn insert_archived(&self, row: ApprovalRow) {
        self.insert(row.clone());
        self.rows.lock().unwrap().get_mut(&row.id).expect("the row").agent_archived = true;
    }

    /// Add a row of an inbox of `principal`.
    pub fn insert_for(&self, row: ApprovalRow, principal: Uuid) {
        self.insert(row.clone());
        self.rows.lock().unwrap().get_mut(&row.id).expect("the row").inbox_principal = PrincipalId::from_uuid(principal);
    }

    /// How many times a call read an approval row by its id.
    pub fn row_reads(&self) -> usize {
        self.row_reads.load(Ordering::SeqCst)
    }

    /// How many times a call read the principal or the facts of an inbox.
    pub fn inbox_reads(&self) -> usize {
        self.inbox_reads.load(Ordering::SeqCst)
    }

    /// The stored row `id`.
    pub fn row(&self, id: PendingCallId) -> ApprovalRow {
        self.rows.lock().unwrap()[&id].row.clone()
    }

    /// How many decision events the store wrote.
    pub fn events(&self) -> usize {
        *self.events.lock().unwrap()
    }

    /// Make every call fail: a store outage.
    pub fn fail(&self) {
        self.fails.store(true, Ordering::SeqCst);
    }

    fn check(&self) -> Result<(), StoreError> {
        if self.fails.load(Ordering::SeqCst) {
            return Err(StoreError("the memory store is set to fail".to_owned()));
        }
        Ok(())
    }
}

#[async_trait]
impl ApprovalStore for MemoryApprovals {
    async fn load(&self, id: PendingCallId) -> Result<Option<StoredApproval>, StoreError> {
        self.check()?;
        self.row_reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.rows.lock().unwrap().get(&id).cloned())
    }

    async fn load_in(&self, inbox: &InboxId, id: PendingCallId) -> Result<Option<StoredApproval>, StoreError> {
        self.check()?;
        self.row_reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.rows.lock().unwrap().get(&id).filter(|s| s.row.inbox == *inbox).cloned())
    }

    async fn load_batch(&self, org: Uuid, keys: &[(InboxId, PendingCallId)]) -> Result<Vec<StoredApproval>, StoreError> {
        self.check()?;
        // One read for each key, so a test sees how many rows a batch asks for.
        self.row_reads.fetch_add(keys.len(), Ordering::SeqCst);
        let rows = self.rows.lock().unwrap();
        Ok(keys
            .iter()
            .filter_map(|(inbox, id)| rows.get(id).filter(|s| s.row.inbox == *inbox && inbox.org() == org).cloned())
            .collect())
    }

    async fn inbox_principal(&self, inbox: &InboxId) -> Result<Option<PrincipalId>, StoreError> {
        self.check()?;
        self.inbox_reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.rows.lock().unwrap().values().find(|s| s.row.inbox == *inbox).map(|s| s.inbox_principal.clone()))
    }

    async fn inbox_facts(&self, inbox: &InboxId) -> Result<Option<InboxFacts>, StoreError> {
        self.check()?;
        self.inbox_reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.rows.lock().unwrap().values().find(|s| s.row.inbox == *inbox).map(facts_of))
    }

    async fn decide(&self, inbox: &InboxId, id: PendingCallId, decision: Decision, approver_prn: &str) -> Result<DecideResult, StoreError> {
        self.check()?;
        let mut rows = self.rows.lock().unwrap();
        let stored = rows.get_mut(&id).filter(|s| s.row.inbox == *inbox).ok_or_else(|| StoreError("no row".to_owned()))?;
        let now = Timestamp::now();
        let row = &mut stored.row;
        if row.state == PendingToolCallState::Open && row.decision.is_none() && row.expires_at > now {
            row.state = PendingToolCallState::Decided;
            row.decision = Some(decision);
            row.decided_at = Some(now);
            row.decided_by = Some(approver_prn.to_owned());
            *self.events.lock().unwrap() += 1;
            return Ok(DecideResult::Recorded(row.clone()));
        }
        Ok(DecideResult::NotOpen {
            row: row.clone(),
            expired: row.expires_at <= now,
        })
    }

    async fn list_pending(&self, query: &PendingQuery) -> Result<Vec<PendingRow>, StoreError> {
        self.check()?;
        let now = Timestamp::now();
        let mut found: Vec<PendingRow> = self
            .rows
            .lock()
            .unwrap()
            .values()
            .filter(|s| s.row.inbox.org() == query.org)
            .filter(|s| query.inbox.is_none_or(|i| i == s.row.inbox.uuid()))
            .filter(|s| query.principal.is_none_or(|p| p == s.inbox_principal.uuid()))
            .filter(|s| s.row.state == PendingToolCallState::Open && s.row.expires_at > now && !s.agent_archived)
            .filter(|s| query.after.is_none_or(|c| (s.row.expires_at.as_microsecond(), s.row.id.uuid()) > (c.micros, c.id)))
            .map(|s| PendingRow {
                id: s.row.id,
                facts: facts_of(s),
                created_at: s.row.created_at,
                expires_at: s.row.expires_at,
            })
            .collect();
        found.sort_by_key(|r| (r.expires_at, r.id.uuid()));
        found.truncate(query.limit as usize);
        Ok(found)
    }
}

/// The inbox facts of a stored row. The agent id follows the inbox id.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
fn facts_of(s: &StoredApproval) -> InboxFacts {
    InboxFacts {
        inbox: s.row.inbox.clone(),
        agent: AgentId::new(s.row.inbox.org(), Uuid::from_u128(s.row.inbox.uuid().as_u128() + 0x100)),
        agent_name: s.agent_name.clone(),
        agent_archived: s.agent_archived,
        principal: s.inbox_principal.clone(),
    }
}

/// The session nonce of the defer-commit tests. It is the nonce of `commit::completed_record`.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const SESSION_NONCE: &str = "0123456789abcdef0123456789abcdef";

/// The link base URL of the test issuer.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const LINK_BASE_URL: &str = "https://console.example.test/gateway/approvals";

/// The approval TTL of the tests: 72 hours.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const APPROVAL_TTL_SECS: u32 = 259_200;

/// A nonce source that counts: 1, 2, 3, … in every byte.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub struct CountingNonces(pub AtomicU8);

impl NonceSource for CountingNonces {
    fn nonce(&self) -> [u8; 16] {
        [self.0.fetch_add(1, Ordering::SeqCst) + 1; 16]
    }
}

/// The approval issuer of the tests: the key [`KEY`], [`LINK_BASE_URL`] and counting nonces.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn approval_issuer(ttl_secs: u32) -> Arc<HmacApprovalIssuer> {
    Arc::new(HmacApprovalIssuer::new(
        Arc::new(TokenKeys::from_bytes(KEY, None)),
        IssuerSettings {
            link_base_url: LINK_BASE_URL.to_owned(),
            ttl_secs,
            display_args_max_bytes: 4096,
        },
        Arc::new(MintIds),
        Arc::new(CountingNonces(AtomicU8::new(0))),
    ))
}

/// A committer on `db` with the in-transaction memory store, and with the test issuer of
/// `ttl_secs` when it is set.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn approvals_committer(db: &DatabaseConnection, ttl_secs: Option<u32>) -> PgRunCommitter {
    let committer = PgRunCommitter::new(db.clone(), MemoryCommit::InTransaction(PgMemoryStore::new(db.clone())), MemoryCaps::default(), Arc::new(NoFaults));
    match ttl_secs {
        Some(ttl) => committer.with_approvals(approval_issuer(ttl)),
        None => committer,
    }
}

/// The `tool_deferred` session row of a call with the raw arguments `raw`, and the deferred call
/// as the worker builds it: the hash over the stored form of the row, the redacted arguments.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn deferred_call(id: &str, raw: Value, redacted: Value) -> (SessionRow, DeferredCall) {
    let call = PendingToolCall::new(id, format!("call_{id}"), "send_mail", raw, "The prompt.", vec![]);
    let row = to_session_row(&SessionEvent::tool_deferred(&call)).expect("row");
    let stored = prepare_rows(std::slice::from_ref(&row), SESSION_NONCE);
    let deferred_call = DeferredCall {
        deferral_id: DeferralId::parse(id).expect("deferral id"),
        call_id: CallId::parse(&format!("call_{id}")).expect("call id"),
        tool: "send_mail".to_owned(),
        handoff_path: vec![],
        prompt: "The prompt.".to_owned(),
        redacted_args: redacted,
        args_hash: args_hash(&stored[0].payload["args"]),
    };
    (row, deferred_call)
}
