// SPDX-License-Identifier: Apache-2.0

//! The four sidecar alerts of `agent-host.rules.yml` read series that the sidecar's own render
//! holds. The agent host test `alert_signals_pg.rs` cannot check them: the sidecar process emits
//! these metrics, not the agent host. That test names the four alerts and asserts that the list is
//! exact. This test checks each of them against the render of the sidecar after `prime_all` and
//! one sampler pass (all four credential states set).
//!
//! The reader of PromQL (`paigasus_observability::promql`) returns equality matchers only. The
//! alerts use `=~` matchers with plain alternatives (`a|b`), so this test reads those too: each
//! alternative must be a label value of a rendered sample.

use paigasus_egress_core::CredentialState;
use paigasus_egress_proxy::metrics;
use paigasus_observability::promql::{label_matchers, metric_idents, strip_series_suffix};

/// The four alerts of the sidecar. The agent host test asserts that this list is exact.
const SIDECAR_ALERTS: [&str; 4] = [
    "AgentHostEgressRegistrationFailures",
    "AgentHostEgressRefreshFailures",
    "AgentHostEgressCredentialsNeedAttention",
    "AgentHostEgressSuspended",
];

/// Every `label=~"a|b"` matcher of a PromQL expression, as `(label, [a, b])`.
fn regex_matchers(expr: &str) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    let mut rest = expr;
    while let Some(at) = rest.find("=~\"") {
        let label: String = rest[..at]
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let after = &rest[at + 3..];
        let end = after.find('"').expect("a closed matcher");
        out.push((label, after[..end].split('|').map(str::to_owned).collect()));
        rest = &after[end..];
    }
    out
}

/// One rendered sample: the name and the label pairs.
fn samples(render: &str) -> Vec<(String, Vec<(String, String)>)> {
    render
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let (series, _value) = l.rsplit_once(' ')?;
            let Some((name, labels)) = series.split_once('{') else {
                return Some((series.to_owned(), Vec::new()));
            };
            let labels = labels.strip_suffix('}')?;
            let pairs = labels
                .split("\",")
                .filter(|p| !p.is_empty())
                .filter_map(|p| p.split_once("=\"").map(|(k, v)| (k.to_owned(), v.trim_end_matches('"').to_owned())))
                .collect();
            Some((name.to_owned(), pairs))
        })
        .collect()
}

/// The sidecar render of a fresh pod: primed, and one sampler pass done.
fn sidecar_render() -> String {
    let recorder = paigasus_observability::configured_builder().build_recorder();
    let handle = recorder.handle();
    let _guard = ::metrics::set_default_local_recorder(&recorder);
    metrics::prime_all();
    for state in [CredentialState::Active, CredentialState::Disabled, CredentialState::NeedsReauthorization, CredentialState::Unreadable] {
        metrics::credentials(state, 0);
    }
    let _ = handle.render();
    handle.run_upkeep();
    handle.render()
}

/// The misses of the four alerts against `render`.
fn misses(rules_text: &str, render: &str) -> Vec<String> {
    let doc: serde_norway::Value = serde_norway::from_str(rules_text).expect("parse agent-host.rules.yml");
    let lines = samples(render);
    let mut found = Vec::new();
    let mut misses = Vec::new();
    for group in doc.get("groups").and_then(serde_norway::Value::as_sequence).expect("groups") {
        for rule in group.get("rules").and_then(serde_norway::Value::as_sequence).expect("rules") {
            let Some(alert) = rule.get("alert").and_then(serde_norway::Value::as_str) else { continue };
            if !SIDECAR_ALERTS.contains(&alert) {
                continue;
            }
            found.push(alert.to_owned());
            let expr = rule.get("expr").and_then(serde_norway::Value::as_str).expect("expr");
            let families: Vec<String> = metric_idents(expr).iter().map(|id| strip_series_suffix(id).to_owned()).collect();
            assert!(!families.is_empty(), "{alert}: no metric in {expr}");
            let of_expr = |name: &str| families.iter().any(|f| f == strip_series_suffix(name));
            for family in &families {
                if !lines.iter().any(|(n, _)| strip_series_suffix(n) == family) {
                    misses.push(format!("{alert}: no rendered sample of {family}"));
                }
            }
            let mut wanted: Vec<(String, String)> = label_matchers(expr);
            for (k, alternatives) in regex_matchers(expr) {
                wanted.extend(alternatives.into_iter().map(|v| (k.clone(), v)));
            }
            for (k, v) in wanted {
                if !lines.iter().any(|(n, labels)| of_expr(n) && labels.iter().any(|(lk, lv)| *lk == k && *lv == v)) {
                    misses.push(format!("{alert}: no rendered sample of {families:?} carries {k}=\"{v}\""));
                }
            }
        }
    }
    found.sort();
    let mut want: Vec<String> = SIDECAR_ALERTS.iter().map(|s| (*s).to_owned()).collect();
    want.sort();
    assert_eq!(found, want, "the rules file holds each sidecar alert once");
    misses
}

fn rules_text() -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../ops/observability/prometheus/rules/agent-host.rules.yml");
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"))
}

#[test]
fn the_sidecar_render_holds_every_series_and_label_of_the_four_sidecar_alerts() {
    let render = sidecar_render();
    let misses = misses(&rules_text(), &render);
    assert!(
        misses.is_empty(),
        "the sidecar alerts read series that the sidecar render does not hold:\n{}\n\nrender:\n{render}",
        misses.join("\n")
    );
}

#[test]
fn the_check_bites_on_a_wrong_label_and_a_missing_series() {
    let render = sidecar_render();
    let wrong_label = rules_text().replace("invalid_grant|error|commit_failed", "invalid_grant|errorr|commit_failed");
    assert!(misses(&wrong_label, &render).iter().any(|m| m.contains("errorr")), "a regex alternative that is not rendered is a miss");
    let wrong_state = rules_text().replace("needs_reauthorization|unreadable", "needs_reauthorization|unreadabl");
    assert!(misses(&wrong_state, &render).iter().any(|m| m.contains("unreadabl")));
    let wrong_metric = rules_text().replace("agent_host_egress_suspended)", "agent_host_egress_suspend)");
    assert!(misses(&wrong_metric, &render).iter().any(|m| m.contains("agent_host_egress_suspend")));
}
