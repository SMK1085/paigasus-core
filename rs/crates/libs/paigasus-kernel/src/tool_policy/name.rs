// SPDX-License-Identifier: Apache-2.0

//! Tool names (spec section 4.1): `<namespace>.<name>` or `<name>`.
//!
//! The catalog and the gateway use these functions, so one grammar decides every name (ADR-0005).

/// Match keys that no tool may use. They are the two Cedar action groups (SMA-752).
pub const RESERVED_NAME_KEYS: &[&str] = &["invoketool", "unregistered"];

/// The grammar of one name part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NameGrammar {
    /// `^[A-Za-z0-9_-]{1,64}$`. Every source except MCP uses it. A namespace always uses it.
    Catalog,
    /// `^[A-Za-z0-9_.-]{1,128}$`. The name part of an MCP tool uses it.
    Mcp,
}

/// A parsed tool name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolName {
    /// The qualified name as given. It is shown to people only.
    pub display: String,
    /// The match key. It is the Cedar action id.
    pub name_key: String,
}

/// Why a tool name is not valid.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum NameError {
    /// A part does not match its grammar. The message holds only that part.
    #[error("tool name part {part:?} is not valid (MCP name: [A-Za-z0-9_.-]{{1,128}}, else [A-Za-z0-9_-]{{1,64}})")]
    Grammar { part: String },
    /// The name is `invoketool` or `unregistered` in any case.
    #[error("tool name is reserved")]
    Reserved,
}

/// The match key of a qualified name.
///
/// This calls the kernel normaliser, so the catalog and the gateway use one function
/// (spec section 4.1, ADR-0005). The name grammar is ASCII, so the result equals ASCII
/// lowercase: trim and NFC do nothing for these characters.
pub fn name_key(qualified: &str) -> String {
    super::normalise(qualified)
}

/// True when `name` is one valid name part in `grammar`.
pub fn is_valid_name_part(name: &str, grammar: NameGrammar) -> bool {
    let (max, dot) = match grammar {
        NameGrammar::Catalog => (64, false),
        NameGrammar::Mcp => (128, true),
    };
    !name.is_empty() && name.len() <= max && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || (dot && b == b'.'))
}

fn check_part(part: &str, grammar: NameGrammar) -> Result<(), NameError> {
    if is_valid_name_part(part, grammar) {
        Ok(())
    } else {
        // Echo at most 64 characters of the offending part.
        Err(NameError::Grammar {
            part: part.chars().take(64).collect(),
        })
    }
}

/// Parse a name from an optional namespace and a name. The namespace always uses the catalog grammar.
pub fn parse_tool_name(namespace: Option<&str>, name: &str, grammar: NameGrammar) -> Result<ToolName, NameError> {
    if let Some(ns) = namespace {
        check_part(ns, NameGrammar::Catalog)?;
    }
    check_part(name, grammar)?;
    let display = match namespace {
        Some(ns) => format!("{ns}.{name}"),
        None => name.to_owned(),
    };
    let key = name_key(&display);
    if RESERVED_NAME_KEYS.contains(&key.as_str()) {
        return Err(NameError::Reserved);
    }
    Ok(ToolName { display, name_key: key })
}

