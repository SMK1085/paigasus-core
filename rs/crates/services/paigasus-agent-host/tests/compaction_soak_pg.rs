// SPDX-License-Identifier: Apache-2.0

//! The compaction soak (SMA-884, spec §14.2 and §14.3): 100 runs on one thread through the real
//! worker, with compaction, against the prompt cache simulator. See `support/soak.rs` for the rig.
//!
//! The test values (spec §17 leaves them to the builder): instructions of 14000 characters, the
//! `memory` tool, events of 2000 characters, `verbatim_runs = 2`, `summary_max_tokens = 512`,
//! `overhead_budget_tokens = 6000` (above the static prefix, so no run logs a budget WARN), and
//! `compact_at_tokens = 8990` (see `support::soak::COMPACT_AT_TOKENS` for its margins). The fact is
//! in run 7 (`support::soak::FACT_RUN`). The simulated time between runs is 60 s.
//!
//! MEASURED (SMA-884, Task 12 fix round 1, simulator figures, not Anthropic figures):
//! - The compactions are after runs 9, 16, 23, ..., 100: every cycle is 7 runs. The threshold is
//!   about 205 tokens from the nearest run on each side (see `COMPACT_AT_TOKENS`).
//! - The static prefix (tools and instructions) is 4167 tokens. Each run adds about 560 tokens.
//! - The positive case: `cache_read / input` of the normal runs after run 10 is 0.827.
//! - The negative control (a new summary nonce before each run, D12): 0.563. Each normal run then
//!   reads only the tools and the instructions.
//! - So both values are at least 0.05 from the 0.7 bar (0.127 above, 0.137 below). No tuning of the
//!   event size or the instructions was needed after R23's 14000 characters.
//! - The total weighted cost with `5m` is 0.254 of the cost with `prompt_cache = off`.
//! - Each normal run adds exactly 2 lookback positions to the stored history (M7: the limit is 20).
//! - With `compaction = off`, the amortized cost of the last 10 runs is 6415 against 1932 for runs
//!   11 to 20 (weighted), and 57658 against 12836 (raw tokens). So the flat check fails.

mod support;

use paigasus_agent_host_core::context::{Compaction, PromptCache};
use support::cache_sim::{CallKind, CallRecord, raw_tokens, weighted_cost};
use support::soak::{CYCLE_RUNS, FACT, FACT_RUN, FIRST_COMPACTION, RUN_POSITIONS, SoakResult, SoakSettings, added_positions, cache_ratio, check_cache_ratio, check_flat, cycles, event_marker, soak};

#[allow(clippy::cast_precision_loss, reason = "token counts of a test are far below 2^52")]
fn raw(c: &CallRecord) -> f64 {
    raw_tokens(c) as f64
}

fn settings(prompt_cache: PromptCache, compaction: Compaction, runs: u32, rewrite_summary_nonce: bool) -> SoakSettings {
    SoakSettings {
        prompt_cache,
        compaction,
        runs,
        rewrite_summary_nonce,
    }
}

fn total(r: &SoakResult, metric: fn(&CallRecord) -> f64) -> f64 {
    r.runs.iter().flat_map(|run| run.calls.iter()).map(metric).sum()
}

