// SPDX-License-Identifier: Apache-2.0

//! The reads and writes of the memory of an inbox (SMA-799 PR 3). The owner reads and writes the
//! files of the agent in the scope of the inbox. An admin of a person's inbox lists paths and sizes
//! only. An admin of a service account may also read and write, in the scope of the inbox principal.
//!
//! The order of a read: refuse an API key, read the facts, decide the access, check the path, read
//! the memory, and read `run_active` last. The order of a write: refuse an API key, read the facts,
//! decide the access, check the archive, check the expectation, check the path and the content,
//! and apply. A write that passed the access check counts one result.
//!
//! The scope comes from the facts of the inbox (the agent and the principal of the inbox). It
//! never comes from the caller or from the request.
//!
//! No path, content or version goes into an error, a log line or a `Debug` text.

use std::sync::Arc;

use paigasus_agent_host_core::ids::InboxId;
use paigasus_agent_host_core::memory::{CapError, EditError, Expected, MemoryCaps, MemoryDir, MemoryPath, MemoryScope, MemoryVersion, checked_delete, checked_path, checked_put};
use paigasus_agent_host_core::ports::{MemoryApplyError, MemoryStore, MemoryStoreError};
use paigasus_observability::names::{MemoryEditAction, MemoryEditResult};

use super::OperatorAdmin;
use super::access::{Access, InboxFacts, refuse_api_key};
use crate::application::agents::{AdminError, MemoryLimit};
use crate::application::auth::Caller;

/// The memory store and the caps that the operator API uses. `main` gives it the store and the
/// caps of the worker pool.
#[derive(Clone)]
pub struct OperatorMemory {
    pub store: Arc<dyn MemoryStore>,
    pub caps: MemoryCaps,
}

/// One file in a list: the path and the size. A list has no version and no content.
#[derive(Clone, PartialEq, Eq)]
pub struct MemoryFileRow {
    pub path: MemoryPath,
    pub size_bytes: u64,
}

impl std::fmt::Debug for MemoryFileRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryFileRow").field("path", &"<redacted>").field("size_bytes", &self.size_bytes).finish()
    }
}

/// The files of the memory of an inbox, in byte order of the path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryListView {
    pub files: Vec<MemoryFileRow>,
    pub access: Access,
    /// A run of the inbox runs now. The flag can be wrong (see D5 of the plan).
    pub run_active: bool,
    pub max_file_bytes: u64,
}

/// One memory file with its version. Only the owner and the admin of a service account get it.
#[derive(Clone, PartialEq, Eq)]
pub struct MemoryFileView {
    pub path: MemoryPath,
    pub content: String,
    pub version: MemoryVersion,
    pub access: Access,
    pub run_active: bool,
    pub max_file_bytes: u64,
}

impl std::fmt::Debug for MemoryFileView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryFileView")
            .field("path", &"<redacted>")
            .field("content", &"<redacted>")
            .field("version", &"<redacted>")
            .field("access", &self.access)
            .field("run_active", &self.run_active)
            .field("max_file_bytes", &self.max_file_bytes)
            .finish()
    }
}

/// The memory scope of an inbox. It comes from the facts of the inbox only.
#[must_use]
fn scope_of(facts: &InboxFacts) -> MemoryScope {
    MemoryScope::new(facts.agent.clone(), facts.principal.clone())
}

/// The one ERROR line of a failed memory store. A fixed text and no cause, because a cause can
/// hold a path.
fn log_store_failure() {
    tracing::error!("the memory store failed");
}

/// The answer for a failed memory store. It logs one ERROR line and holds no cause.
fn store_failed(_error: &MemoryStoreError) -> AdminError {
    log_store_failure();
    AdminError::StoreUnavailable
}

/// The answer for a refusal of a checked change. It holds a rule or a limit, never a path.
fn edit_error(error: EditError) -> AdminError {
    match error {
        EditError::Rule(rule) => AdminError::InvalidMemoryFile(rule),
        EditError::FileTooLarge => AdminError::MemoryLimit(MemoryLimit::FileBytes),
        EditError::Store => {
            log_store_failure();
            AdminError::StoreUnavailable
        }
    }
}

/// Why a write stops before the store. A refused caller counts nothing. An archived agent passed
/// the access check, so it counts.
enum WriteRefusal {
    Uncounted(AdminError),
    Counted(AdminError),
}

