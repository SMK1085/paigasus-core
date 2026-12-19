// SPDX-License-Identifier: Apache-2.0

//! The generated grant rules, decided by the kernel (SMA-917 PR 1, Task 7). The tenant set is the
//! permit-all rule plus the generator output, compiled with the catalog like the gateway does.

use std::collections::BTreeSet;
use std::sync::Arc;

use paigasus_iam_core::tool_grant::{ChainLink, GrantModel, KeyRuleInput, ProjectRuleInput, SubjectKind, TeamRuleInput, effective_tools, generate_grant_rules};
use paigasus_iam_core::{ApiKeyId, ProjectId, TeamId};
use paigasus_kernel::tool_policy::{Declared, Effect, Facts, Findings, RequestInfo, SessionInfo, ToolInput, ToolInvocation, ToolPolicies, decide};
use paigasus_kernel::{Prn, to_cedar_uid};
use uuid::Uuid;

const ALL: &str = r#"@id("all") permit(principal, action, resource);"#;
const CATALOG: [&str; 3] = ["a", "b", "c"];

fn org() -> Uuid {
    Uuid::from_u128(0xA0)
}
fn team_prn() -> String {
    TeamId::from_parts(org(), Uuid::from_u128(0x11)).canonical()
}
fn project_prn() -> String {
    ProjectId::from_parts(org(), Uuid::from_u128(0x21)).canonical()
}
fn org_prn() -> String {
    format!("prn:pgs:iam:::org/{}", org().hyphenated())
}
fn key_id(n: u128) -> String {
    ApiKeyId::from_uuid(Uuid::from_u128(0xBEEF + n)).to_string()
}
fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

fn facts(scope: &str, key: &str) -> Facts {
    let prn = Prn::parse("prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-000000000004").expect("valid PRN");
    Facts::new(
        to_cedar_uid(&prn),
        "0190a100-0000-7000-8000-0000000000aa".parse().expect("uuid"),
        RequestInfo::new(scope, "chat_completions", "m", key),
        SessionInfo::placeholder(),
    )
}

fn compile(model: &GrantModel) -> ToolPolicies {
    let catalog: BTreeSet<String> = set(&CATALOG);
    let tenant = format!("{ALL}\n{}", generate_grant_rules(model, &catalog));
    let floor = Arc::new(ToolPolicies::compile_floor("").expect("an empty floor compiles"));
    let names: Vec<String> = CATALOG.iter().map(|n| (*n).to_owned()).collect();
    ToolPolicies::compile(floor, &tenant, &names).unwrap_or_else(|e| panic!("the kernel rejects ({e}):\n{tenant}"))
}

fn decision(p: &ToolPolicies, name: &str, scope: &str, key: &str) -> Effect {
    let call = ToolInvocation::new(name, ToolInput::Json("{}".into()), Declared::Yes);
    decide(&call, &facts(scope, key), &Findings::new(), p).decision
}

fn team_only_model() -> GrantModel {
    GrantModel {
        teams: vec![TeamRuleInput {
            team: Uuid::from_u128(0x11),
            team_prn: team_prn(),
            project_prns: vec![project_prn()],
            names: set(&["a"]),
        }],
        projects: vec![],
        keys: vec![],
    }
}

#[test]
fn a_project_scoped_key_is_bound_by_its_team_grant() {
    let p = compile(&team_only_model());
    let (scope, key) = (project_prn(), key_id(9));
    assert_eq!(decision(&p, "b", &scope, &key), Effect::Deny);
    assert_eq!(decision(&p, "a", &scope, &key), Effect::Allow);
}

#[test]
fn an_oidc_request_is_not_bound() {
    let p = compile(&team_only_model());
    for name in CATALOG {
        assert_eq!(decision(&p, name, &org_prn(), ""), Effect::Allow, "{name}");
    }
}

#[test]
fn an_unregistered_tool_is_blocked_when_a_grant_applies() {
    let p = compile(&team_only_model());
    assert_eq!(decision(&p, "zzz", &project_prn(), &key_id(9)), Effect::Deny);
    assert_eq!(decision(&p, "zzz", &org_prn(), ""), Effect::Allow);
}

