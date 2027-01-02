// SPDX-License-Identifier: Apache-2.0

//! The field rules of an external agent (SMA-1039 spec 5.2 and 5.3). An error names the field and
//! never holds the value. No rule makes a network call.

use aws_lc_rs::digest::{SHA256, digest};
use paigasus_agent_host_core::external_agent::{EntryPath, ExternalAgentFields, ExternalAgentPatch, UrlMark};
use paigasus_agent_host_core::framework::{FrameworkReport, KNOWN_FRAMEWORKS, UNKNOWN};
use paigasus_kernel::tool_policy::{NameGrammar, is_valid_name_part};
use url::Url;

use crate::application::agents::AdminError;

/// The longest description, in characters.
const DESCRIPTION_MAX_CHARS: usize = 512;
/// The longest URL in bytes, as the caller wrote it and as stored.
const URL_MAX_BYTES: usize = 2048;
/// The longest health path, in bytes.
const HEALTH_PATH_MAX_BYTES: usize = 256;
/// The longest declared framework, in characters.
const DECLARED_FRAMEWORK_MAX_CHARS: usize = 64;
/// The longest detected version, in bytes.
const FRAMEWORK_VERSION_MAX_BYTES: usize = 64;
/// The longest id of a detection rule, in bytes.
const RULE_ID_MAX_BYTES: usize = 64;
/// The longest value of an evidence item, in bytes.
const EVIDENCE_VALUE_MAX_BYTES: usize = 128;
/// The most evidence items of one report.
const EVIDENCE_MAX: usize = 32;
/// The labels that a later path of the gateway below `/agents` uses. They are refused in each case.
const RESERVED_LABELS: [&str; 3] = ["mcp", "inbox-run", "approvals"];

/// The label is the label of an MCP server, `[A-Za-z0-9_-]{1,64}`, and it is not reserved.
pub(super) fn check_label(label: &str) -> Result<(), AdminError> {
    if !is_valid_name_part(label, NameGrammar::Catalog) || RESERVED_LABELS.iter().any(|r| label.eq_ignore_ascii_case(r)) {
        return Err(AdminError::InvalidField("label"));
    }
    Ok(())
}

/// Check the values of a registration and bring them into their stored form.
pub(super) fn checked_fields(fields: ExternalAgentFields) -> Result<ExternalAgentFields, AdminError> {
    if !fields.protocol.accepts_version(&fields.protocol_version) {
        return Err(AdminError::InvalidField("protocol_version"));
    }
    Ok(ExternalAgentFields {
        description: checked_description(fields.description)?,
        url: checked_url(&fields.url)?,
        entry_paths: checked_entry_paths(fields.entry_paths)?,
        health_path: fields.health_path.map(checked_health_path).transpose()?,
        ..fields
    })
}

/// Check the values that a patch sets and bring them into their stored form. Each protocol of the
/// first version refuses every version text, so the rule needs no stored value.
pub(super) fn checked_patch(patch: ExternalAgentPatch) -> Result<ExternalAgentPatch, AdminError> {
    if patch.protocol_version.as_deref().is_some_and(|v| !v.is_empty()) {
        return Err(AdminError::InvalidField("protocol_version"));
    }
    Ok(ExternalAgentPatch {
        description: patch.description.map(checked_description).transpose()?,
        url: patch.url.as_deref().map(checked_url).transpose()?,
        entry_paths: patch.entry_paths.map(checked_entry_paths).transpose()?,
        health_path: patch.health_path.map(|path| path.map(checked_health_path).transpose()).transpose()?,
        ..patch
    })
}

fn checked_description(description: String) -> Result<String, AdminError> {
    if description.chars().count() > DESCRIPTION_MAX_CHARS || description.chars().any(char::is_control) {
        return Err(AdminError::InvalidField("description"));
    }
    Ok(description)
}