/// The answer for a failed apply. It unwraps `Partial` and matches on `CapError`. It never formats
/// the error, because the error holds a path.
fn apply_error(error: MemoryApplyError) -> AdminError {
    match error {
        MemoryApplyError::Conflict { .. } => AdminError::MemoryConflict,
        MemoryApplyError::CapExceeded(CapError::File { .. }) => AdminError::MemoryLimit(MemoryLimit::FileBytes),
        MemoryApplyError::CapExceeded(CapError::StoreBytes { .. }) => AdminError::MemoryLimit(MemoryLimit::StoreBytes),
        MemoryApplyError::CapExceeded(CapError::StoreFiles { .. }) => AdminError::MemoryLimit(MemoryLimit::StoreFiles),
        MemoryApplyError::Partial { cause, .. } => apply_error(*cause),
        MemoryApplyError::Store(_) => {
            log_store_failure();
            AdminError::StoreUnavailable
        }
    }
}

/// The result label of a finished write.
fn result_of(outcome: &Result<(), AdminError>) -> MemoryEditResult {
    match outcome {
        Ok(()) => MemoryEditResult::Done,
        Err(AdminError::MemoryConflict) => MemoryEditResult::Conflict,
        Err(AdminError::InvalidField(_) | AdminError::InvalidMemoryFile(_)) => MemoryEditResult::Invalid,
        Err(AdminError::MemoryLimit(_)) => MemoryEditResult::Limit,
        Err(AdminError::Archived) => MemoryEditResult::Archived,
        Err(AdminError::StoreUnavailable) => MemoryEditResult::Error,
        // `AdminError` has many variants. The write path reaches none of the others after the
        // access check, so a list of them would only hide the six arms above. Count a new one as an
        // error, so that it is visible.
        Err(_) => MemoryEditResult::Error,
    }
}

impl OperatorAdmin {
    /// The facts and the memory scope of an inbox for a write. Only an access that sees private
    /// data may write: a plain admin gets [`AdminError::Forbidden`] before any other check. An
    /// archived agent refuses the write. An archive can land between this check and the write.
    /// This race is accepted (D4 of the plan).
    async fn write_scope(&self, caller: &Caller, inbox: &InboxId) -> Result<MemoryScope, WriteRefusal> {
        refuse_api_key(caller).map_err(WriteRefusal::Uncounted)?;
        let facts = self.store.inbox_facts(inbox).await.map_err(|e| WriteRefusal::Uncounted(e.into()))?;
        let access = self.rule.inbox(caller, facts.as_ref()).await.map_err(WriteRefusal::Uncounted)?;
        let facts = facts.ok_or(WriteRefusal::Uncounted(AdminError::Internal))?;
        if !access.sees_private() {
            return Err(WriteRefusal::Uncounted(AdminError::Forbidden));
        }
        if facts.agent_archived {
            return Err(WriteRefusal::Counted(AdminError::Archived));
        }
        // The scope is the inbox principal, also when an admin of a service account writes.
        Ok(scope_of(&facts))
    }

    /// Count one result and, on success, write the one INFO line of the write. The line holds the
    /// action, the caller and the inbox, and a fixed text. It holds no path and no content.
    fn finish_write(caller: &Caller, inbox: &InboxId, action: MemoryEditAction, outcome: Result<(), AdminError>) -> Result<(), AdminError> {
        result_of(&outcome).count(action);
        if outcome.is_ok() {
            let (name, text) = match action {
                MemoryEditAction::Put => ("PutMemoryFile", "a memory file was written"),
                MemoryEditAction::Delete => ("DeleteMemoryFile", "a memory file was deleted"),
            };
            tracing::info!(action = name, principal = %caller.principal.as_prn().canonical(), inbox = %inbox.as_prn().canonical(), "{}", text);
        }
        outcome
    }

