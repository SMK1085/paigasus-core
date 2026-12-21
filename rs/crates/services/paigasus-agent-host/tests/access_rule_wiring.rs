// SPDX-License-Identifier: Apache-2.0

//! The approval desk and the operator API share ONE `AccessRule`. The rule holds the cache of the
//! principal kinds and the limit of lookups per host. A desk with its own rule gives each service
//! its own cache. `main` calls `wire_access_rule`, so this test checks the real wiring. It needs
//! no database: the stores hold a disconnected connection and no test reads from them.

mod support;

use std::sync::Arc;

use paigasus_agent_host::adapters::approvals::token::TokenKeys;
use paigasus_agent_host::adapters::iam::Iam;
use paigasus_agent_host::adapters::persistence::approval_store::PgApprovalStore;
use paigasus_agent_host::adapters::persistence::operator_store::PgOperatorStore;
use paigasus_agent_host::application::approvals::ApprovalDesk;
use paigasus_agent_host::application::operator::wire_access_rule;
use sea_orm::DatabaseConnection;
use support::approvals::approver_clients;
use support::stub_iam::StubIam;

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

#[test]
fn without_a_desk_the_operator_api_still_gets_a_rule() {
    let iam: Arc<dyn Iam> = Arc::new(StubIam::unprovisioned());
    let store = Arc::new(PgOperatorStore::new(DatabaseConnection::default()));
    let (desk, _admin) = wire_access_rule(&iam, None, None, store, support::operator_memory::operator_memory());
    assert!(desk.is_none());
}