/// A declared framework: a known id or a custom name. An empty text clears the value (`None`).
pub(super) fn checked_declared_framework(raw: &str) -> Result<Option<&str>, AdminError> {
    if raw.chars().count() > DECLARED_FRAMEWORK_MAX_CHARS || raw.chars().any(char::is_control) || raw.trim() != raw {
        return Err(AdminError::InvalidField("framework"));
    }
    Ok((!raw.is_empty()).then_some(raw))
}

/// Check a framework report (SMA-1050). The text comes from the agent side, so the rules permit only
/// short printable ASCII. The error is the name of the first field that breaks its rule.
pub(super) fn check_framework_report(report: &FrameworkReport) -> Result<(), &'static str> {
    let detected = &report.detected;
    if !KNOWN_FRAMEWORKS.contains(&detected.framework.as_str()) {
        return Err("framework");
    }
    let unknown = detected.framework == UNKNOWN;
    let version_char = |b: u8| b.is_ascii_alphanumeric() || b".+_-".contains(&b);
    let version_ok = |v: &String| !unknown && (1..=FRAMEWORK_VERSION_MAX_BYTES).contains(&v.len()) && v.bytes().all(version_char);
    if !detected.version.as_ref().is_none_or(version_ok) {
        return Err("version");
    }
    if detected.confidence.is_none() != unknown {
        return Err("confidence");
    }
    if report.evidence.len() > EVIDENCE_MAX {
        return Err("evidence");
    }
    let rule_char = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b);
    for item in &report.evidence {
        if !(1..=RULE_ID_MAX_BYTES).contains(&item.rule_id.len()) || !item.rule_id.bytes().all(rule_char) {
            return Err("evidence.rule_id");
        }
        if item.value.len() > EVIDENCE_VALUE_MAX_BYTES || !item.value.bytes().all(|b| (b' '..=b'~').contains(&b)) {
            return Err("evidence.value");
        }
    }
    Ok(())
}

/// The URL rule of an MCP server (`paigasus-iam`, `application/tool_policies/mcp_servers.rs`): the
/// scheme `https` or `http`, a host, no user info, no query, no fragment and at most 2048 bytes. It
/// returns the parsed form.
///
/// The checks on the raw text close gaps of the parser. The parser drops an empty query and an empty
/// fragment, removes tabs and newlines, trims spaces, and reads a host from `https:///x`,
/// `http:h/x` and `http:h://x`. So the raw text must start with `https://` or `http://`, in any case.
fn checked_url(raw: &str) -> Result<String, AdminError> {
    const INVALID: AdminError = AdminError::InvalidField("url");
    if raw.len() > URL_MAX_BYTES || raw.contains(['?', '#']) || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(INVALID);
    }
    let (scheme, rest) = raw.split_once("://").ok_or(INVALID)?;
    if !["https", "http"].iter().any(|s| scheme.eq_ignore_ascii_case(s)) {
        return Err(INVALID);
    }
    let url = Url::parse(raw).map_err(|_| INVALID)?;
    let authority = rest.split('/').next().unwrap_or("");
    let user_info = !url.username().is_empty() || url.password().is_some() || authority.contains('@');
    if authority.is_empty() || url.host().is_none() || user_info || url.as_str().len() > URL_MAX_BYTES {
        return Err(INVALID);
    }
    Ok(url.into())
}

/// The first version accepts only `interactive`. The result is sorted and has no repeat.
fn checked_entry_paths(mut paths: Vec<EntryPath>) -> Result<Vec<EntryPath>, AdminError> {
    if paths.iter().any(|p| *p != EntryPath::Interactive) {
        return Err(AdminError::InvalidField("entry_paths"));
    }
    paths.sort_unstable();
    paths.dedup();
    Ok(paths)
}

/// The path that the gateway sets on the parsed origin of the URL. It cannot change the host: it
/// starts with exactly one `/` and has no `\`, `?`, `#`, control character or dot segment. The URL
/// parser reads `%2e` as a dot, so an encoded dot segment is refused too.
fn checked_health_path(path: String) -> Result<String, AdminError> {
    let dot_segment = |segment: &str| matches!(segment.to_ascii_lowercase().replace("%2e", ".").as_str(), "." | "..");
    let valid = path.len() <= HEALTH_PATH_MAX_BYTES
        && path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains(['\\', '?', '#'])
        && !path.chars().any(char::is_control)
        && !path.split('/').any(dot_segment);
    if valid { Ok(path) } else { Err(AdminError::InvalidField("health_path")) }
}

