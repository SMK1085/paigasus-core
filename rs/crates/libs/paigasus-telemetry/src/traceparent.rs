// SPDX-License-Identifier: Apache-2.0

//! The W3C `traceparent` header: a strict parser and a formatter.

use opentelemetry::trace::{SpanContext, SpanId, TraceFlags, TraceId, TraceState};

const LEN: usize = 55;

fn is_lower_hex(bytes: &[u8]) -> bool {
    bytes.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Parse a `traceparent` value. Returns a remote span context with no trace state.
///
/// The parser accepts only version `00`, lowercase hex, and exactly 55 bytes.
pub fn parse_traceparent(value: &str) -> Option<SpanContext> {
    let b = value.as_bytes();
    if b.len() != LEN || b[2] != b'-' || b[35] != b'-' || b[52] != b'-' {
        return None;
    }
    if &b[0..2] != b"00" {
        return None;
    }
    if !is_lower_hex(&b[3..35]) || !is_lower_hex(&b[36..52]) || !is_lower_hex(&b[53..55]) {
        return None;
    }
    // The checks above leave only ASCII bytes, so these slices are valid UTF-8.
    let trace_id = TraceId::from_hex(&value[3..35]).ok()?;
    let span_id = SpanId::from_hex(&value[36..52]).ok()?;
    let flags = u8::from_str_radix(&value[53..55], 16).ok()?;
    if trace_id == TraceId::INVALID || span_id == SpanId::INVALID {
        return None;
    }
    Some(SpanContext::new(trace_id, span_id, TraceFlags::new(flags), true, TraceState::NONE))
}

/// Format a span context as `00-<32 hex>-<16 hex>-<2 hex>`.
pub fn format_traceparent(cx: &SpanContext) -> String {
    format!(
        "00-{:032x}-{:016x}-{:02x}",
        u128::from_be_bytes(cx.trace_id().to_bytes()),
        u64::from_be_bytes(cx.span_id().to_bytes()),
        cx.trace_flags().to_u8()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

    #[test]
    fn a_valid_traceparent_parses() {
        let cx = parse_traceparent(GOOD).expect("valid");
        assert_eq!(cx.trace_id().to_string(), "4bf92f3577b34da6a3ce929d0e0e4736");
        assert_eq!(cx.span_id().to_string(), "00f067aa0ba902b7");
        assert!(cx.is_valid());
        assert!(cx.trace_state().header().is_empty());
    }

    #[test]
    fn the_parser_refuses_bad_input() {
        let bad = [
            "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00F067AA0BA902B7-01",
            "01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-0",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-011",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01-xx",
            "00_4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736_00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7_01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-0g",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-0A",
            "",
        ];
        for value in bad {
            assert!(parse_traceparent(value).is_none(), "accepted {value:?}");
        }
    }

    #[test]
    fn the_parser_keeps_the_flags() {
        let off = parse_traceparent(&GOOD.replace("-01", "-00")).expect("valid");
        assert!(!off.is_sampled());
        assert!(off.is_remote());
        let on = parse_traceparent(GOOD).expect("valid");
        assert!(on.is_sampled());
        assert!(on.is_remote());
    }

    #[test]
    fn format_is_the_inverse_of_parse() {
        for value in [GOOD, &GOOD.replace("-01", "-00")] {
            let cx = parse_traceparent(value).expect("valid");
            assert_eq!(format_traceparent(&cx), value);
        }
    }
}
