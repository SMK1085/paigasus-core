// SPDX-License-Identifier: Apache-2.0

//! The self-lockout decision (SMA-1120): does the change of one policy take away the right of its caller
//! to put or to delete policies?
//!
//! Pure, no I/O. The caller of this module reads the policies and the grants under a lock, and gives them
//! here. The decision uses `PolicyEngine::compile` and `PolicyEngine::decide`, as the authorizer does, so
//! the answer for the candidate set is the answer that the next request gets.
//!
//! **A row at a linked id.** The load links each grant as `grant:<uuid>`. A stored row with that id makes
//! the whole load fail, so the row never has an effect. The check leaves out such a row, for a grant of any
//! principal. A row at a `grant:` id that no grant links is a live policy, and it stays.
//!
//! **Limits.** The decision is for the state of now. A policy with a condition that changes later can lock
//! the caller out later. The decision says nothing about the rights of other principals.

use super::action::Action;
use super::engine::{GRANT_POLICY_ID_PREFIX, PolicyEngine};
use super::model::{AccessRequest, AuthzError, Effect, EntitySlice, PolicyDocument, PolicyKind, RequestContext, RoleGrant, root_prn};
use super::ports::PlatformAccess;
use paigasus_kernel::Prn;

/// One change of the stored policies.
#[derive(Debug, Clone, Copy)]
pub enum PolicyChange<'a> {
    /// Add the document, or replace the document with the same id.
    Put(&'a PolicyDocument),
    /// Remove the document with this id.
    Delete(&'a str),
}

impl PolicyChange<'_> {
    fn policy_id(&self) -> &str {
        match self {
            Self::Put(doc) => &doc.policy_id,
            Self::Delete(id) => id,
        }
    }
}

/// The answer of [`check_self_lockout`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockoutVerdict {
    /// The caller keeps each right that it has now.
    Permitted,
    /// The caller does not have the right for this change now. A revoke was faster.
    ActionDenied,
    /// The change takes away `PutPolicy` or `DeletePolicy` at Root from the caller.
    SelfLockout,
}

/// The answer, and what the check could not read.
#[derive(Debug, PartialEq, Eq)]
pub struct LockoutCheck {
    pub verdict: LockoutVerdict,
    /// Ids of stored policies that the load cannot use, sorted: a row that does not compile, and a row at
    /// the linked id of a grant. The check leaves them out. The caller logs them.
    pub skipped: Vec<String>,
}

/// The right to put and the right to delete policies.
#[derive(Debug, Clone, Copy)]
struct PolicyRights {
    put: bool,
    delete: bool,
}

/// Decides if `caller` still has `PutPolicy` and `DeletePolicy` at Root after `change`. A right that the
/// caller does not have now is not a loss.
///
/// - `access.policies` is every stored policy. A stored policy that the load cannot use is left out:
///   without this rule, nobody could delete a bad row.
/// - `access.caller_grants` is every role grant of `caller`. The check links no other grant. That is
///   sufficient, because a role template permits only its own `?principal`.
/// - `access.row_grants` is each grant of any principal whose linked id is the id of a row.
/// - `slice` is the entity slice for (Root, `caller`).
///
/// # Errors
/// The compile error of the candidate set. The document of a [`PolicyChange::Put`] is never left out.
pub fn check_self_lockout(access: &PlatformAccess, slice: &EntitySlice, caller: &Prn, change: PolicyChange<'_>) -> Result<LockoutCheck, AuthzError> {
    let (policies, caller_grants) = (&access.policies, &access.caller_grants);
    let (mut set, unusable): (Vec<PolicyDocument>, Vec<PolicyDocument>) = policies.iter().cloned().partition(|doc| PolicyEngine::compile(std::slice::from_ref(doc), &[]).is_ok());
    let grants: Vec<&RoleGrant> = caller_grants.iter().chain(&access.row_grants).collect();
    let mut skipped: Vec<String> = unusable.into_iter().map(|doc| doc.policy_id).collect();
    skipped.extend(rows_at_linked_ids(&set, &grants));
    skipped.sort_unstable();
    skipped.dedup();

    let before = policy_rights(&set, &grants, caller_grants, slice, caller)?;
    let has_right_now = match change {
        PolicyChange::Put(_) => before.put,
        PolicyChange::Delete(_) => before.delete,
    };
    if !has_right_now {
        return Ok(LockoutCheck {
            verdict: LockoutVerdict::ActionDenied,
            skipped,
        });
    }

    set.retain(|doc| doc.policy_id != change.policy_id());
    if let PolicyChange::Put(doc) = change {
        set.push(doc.clone());
    }
    let after = policy_rights(&set, &grants, caller_grants, slice, caller)?;

    let loses_a_right = (before.put && !after.put) || (before.delete && !after.delete);
    let verdict = if loses_a_right { LockoutVerdict::SelfLockout } else { LockoutVerdict::Permitted };
    Ok(LockoutCheck { verdict, skipped })
}

