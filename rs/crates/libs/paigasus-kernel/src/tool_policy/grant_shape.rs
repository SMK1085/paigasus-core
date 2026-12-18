// SPDX-License-Identifier: Apache-2.0
//! The structural check of a generated grant rule (SMA-917).
//!
//! IAM generates one `forbid` for each grant (`paigasus-iam-core` `tool_grant/generate.rs`). Such
//! a rule reads only `context.request.scope` or `context.request.key` in its `when`, and only
//! `action` against a list of `Pgs::Gateway::Action` literals in its `unless`. The check proves
//! that form from the source text, so the compile can skip the JSON walk for these rules, and a
//! later prefilter can select them by (scope, key). The `grant/` prefix alone is not trusted: a
//! policy that is not exactly one of the generator's forms stays on the full path.

use std::sync::OnceLock;

use cedar_policy::{ActionConstraint, Effect, Policy, PrincipalConstraint, ResourceConstraint};
use regex::Regex;

use super::normalise::normalise;

/// The `@id` prefix of a generated grant rule. The same value as `GRANT_ID_PREFIX` in
/// `paigasus-iam-core` `tool_grant/generate.rs`; the kernel does not depend on that crate.
pub(crate) const GRANT_PREFIX: &str = "grant/";

/// The context attribute that the `when` of a generated grant rule reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GrantField {
    /// `context.request.scope`.
    Scope,
    /// `context.request.key`.
    Key,
}

/// A Cedar string literal with its quotes. Inside: any char but `"`, `\` and a newline, or one
/// escape. The escapes are the ones Cedar knows, so the extent of a literal is unambiguous.
const STR: &str = r#""(?:[^"\\\n]|\\[nrt0\\'"]|\\u\{[0-9a-fA-F]{1,6}\})*""#;

struct Patterns {
    /// The whole policy text. `^` and `$` match only at the start and the end of the text (no
    /// multi-line mode).
    rule: Regex,
    /// One action literal, with its string in group 1.
    action: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let list = format!(r"\[{STR}(?:, {STR})*\]");
        let act = format!(r"Pgs::Gateway::Action::{STR}");
        let when = format!(r"(?:{list}\.contains\(context\.request\.(?P<field>scope|key)\)|context\.request\.scope == {STR})");
        let rule = format!(r"^(?:@id\({STR}\)\s*)?forbid \(principal, action, resource\) when \{{ {when} \}}(?: unless \{{ action in \[(?P<actions>{act}(?:, {act})*)\] \}})?;?\s*$");
        Patterns {
            rule: Regex::new(&rule).expect("the grant rule pattern compiles"),
            action: Regex::new(&format!(r"Pgs::Gateway::Action::({STR})")).expect("the action pattern compiles"),
        }
    })
}

