// SPDX-License-Identifier: Apache-2.0

//! The request edit of the model setting `ask_stream_usage` (SMA-1155): put
//! `stream_options.include_usage` into a chat completions body and keep every other byte. The body
//! is not parsed and serialized again.

// The pipeline is the caller, in the next commit.
#![cfg_attr(not(test), allow(dead_code))]

use bytes::Bytes;

use super::json_member::{Member, member};

/// The option, as it is added when the body has no `stream_options`.
const OPTIONS: &[u8] = br#""stream_options":{"include_usage":true},"#;
/// The value of `stream_options` when the client sent `null`.
const OBJECT: &[u8] = br#"{"include_usage":true}"#;
/// The member that goes into an object of the client.
const MEMBER: &[u8] = br#""include_usage":true"#;

/// `body` with `stream_options.include_usage` set to true, or `None` when the gateway changes
/// nothing: the client set `include_usage`, `stream_options` has another type, or a top-level
/// `stream` or `stream_options` key is there twice. Every other byte stays the same. The caller has
/// checked that `stream` is true.
pub(super) fn ask_for_usage(body: &[u8]) -> Option<Bytes> {
    if member(body, "stream")? == Member::Duplicate {
        return None;
    }
    let (replaced, insert) = match member(body, "stream_options")? {
        Member::Duplicate => return None,
        // `member` accepted the body, so the first `{` opens the object. A member follows it (the
        // body has `model`), so the comma of `OPTIONS` is correct.
        Member::Absent => {
            let at = body.iter().position(|&b| b == b'{')? + 1;
            (at..at, OPTIONS.to_vec())
        }
        Member::One(range) => match &body[range.clone()] {
            b"null" => (range, OBJECT.to_vec()),
            options @ [b'{', rest @ ..] => {
                if member(options, "include_usage")? != Member::Absent {
                    return None;
                }
                let mut insert = MEMBER.to_vec();
                if rest.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'}') {
                    insert.push(b',');
                }
                (range.start + 1..range.start + 1, insert)
            }
            _ => return None,
        },
    };
    Some(Bytes::from([&body[..replaced.start], &insert, &body[replaced.end..]].concat()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(body: &str) -> Option<String> {
        ask_for_usage(body.as_bytes()).map(|b| String::from_utf8(b.to_vec()).expect("utf-8"))
    }

    fn with_options(options: &str) -> String {
        format!(r#"{{"model":"m","stream_options":{options},"stream":true}}"#)
    }

    #[test]
    fn an_absent_option_is_added_first() {
        assert_eq!(
            ask(" { \"model\":\"m\",\"stream\":true}\n").as_deref(),
            Some(" {\"stream_options\":{\"include_usage\":true}, \"model\":\"m\",\"stream\":true}\n")
        );
    }

    #[test]
    fn a_null_is_replaced() {
        assert_eq!(
            ask(r#"{"model":"m","stream_options" : null ,"stream":true}"#).as_deref(),
            Some(r#"{"model":"m","stream_options" : {"include_usage":true} ,"stream":true}"#)
        );
    }

    #[test]
    fn an_object_gets_the_member() {
        assert_eq!(
            ask(&with_options(r#"{"include_obfuscation":false}"#)),
            Some(with_options(r#"{"include_usage":true,"include_obfuscation":false}"#))
        );
        // A member of a nested object does not count as the option.
        assert_eq!(
            ask(&with_options(r#"{"x":{"include_usage":false}}"#)),
            Some(with_options(r#"{"include_usage":true,"x":{"include_usage":false}}"#))
        );
    }

    #[test]
    fn an_empty_object_gets_no_comma() {
        assert_eq!(ask(&with_options("{}")), Some(with_options(r#"{"include_usage":true}"#)));
        assert_eq!(ask(&with_options("{ }")), Some(with_options(r#"{"include_usage":true }"#)));
    }

    #[test]
    fn the_choice_of_the_client_stays() {
        for options in [
            r#"{"include_usage":true}"#,
            r#"{"include_usage":false}"#,
            r#"{"include_usage":null}"#,
            r#"{"include_usage":1}"#,
            r#"{"include\u005fusage":false}"#,
            r#"{"include_usage":false,"include_usage":true}"#,
        ] {
            assert_eq!(ask(&with_options(options)), None, "{options}");
        }
    }

    #[test]
    fn another_type_stays() {
        for options in [r#""x""#, "1", "true", "[]"] {
            assert_eq!(ask(&with_options(options)), None, "{options}");
        }
    }

    #[test]
    fn a_duplicate_key_stays() {
        assert_eq!(ask(r#"{"model":"m","stream":true,"stream":true}"#), None);
        assert_eq!(ask(r#"{"model":"m","stream":true,"stream_options":{},"stream_options":{}}"#), None);
        assert_eq!(ask("[]"), None);
    }

    #[test]
    fn a_nested_or_quoted_key_does_not_count() {
        for body in [
            r#"{"model":"m","metadata":{"stream_options":{"include_usage":false},"stream":1},"stream":true}"#,
            r#"{"model":"m","messages":[{"role":"user","content":"\"stream_options\": {}"}],"stream":true}"#,
        ] {
            let want = body.replacen('{', r#"{"stream_options":{"include_usage":true},"#, 1);
            assert_eq!(ask(body), Some(want), "{body}");
        }
    }

    #[test]
    fn the_edit_is_valid_json_and_changes_one_member() {
        for options in [None, Some("null"), Some("{}"), Some("{ }"), Some(r#"{"include_obfuscation":false}"#)] {
            let body = options.map_or_else(|| r#"{"model":"m","stream":true}"#.to_owned(), with_options);
            let edited = ask(&body).expect("an edit");
            let mut before: serde_json::Value = serde_json::from_str(&body).expect("valid before");
            let mut after: serde_json::Value = serde_json::from_str(&edited).expect("valid after");
            assert_eq!(after["stream_options"]["include_usage"], true, "{edited}");
            let mut wanted = before["stream_options"].take().as_object().cloned().unwrap_or_default();
            wanted.insert("include_usage".to_owned(), true.into());
            assert_eq!(after["stream_options"].take(), serde_json::Value::Object(wanted), "{edited}");
            before.as_object_mut().expect("object").remove("stream_options");
            after.as_object_mut().expect("object").remove("stream_options");
            assert_eq!(before, after, "{edited}");
        }
    }
}
