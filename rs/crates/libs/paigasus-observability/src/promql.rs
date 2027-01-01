// SPDX-License-Identifier: Apache-2.0

//! A small reader of PromQL expressions for the tests that compare the committed alert rules and
//! dashboards with the emitted metrics: the drift test of this crate and the fault test of the
//! agent host (`alert_signals_pg.rs`). It is not a PromQL parser. It finds the metric names and
//! the equality label matchers, which is all that the two tests need.

/// Every `iam_`/`gateway_`/`agent_host_`-prefixed token of a PromQL expression, in order.
///
/// The expression is split on each char outside `[a-z0-9_]`, and only the tokens with one of the
/// three real metric prefixes are kept. That drops label keys, function names and template
/// variables (`$__rate_interval` splits into `__rate_interval`, which fails the prefix check)
/// without a list of them. The value of a label is not a metric name, so each quoted text is removed
/// first. The value of `__name__` is a metric name and stays.
pub fn metric_idents(expr: &str) -> Vec<String> {
    without_label_values(expr)
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
        .filter(|token| !token.is_empty() && (token.starts_with("iam_") || token.starts_with("gateway_") || token.starts_with("agent_host_")))
        .map(str::to_owned)
        .collect()
}

/// `expr` with no quoted text, except a value of `__name__`.
fn without_label_values(expr: &str) -> String {
    let mut out = String::new();
    let mut chars = expr.chars();
    while let Some(c) = chars.next() {
        if !matches!(c, '"' | '\'' | '`') {
            out.push(c);
            continue;
        }
        let keep = out.trim_end_matches(['=', '~', '!', ' ']).ends_with("__name__");
        out.push(' ');
        while let Some(inner) = chars.next() {
            if inner == c {
                break;
            }
            if keep {
                out.push(inner);
            }
            if inner == '\\' && c != '`' {
                chars.next();
            }
        }
        out.push(' ');
    }
    out
}

/// The family name of a series name: a trailing `_bucket`, `_sum` or `_count` is removed, because
/// Prometheus expands a histogram into those three series. Only the first matching suffix is
/// removed.
pub fn strip_series_suffix(id: &str) -> &str {
    for suffix in ["_bucket", "_sum", "_count"] {
        if let Some(base) = id.strip_suffix(suffix) {
            return base;
        }
    }
    id
}

/// Every equality label matcher `name="value"` inside a `{…}` selector of a PromQL expression, in
/// order. The matchers `!=`, `=~` and `!~` are not returned. A selector that the reader cannot
/// read to its end stops the read of that selector; the matchers before it stay in the result.
pub fn label_matchers(expr: &str) -> Vec<(String, String)> {
    let chars: Vec<char> = expr.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' {
            i = read_selector(&chars, i + 1, &mut out);
        } else {
            i += 1;
        }
    }
    out
}

/// Reads the matchers of one selector body that starts at `i`. Returns the index after the
/// closing `}`, or the end of the input.
fn read_selector(chars: &[char], mut i: usize, out: &mut Vec<(String, String)>) -> usize {
    let skip = |chars: &[char], mut i: usize| {
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == ',') {
            i += 1;
        }
        i
    };
    loop {
        i = skip(chars, i);
        match chars.get(i) {
            None => return i,
            Some('}') => return i + 1,
            Some(_) => {}
        }
        let start = i;
        while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
            i += 1;
        }
        if i == start {
            return skip_to_close(chars, i);
        }
        let name: String = chars[start..i].iter().collect();
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        let equality = match (chars.get(i), chars.get(i + 1)) {
            (Some('='), Some('~')) | (Some('!'), Some('=' | '~')) => {
                i += 2;
                false
            }
            (Some('='), _) => {
                i += 1;
                true
            }
            _ => return skip_to_close(chars, i),
        };
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        let Some(quote @ ('"' | '\'' | '`')) = chars.get(i).copied() else {
            return skip_to_close(chars, i);
        };
        i += 1;
        let mut value = String::new();
        while i < chars.len() && chars[i] != quote {
            if chars[i] == '\\' && quote != '`' && i + 1 < chars.len() {
                i += 1;
            }
            value.push(chars[i]);
            i += 1;
        }
        if i >= chars.len() {
            return i;
        }
        i += 1;
        if equality {
            out.push((name, value));
        }
    }
}

/// The index after the next `}` at or after `i`, or the end of the input.
fn skip_to_close(chars: &[char], i: usize) -> usize {
    chars[i..].iter().position(|&c| c == '}').map_or(chars.len(), |p| i + p + 1)
}

#[cfg(test)]
mod tests {
    use super::{label_matchers, metric_idents, strip_series_suffix};

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn metric_idents_sees_the_agent_host_prefix() {
        assert_eq!(metric_idents("rate(agent_host_http_requests_total[5m])"), vec!["agent_host_http_requests_total".to_string()]);
    }

    #[test]
    fn metric_idents_drops_labels_functions_and_template_vars() {
        let expr = "histogram_quantile(0.99, sum by (le, status_class) (rate(iam_http_request_duration_seconds_bucket{job=\"iam\"}[$__rate_interval])))";
        assert_eq!(metric_idents(expr), vec!["iam_http_request_duration_seconds_bucket".to_string()]);
    }

    #[test]
    fn metric_idents_drops_the_values_of_labels() {
        let expr = r#"a{x="1"} + iam_a_total{result="iam_unavailable", kind=~"gateway_b|agent_host_c", q="\"iam_d"} > 0"#;
        assert_eq!(metric_idents(expr), vec!["iam_a_total".to_string()]);
    }

    #[test]
    fn metric_idents_keeps_the_value_of_the_name_label() {
        let expr = r#"{__name__="iam_a_total"} or {__name__ =~ "gateway_b_total"}"#;
        assert_eq!(metric_idents(expr), vec!["iam_a_total".to_string(), "gateway_b_total".to_string()]);
    }

    #[test]
    fn strip_series_suffix_removes_one_histogram_suffix() {
        assert_eq!(strip_series_suffix("a_seconds_bucket"), "a_seconds");
        assert_eq!(strip_series_suffix("a_seconds_sum"), "a_seconds");
        assert_eq!(strip_series_suffix("a_seconds_count"), "a_seconds");
        assert_eq!(strip_series_suffix("a_total"), "a_total");
    }

    #[test]
    fn label_matchers_returns_the_equality_matchers_only() {
        assert_eq!(label_matchers("sum(increase(a_total{reason=\"max_attempts\", kind!=\"x\"}[5m]))"), pairs(&[("reason", "max_attempts")]));
    }

    #[test]
    fn label_matchers_skips_regex_matchers_and_reads_every_selector() {
        let expr = "a{x=~\"1|2\", y!~\"3\", z = \"4\"} or b{w=\"5\",v=\"6\"} > 0";
        assert_eq!(label_matchers(expr), pairs(&[("z", "4"), ("w", "5"), ("v", "6")]));
    }

    #[test]
    fn label_matchers_reads_an_escaped_quote_and_a_comma_in_a_value() {
        assert_eq!(label_matchers(r#"a{x="a\"b,c", y="d"}"#), pairs(&[("x", "a\"b,c"), ("y", "d")]));
    }

    #[test]
    fn label_matchers_of_an_expression_with_no_selector_is_empty() {
        assert!(label_matchers("max by (job) (agent_host_inbox_lag_seconds) > 300").is_empty());
    }
}
