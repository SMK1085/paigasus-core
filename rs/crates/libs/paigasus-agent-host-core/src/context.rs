// SPDX-License-Identifier: Apache-2.0

//! The per-agent context policy: prompt caching, the overhead budget and compaction.

/// The default overhead budget in tokens.
pub const OVERHEAD_BUDGET_TOKENS_DEFAULT: u32 = 16_000;
/// The smallest overhead budget that a policy accepts.
pub const OVERHEAD_BUDGET_TOKENS_MIN: u32 = 1;
/// The largest overhead budget that a policy accepts.
pub const OVERHEAD_BUDGET_TOKENS_MAX: u32 = 200_000;

/// The default number of recent runs that compaction keeps verbatim.
pub const VERBATIM_RUNS_DEFAULT: u32 = 2;
/// The largest number of verbatim runs that a policy accepts.
pub const VERBATIM_RUNS_MAX: u32 = 10;
/// The default size limit of a compaction summary in tokens.
pub const SUMMARY_MAX_TOKENS_DEFAULT: u32 = 4096;
/// The smallest summary size limit that a policy accepts.
pub const SUMMARY_MAX_TOKENS_MIN: u32 = 256;

/// How long the provider keeps a cached prompt prefix.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PromptCache {
    /// No cache hint.
    Off,
    /// A cache lifetime of five minutes.
    #[default]
    FiveMinutes,
    /// A cache lifetime of one hour.
    OneHour,
}

impl PromptCache {
    /// Every value, in column order.
    pub const ALL: [PromptCache; 3] = [PromptCache::Off, PromptCache::FiveMinutes, PromptCache::OneHour];

    /// The text of the value: `off`, `5m` or `1h`. These are the column values.
    pub fn as_str(self) -> &'static str {
        match self {
            PromptCache::Off => "off",
            PromptCache::FiveMinutes => "5m",
            PromptCache::OneHour => "1h",
        }
    }

    /// The inverse of [`PromptCache::as_str`]. The match is exact.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == text)
    }
}

/// What the host does when the context of a thread reaches the threshold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Compaction {
    /// Replace the old history with a summary.
    #[default]
    Summarize,
    /// Close the thread. The memory carries over.
    Rotate,
    /// Do nothing.
    Off,
}

impl Compaction {
    /// Every value, in column order.
    pub const ALL: [Compaction; 3] = [Compaction::Summarize, Compaction::Rotate, Compaction::Off];

    /// The text of the value: `summarize`, `rotate` or `off`. These are the column values and the metric labels.
    pub fn as_str(self) -> &'static str {
        match self {
            Compaction::Summarize => "summarize",
            Compaction::Rotate => "rotate",
            Compaction::Off => "off",
        }
    }

    /// The inverse of [`Compaction::as_str`]. The match is exact.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == text)
    }
}

/// The context policy of an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextPolicy {
    /// The prompt cache setting.
    pub prompt_cache: PromptCache,
    /// The token budget for the instructions, the tools and the memory text of the run start.
    pub overhead_budget_tokens: u32,
    /// What the host does at the threshold.
    pub compaction: Compaction,
    /// The context size that starts a compaction. `None` means three fifths of the input room.
    pub compact_at_tokens: Option<u32>,
    /// The number of recent runs that compaction keeps verbatim.
    pub verbatim_runs: u32,
    /// The size limit of a summary in tokens.
    pub summary_max_tokens: u32,
}

impl Default for ContextPolicy {
    fn default() -> Self {
        Self {
            prompt_cache: PromptCache::default(),
            overhead_budget_tokens: OVERHEAD_BUDGET_TOKENS_DEFAULT,
            compaction: Compaction::default(),
            compact_at_tokens: None,
            verbatim_runs: VERBATIM_RUNS_DEFAULT,
            summary_max_tokens: SUMMARY_MAX_TOKENS_DEFAULT,
        }
    }
}