#[test]
fn the_effective_function_agrees_with_the_kernel() {
    let (team_names, project_names, key_names) = (set(&["a", "b"]), set(&["b", "c"]), set(&["b"]));
    let model = GrantModel {
        teams: vec![TeamRuleInput {
            team: Uuid::from_u128(0x11),
            team_prn: team_prn(),
            project_prns: vec![project_prn()],
            names: team_names.clone(),
        }],
        projects: vec![ProjectRuleInput {
            project: Uuid::from_u128(0x21),
            project_prn: project_prn(),
            names: project_names.clone(),
        }],
        keys: vec![KeyRuleInput {
            key_id: key_id(1),
            revoked: false,
            names: key_names.clone(),
        }],
    };
    let p = compile(&model);
    let catalog = set(&CATALOG);

    let team_link = ChainLink {
        kind: SubjectKind::Team,
        names: Some(&team_names),
    };
    let project_link = ChainLink {
        kind: SubjectKind::Project,
        names: Some(&project_names),
    };
    let key_link = ChainLink {
        kind: SubjectKind::Key,
        names: Some(&key_names),
    };

    // (scope, key, chain nearest first)
    let shapes: Vec<(String, String, Vec<ChainLink<'_>>)> = vec![
        (team_prn(), key_id(9), vec![team_link]),
        (project_prn(), key_id(9), vec![project_link, team_link]),
        (project_prn(), key_id(1), vec![key_link, project_link, team_link]),
        (org_prn(), key_id(9), vec![]),
    ];
    for (scope, key, chain) in &shapes {
        let effective = effective_tools(chain, &catalog);
        for name in CATALOG {
            let allowed = decision(&p, name, scope, key) == Effect::Allow;
            assert_eq!(allowed, effective.contains(name), "{name} for scope {scope}, key {key}");
        }
        let bound = chain.iter().any(|link| link.names.is_some());
        let expected = if bound { Effect::Deny } else { Effect::Allow };
        assert_eq!(decision(&p, "zzz", scope, key), expected, "zzz for scope {scope}, key {key}");
    }
}

/// The generator form and the kernel matcher (`grant_shape`) must agree. When they drift apart, the
/// kernel keeps the rule in every slice. That is a lost speed-up, not a lost forbid. This test reds
/// on the drift (SMA-917 PR 1, Task 22c).
#[test]
fn every_generated_rule_is_prefiltered() {
    let awkward_project = format!("prn:pgs:iam:::project/{}\"\\\u{e9}", Uuid::from_u128(0x22).hyphenated());
    let model = GrantModel {
        // A team with two projects. The caller leaves the archived project out of `project_prns`.
        teams: vec![TeamRuleInput {
            team: Uuid::from_u128(0x11),
            team_prn: team_prn(),
            project_prns: vec![project_prn(), awkward_project.clone()],
            names: set(&["a", "b"]),
        }],
        projects: vec![
            ProjectRuleInput {
                project: Uuid::from_u128(0x21),
                project_prn: project_prn(),
                names: set(&["a"]),
            },
            ProjectRuleInput {
                project: Uuid::from_u128(0x22),
                project_prn: awkward_project,
                // `gone` left the catalog.
                names: set(&["b", "gone"]),
            },
            ProjectRuleInput {
                project: Uuid::from_u128(0x23),
                project_prn: ProjectId::from_parts(org(), Uuid::from_u128(0x23)).canonical(),
                // An empty grant: the rule has no `unless`.
                names: BTreeSet::new(),
            },
        ],
        keys: vec![
            KeyRuleInput {
                key_id: key_id(1),
                revoked: false,
                names: set(&["a"]),
            },
            KeyRuleInput {
                key_id: key_id(2),
                revoked: false,
                names: set(&["a"]),
            },
            KeyRuleInput {
                key_id: key_id(3),
                revoked: false,
                names: BTreeSet::new(),
            },
        ],
    };
    let catalog = set(&CATALOG);
    let generated = generate_grant_rules(&model, &catalog);
    let rules = generated.lines().filter(|l| l.contains("@id(\"grant/")).count();
    assert!(rules >= 6, "the model produces rules:\n{generated}");
    let p = compile(&model);
    let counts = p.grant_prefilter();
    assert_eq!(counts.unshaped, 0, "a generated rule is not recognised by the kernel:\n{generated}");
    assert_eq!(counts.shaped, rules, "{generated}");
}
