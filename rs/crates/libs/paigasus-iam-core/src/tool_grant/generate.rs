// SPDX-License-Identifier: Apache-2.0

//! The generator: turns the grants of one org into Cedar `forbid` rules (SMA-917). Pure code.
//! Each rule blocks every tool at a scope, except the tools the grant lists.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::str::FromStr;

use cedar_policy::PolicySet;

use super::GrantModel;

/// The revision of the rule forms. A change here makes IAM regenerate the stored sets.
pub const TOOL_GRANT_GENERATOR_REVISION: u32 = 1;
/// The `@id` prefix that only the generator may use.
pub const GRANT_ID_PREFIX: &str = "grant/";

/// A Cedar string literal with quotes: `\`, `"` and every non-printable or non-ASCII char escaped.
pub fn cedar_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            c => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
        }
    }
    out.push('"');
    out
}

/// "grant/keys/" + the first 16 hex chars of blake3 over the emitted names. Each name is
/// hashed as its length (8 bytes, big endian) and its bytes, so two different lists never give
/// the same input. The 16 hex chars can still collide, so the generator makes ids unique with
/// [`unique_ids`].
pub fn key_group_id(emitted: &[String]) -> String {
    let mut hasher = blake3::Hasher::new();
    for name in emitted {
        hasher.update(&(name.len() as u64).to_be_bytes());
        hasher.update(name.as_bytes());
    }
    format!("{GRANT_ID_PREFIX}keys/{}", &hasher.finalize().to_hex()[..16])
}

/// Makes a list of ids unique: the second and later copies of an id get `-2`, `-3`, ... in list
/// order.
fn unique_ids(ids: Vec<String>) -> Vec<String> {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    ids.into_iter()
        .map(|id| {
            let n = seen.entry(id.clone()).or_insert(0);
            *n += 1;
            if *n == 1 { id } else { format!("{id}-{n}") }
        })
        .collect()
}

/// Stored names that are still in the catalog, sorted.
fn emitted(names: &BTreeSet<String>, catalog: &BTreeSet<String>) -> Vec<String> {
    names.intersection(catalog).cloned().collect()
}

/// One rule line. `when_clause` is the text between `when { ` and ` }`.
fn rule(id: &str, when_clause: &str, emitted: &[String]) -> String {
    let mut line = format!("@id({}) forbid (principal, action, resource) when {{ {when_clause} }}", cedar_string(id));
    if !emitted.is_empty() {
        let actions: Vec<String> = emitted.iter().map(|name| format!("Pgs::Gateway::Action::{}", cedar_string(name))).collect();
        let _ = write!(line, " unless {{ action in [{}] }}", actions.join(", "));
    }
    line.push(';');
    line
}

fn literal_list(items: &[String]) -> String {
    items.iter().map(|item| cedar_string(item)).collect::<Vec<_>>().join(", ")
}

/// Teams by uuid, then projects by uuid, then key groups by id. Deterministic. "" for an empty model.
pub fn generate_grant_rules(model: &GrantModel, catalog: &BTreeSet<String>) -> String {
    let mut lines: Vec<String> = Vec::new();

    let mut teams: Vec<_> = model.teams.iter().collect();
    teams.sort_by_key(|t| t.team);
    for team in teams {
        let mut scopes = team.project_prns.clone();
        scopes.sort();
        scopes.dedup();
        scopes.insert(0, team.team_prn.clone());
        let id = format!("{GRANT_ID_PREFIX}team/{}", team.team.hyphenated());
        let when = format!("[{}].contains(context.request.scope)", literal_list(&scopes));
        lines.push(rule(&id, &when, &emitted(&team.names, catalog)));
    }

    let mut projects: Vec<_> = model.projects.iter().collect();
    projects.sort_by_key(|p| p.project);
    for project in projects {
        let id = format!("{GRANT_ID_PREFIX}project/{}", project.project.hyphenated());
        let when = format!("context.request.scope == {}", cedar_string(&project.project_prn));
        lines.push(rule(&id, &when, &emitted(&project.names, catalog)));
    }

    let mut groups: BTreeMap<Vec<String>, BTreeSet<String>> = BTreeMap::new();
    for key in model.keys.iter().filter(|k| !k.revoked) {
        groups.entry(emitted(&key.names, catalog)).or_default().insert(key.key_id.clone());
    }
    let ids = unique_ids(groups.keys().map(|names| key_group_id(names)).collect());
    let mut key_rules: Vec<(String, String)> = Vec::new();
    for (id, (names, key_ids)) in ids.into_iter().zip(groups) {
        let key_ids: Vec<String> = key_ids.into_iter().collect();
        let when = format!("[{}].contains(context.request.key)", literal_list(&key_ids));
        key_rules.push((id.clone(), rule(&id, &when, &names)));
    }
    key_rules.sort();
    lines.extend(key_rules.into_iter().map(|(_, line)| line));

    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

fn reserved_ids_of(set: &PolicySet) -> Vec<String> {
    let policies = set.policies().map(|p| p.annotation("id").map(str::to_owned));
    let templates = set.templates().map(|t| t.annotation("id").map(str::to_owned));
    policies.chain(templates).flatten().filter(|id| id.starts_with(GRANT_ID_PREFIX)).collect()
}

/// Every @id in `cedar` that starts with GRANT_ID_PREFIX. Text that does not parse gives an empty
/// list. Use [`check_no_reserved_grant_id`] when such text must not pass.
pub fn reserved_grant_ids(cedar: &str) -> Vec<String> {
    PolicySet::from_str(cedar).map(|set| reserved_ids_of(&set)).unwrap_or_default()
}

/// Why a set does not pass [`check_no_reserved_grant_id`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReservedGrantId {
    /// These ids start with GRANT_ID_PREFIX.
    Used(Vec<String>),
    /// The text does not parse as Cedar, so its ids are not known.
    Unparsable,
}

