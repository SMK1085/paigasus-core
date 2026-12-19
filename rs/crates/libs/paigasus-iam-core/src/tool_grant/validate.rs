// SPDX-License-Identifier: Apache-2.0

//! The save validator of a tool grant (SMA-917). Pure code, no I/O.

use std::collections::BTreeSet;

/// One reason a save of a tool grant is refused. Each list is sorted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrantViolation {
    /// Added names that are not in the catalog.
    UnknownTools(Vec<String>),
    /// Added catalog names that the parent's effective set does not hold.
    ExceedsParent(Vec<String>),
    /// The new grant holds more names than the limit.
    TooManyNames { count: usize, limit: usize },
}

/// Checks a save of a tool grant. `added` is `new - stored`, or `new - parent_effective` for a
/// new grant. An added name out of the catalog is `UnknownTools` only. An added catalog name out
/// of `parent_effective` is `ExceedsParent`. Empty result means the save is valid.
pub fn validate_grant(new: &BTreeSet<String>, stored: Option<&BTreeSet<String>>, parent_effective: &BTreeSet<String>, catalog: &BTreeSet<String>, max_names: usize) -> Vec<GrantViolation> {
    let added: Vec<&String> = match stored {
        Some(old) => new.difference(old).collect(),
        None => new.difference(parent_effective).collect(),
    };
    let unknown: Vec<String> = added.iter().filter(|n| !catalog.contains(**n)).map(|n| (*n).clone()).collect();
    let exceeds: Vec<String> = added.iter().filter(|n| catalog.contains(**n) && !parent_effective.contains(**n)).map(|n| (*n).clone()).collect();

    let mut out = Vec::new();
    if !unknown.is_empty() {
        out.push(GrantViolation::UnknownTools(unknown));
    }
    if !exceeds.is_empty() {
        out.push(GrantViolation::ExceedsParent(exceeds));
    }
    if new.len() > max_names {
        out.push(GrantViolation::TooManyNames { count: new.len(), limit: max_names });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| (*s).to_string()).collect()
    }

    const NO_LIMIT: usize = usize::MAX;

    #[test]
    fn adding_a_name_the_parent_blocks_is_rejected() {
        let v = validate_grant(&set(&["a", "b"]), Some(&set(&["a"])), &set(&["a"]), &set(&["a", "b"]), NO_LIMIT);
        assert_eq!(v, vec![GrantViolation::ExceedsParent(vec!["b".into()])]);
    }

    #[test]
    fn adding_an_unknown_name_is_rejected() {
        let v = validate_grant(&set(&["a", "x"]), Some(&set(&["a"])), &set(&["a"]), &set(&["a"]), NO_LIMIT);
        assert_eq!(v, vec![GrantViolation::UnknownTools(vec!["x".into()])]);
    }

    #[test]
    fn removing_names_is_accepted() {
        let v = validate_grant(&set(&["a"]), Some(&set(&["a", "b"])), &set(&["a"]), &set(&["a", "b"]), NO_LIMIT);
        assert_eq!(v, vec![]);
    }

    #[test]
    fn a_stored_name_blocked_above_does_not_reject() {
        let v = validate_grant(&set(&["a", "b"]), Some(&set(&["a", "b"])), &set(&["a"]), &set(&["a", "b"]), NO_LIMIT);
        assert_eq!(v, vec![]);
    }

    #[test]
    fn a_stored_name_out_of_the_catalog_does_not_reject() {
        let v = validate_grant(&set(&["a", "z"]), Some(&set(&["a", "z"])), &set(&["a"]), &set(&["a"]), NO_LIMIT);
        assert_eq!(v, vec![]);
    }

    #[test]
    fn a_new_grant_that_only_removes_is_accepted() {
        let v = validate_grant(&set(&["a"]), None, &set(&["a", "b"]), &set(&["a", "b"]), NO_LIMIT);
        assert_eq!(v, vec![]);
    }

    #[test]
    fn too_many_names_is_rejected() {
        let v = validate_grant(&set(&["a", "b"]), None, &set(&["a", "b"]), &set(&["a", "b"]), 1);
        assert!(v.contains(&GrantViolation::TooManyNames { count: 2, limit: 1 }));
    }
}
