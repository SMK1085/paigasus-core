// SPDX-License-Identifier: Apache-2.0

//! The request edit of the model setting `ask_stream_usage` (SMA-1155): put
//! `stream_options.include_usage` into a chat completions body and keep every other byte. The body
//! is not parsed and serialized again.

use bytes::Bytes;

use super::json_member::{Member, member, member_in_any_case};

/// The option, as it is added when the body has no `stream_options`.
const OPTIONS: &[u8] = br#""stream_options":{"include_usage":true},"#;
/// The value of `stream_options` when the client sent a value that is not an object.
const OBJECT: &[u8] = br#"{"include_usage":true}"#;
/// The member that goes into an object of the client.
const MEMBER: &[u8] = br#""include_usage":true"#;

/// The gateway cannot know which value the vendor reads: `stream`, `stream_options` or
/// `include_usage` is there twice, or in another letter case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct UncertainOption;

/// The one member `key` of `object`, when each JSON reader finds the same one.
fn certain(object: &[u8], key: &str) -> Result<Option<Member>, UncertainOption> {
    let exact = member(object, key);
    if exact == Some(Member::Duplicate) || exact != member_in_any_case(object, key) {
        return Err(UncertainOption);
    }
    Ok(exact)
}

/// `body` with `stream_options.include_usage` set to true. `None`: the client set it to true, so
/// the gateway changes nothing. Every other value of the client is replaced, because the setting of
/// the model wins. Every other byte stays the same. The caller has checked that `stream` is true.
///
/// # Errors
///
/// [`UncertainOption`] when the gateway cannot set the option with certainty.
pub(super) fn ask_for_usage(body: &[u8]) -> Result<Option<Bytes>, UncertainOption> {
    certain(body, "stream")?;
    // `None` is a body that is not one object. The parse of the endpoint refused it before.
    let Some(options) = certain(body, "stream_options")? else {
        return Ok(None);
    };
    let (replaced, insert) = match options {
        // `certain` accepted the body, so the first `{` opens the object. A member follows it (the
        // body has `model`), so the comma of `OPTIONS` is correct.
        Member::Absent => match body.iter().position(|&b| b == b'{') {
            Some(at) => (at + 1..at + 1, OPTIONS.to_vec()),
            None => return Ok(None),
        },
        Member::One(range) => match &body[range.clone()] {
            object @ [b'{', rest @ ..] => match certain(object, "include_usage")? {
                Some(Member::One(value)) if &object[value.clone()] == b"true" => return Ok(None),
                Some(Member::One(value)) => (range.start + value.start..range.start + value.end, b"true".to_vec()),
                Some(Member::Absent) => {
                    let mut insert = MEMBER.to_vec();
                    if rest.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'}') {
                        insert.push(b',');
                    }
                    (range.start + 1..range.start + 1, insert)
                }
                // `certain` gives no duplicate, and the value of a valid body is an object.
                Some(Member::Duplicate) | None => return Ok(None),
            },
            _ => (range, OBJECT.to_vec()),
        },
        Member::Duplicate => return Ok(None),
    };
    Ok(Some(Bytes::from([&body[..replaced.start], &insert, &body[replaced.end..]].concat())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(body: &str) -> Option<String> {
        ask_for_usage(body.as_bytes()).expect("certain").map(|b| String::from_utf8(b.to_vec()).expect("utf-8"))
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
    fn a_client_that_asks_keeps_its_bytes() {
        for options in [r#"{"include_usage":true}"#, r#"{"x":1, "include\u005fusage" : true }"#] {
            assert_eq!(ask(&with_options(options)), None, "{options}");
        }
    }

    #[test]
    fn another_value_of_the_option_becomes_true() {
        for value in ["false", "null", "0", r#""false""#, r#""true""#, "[1,2]", r#"{"a":1}"#] {
            assert_eq!(
                ask(&with_options(&format!(r#"{{"a":1,"include_usage" : {value} ,"b":2}}"#))),
                Some(with_options(r#"{"a":1,"include_usage" : true ,"b":2}"#)),
                "{value}"
            );
        }
    }

    #[test]
    fn options_of_another_type_are_replaced() {
        for options in [r#""x""#, "1", "true", "false", "[]", r#"[{"include_usage":false}]"#] {
            assert_eq!(ask(&with_options(options)), Some(with_options(r#"{"include_usage":true}"#)), "{options}");
        }
    }

    #[test]
    fn a_key_that_a_vendor_can_read_in_two_ways_is_uncertain() {
        for body in [
            r#"{"model":"m","stream":true,"stream":true}"#,
            r#"{"model":"m","stream":true,"Stream":false}"#,
            r#"{"model":"m","stream":true,"stream_options":{},"stream_options":{}}"#,
            r#"{"model":"m","stream":true,"Stream_Options":{}}"#,
            r#"{"model":"m","stream":true,"stream_options":{"include_usage":true,"include_usage":true}}"#,
            r#"{"model":"m","stream":true,"stream_options":{"Include_Usage":false}}"#,
        ] {
            assert_eq!(ask_for_usage(body.as_bytes()), Err(UncertainOption), "{body}");
        }
        assert_eq!(ask_for_usage(b"[]"), Ok(None));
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