impl ContextPolicy {
    /// Check the field rules. `Err` holds the name of the field that breaks a rule.
    pub fn validate(&self, limits: Option<ModelLimits>) -> Result<(), &'static str> {
        let n = self.overhead_budget_tokens;
        if !(OVERHEAD_BUDGET_TOKENS_MIN..=OVERHEAD_BUDGET_TOKENS_MAX).contains(&n) {
            return Err("overhead_budget_tokens");
        }
        if let Some(l) = limits
            && n >= l.input_room()
        {
            return Err("overhead_budget_tokens");
        }
        if self.verbatim_runs > VERBATIM_RUNS_MAX {
            return Err("verbatim_runs");
        }
        // The model bound applies only to `summarize`, because only `summarize` makes a summary call.
        // m0008 gives an existing agent 4096. On a model with a smaller output, `off` and `rotate`
        // must still pass, so that an operator can update the agent.
        let summarizes = self.compaction == Compaction::Summarize;
        if self.summary_max_tokens < SUMMARY_MAX_TOKENS_MIN || (summarizes && limits.is_some_and(|l| self.summary_max_tokens > l.max_output_tokens)) {
            return Err("summary_max_tokens");
        }
        if self.compact_at_tokens == Some(0) {
            return Err("compact_at_tokens");
        }
        if self.compaction != Compaction::Off {
            let floor = u64::from(n) + u64::from(self.summary_max_tokens);
            match limits {
                Some(l) => {
                    let t = self.threshold(l);
                    if u64::from(t) <= floor || t > l.input_room() {
                        return Err("compact_at_tokens");
                    }
                }
                None => {
                    if let Some(t) = self.compact_at_tokens
                        && u64::from(t) <= floor
                    {
                        return Err("compact_at_tokens");
                    }
                }
            }
        }
        Ok(())
    }

    /// The set `compact_at_tokens`, or three fifths of the input room when it is empty. No clamp.
    pub fn threshold(&self, limits: ModelLimits) -> u32 {
        self.compact_at_tokens.unwrap_or_else(|| {
            // Three fifths of a `u32` fits in a `u32`.
            u32::try_from(u64::from(limits.input_room()) * 3 / 5).unwrap_or(u32::MAX)
        })
    }

    /// The threshold for a run: [`ContextPolicy::threshold`] clamped to the input room.
    /// The flag is `true` when the clamp changed the value.
    pub fn run_threshold(&self, limits: ModelLimits) -> (u32, bool) {
        let t = self.threshold(limits);
        let room = limits.input_room();
        (t.min(room), t > room)
    }
}

/// A write of a caller. `None` means that the field is absent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContextPolicyPatch {
    /// The prompt cache setting, when the caller sets it.
    pub prompt_cache: Option<PromptCache>,
    /// The overhead budget, when the caller sets it.
    pub overhead_budget_tokens: Option<u32>,
    /// The compaction mode, when the caller sets it.
    pub compaction: Option<Compaction>,
    /// The threshold. `None` is absent, `Some(None)` clears the value, `Some(Some(n))` sets it.
    pub compact_at_tokens: Option<Option<u32>>,
    /// The number of verbatim runs, when the caller sets it.
    pub verbatim_runs: Option<u32>,
    /// The summary size limit, when the caller sets it.
    pub summary_max_tokens: Option<u32>,
}

impl ContextPolicyPatch {
    /// Apply the patch to a base policy. An absent field keeps the value of the base.
    pub fn apply_to(&self, base: &ContextPolicy) -> ContextPolicy {
        ContextPolicy {
            prompt_cache: self.prompt_cache.unwrap_or(base.prompt_cache),
            overhead_budget_tokens: self.overhead_budget_tokens.unwrap_or(base.overhead_budget_tokens),
            compaction: self.compaction.unwrap_or(base.compaction),
            compact_at_tokens: self.compact_at_tokens.unwrap_or(base.compact_at_tokens),
            verbatim_runs: self.verbatim_runs.unwrap_or(base.verbatim_runs),
            summary_max_tokens: self.summary_max_tokens.unwrap_or(base.summary_max_tokens),
        }
    }
}

/// The token limits of a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelLimits {
    /// The largest output of the model.
    pub max_output_tokens: u32,
    /// The size of the context window.
    pub context_window_tokens: u32,
}