/// `scheme://host[:port]` of a stored URL. A text that does not parse gives an empty origin, never
/// the text.
#[must_use]
pub fn origin(url: &str) -> String {
    let Ok(url) = Url::parse(url) else {
        return String::new();
    };
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    }
}

/// The mark of a stored URL in the change record: the origin and the digest of the full URL.
#[must_use]
pub fn url_mark(url: &str) -> UrlMark {
    UrlMark {
        origin: origin(url),
        sha256: digest(&SHA256, url.as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect(),
    }
}

#[cfg(test)]
mod tests {
    use paigasus_agent_host_core::framework::{DetectedFramework, FrameworkConfidence, FrameworkEvidence, FrameworkSignal};
    use paigasus_agent_host_core::ids::AgentId;
    use uuid::Uuid;

    use super::*;

    const URL: AdminError = AdminError::InvalidField("url");

    #[test]
    fn a_declared_framework_is_a_short_name_and_an_empty_text_clears_it() {
        assert_eq!(checked_declared_framework(""), Ok(None));
        for ok in ["helikon", "unknown", "My framework 2.0", "é", &"é".repeat(64)] {
            assert_eq!(checked_declared_framework(ok), Ok(Some(ok)), "{ok}");
        }
        for bad in [" ", " a", "a ", "a\nb", "a\u{0}", "\u{1b}[0m", "a\u{85}b", &"é".repeat(65)] {
            assert_eq!(checked_declared_framework(bad), Err(AdminError::InvalidField("framework")), "{bad:?}");
        }
    }

    fn framework_report() -> FrameworkReport {
        FrameworkReport {
            agent: AgentId::new(Uuid::from_u128(1), Uuid::from_u128(2)),
            route_generation: 1,
            claim_seq: None,
            detected: DetectedFramework {
                framework: "strands".to_owned(),
                version: Some("1.2.3-rc.1+b_4".to_owned()),
                confidence: Some(FrameworkConfidence::High),
            },
            evidence: vec![FrameworkEvidence {
                signal: FrameworkSignal::Probe,
                rule_id: "strands.ping-body_2".to_owned(),
                value: "Strands/1.2 ~".to_owned(),
            }],
        }
    }

    /// Criterion 4 of SMA-1050: a value that is too long or has other characters is refused.
    #[test]
    fn a_framework_report_within_the_limits_is_accepted_and_each_limit_is_a_rule() {
        type Edit = fn(&mut FrameworkReport);
        let ok: [Edit; 5] = [
            |_| (),
            |r| r.detected.version = None,
            |r| r.detected.version = Some("9".repeat(64)),
            |r| r.evidence[0].value = "x".repeat(128),
            |r| {
                r.detected = DetectedFramework {
                    framework: UNKNOWN.to_owned(),
                    version: None,
                    confidence: None,
                };
                r.evidence = vec![r.evidence[0].clone(); 32];
            },
        ];
        for (n, edit) in ok.into_iter().enumerate() {
            let mut report = framework_report();
            edit(&mut report);
            assert_eq!(check_framework_report(&report), Ok(()), "{n}");
        }
        let bad: [(&str, Edit); 19] = [
            ("framework", |r| r.detected.framework = String::new()),
            ("framework", |r| r.detected.framework = "Strands".to_owned()),
            ("framework", |r| r.detected.framework = "other".to_owned()),
            ("version", |r| r.detected.version = Some(String::new())),
            ("version", |r| r.detected.version = Some("9".repeat(65))),
            ("version", |r| r.detected.version = Some("1 2".to_owned())),
            ("version", |r| r.detected.version = Some("1\n".to_owned())),
            ("version", |r| r.detected.framework = UNKNOWN.to_owned()),
            ("confidence", |r| r.detected.confidence = None),
            ("confidence", |r| {
                r.detected.framework = UNKNOWN.to_owned();
                r.detected.version = None;
            }),
            ("evidence", |r| r.evidence = vec![r.evidence[0].clone(); 33]),
            ("evidence.rule_id", |r| r.evidence[0].rule_id = String::new()),
            ("evidence.rule_id", |r| r.evidence[0].rule_id = "x".repeat(65)),
            ("evidence.rule_id", |r| r.evidence[0].rule_id = "A".to_owned()),
            ("evidence.value", |r| r.evidence[0].value = "x".repeat(129)),
            ("evidence.value", |r| r.evidence[0].value = "a\tb".to_owned()),
            ("evidence.value", |r| r.evidence[0].value = "\u{1b}[31m".to_owned()),
            ("evidence.value", |r| r.evidence[0].value = "\u{7f}".to_owned()),
            ("evidence.value", |r| r.evidence[0].value = "é".to_owned()),
        ];
        for (n, (field, edit)) in bad.into_iter().enumerate() {
            let mut report = framework_report();
            edit(&mut report);
            assert_eq!(check_framework_report(&report), Err(field), "{n}");
        }
    }

    /// The host accepts each result that the classifier of the gateway can give (SMA-1051).
    #[test]
    fn the_host_knows_each_framework_and_each_rule_of_the_classifier() {
        use paigasus_gateway_core::framework::{Framework, MAX_VERSION_BYTES, RULES};
        let classifier = [Framework::Helikon, Framework::Strands, Framework::LangGraph, Framework::LangChain].map(Framework::id);
        assert_eq!(KNOWN_FRAMEWORKS[..4], classifier);
        assert_eq!(FRAMEWORK_VERSION_MAX_BYTES, MAX_VERSION_BYTES);
        assert!(RULES.len() <= EVIDENCE_MAX, "the classifier gives at most one item for each rule");
        for rule in RULES {
            let mut report = framework_report();
            report.detected.framework = rule.framework.id().to_owned();
            report.evidence[0].rule_id = rule.id.to_owned();
            report.evidence[0].value = rule.note.to_owned();
            assert_eq!(check_framework_report(&report), Ok(()), "{}", rule.id);
        }
    }

    #[test]
    fn a_label_has_the_grammar_of_an_mcp_label() {
        for ok in ["a", "Support_1", "a-b", &"x".repeat(64)] {
            assert_eq!(check_label(ok), Ok(()), "{ok}");
        }
        for bad in ["", "a b", "a.b", "a/b", "ä", &"x".repeat(65)] {
            assert_eq!(check_label(bad), Err(AdminError::InvalidField("label")), "{bad}");
        }
    }

    #[test]
    fn a_reserved_label_is_refused_in_each_case() {
        for bad in ["mcp", "MCP", "Mcp", "inbox-run", "Inbox-Run", "approvals", "APPROVALS"] {
            assert_eq!(check_label(bad), Err(AdminError::InvalidField("label")), "{bad}");
        }
        assert_eq!(check_label("mcp2"), Ok(()));
    }

    #[test]
    fn a_url_with_user_info_is_refused() {
        for bad in [
            "https://user@agent.example.com/",
            "https://user:pw@agent.example.com/",
            "https://@agent.example.com/",
            "https://:@agent.example.com/",
        ] {
            assert_eq!(checked_url(bad), Err(URL), "{bad}");
        }
    }

    #[test]
    fn a_url_with_a_query_is_refused() {
        for bad in ["https://agent.example.com/run?a=b", "https://agent.example.com/run?"] {
            assert_eq!(checked_url(bad), Err(URL), "{bad}");
        }
    }

    #[test]
    fn a_url_with_a_fragment_is_refused() {
        for bad in ["https://agent.example.com/run#a", "https://agent.example.com/run#"] {
            assert_eq!(checked_url(bad), Err(URL), "{bad}");
        }
    }

    #[test]
    fn a_url_with_another_scheme_or_no_host_or_a_space_is_refused() {
        for bad in [
            "",
            "agent.example.com",
            "ftp://agent.example.com/",
            "file:///etc",
            "https:///run",
            "http:agent/run",
            // `://` is not at the end of the scheme here. The parser reads the host `a` or `b`.
            "http:a://b/x",
            "http:@a://b/x",
            "https:/a://b/x",
            "https://",
            " https://agent.example.com/",
            "https://agent.example.com/a\tb",
        ] {
            assert_eq!(checked_url(bad), Err(URL), "{bad:?}");
        }
    }

    #[test]
    fn a_url_has_at_most_2048_bytes() {
        let base = "https://agent.example.com/";
        let longest = format!("{base}{}", "a".repeat(URL_MAX_BYTES - base.len()));
        assert_eq!(checked_url(&longest), Ok(longest.clone()));
        assert_eq!(checked_url(&format!("{longest}a")), Err(URL));
        // The parsed form counts too: one `ä` is two bytes as written and six bytes when encoded.
        assert_eq!(checked_url(&format!("{base}{}", "ä".repeat(900))), Err(URL));
    }

    #[test]
    fn a_url_is_stored_in_its_parsed_form() {
        assert_eq!(checked_url("HTTPS://Agent.Example.com:443/a/../run").as_deref(), Ok("https://agent.example.com/run"));
        assert_eq!(checked_url("http://agent.example.com:8080").as_deref(), Ok("http://agent.example.com:8080/"));
    }

    #[test]
    fn only_the_interactive_entry_path_is_accepted() {
        assert_eq!(checked_entry_paths(Vec::new()), Ok(Vec::new()));
        assert_eq!(checked_entry_paths(vec![EntryPath::Interactive, EntryPath::Interactive]), Ok(vec![EntryPath::Interactive]));
        for bad in [EntryPath::AgentCall, EntryPath::Inbox] {
            assert_eq!(checked_entry_paths(vec![EntryPath::Interactive, bad]), Err(AdminError::InvalidField("entry_paths")), "{bad:?}");
        }
    }

    #[test]
    fn a_health_path_cannot_change_the_host() {
        for ok in ["/", "/ping", "/a/b.c", "/a/..b", &format!("/{}", "a".repeat(255))] {
            assert_eq!(checked_health_path((*ok).to_owned()).as_deref(), Ok(ok), "{ok}");
        }
        for bad in [
            "",
            "ping",
            "//other.example.com/x",
            "/\\other",
            "/a?b",
            "/a#b",
            "/a\nb",
            "/../a",
            "/a/.",
            "/a/%2e%2E/b",
            "/.%2e",
            &format!("/{}", "a".repeat(256)),
        ] {
            assert_eq!(checked_health_path((*bad).to_owned()), Err(AdminError::InvalidField("health_path")), "{bad:?}");
        }
    }

    #[test]
    fn a_description_has_at_most_512_characters_and_no_control_character() {
        let longest = "ä".repeat(512);
        assert_eq!(checked_description(longest.clone()), Ok(longest.clone()));
        for bad in [format!("{longest}a"), "a\nb".to_owned()] {
            assert_eq!(checked_description(bad), Err(AdminError::InvalidField("description")));
        }
    }

    #[test]
    fn the_mark_of_a_url_holds_no_path() {
        let a = url_mark("https://agent.example.com:8443/secret-name/run");
        let b = url_mark("https://agent.example.com:8443/other/run");
        assert_eq!(a.origin, "https://agent.example.com:8443");
        assert_eq!(a.origin, b.origin);
        assert_ne!(a.sha256, b.sha256);
        // printf 'https://a/' | shasum -a 256
        assert_eq!(url_mark("https://a/").sha256, "ab9864044fc2741908cc257e8ccb063988bb510e97c9324c6470a05d3b734c65");
        assert_eq!(origin("not a url"), "");
    }
}
