// SPDX-License-Identifier: Apache-2.0

//! The authenticated caller identity a request carries after the auth middleware validates its
//! bearer credential, and the organization resolution the OIDC path uses (SMA-635). Consumed by
//! the chat handler to log request metadata (never the prompt/response body or any other PII).

pub mod agent_call;
pub mod agent_probe;
pub mod agent_routes;
pub mod decision_log;
pub mod detectors;
pub mod judge;
pub mod limits;
pub mod mcp;
pub mod model_routes;
pub mod tool_history;
pub mod tool_policy;
pub mod usage;
pub mod usage_cost;
pub mod usage_read;
pub mod webhook_protocol;

/// Which credential authenticated the request. `Oidc`, not `User`: an OIDC bearer can belong to a
/// machine client, and IAM uses the same name (`paigasus-iam` `authn.rs:230`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credential {
    /// An IAM API key. `key_id` is the key's identifier, never the secret — safe to log.
    ApiKey { key_id: String },
    /// An OIDC access token (a console user, SMA-635).
    Oidc,
}

/// The caller identity resolved from a request's bearer credential. Carried through the request
/// extensions so the handler never re-authenticates.
#[derive(Debug, Clone)]
pub struct CallerContext {
    /// The authenticated principal's PRN: a service account for a key, a user for an OIDC token.
    pub principal_prn: String,
    /// The scope the request is authorized against: the key's own `scope_prn` for an API key; the
    /// resolved organization PRN for an OIDC token.
    pub scope_prn: String,
    /// Which credential authenticated the request.
    pub credential: Credential,
    /// The display names of an API-key caller, for the usage record (SMA-1122).
    pub labels: CallerLabels,
}

/// The display names that IAM gives for an API key. Each one is `None` when IAM sends none (an
/// older IAM), and for a signed-in person.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct CallerLabels {
    /// The name of the service account of the key.
    pub principal_name: Option<String>,
    pub key_prefix: Option<String>,
}

impl CallerLabels {
    /// The names of an introspection answer. The empty text of an absent field is `None`.
    #[must_use]
    pub fn new(principal_name: String, key_prefix: String) -> Self {
        let text = |value: String| (!value.is_empty()).then_some(value);
        CallerLabels {
            principal_name: text(principal_name),
            key_prefix: text(key_prefix),
        }
    }
}

/// Manual, so that no `{:?}` of a caller prints the name of a service account.
impl std::fmt::Debug for CallerLabels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let CallerLabels { principal_name, key_prefix } = self;
        f.debug_struct("CallerLabels")
            .field("principal_name", &principal_name.as_deref().map(redacted_name))
            .field("key_prefix", key_prefix)
            .finish()
    }
}

use paigasus_iam_core::authn::redacted_name;
use paigasus_iam_core::tenancy::AgentId;
use paigasus_kernel::Prn;
use uuid::Uuid;

/// What the `paigasus-org` request header held (SMA-635 D2). The adapter builds it; the domain
/// function below takes no transport type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrgHeader<'a> {
    /// No `paigasus-org` header.
    Absent,
    /// Exactly one header, whose value is visible ASCII.
    One(&'a str),
    /// Two or more headers.
    Many,
}

/// Why no organization could be resolved. The HTTP adapter maps each case to a 400 with
/// `param: "paigasus-org"` (`adapters::http::error`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrgResolutionError {
    /// The header is not ONE UUID in the kernel's 36-character hyphenated form, or it repeats.
    InvalidOrgHeader,
    /// No header, and the user reaches zero or several organizations (D3).
    OrgRequired,
}

const IAM_SERVICE: &str = "iam";
const ORGANIZATION: &str = "organization";

/// Resolve the ONE organization an OIDC caller acts in (SMA-635 spec §4.2).
///
/// - `One(value)`: `value` must be a UUID in the 36-character hyphenated form (the kernel rule,
///   `resource_name.rs:101-107`). The header is NOT checked against `node_prns`: IAM decides that
///   in the self-query.
/// - `Many`: always an error.
/// - `Absent`: every PRN in `node_prns` (memberships and role-grant scopes) names at most one org:
///   the resource id of an `organization`, or the org slot of a `team` or `project`. A PRN that
///   does not parse, of another service, or of another type (a Root grant) is ignored. Exactly
///   one distinct org is the answer.
///
/// The answer is built with the kernel builder, so its canonical form is lower case
/// (`prn:pgs:iam:::organization/<uuid>`) whatever case the input used.
pub fn resolve_org(header: OrgHeader<'_>, node_prns: &[&str]) -> Result<Prn, OrgResolutionError> {
    match header {
        OrgHeader::Many => Err(OrgResolutionError::InvalidOrgHeader),
        OrgHeader::One(value) => parse_org_uuid(value).map(org_prn).ok_or(OrgResolutionError::InvalidOrgHeader),
        OrgHeader::Absent => {
            let mut found: Option<Uuid> = None;
            for raw in node_prns {
                let Some(org) = org_of(raw) else { continue };
                match found {
                    None => found = Some(org),
                    Some(existing) if existing == org => {}
                    Some(_) => return Err(OrgResolutionError::OrgRequired),
                }
            }
            found.map(org_prn).ok_or(OrgResolutionError::OrgRequired)
        }
    }
}

