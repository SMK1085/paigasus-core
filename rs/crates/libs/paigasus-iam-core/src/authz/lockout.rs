// SPDX-License-Identifier: Apache-2.0

//! The self-lockout decision (SMA-1120): does the change of one policy take away the right of its caller
//! to put or to delete policies?
//!
//! Pure, no I/O. The caller of this module reads the policies and the grants under a lock, and gives them
//! here. The decision uses `PolicyEngine::compile` and `PolicyEngine::decide`, as the authorizer does, so
//! the answer for the candidate set is the answer that the next request gets.
//!
//! **Limits.** The decision is for the state of now. A policy with a condition that changes later can lock
//! the caller out later. The decision says nothing about the rights of other principals.

use super::action::Action;
use super::engine::{GRANT_POLICY_ID_PREFIX, PolicyEngine};
use super::model::{AccessRequest, AuthzError, Effect, EntitySlice, PolicyDocument, RequestContext, RoleGrant, root_prn};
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
    /// Ids of stored policies that do not compile, sorted. The check leaves them out. The caller logs them.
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
/// - `policies` is every stored policy. A stored policy that does not compile is left out: without this
///   rule, nobody could delete a bad row.
/// - `caller_grants` is every role grant of `caller`, and no other grant. That is sufficient, because a
///   role template permits only its own `?principal`.
/// - `slice` is the entity slice for (Root, `caller`).
///
/// # Errors
/// The compile error of the candidate set. The document of a [`PolicyChange::Put`] is never left out.
pub fn check_self_lockout(policies: &[PolicyDocument], caller_grants: &[RoleGrant], slice: &EntitySlice, caller: &Prn, change: PolicyChange<'_>) -> Result<LockoutCheck, AuthzError> {
    // A row at the linked id of a grant compiles alone, but not together with the grant.
    let linked_ids: Vec<String> = caller_grants.iter().map(|g| format!("{GRANT_POLICY_ID_PREFIX}{}", g.id)).collect();
    let (mut set, unusable): (Vec<PolicyDocument>, Vec<PolicyDocument>) = policies
        .iter()
        .cloned()
        .partition(|doc| !linked_ids.contains(&doc.policy_id) && PolicyEngine::compile(std::slice::from_ref(doc), &[]).is_ok());
    let mut skipped: Vec<String> = unusable.into_iter().map(|doc| doc.policy_id).collect();
    skipped.sort_unstable();

    let before = policy_rights(&set, caller_grants, slice, caller)?;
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
    let after = policy_rights(&set, caller_grants, slice, caller)?;

    let loses_a_right = (before.put && !after.put) || (before.delete && !after.delete);
    let verdict = if loses_a_right { LockoutVerdict::SelfLockout } else { LockoutVerdict::Permitted };
    Ok(LockoutCheck { verdict, skipped })
}

fn policy_rights(policies: &[PolicyDocument], grants: &[RoleGrant], slice: &EntitySlice, caller: &Prn) -> Result<PolicyRights, AuthzError> {
    let compiled = PolicyEngine::compile(policies, grants)?;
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
    use crate::authz::model::{ContextValue, GrantScope, PolicyKind, ROOT_ENTITY, SliceEntity};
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
        let mut stored = starter_policies();
        stored.extend_from_slice(policies);
        check_self_lockout(&stored, grants, &slice(), &caller(), change).unwrap()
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

    /// The new document is never left out, or a bad one would look harmless.
    #[test]
    fn a_new_document_that_does_not_compile_is_an_error() {
        let doc = static_doc("custom-x", "");
        let got = check_self_lockout(&starter_policies(), &[admin_grant()], &slice(), &caller(), PolicyChange::Put(&doc));
        assert!(matches!(got, Err(AuthzError::PolicyParse(_))), "{got:?}");
    }
}