/// Passes only when `cedar` parses and no policy and no template has an @id with GRANT_ID_PREFIX.
pub fn check_no_reserved_grant_id(cedar: &str) -> Result<(), ReservedGrantId> {
    let set = PolicySet::from_str(cedar).map_err(|_| ReservedGrantId::Unparsable)?;
    let ids = reserved_ids_of(&set);
    if ids.is_empty() { Ok(()) } else { Err(ReservedGrantId::Used(ids)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ApiKeyId;
    use crate::tool_grant::{KeyRuleInput, ProjectRuleInput, TeamRuleInput};
    use uuid::Uuid;

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }
    fn key(n: u128) -> String {
        ApiKeyId::from_uuid(Uuid::from_u128(n)).to_string()
    }
    fn team(names: &[&str], projects: &[&str]) -> TeamRuleInput {
        TeamRuleInput {
            team: Uuid::from_u128(1),
            team_prn: "prn:team".into(),
            project_prns: projects.iter().map(|p| (*p).to_owned()).collect(),
            names: set(names),
        }
    }
    fn key_input(n: u128, revoked: bool, names: &[&str]) -> KeyRuleInput {
        KeyRuleInput {
            key_id: key(n),
            revoked,
            names: set(names),
        }
    }

    #[test]
    fn a_team_rule_lists_the_team_and_all_its_projects() {
        let model = GrantModel {
            teams: vec![team(&["a"], &["prn:p2", "prn:p1"])],
            ..Default::default()
        };
        let text = generate_grant_rules(&model, &set(&["a", "b"]));
        let expected = "@id(\"grant/team/00000000-0000-0000-0000-000000000001\") forbid (principal, action, resource) when { [\"prn:team\", \"prn:p1\", \"prn:p2\"].contains(context.request.scope) } unless { action in [Pgs::Gateway::Action::\"a\"] };\n";
        assert_eq!(text, expected);
    }

    #[test]
    fn a_project_rule_uses_an_equality_on_the_scope() {
        let model = GrantModel {
            projects: vec![ProjectRuleInput {
                project: Uuid::from_u128(2),
                project_prn: "prn:p".into(),
                names: set(&["a", "b"]),
            }],
            ..Default::default()
        };
        let text = generate_grant_rules(&model, &set(&["a", "b"]));
        let expected = "@id(\"grant/project/00000000-0000-0000-0000-000000000002\") forbid (principal, action, resource) when { context.request.scope == \"prn:p\" } unless { action in [Pgs::Gateway::Action::\"a\", Pgs::Gateway::Action::\"b\"] };\n";
        assert_eq!(text, expected);
    }

    #[test]
    fn an_empty_grant_gives_a_rule_without_unless() {
        let model = GrantModel {
            teams: vec![team(&[], &[])],
            ..Default::default()
        };
        let text = generate_grant_rules(&model, &set(&["a"]));
        assert!(!text.contains("unless"));
        assert!(!text.contains("action in []"));
        assert!(text.contains("forbid"));
    }

    #[test]
    fn a_grant_whose_names_left_the_catalog_blocks_everything() {
        let model = GrantModel {
            teams: vec![team(&["gone"], &[])],
            ..Default::default()
        };
        let text = generate_grant_rules(&model, &set(&["a"]));
        assert!(!text.contains("unless"));
        assert!(text.contains("forbid"));
    }

    #[test]
    fn keys_with_the_same_list_share_one_rule() {
        let model = GrantModel {
            keys: vec![key_input(3, false, &["a"]), key_input(1, false, &["a"]), key_input(2, false, &["b"])],
            ..Default::default()
        };
        let text = generate_grant_rules(&model, &set(&["a", "b"]));
        assert_eq!(text.lines().count(), 2);
        let id = key_group_id(&["a".to_owned()]);
        let shared = text.lines().find(|l| l.contains(&format!("@id(\"{id}\")"))).expect("the shared rule");
        assert!(shared.contains(&format!("[\"{}\", \"{}\"].contains(context.request.key)", key(1), key(3))), "{shared}");
        assert!(!shared.contains(&key(2)));
    }

    #[test]
    fn a_revoked_key_is_skipped() {
        let model = GrantModel {
            keys: vec![key_input(1, true, &["a"])],
            ..Default::default()
        };
        assert_eq!(generate_grant_rules(&model, &set(&["a"])), "");
    }

    #[test]
    fn an_empty_model_gives_empty_text() {
        assert_eq!(generate_grant_rules(&GrantModel::default(), &set(&["a"])), "");
    }

    #[test]
    fn the_output_is_deterministic() {
        let mut model = GrantModel {
            teams: vec![
                team(&["a"], &["prn:p1", "prn:p2"]),
                TeamRuleInput {
                    team: Uuid::from_u128(9),
                    ..team(&["b"], &[])
                },
            ],
            projects: vec![
                ProjectRuleInput {
                    project: Uuid::from_u128(5),
                    project_prn: "prn:x".into(),
                    names: set(&["a"]),
                },
                ProjectRuleInput {
                    project: Uuid::from_u128(4),
                    project_prn: "prn:y".into(),
                    names: set(&["b"]),
                },
            ],
            keys: vec![key_input(1, false, &["a"]), key_input(2, false, &["b"]), key_input(3, false, &["a"])],
        };
        let catalog = set(&["a", "b"]);
        let first = generate_grant_rules(&model, &catalog);
        model.teams.reverse();
        model.projects.reverse();
        model.keys.reverse();
        model.teams[0].project_prns.reverse();
        assert_eq!(generate_grant_rules(&model, &catalog), first);
    }

    #[test]
    fn cedar_string_escapes_quote_backslash_and_unicode() {
        let input = "a\"b\\c\u{e9}\n";
        let lit = cedar_string(input);
        assert!(lit.contains("\\\""));
        assert!(lit.contains("\\\\"));
        assert!(!lit.contains('\n'));
        assert!(lit.is_ascii());
        let text = format!("@id(\"x\") forbid (principal, action, resource) when {{ context.request.scope == {lit} }};");
        let set = PolicySet::from_str(&text).expect("the literal parses");
        let policy = set.policies().next().unwrap();
        let json = policy.to_json().unwrap();
        assert!(json.to_string().contains(&serde_json::to_string(input).unwrap()), "{json}");
    }

    #[test]
    fn reserved_grant_ids_finds_the_prefix_only() {
        let text = "@id(\"grant/x\") forbid (principal, action, resource);\n@id(\"grants\") forbid (principal, action, resource);\n";
        assert_eq!(reserved_grant_ids(text), vec!["grant/x".to_owned()]);
        assert!(reserved_grant_ids("not cedar {").is_empty());
    }

    #[test]
    fn reserved_grant_ids_scans_templates() {
        let text = "@id(\"grant/t\") forbid (principal == ?principal, action, resource);\n";
        assert_eq!(reserved_grant_ids(text), vec!["grant/t".to_owned()]);
    }

    #[test]
    fn the_reserved_id_check_passes_only_text_that_parses_without_the_prefix() {
        let used = |id: &str| Err(ReservedGrantId::Used(vec![id.to_owned()]));
        let comment = "// @id(\"grant/x\")\n@id(\"all\") permit (principal, action, resource);\n";
        assert_eq!(check_no_reserved_grant_id(comment), Ok(()));
        assert_eq!(check_no_reserved_grant_id("@id(\"grant/x\") forbid (principal, action, resource);"), used("grant/x"));
        assert_eq!(check_no_reserved_grant_id("@id(\"grant/t\") forbid (principal == ?principal, action, resource);"), used("grant/t"));
        assert_eq!(check_no_reserved_grant_id("// @id(\"grant/x\")\nnot cedar {"), Err(ReservedGrantId::Unparsable));
        // A history rule is not plain Cedar.
        let history = "// @id(\"grant/x\")\npermit (principal, action, resource) when temporal { true };\n";
        assert_eq!(check_no_reserved_grant_id(history), Err(ReservedGrantId::Unparsable));
    }

    #[test]
    fn the_group_id_hash_input_cannot_merge_two_splits() {
        let joined = key_group_id(&["a\nb".to_owned()]);
        let split = key_group_id(&["a".to_owned(), "b".to_owned()]);
        assert_ne!(joined, split);
    }

    #[test]
    fn equal_ids_get_a_numbered_suffix() {
        let ids = unique_ids(vec!["x".into(), "y".into(), "x".into(), "x".into()]);
        assert_eq!(ids, vec!["x", "y", "x-2", "x-3"]);
    }
}
