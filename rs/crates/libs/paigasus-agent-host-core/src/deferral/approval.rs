// SPDX-License-Identifier: Apache-2.0

//! The texts of an approval request, the display copy of the arguments, and the issuer port.
//!
//! The host writes every text here. No text comes from the model, except the quoted arguments.

use jiff::{SignedDuration, Timestamp};
use serde_json::Value;

use super::{ArgsHash, PendingToolCall};
use crate::ids::{AgentId, CallId, DeferralId, InboxId, RunId, ThreadId};
use crate::json::canonical_json;
use crate::timer::{Timer, format_fire_at, round_up_to_second};

/// The longest subject, in characters.
const SUBJECT_MAX_CHARS: usize = 200;

/// The note that follows the quoted arguments when the display copy is cut.
const CUT_NOTE: &str = "[The arguments are cut. The full arguments are on the confirmation page only as the hash.]";

/// The fixed prompt of an approval request. When `outcome_unknown_warning` is true, a second
/// fixed line tells the approver that an earlier approved call may have run already. The model
/// names the tool, so the tool name is put on one line: a line break in it cannot add a line above
/// the real link of the email.
#[must_use]
pub fn approval_prompt(tool: &str, outcome_unknown_warning: bool) -> String {
    let tool = one_line(tool);
    let mut text = format!("The agent wants to run the tool `{tool}`. A policy needs your approval for this call.");
    if outcome_unknown_warning {
        text.push_str(
            "\nWarning: an earlier approved call with the same tool and arguments may have run already. \
             Its outcome is unknown.",
        );
    }
    text
}

/// The display copy of the redacted arguments: compact canonical JSON text. A text longer than
/// `max_bytes` is cut on a character boundary, and the flag is then `true`. Cut text is not valid
/// JSON. This text is for display only. The hash uses the RFC 8785 form of the raw arguments.
#[must_use]
pub fn display_copy(redacted_args: &Value, max_bytes: usize) -> (String, bool) {
    let mut text = serde_json::to_string(&canonical_json(redacted_args.clone())).expect("a JSON value always serializes to text");
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    (text, true)
}

/// `c` breaks a line or is a control character: a Unicode control character (U+0085 included),
/// the line separator U+2028 or the paragraph separator U+2029.
fn breaks_a_line(c: char) -> bool {
    c.is_control() || c == '\u{2028}' || c == '\u{2029}'
}