/// The text of the first block of a message.
fn first_text(message: &serde_json::Value) -> &str {
    message["content"][0]["text"].as_str().unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cost_stays_flat_and_the_cache_works() {
    let Some(cached) = soak(settings(PromptCache::FiveMinutes, Compaction::Summarize, 100, false)).await else {
        eprintln!("skipping compaction_soak_pg: Docker unavailable");
        return;
    };
    let ratio = cache_ratio(&cached);
    let added = added_positions(&cached);
    eprintln!("compactions {:?}; cache ratio {ratio:.3}", cached.compactions);
    assert_eq!(cached.compactions.first(), Some(&FIRST_COMPACTION), "the first compaction");
    assert!(cycles(&cached).len() >= 3, "too few whole cycles: {:?}", cached.compactions);
    for (first, last) in cycles(&cached) {
        let length = last - first + 1;
        assert!((5..=10).contains(&length), "a cycle of {length} runs ({first} to {last}), spec §14.2 asks 5 to 10");
        assert_eq!(length, CYCLE_RUNS, "the measured cycle length changed ({first} to {last})");
    }
    // M7: the spec limit, then the measured count, so that a small leak into the stored history fails.
    assert!(added.iter().all(|&(_, n)| n < 20), "M7: a normal run adds 20 or more lookback positions: {added:?}");
    assert!(added.iter().all(|&(_, n)| n == RUN_POSITIONS), "a normal run must add exactly {RUN_POSITIONS} positions: {added:?}");
    check_flat(&cached, weighted_cost).expect("flat weighted cost");
    check_flat(&cached, raw).expect("flat raw tokens");
    check_cache_ratio(&cached).expect("the cache works");

    let Some(off) = soak(settings(PromptCache::Off, Compaction::Summarize, 100, false)).await else {
        panic!("Docker went away between two soaks");
    };
    assert_eq!(off.compactions, cached.compactions, "the cache setting does not move a compaction");
    let (with_cache, without) = (total(&cached, weighted_cost), total(&off, weighted_cost));
    eprintln!("total weighted cost: 5m {with_cache:.0}, off {without:.0}, ratio {:.3}", with_cache / without);
    assert!(
        with_cache <= 0.5 * without,
        "the total weighted cost with the cache is {with_cache:.0}, above 0.5 x {without:.0} without it"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_flush_saves_the_fact_before_the_summary() {
    let Some(r) = soak(settings(PromptCache::FiveMinutes, Compaction::Summarize, FIRST_COMPACTION + 1, false)).await else {
        eprintln!("skipping compaction_soak_pg: Docker unavailable");
        return;
    };
    let (at, next) = (FIRST_COMPACTION, FIRST_COMPACTION + 1);
    assert_eq!(r.compactions, vec![at], "the first compaction is after the fact run + verbatim_runs");

    // The order at the compaction: the run call, the flush turn, then the summary call.
    let kinds: Vec<CallKind> = r.run(at).calls.iter().map(|c| c.kind).collect();
    assert_eq!(kinds, vec![CallKind::Run, CallKind::Flush, CallKind::Flush, CallKind::Summary], "the calls of run {at}");
    assert_eq!(r.fact_at_summary, vec![true], "the memory commit of the flush comes before the summary call");
    assert_eq!((r.run(at - 1).compacted_rows, r.run(at).compacted_rows), (0, 1), "the compacted row exists after the summary call");

    // Positive control: before the compaction the history holds the event of the fact run.
    let marker = event_marker(FACT_RUN);
    let before = &r.run(at).calls[0].body;
    assert!(before["messages"].to_string().contains(&marker), "run {at} must see the event of run {FACT_RUN}");

    let summary = &r.summaries[0];
    assert!(!summary.contains("FACT-7Q2"), "the summary must not hold the fact, but it does: {summary}");
    let body = &r.run(next).calls[0].body;
    let messages = body["messages"].as_array().expect("messages");
    assert_eq!(first_text(&messages[0]), summary, "the first history item of run {next} is the stored summary");
    let turn = messages.last().expect("the user turn");
    assert!(first_text(turn).contains(FACT), "the memory part of run {next} must hold the fact: {turn}");
    let history = serde_json::Value::Array(messages[..messages.len() - 1].to_vec()).to_string();
    assert!(!history.contains(&marker), "the history of run {next} must not hold the event of run {FACT_RUN}, but it does");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn negative_control_compaction_off_fails_the_flat_check() {
    let Some(r) = soak(settings(PromptCache::FiveMinutes, Compaction::Off, 100, false)).await else {
        eprintln!("skipping compaction_soak_pg: Docker unavailable");
        return;
    };
    assert!(r.compactions.is_empty(), "compaction off compacts: {:?}", r.compactions);
    let weighted = check_flat(&r, weighted_cost);
    let raw_check = check_flat(&r, raw);
    eprintln!("off: weighted {weighted:?}; raw {raw_check:?}");
    assert!(weighted.is_err(), "the weighted cost stays flat with compaction off");
    assert!(raw_check.is_err(), "the raw tokens stay flat with compaction off");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn negative_control_a_per_run_summary_nonce_fails_the_cache_check() {
    let Some(r) = soak(settings(PromptCache::FiveMinutes, Compaction::Summarize, 100, true)).await else {
        eprintln!("skipping compaction_soak_pg: Docker unavailable");
        return;
    };
    eprintln!("nonce control: compactions {:?}; cache ratio {:.3}", r.compactions, cache_ratio(&r));
    assert_eq!(r.compactions.first(), Some(&FIRST_COMPACTION), "positive control: the control compacts as the main soak does");
    assert!(check_cache_ratio(&r).is_err(), "the cache check passes with a per-run summary nonce: {:.3}", cache_ratio(&r));
}
