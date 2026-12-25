// SPDX-License-Identifier: Apache-2.0

//! The MCP gateway metrics that need a primer (SMA-756 § 5.11). A new counter series starts at 1,
//! so `increase()` misses its first sample; `prime_mcp_metrics` sets every series to 0 at boot.
//! The histogram `gateway_mcp_upstream_duration_seconds` has no zero sample and no primer.
//! No label carries a server label, a tool name, an org or a principal.

use metrics::{counter, gauge};
use paigasus_gateway_core::mcp::{Class, Era};
use paigasus_observability::names;

use super::proxy::{LEGACY_UPSTREAM, MALFORMED};

/// The `direction` label values of `gateway_mcp_messages_total`.
pub(crate) const DIRECTIONS: [&str; 2] = ["to_server", "to_client"];
/// The `outcome` label values of `gateway_mcp_messages_total`. `upstream_unavailable` counts a
/// `tools/call` that the gateway answered with `mcp-upstream-unavailable` (HTTP 502 or a JSON-RPC error). `legacy_upstream` counts the legacy answer to a modern request.
pub(crate) const MESSAGE_OUTCOMES: [&str; 8] = ["forwarded", "dropped", "answered", "refused", "rewritten", "accepted", "upstream_unavailable", LEGACY_UPSTREAM];
/// The `reason` label values of `gateway_mcp_upstream_refusals_total`.
const REFUSAL_REASONS: [&str; 4] = ["address", "redirect", "cap", "status"];
/// The `mode` label values of `gateway_mcp_tools_hidden_total` (`TenantMode::as_str`).
const MODES: [&str; 3] = ["off", "log_only", "enforce"];
/// The `reason` label values of `gateway_mcp_tools_hidden_total`.
const HIDDEN_REASONS: [&str; 2] = ["policy", "invalid_name"];
/// The `outcome` label values of `gateway_mcp_tool_exports_total`.
const EXPORT_OUTCOMES: [&str; 5] = ["ok", "unauthorized", "limit", "unavailable", "too_many"];

/// Set every series of the MCP counters and the open-streams gauge to 0. Call it once, with the MCP routes on.
pub fn prime_mcp_metrics() {
    for era in Era::ALL.iter().map(Era::as_str) {
        for direction in DIRECTIONS {
            for class in Class::ALL.iter().map(Class::as_str).chain([MALFORMED]) {
                for outcome in MESSAGE_OUTCOMES {
                    counter!(names::GATEWAY_MCP_MESSAGES_TOTAL, "era" => era, "direction" => direction, "class" => class, "outcome" => outcome).absolute(0);
                }
            }
        }
    }
    for reason in REFUSAL_REASONS {
        counter!(names::GATEWAY_MCP_UPSTREAM_REFUSALS_TOTAL, "reason" => reason).absolute(0);
    }
    for mode in MODES {
        for reason in HIDDEN_REASONS {
            counter!(names::GATEWAY_MCP_TOOLS_HIDDEN_TOTAL, "mode" => mode, "reason" => reason).absolute(0);
        }
    }
    for outcome in EXPORT_OUTCOMES {
        counter!(names::GATEWAY_MCP_TOOL_EXPORTS_TOTAL, "outcome" => outcome).absolute(0);
    }
    gauge!(names::GATEWAY_MCP_STREAMS_OPEN).set(0.0);
}