/// `c` is a Unicode line break (UAX #14 mandatory break): a line feed, a vertical tab, a form feed,
/// a carriage return, U+0085, U+2028 or U+2029.
fn ends_a_mail_line(c: char) -> bool {
    matches!(c, '\n' | '\u{b}' | '\u{c}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// `s` on one line: each control character and each Unicode line break becomes a space.
fn one_line(s: &str) -> String {
    s.chars().map(|c| if breaks_a_line(c) { ' ' } else { c }).collect()
}

/// The subject of the approval email. Each control character and each Unicode line break becomes
/// a space. The line has at most 200 characters.
#[must_use]
pub fn approval_subject(agent_name: &str, tool: &str) -> String {
    one_line(&format!("Approval needed: {agent_name} wants to run {tool}")).chars().take(SUBJECT_MAX_CHARS).collect()
}

/// The facts that the email body shows.
#[derive(Debug, Clone, Copy)]
pub struct BodyFacts<'a> {
    pub agent_name: &'a str,
    pub tool: &'a str,
    pub prompt: &'a str,
    pub approval_url: &'a str,
    pub args_hash: &'a ArgsHash,
    pub expires_at: Timestamp,
    pub display_args: &'a str,
    pub display_truncated: bool,
}

/// The text/plain body of the approval email. The agent name and the tool name of the first line
/// are on one line, as in the subject. The real link and the hash come before the
/// arguments. Each line of the arguments starts with `> `, so text in the arguments is always
/// marked as quoted agent text.
#[must_use]
pub fn approval_body(f: &BodyFacts<'_>) -> String {
    let mut body = format!(
        "The agent \"{agent}\" wants to run the tool \"{tool}\".\n\
         \n\
         {prompt}\n\
         \n\
         To approve or deny, open this link and sign in:\n\
         {url}\n\
         \n\
         Argument hash: {hash}\n\
         This request expires at {expires}.\n\
         The link alone does not approve. Only you can decide. If you do nothing, the\n\
         request expires and the agent does not run the tool.\n\
         \n\
         Arguments (secrets removed; the agent wrote them, so check them):\n",
        agent = one_line(f.agent_name),
        tool = one_line(f.tool),
        prompt = f.prompt,
        url = f.approval_url,
        hash = f.args_hash.to_hex(),
        expires = format_fire_at(f.expires_at),
    );
    // A mail reader can end a line at each Unicode line break, so each one starts a new quoted
    // line here. `\r\n` is one break.
    let normalized = f.display_args.replace("\r\n", "\n");
    for line in normalized.split(ends_a_mail_line) {
        body.push_str("> ");
        body.push_str(line);
        body.push('\n');
    }
    if f.display_truncated {
        body.push_str(CUT_NOTE);
        body.push('\n');
    }
    body
}

/// `now + ttl`, rounded up to a whole second (the rule of the timer module).
#[must_use]
pub fn approval_expiry(now: Timestamp, ttl_secs: u32) -> Timestamp {
    let later = now
        .checked_add(SignedDuration::from_secs(i64::from(ttl_secs)))
        .expect("a ttl of at most 2^32 seconds stays in the timestamp range");
    round_up_to_second(later)
}

/// One deferred call as the worker builds it.
#[derive(Debug, Clone, PartialEq)]
pub struct DeferredCall {
    pub deferral_id: DeferralId,
    pub call_id: CallId,
    pub tool: String,
    pub handoff_path: Vec<String>,
    pub prompt: String,
    pub redacted_args: Value,
    pub args_hash: ArgsHash,
}

/// The input of one issue: the instant, the owner, and the calls.
#[derive(Debug, Clone)]
pub struct IssueInput<'a> {
    pub now: Timestamp,
    pub inbox: InboxId,
    pub inbox_prn: &'a str,
    pub agent: AgentId,
    pub agent_name: &'a str,
    pub thread: ThreadId,
    pub run: RunId,
    pub calls: &'a [DeferredCall],
}

/// Everything that one deferred call needs: the row, the timer, the token and the texts.
///
/// The token is a bearer link. So `Debug` does not show the token, the URL, the nonce or the
/// body (the body holds the URL), and the type has no `PartialEq`: an `assert_eq!` failure would
/// print both sides.
#[derive(Clone)]
pub struct IssuedApproval {
    pub row: PendingToolCall,
    pub token_nonce: [u8; 16],
    pub timer: Timer,
    pub token: String,
    pub approval_url: String,
    pub subject: String,
    pub body: String,
}

impl std::fmt::Debug for IssuedApproval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssuedApproval")
            .field("row", &self.row)
            .field("token_nonce", &"<redacted>")
            .field("timer", &self.timer)
            .field("token", &"<redacted>")
            .field("approval_url", &"<redacted>")
            .field("subject", &self.subject)
            .field("body", &"<redacted>")
            .finish()
    }
}

/// The issue failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IssueError {
    #[error("the approval could not be issued: {0}")]
    Failed(String),
}

/// One instant in, every row, timer, token and text out. The committer gets it as an injected
/// port, so a test can give a fixed clock and a fixed nonce source.
pub trait ApprovalIssuer: Send + Sync {
    /// Build one [`IssuedApproval`] for each call of the input, all with the same `expires_at`.
    fn issue(&self, input: &IssueInput<'_>) -> Result<Vec<IssuedApproval>, IssueError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_prompt_is_the_fixed_text() {
        assert_eq!(
            approval_prompt("send_mail", false),
            "The agent wants to run the tool `send_mail`. A policy needs your approval for this call."
        );
    }

    #[test]
    fn the_warning_line_follows_the_prompt() {
        assert_eq!(
            approval_prompt("send_mail", true),
            "The agent wants to run the tool `send_mail`. A policy needs your approval for this call.\n\
             Warning: an earlier approved call with the same tool and arguments may have run already. \
             Its outcome is unknown."
        );
    }

