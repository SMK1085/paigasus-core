// SPDX-License-Identifier: Apache-2.0

//! The NATS source (spec §9): the channels, the tenancy rule and the pull consumer.

pub mod agent_policy_events;
pub mod channels;
pub mod consumer;
pub mod route_events;
pub mod tenancy;

/// The inbox prefix of the `agent-host-consumer` identity. `ops/nats/subjects.env` holds the same value.
pub const INBOX_PREFIX: &str = "_INBOX_AGH";

/// The inbox prefix of the `agent-host-decision-publisher` identity (SMA-793 spec §5.8). The
/// PubAck of a decision record arrives on this prefix only.
pub const DECISION_INBOX_PREFIX: &str = "_INBOX_AGH_DEC";

/// The name of the durable consumer. `ops/nats/subjects.env` holds the same value.
pub const DURABLE_NAME: &str = "agent-host-inbox";

/// The stream of the durable. `ops/nats/subjects.env` holds the same value.
pub const STREAM_NAME: &str = "IAM_EVENTS";

#[cfg(test)]
mod tests {
    use super::*;

    const SUBJECTS_ENV: &str = include_str!("../../../../../../../ops/nats/subjects.env");

    /// The active assignments of `env`: the `NAME="value"` lines, and the `NAME=( ... )` arrays on
    /// one or on several lines. A line that starts with `#` is a comment and gives nothing. Each
    /// value is the list of its tokens, with the quotes removed and each `$NAME` expanded from the
    /// scalar assignments of the same file. A reformat of an array changes no token.
    fn assignments(env: &str) -> std::collections::HashMap<String, Vec<String>> {
        use std::collections::HashMap;

        /// Expand each `$NAME` and `${NAME}` that `vars` knows. An unknown name stays as written.
        fn expand(text: &str, vars: &HashMap<String, Vec<String>>) -> String {
            let mut out = String::new();
            let mut rest = text;
            while let Some(at) = rest.find('$') {
                out.push_str(&rest[..at]);
                let after = &rest[at + 1..];
                let (name, tail) = if let Some(braced) = after.strip_prefix('{') {
                    braced.split_once('}').unwrap_or((braced, ""))
                } else {
                    let end = after.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(after.len());
                    after.split_at(end)
                };
                match vars.get(name).filter(|v| v.len() == 1) {
                    Some(v) if !name.is_empty() => out.push_str(&v[0]),
                    _ => out.push_str(&rest[at..rest.len() - tail.len()]),
                }
                rest = tail;
            }
            out.push_str(rest);
            out
        }

        /// The tokens of one line, and whether an unquoted `)` ended them. Such a `)` ends the token
        /// before it, with or without a space. Quoted parts join the
        /// token they touch. Single quotes do not expand. An unquoted `#` at a token start
        /// begins a comment.
        fn tokenize(line: &str, vars: &HashMap<String, Vec<String>>) -> (Vec<String>, bool) {
            let (mut tokens, mut current, mut open) = (Vec::new(), String::new(), false);
            let mut chars = line.chars().peekable();
            while let Some(c) = chars.next() {
                match c {
                    '\'' | '"' => {
                        open = true;
                        let mut quoted = String::new();
                        for q in chars.by_ref() {
                            if q == c {
                                break;
                            }
                            quoted.push(q);
                        }
                        current.push_str(&if c == '"' { expand(&quoted, vars) } else { quoted });
                    }
                    '#' if !open => break,
                    ')' => {
                        if open {
                            tokens.push(current);
                        }
                        return (tokens, true);
                    }
                    c if c.is_whitespace() => {
                        if open {
                            tokens.push(std::mem::take(&mut current));
                            open = false;
                        }
                    }
                    c => {
                        open = true;
                        current.push(c);
                    }
                }
            }
            if open {
                tokens.push(current);
            }
            (tokens, false)
        }

        let mut vars: HashMap<String, Vec<String>> = HashMap::new();
        let mut lines = env.lines();
        while let Some(line) = lines.next() {
            let line = line.trim_start();
            let Some((name, rest)) = line.split_once('=') else { continue };
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                continue;
            }
            if let Some(first) = rest.strip_prefix('(') {
                let (mut all, mut closed) = tokenize(first, &vars);
                while !closed {
                    let Some(next) = lines.next() else { break };
                    let (more, end) = tokenize(next, &vars);
                    all.extend(more);
                    closed = end;
                }
                vars.insert(name.to_owned(), all);
            } else {
                let (mut tokens, _) = tokenize(rest, &vars);
                tokens.truncate(1);
                vars.insert(name.to_owned(), tokens);
            }
        }
        vars
    }

    /// The tokens of `name` in `env`. It panics when `name` has no active assignment.
    fn tokens(env: &str, name: &str) -> Vec<String> {
        assignments(env).remove(name).unwrap_or_else(|| panic!("subjects.env has no active assignment of {name}"))
    }

    fn scalar(env: &str, name: &str) -> String {
        let mut t = tokens(env, name);
        assert_eq!(t.len(), 1, "{name} is not a scalar: {t:?}");
        t.remove(0)
    }

    #[test]
    fn the_parser_ignores_comments_and_follows_a_reformat() {
        let commented = "A=\"x\"\n# AGENT_HOST_CONSUMER_SUB=( \"p.>\" \"$A\" )\nAGENT_HOST_CONSUMER_SUB=( \"p.>\" )\n";
        assert_eq!(tokens(commented, "AGENT_HOST_CONSUMER_SUB"), ["p.>"], "a commented line gives nothing");
        let multi = "A=\"x\"\nB=\"p\"\nS=(\n  \"$B.>\"   # a comment\n  \"$A\"\n)\n";
        assert_eq!(tokens(multi, "S"), ["p.>", "x"], "a multi-line array expands its variables");
        let single = "S=( 'lit' \"a\" )\n";
        assert_eq!(tokens(single, "S"), ["lit", "a"]);
        let tight = "S=(\"a\")\nT=(\n  \"b\" \"c\")\nU=( x)\nV=\"y\"\n";
        assert_eq!(tokens(tight, "S"), ["a"], "a `)` right after a quoted token ends the array");
        assert_eq!(tokens(tight, "T"), ["b", "c"]);
        assert_eq!(tokens(tight, "U"), ["x"]);
        assert_eq!(tokens(tight, "V"), ["y"], "the next assignment is not read as array data");
        assert_eq!(tokens("S=( \"a)\" )\n", "S"), ["a)"], "a quoted `)` stays literal");
    }

    #[test]
    #[should_panic(expected = "no active assignment")]
    fn a_commented_out_assignment_is_not_an_assignment() {
        let _ = tokens("# S=( \"a\" )\n", "S");
    }

    #[test]
    fn the_rust_constants_match_subjects_env() {
        assert_eq!(scalar(SUBJECTS_ENV, "AGENT_HOST_INBOX_PREFIX"), INBOX_PREFIX);
        assert_eq!(scalar(SUBJECTS_ENV, "AGENT_HOST_DURABLE_NAME"), DURABLE_NAME);
        assert_eq!(scalar(SUBJECTS_ENV, "STREAM_NAME"), STREAM_NAME);
    }

    #[test]
    fn the_decision_inbox_prefix_matches_subjects_env() {
        assert_eq!(scalar(SUBJECTS_ENV, "AGENT_HOST_DEC_PUBLISHER_INBOX_PREFIX"), DECISION_INBOX_PREFIX);
        // The prefix must differ from the consumer prefix, or one identity could read the other's replies.
        assert_ne!(DECISION_INBOX_PREFIX, INBOX_PREFIX);
    }

    /// The only tie from the Rust constant to the grant: the consumer identity may subscribe to the
    /// agent policy subject (SMA-793 §5.13) and to its own inbox.
    #[test]
    fn the_agent_policy_subject_matches_subjects_env() {
        use super::agent_policy_events::AGENT_POLICY_SUBJECT;
        assert_eq!(scalar(SUBJECTS_ENV, "AGENT_POLICY_EVENTS_SUBJECT"), AGENT_POLICY_SUBJECT);
        let grant = tokens(SUBJECTS_ENV, "AGENT_HOST_CONSUMER_SUB");
        assert!(grant.iter().any(|t| t == AGENT_POLICY_SUBJECT), "the consumer grant lacks {AGENT_POLICY_SUBJECT}: {grant:?}");
        assert!(grant.iter().any(|t| *t == format!("{INBOX_PREFIX}.>")), "the consumer grant lacks its inbox: {grant:?}");
    }
}
