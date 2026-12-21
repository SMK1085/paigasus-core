// SPDX-License-Identifier: Apache-2.0

//! The approval desk and the operator API share ONE `AccessRule`. The rule holds the cache of the
//! principal kinds and the limit of lookups per host. A desk with its own rule gives each service
//! its own cache. `main` calls `wire_access_rule`, so this test checks the real wiring. It needs
//! no database: the stores hold a disconnected connection and no test reads from them.

mod support;

use std::sync::Arc;

use paigasus_agent_host::adapters::approvals::token::TokenKeys;
use paigasus_agent_host::adapters::iam::CallerCredential;
use paigasus_agent_host::adapters::iam::Iam;
use paigasus_agent_host::adapters::persistence::approval_store::PgApprovalStore;
use paigasus_agent_host::adapters::persistence::operator_store::PgOperatorStore;
use paigasus_agent_host::application::approvals::ApprovalDesk;
use paigasus_agent_host::application::auth::{Caller, CallerKind};
use paigasus_agent_host::application::operator::{Access, wire_access_rule};
use paigasus_agent_host_core::ids::PrincipalId;
use sea_orm::DatabaseConnection;
use support::approvals::approver_clients;
use support::fake_iam::{APPROVER_CLIENT, FAKE_ISSUER};
use support::stub_iam::StubIam;
use uuid::Uuid;

#[test]
fn the_desk_and_the_operator_api_get_one_access_rule() {
    let iam: Arc<dyn Iam> = Arc::new(StubIam::unprovisioned());
    let db = DatabaseConnection::default();
    let desk = ApprovalDesk::new(
        Arc::new(PgApprovalStore::new(db.clone())),
        Arc::new(TokenKeys::from_bytes(b"0123456789abcdef0123456789abcdef", None)),
        Arc::clone(&iam),
        approver_clients(),
    );
    let (desk, admin) = wire_access_rule(&iam, None, Some(desk), Arc::new(PgOperatorStore::new(db)), support::operator_memory::operator_memory());
    let desk = desk.expect("the desk comes back");
    assert!(Arc::ptr_eq(desk.access_rule(), admin.access_rule()), "the desk and the operator API have different rules");
}

/// A caller of the console: an OIDC user whose token was issued to `client`.
fn console_caller(client: &str) -> Caller {
    Caller {
        principal: PrincipalId::from_uuid(Uuid::from_u128(0xa11ce)),
        credential: CallerCredential::Bearer("token".to_owned()),
        kind: CallerKind::Oidc {
            member_orgs: vec![],
            issuer: FAKE_ISSUER.to_owned(),
            authorized_party: Some(client.to_owned()),
        },
    }
}

#[test]
fn the_approver_list_of_the_desk_reaches_the_operator_api() {
    let iam: Arc<dyn Iam> = Arc::new(StubIam::unprovisioned());
    let db = DatabaseConnection::default();
    let desk = ApprovalDesk::new(
        Arc::new(PgApprovalStore::new(db.clone())),
        Arc::new(TokenKeys::from_bytes(b"0123456789abcdef0123456789abcdef", None)),
        Arc::clone(&iam),
        approver_clients(),
    );
    let (_desk, admin) = wire_access_rule(&iam, None, Some(desk), Arc::new(PgOperatorStore::new(db)), support::operator_memory::operator_memory());
    assert!(
        admin.caller_can_approve(&console_caller(APPROVER_CLIENT), Access::Owner),
        "an owner with an approver client cannot approve"
    );
    assert!(!admin.caller_can_approve(&console_caller("paigasus-cli"), Access::Owner), "an owner with another client can approve");
    assert!(!admin.caller_can_approve(&console_caller(APPROVER_CLIENT), Access::Admin), "an admin can approve");
}

#[test]
fn without_a_desk_the_operator_api_still_gets_a_rule_and_nobody_can_approve() {
    let iam: Arc<dyn Iam> = Arc::new(StubIam::unprovisioned());
    let store = Arc::new(PgOperatorStore::new(DatabaseConnection::default()));
    let (desk, admin) = wire_access_rule(&iam, None, None, store, support::operator_memory::operator_memory());
    assert!(desk.is_none());
    let _rule = admin.access_rule();
    assert!(!admin.caller_can_approve(&console_caller(APPROVER_CLIENT), Access::Owner), "a host with no desk lets an owner approve");
}

/// `main` must reach the services only through `wire_access_rule`. A direct call of one of the
/// constructors would give the desk and the operator API two rules, or no approver list. `boot`
/// needs a live database, so this test reads the source text.
#[test]
fn main_wires_the_services_only_through_wire_access_rule() {
    let source = include_str!("../src/main.rs");
    // The needles are built from parts, so this test does not count itself.
    let wire = concat!("wire_access_rule", "(");
    let forbidden = [concat!("AccessRule", "::new("), concat!("OperatorAdmin", "::new("), concat!(".with_access_rule", "(")];
    let calls = source
        .lines()
        .filter(|line| line.contains(wire) && !line.trim_start().starts_with("//") && !line.contains("use "))
        .count();
    assert_eq!(calls, 1, "main.rs does not call wire_access_rule exactly once, or the line format changed");
    for needle in forbidden {
        assert_eq!(source.matches(needle).count(), 0, "main.rs calls `{needle}` itself, or the line format changed");
    }
}