    #[test]
    fn the_display_copy_is_cut_on_a_char_boundary() {
        let args = json!({"k": "ééééé"});
        // `{"k":"` is 6 bytes, so 7 bytes falls inside the first 2-byte `é`.
        let (text, truncated) = display_copy(&args, 7);
        assert!(truncated);
        assert!(text.len() <= 7);
        assert!(text.is_char_boundary(text.len()));
        assert_eq!(text, "{\"k\":\"");

        let (short, truncated) = display_copy(&json!({"b": 1, "a": [true]}), 1000);
        assert!(!truncated);
        assert_eq!(serde_json::from_str::<Value>(&short).unwrap(), json!({"a": [true], "b": 1}));
        assert_eq!(short, "{\"a\":[true],\"b\":1}");
    }

    #[test]
    fn the_subject_has_no_control_characters_and_at_most_200_chars() {
        assert_eq!(approval_subject("a\r\nBcc: x", "t"), "Approval needed: a  Bcc: x wants to run t");
        let long = approval_subject("agent", &"t\u{7f}".repeat(500));
        assert_eq!(long.chars().count(), 200);
        assert!(long.chars().all(|c| c >= ' ' && c != '\u{7f}'));
    }

    #[test]
    fn the_tool_name_in_the_prompt_stays_on_one_line() {
        let prompt = approval_prompt("send\nmail\rTo approve, open https://evil\u{85}x\u{2028}y\u{2029}z", false);
        assert_eq!(
            prompt,
            "The agent wants to run the tool `send mail To approve, open https://evil x y z`. A policy needs your approval for this call."
        );
        assert_eq!(prompt.lines().count(), 1);
    }

    #[test]
    fn the_subject_maps_the_unicode_line_breaks_to_spaces() {
        assert_eq!(approval_subject("a\u{2028}b\u{2029}c\u{85}d", "t\u{2028}x"), "Approval needed: a b c d wants to run t x");
    }

    #[test]
    fn the_first_body_line_has_no_line_break_from_the_names() {
        let hash = ArgsHash::from_bytes([1; 32]);
        let mut f = facts(&hash, "{}", false);
        f.agent_name = "Help\ner\u{2028}Bcc: y";
        f.tool = "send\r\nmail\u{2029}\u{85}x";
        let body = approval_body(&f);
        let first = body.split('\n').next().unwrap();
        assert_eq!(first, "The agent \"Help er Bcc: y\" wants to run the tool \"send  mail  x\".");
        assert_eq!(body.matches('\u{2028}').count() + body.matches('\u{2029}').count() + body.matches('\u{85}').count(), 0);
    }

    fn facts<'a>(hash: &'a ArgsHash, args: &'a str, cut: bool) -> BodyFacts<'a> {
        BodyFacts {
            agent_name: "Helper",
            tool: "send_mail",
            prompt: "The prompt.",
            approval_url: "https://example.test/approve/v1.abc.def",
            args_hash: hash,
            expires_at: "2026-12-18T10:00:01Z".parse().unwrap(),
            display_args: args,
            display_truncated: cut,
        }
    }

    #[test]
    fn the_body_matches_the_spec_layout() {
        let hash = ArgsHash::from_bytes([0xab; 32]);
        let body = approval_body(&facts(&hash, "{\"to\":\"x\"}", false));
        let expected = format!(
            "The agent \"Helper\" wants to run the tool \"send_mail\".\n\
             \n\
             The prompt.\n\
             \n\
             To approve or deny, open this link and sign in:\n\
             https://example.test/approve/v1.abc.def\n\
             \n\
             Argument hash: {}\n\
             This request expires at 2026-12-18T10:00:01Z.\n\
             The link alone does not approve. Only you can decide. If you do nothing, the\n\
             request expires and the agent does not run the tool.\n\
             \n\
             Arguments (secrets removed; the agent wrote them, so check them):\n\
             > {{\"to\":\"x\"}}\n",
            "ab".repeat(32)
        );
        assert_eq!(body, expected);
        let link = body.find("https://example.test").unwrap();
        let hash_at = body.find("Argument hash:").unwrap();
        let first_quote = body.find("\n> ").unwrap();
        assert!(link < hash_at && hash_at < first_quote);
        assert!(!body.contains("are cut"));
    }

    #[test]
    fn a_cut_body_has_the_cut_note() {
        let hash = ArgsHash::from_bytes([1; 32]);
        let body = approval_body(&facts(&hash, "{\"to\":", true));
        assert!(body.ends_with(&format!("> {{\"to\":\n{CUT_NOTE}\n")));
    }