/// The kernel's UUID rule: exactly 36 characters, and `Uuid::try_parse` accepts it. The length
/// check rejects the simple (32), braced (38) and `urn:uuid:` (45) forms that `try_parse` would
/// otherwise accept.
pub(crate) fn parse_org_uuid(value: &str) -> Option<Uuid> {
    if value.len() != 36 {
        return None;
    }
    Uuid::try_parse(value).ok()
}

fn org_prn(id: Uuid) -> Prn {
    Prn::build(IAM_SERVICE, "", None, ORGANIZATION, id).expect("static organization PRN parts are valid")
}

/// The org a tenancy PRN belongs to, or `None` when the PRN names no org.
pub(crate) fn org_of(raw: &str) -> Option<Uuid> {
    let prn = Prn::parse(raw).ok()?;
    if prn.service() != IAM_SERVICE {
        return None;
    }
    match prn.resource_type() {
        ORGANIZATION => Some(prn.resource_id()),
        "team" | "project" => prn.org(),
        _ => None,
    }
}

/// The PRN of the org of an agent PRN (`prn:pgs:agents::<org>:agent/<id>`), or `None` for another PRN
/// (SMA-1040).
pub(crate) fn agent_org_prn(raw: &str) -> Option<String> {
    let agent = AgentId::from_prn(Prn::parse(raw).ok()?).ok()?;
    Some(org_prn(agent.org_uuid()).canonical())
}

/// True for the PRN of the Root node: a grant there holds for each org (SMA-1040).
pub(crate) fn is_root(raw: &str) -> bool {
    Prn::parse(raw).is_ok_and(|prn| prn.service() == IAM_SERVICE && prn.resource_type() == "root")
}

/// What an API key's scope allows for the tenant export (SMA-802 spec 5.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyScope {
    /// The scope is exactly one organization.
    Org(Uuid),
    /// The scope is a team or a project inside an org: narrower than the export needs.
    Narrower,
    /// The scope names no org (a Root key, or a PRN of another service).
    NoOrg,
}