impl ModelLimits {
    /// The largest input that the model accepts: the window minus the output, saturating at 0.
    pub fn input_room(&self) -> u32 {
        self.context_window_tokens.saturating_sub(self.max_output_tokens)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_cache_texts_are_the_column_values() {
        let texts: Vec<_> = PromptCache::ALL.iter().map(|p| p.as_str()).collect();
        assert_eq!(texts, ["off", "5m", "1h"]);
        for p in PromptCache::ALL {
            assert_eq!(PromptCache::parse(p.as_str()), Some(p));
        }
        for bad in ["", "5M", "10m", " 5m", "on"] {
            assert_eq!(PromptCache::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_default_policy_is_5m_and_16000() {
        assert_eq!(
            ContextPolicy::default(),
            ContextPolicy {
                prompt_cache: PromptCache::FiveMinutes,
                overhead_budget_tokens: 16_000,
                ..ContextPolicy::default()
            }
        );
    }

    #[test]
    fn an_empty_patch_keeps_the_base_and_a_set_field_replaces_it() {
        let base = ContextPolicy {
            prompt_cache: PromptCache::OneHour,
            overhead_budget_tokens: 900,
            ..ContextPolicy::default()
        };
        assert_eq!(ContextPolicyPatch::default().apply_to(&base), base);
        let p = ContextPolicyPatch {
            prompt_cache: Some(PromptCache::Off),
            ..ContextPolicyPatch::default()
        };
        assert_eq!(
            p.apply_to(&base),
            ContextPolicy {
                prompt_cache: PromptCache::Off,
                overhead_budget_tokens: 900,
                ..base
            }
        );
        let p = ContextPolicyPatch {
            overhead_budget_tokens: Some(5),
            ..ContextPolicyPatch::default()
        };
        assert_eq!(
            p.apply_to(&base),
            ContextPolicy {
                prompt_cache: PromptCache::OneHour,
                overhead_budget_tokens: 5,
                ..base
            }
        );
    }

    #[test]
    fn the_budget_range_and_the_room_rule_hold() {
        // `Off` keeps the threshold rule out of this test: it checks the budget rule only.
        let with = |n| ContextPolicy {
            overhead_budget_tokens: n,
            compaction: Compaction::Off,
            ..ContextPolicy::default()
        };
        assert_eq!(with(0).validate(None), Err("overhead_budget_tokens"));
        assert_eq!(with(200_001).validate(None), Err("overhead_budget_tokens"));
        assert_eq!(with(1).validate(None), Ok(()));
        assert_eq!(with(200_000).validate(None), Ok(()));
        let limits = ModelLimits {
            max_output_tokens: 16_000,
            context_window_tokens: 200_000,
        };
        assert_eq!(limits.input_room(), 184_000);
        assert_eq!(with(183_999).validate(Some(limits)), Ok(()));
        assert_eq!(with(184_000).validate(Some(limits)), Err("overhead_budget_tokens"));
        let tiny = ModelLimits {
            max_output_tokens: 10,
            context_window_tokens: 5,
        };
        assert_eq!(tiny.input_room(), 0, "saturates");
    }

    fn limits(max_output_tokens: u32, context_window_tokens: u32) -> ModelLimits {
        ModelLimits {
            max_output_tokens,
            context_window_tokens,
        }
    }

    #[test]
    fn compaction_texts_are_the_column_values() {
        let texts: Vec<_> = Compaction::ALL.iter().map(|c| c.as_str()).collect();
        assert_eq!(texts, ["summarize", "rotate", "off"]);
        for c in Compaction::ALL {
            assert_eq!(Compaction::parse(c.as_str()), Some(c));
        }
        for bad in ["", "Off", "none"] {
            assert_eq!(Compaction::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_default_policy_has_the_compaction_defaults() {
        let d = ContextPolicy::default();
        assert_eq!(d.compaction, Compaction::Summarize);
        assert_eq!(d.compact_at_tokens, None);
        assert_eq!(d.verbatim_runs, 2);
        assert_eq!(d.summary_max_tokens, 4096);
        assert_eq!(d.prompt_cache, PromptCache::FiveMinutes);
        assert_eq!(d.overhead_budget_tokens, 16_000);
    }

    #[test]
    fn the_threshold_is_three_fifths_of_the_room_or_the_set_value() {
        let l = limits(16_000, 200_000);
        assert_eq!(ContextPolicy::default().threshold(l), 110_400);
        let set = ContextPolicy {
            compact_at_tokens: Some(50_000),
            ..ContextPolicy::default()
        };
        assert_eq!(set.threshold(l), 50_000);
    }

    #[test]
    fn run_threshold_clamps_to_the_room() {
        let l = limits(16_000, 200_000);
        let with = |t| ContextPolicy {
            compact_at_tokens: t,
            ..ContextPolicy::default()
        };
        assert_eq!(with(Some(190_000)).run_threshold(l), (184_000, true));
        assert_eq!(with(Some(50_000)).run_threshold(l), (50_000, false));
        assert_eq!(with(None).run_threshold(l), (110_400, false));
    }

    #[test]
    fn a_patch_can_keep_clear_or_set_compact_at_tokens() {
        let base = ContextPolicy {
            compact_at_tokens: Some(9000),
            ..ContextPolicy::default()
        };
        let patch = |c| ContextPolicyPatch {
            compact_at_tokens: c,
            ..ContextPolicyPatch::default()
        };
        assert_eq!(patch(None).apply_to(&base).compact_at_tokens, Some(9000));
        assert_eq!(patch(Some(None)).apply_to(&base).compact_at_tokens, None);
        assert_eq!(patch(Some(Some(7000))).apply_to(&base).compact_at_tokens, Some(7000));
    }

    #[test]
    fn a_patch_sets_the_other_compaction_fields() {
        let p = ContextPolicyPatch {
            compaction: Some(Compaction::Rotate),
            verbatim_runs: Some(5),
            summary_max_tokens: Some(300),
            ..ContextPolicyPatch::default()
        };
        let out = p.apply_to(&ContextPolicy::default());
        assert_eq!(out.compaction, Compaction::Rotate);
        assert_eq!(out.verbatim_runs, 5);
        assert_eq!(out.summary_max_tokens, 300);
    }

    #[test]
    fn verbatim_runs_range() {
        let with = |n| ContextPolicy {
            verbatim_runs: n,
            ..ContextPolicy::default()
        };
        assert_eq!(with(10).validate(None), Ok(()));
        assert_eq!(with(11).validate(None), Err("verbatim_runs"));
        assert_eq!(with(0).validate(None), Ok(()));
    }

    #[test]
    fn summary_max_tokens_range() {
        let with = |n| ContextPolicy {
            summary_max_tokens: n,
            ..ContextPolicy::default()
        };
        assert_eq!(with(255).validate(None), Err("summary_max_tokens"));
        assert_eq!(with(256).validate(None), Ok(()));
        let l = limits(4000, 200_000);
        assert_eq!(with(4001).validate(Some(l)), Err("summary_max_tokens"));
        assert_eq!(with(4000).validate(Some(l)), Ok(()));
    }

    #[test]
    fn only_summarize_bounds_the_summary_size_by_the_model_output() {
        // A migrated agent: the m0008 default 4096 on a model with an output of 1000.
        let l = limits(1000, 44_096);
        let with = |compaction| ContextPolicy {
            compaction,
            overhead_budget_tokens: 1000,
            ..ContextPolicy::default()
        };
        assert_eq!(with(Compaction::Summarize).validate(Some(l)), Err("summary_max_tokens"));
        assert_eq!(with(Compaction::Off).validate(Some(l)), Ok(()));
        assert_eq!(with(Compaction::Rotate).validate(Some(l)), Ok(()));
        // The lower bound applies to every mode.
        for compaction in Compaction::ALL {
            let p = ContextPolicy {
                summary_max_tokens: 255,
                ..with(compaction)
            };
            assert_eq!(p.validate(Some(l)), Err("summary_max_tokens"), "{compaction:?}");
        }
    }

    #[test]
    fn the_threshold_rule_on_the_effective_threshold() {
        let l = limits(4096, 44_096);
        assert_eq!(l.input_room(), 40_000);
        let with = |t| ContextPolicy {
            overhead_budget_tokens: 1000,
            compact_at_tokens: t,
            ..ContextPolicy::default()
        };
        assert_eq!(with(None).threshold(l), 24_000);
        assert_eq!(with(None).validate(Some(l)), Ok(()));
        assert_eq!(with(Some(5096)).validate(Some(l)), Err("compact_at_tokens"));
        assert_eq!(with(Some(5097)).validate(Some(l)), Ok(()));
        assert_eq!(with(Some(40_000)).validate(Some(l)), Ok(()));
        assert_eq!(with(Some(40_001)).validate(Some(l)), Err("compact_at_tokens"));
    }

    #[test]
    fn the_default_threshold_must_also_hold_the_rule() {
        // Room 10000, so the default threshold is 6000.
        let l = limits(1000, 11_000);
        let p = ContextPolicy {
            overhead_budget_tokens: 3000,
            summary_max_tokens: 1000,
            ..ContextPolicy::default()
        };
        assert_eq!(p.threshold(l), 6000);
        assert_eq!(p.validate(Some(l)), Ok(()));
        let p = ContextPolicy { overhead_budget_tokens: 5000, ..p };
        assert_eq!(p.validate(Some(l)), Err("compact_at_tokens"));
    }

    #[test]
    fn the_default_policy_needs_a_room_of_33495_and_an_output_of_4096() {
        let with = |output, room| ContextPolicy::default().validate(Some(limits(output, output + room)));
        assert_eq!(with(4096, 33_495), Ok(()));
        assert_eq!(with(4096, 33_494), Err("compact_at_tokens"));
        assert_eq!(with(4095, 33_495), Err("summary_max_tokens"));
    }

    #[test]
    fn off_skips_the_threshold_rule() {
        let p = ContextPolicy {
            compaction: Compaction::Off,
            compact_at_tokens: Some(1),
            ..ContextPolicy::default()
        };
        assert_eq!(p.validate(None), Ok(()));
        assert_eq!(p.validate(Some(limits(4096, 44_096))), Ok(()));
    }

    #[test]
    fn off_still_requires_a_positive_compact_at_tokens() {
        for compaction in Compaction::ALL {
            let p = ContextPolicy {
                compaction,
                compact_at_tokens: Some(0),
                ..ContextPolicy::default()
            };
            assert_eq!(p.validate(None), Err("compact_at_tokens"), "{compaction:?}");
        }
    }

    #[test]
    fn without_limits_only_the_lower_bound_is_checked() {
        let with = |t| ContextPolicy {
            overhead_budget_tokens: 1000,
            compact_at_tokens: Some(t),
            ..ContextPolicy::default()
        };
        assert_eq!(with(5096).validate(None), Err("compact_at_tokens"));
        assert_eq!(with(999_999).validate(None), Ok(()));
    }
}