    /// Create or update one memory file in the scope of the inbox. `expected` is `None` when the
    /// request has no valid expectation: the answer is `InvalidField("expected")`, after the
    /// access and the archive checks. An empty version is not valid.
    ///
    /// Accepted limit: the call does not spawn the write. When the client disconnects after the
    /// store got the commit, the future can end with the write kept, and with no INFO line and no
    /// count. The same holds for [`Self::delete_memory`].
    pub async fn put_memory(&self, caller: &Caller, inbox: &InboxId, path: &str, content: String, expected: Option<Expected>) -> Result<(), AdminError> {
        let scope = match self.write_scope(caller, inbox).await {
            Ok(scope) => scope,
            Err(WriteRefusal::Uncounted(e)) => return Err(e),
            Err(WriteRefusal::Counted(e)) => return Self::finish_write(caller, inbox, MemoryEditAction::Put, Err(e)),
        };
        let outcome = async {
            let expected = match expected {
                Some(Expected::Version(v)) if v.as_str().is_empty() => return Err(AdminError::InvalidField("expected")),
                Some(expected) => expected,
                None => return Err(AdminError::InvalidField("expected")),
            };
            let set = checked_put(self.memory.store.as_ref(), &scope, &self.memory.caps, path, content, expected).await.map_err(edit_error)?;
            self.memory.store.apply(&set, &self.memory.caps).await.map_err(apply_error)
        }
        .await;
        Self::finish_write(caller, inbox, MemoryEditAction::Put, outcome)
    }

    /// Delete one memory file in the scope of the inbox. An empty version is not valid. An unknown
    /// version, and a missing file, give [`AdminError::MemoryConflict`].
    pub async fn delete_memory(&self, caller: &Caller, inbox: &InboxId, path: &str, version: &str) -> Result<(), AdminError> {
        let scope = match self.write_scope(caller, inbox).await {
            Ok(scope) => scope,
            Err(WriteRefusal::Uncounted(e)) => return Err(e),
            Err(WriteRefusal::Counted(e)) => return Self::finish_write(caller, inbox, MemoryEditAction::Delete, Err(e)),
        };
        let outcome = async {
            if version.is_empty() {
                return Err(AdminError::InvalidField("version"));
            }
            let set = checked_delete(&scope, path, MemoryVersion::new(version)).map_err(edit_error)?;
            self.memory.store.apply(&set, &self.memory.caps).await.map_err(apply_error)
        }
        .await;
        Self::finish_write(caller, inbox, MemoryEditAction::Delete, outcome)
    }

    /// The memory files of an inbox: path and size, in byte order of the path. An admin of a
    /// person's inbox may list. An archived agent permits the read.
    pub async fn list_memory(&self, caller: &Caller, inbox: &InboxId) -> Result<MemoryListView, AdminError> {
        refuse_api_key(caller)?;
        let facts = self.store.inbox_facts(inbox).await?;
        let access = self.rule.inbox(caller, facts.as_ref()).await?;
        let facts = facts.ok_or(AdminError::Internal)?;
        let entries = self.memory.store.list(&scope_of(&facts), &MemoryDir::root()).await.map_err(|e| store_failed(&e))?;
        let files = entries
            .into_iter()
            .map(|e| MemoryFileRow {
                path: e.path,
                size_bytes: e.size_bytes,
            })
            .collect();
        // The last read, so that the flag is as new as possible.
        let run_active = self.store.run_active(inbox).await?;
        Ok(MemoryListView {
            files,
            access,
            run_active,
            max_file_bytes: self.memory.caps.max_file_bytes,
        })
    }

