// SPDX-License-Identifier: Apache-2.0
//! Cedar authorization: schema, engine, model, ports, starter policies (ADR-0013).
pub mod action;
pub mod engine;
pub mod lockout;
pub mod model;
pub mod ports;
pub mod reconcile;
pub mod retirement;
pub mod roles;
pub mod schema;

pub use action::Action;
pub use lockout::{LockoutCheck, LockoutVerdict, PolicyChange, check_self_lockout};
pub use model::{AccessRequest, AuthzError, Decision, Effect, GrantScope, PolicyDocument, PutOutcome, RequestContext, Role, RoleGrant, RoleGrantFilter, RoleGrantRef};
pub use ports::{
    AgentGrantRemover, AuditSink, Authorizer, DecisionCache, EntitySliceLoader, LastAdminGuard, PlatformAccess, PlatformAccessGuard, PolicyStore, RoleGrantQuery, RoleGrantStore,
    SystemPolicyReconciler, SystemRoleReconciler,
};
pub use reconcile::{PolicyContent, RoleOutcome, StarterPolicyOutcome, StoredPolicyRow, StoredRoleRow};