/// The value of a string literal (with its quotes) as the generator writes it: only `\"`, `\\`
/// and `\u{…}` escapes. Any other escape, or a `\u{…}` that is not a char, gives `None`.
fn decode(literal: &str) -> Option<String> {
    let inner = literal.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            'u' => {
                if chars.next()? != '{' {
                    return None;
                }
                let mut hex = String::new();
                loop {
                    match chars.next()? {
                        '}' => break,
                        h => hex.push(h),
                    }
                }
                out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Whether `p` (as parsed, before the rekey) is exactly one of the generator's forms
/// (`paigasus-iam-core` `tool_grant/generate.rs`). `None` keeps the policy on the full path.
///
/// `Some` also proves that every action literal of the rule is in the normal form, so the caller
/// does not run the JSON walk of `check_actions` for it.
pub(crate) fn grant_shape(id: &str, p: &Policy) -> Option<GrantField> {
    if !id.starts_with(GRANT_PREFIX) || p.effect() != Effect::Forbid || !p.is_static() {
        return None;
    }
    let any_head = matches!(p.principal_constraint(), PrincipalConstraint::Any) && matches!(p.action_constraint(), ActionConstraint::Any) && matches!(p.resource_constraint(), ResourceConstraint::Any);
    if !any_head {
        return None;
    }
    let mut annotations = p.annotations();
    if !matches!((annotations.next(), annotations.next()), (Some(("id", _)), None)) {
        return None;
    }
    let text = p.to_cedar()?;
    let patterns = patterns();
    let caps = patterns.rule.captures(&text)?;
    if let Some(actions) = caps.name("actions") {
        for lit in patterns.action.captures_iter(actions.as_str()) {
            let name = decode(lit.get(1)?.as_str())?;
            if normalise(&name) != name {
                return None;
            }
        }
    }
    // No `field` group: the `context.request.scope == "…"` form.
    match caps.name("field").map(|m| m.as_str()) {
        None | Some("scope") => Some(GrantField::Scope),
        Some("key") => Some(GrantField::Key),
        // Not reachable: the `field` group matches only `scope` or `key`. If the pattern ever
        // changes, any other text keeps the rule on the full path (no panic, no prefilter).
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use cedar_policy::{Policy, PolicySet};

    use super::*;

    const TEAM: &str = "@id(\"grant/team/00000000-0000-0000-0000-000000000001\") forbid (principal, action, resource) when { [\"prn:team\", \"prn:p1\", \"prn:p2\"].contains(context.request.scope) } unless { action in [Pgs::Gateway::Action::\"a\"] };";
    const PROJECT: &str = "@id(\"grant/project/00000000-0000-0000-0000-000000000002\") forbid (principal, action, resource) when { context.request.scope == \"prn:p\" } unless { action in [Pgs::Gateway::Action::\"a\", Pgs::Gateway::Action::\"b\"] };";
    const KEY: &str =
        "@id(\"grant/keys/0123456789abcdef\") forbid (principal, action, resource) when { [\"key-1\", \"key-3\"].contains(context.request.key) } unless { action in [Pgs::Gateway::Action::\"a\"] };";

    /// Every policy of `text` with its `@id`. The text must parse, so a variant tests the check and
    /// not the parser.
    fn parsed(text: &str) -> Vec<(String, Policy)> {
        let set = PolicySet::from_str(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        assert_eq!(set.templates().count(), 0, "{text}");
        set.policies().map(|p| (p.annotation("id").expect("an @id").to_owned(), p.clone())).collect()
    }

    fn shape(text: &str) -> Option<GrantField> {
        let mut all = parsed(text);
        assert_eq!(all.len(), 1, "{text}");
        let (id, p) = all.remove(0);
        grant_shape(&id, &p)
    }

    fn without_unless(text: &str) -> String {
        let at = text.find(" unless {").expect("an unless clause");
        format!("{};", &text[..at])
    }

    #[test]
    fn the_three_generator_forms_are_shaped() {
        assert_eq!(shape(TEAM), Some(GrantField::Scope));
        assert_eq!(shape(PROJECT), Some(GrantField::Scope));
        assert_eq!(shape(KEY), Some(GrantField::Key));
        // An empty grant: the generator writes no `unless`.
        assert_eq!(shape(&without_unless(TEAM)), Some(GrantField::Scope));
        assert_eq!(shape(&without_unless(PROJECT)), Some(GrantField::Scope));
        assert_eq!(shape(&without_unless(KEY)), Some(GrantField::Key));
    }

    #[test]
    fn each_policy_of_a_generated_text_is_shaped() {
        // The generator joins its lines with "\n" and ends with "\n". Each policy is checked alone.
        let text = format!("{TEAM}\n{PROJECT}\n{KEY}\n");
        let shapes: Vec<_> = parsed(&text).iter().map(|(id, p)| grant_shape(id, p)).collect();
        assert_eq!(shapes, [Some(GrantField::Scope), Some(GrantField::Scope), Some(GrantField::Key)]);
    }

    #[test]
    fn escaped_literals_are_shaped() {
        // The scope `prn:"x\y` + U+00E9, written as `cedar_string` writes it.
        let scope = r#"@id("grant/project/p") forbid (principal, action, resource) when { context.request.scope == "prn:\"x\\y\u{e9}" } unless { action in [Pgs::Gateway::Action::"a"] };"#;
        assert_eq!(shape(scope), Some(GrantField::Scope));
        let list = r#"@id("grant/team/t") forbid (principal, action, resource) when { ["prn:\"x\\y\u{e9}", "b"].contains(context.request.scope) };"#;
        assert_eq!(shape(list), Some(GrantField::Scope));
        let action = r#"@id("grant/team/t") forbid (principal, action, resource) when { ["s"].contains(context.request.scope) } unless { action in [Pgs::Gateway::Action::"caf\u{e9}", Pgs::Gateway::Action::"q\"\\"] };"#;
        assert!(shape(action).is_some());
        // `&&` and `||` inside a string literal are text, not operators.
        let ops = r#"@id("grant/team/t") forbid (principal, action, resource) when { ["a && b", "c || d"].contains(context.request.scope) };"#;
        assert_eq!(shape(ops), Some(GrantField::Scope));
        let ops = r#"@id("grant/project/p") forbid (principal, action, resource) when { context.request.scope == "x\" || true" };"#;
        assert_eq!(shape(ops), Some(GrantField::Scope));
    }

    #[test]
    fn an_escape_cannot_hide_a_non_normal_action_name() {
        // `\u{52}` is `R`: the decoded name `Read_file` is not in the normal form.
        let upper = r#"@id("grant/team/t") forbid (principal, action, resource) when { ["s"].contains(context.request.scope) } unless { action in [Pgs::Gateway::Action::"\u{52}ead_file"] };"#;
        assert_eq!(shape(upper), None);
        // Escapes other than `\"`, `\\` and `\u{…}` keep the rule on the full path.
        let tab = r#"@id("grant/team/t") forbid (principal, action, resource) when { ["s"].contains(context.request.scope) } unless { action in [Pgs::Gateway::Action::"a\tb"] };"#;
        assert_eq!(shape(tab), None);
        // A name with spaces round it is not in the normal form either.
        let padded = r#"@id("grant/team/t") forbid (principal, action, resource) when { ["s"].contains(context.request.scope) } unless { action in [Pgs::Gateway::Action::" a"] };"#;
        assert_eq!(shape(padded), None);
    }

    #[test]
    fn variants_are_not_shaped() {
        const HEAD: &str = r#"@id("grant/team/x") forbid (principal, action, resource)"#;
        const WHEN: &str = r#"when { ["s"].contains(context.request.scope) }"#;
        let cases = [
            ("an id without the prefix", TEAM.replace("grant/team/", "team/")),
            ("a permit", TEAM.replace(" forbid ", " permit ")),
            ("a principal in the head", TEAM.replace("forbid (principal,", "forbid (principal == Pgs::Iam::Principal::\"u\",")),
            ("an action in the head", TEAM.replace(" action, resource)", " action == Pgs::Gateway::Action::\"a\", resource)")),
            ("a second annotation", TEAM.replace(") forbid", ") @reason(\"x\") forbid")),
            ("a second annotation first", format!("@reason(\"x\") {TEAM}")),
            ("like", format!(r#"{HEAD} when {{ context.request.scope like "*" }};"#)),
            ("another request field", format!(r#"{HEAD} when {{ context.request.model == "m" }};"#)),
            ("an equality on the key", format!(r#"{HEAD} when {{ context.request.key == "k" }};"#)),
            ("an action in the when", format!(r#"{HEAD} when {{ action == Pgs::Gateway::Action::"a" }};"#)),
            ("has", format!("{HEAD} when {{ context has input }};")),
            ("an or", format!(r#"{HEAD} when {{ ["s"].contains(context.request.scope) || true }};"#)),
            (
                "an and with an input read",
                format!(r#"{HEAD} when {{ ["s"].contains(context.request.scope) && context.input.x == 1 }};"#),
            ),
            ("an empty list", format!("{HEAD} when {{ [].contains(context.request.scope) }};")),
            ("two when clauses", format!(r#"{HEAD} {WHEN} when {{ context.request.scope == "t" }};"#)),
            ("no when clause", format!("{HEAD};")),
            ("an unless before the when", format!(r#"{HEAD} unless {{ action in [Pgs::Gateway::Action::"a"] }} {WHEN};"#)),
            ("an unless without a list", format!(r#"{HEAD} {WHEN} unless {{ action in Pgs::Gateway::Action::"InvokeTool" }};"#)),
            ("an unless with an empty list", format!("{HEAD} {WHEN} unless {{ action in [] }};")),
            ("an unless literal of another type", format!(r#"{HEAD} {WHEN} unless {{ action in [Pgs::Iam::Principal::"a"] }};"#)),
            ("a non-normal unless literal", format!(r#"{HEAD} {WHEN} unless {{ action in [Pgs::Gateway::Action::"Read_File"] }};"#)),
            ("an unless that reads the context", format!(r#"{HEAD} {WHEN} unless {{ context.input.x == 1 }};"#)),
            (
                "two unless clauses",
                format!(r#"{HEAD} {WHEN} unless {{ action in [Pgs::Gateway::Action::"a"] }} unless {{ action in [Pgs::Gateway::Action::"b"] }};"#),
            ),
            ("a comment", TEAM.replace(" unless {", " // x\n unless {")),
            ("an index read of the scope", format!(r#"{HEAD} when {{ ["s"].contains(context.request["scope"]) }};"#)),
            // Cedar accepts `\*` only in a `like` pattern (asserted below).
            ("a star escape", format!(r#"{HEAD} when {{ context.request.scope like "s\*" }};"#)),
            ("other spacing", TEAM.replace("forbid (principal, action, resource)", "forbid(principal, action, resource)")),
        ];
        assert!(
            PolicySet::from_str(&format!(r#"{HEAD} when {{ ["s\*"].contains(context.request.scope) }};"#)).is_err(),
            "`\\*` in a plain string"
        );
        for (what, text) in cases {
            assert_ne!(text, TEAM, "{what}: the variant must differ from the shaped rule");
            assert_eq!(shape(&text), None, "{what}: {text}");
        }
    }

    #[test]
    fn decode_reads_only_the_generator_escapes() {
        assert_eq!(decode(r#""a""#).as_deref(), Some("a"));
        assert_eq!(decode(r#""q\"\\\u{e9}\u{1F600}""#).as_deref(), Some("q\"\\\u{e9}\u{1f600}"));
        assert_eq!(decode(r#""a\nb""#), None);
        assert_eq!(decode(r#""a\0""#), None);
        assert_eq!(decode(r#""\u{d800}""#), None);
        assert_eq!(decode(r#""\u{110000}""#), None);
    }
}
