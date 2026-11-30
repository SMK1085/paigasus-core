// SPDX-License-Identifier: Apache-2.0

//! The prompt-cache hint of a model request, from the context policy of the agent.
//!
//! A hint has three breakpoints: the end of the system prompt (the tools and the instructions),
//! the end of the stored history, and the end of the last message (the new user turn). Anthropic
//! accepts at most four cache markers in one request.

use paigasus_agent_host_core::context::PromptCache;
use paigasus_helikon::core::{CacheBreakpoints, CacheHint, CacheTtl};

/// The cache hint of one request. `None` for `PromptCache::Off`. `history_len` is the number of
/// projected items of the stored history. `has_system` is true when the instructions are not
/// empty: Helikon then puts one `Item::System` before the history in `ModelRequest.messages`.
/// `after_message` is `Some(history_len - 1 + usize::from(has_system))`, or `None` for an empty history.
#[must_use]
pub fn cache_hint(policy: PromptCache, has_system: bool, history_len: usize) -> Option<CacheHint> {
    let ttl = match policy {
        PromptCache::Off => return None,
        PromptCache::FiveMinutes => CacheTtl::FiveMinutes,
        PromptCache::OneHour => CacheTtl::OneHour,
    };
    let breakpoints = CacheBreakpoints::none().with_system().with_last_message();
    let breakpoints = match history_len.checked_sub(1) {
        Some(last) => breakpoints.with_after_message(last + usize::from(has_system)),
        None => breakpoints,
    };
    Some(CacheHint::new(breakpoints, ttl))
}

#[cfg(test)]
mod tests {
    use paigasus_agent_host_core::context::PromptCache;
    use paigasus_helikon::core::{CacheBreakpoints, CacheHint, CacheTtl};

    use super::cache_hint;

    #[test]
    fn off_gives_no_hint() {
        assert!(cache_hint(PromptCache::Off, true, 5).is_none());
    }

    #[test]
    fn five_minutes_sets_three_breakpoints_after_the_system_item() {
        let h = cache_hint(PromptCache::FiveMinutes, true, 4).expect("a hint");
        assert_eq!((h.breakpoints.system, h.breakpoints.last_message, h.breakpoints.after_message), (true, true, Some(4)));
        assert_eq!(h.ttl, CacheTtl::FiveMinutes);
        let want = CacheHint::new(CacheBreakpoints::none().with_system().with_last_message().with_after_message(4), CacheTtl::FiveMinutes);
        assert_eq!(h, want);
    }

    #[test]
    fn one_hour_uses_the_one_hour_ttl() {
        assert_eq!(cache_hint(PromptCache::OneHour, true, 1).expect("a hint").ttl, CacheTtl::OneHour);
    }

    #[test]
    fn an_empty_history_has_no_after_message() {
        let h = cache_hint(PromptCache::FiveMinutes, true, 0).expect("a hint");
        assert_eq!(h.breakpoints.after_message, None);
        assert!(h.breakpoints.system && h.breakpoints.last_message);
    }

    #[test]
    fn no_system_item_moves_the_index_back_by_one() {
        assert_eq!(cache_hint(PromptCache::FiveMinutes, false, 4).expect("a hint").breakpoints.after_message, Some(3));
    }
}
