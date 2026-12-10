// SPDX-License-Identifier: Apache-2.0

//! The fixed overhead of a run: the estimate, the check against the budget of the agent, and the
//! metrics and the rate-limited warning that follow from it (context window management).
//!
//! The overhead is what each model call of a run carries before the conversation: the
//! instructions, the tool definitions, and the memory text of the run start. The estimate is
//! characters divided by four. The metrics carry no agent label: an agent is unbounded, and the
//! WARN names it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use metrics::{counter, histogram};
use paigasus_agent_host_core::agent::AgentDefinition;
use paigasus_helikon::core::{ContentPart, HeuristicTokenCounter, Item, TokenCounter, TokenUsage, ToolDef};
use paigasus_observability::names;
use uuid::Uuid;

/// The shortest time between two WARN lines about the same agent.
pub const OVERHEAD_WARN_INTERVAL: Duration = Duration::from_secs(600);

/// Above this number of agents, `OverheadWarnings` drops the entries that are older than
/// [`OVERHEAD_WARN_INTERVAL`]. It is not a hard limit: newer entries stay, so the map can hold more
/// agents than this. After a sweep, the next sweep waits until the map holds twice the entries
/// that stayed (or this number, if that is more), so the cost of the sweeps is amortized O(1) per insert.
/// The memory bound is relative to the previous peak, not to the agents that breach now: the map
/// holds at most `max(OVERHEAD_WARN_MAX_AGENTS, 2 * k) + 1` entries, where `k` is the number of
/// entries that stayed at the last sweep. Old entries stay in the map until the next sweep.
const OVERHEAD_WARN_MAX_AGENTS: usize = 1024;

/// The phase of a model call that a token counter belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsagePhase {
    /// The model calls of the run itself.
    Run,
    /// The model turn that runs before a compaction and can only write memory.
    Flush,
    /// The model call that writes the summary of a compaction.
    Summary,
}

impl UsagePhase {
    /// Every phase. A new phase must be added here so that `prime_context_metrics` primes it. The
    /// prime test counts the series.
    pub const ALL: [UsagePhase; 3] = [UsagePhase::Run, UsagePhase::Flush, UsagePhase::Summary];

    /// The value of the `phase` label.
    #[must_use]
    pub fn as_label(self) -> &'static str {
        match self {
            UsagePhase::Run => "run",
            UsagePhase::Flush => "flush",
            UsagePhase::Summary => "summary",
        }
    }
}

/// The values of the `kind` label of the input counter.
pub const INPUT_KINDS: [&str; 3] = ["uncached", "cache_read", "cache_write"];

/// Sets every token series and the breach counter to 0, so that the first increment of each is
/// visible to `increase()`. The histogram has no zero state: it appears with its first run.
pub fn prime_context_metrics() {
    for phase in UsagePhase::ALL {
        for kind in INPUT_KINDS {
            counter!(names::AGENT_HOST_INPUT_TOKENS_TOTAL, "kind" => kind, "phase" => phase.as_label()).increment(0);
        }
        counter!(names::AGENT_HOST_OUTPUT_TOKENS_TOTAL, "phase" => phase.as_label()).increment(0);
    }
    counter!(names::AGENT_HOST_OVERHEAD_BUDGET_BREACHES_TOTAL).increment(0);
}

/// Adds the usage of one call, or of one run, to the two token counters. `input_tokens` counts the
/// cache reads and the cache writes, so the uncached part is the rest. A provider can report
/// numbers that do not add up, so the subtraction stops at 0.
pub fn record_usage(phase: UsagePhase, usage: &TokenUsage) {
    let label = phase.as_label();
    let cached = usage.cached_input_tokens.saturating_add(usage.cache_creation_input_tokens);
    let uncached = usage.input_tokens.saturating_sub(cached);
    counter!(names::AGENT_HOST_INPUT_TOKENS_TOTAL, "kind" => "uncached", "phase" => label).increment(uncached);
    counter!(names::AGENT_HOST_INPUT_TOKENS_TOTAL, "kind" => "cache_read", "phase" => label).increment(usage.cached_input_tokens);
    counter!(names::AGENT_HOST_INPUT_TOKENS_TOTAL, "kind" => "cache_write", "phase" => label).increment(usage.cache_creation_input_tokens);
    counter!(names::AGENT_HOST_OUTPUT_TOKENS_TOTAL, "phase" => label).increment(usage.output_tokens);
    if phase == UsagePhase::Run {
        histogram!(names::AGENT_HOST_RUN_INPUT_TOKENS).record(usage.input_tokens as f64);
        histogram!(names::AGENT_HOST_RUN_OUTPUT_TOKENS).record(usage.output_tokens as f64);
    }
}

