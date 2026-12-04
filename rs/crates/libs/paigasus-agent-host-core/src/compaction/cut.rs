// SPDX-License-Identifier: Apache-2.0

//! The cut rule: which rows a compaction summarizes and which rows stay verbatim.

use std::collections::HashSet;

use crate::run::StoredRow;

/// The result of a cut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cut {
    /// The `sequence` of the last row that the summary covers.
    pub covers_through: i64,
    /// The number of rows that the summary replaces, the earlier summary row included.
    pub original_count: u64,
    /// The number of runs that stay verbatim.
    pub kept_runs: u32,
    /// The estimated tokens of the rows that stay verbatim.
    pub tail_tokens: u64,
}

/// Why a compaction cannot help.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ineffective {
    NothingToSummarize,
    StillOverThreshold,
}

/// Estimate the tokens of rows: characters / 4, rounded up, of the payload JSON text.
#[must_use]
pub fn estimate_tokens(rows: &[StoredRow]) -> u64 {
    let chars: u64 = rows.iter().map(|r| r.row.payload.to_string().chars().count() as u64).sum();
    chars.div_ceil(4)
}

/// The start index of every run. A run is a contiguous group of rows with one run id.
fn run_starts(rows: &[StoredRow]) -> Vec<usize> {
    let mut starts = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        if i == 0 || rows[i - 1].run != r.run {
            starts.push(i);
        }
    }
    starts
}

fn call_id(row: &StoredRow) -> Option<&str> {
    row.row.payload.get("call_id").and_then(|v| v.as_str())
}

/// The row index where the run `c` starts. `c` equal to the number of runs gives the row count.
fn boundary(starts: &[usize], len: usize, c: usize) -> usize {
    starts.get(c).copied().unwrap_or(len)
}

/// Rule 3: move the cut back, while a call before the cut has no result before the cut.
fn adjust(rows: &[StoredRow], starts: &[usize], mut c: usize) -> usize {
    loop {
        let b = boundary(starts, rows.len(), c);
        let returned: HashSet<&str> = rows[..b].iter().filter(|r| r.row.kind == "tool_returned").filter_map(call_id).collect();
        let open = rows[..b]
            .iter()
            .position(|r| matches!(r.row.kind.as_str(), "tool_called" | "tool_deferred") && call_id(r).is_some_and(|id| !returned.contains(id)));
        let Some(i) = open else { return c };
        let holder = starts.partition_point(|&s| s <= i) - 1;
        c = holder.min(c);
    }
}

