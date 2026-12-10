// SPDX-License-Identifier: Apache-2.0

//! The vendored Public Suffix List (ICANN and PRIVATE sections).
//!
//! Rules are converted to ASCII (punycode) once, so a lookup with an `xn--` name matches the
//! rule that the list writes in Unicode. See `psl/README.md` for the source and the refresh steps.

use std::collections::HashSet;
use std::sync::LazyLock;

const LIST: &str = include_str!("psl/public_suffix_list.dat");

struct Rules {
    /// Plain rules, for example `com` and `co.uk`.
    plain: HashSet<String>,
    /// The parent of each `*.parent` rule.
    wildcard_parents: HashSet<String>,
    /// Each `!name` exception rule, without the `!`.
    exceptions: HashSet<String>,
    /// Every proper suffix (at a label boundary) of every rule name.
    below: HashSet<String>,
}

enum Kind {
    Plain,
    Wildcard,
    Exception,
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    let mut rules = Rules {
        plain: HashSet::new(),
        wildcard_parents: HashSet::new(),
        exceptions: HashSet::new(),
        below: HashSet::new(),
    };
    for line in LIST.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        let rule = line.split_whitespace().next().unwrap_or_default();
        let (kind, name) = if let Some(rest) = rule.strip_prefix('!') {
            (Kind::Exception, rest)
        } else if let Some(rest) = rule.strip_prefix("*.") {
            (Kind::Wildcard, rest)
        } else {
            (Kind::Plain, rule)
        };
        let Ok(name) = idna::domain_to_ascii(name) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        // For the rule `a.b.c`, a rule exists below `b.c` and below `c`.
        let mut rest = name.as_str();
        while let Some((_, tail)) = rest.split_once('.') {
            rules.below.insert(tail.to_owned());
            rest = tail;
        }
        match kind {
            Kind::Plain => rules.plain.insert(name),
            Kind::Wildcard => rules.wildcard_parents.insert(name),
            Kind::Exception => rules.exceptions.insert(name),
        };
    }
    rules
});

/// True when the PSL algorithm gives `name` itself as the public suffix.
///
/// A name with one label is always a suffix: this is the implicit `*` rule of the algorithm.
pub(crate) fn is_public_suffix(name: &str) -> bool {
    let Some((_, parent)) = name.split_once('.') else {
        return true;
    };
    if RULES.plain.contains(name) {
        return true;
    }
    RULES.wildcard_parents.contains(parent) && !RULES.exceptions.contains(name)
}

/// True when any rule of the PSL, without `*.` or `!`, lies below `base`.
pub(crate) fn has_rule_below(base: &str) -> bool {
    // A `*.base` rule matches every name one label below `base`, so it is a rule below `base`.
    RULES.below.contains(base) || RULES.wildcard_parents.contains(base)
}