/// Classify the scope PRN of an API key for the export route.
pub(crate) fn key_scope_of(scope_prn: &str) -> KeyScope {
    let Ok(prn) = Prn::parse(scope_prn) else {
        return KeyScope::NoOrg;
    };
    if prn.service() != IAM_SERVICE {
        return KeyScope::NoOrg;
    }
    match prn.resource_type() {
        ORGANIZATION => KeyScope::Org(prn.resource_id()),
        "team" | "project" if prn.org().is_some() => KeyScope::Narrower,
        _ => KeyScope::NoOrg,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0190a100-0000-7000-8000-0000000000a1";
    const A_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";
    const A_PRN_UPPER: &str = "prn:pgs:iam:::organization/0190A100-0000-7000-8000-0000000000A1";
    const B_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000b2";
    const TEAM_IN_A: &str = "prn:pgs:iam::0190a100-0000-7000-8000-0000000000a1:team/0190a1b2-0000-7000-8000-0000000000c3";
    const PROJECT_IN_A: &str = "prn:pgs:iam::0190a100-0000-7000-8000-0000000000a1:project/0190a1c3-0000-7000-8000-0000000000d4";
    const PROJECT_IN_B: &str = "prn:pgs:iam::0190a100-0000-7000-8000-0000000000b2:project/0190a1c3-0000-7000-8000-0000000000d5";
    const ROOT_GRANT: &str = "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000";
    const OTHER_SERVICE_ORG: &str = "prn:pgs:gateway:::organization/0190a100-0000-7000-8000-0000000000a1";

    fn ok(prn: &str) -> Result<String, OrgResolutionError> {
        Ok(prn.to_owned())
    }

    /// A single `resolve_org_table` row: a case name, the header, the caller's `node_prns`, and
    /// the expected canonical-PRN-or-error result. Named so `resolve_org_table` needs no
    /// `#[allow(clippy::type_complexity)]` — the alias, not an allow, is what clippy wants here.
    type Case<'a> = (&'a str, OrgHeader<'a>, Vec<&'a str>, Result<String, OrgResolutionError>);

    /// SMA-635 spec §4.2: every `OrgHeader` arm, a Root grant, another service, a PRN that does
    /// not parse, and duplicates of one org. Review Focus 2: an upper-case UUID gives the
    /// lower-case canonical PRN, and two spellings of one org count as ONE org.
    #[test]
    fn resolve_org_table() {
        let upper = A.to_uppercase();
        let cases: Vec<Case<'_>> = vec![
            ("one_valid", OrgHeader::One(A), vec![], ok(A_PRN)),
            ("one_uppercase", OrgHeader::One(&upper), vec![], ok(A_PRN)),
            ("one_ignores_grants", OrgHeader::One(A), vec![B_PRN], ok(A_PRN)),
            (
                "one_simple_form",
                OrgHeader::One("0190a1000000700080000000000000a1"),
                vec![A_PRN],
                Err(OrgResolutionError::InvalidOrgHeader),
            ),
            (
                "one_braced",
                OrgHeader::One("{0190a100-0000-7000-8000-0000000000a1}"),
                vec![A_PRN],
                Err(OrgResolutionError::InvalidOrgHeader),
            ),
            (
                "one_urn",
                OrgHeader::One("urn:uuid:0190a100-0000-7000-8000-0000000000a1"),
                vec![A_PRN],
                Err(OrgResolutionError::InvalidOrgHeader),
            ),
            (
                "one_whitespace_padded",
                OrgHeader::One(" 0190a100-0000-7000-8000-0000000000a1 "),
                vec![A_PRN],
                Err(OrgResolutionError::InvalidOrgHeader),
            ),
            ("one_not_a_uuid", OrgHeader::One("acme"), vec![A_PRN], Err(OrgResolutionError::InvalidOrgHeader)),
            ("one_empty", OrgHeader::One(""), vec![A_PRN], Err(OrgResolutionError::InvalidOrgHeader)),
            ("many", OrgHeader::Many, vec![A_PRN], Err(OrgResolutionError::InvalidOrgHeader)),
            ("absent_zero_orgs", OrgHeader::Absent, vec![], Err(OrgResolutionError::OrgRequired)),
            ("absent_one_org", OrgHeader::Absent, vec![A_PRN], ok(A_PRN)),
            ("absent_org_team_project_one_org", OrgHeader::Absent, vec![A_PRN, TEAM_IN_A, PROJECT_IN_A], ok(A_PRN)),
            ("absent_team_only", OrgHeader::Absent, vec![TEAM_IN_A], ok(A_PRN)),
            ("absent_two_orgs", OrgHeader::Absent, vec![A_PRN, B_PRN], Err(OrgResolutionError::OrgRequired)),
            ("absent_two_orgs_via_project", OrgHeader::Absent, vec![A_PRN, PROJECT_IN_B], Err(OrgResolutionError::OrgRequired)),
            ("absent_root_grant_ignored", OrgHeader::Absent, vec![ROOT_GRANT, A_PRN], ok(A_PRN)),
            ("absent_root_grant_only", OrgHeader::Absent, vec![ROOT_GRANT], Err(OrgResolutionError::OrgRequired)),
            ("absent_other_service_ignored", OrgHeader::Absent, vec![OTHER_SERVICE_ORG], Err(OrgResolutionError::OrgRequired)),
            ("absent_unparseable_ignored", OrgHeader::Absent, vec!["not-a-prn", A_PRN], ok(A_PRN)),
            ("absent_same_org_two_spellings", OrgHeader::Absent, vec![A_PRN, A_PRN_UPPER], ok(A_PRN)),
            ("absent_duplicate_org", OrgHeader::Absent, vec![A_PRN, A_PRN, TEAM_IN_A], ok(A_PRN)),
        ];
        for (name, header, prns, want) in cases {
            let got = resolve_org(header, &prns).map(|prn| prn.canonical());
            assert_eq!(got, want, "{name}");
        }
    }

    /// Pins `parse_org_uuid` (domain.rs), a copy of the kernel's private UUID rule
    /// (`resource_name.rs:101-107`, `parse_uuid_field`), to the kernel's own behavior. The kernel
    /// rule is private, so it cannot be called directly; instead, for each input, `resolve_org`
    /// must accept a `One(input)` header exactly when the kernel's own `Prn::parse` accepts the
    /// same string in the resource-id position of an `organization` PRN. If the kernel rule ever
    /// changes and this copy does not, this test fails on the input that now disagrees, naming it.
    #[test]
    fn parse_org_uuid_matches_kernel_uuid_rule() {
        let upper = A.to_uppercase();
        let inputs: &[&str] = &[
            A,
            &upper,
            "0190a1000000700080000000000000a1",
            "{0190a100-0000-7000-8000-0000000000a1}",
            "urn:uuid:0190a100-0000-7000-8000-0000000000a1",
            " 0190a100-0000-7000-8000-0000000000a1",
            "0190a100-0000-7000-8000-0000000000a1 ",
            "",
            "not-a-uuid",
        ];
        for input in inputs {
            let ours = resolve_org(OrgHeader::One(input), &[]).is_ok();
            let kernel = Prn::parse(&format!("prn:pgs:iam:::organization/{input}")).is_ok();
            assert_eq!(ours, kernel, "input {input:?}: gateway said {ours}, kernel said {kernel}");
        }
    }
}