/// Parse a qualified name. It splits at the first dot.
pub fn parse_qualified(qualified: &str, grammar: NameGrammar) -> Result<ToolName, NameError> {
    match qualified.split_once('.') {
        None => parse_tool_name(None, qualified, grammar),
        Some((ns, name)) => parse_tool_name(Some(ns), name, grammar),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: NameGrammar = NameGrammar::Catalog;

    #[test]
    fn a_namespaced_name_gets_a_lowercase_key() {
        assert_eq!(parse_tool_name(Some("GitHub"), "Search", C).unwrap().name_key, "github.search");
    }

    #[test]
    fn display_keeps_the_given_case() {
        assert_eq!(parse_qualified("GitHub.Search", C).unwrap().display, "GitHub.Search");
    }

    #[test]
    fn each_part_follows_the_openai_grammar() {
        for bad in ["", "a b", "é", &"x".repeat(65), "a/b"] {
            assert!(parse_tool_name(None, bad, C).is_err(), "{bad:?}");
            assert!(parse_tool_name(Some(bad), "ok", C).is_err(), "{bad:?} as namespace");
        }
        assert!(parse_tool_name(None, &"x".repeat(64), C).is_ok());
        assert!(parse_tool_name(None, "a_b-C9", C).is_ok());
    }

    #[test]
    fn the_error_echoes_only_the_offending_part() {
        let err = parse_tool_name(Some("good"), "bad name", C).unwrap_err();
        assert_eq!(err, NameError::Grammar { part: "bad name".into() });
        assert!(!err.to_string().contains("good"));
    }

    #[test]
    fn reserved_names_are_rejected_in_any_case() {
        for n in ["InvokeTool", "UNREGISTERED", "invoketool"] {
            assert_eq!(parse_qualified(n, C).unwrap_err(), NameError::Reserved);
        }
    }

    #[test]
    fn a_reserved_word_inside_a_namespace_is_allowed() {
        assert_eq!(parse_qualified("gh.invoketool", C).unwrap().name_key, "gh.invoketool");
    }

    #[test]
    fn name_key_equals_ascii_lowercase_on_the_grammar() {
        for n in ["GitHub.Search", "a_B-9", "X"] {
            assert_eq!(name_key(n), n.to_ascii_lowercase());
        }
    }

    #[test]
    fn the_catalog_grammar_is_unchanged() {
        assert!(parse_qualified("gh.Search", NameGrammar::Catalog).is_ok());
        assert!(matches!(parse_qualified("gh.repos.list", NameGrammar::Catalog), Err(NameError::Grammar { .. })));
        assert!(!is_valid_name_part(&"a".repeat(65), NameGrammar::Catalog));
    }

    #[test]
    fn the_mcp_grammar_allows_dots_and_128_chars() {
        let n = parse_qualified("github.repos.list", NameGrammar::Mcp).unwrap();
        assert_eq!((n.display.as_str(), n.name_key.as_str()), ("github.repos.list", "github.repos.list"));
        assert!(is_valid_name_part(&"a".repeat(128), NameGrammar::Mcp));
        assert!(!is_valid_name_part(&"a".repeat(129), NameGrammar::Mcp));
        for bad in ["a b", "a/b", "a,b", "\u{e9}", ""] {
            assert!(!is_valid_name_part(bad, NameGrammar::Mcp), "{bad:?}");
        }
    }

    #[test]
    fn the_namespace_keeps_the_catalog_grammar() {
        assert!(matches!(parse_tool_name(Some("git.hub"), "x", NameGrammar::Mcp), Err(NameError::Grammar { part }) if part == "git.hub"));
    }

    #[test]
    fn mcp_names_with_odd_dots_keep_their_text() {
        assert_eq!(parse_tool_name(Some("github"), "a..b", NameGrammar::Mcp).unwrap().name_key, "github.a..b");
        assert_eq!(parse_tool_name(Some("github"), ".x", NameGrammar::Mcp).unwrap().name_key, "github..x");
        assert_eq!(parse_qualified("github..x", NameGrammar::Mcp).unwrap().display, "github..x");
    }

    #[test]
    fn an_empty_part_is_a_grammar_error() {
        for g in [NameGrammar::Catalog, NameGrammar::Mcp] {
            assert!(matches!(parse_qualified("github.", g), Err(NameError::Grammar { .. })));
            assert!(matches!(parse_qualified(".list", g), Err(NameError::Grammar { .. })));
        }
    }

    #[test]
    fn reserved_keys_stay_reserved_in_both_grammars() {
        for g in [NameGrammar::Catalog, NameGrammar::Mcp] {
            for n in ["InvokeTool", "UNREGISTERED", "invoketool"] {
                assert_eq!(parse_qualified(n, g).unwrap_err(), NameError::Reserved, "{n}");
            }
            // A leading space fails the grammar before the reserved check.
            assert!(parse_qualified(" unregistered", g).is_err());
        }
    }
}
