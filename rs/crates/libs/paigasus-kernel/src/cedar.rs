// SPDX-License-Identifier: Apache-2.0
//! PRN → Cedar entity-uid mapping (ADR-0013/ADR-0014), defined in the kernel so every service
//! agrees. Pure string mapping — no `cedar-policy` dependency. `service` + `resource-type` →
//! `Pgs::<Service>::<Type>`; `resource-id` → the entity id (SMA-448). An agent is the exception: its
//! entity id also holds the organization (SMA-1073).

use crate::Prn;

/// A Cedar entity uid as plain strings: `entity_type` like `Pgs::Iam::Project`, `entity_id` the
/// resource-id UUID. Org/team parentage is conveyed separately as Cedar `parents`, not here. For an
/// agent, `entity_id` is `<org>/<resource-id>` (see [`to_cedar_uid`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CedarUid {
    pub entity_type: String,
    pub entity_id: String,
}

/// Map a PRN to its Cedar entity uid.
///
/// The entity id of an agent (`prn:pgs:agents::<org>:agent/<uuid>`) is `<org>/<uuid>` (SMA-1073).
/// IAM does not store agents, so it cannot read the organization of an agent from its database. With
/// only the UUID, a grant at an agent PRN with organization X would also match the agent of
/// organization Y that has the same UUID. An agent PRN with no organization keeps an empty
/// organization part, so its id is never equal to the id of an agent that has one.
#[must_use]
pub fn to_cedar_uid(prn: &Prn) -> CedarUid {
    let resource_id = prn.resource_id().as_hyphenated().to_string();
    let entity_id = if prn.service() == "agents" && prn.resource_type() == "agent" {
        let org = prn.org().map(|o| o.as_hyphenated().to_string()).unwrap_or_default();
        format!("{org}/{resource_id}")
    } else {
        resource_id
    };
    CedarUid {
        entity_type: format!("Pgs::{}::{}", pascal(prn.service()), pascal(prn.resource_type())),
        entity_id,
    }
}

/// PascalCase a validated kebab label: upper-case the first char of each `-` segment and join.
/// The label grammar (no empty segments) makes this injective.
fn pascal(label: &str) -> String {
    label
        .split('-')
        .map(|seg| {
            let mut chars = seg.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::to_cedar_uid;
    use crate::Prn;

    fn cedar(prn: &str) -> (String, String) {
        let c = to_cedar_uid(&Prn::parse(prn).unwrap());
        (c.entity_type, c.entity_id)
    }

    #[test]
    fn maps_namespace_type_and_id() {
        let (ty, id) = cedar("prn:pgs:iam::0190a100-0000-7000-8000-0000000000aa:service-account/0190a1d4-0000-7000-8000-000000000003");
        assert_eq!(ty, "Pgs::Iam::ServiceAccount");
        assert_eq!(id, "0190a1d4-0000-7000-8000-000000000003");
    }

    #[test]
    fn pascal_case_is_injective_over_multi_dash() {
        assert_eq!(
            cedar("prn:pgs:gateway::0190a100-0000-7000-8000-0000000000aa:api-key/0190a1f6-0000-7000-8000-000000000005").0,
            "Pgs::Gateway::ApiKey"
        );
        assert_eq!(cedar("prn:pgs:iam:::organization/0190a1e5-0000-7000-8000-000000000000").0, "Pgs::Iam::Organization");
        assert_eq!(cedar("prn:pgs:iam:::user/0190a1e5-0000-7000-8000-000000000004").0, "Pgs::Iam::User");
    }

    /// SMA-1073: two organizations can have an agent with the same UUID. The two are different
    /// entities.
    #[test]
    fn the_id_of_an_agent_holds_the_organization() {
        let (ty, in_x) = cedar("prn:pgs:agents::0190a100-0000-7000-8000-0000000000aa:agent/0190a1f8-0000-7000-8000-000000000007");
        assert_eq!(ty, "Pgs::Agents::Agent");
        assert_eq!(in_x, "0190a100-0000-7000-8000-0000000000aa/0190a1f8-0000-7000-8000-000000000007");
        let (_, in_y) = cedar("prn:pgs:agents::0190a100-0000-7000-8000-0000000000bb:agent/0190a1f8-0000-7000-8000-000000000007");
        assert_ne!(in_x, in_y);
        let (_, no_org) = cedar("prn:pgs:agents:::agent/0190a1f8-0000-7000-8000-000000000007");
        assert_eq!(no_org, "/0190a1f8-0000-7000-8000-000000000007");
    }

    /// The rule is only for the type `agent` of the service `agents`.
    #[test]
    fn a_different_type_or_service_keeps_the_bare_uuid() {
        for prn in [
            "prn:pgs:agents::0190a100-0000-7000-8000-0000000000aa:inbox/0190a1f8-0000-7000-8000-000000000007",
            "prn:pgs:iam::0190a100-0000-7000-8000-0000000000aa:agent/0190a1f8-0000-7000-8000-000000000007",
        ] {
            assert_eq!(cedar(prn).1, "0190a1f8-0000-7000-8000-000000000007", "{prn}");
        }
    }
}
