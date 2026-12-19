// SPDX-License-Identifier: Apache-2.0

//! Team, project and key tool grants (SMA-917): the model, the served version and the ports.
//! Pure code, no I/O.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use paigasus_kernel::Prn;
use uuid::Uuid;

use crate::ApiKeyId;

pub mod effective;
pub mod generate;
pub mod ports;
pub mod validate;

pub use effective::{ChainLink, blocked_by, effective_tools};
pub use generate::{GRANT_ID_PREFIX, ReservedGrantId, TOOL_GRANT_GENERATOR_REVISION, cedar_string, check_no_reserved_grant_id, generate_grant_rules, key_group_id, reserved_grant_ids};
pub use ports::{GrantHookError, ToolGrantRepository, ToolGrantsHook};
pub use validate::{GrantViolation, validate_grant};

/// Each part of the served version must stay below this limit.
pub const VERSION_PART_LIMIT: u64 = 1 << 32;

macro_rules! wire_enum {
    ($(#[$m:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name { $($variant),+ }

        impl $name {
            /// The wire and storage text of the variant.
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }

            /// The inverse of [`Self::as_str`]. `None` for any other text.
            pub fn parse(s: &str) -> Option<Self> {
                match s { $($text => Some(Self::$variant),)+ _ => None }
            }
        }
    };
}

wire_enum! {
    /// The kind of subject a grant belongs to.
    SubjectKind { Team => "team", Project => "project", Key => "key" }
}

wire_enum! {
    /// The level at which a grant was set.
    GrantLevel { Org => "org", Team => "team", Project => "project" }
}

wire_enum! {
    /// Why a grant set version was made.
    GrantOrigin {
        GrantChange => "grant_change",
        CatalogChange => "catalog_change",
        TenancyChange => "tenancy_change",
        Regenerate => "regenerate",
    }
}

/// The identity of one grant row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GrantKey {
    pub org: Uuid,
    pub kind: SubjectKind,
    pub id: Uuid,
}

/// One stored grant. `catalog_revision` is the tenant catalog revision
/// (`tool_policy_state.catalog_revision`) read at the save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredGrant {
    pub key: GrantKey,
    pub names: BTreeSet<String>,
    pub revision: u64,
    pub set_by: String,
    pub set_at_level: GrantLevel,
    pub catalog_revision: u64,
    pub updated_at: DateTime<Utc>,
}

/// The per-org grant counters. There is no catalog revision here: the catalog counter is the
/// tenant one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolGrantState {
    pub live_version: u64,
    pub next_revision: u64,
    pub generator_revision: u32,
}

/// One generated grant rule set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolGrantSetVersion {
    pub org: Uuid,
    pub version: u64,
    pub cedar: String,
    pub origin: GrantOrigin,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
}

/// A subject as a caller names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubjectRef {
    Node(Prn),
    Key(ApiKeyId),
}

/// A subject with its place in the tenancy tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSubject {
    pub key: GrantKey,
    /// `ReadToolGrants` is checked here (the scope PRN for a key).
    pub own_prn: Prn,
    /// `ManageToolGrants` is checked here.
    pub parent_prn: Prn,
    /// The org of the subject; the top of the level probe.
    pub org_prn: Prn,
    /// The team of a project, or of a key scoped to a team or a project. `None` for a team or an
    /// org-scoped key.
    pub team_prn: Option<Prn>,
    /// Nearest first: key -> [project, team]; project -> [team]; team -> [].
    pub ancestors: Vec<GrantKey>,
    /// The own or scope node is effectively archived.
    pub archived: bool,
    /// The node at `parent_prn` is effectively archived. For a key this is the scope node, so it
    /// equals `archived`.
    pub parent_archived: bool,
    /// Keys only.
    pub revoked: bool,
}

/// A team and its grant, as the generator reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamRuleInput {
    pub team: Uuid,
    pub team_prn: String,
    pub project_prns: Vec<String>,
    pub names: BTreeSet<String>,
}

/// A project and its grant, as the generator reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRuleInput {
    pub project: Uuid,
    pub project_prn: String,
    pub names: BTreeSet<String>,
}

/// A key and its grant, as the generator reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRuleInput {
    pub key_id: String,
    pub revoked: bool,
    pub names: BTreeSet<String>,
}

/// All grants of one org, as the generator reads them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GrantModel {
    pub teams: Vec<TeamRuleInput>,
    pub projects: Vec<ProjectRuleInput>,
    pub keys: Vec<KeyRuleInput>,
}

/// The version a gateway sees: `(tenant << 32) | grants`. `None` when a part reaches
/// [`VERSION_PART_LIMIT`].
pub fn served_version(tenant: u64, grants: u64) -> Option<u64> {
    if tenant >= VERSION_PART_LIMIT || grants >= VERSION_PART_LIMIT {
        return None;
    }
    Some((tenant << 32) | grants)
}

/// The inverse of [`served_version`]: `(tenant, grants)`.
pub fn split_served(served: u64) -> (u64, u64) {
    (served >> 32, served & (VERSION_PART_LIMIT - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn served_version_packs_the_tenant_part_high() {
        assert_eq!(served_version(5, 2), Some((5 << 32) | 2));
        assert_eq!(split_served((5 << 32) | 2), (5, 2));
        assert_eq!(served_version(0, 7), Some(7));
    }

    #[test]
    fn served_version_refuses_a_part_at_the_limit() {
        assert_eq!(served_version(VERSION_PART_LIMIT, 1), None);
        assert_eq!(served_version(1, VERSION_PART_LIMIT), None);
        assert_eq!(served_version(VERSION_PART_LIMIT - 1, VERSION_PART_LIMIT - 1), Some(u64::MAX));
    }

    #[test]
    fn served_version_grows_when_either_part_grows() {
        let values: Vec<u64> = [(1, 0), (1, 1), (2, 0), (2, 5)].iter().map(|&(t, g)| served_version(t, g).unwrap()).collect();
        assert!(values.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn the_wire_strings_round_trip() {
        for k in [SubjectKind::Team, SubjectKind::Project, SubjectKind::Key] {
            assert_eq!(SubjectKind::parse(k.as_str()), Some(k));
        }
        for l in [GrantLevel::Org, GrantLevel::Team, GrantLevel::Project] {
            assert_eq!(GrantLevel::parse(l.as_str()), Some(l));
        }
        for o in [GrantOrigin::GrantChange, GrantOrigin::CatalogChange, GrantOrigin::TenancyChange, GrantOrigin::Regenerate] {
            assert_eq!(GrantOrigin::parse(o.as_str()), Some(o));
        }
        assert_eq!(GrantOrigin::Regenerate.as_str(), "regenerate");
        assert_eq!(GrantOrigin::parse("x"), None);
    }
}