/// The ids of the rows in `policies` that are the linked id of one of `grants`. As
/// [`PolicyEngine::compile`], a grant links only when `policies` has the template of its role.
fn rows_at_linked_ids(policies: &[PolicyDocument], grants: &[&RoleGrant]) -> Vec<String> {
    let linked: Vec<String> = grants
        .iter()
        .filter(|g| policies.iter().any(|p| p.kind == PolicyKind::Template && p.policy_id == g.role_key))
        .map(|g| format!("{GRANT_POLICY_ID_PREFIX}{}", g.id))
        .collect();
    policies.iter().filter(|p| linked.contains(&p.policy_id)).map(|p| p.policy_id.clone()).collect()
}

/// What `caller` can do with `policies`. `grants` are all the grants that collide or that the check links.
fn policy_rights(policies: &[PolicyDocument], grants: &[&RoleGrant], caller_grants: &[RoleGrant], slice: &EntitySlice, caller: &Prn) -> Result<PolicyRights, AuthzError> {
    let left_out = rows_at_linked_ids(policies, grants);
    let usable: Vec<PolicyDocument> = policies.iter().filter(|p| !left_out.contains(&p.policy_id)).cloned().collect();
    let compiled = PolicyEngine::compile(&usable, caller_grants)?;
    let permits = |action| {
        let req = AccessRequest {
            principal: caller.clone(),
            action,
            resource: root_prn(),
            context: RequestContext::empty(),
        };
        PolicyEngine::decide(&compiled.policy_set, slice, &req).effect == Effect::Allow
    };
    Ok(PolicyRights {
        put: permits(Action::PutPolicy),
        delete: permits(Action::DeletePolicy),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authz::model::{ContextValue, GrantScope, ROOT_ENTITY, SliceEntity};
    use crate::authz::roles::starter_policies;
    use crate::value::PrincipalId;
    use chrono::Utc;
    use paigasus_kernel::to_cedar_uid;
    use std::collections::BTreeMap;
    use uuid::Uuid;

    const HARMLESS: &str = r#"permit(principal, action == Pgs::Iam::Action::"GetTeam", resource);"#;
    const WIDE_FORBID: &str = "forbid(principal, action, resource);";
    /// The policy of RUNBOOK-observability.md that stops the identity-link writes.
    const DISABLE_IDENTITY_LINK_WRITES: &str =
        r#"forbid(principal, action in [Pgs::Iam::Action::"LinkExternalIdentity", Pgs::Iam::Action::"UnlinkExternalIdentity", Pgs::Iam::Action::"ChangeUserEmail"], resource);"#;

    fn principal(n: u128) -> Prn {
        Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).unwrap()
    }

    fn caller() -> Prn {
        principal(1)
    }

    /// The Cedar text that names a principal, for example `Pgs::Iam::Principal::"<id>"`.
    fn cedar_name(prn: &Prn) -> String {
        let uid = to_cedar_uid(prn);
        format!("{}::\"{}\"", uid.entity_type, uid.entity_id)
    }

    fn slice() -> EntitySlice {
        let uid = to_cedar_uid(&caller());
        EntitySlice {
            entities: vec![
                SliceEntity {
                    uid: (ROOT_ENTITY.0.to_string(), ROOT_ENTITY.1.to_string()),
                    parents: vec![],
                    attrs: BTreeMap::new(),
                },
                SliceEntity {
                    uid: (uid.entity_type, uid.entity_id),
                    parents: vec![],
                    attrs: BTreeMap::from([
                        ("kind".to_string(), ContextValue::Str("user".to_string())),
                        ("status".to_string(), ContextValue::Str("active".to_string())),
                    ]),
                },
            ],
        }
    }

    fn static_doc(policy_id: &str, source: &str) -> PolicyDocument {
        let now = Utc::now();
        PolicyDocument {
            policy_id: policy_id.to_string(),
            kind: PolicyKind::Static,
            source: source.to_string(),
            description: String::new(),
            system: false,
            created_at: now,
            updated_at: now,
        }
    }

    fn admin_grant() -> RoleGrant {
        let id = Uuid::from_u128(0xa1);
        RoleGrant {
            id,
            principal: PrincipalId::from_prn(caller()),
            role_key: "platform_admin".to_string(),
            scope: GrantScope::Root,
            linked_policy_id: format!("grant:{id}"),
            created_at: Utc::now(),
        }
    }

    /// A permit of `actions` at any resource, for the caller only.
    fn permit_for_caller(policy_id: &str, actions: &str) -> PolicyDocument {
        static_doc(policy_id, &format!("permit(principal == {}, action in [{actions}], resource);", cedar_name(&caller())))
    }

    const BOTH: &str = r#"Pgs::Iam::Action::"PutPolicy", Pgs::Iam::Action::"DeletePolicy""#;
    const PUT_ONLY: &str = r#"Pgs::Iam::Action::"PutPolicy""#;
    const DELETE_ONLY: &str = r#"Pgs::Iam::Action::"DeletePolicy""#;

    /// Runs the check on the starter policies plus `policies`.
    fn full_check(policies: &[PolicyDocument], grants: &[RoleGrant], change: PolicyChange<'_>) -> LockoutCheck {
        full_check_with_row_grants(policies, grants, &[], change)
    }

    /// As [`full_check`], with the grants of any principal that collide with a stored row.
    fn full_check_with_row_grants(policies: &[PolicyDocument], grants: &[RoleGrant], row_grants: &[RoleGrant], change: PolicyChange<'_>) -> LockoutCheck {
        check_self_lockout(&access(policies, grants, row_grants), &slice(), &caller(), change).unwrap()
    }

    fn access(policies: &[PolicyDocument], grants: &[RoleGrant], row_grants: &[RoleGrant]) -> PlatformAccess {
        let mut stored = starter_policies();
        stored.extend_from_slice(policies);
        PlatformAccess {
            policies: stored,
            caller_grants: grants.to_vec(),
            row_grants: row_grants.to_vec(),
        }
    }

    /// The `platform_admin` grant of a principal that is not the caller.
    fn other_grant() -> RoleGrant {
        let id = Uuid::from_u128(0xb2);
        RoleGrant {
            id,
            principal: PrincipalId::from_prn(principal(2)),
            linked_policy_id: format!("grant:{id}"),
            ..admin_grant()
        }
    }

    fn check(policies: &[PolicyDocument], grants: &[RoleGrant], change: PolicyChange<'_>) -> LockoutVerdict {
        full_check(policies, grants, change).verdict
    }

    #[test]
    fn refuses_each_new_policy_that_takes_a_right_of_the_caller() {
        let me = cedar_name(&caller());
        for (name, source) in [
            ("a wide forbid", WIDE_FORBID.to_string()),
            ("a forbid of DeletePolicy only", format!("forbid(principal, action in [{DELETE_ONLY}], resource);")),
            ("a forbid of PutPolicy only", format!("forbid(principal, action in [{PUT_ONLY}], resource);")),
            ("a forbid that names the caller", format!("forbid(principal == {me}, action, resource);")),
            (
                "a forbid of the kind of the caller",
                r#"forbid(principal, action, resource) when { principal.kind == "user" };"#.to_string(),
            ),
            (
                "a policy that fails at evaluation",
                "forbid(principal, action, resource) when { 9223372036854775807 + 1 > 0 };".to_string(),
            ),
        ] {
            let doc = static_doc("custom-x", &source);
            assert_eq!(check(&[], &[admin_grant()], PolicyChange::Put(&doc)), LockoutVerdict::SelfLockout, "{name}");
        }
    }

    #[test]
    fn refuses_the_edit_of_a_harmless_policy_into_a_wide_forbid() {
        let stored = static_doc("custom-x", HARMLESS);
        let edited = static_doc("custom-x", WIDE_FORBID);
        assert_eq!(check(&[stored], &[admin_grant()], PolicyChange::Put(&edited)), LockoutVerdict::SelfLockout);
    }

    #[test]
    fn refuses_a_change_of_the_only_permit_of_the_caller() {
        let only = permit_for_caller("custom-a", BOTH);
        assert_eq!(check(std::slice::from_ref(&only), &[], PolicyChange::Delete("custom-a")), LockoutVerdict::SelfLockout, "delete");
        let harmless = static_doc("custom-a", HARMLESS);
        assert_eq!(check(std::slice::from_ref(&only), &[], PolicyChange::Put(&harmless)), LockoutVerdict::SelfLockout, "replace");
        let narrower = permit_for_caller("custom-a", PUT_ONLY);
        assert_eq!(check(&[only], &[], PolicyChange::Put(&narrower)), LockoutVerdict::SelfLockout, "loses DeletePolicy only");
    }

    #[test]
    fn permits_the_delete_of_one_of_two_permits() {
        let stored = [permit_for_caller("custom-a", BOTH), permit_for_caller("custom-b", BOTH)];
        assert_eq!(check(&stored, &[], PolicyChange::Delete("custom-a")), LockoutVerdict::Permitted);
    }

    #[test]
    fn permits_a_new_policy_that_leaves_the_rights_of_the_caller() {
        let other = cedar_name(&principal(2));
        for (name, source) in [
            ("disable-identity-link-writes", DISABLE_IDENTITY_LINK_WRITES.to_string()),
            ("a forbid that names another principal", format!("forbid(principal == {other}, action, resource);")),
            ("a permit", HARMLESS.to_string()),
        ] {
            let doc = static_doc("custom-x", &source);
            assert_eq!(check(&[], &[admin_grant()], PolicyChange::Put(&doc)), LockoutVerdict::Permitted, "{name}");
        }
    }

    #[test]
    fn permits_the_delete_of_a_forbid_and_of_an_unknown_id() {
        let stored = static_doc("custom-x", r#"forbid(principal, action == Pgs::Iam::Action::"GetTeam", resource);"#);
        assert_eq!(check(std::slice::from_ref(&stored), &[admin_grant()], PolicyChange::Delete("custom-x")), LockoutVerdict::Permitted);
        assert_eq!(check(&[stored], &[admin_grant()], PolicyChange::Delete("unknown")), LockoutVerdict::Permitted);
    }

    /// A right that the caller never had is not a loss.
    #[test]
    fn a_caller_with_one_of_the_two_rights_keeps_only_that_one() {
        let harmless = static_doc("custom-x", HARMLESS);
        let put_only = [permit_for_caller("custom-a", PUT_ONLY)];
        assert_eq!(check(&put_only, &[], PolicyChange::Put(&harmless)), LockoutVerdict::Permitted);
        assert_eq!(check(&put_only, &[], PolicyChange::Delete("custom-x")), LockoutVerdict::ActionDenied);

        let delete_only = [permit_for_caller("custom-a", DELETE_ONLY)];
        assert_eq!(check(&delete_only, &[], PolicyChange::Delete("custom-x")), LockoutVerdict::Permitted);
        assert_eq!(check(&delete_only, &[], PolicyChange::Put(&harmless)), LockoutVerdict::ActionDenied);
    }

    #[test]
    fn a_caller_with_no_right_is_denied_before_the_change_is_looked_at() {
        for source in [HARMLESS, WIDE_FORBID] {
            let doc = static_doc("custom-x", source);
            assert_eq!(check(&[], &[], PolicyChange::Put(&doc)), LockoutVerdict::ActionDenied);
        }
        // The new policy gives the right to its own caller. The right must exist before the change.
        let own_permit = permit_for_caller("custom-x", BOTH);
        assert_eq!(check(&[], &[], PolicyChange::Put(&own_permit)), LockoutVerdict::ActionDenied);
    }

    #[test]
    fn a_stored_policy_that_does_not_compile_does_not_stop_its_own_repair() {
        let two = format!("{HARMLESS}\n{HARMLESS}");
        let stored = [static_doc("bad-2", &two), static_doc("bad-1", &two)];
        let bad = vec!["bad-1".to_string(), "bad-2".to_string()];

        let deleted = full_check(&stored, &[admin_grant()], PolicyChange::Delete("bad-1"));
        assert_eq!(
            deleted,
            LockoutCheck {
                verdict: LockoutVerdict::Permitted,
                skipped: bad.clone()
            }
        );

        let repaired = static_doc("bad-1", HARMLESS);
        let put = full_check(&stored, &[admin_grant()], PolicyChange::Put(&repaired));
        assert_eq!(
            put,
            LockoutCheck {
                verdict: LockoutVerdict::Permitted,
                skipped: bad
            }
        );
    }

    #[test]
    fn a_stored_policy_at_the_linked_id_of_a_grant_can_be_deleted() {
        let grant = admin_grant();
        let id = format!("grant:{}", grant.id);
        let got = full_check(&[static_doc(&id, HARMLESS)], &[grant], PolicyChange::Delete(&id));
        assert_eq!(
            got,
            LockoutCheck {
                verdict: LockoutVerdict::Permitted,
                skipped: vec![id]
            }
        );
    }

    /// The policy load fails on a row at the linked id of ANY grant, so the row has no effect. It must not
    /// stop its own delete.
    #[test]
    fn a_forbid_at_the_linked_id_of_a_grant_of_a_different_principal_can_be_deleted() {
        let grant = other_grant();
        let id = grant.linked_policy_id.clone();
        let got = full_check_with_row_grants(&[static_doc(&id, WIDE_FORBID)], &[admin_grant()], &[grant], PolicyChange::Delete(&id));
        assert_eq!(
            got,
            LockoutCheck {
                verdict: LockoutVerdict::Permitted,
                skipped: vec![id]
            }
        );
    }

    /// A permit in such a row gives no right after a load, so it must not hide a lockout.
    #[test]
    fn a_permit_at_the_linked_id_of_a_grant_of_a_different_principal_does_not_hide_a_lockout() {
        let grant = other_grant();
        let stored = [permit_for_caller(&grant.linked_policy_id, BOTH), permit_for_caller("custom-a", BOTH)];
        let got = full_check_with_row_grants(&stored, &[], &[grant], PolicyChange::Delete("custom-a"));
        assert_eq!(got.verdict, LockoutVerdict::SelfLockout);
    }

    /// A row at a `grant:` id that no grant links is loaded as each other row, so it stays in the check.
    #[test]
    fn a_row_at_a_grant_id_that_no_grant_links_is_a_live_policy() {
        let id = "grant:00000000-0000-0000-0000-0000000000ff";
        let forbid = static_doc(id, WIDE_FORBID);
        let got = full_check(&[forbid], &[admin_grant()], PolicyChange::Delete(id));
        assert_eq!(got.verdict, LockoutVerdict::ActionDenied, "the forbid is live");

        let permit = permit_for_caller(id, BOTH);
        let got = full_check(&[permit], &[], PolicyChange::Delete(id));
        assert_eq!(
            got,
            LockoutCheck {
                verdict: LockoutVerdict::SelfLockout,
                skipped: vec![]
            }
        );
    }

    /// The load links a grant only when the template of its role is there.
    #[test]
    fn a_grant_of_a_role_with_no_template_does_not_collide_with_a_row() {
        let grant = RoleGrant {
            role_key: "no_such_role".to_string(),
            ..other_grant()
        };
        let id = grant.linked_policy_id.clone();
        let got = full_check_with_row_grants(&[permit_for_caller(&id, BOTH)], &[], &[grant], PolicyChange::Delete(&id));
        assert_eq!(got.verdict, LockoutVerdict::SelfLockout);
    }

    /// The new document is never left out, or a bad one would look harmless.
    #[test]
    fn a_new_document_that_does_not_compile_is_an_error() {
        let doc = static_doc("custom-x", "");
        let got = check_self_lockout(&access(&[], &[admin_grant()], &[]), &slice(), &caller(), PolicyChange::Put(&doc));
        assert!(matches!(got, Err(AuthzError::PolicyParse(_))), "{got:?}");
    }
}