/// Plan the cut of a compaction (spec 13.4).
///
/// `summary` is the latest `compacted` row. `rows` are the rows after its `covers_through_sequence`
/// (not compacted, in `sequence` order).
pub fn plan_cut(summary: Option<&StoredRow>, rows: &[StoredRow], verbatim_runs: u32, threshold: u32, overhead_tokens: u64, summary_max_tokens: u32) -> Result<Cut, Ineffective> {
    let starts = run_starts(rows);
    let n = starts.len();
    let kept = usize::try_from(verbatim_runs).unwrap_or(usize::MAX).min(n);
    let mut c = adjust(rows, &starts, n - kept);
    let half = u64::from(threshold) / 2;
    while c < n && estimate_tokens(&rows[boundary(&starts, rows.len(), c)..]) > half {
        let next = adjust(rows, &starts, c + 1);
        let grew = next <= c;
        c = next;
        if grew {
            break;
        }
    }
    let b = boundary(&starts, rows.len(), c);
    if b == 0 {
        return Err(Ineffective::NothingToSummarize);
    }
    let tail_tokens = estimate_tokens(&rows[b..]);
    if overhead_tokens.saturating_add(u64::from(summary_max_tokens)).saturating_add(tail_tokens) >= u64::from(threshold) {
        return Err(Ineffective::StillOverThreshold);
    }
    Ok(Cut {
        covers_through: rows[b - 1].sequence,
        original_count: b as u64 + u64::from(summary.is_some()),
        kept_runs: u32::try_from(n - c).unwrap_or(u32::MAX),
        tail_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::RunId;
    use crate::run::SessionRow;
    use proptest::prelude::*;
    use uuid::Uuid;

    fn row(seq: i64, run: u128, kind: &str, call: Option<&str>, pad: usize) -> StoredRow {
        let mut payload = serde_json::json!({ "text": "x".repeat(pad) });
        if let Some(id) = call {
            payload["call_id"] = serde_json::json!(id);
        }
        StoredRow {
            sequence: seq,
            run: RunId::new(Uuid::from_u128(1), Uuid::from_u128(run)),
            row: SessionRow { kind: kind.to_string(), payload },
        }
    }

    /// Rows with `sequence` 0.., from `(run, kind, call_id)`.
    fn rows(spec: &[(u128, &str, Option<&str>)]) -> Vec<StoredRow> {
        spec.iter().enumerate().map(|(i, (r, k, c))| row(i as i64, *r, k, *c, 0)).collect()
    }

    /// Two plain rows in each of the runs 1..=n.
    fn plain(n: u128) -> Vec<StoredRow> {
        let spec: Vec<_> = (1..=n).flat_map(|r| [(r, "user", None), (r, "assistant", None)]).collect();
        rows(&spec)
    }

    const BIG_T: u32 = 1_000_000;

    #[test]
    fn the_last_two_runs_stay_verbatim() {
        let cut = plan_cut(None, &plain(4), 2, BIG_T, 0, 10).unwrap();
        assert_eq!(cut.covers_through, 3);
        assert_eq!(cut.original_count, 4);
        assert_eq!(cut.kept_runs, 2);
    }

    #[test]
    fn verbatim_zero_summarizes_everything() {
        let cut = plan_cut(None, &plain(3), 0, BIG_T, 0, 10).unwrap();
        assert_eq!(cut.covers_through, 5);
        assert_eq!(cut.original_count, 6);
        assert_eq!(cut.kept_runs, 0);
        assert_eq!(cut.tail_tokens, 0);
    }

    #[test]
    fn an_open_call_moves_the_cut_before_its_run() {
        let r = rows(&[
            (1, "user", None),
            (2, "tool_called", Some("c1")),
            (2, "assistant", None),
            (3, "tool_returned", Some("c1")),
            (3, "assistant", None),
            (4, "user", None),
        ]);
        let cut = plan_cut(None, &r, 2, BIG_T, 0, 10).unwrap();
        assert_eq!(cut.covers_through, 0);
        assert_eq!(cut.original_count, 1);
        assert_eq!(cut.kept_runs, 3);
    }

    #[test]
    fn a_deferred_call_also_counts() {
        let r = rows(&[(1, "user", None), (2, "tool_deferred", Some("c1")), (3, "tool_returned", Some("c1")), (4, "user", None)]);
        let cut = plan_cut(None, &r, 2, BIG_T, 0, 10).unwrap();
        assert_eq!(cut.kept_runs, 3);
    }

    #[test]
    fn a_missing_result_also_moves_the_cut() {
        let r = rows(&[(1, "user", None), (2, "tool_called", Some("c1")), (3, "user", None), (4, "user", None)]);
        let cut = plan_cut(None, &r, 2, BIG_T, 0, 10).unwrap();
        assert_eq!(cut.covers_through, 0);
        assert_eq!(cut.kept_runs, 3);
    }

    #[test]
    fn the_tail_shrinks_to_half_the_threshold() {
        // Runs 1..=4, each with one row of about 1000 chars (250 tokens).
        let r: Vec<_> = (1..=4).map(|i| row(i as i64 - 1, i, "user", None, 1000)).collect();
        // t 1000: half is 500. Two kept runs are 502 tokens (over), one kept run is 251.
        let cut = plan_cut(None, &r, 2, 1000, 0, 10).unwrap();
        assert_eq!(cut.kept_runs, 1);
        assert_eq!(cut.covers_through, 2);
        assert!(cut.tail_tokens <= 500);
    }

    #[test]
    fn the_shrink_reapplies_the_tool_pair_rule() {
        // Run 3 holds the call. Run 4 holds the result and is big. Shrinking to run 4 only
        // would split the pair, so the cut returns before run 3.
        let mut r = rows(&[(1, "user", None), (2, "user", None), (3, "tool_called", Some("c1")), (4, "tool_returned", Some("c1"))]);
        r[3] = row(3, 4, "tool_returned", Some("c1"), 4000);
        let cut = plan_cut(None, &r, 2, 1000, 0, 10);
        // The kept tail (runs 3 and 4) is over the half threshold, so the shrink stops at this cut.
        // The tail is then over the threshold too.
        assert_eq!(cut, Err(Ineffective::StillOverThreshold));
        let small = rows(&[(1, "user", None), (2, "user", None), (3, "tool_called", Some("c1")), (4, "tool_returned", Some("c1"))]);
        let cut = plan_cut(None, &small, 1, BIG_T, 0, 10).unwrap();
        assert_eq!(cut.kept_runs, 2);
        assert_eq!(cut.covers_through, 1);
    }

    #[test]
    fn nothing_before_the_cut_is_ineffective() {
        assert_eq!(plan_cut(None, &plain(2), 2, BIG_T, 0, 10), Err(Ineffective::NothingToSummarize));
        assert_eq!(plan_cut(None, &[], 2, BIG_T, 0, 10), Err(Ineffective::NothingToSummarize));
    }

    #[test]
    fn only_the_earlier_summary_before_the_cut_is_ineffective() {
        let s = row(-1, 0, "compacted", None, 0);
        assert_eq!(plan_cut(Some(&s), &plain(2), 2, BIG_T, 0, 10), Err(Ineffective::NothingToSummarize));
    }

    #[test]
    fn a_big_tail_is_still_over_the_threshold() {
        // One kept run of 1 row, about 10 tokens. 100 + 50 + tail >= 150.
        let r = rows(&[(1, "user", None), (2, "user", None)]);
        let tail = estimate_tokens(&r[1..]);
        assert!(tail > 0);
        assert_eq!(plan_cut(None, &r, 1, 150, 100, 50), Err(Ineffective::StillOverThreshold));
        // One token of room less than the sum is the boundary: sum == t is over, sum < t is fine.
        let t = u32::try_from(100 + 50 + tail).unwrap();
        assert_eq!(plan_cut(None, &r, 1, t, 100, 50), Err(Ineffective::StillOverThreshold));
        assert!(plan_cut(None, &r, 1, t + 1, 100, 50).is_ok());
    }

    #[test]
    fn the_earlier_summary_counts_in_original_count() {
        let s = row(-1, 0, "compacted", None, 0);
        let cut = plan_cut(Some(&s), &plain(4), 2, BIG_T, 0, 10).unwrap();
        assert_eq!(cut.original_count, 5);
    }

    #[test]
    fn estimate_tokens_is_chars_over_four_rounded_up() {
        let mut r = row(0, 1, "user", None, 0);
        r.row.payload = serde_json::json!("abc"); // JSON text: "abc" with quotes, 5 chars
        assert_eq!(estimate_tokens(std::slice::from_ref(&r)), 2);
        r.row.payload = serde_json::json!("abcd"); // 6 chars
        assert_eq!(estimate_tokens(std::slice::from_ref(&r)), 2);
        r.row.payload = serde_json::json!("abcdef"); // 8 chars
        assert_eq!(estimate_tokens(std::slice::from_ref(&r)), 2);
        r.row.payload = serde_json::json!("abcdefg"); // 9 chars
        assert_eq!(estimate_tokens(std::slice::from_ref(&r)), 3);
        assert_eq!(estimate_tokens(&[]), 0);
        // Multi-byte characters count once: "éééé" is 6 chars with quotes (2 tokens) and 10 bytes (3 tokens).
        r.row.payload = serde_json::json!("éééé");
        assert_eq!(estimate_tokens(std::slice::from_ref(&r)), 2);
        r.row.payload = serde_json::json!("日本語日本語日本語日本語");
        assert_eq!(estimate_tokens(std::slice::from_ref(&r)), 4);
    }

    fn arb_rows() -> impl Strategy<Value = Vec<StoredRow>> {
        // A run holds 1..4 rows. A row is a plain row, a call or a result with a call id of 0..4.
        let one = (0u8..4, 0u8..4, 0usize..400);
        proptest::collection::vec(proptest::collection::vec(one, 1..4), 0..8).prop_map(|runs| {
            let mut out = Vec::new();
            for (ri, run) in runs.iter().enumerate() {
                for (kind, id, pad) in run {
                    let (kind, call) = match kind {
                        0 => ("user", None),
                        1 => ("tool_called", Some(format!("c{id}"))),
                        2 => ("tool_deferred", Some(format!("c{id}"))),
                        _ => ("tool_returned", Some(format!("c{id}"))),
                    };
                    out.push(row(out.len() as i64, ri as u128 + 1, kind, call.as_deref(), *pad));
                }
            }
            out
        })
    }

    fn before_cut(r: &[StoredRow], cut: &Cut) -> usize {
        r.iter().take_while(|x| x.sequence <= cut.covers_through).count()
    }

    proptest! {
        #[test]
        fn prop_the_cut_never_splits_a_tool_pair(r in arb_rows(), v in 0u32..10, t in 100u32..5000) {
            if let Ok(cut) = plan_cut(None, &r, v, t, 0, 1) {
                let b = before_cut(&r, &cut);
                for x in &r[..b] {
                    if x.row.kind == "tool_called" {
                        let id = call_id(x).unwrap();
                        prop_assert!(r[..b].iter().any(|y| y.row.kind == "tool_returned" && call_id(y) == Some(id)));
                    }
                }
            }
        }

        #[test]
        fn prop_the_cut_is_on_a_run_boundary(r in arb_rows(), v in 0u32..10, t in 100u32..5000) {
            if let Ok(cut) = plan_cut(None, &r, v, t, 0, 1) {
                let b = before_cut(&r, &cut);
                prop_assert!(b > 0);
                prop_assert!(b == r.len() || r[b - 1].run != r[b].run);
            }
        }

        #[test]
        fn prop_kept_runs_never_exceed_the_number_of_runs(r in arb_rows(), v in 0u32..10, t in 100u32..5000) {
            if let Ok(cut) = plan_cut(None, &r, v, t, 0, 1) {
                let starts = run_starts(&r);
                prop_assert!(cut.kept_runs as usize <= starts.len());
                let b = before_cut(&r, &cut);
                prop_assert_eq!(cut.kept_runs as usize, starts.iter().filter(|&&s| s >= b).count());
                prop_assert_eq!(cut.original_count as usize, before_cut(&r, &cut));
            }
        }
    }
}
