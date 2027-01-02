// SPDX-License-Identifier: Apache-2.0
//! The call that caused a system call (SMA-1173). A system call is a call that the gateway makes
//! itself, for example a call of the tool policy judge. Its usage record takes the ids and the
//! labels from here.
//!
//! The type has no principal field, so no code can copy the person or the account of the causing
//! call into a system record.

use std::fmt;

use uuid::Uuid;

/// The call that caused a system call. Ids and labels only, never content.
#[derive(Clone, PartialEq, Eq)]
pub struct CallAttribution {
    /// The record id of the causing model call. `None`: the cause has no record.
    pub parent_id: Option<Uuid>,
    pub org_id: Uuid,
    pub team_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub api_key_id: Option<Uuid>,
    pub request_id: Option<Uuid>,
    pub correlation_id: Option<Uuid>,
    pub team_name: Option<String>,
    pub project_name: Option<String>,
    pub key_prefix: Option<String>,
}

/// Prints the ids only, so that no log line holds a label.
impl fmt::Debug for CallAttribution {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallAttribution")
            .field("parent_id", &self.parent_id)
            .field("org_id", &self.org_id)
            .field("request_id", &self.request_id)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_shows_no_label() {
        let call = CallAttribution {
            parent_id: Some(Uuid::from_u128(1)),
            org_id: Uuid::from_u128(2),
            team_id: None,
            project_id: None,
            api_key_id: None,
            request_id: None,
            correlation_id: None,
            team_name: Some("canary-team".to_owned()),
            project_name: Some("canary-project".to_owned()),
            key_prefix: Some("canary-prefix".to_owned()),
        };
        let shown = format!("{call:?}");
        assert!(!shown.contains("canary"), "{shown}");
        assert!(shown.contains("org_id"), "{shown}");
    }
}
