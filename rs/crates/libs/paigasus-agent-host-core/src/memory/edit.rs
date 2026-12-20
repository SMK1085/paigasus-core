// SPDX-License-Identifier: Apache-2.0

//! One checked change to one memory file, built from a version that a client read. The operator
//! API of the host calls these functions. The memory tool does not: it works through the
//! workspace, with its own texts for the model.
//!
//! No variant of `EditError` and no text of it holds the path.

use std::fmt;

use super::{Expected, MemoryCaps, MemoryChange, MemoryChangeSet, MemoryCommitSet, MemoryPath, MemoryScope, MemoryVersion};
use crate::ports::MemoryStore;

/// The rule that a file change breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileRule {
    /// The path is not a valid file path.
    PathInvalid,
    /// The path is a directory: a file exists under it.
    PathIsDirectory,
    /// A directory of the path is a file.
    PathUnderFile,
    /// The content holds a NUL character.
    ContentNul,
}

impl FileRule {
    /// Every rule.
    pub const ALL: [Self; 4] = [Self::PathInvalid, Self::PathIsDirectory, Self::PathUnderFile, Self::ContentNul];

    /// The value of the rule in the contract.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PathInvalid => "path-invalid",
            Self::PathIsDirectory => "path-is-directory",
            Self::PathUnderFile => "path-under-file",
            Self::ContentNul => "content-nul",
        }
    }
}

/// A change that the core refuses. No variant and no text holds the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditError {
    /// The change breaks a file rule.
    Rule(FileRule),
    /// The content is larger than the file limit.
    FileTooLarge,
    /// The store failed while the check read it.
    Store,
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rule(rule) => write!(f, "memory file rule broken: {}", rule.as_str()),
            Self::FileTooLarge => f.write_str("memory file too large"),
            Self::Store => f.write_str("memory store failed"),
        }
    }
}

impl std::error::Error for EditError {}

/// Parse a file path. Any refusal is `PathInvalid`: the error holds no path text.
pub fn checked_path(path: &str) -> Result<MemoryPath, EditError> {
    MemoryPath::parse(path).map_err(|_| EditError::Rule(FileRule::PathInvalid))
}

/// Build the change set of one create (`Expected::Absent`) or one update (`Expected::Version`).
///
/// The checks run in this order: path, NUL, file size, directory rule. The first three read
/// nothing. The directory rule applies to a create only. An update has no directory rule and no
/// guard, so the owner can repair old data where a path is a file and a directory.
///
/// A create puts a guard on its own path. A file that lands under the path before the commit
/// gives a conflict. A store that checks a guard before the write only (S3, race 1 in
/// `memory_s3/mod.rs`) keeps that window. An ancestor that becomes a file after the check has no
/// guard, because a change set cannot express it. The memory tool has the same race. So a create of
/// `/a` and a create of `/a/b` at the same time can leave a file under a file. Both files stay. The
/// owner repairs it with a delete of one of them: a delete has no path rule. The runbook says this.
pub async fn checked_put(store: &dyn MemoryStore, scope: &MemoryScope, caps: &MemoryCaps, path: &str, content: String, expected: Expected) -> Result<MemoryCommitSet, EditError> {
    let path = checked_path(path)?;
    if content.contains('\0') {
        return Err(EditError::Rule(FileRule::ContentNul));
    }
    caps.check_file(&path, content.len() as u64).map_err(|_| EditError::FileTooLarge)?;
    let create = matches!(expected, Expected::Absent);
    if create {
        if !store.list(scope, &path.as_dir()).await.map_err(|_| EditError::Store)?.is_empty() {
            return Err(EditError::Rule(FileRule::PathIsDirectory));
        }
        for ancestor in path.file_ancestors() {
            if store.get(scope, &ancestor).await.map_err(|_| EditError::Store)?.is_some() {
                return Err(EditError::Rule(FileRule::PathUnderFile));
            }
        }
    }
    let mut changes = MemoryChangeSet::new();
    changes.record(MemoryChange::Put {
        path: path.clone(),
        content,
        expected,
    });
    let mut set = MemoryCommitSet::new(scope.clone(), changes);
    if create {
        set.guards.insert(path.as_dir());
    }
    Ok(set)
}