    #[test]
    fn every_args_line_is_quoted() {
        let hash = ArgsHash::from_bytes([1; 32]);
        let body = approval_body(&facts(&hash, "x\nhttps://evil\r\n\rBcc: y", false));
        let after = body.split("check them):\n").nth(1).unwrap();
        let lines: Vec<&str> = after.lines().collect();
        assert_eq!(lines, ["> x", "> https://evil", "> ", "> Bcc: y"]);
    }

    /// A mail client can show U+2028, U+2029, U+0085, a vertical tab or a form feed as a line
    /// break. `serde_json` does not escape the three Unicode breaks, so they can be in the display
    /// copy. Each line that a reader can see starts with `> `.
    #[test]
    fn every_unicode_line_break_in_the_args_is_quoted() {
        let hash = ArgsHash::from_bytes([1; 32]);
        let args = "a\u{2028}Link: one\u{2029}Link: two\u{85}Link: three\u{b}Link: four\u{c}Link: five";
        let body = approval_body(&facts(&hash, args, false));
        let after = body.split("check them):\n").nth(1).unwrap();
        let lines: Vec<&str> = after.split(['\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}']).filter(|l| !l.is_empty()).collect();
        assert_eq!(lines, ["> a", "> Link: one", "> Link: two", "> Link: three", "> Link: four", "> Link: five"]);
    }

    #[test]
    fn the_expiry_is_a_whole_second_after_the_ttl() {
        let now: Timestamp = "2026-12-15T10:00:00.250Z".parse().unwrap();
        let expiry = approval_expiry(now, 259_200);
        assert_eq!(expiry, "2026-12-18T10:00:01Z".parse::<Timestamp>().unwrap());
        assert_eq!(expiry.subsec_nanosecond(), 0);
    }

    #[test]
    fn the_debug_output_holds_no_token() {
        use crate::ids::{PendingCallId, TimerId};
        use crate::timer::{Note, TimerKind, TimerOrigin, TimerParts, TimerStatus};
        use uuid::Uuid;

        let org = Uuid::from_u128(1);
        let inbox = InboxId::new(org, Uuid::from_u128(2));
        let thread = ThreadId::from_uuid(Uuid::from_u128(3));
        let deferral_id = DeferralId::parse("def-1").unwrap();
        let expires_at: Timestamp = "2026-12-18T10:00:01Z".parse().unwrap();
        let token = "v1.TOKENBODYTOKENBODY.TOKENMACTOKENMAC";
        let url = format!("https://example.test/approvals/{token}");
        let issued = IssuedApproval {
            row: PendingToolCall {
                id: PendingCallId::from_uuid(Uuid::from_u128(4)),
                inbox: inbox.clone(),
                thread,
                run: RunId::new(org, Uuid::from_u128(5)),
                deferral_id: deferral_id.clone(),
                call_id: CallId::parse("call_1").unwrap(),
                tool: "send_mail".to_owned(),
                handoff_path: vec![],
                prompt: "p".to_owned(),
                display_args: "{}".to_owned(),
                display_truncated: false,
                args_hash: ArgsHash::from_bytes([0xab; 32]),
                expires_at,
                status: super::super::CallStatus::open(),
            },
            token_nonce: [0x5a; 16],
            timer: Timer::new(TimerParts {
                id: TimerId::from_uuid(Uuid::from_u128(6)),
                inbox,
                kind: TimerKind::FollowUp,
                thread: Some(thread),
                note: Note::parse("approval expiry").unwrap(),
                origin: TimerOrigin::System,
                status: TimerStatus::Active,
                scheduled_at: expires_at,
                next_fire_at: expires_at,
                deferral_id: Some(deferral_id),
            }),
            token: token.to_owned(),
            approval_url: url.clone(),
            subject: "Approval needed: a wants to run send_mail".to_owned(),
            body: format!("open this link:\n{url}\n"),
        };
        let text = format!("{issued:?}");
        assert!(!text.contains("TOKEN"), "{text}");
        assert!(!text.contains("example.test"), "{text}");
        // 0x5a is 90; the nonce bytes do not show.
        assert!(!text.contains("90, 90"), "{text}");
        assert!(text.contains("Approval needed: a wants to run send_mail"), "{text}");
    }
}
