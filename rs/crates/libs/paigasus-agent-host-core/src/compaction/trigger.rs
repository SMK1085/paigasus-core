// SPDX-License-Identifier: Apache-2.0

//! The trigger rule: what the host does with the context size of a thread.

use crate::context::{Compaction, ContextPolicy, ModelLimits};
use crate::run::ThreadGuard;

/// The number of failed compactions in a row after which the host rotates the thread.
pub const MAX_COMPACTION_FAILURES: u32 = 3;

/// The input of [`decide`].
pub struct TriggerInput<'a> {
    pub policy: &'a ContextPolicy,
    pub limits: Option<ModelLimits>,
    /// The context size in tokens that the last model call reported, when known.
    pub context_tokens: Option<u64>,
    pub guard: ThreadGuard,
}

/// How the host compacts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Summarize,
    Rotate,
}

/// The result of [`decide`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Nothing to do: off, no limits, no usage, below the threshold, busy thread.
    Skip,
    /// Below the threshold after a done compaction: clear the mark (D6).
    ClearMark,
    /// At or above the threshold but below the wait end after a compaction: count `ineffective` (D6).
    Wait,
    Compact {
        mode: Mode,
        threshold: u32,
        clamped: bool,
    },
}

/// Decide what to do. The rules apply in order.
#[must_use]
pub fn decide(input: &TriggerInput<'_>) -> Decision {
    let policy_mode = match input.policy.compaction {
        Compaction::Off => return Decision::Skip,
        Compaction::Summarize => Mode::Summarize,
        Compaction::Rotate => Mode::Rotate,
    };
    let (Some(limits), Some(context)) = (input.limits, input.context_tokens) else {
        return Decision::Skip;
    };
    let guard = input.guard;
    if guard.open_deferral || guard.closed {
        return Decision::Skip;
    }
    let (t, clamped) = input.policy.run_threshold(limits);
    let threshold = u64::from(t);
    if guard.failures >= MAX_COMPACTION_FAILURES && context >= threshold {
        return Decision::Compact {
            mode: Mode::Rotate,
            threshold: t,
            clamped,
        };
    }
    if let Some(c) = guard.compacted_at_tokens {
        if context < threshold {
            return Decision::ClearMark;
        }
        if context < wait_end(c, t, limits) {
            return Decision::Wait;
        }
    }
    if context < threshold {
        return Decision::Skip;
    }
    Decision::Compact {
        mode: policy_mode,
        threshold: t,
        clamped,
    }
}

