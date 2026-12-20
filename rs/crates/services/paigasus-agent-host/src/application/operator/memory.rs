// SPDX-License-Identifier: Apache-2.0

//! The reads of the memory of an inbox (SMA-799 PR 3). The owner reads the files of the agent in
//! the scope of the inbox. An admin of a person's inbox lists paths and sizes only.
//!
//! The order of each method: refuse an API key, read the facts, decide the access, check the
//! path, read the memory, and read `run_active` last. The scope comes from the facts of the inbox
//! (the agent and the principal of the inbox). It never comes from the caller or from the request.
//!
//! No path, content or version goes into an error, a log line or a `Debug` text.

use std::sync::Arc;

use paigasus_agent_host_core::ids::InboxId;
use paigasus_agent_host_core::memory::{EditError, MemoryCaps, MemoryDir, MemoryPath, MemoryScope, MemoryVersion, checked_path};
use paigasus_agent_host_core::ports::{MemoryStore, MemoryStoreError};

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

impl OperatorAdmin {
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