/// The estimated tokens of the three parts of the fixed overhead of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverheadParts {
    pub instructions: u64,
    pub tools: u64,
    pub memory: u64,
}

impl OverheadParts {
    /// The sum of the three parts.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.instructions.saturating_add(self.tools).saturating_add(self.memory)
    }
}

/// The estimated tokens of one text, counted as a system item by the Helikon heuristic counter.
fn count_text(text: String) -> u64 {
    let item = Item::System {
        content: vec![ContentPart::Text { text }],
    };
    HeuristicTokenCounter.count(&[item]) as u64
}

/// The estimate of the fixed overhead. `tools` is the sum over the JSON text of each `ToolDef`,
/// because the provider receives the whole definition.
#[must_use]
pub fn estimate_overhead(instructions: &str, tools: &[ToolDef], memory: Option<&str>) -> OverheadParts {
    OverheadParts {
        instructions: count_text(instructions.to_owned()),
        // A `ToolDef` always serializes. A failure counts as an empty text, not as a panic.
        tools: tools.iter().map(|t| count_text(serde_json::to_string(t).unwrap_or_default())).sum(),
        memory: memory.map_or(0, |m| count_text(m.to_owned())),
    }
}

/// The time of the last WARN of each agent.
pub struct OverheadWarnings {
    last: Mutex<HashMap<Uuid, Instant>>,
    /// The map length above which the next due insert sweeps. Read and written under the lock of `last`.
    sweep_at: AtomicUsize,
    /// The number of sweeps, for the tests.
    #[cfg(test)]
    sweeps: AtomicUsize,
}

impl Default for OverheadWarnings {
    fn default() -> Self {
        Self {
            last: Mutex::default(),
            sweep_at: AtomicUsize::new(OVERHEAD_WARN_MAX_AGENTS),
            #[cfg(test)]
            sweeps: AtomicUsize::new(0),
        }
    }
}

impl OverheadWarnings {
    /// True at the first breach of `agent`, and then when `now` is at least
    /// [`OVERHEAD_WARN_INTERVAL`] after the last true answer for that agent.
    pub fn should_warn(&self, agent: Uuid, now: Instant) -> bool {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let due = last.get(&agent).is_none_or(|at| now.checked_duration_since(*at).is_some_and(|d| d >= OVERHEAD_WARN_INTERVAL));
        if due {
            last.insert(agent, now);
            // An entry older than the interval would warn again anyway, so dropping it changes nothing.
            if last.len() > self.sweep_at.load(Ordering::Relaxed) {
                #[cfg(test)]
                self.sweeps.fetch_add(1, Ordering::Relaxed);
                last.retain(|_, at| now.checked_duration_since(*at).is_none_or(|d| d < OVERHEAD_WARN_INTERVAL));
                // The next sweep waits for the map to double, so each sweep pays for itself.
                self.sweep_at.store(OVERHEAD_WARN_MAX_AGENTS.max(2 * last.len()), Ordering::Relaxed);
            }
        }
        due
    }
}