/// Build the change set of one delete. It reads nothing and has no guard.
pub fn checked_delete(scope: &MemoryScope, path: &str, expected: MemoryVersion) -> Result<MemoryCommitSet, EditError> {
    let path = checked_path(path)?;
    let mut changes = MemoryChangeSet::new();
    changes.record(MemoryChange::Delete { path, expected });
    Ok(MemoryCommitSet::new(scope.clone(), changes))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;

    use super::*;
    use crate::memory::conformance::fresh_scope;
    use crate::memory::fake::InMemoryMemoryStore;
    use crate::memory::{MemoryCommand, MemoryDir, MemoryWorkspace, execute};
    use crate::ports::{MemoryApplyError, MemoryEntry, MemoryFile, MemoryStore, MemoryStoreError, MemoryUsage};

    /// A store that counts the reads. A write goes to the fake.
    #[derive(Default)]
    struct Counting {
        inner: InMemoryMemoryStore,
        reads: AtomicUsize,
    }

    #[async_trait]
    impl MemoryStore for Counting {
        async fn get(&self, scope: &MemoryScope, path: &MemoryPath) -> Result<Option<MemoryFile>, MemoryStoreError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.inner.get(scope, path).await
        }
        async fn list(&self, scope: &MemoryScope, dir: &MemoryDir) -> Result<Vec<MemoryEntry>, MemoryStoreError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.inner.list(scope, dir).await
        }
        async fn usage(&self, scope: &MemoryScope) -> Result<MemoryUsage, MemoryStoreError> {
            self.inner.usage(scope).await
        }
        async fn apply(&self, set: &MemoryCommitSet, caps: &MemoryCaps) -> Result<(), MemoryApplyError> {
            self.inner.apply(set, caps).await
        }
        async fn delete_scope(&self, scope: &MemoryScope) -> Result<(), MemoryStoreError> {
            self.inner.delete_scope(scope).await
        }
    }

    fn p(raw: &str) -> MemoryPath {
        MemoryPath::parse(raw).unwrap()
    }

    async fn seed(store: &dyn MemoryStore, scope: &MemoryScope, files: &[&str]) {
        for f in files {
            let set = checked_put(store, scope, &MemoryCaps::default(), f, "x".to_string(), Expected::Absent).await.unwrap();
            store.apply(&set, &MemoryCaps::default()).await.unwrap();
        }
    }

    #[tokio::test]
    async fn the_checks_run_in_order_and_read_nothing_first() {
        let store = Counting::default();
        let scope = fresh_scope();
        let caps = MemoryCaps {
            max_file_bytes: 4,
            ..MemoryCaps::default()
        };
        // Each input breaks the rules of its step and every later step. The first rule wins.
        let big_nul = "a\0bcdef".to_string();
        let e = checked_put(&store, &scope, &caps, "no-slash", big_nul.clone(), Expected::Absent).await.unwrap_err();
        assert_eq!(e, EditError::Rule(FileRule::PathInvalid));
        let e = checked_put(&store, &scope, &caps, "/", "x".into(), Expected::Absent).await.unwrap_err();
        assert_eq!(e, EditError::Rule(FileRule::PathInvalid));
        let e = checked_put(&store, &scope, &caps, "/a", big_nul, Expected::Absent).await.unwrap_err();
        assert_eq!(e, EditError::Rule(FileRule::ContentNul));
        let e = checked_put(&store, &scope, &caps, "/a", "abcde".into(), Expected::Absent).await.unwrap_err();
        assert_eq!(e, EditError::FileTooLarge);
        // The same checks run for an update with a version, and they read nothing either.
        let version = || Expected::Version(MemoryVersion::new("1"));
        let e = checked_put(&store, &scope, &caps, "no-slash", "a\0bcdef".into(), version()).await.unwrap_err();
        assert_eq!(e, EditError::Rule(FileRule::PathInvalid));
        let e = checked_put(&store, &scope, &caps, "/a", "a\0bcdef".into(), version()).await.unwrap_err();
        assert_eq!(e, EditError::Rule(FileRule::ContentNul));
        let e = checked_put(&store, &scope, &caps, "/a", "abcde".into(), version()).await.unwrap_err();
        assert_eq!(e, EditError::FileTooLarge);
        assert_eq!(store.reads.load(Ordering::SeqCst), 0, "the first three checks read nothing");
        // The directory rule is the first check that reads.
        seed(&store.inner, &scope, &["/d/f"]).await;
        let e = checked_put(&store, &scope, &caps, "/d", "x".into(), Expected::Absent).await.unwrap_err();
        assert_eq!(e, EditError::Rule(FileRule::PathIsDirectory));
        assert!(store.reads.load(Ordering::SeqCst) > 0);
        // A refused path gives no read, and a delete never reads.
        let before = store.reads.load(Ordering::SeqCst);
        assert_eq!(checked_delete(&scope, "bad", MemoryVersion::new("1")).unwrap_err(), EditError::Rule(FileRule::PathInvalid));
        assert!(checked_delete(&scope, "/d/f", MemoryVersion::new("1")).is_ok());
        assert_eq!(store.reads.load(Ordering::SeqCst), before);
    }

    #[tokio::test]
    async fn a_file_at_the_limit_passes_and_one_byte_more_fails() {
        let store = InMemoryMemoryStore::default();
        let scope = fresh_scope();
        let caps = MemoryCaps {
            max_file_bytes: 8,
            ..MemoryCaps::default()
        };
        // "é" has two bytes and the emoji has four: 2 + 2 + 4 = 8 bytes in 3 characters.
        let at_limit = "éé\u{1F600}".to_string();
        assert_eq!(at_limit.len(), 8);
        assert!(checked_put(&store, &scope, &caps, "/a", at_limit, Expected::Absent).await.is_ok());
        let over = "éé\u{1F600}x".to_string();
        assert_eq!(over.len(), 9);
        assert_eq!(checked_put(&store, &scope, &caps, "/a", over, Expected::Absent).await.unwrap_err(), EditError::FileTooLarge);
        // Three characters of four bytes are over the limit although the count is small.
        assert_eq!(
            checked_put(&store, &scope, &caps, "/a", "\u{1F600}\u{1F600}\u{1F600}".into(), Expected::Absent).await.unwrap_err(),
            EditError::FileTooLarge
        );
    }

    #[tokio::test]
    async fn a_create_has_a_guard_on_its_own_path() {
        let store = InMemoryMemoryStore::default();
        let scope = fresh_scope();
        let set = checked_put(&store, &scope, &MemoryCaps::default(), "/notes/a.md", "x".into(), Expected::Absent).await.unwrap();
        assert_eq!(set.scope, scope);
        assert_eq!(set.changes.len(), 1);
        assert_eq!(set.guards.iter().map(MemoryDir::as_str).collect::<Vec<_>>(), vec!["/notes/a.md"]);
    }

    #[tokio::test]
    async fn an_update_has_no_guard() {
        let store = InMemoryMemoryStore::default();
        let scope = fresh_scope();
        // Old data: /a is a file and /a/b is a file. The owner must be able to repair it.
        let mut cs = crate::memory::MemoryChangeSet::new();
        for path in ["/a", "/a/b"] {
            cs.record(MemoryChange::Put {
                path: p(path),
                content: "x".into(),
                expected: Expected::Absent,
            });
        }
        store.apply(&MemoryCommitSet::new(scope.clone(), cs), &MemoryCaps::default()).await.unwrap();
        let v = store.get(&scope, &p("/a")).await.unwrap().unwrap().version;
        let set = checked_put(&store, &scope, &MemoryCaps::default(), "/a", "new".into(), Expected::Version(v.clone())).await.unwrap();
        assert!(set.guards.is_empty());
        store.apply(&set, &MemoryCaps::default()).await.unwrap();
        let vb = store.get(&scope, &p("/a/b")).await.unwrap().unwrap().version;
        let set = checked_delete(&scope, "/a/b", vb).unwrap();
        assert!(set.guards.is_empty());
        store.apply(&set, &MemoryCaps::default()).await.unwrap();
        assert_eq!(store.get(&scope, &p("/a")).await.unwrap().unwrap().content, "new");
    }

    #[tokio::test]
    async fn the_tool_and_the_operator_agree_on_the_directory_rule() {
        // (the files that exist, the path to create, both accept)
        let table: [(&[&str], &str, bool); 9] = [
            (&[], "/a", true),
            (&["/a/b"], "/a", false),
            (&["/a"], "/a/b", false),
            (&["/ab"], "/a", true),
            (&["/a"], "/ab", true),
            (&["/a/b/c"], "/a/b", false),
            (&["/a"], "/a/b/c", false),
            (&["/a/b"], "/a/c", true),
            (&["/x/y", "/x.md"], "/x/z", true),
        ];
        for (files, path, accept) in table {
            let store = Arc::new(InMemoryMemoryStore::default());
            let scope = fresh_scope();
            seed(store.as_ref(), &scope, files).await;
            let mut ws = MemoryWorkspace::new(store.clone(), scope.clone(), MemoryCaps::default());
            let tool = execute(
                &mut ws,
                MemoryCommand::Create {
                    path: format!("/memories{path}"),
                    file_text: "n".into(),
                },
            )
            .await;
            let operator = checked_put(store.as_ref(), &scope, &MemoryCaps::default(), path, "n".into(), Expected::Absent).await;
            assert_eq!(tool.is_ok(), accept, "tool: {files:?} + {path}");
            assert_eq!(operator.is_ok(), accept, "operator: {files:?} + {path}");
            if !accept {
                let rule = match operator.unwrap_err() {
                    EditError::Rule(r) => r,
                    other => panic!("{other:?}"),
                };
                assert!(matches!(rule, FileRule::PathIsDirectory | FileRule::PathUnderFile), "{files:?} + {path}");
            }
        }
        // The two rules have their own names.
        let store = InMemoryMemoryStore::default();
        let scope = fresh_scope();
        seed(&store, &scope, &["/a/b"]).await;
        let e = checked_put(&store, &scope, &MemoryCaps::default(), "/a", "n".into(), Expected::Absent).await.unwrap_err();
        assert_eq!(e, EditError::Rule(FileRule::PathIsDirectory));
        let store = InMemoryMemoryStore::default();
        seed(&store, &scope, &["/a"]).await;
        let e = checked_put(&store, &scope, &MemoryCaps::default(), "/a/b", "n".into(), Expected::Absent).await.unwrap_err();
        assert_eq!(e, EditError::Rule(FileRule::PathUnderFile));
    }

    #[test]
    fn the_rule_names_are_the_values_of_the_contract() {
        let names: Vec<_> = FileRule::ALL.iter().map(|r| r.as_str()).collect();
        assert_eq!(names, ["path-invalid", "path-is-directory", "path-under-file", "content-nul"]);
    }

    #[test]
    fn no_edit_error_text_holds_the_path() {
        let secret = "/secret-marker/file.md";
        let mut errors = vec![EditError::FileTooLarge, EditError::Store, checked_path("bad").unwrap_err()];
        errors.extend(FileRule::ALL.map(EditError::Rule));
        for e in errors {
            for text in [e.to_string(), format!("{e:?}")] {
                assert!(!text.contains(secret) && !text.contains('/'), "{text}");
            }
        }
        // The path of a refused call is in none of the texts.
        let e = checked_delete(&fresh_scope(), "/secret-marker/..", MemoryVersion::new("1")).unwrap_err();
        assert!(!e.to_string().contains("secret") && !format!("{e:?}").contains("secret"));
    }
}
