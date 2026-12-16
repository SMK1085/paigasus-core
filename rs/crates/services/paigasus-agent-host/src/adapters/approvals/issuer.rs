// SPDX-License-Identifier: Apache-2.0

//! The HMAC approval issuer: one instant in, the row, the expiry timer, the token and the texts
//! out.
//!
//! The instant of the input is the only clock. `expires_at` is computed once, and the row, the
//! timer, the MAC and the email body all use that one whole-second value.

use std::sync::Arc;

use paigasus_agent_host_core::deferral::approval::{ApprovalIssuer, BodyFacts, IssueError, IssueInput, IssuedApproval, approval_body, approval_expiry, approval_subject, display_copy};
use paigasus_agent_host_core::deferral::{CallStatus, PendingToolCall};
use paigasus_agent_host_core::ids::{PendingCallId, TimerId};
use paigasus_agent_host_core::ports::IdSource;
use paigasus_agent_host_core::timer::{Note, Timer, TimerKind, TimerOrigin, TimerParts, TimerStatus};

use super::token::{MacFields, TokenKeys, sign};

/// The fixed note of an expiry timer.
pub const EXPIRY_NOTE: &str = "approval expiry";

/// The source of token nonces.
pub trait NonceSource: Send + Sync {
    /// 16 random bytes.
    fn nonce(&self) -> [u8; 16];
}

/// The production nonce source: the `aws_lc_rs` system random generator.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemNonces;

impl NonceSource for SystemNonces {
    fn nonce(&self) -> [u8; 16] {
        let mut out = [0u8; 16];
        // AWS-LC aborts the process when its generator fails, so this error does not occur.
        aws_lc_rs::rand::fill(&mut out).expect("the system random generator gives bytes");
        out
    }
}

/// The settings of the issuer that come from `[approvals]`.
#[derive(Debug, Clone)]
pub struct IssuerSettings {
    /// The base of the confirmation page. The issuer removes one trailing `/`.
    pub link_base_url: String,
    /// The time from the defer commit to the expiry.
    pub ttl_secs: u32,
    /// The cut length of the display copy.
    pub display_args_max_bytes: usize,
}

/// The [`ApprovalIssuer`] of the agent host.
pub struct HmacApprovalIssuer {
    keys: Arc<TokenKeys>,
    link_base_url: String,
    ttl_secs: u32,
    display_max: usize,
    ids: Arc<dyn IdSource>,
    nonces: Arc<dyn NonceSource>,
}

impl HmacApprovalIssuer {
    #[must_use]
    pub fn new(keys: Arc<TokenKeys>, settings: IssuerSettings, ids: Arc<dyn IdSource>, nonces: Arc<dyn NonceSource>) -> Self {
        Self {
            keys,
            link_base_url: settings.link_base_url.strip_suffix('/').unwrap_or(&settings.link_base_url).to_owned(),
            ttl_secs: settings.ttl_secs,
            display_max: settings.display_args_max_bytes,
            ids,
            nonces,
        }
    }
}

