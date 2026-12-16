// SPDX-License-Identifier: Apache-2.0

//! Helpers for the tests of the reply endpoint of deferred tool calls: the callers of the fake
//! IAM, the token of a row, and an in-memory `ApprovalStore`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use jiff::Timestamp;
use paigasus_agent_host::adapters::approvals::token::{MacFields, TokenKeys, sign};
use paigasus_agent_host::adapters::iam::{Iam, IamClient};
use paigasus_agent_host::application::approvals::{ApprovalRow, ApprovalStore, DecideResult, StoredApproval};
use paigasus_agent_host::config::{IamClientConfig, IamTlsConfig};
use paigasus_agent_host_core::deferral::{ArgsHash, Decision, PendingToolCallState};
use paigasus_agent_host_core::ids::{CallId, DeferralId, InboxId, PendingCallId, PrincipalId, ThreadId};
use paigasus_agent_host_core::ports::StoreError;
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::fake_iam::{FakeIam, serve_grpc};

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
/// conditional update of the Postgres store and counts the decision events.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[derive(Default)]
pub struct MemoryApprovals {
    rows: Mutex<HashMap<PendingCallId, StoredApproval>>,
    events: Mutex<usize>,
    fails: AtomicBool,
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
        Ok(self.rows.lock().unwrap().get(&id).cloned())
    }

    async fn decide(&self, id: PendingCallId, decision: Decision, approver_prn: &str) -> Result<DecideResult, StoreError> {
        self.check()?;
        let mut rows = self.rows.lock().unwrap();
        let stored = rows.get_mut(&id).ok_or_else(|| StoreError("no row".to_owned()))?;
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
}