/// The context size at which the wait after a compaction ends (D6).
///
/// It is the lower of the mark plus one fifth of the threshold `t`, and the ceiling. The ceiling is
/// five sixths of the input room, but never below `t`. The mark is the size at the end of the run
/// that started the compaction, so it can be near the room. Without the ceiling, the wait can then
/// pass the room. `t` is the run threshold, so it is at most the room, and so is the result.
fn wait_end(c: u32, t: u32, limits: ModelLimits) -> u64 {
    let threshold = u64::from(t);
    let ceiling = (u64::from(limits.input_room()) * 5 / 6).max(threshold);
    (u64::from(c) + threshold / 5).min(ceiling)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(room: u32) -> Option<ModelLimits> {
        Some(ModelLimits {
            max_output_tokens: 1000,
            context_window_tokens: room + 1000,
        })
    }

    fn policy(compaction: Compaction, at: Option<u32>) -> ContextPolicy {
        ContextPolicy {
            compaction,
            compact_at_tokens: at,
            ..ContextPolicy::default()
        }
    }

    fn run(p: &ContextPolicy, l: Option<ModelLimits>, ctx: Option<u64>, guard: ThreadGuard) -> Decision {
        decide(&TriggerInput {
            policy: p,
            limits: l,
            context_tokens: ctx,
            guard,
        })
    }

    fn compact(mode: Mode, threshold: u32, clamped: bool) -> Decision {
        Decision::Compact { mode, threshold, clamped }
    }

    #[test]
    fn off_never_compacts() {
        let p = policy(Compaction::Off, None);
        assert_eq!(run(&p, limits(10_000), Some(1_000_000), ThreadGuard::default()), Decision::Skip);
    }

    #[test]
    fn no_limits_never_compacts() {
        let p = policy(Compaction::Summarize, None);
        assert_eq!(run(&p, None, Some(1_000_000), ThreadGuard::default()), Decision::Skip);
    }

    #[test]
    fn no_usage_never_compacts() {
        let p = policy(Compaction::Summarize, None);
        assert_eq!(run(&p, limits(10_000), None, ThreadGuard::default()), Decision::Skip);
    }

    #[test]
    fn below_the_threshold_skips_and_at_it_compacts() {
        let p = policy(Compaction::Summarize, None);
        let g = ThreadGuard::default();
        assert_eq!(run(&p, limits(10_000), Some(5999), g), Decision::Skip);
        assert_eq!(run(&p, limits(10_000), Some(6000), g), compact(Mode::Summarize, 6000, false));
    }

    #[test]
    fn rotate_policy_gives_rotate_mode() {
        let p = policy(Compaction::Rotate, None);
        assert_eq!(run(&p, limits(10_000), Some(6000), ThreadGuard::default()), compact(Mode::Rotate, 6000, false));
    }

    #[test]
    fn a_clamped_threshold_is_reported() {
        let p = policy(Compaction::Summarize, Some(12_000));
        let g = ThreadGuard::default();
        assert_eq!(run(&p, limits(10_000), Some(9999), g), Decision::Skip);
        assert_eq!(run(&p, limits(10_000), Some(10_000), g), compact(Mode::Summarize, 10_000, true));
    }

    #[test]
    fn an_open_deferral_or_a_closed_thread_skips() {
        let p = policy(Compaction::Summarize, None);
        for g in [
            ThreadGuard {
                open_deferral: true,
                ..ThreadGuard::default()
            },
            ThreadGuard {
                closed: true,
                ..ThreadGuard::default()
            },
            ThreadGuard {
                open_deferral: true,
                failures: 3,
                ..ThreadGuard::default()
            },
        ] {
            assert_eq!(run(&p, limits(10_000), Some(9000), g), Decision::Skip);
        }
    }

    #[test]
    fn a_mark_below_the_threshold_is_cleared() {
        let p = policy(Compaction::Summarize, None);
        let g = ThreadGuard {
            compacted_at_tokens: Some(7000),
            ..ThreadGuard::default()
        };
        assert_eq!(run(&p, limits(10_000), Some(5000), g), Decision::ClearMark);
    }

    #[test]
    fn a_mark_waits_for_the_twenty_percent_margin() {
        let p = policy(Compaction::Summarize, None);
        let g = ThreadGuard {
            compacted_at_tokens: Some(6500),
            ..ThreadGuard::default()
        };
        assert_eq!(run(&p, limits(10_000), Some(7699), g), Decision::Wait);
        assert_eq!(run(&p, limits(10_000), Some(7700), g), compact(Mode::Summarize, 6000, false));
    }

    #[test]
    fn three_failures_force_rotate() {
        let p = policy(Compaction::Summarize, None);
        let g = ThreadGuard {
            failures: 3,
            ..ThreadGuard::default()
        };
        assert_eq!(run(&p, limits(10_000), Some(6000), g), compact(Mode::Rotate, 6000, false));
        assert_eq!(run(&p, limits(10_000), Some(5999), g), Decision::Skip);
        let two = ThreadGuard {
            failures: 2,
            ..ThreadGuard::default()
        };
        assert_eq!(run(&p, limits(10_000), Some(6000), two), compact(Mode::Summarize, 6000, false));
    }

    #[test]
    fn three_failures_outrank_the_mark_margin() {
        let p = policy(Compaction::Summarize, None);
        let g = ThreadGuard {
            failures: 3,
            compacted_at_tokens: Some(6500),
            ..ThreadGuard::default()
        };
        // 7000 is in the Wait zone (below 7700) but at the threshold: rule 3 wins.
        assert_eq!(run(&p, limits(10_000), Some(7000), g), compact(Mode::Rotate, 6000, false));
        // Below the threshold the mark is cleared, as without failures.
        assert_eq!(run(&p, limits(10_000), Some(5000), g), Decision::ClearMark);
    }

    #[test]
    fn a_mark_near_the_room_waits_only_up_to_five_sixths_of_the_room() {
        // Room 10000: the ceiling is 8333. The mark plus one fifth of 6000 is 10700.
        let p = policy(Compaction::Summarize, None);
        let g = ThreadGuard {
            compacted_at_tokens: Some(9500),
            ..ThreadGuard::default()
        };
        assert_eq!(run(&p, limits(10_000), Some(8332), g), Decision::Wait);
        assert_eq!(run(&p, limits(10_000), Some(8333), g), compact(Mode::Summarize, 6000, false));
        assert_eq!(run(&p, limits(10_000), Some(9600), g), compact(Mode::Summarize, 6000, false));
    }

    #[test]
    fn a_mark_below_the_ceiling_keeps_the_twenty_percent_margin() {
        // 7000 + 1200 = 8200 is below the ceiling 8333, so the ceiling does not apply.
        let p = policy(Compaction::Summarize, None);
        let g = ThreadGuard {
            compacted_at_tokens: Some(7000),
            ..ThreadGuard::default()
        };
        assert_eq!(run(&p, limits(10_000), Some(8199), g), Decision::Wait);
        assert_eq!(run(&p, limits(10_000), Some(8200), g), compact(Mode::Summarize, 6000, false));
    }

    #[test]
    fn a_threshold_above_five_sixths_of_the_room_never_waits() {
        // The ceiling is the threshold 9000, so no context at or above the threshold waits.
        let p = policy(Compaction::Summarize, Some(9000));
        let g = ThreadGuard {
            compacted_at_tokens: Some(9200),
            ..ThreadGuard::default()
        };
        assert_eq!(run(&p, limits(10_000), Some(8999), g), Decision::ClearMark);
        assert_eq!(run(&p, limits(10_000), Some(9000), g), compact(Mode::Summarize, 9000, false));
        assert_eq!(run(&p, limits(10_000), Some(10_000), g), compact(Mode::Summarize, 9000, false));
    }

    #[test]
    fn every_wait_is_below_the_ceiling_and_the_room() {
        let mut waits = 0u32;
        for room in (1..=40).chain([997, 10_000]) {
            let step = (room / 40).max(1);
            let span = room + 3 * step;
            for t in (1..=span).step_by(step as usize) {
                let p = policy(Compaction::Summarize, Some(t));
                let (run_t, _) = p.run_threshold(limits(room).unwrap());
                let ceiling = (u64::from(room) * 5 / 6).max(u64::from(run_t));
                for c in (0..=span).step_by(step as usize) {
                    let g = ThreadGuard {
                        compacted_at_tokens: Some(c),
                        ..ThreadGuard::default()
                    };
                    for ctx in (0..=u64::from(span)).step_by(step as usize) {
                        if run(&p, limits(room), Some(ctx), g) == Decision::Wait {
                            waits += 1;
                            assert!(ctx < ceiling, "room {room} t {t} c {c} ctx {ctx}");
                            assert!(ceiling <= u64::from(room), "room {room} t {t}");
                            assert!(ctx < u64::from(c) + u64::from(run_t) / 5, "room {room} t {t} c {c} ctx {ctx}");
                        }
                    }
                }
            }
        }
        assert!(waits > 0, "the table holds no Wait");
    }

    #[test]
    fn a_mark_at_u32_max_does_not_overflow() {
        let p = policy(Compaction::Summarize, None);
        let g = ThreadGuard {
            compacted_at_tokens: Some(u32::MAX),
            ..ThreadGuard::default()
        };
        let l = ModelLimits {
            max_output_tokens: 0,
            context_window_tokens: u32::MAX,
        };
        let (t, _) = p.run_threshold(l);
        assert_eq!(run(&p, Some(l), Some(u64::from(u32::MAX)), g), compact(Mode::Summarize, t, false));
    }
}
