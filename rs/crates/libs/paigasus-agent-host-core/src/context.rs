// SPDX-License-Identifier: Apache-2.0

//! The per-agent context policy (SMA-791): prompt caching and the overhead budget.

/// The default overhead budget in tokens.
pub const OVERHEAD_BUDGET_TOKENS_DEFAULT: u32 = 16_000;
/// The smallest overhead budget that a policy accepts.
pub const OVERHEAD_BUDGET_TOKENS_MIN: u32 = 1;
/// The largest overhead budget that a policy accepts.
pub const OVERHEAD_BUDGET_TOKENS_MAX: u32 = 200_000;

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

/// The context policy of an agent. PR B adds the compaction fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextPolicy {
    /// The prompt cache setting.
    pub prompt_cache: PromptCache,
    /// The token budget for the tools and the instructions.
    pub overhead_budget_tokens: u32,
}

impl Default for ContextPolicy {
    fn default() -> Self {
        Self {
            prompt_cache: PromptCache::default(),
            overhead_budget_tokens: OVERHEAD_BUDGET_TOKENS_DEFAULT,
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
        Ok(())
    }
}

/// A write of a caller. `None` means that the field is absent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContextPolicyPatch {
    /// The prompt cache setting, when the caller sets it.
    pub prompt_cache: Option<PromptCache>,
    /// The overhead budget, when the caller sets it.
    pub overhead_budget_tokens: Option<u32>,
}

impl ContextPolicyPatch {
    /// Apply the patch to a base policy. An absent field keeps the value of the base.
    pub fn apply_to(&self, base: &ContextPolicy) -> ContextPolicy {
        ContextPolicy {
            prompt_cache: self.prompt_cache.unwrap_or(base.prompt_cache),
            overhead_budget_tokens: self.overhead_budget_tokens.unwrap_or(base.overhead_budget_tokens),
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
                overhead_budget_tokens: 16_000
            }
        );
    }

    #[test]
    fn an_empty_patch_keeps_the_base_and_a_set_field_replaces_it() {
        let base = ContextPolicy {
            prompt_cache: PromptCache::OneHour,
            overhead_budget_tokens: 900,
        };
        assert_eq!(ContextPolicyPatch::default().apply_to(&base), base);
        let p = ContextPolicyPatch {
            prompt_cache: Some(PromptCache::Off),
            overhead_budget_tokens: None,
        };
        assert_eq!(
            p.apply_to(&base),
            ContextPolicy {
                prompt_cache: PromptCache::Off,
                overhead_budget_tokens: 900
            }
        );
        let p = ContextPolicyPatch {
            prompt_cache: None,
            overhead_budget_tokens: Some(5),
        };
        assert_eq!(
            p.apply_to(&base),
            ContextPolicy {
                prompt_cache: PromptCache::OneHour,
                overhead_budget_tokens: 5
            }
        );
    }

    #[test]
    fn the_budget_range_and_the_room_rule_hold() {
        let with = |n| ContextPolicy {
            overhead_budget_tokens: n,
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
}
