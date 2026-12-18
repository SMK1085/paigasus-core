// SPDX-License-Identifier: Apache-2.0

//! Strict-validation probe of the tool grant rule forms (SMA-917 PR 1, Task 1). Each test
//! passes one rule form through the cedar 4.14 checks that IAM runs and through the kernel
//! compiler that the gateway runs. Task 6 emits exactly the forms that pass here.

use std::sync::Arc;

use paigasus_iam_core::tool_policy::{CompiledOutput, NameGrammar, SetKind, ToolEntry, ToolKind, ToolSource, check_compiled, parse_tool_name, tenant_schema_json};
use paigasus_iam_core::{ApiKeyId, ProjectId, TeamId};
use paigasus_kernel::tool_policy::ToolPolicies;
use serde_json::json;
use uuid::Uuid;

const FULL: [&str; 2] = ["github.create_issue", "web.search"];

fn catalog(names: &[&str]) -> Vec<ToolEntry> {
    names
        .iter()
        .map(|name| ToolEntry {
            name: parse_tool_name(None, name, NameGrammar::Mcp).expect("a valid tool name"),
            kind: ToolKind::Custom,
            input_schema: None,
            cedar_input_type: json!({"type": "Record", "attributes": {}}),
            dropped_fields: Vec::new(),
            source: ToolSource::Mcp,
        })
        .collect()
}

fn probe(text: &str, names: &[&str]) {
    let output = CompiledOutput {
        cedar_policies: text.to_owned(),
        cedar_schema_json: tenant_schema_json(&catalog(names)),
        conditions: vec![],
    };
    assert_eq!(check_compiled(SetKind::Tenant, &output), Ok(()), "the cedar 4.14 checks reject:\n{text}");
    let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
    let floor = Arc::new(ToolPolicies::compile_floor("").expect("an empty floor compiles"));
    if let Err(error) = ToolPolicies::compile(floor, text, &names) {
        panic!("the kernel compiler rejects ({error}):\n{text}");
    }
}

fn org() -> Uuid {
    Uuid::from_u128(0xA0)
}
fn team_prn() -> String {
    TeamId::from_parts(org(), Uuid::from_u128(0x11)).canonical()
}
fn project_prn(n: u128) -> String {
    ProjectId::from_parts(org(), Uuid::from_u128(0x20 + n)).canonical()
}
fn key_id(n: u128) -> String {
    ApiKeyId::from_uuid(Uuid::from_u128(0xBEEF + n)).to_string()
}

#[test]
fn probe_team_rule_with_project_list() {
    let text = format!(
        "@id(\"grant/team/{}\")\nforbid (principal, action, resource)\nwhen {{ [\"{}\", \"{}\", \"{}\"].contains(context.request.scope) }}\nunless {{ action in [Pgs::Gateway::Action::\"github.create_issue\", Pgs::Gateway::Action::\"web.search\"] }};\n",
        Uuid::from_u128(0x11),
        team_prn(),
        project_prn(1),
        project_prn(2)
    );
    probe(&text, &FULL);
}

#[test]
fn probe_project_rule_one_name() {
    let text = format!(
        "@id(\"grant/project/{}\")\nforbid (principal, action, resource)\nwhen {{ context.request.scope == \"{}\" }}\nunless {{ action in [Pgs::Gateway::Action::\"web.search\"] }};\n",
        Uuid::from_u128(0x21),
        project_prn(1)
    );
    probe(&text, &FULL);
}

#[test]
fn probe_empty_list_rule_has_no_unless() {
    let text = format!(
        "@id(\"grant/project/{}\")\nforbid (principal, action, resource)\nwhen {{ context.request.scope == \"{}\" }};\n",
        Uuid::from_u128(0x21),
        project_prn(1)
    );
    probe(&text, &FULL);
}

#[test]
fn probe_grouped_key_rule() {
    let text = format!(
        "@id(\"grant/keys/0123456789abcdef\")\nforbid (principal, action, resource)\nwhen {{ [\"{}\", \"{}\"].contains(context.request.key) }}\nunless {{ action in [Pgs::Gateway::Action::\"github.create_issue\", Pgs::Gateway::Action::\"web.search\"] }};\n",
        key_id(1),
        key_id(2)
    );
    probe(&text, &FULL);
}

#[test]
fn probe_fallback_forms() {
    let text = format!(
        "@id(\"grant/team/{}\")\nforbid (principal, action, resource)\nwhen {{ context.request.scope == \"{}\" || context.request.scope == \"{}\" }}\nunless {{ action == Pgs::Gateway::Action::\"github.create_issue\" || action == Pgs::Gateway::Action::\"web.search\" }};\n",
        Uuid::from_u128(0x11),
        project_prn(1),
        project_prn(2)
    );
    probe(&text, &FULL);
}

#[test]
fn generated_rules_pass_strict_validation_and_kernel_compile() {
    use paigasus_iam_core::tool_grant::{GrantModel, KeyRuleInput, ProjectRuleInput, TeamRuleInput, generate_grant_rules};
    use std::collections::BTreeSet;

    let set = |names: &[&str]| -> BTreeSet<String> { names.iter().map(|n| (*n).to_owned()).collect() };
    let model = GrantModel {
        teams: vec![TeamRuleInput {
            team: Uuid::from_u128(0x11),
            team_prn: team_prn(),
            project_prns: vec![project_prn(2), project_prn(1)],
            names: set(&["web.search"]),
        }],
        projects: vec![ProjectRuleInput {
            project: Uuid::from_u128(0x21),
            project_prn: project_prn(1),
            names: set(&[]),
        }],
        keys: vec![
            KeyRuleInput {
                key_id: key_id(1),
                revoked: false,
                names: set(&["github.create_issue", "web.search"]),
            },
            KeyRuleInput {
                key_id: key_id(2),
                revoked: false,
                names: set(&["github.create_issue", "web.search"]),
            },
            KeyRuleInput {
                key_id: key_id(3),
                revoked: false,
                names: set(&["gone"]),
            },
        ],
    };
    let catalog: BTreeSet<String> = FULL.iter().map(|n| (*n).to_owned()).collect();
    let text = generate_grant_rules(&model, &catalog);
    assert_eq!(text.lines().count(), 4, "{text}");
    probe(&text, &FULL);
}
