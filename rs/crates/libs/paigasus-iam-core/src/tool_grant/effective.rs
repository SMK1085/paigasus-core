// SPDX-License-Identifier: Apache-2.0

//! The effective tool set of a subject (SMA-917): the intersection of the grants along its chain,
//! limited to the catalog. Pure code, no I/O.

use std::collections::BTreeSet;

use super::SubjectKind;

/// One level of a subject's chain. `names` is `None` when the level has no grant row, which
/// means the level inherits from the level above it.
#[derive(Debug, Clone, Copy)]
pub struct ChainLink<'a> {
    pub kind: SubjectKind,
    pub names: Option<&'a BTreeSet<String>>,
}

/// The intersection of every grant in the chain, limited to `catalog`. An empty chain or an
/// all-`None` chain gives the catalog.
pub fn effective_tools(chain: &[ChainLink<'_>], catalog: &BTreeSet<String>) -> BTreeSet<String> {
    catalog
        .iter()
        .filter(|name| chain.iter().all(|link| link.names.is_none_or(|names| names.contains(*name))))
        .cloned()
        .collect()
}

/// The nearest link that has a grant and does not hold `name`. `None` when no link blocks it.
pub fn blocked_by(name: &str, chain: &[ChainLink<'_>]) -> Option<SubjectKind> {
    chain.iter().find(|link| link.names.is_some_and(|names| !names.contains(name))).map(|link| link.kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| (*s).to_string()).collect()
    }

    fn catalog(names: &[&str]) -> BTreeSet<String> {
        set(names)
    }

    #[test]
    fn no_grant_in_the_chain_allows_the_whole_catalog() {
        let cat = catalog(&["a", "b", "c"]);
        let chain = [
            ChainLink { kind: SubjectKind::Key, names: None },
            ChainLink {
                kind: SubjectKind::Project,
                names: None,
            },
        ];
        assert_eq!(effective_tools(&chain, &cat), cat);
        assert_eq!(effective_tools(&[], &cat), cat);
    }

    #[test]
    fn the_effective_set_is_the_intersection() {
        let key = set(&["a", "b"]);
        let project = set(&["b", "c"]);
        let cat = catalog(&["a", "b", "c", "d"]);
        let chain = [
            ChainLink {
                kind: SubjectKind::Key,
                names: Some(&key),
            },
            ChainLink {
                kind: SubjectKind::Project,
                names: Some(&project),
            },
            ChainLink { kind: SubjectKind::Team, names: None },
        ];
        assert_eq!(effective_tools(&chain, &cat), set(&["b"]));
    }

    #[test]
    fn an_empty_grant_blocks_everything() {
        let empty = BTreeSet::new();
        let cat = catalog(&["a", "b"]);
        let chain = [ChainLink {
            kind: SubjectKind::Team,
            names: Some(&empty),
        }];
        assert!(effective_tools(&chain, &cat).is_empty());
    }

    #[test]
    fn a_name_out_of_the_catalog_is_never_effective() {
        let grant = set(&["a", "z"]);
        let cat = catalog(&["a"]);
        let chain = [ChainLink {
            kind: SubjectKind::Team,
            names: Some(&grant),
        }];
        assert_eq!(effective_tools(&chain, &cat), set(&["a"]));
    }

    #[test]
    fn blocked_by_names_the_nearest_blocking_level() {
        let project = set(&["a"]);
        let team = set(&["b"]);
        let chain = [
            ChainLink {
                kind: SubjectKind::Project,
                names: Some(&project),
            },
            ChainLink {
                kind: SubjectKind::Team,
                names: Some(&team),
            },
        ];
        assert_eq!(blocked_by("b", &chain), Some(SubjectKind::Project));
        assert_eq!(blocked_by("a", &chain), Some(SubjectKind::Team));
    }

    #[test]
    fn blocked_by_is_none_when_a_level_without_a_grant_is_skipped() {
        let team = set(&["a"]);
        let chain = [
            ChainLink {
                kind: SubjectKind::Project,
                names: None,
            },
            ChainLink {
                kind: SubjectKind::Team,
                names: Some(&team),
            },
        ];
        assert_eq!(blocked_by("a", &chain), None);
    }
}