    /// One memory file with its version. Only an access that sees private data may read it: a
    /// plain admin gets [`AdminError::Forbidden`], for a valid and for a bad path alike. A missing
    /// file is [`AdminError::NotFound`].
    pub async fn get_memory(&self, caller: &Caller, inbox: &InboxId, path: &str) -> Result<MemoryFileView, AdminError> {
        refuse_api_key(caller)?;
        let facts = self.store.inbox_facts(inbox).await?;
        let access = self.rule.inbox(caller, facts.as_ref()).await?;
        let facts = facts.ok_or(AdminError::Internal)?;
        // The access decision comes before the path check and before the memory read.
        if !access.sees_private() {
            return Err(AdminError::Forbidden);
        }
        let path = checked_path(path).map_err(edit_error)?;
        let file = self.memory.store.get(&scope_of(&facts), &path).await.map_err(|e| store_failed(&e))?.ok_or(AdminError::NotFound)?;
        let run_active = self.store.run_active(inbox).await?;
        Ok(MemoryFileView {
            path,
            content: file.content,
            version: file.version,
            access,
            run_active,
            max_file_bytes: self.memory.caps.max_file_bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use paigasus_agent_host_core::memory::FileRule;

    use super::*;

    #[test]
    fn each_edit_error_maps_to_its_reason() {
        for rule in FileRule::ALL {
            assert_eq!(edit_error(EditError::Rule(rule)), AdminError::InvalidMemoryFile(rule));
        }
        assert_eq!(edit_error(EditError::FileTooLarge), AdminError::MemoryLimit(MemoryLimit::FileBytes));
        assert_eq!(edit_error(EditError::Store), AdminError::StoreUnavailable);
        assert_eq!(store_failed(&MemoryStoreError::Store("/secret/path".to_owned())), AdminError::StoreUnavailable);
    }

    #[test]
    fn each_apply_error_maps_to_its_reason() {
        use paigasus_agent_host_core::memory::CapError;
        use paigasus_agent_host_core::ports::MemoryApplyError;
        let path = MemoryPath::parse("/secret/path.md").unwrap();
        let causes = [
            (MemoryApplyError::Conflict { path: path.clone() }, AdminError::MemoryConflict),
            (
                MemoryApplyError::CapExceeded(CapError::File {
                    path: path.clone(),
                    size: 2,
                    limit: 1,
                }),
                AdminError::MemoryLimit(MemoryLimit::FileBytes),
            ),
            (
                MemoryApplyError::CapExceeded(CapError::StoreBytes { after: 2, limit: 1, now: 1 }),
                AdminError::MemoryLimit(MemoryLimit::StoreBytes),
            ),
            (
                MemoryApplyError::CapExceeded(CapError::StoreFiles { after: 2, limit: 1, now: 1 }),
                AdminError::MemoryLimit(MemoryLimit::StoreFiles),
            ),
            (MemoryApplyError::Store("/secret/path.md".to_owned()), AdminError::StoreUnavailable),
        ];
        for (cause, want) in causes {
            assert_eq!(apply_error(cause.clone()), want, "{cause:?}");
            let partial = MemoryApplyError::Partial {
                applied: 1,
                failed_at: path.clone(),
                cause: Box::new(cause.clone()),
            };
            assert_eq!(apply_error(partial.clone()), want, "{partial:?}");
            // A Partial in a Partial gives the same answer.
            let nested = MemoryApplyError::Partial {
                applied: 2,
                failed_at: path.clone(),
                cause: Box::new(partial),
            };
            assert_eq!(apply_error(nested), want);
        }
    }

    #[test]
    fn no_memory_error_holds_a_path() {
        use crate::adapters::http::agents::error::AgentApiError;
        let mut errors = vec![AdminError::MemoryConflict];
        errors.extend(FileRule::ALL.map(AdminError::InvalidMemoryFile));
        errors.extend(MemoryLimit::ALL.map(AdminError::MemoryLimit));
        // A real bad path goes through `checked_path` and `edit_error`.
        let bad = checked_path("/secret/../path").expect_err("a bad path");
        errors.push(edit_error(bad));
        errors.push(edit_error(EditError::Store));
        // A store error that holds a path goes through `store_failed`.
        errors.push(store_failed(&MemoryStoreError::Store("/secret/path.md".to_owned())));
        for error in errors {
            let text = format!("{error:?}");
            let (_status, _code, message, metadata) = AgentApiError(error).parts();
            let all = format!("{text} {message} {metadata:?}");
            assert!(!all.contains('/') && !all.contains("secret") && !all.contains("path.md"), "{all}");
        }
    }

    #[test]
    fn a_store_failure_logs_one_error_line_with_no_path() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let _ = store_failed(&MemoryStoreError::Store("/secret/path.md".to_owned()));
        let _ = edit_error(EditError::Store);
        let text = logs.text();
        assert_eq!(text.lines().count(), 2, "{text}");
        for line in text.lines() {
            assert!(line.contains("ERROR") && line.contains("the memory store failed"), "{line}");
        }
        assert!(!text.contains("secret") && !text.contains("path.md") && !text.contains('/'), "{text}");
    }

    #[test]
    fn debug_hides_the_path_the_content_and_the_version() {
        let path = MemoryPath::parse("/secret-path.md").unwrap();
        let row = MemoryFileRow { path: path.clone(), size_bytes: 3 };
        let view = MemoryFileView {
            path,
            content: "secret-content".to_owned(),
            version: MemoryVersion::new("secret-version"),
            access: Access::Owner,
            run_active: false,
            max_file_bytes: 10,
        };
        let text = format!("{row:?} {view:?}");
        assert!(!text.contains("secret"), "{text}");
    }
}