impl ApprovalIssuer for HmacApprovalIssuer {
    fn issue(&self, input: &IssueInput<'_>) -> Result<Vec<IssuedApproval>, IssueError> {
        let expires_at = approval_expiry(input.now, self.ttl_secs);
        let note = Note::parse(EXPIRY_NOTE).expect("the fixed note is valid");
        input
            .calls
            .iter()
            .map(|call| {
                let id = PendingCallId::from_uuid(self.ids.new_uuid());
                let token_nonce = self.nonces.nonce();
                let token = sign(
                    &self.keys,
                    &MacFields {
                        inbox: &input.inbox,
                        thread: input.thread,
                        id,
                        deferral_id: &call.deferral_id,
                        call_id: &call.call_id,
                        args_hash: &call.args_hash,
                        expires_at,
                        nonce: &token_nonce,
                    },
                );
                let approval_url = format!("{}/{token}", self.link_base_url);
                let timer = Timer::try_new(TimerParts {
                    id: TimerId::from_uuid(self.ids.new_uuid()),
                    inbox: input.inbox.clone(),
                    kind: TimerKind::FollowUp,
                    thread: Some(input.thread),
                    note: note.clone(),
                    origin: TimerOrigin::System,
                    status: TimerStatus::Active,
                    scheduled_at: expires_at,
                    next_fire_at: expires_at,
                    deferral_id: Some(call.deferral_id.clone()),
                })
                .map_err(|e| IssueError::Failed(e.to_string()))?;
                let (display_args, display_truncated) = display_copy(&call.redacted_args, self.display_max);
                let subject = approval_subject(input.agent_name, &call.tool);
                let body = approval_body(&BodyFacts {
                    agent_name: input.agent_name,
                    tool: &call.tool,
                    prompt: &call.prompt,
                    approval_url: &approval_url,
                    args_hash: &call.args_hash,
                    expires_at,
                    display_args: &display_args,
                    display_truncated,
                });
                let row = PendingToolCall {
                    id,
                    inbox: input.inbox.clone(),
                    thread: input.thread,
                    run: input.run.clone(),
                    deferral_id: call.deferral_id.clone(),
                    call_id: call.call_id.clone(),
                    tool: call.tool.clone(),
                    handoff_path: call.handoff_path.clone(),
                    prompt: call.prompt.clone(),
                    display_args,
                    display_truncated,
                    args_hash: call.args_hash,
                    expires_at,
                    status: CallStatus::open(),
                };
                Ok(IssuedApproval {
                    row,
                    token_nonce,
                    timer,
                    token,
                    approval_url,
                    subject,
                    body,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    use jiff::Timestamp;
    use paigasus_agent_host_core::deferral::ArgsHash;
    use paigasus_agent_host_core::deferral::approval::DeferredCall;
    use paigasus_agent_host_core::ids::{AgentId, CallId, DeferralId, InboxId, RunId, ThreadId};
    use serde_json::json;
    use uuid::Uuid;

    use super::super::token::{parse, verify};
    use super::*;

    struct CountingIds(AtomicU64);

    impl IdSource for CountingIds {
        fn new_uuid(&self) -> Uuid {
            Uuid::from_u128(u128::from(self.0.fetch_add(1, Ordering::SeqCst)))
        }
    }

    struct FixedNonces(Mutex<u8>);

    impl NonceSource for FixedNonces {
        fn nonce(&self) -> [u8; 16] {
            let mut n = self.0.lock().unwrap();
            *n += 1;
            [*n; 16]
        }
    }

    const KEY: &[u8; 32] = b"0123456789abcdef0123456789abcdef";

    fn issuer(base: &str) -> HmacApprovalIssuer {
        HmacApprovalIssuer::new(
            Arc::new(TokenKeys::from_bytes(KEY, None)),
            IssuerSettings {
                link_base_url: base.to_owned(),
                ttl_secs: 259_200,
                display_args_max_bytes: 4096,
            },
            Arc::new(CountingIds(AtomicU64::new(0x100))),
            Arc::new(FixedNonces(Mutex::new(0))),
        )
    }

    fn calls() -> Vec<DeferredCall> {
        ["a", "b"]
            .into_iter()
            .map(|n| DeferredCall {
                deferral_id: DeferralId::parse(&format!("def-{n}")).unwrap(),
                call_id: CallId::parse(&format!("call_{n}")).unwrap(),
                tool: "send_mail".to_owned(),
                handoff_path: vec![],
                prompt: "The prompt.".to_owned(),
                redacted_args: json!({"to": n}),
                args_hash: ArgsHash::from_bytes([0xab; 32]),
            })
            .collect()
    }

    fn issue(issuer: &HmacApprovalIssuer, now: &str) -> Vec<IssuedApproval> {
        let org = Uuid::from_u128(1);
        let calls = calls();
        issuer
            .issue(&IssueInput {
                now: now.parse().unwrap(),
                inbox: InboxId::new(org, Uuid::from_u128(2)),
                inbox_prn: "prn",
                agent: AgentId::new(org, Uuid::from_u128(3)),
                agent_name: "Helper",
                thread: ThreadId::from_uuid(Uuid::from_u128(4)),
                run: RunId::new(org, Uuid::from_u128(5)),
                calls: &calls,
            })
            .unwrap()
    }

    #[test]
    fn one_clock_feeds_row_timer_mac_and_body() {
        let issuer = issuer("https://console.example.test/gateway/approvals");
        let issued = issue(&issuer, "2026-12-15T10:00:00.400Z");
        assert_eq!(issued.len(), 2);
        let want: Timestamp = "2026-12-18T10:00:01Z".parse().unwrap();
        for (i, a) in issued.iter().enumerate() {
            assert_eq!(a.row.expires_at, want);
            assert_eq!(a.timer.next_fire_at(), want);
            assert_eq!(a.timer.scheduled_at(), want);
            assert!(a.body.contains("This request expires at 2026-12-18T10:00:01Z."), "{}", a.body);
            let nonce = [u8::try_from(i + 1).unwrap(); 16];
            assert_eq!(a.token_nonce, nonce);
            let parsed = parse(&a.token).unwrap();
            assert_eq!(parsed.id, a.row.id);
            let fields = |expires_at| MacFields {
                inbox: &a.row.inbox,
                thread: a.row.thread,
                id: a.row.id,
                deferral_id: &a.row.deferral_id,
                call_id: &a.row.call_id,
                args_hash: &a.row.args_hash,
                expires_at,
                nonce: &a.token_nonce,
            };
            // The MAC holds the same whole second, and no other second.
            assert!(verify(&issuer.keys, &parsed, &fields(want)));
            assert!(!verify(&issuer.keys, &parsed, &fields("2026-12-18T10:00:00Z".parse().unwrap())));
            assert!(a.row.status == CallStatus::open());
            assert_eq!(a.row.display_args, format!("{{\"to\":\"{}\"}}", ["a", "b"][i]));
        }
        assert_ne!(issued[0].row.id, issued[1].row.id);
        assert_ne!(issued[0].token, issued[1].token);
    }

    #[test]
    fn the_timer_is_a_system_follow_up_with_the_fixed_note() {
        let issued = issue(&issuer("https://x.test/a"), "2026-12-15T10:00:00Z");
        for a in &issued {
            let t = &a.timer;
            assert_eq!(t.origin(), TimerOrigin::System);
            assert!(matches!(t.kind(), TimerKind::FollowUp));
            assert_eq!(t.status(), TimerStatus::Active);
            assert_eq!(t.note().as_str(), "approval expiry");
            assert_eq!(t.thread(), Some(a.row.thread));
            assert_eq!(t.inbox(), &a.row.inbox);
            assert_eq!(t.deferral_id(), Some(&a.row.deferral_id));
            assert_ne!(t.id().uuid(), a.row.id.uuid());
        }
    }

    #[test]
    fn the_url_is_the_base_plus_the_token() {
        for base in ["https://x.test/gateway/approvals", "https://x.test/gateway/approvals/"] {
            let issued = issue(&issuer(base), "2026-12-15T10:00:00Z");
            for a in &issued {
                assert_eq!(a.approval_url, format!("https://x.test/gateway/approvals/{}", a.token));
                assert!(a.body.contains(&format!("\n{}\n", a.approval_url)), "{}", a.body);
                assert_eq!(a.subject, "Approval needed: Helper wants to run send_mail");
            }
        }
        // Only one trailing `/` goes.
        let issued = issue(&issuer("https://x.test/a//"), "2026-12-15T10:00:00Z");
        assert_eq!(issued[0].approval_url, format!("https://x.test/a//{}", issued[0].token));
    }

    #[test]
    fn the_system_nonces_differ() {
        assert_ne!(SystemNonces.nonce(), SystemNonces.nonce());
    }
}