#[cfg(test)]
mod tests {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};

    use paigasus_gateway_core::mcp::Direction;

    use super::super::proxy::count;
    use super::*;

    /// One snapshot series: the name, the labels and the value.
    type Series = (String, Vec<(String, String)>, DebugValue);

    fn primed() -> Vec<Series> {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, prime_mcp_metrics);
        snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .map(|(key, _, _, v)| {
                let labels = key.key().labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect();
                (key.key().name().to_owned(), labels, v)
            })
            .collect()
    }

    fn counter_at(series: &[Series], name: &str, labels: &[(&str, &str)]) -> Option<u64> {
        series.iter().find_map(|(n, l, v)| {
            let same = n == name && l.len() == labels.len() && labels.iter().all(|(k, val)| l.iter().any(|(lk, lv)| lk == k && lv == val));
            match v {
                DebugValue::Counter(c) if same => Some(*c),
                _ => None,
            }
        })
    }

    #[test]
    fn prime_mcp_metrics_sets_every_series_to_zero() {
        let series = primed();
        for era in Era::ALL.iter().map(Era::as_str) {
            for direction in DIRECTIONS {
                for class in Class::ALL.iter().map(Class::as_str).chain([MALFORMED]) {
                    for outcome in MESSAGE_OUTCOMES {
                        let labels = [("era", era), ("direction", direction), ("class", class), ("outcome", outcome)];
                        assert_eq!(counter_at(&series, names::GATEWAY_MCP_MESSAGES_TOTAL, &labels), Some(0), "{era}/{direction}/{class}/{outcome}");
                    }
                }
            }
        }
        for reason in ["address", "redirect", "cap", "status"] {
            assert_eq!(counter_at(&series, names::GATEWAY_MCP_UPSTREAM_REFUSALS_TOTAL, &[("reason", reason)]), Some(0), "{reason}");
        }
        for mode in ["off", "log_only", "enforce"] {
            for reason in ["policy", "invalid_name"] {
                assert_eq!(
                    counter_at(&series, names::GATEWAY_MCP_TOOLS_HIDDEN_TOTAL, &[("mode", mode), ("reason", reason)]),
                    Some(0),
                    "{mode}/{reason}"
                );
            }
        }
        for outcome in ["ok", "unauthorized", "limit", "unavailable", "too_many"] {
            assert_eq!(counter_at(&series, names::GATEWAY_MCP_TOOL_EXPORTS_TOTAL, &[("outcome", outcome)]), Some(0), "{outcome}");
        }
        let gauge = series.iter().find_map(|(n, _, v)| match v {
            DebugValue::Gauge(g) if n == names::GATEWAY_MCP_STREAMS_OPEN => Some(g.into_inner()),
            _ => None,
        });
        assert_eq!(gauge, Some(0.0));
        // 2 eras x 2 directions x 17 classes x 8 outcomes, 4 reasons, 6 hidden pairs, 5 exports and 1 gauge.
        assert_eq!(series.len(), 2 * 2 * 17 * 8 + 4 + 6 + 5 + 1);
    }

    /// The label values that the code emits are all in the primer: a value that the primer lacks would
    /// start at 1 and `increase()` would miss its first sample.
    #[test]
    fn the_primer_covers_the_emitted_outcomes() {
        for outcome in ["forwarded", "dropped", "answered", "refused", "rewritten", "accepted", "upstream_unavailable", "legacy_upstream"] {
            assert!(MESSAGE_OUTCOMES.contains(&outcome), "{outcome}");
        }
    }

    /// `count` writes the same label set as the primer, with the era of the caller: it adds to a
    /// primed series and starts no new one.
    #[test]
    fn count_adds_to_a_primed_series_of_its_era() {
        for era in Era::ALL {
            let recorder = DebuggingRecorder::new();
            let snapshotter = recorder.snapshotter();
            metrics::with_local_recorder(&recorder, || {
                prime_mcp_metrics();
                count(era, Direction::ToClient, Class::ToolsCall.as_str(), "forwarded");
            });
            let added: Vec<_> = snapshotter
                .snapshot()
                .into_vec()
                .into_iter()
                .filter(|(key, _, _, v)| key.key().name() == names::GATEWAY_MCP_MESSAGES_TOTAL && matches!(v, DebugValue::Counter(n) if *n > 0))
                .map(|(key, _, _, _)| key.key().labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect::<Vec<_>>())
                .collect();
            let want = [("era", era.as_str()), ("direction", "to_client"), ("class", "tools_call"), ("outcome", "forwarded")];
            let want: Vec<_> = want.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
            assert_eq!(added, [want], "{era:?}");
        }
    }
}