/// Records the overhead of one run. When it is above the budget of the agent, the breach counter
/// goes up, and one WARN follows when `warnings` allows it for this agent at `now`.
pub fn check_overhead(agent: &AgentDefinition, parts: OverheadParts, warnings: &OverheadWarnings, now: Instant) {
    let total = parts.total();
    histogram!(names::AGENT_HOST_RUN_OVERHEAD_TOKENS).record(total as f64);
    let budget = u64::from(agent.context.overhead_budget_tokens);
    if total <= budget {
        return;
    }
    counter!(names::AGENT_HOST_OVERHEAD_BUDGET_BREACHES_TOTAL).increment(1);
    if warnings.should_warn(agent.id.uuid(), now) {
        tracing::warn!(
            agent = %agent.id.as_prn().canonical(),
            instructions_tokens = parts.instructions,
            tools_tokens = parts.tools,
            memory_tokens = parts.memory,
            total_tokens = total,
            budget_tokens = budget,
            "the fixed overhead of a run is over the budget of the agent"
        );
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use paigasus_agent_host_core::agent::AgentDefinition;
    use paigasus_agent_host_core::context::ContextPolicy;
    use paigasus_agent_host_core::ids::AgentId;
    use paigasus_helikon::core::{TokenUsage, ToolDef};
    use serde_json::json;
    use uuid::Uuid;

    use std::sync::atomic::Ordering;

    use super::{INPUT_KINDS, OVERHEAD_WARN_INTERVAL, OVERHEAD_WARN_MAX_AGENTS, OverheadParts, OverheadWarnings, UsagePhase, check_overhead, estimate_overhead, prime_context_metrics, record_usage};

    const BREACHES: &str = "agent_host_overhead_budget_breaches_total";
    const OVERHEAD: &str = "agent_host_run_overhead_tokens";

    fn agent(budget: u32) -> AgentDefinition {
        AgentDefinition {
            id: AgentId::new(Uuid::from_u128(1), Uuid::from_u128(2)),
            name: "a".to_owned(),
            model_id: "m".to_owned(),
            instructions: String::new(),
            tool_names: Vec::new(),
            context: ContextPolicy {
                overhead_budget_tokens: budget,
                ..ContextPolicy::default()
            },
        }
    }

    /// The counter values and the histogram sample counts by name, taken from one snapshot.
    fn read(recorder: &DebuggingRecorder) -> (HashMap<String, u64>, HashMap<String, usize>) {
        let mut counters = HashMap::new();
        let mut histograms = HashMap::new();
        for (key, _, _, value) in recorder.snapshotter().snapshot().into_vec() {
            let name = key.key().name().to_owned();
            match value {
                DebugValue::Counter(n) => {
                    counters.insert(name, n);
                }
                DebugValue::Histogram(samples) => {
                    histograms.insert(name, samples.len());
                }
                DebugValue::Gauge(_) => {}
            }
        }
        (counters, histograms)
    }

    /// The counter values by name and by the label pairs, sorted and joined.
    fn read_labeled(recorder: &DebuggingRecorder) -> HashMap<String, u64> {
        let mut out = HashMap::new();
        for (key, _, _, value) in recorder.snapshotter().snapshot().into_vec() {
            if let DebugValue::Counter(n) = value {
                let mut labels: Vec<String> = key.key().labels().map(|l| format!("{}={}", l.key(), l.value())).collect();
                labels.sort();
                out.insert(format!("{}{{{}}}", key.key().name(), labels.join(",")), n);
            }
        }
        out
    }

    const IN: &str = "agent_host_input_tokens_total";
    const OUT: &str = "agent_host_output_tokens_total";

    fn usage(input: u64, cached: u64, creation: u64, output: u64) -> TokenUsage {
        let mut u = TokenUsage::default();
        u.input_tokens = input;
        u.cached_input_tokens = cached;
        u.cache_creation_input_tokens = creation;
        u.output_tokens = output;
        u
    }

    #[test]
    fn prime_sets_every_series_to_zero() {
        let recorder = DebuggingRecorder::new();
        metrics::with_local_recorder(&recorder, prime_context_metrics);
        let counters = read_labeled(&recorder);
        for kind in INPUT_KINDS {
            for phase in UsagePhase::ALL {
                let key = format!("{IN}{{kind={kind},phase={}}}", phase.as_label());
                assert_eq!(counters.get(&key), Some(&0), "{key}");
            }
        }
        assert_eq!(counters.get(&format!("{OUT}{{phase=run}}")), Some(&0));
        assert_eq!(counters.get(&format!("{OUT}{{phase=flush}}")), Some(&0));
        assert_eq!(counters.get(&format!("{OUT}{{phase=summary}}")), Some(&0));
        assert_eq!(counters.get(&format!("{IN}{{kind=cache_write,phase=summary}}")), Some(&0));
        assert_eq!(counters.get(&format!("{IN}{{kind=cache_read,phase=flush}}")), Some(&0));
        assert_eq!(counters.get(&format!("{BREACHES}{{}}")), Some(&0));
        assert_eq!(counters.len(), 13);
    }

    #[test]
    fn record_usage_splits_the_input_kinds() {
        let recorder = DebuggingRecorder::new();
        metrics::with_local_recorder(&recorder, || record_usage(UsagePhase::Run, &usage(1000, 600, 300, 50)));
        let counters = read_labeled(&recorder);
        assert_eq!(counters.get(&format!("{IN}{{kind=uncached,phase=run}}")), Some(&100));
        assert_eq!(counters.get(&format!("{IN}{{kind=cache_read,phase=run}}")), Some(&600));
        assert_eq!(counters.get(&format!("{IN}{{kind=cache_write,phase=run}}")), Some(&300));
        assert_eq!(counters.get(&format!("{OUT}{{phase=run}}")), Some(&50));
    }

    /// The samples of the histograms by name.
    fn samples(recorder: &DebuggingRecorder) -> HashMap<String, Vec<f64>> {
        let mut out = HashMap::new();
        for (key, _, _, value) in recorder.snapshotter().snapshot().into_vec() {
            if let DebugValue::Histogram(values) = value {
                out.insert(key.key().name().to_owned(), values.iter().map(|v| v.into_inner()).collect());
            }
        }
        out
    }

    #[test]
    fn a_run_usage_records_one_sample_per_token_histogram() {
        let recorder = DebuggingRecorder::new();
        metrics::with_local_recorder(&recorder, || record_usage(UsagePhase::Run, &usage(1000, 600, 300, 50)));
        let samples = samples(&recorder);
        assert_eq!(samples.get("agent_host_run_input_tokens"), Some(&vec![1000.0]));
        assert_eq!(samples.get("agent_host_run_output_tokens"), Some(&vec![50.0]));
    }

    #[test]
    fn flush_and_summary_usage_record_no_run_sample() {
        let recorder = DebuggingRecorder::new();
        metrics::with_local_recorder(&recorder, || {
            record_usage(UsagePhase::Flush, &usage(10, 4, 2, 3));
            record_usage(UsagePhase::Summary, &usage(10, 4, 2, 3));
        });
        let samples = samples(&recorder);
        assert_eq!(samples.get("agent_host_run_input_tokens"), None, "{samples:?}");
        assert_eq!(samples.get("agent_host_run_output_tokens"), None, "{samples:?}");
    }

    #[test]
    fn record_usage_of_the_flush_phase_has_its_own_series() {
        let recorder = DebuggingRecorder::new();
        metrics::with_local_recorder(&recorder, || record_usage(UsagePhase::Flush, &usage(10, 4, 2, 3)));
        let counters = read_labeled(&recorder);
        assert_eq!(counters.get(&format!("{IN}{{kind=uncached,phase=flush}}")), Some(&4));
        assert_eq!(counters.get(&format!("{OUT}{{phase=flush}}")), Some(&3));
        assert!(counters.keys().all(|k| k.contains("phase=flush")), "{counters:?}");
    }

    #[test]
    fn record_usage_of_the_summary_phase_has_its_own_series() {
        let recorder = DebuggingRecorder::new();
        metrics::with_local_recorder(&recorder, || record_usage(UsagePhase::Summary, &usage(10, 4, 2, 3)));
        let counters = read_labeled(&recorder);
        assert_eq!(counters.get(&format!("{IN}{{kind=uncached,phase=summary}}")), Some(&4));
        assert_eq!(counters.get(&format!("{OUT}{{phase=summary}}")), Some(&3));
        assert!(counters.keys().all(|k| k.contains("phase=summary")), "{counters:?}");
    }

    #[test]
    fn cache_tokens_above_input_give_zero_uncached() {
        let recorder = DebuggingRecorder::new();
        metrics::with_local_recorder(&recorder, || record_usage(UsagePhase::Run, &usage(100, 90, 30, 5)));
        let counters = read_labeled(&recorder);
        assert_eq!(counters.get(&format!("{IN}{{kind=uncached,phase=run}}")), Some(&0));
        assert_eq!(counters.get(&format!("{IN}{{kind=cache_read,phase=run}}")), Some(&90));
        assert_eq!(counters.get(&format!("{IN}{{kind=cache_write,phase=run}}")), Some(&30));
    }

    #[test]
    fn prime_sets_the_breach_counter_to_zero() {
        let recorder = DebuggingRecorder::new();
        metrics::with_local_recorder(&recorder, prime_context_metrics);
        let (counters, _) = read(&recorder);
        assert_eq!(counters.get(BREACHES), Some(&0));
    }

    #[test]
    fn estimate_overhead_is_characters_over_four() {
        assert_eq!(estimate_overhead("abcdefgh", &[], None), OverheadParts { instructions: 2, tools: 0, memory: 0 });
        assert_eq!(estimate_overhead("", &[], Some("abc")).memory, 1);
        assert_eq!(estimate_overhead("", &[], Some("")).memory, 0);
        let tool = ToolDef::new("t", "does it", json!({"type": "object"}));
        let chars = serde_json::to_string(&tool).expect("a tool def serializes").chars().count() as u64;
        let parts = estimate_overhead("x", &[tool.clone(), tool], None);
        assert_eq!(parts.tools, 2 * chars.div_ceil(4));
        assert_eq!(parts.total(), 1 + parts.tools);
    }

    #[test]
    fn should_warn_once_per_ten_minutes_per_agent() {
        let warnings = OverheadWarnings::default();
        let t0 = Instant::now();
        let a = Uuid::from_u128(1);
        assert!(warnings.should_warn(a, t0));
        assert!(!warnings.should_warn(a, t0 + OVERHEAD_WARN_INTERVAL - Duration::from_secs(1)));
        assert!(warnings.should_warn(a, t0 + OVERHEAD_WARN_INTERVAL));
        assert!(
            !warnings.should_warn(a, t0 + OVERHEAD_WARN_INTERVAL + Duration::from_secs(1)),
            "the window restarts at the last true answer"
        );
        assert!(warnings.should_warn(Uuid::from_u128(2), t0 + Duration::from_secs(1)), "another agent has its own window");
    }

    #[test]
    fn the_warning_map_drops_old_entries_and_keeps_recent_ones() {
        let warnings = OverheadWarnings::default();
        let t0 = Instant::now();
        let later = t0 + OVERHEAD_WARN_INTERVAL * 2;
        // One recent entry, then enough old ones to fill the map to the cap.
        let recent = Uuid::from_u128(u128::MAX);
        assert!(warnings.should_warn(recent, later - Duration::from_secs(1)));
        for i in 0..OVERHEAD_WARN_MAX_AGENTS as u128 {
            assert!(warnings.should_warn(Uuid::from_u128(i), t0));
        }
        assert_eq!(warnings.last.lock().unwrap().len(), OVERHEAD_WARN_MAX_AGENTS + 1);
        // The sweep at the cap kept every entry, so the next sweep waits for the map to double. Fill the map to that point.
        let mut next = OVERHEAD_WARN_MAX_AGENTS as u128;
        while warnings.last.lock().unwrap().len() < warnings.sweep_at.load(Ordering::Relaxed) {
            assert!(warnings.should_warn(Uuid::from_u128(next), t0));
            next += 1;
        }
        // One more agent at `later` goes over the threshold and drops every old entry.
        assert!(warnings.should_warn(Uuid::from_u128(u128::MAX - 1), later));
        let len = warnings.last.lock().unwrap().len();
        assert!(len <= OVERHEAD_WARN_MAX_AGENTS, "the map has {len} entries");
        assert_eq!(len, 2, "only the two recent entries stay");
        assert!(!warnings.should_warn(recent, later), "a recent entry still suppresses the warning");
    }

    #[test]
    fn many_recent_agents_cause_only_a_few_sweeps() {
        let warnings = OverheadWarnings::default();
        let t0 = Instant::now();
        for i in 0..4 * OVERHEAD_WARN_MAX_AGENTS as u128 {
            assert!(warnings.should_warn(Uuid::from_u128(i), t0));
        }
        let sweeps = warnings.sweeps.load(Ordering::Relaxed);
        assert!(sweeps <= 3, "{sweeps} sweeps for 4096 recent agents");
        assert_eq!(warnings.last.lock().unwrap().len(), 4 * OVERHEAD_WARN_MAX_AGENTS, "recent entries stay");
    }

    #[test]
    fn old_entries_are_still_dropped_when_the_map_passes_the_next_threshold() {
        let warnings = OverheadWarnings::default();
        let t0 = Instant::now();
        let later = t0 + OVERHEAD_WARN_INTERVAL * 2;
        // The first sweep keeps all 1025 entries, which are recent at t0. The next threshold is 2050.
        for i in 0..=OVERHEAD_WARN_MAX_AGENTS as u128 {
            assert!(warnings.should_warn(Uuid::from_u128(i), t0));
        }
        assert_eq!(warnings.sweeps.load(Ordering::Relaxed), 1);
        // New agents at `later` fill the map up to the threshold with no sweep, and the next one sweeps.
        let mut next = 10_000u128;
        while warnings.last.lock().unwrap().len() < 2 * (OVERHEAD_WARN_MAX_AGENTS + 1) {
            assert!(warnings.should_warn(Uuid::from_u128(next), later));
            next += 1;
        }
        assert_eq!(warnings.sweeps.load(Ordering::Relaxed), 1, "no sweep at the threshold");
        assert!(warnings.should_warn(Uuid::from_u128(next), later));
        assert_eq!(warnings.sweeps.load(Ordering::Relaxed), 2);
        let len = warnings.last.lock().unwrap().len();
        assert_eq!(len, (next - 10_000 + 1) as usize, "the 1025 old entries are gone, every new one stays");
    }

    #[tokio::test]
    async fn a_breach_counts_every_time_and_warns_once() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let recorder = DebuggingRecorder::new();
        let _metrics_guard = metrics::set_default_local_recorder(&recorder);
        let warnings = OverheadWarnings::default();
        let def = agent(10);
        let parts = OverheadParts {
            instructions: 12,
            tools: 5,
            memory: 3,
        };
        let t0 = Instant::now();
        for s in 0..3 {
            check_overhead(&def, parts, &warnings, t0 + Duration::from_secs(s));
        }
        let (counters, histograms) = read(&recorder);
        assert_eq!(counters.get(BREACHES), Some(&3));
        assert_eq!(histograms.get(OVERHEAD), Some(&3));
        let text = logs.text();
        assert_eq!(text.matches("the fixed overhead of a run is over the budget of the agent").count(), 1, "{text}");
        assert!(text.contains(&def.id.as_prn().canonical()), "{text}");
        for field in ["instructions_tokens=12", "tools_tokens=5", "memory_tokens=3", "total_tokens=20", "budget_tokens=10"] {
            assert!(text.contains(field), "{field} missing: {text}");
        }
        check_overhead(&def, parts, &warnings, t0 + OVERHEAD_WARN_INTERVAL);
        assert_eq!(logs.text().matches("over the budget").count(), 2, "a second warning after the interval");
    }

    #[test]
    fn no_breach_at_the_budget() {
        let recorder = DebuggingRecorder::new();
        let warnings = OverheadWarnings::default();
        let parts = OverheadParts { instructions: 6, tools: 3, memory: 1 };
        metrics::with_local_recorder(&recorder, || check_overhead(&agent(10), parts, &warnings, Instant::now()));
        let (counters, histograms) = read(&recorder);
        assert_eq!(counters.get(BREACHES), None, "no breach is not even registered");
        assert_eq!(histograms.get(OVERHEAD), Some(&1));
    }
}
