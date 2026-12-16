// SPDX-License-Identifier: Apache-2.0

//! The deferred calls of a run, as the worker gives them to the defer commit.
//!
//! The args hash comes from the raw arguments of the `tool_deferred` session row of each call, in
//! the form that the session write stores (`prepare_rows`). The resolution step later hashes the
//! same row as `jsonb` gives it back. So a change that `jsonb` makes cannot make the two hashes
//! differ. The display copy comes from the redacted Helikon call.

use paigasus_agent_host_core::deferral::approval::DeferredCall;
use paigasus_agent_host_core::ids::{CallId, DeferralId};
use paigasus_agent_host_core::run::SessionRow;
use paigasus_helikon::core::PendingToolCall;
use serde_json::Value;

use crate::adapters::approvals::hash::args_hash;
use crate::adapters::persistence::session_store::prepare_rows;

/// The kind of the session row of a deferred call.
const TOOL_DEFERRED: &str = "tool_deferred";

/// The failure text of a call with no `tool_deferred` session row.
pub(super) const NO_DEFERRED_ROW: &str = "a deferred call has no tool_deferred session row";
/// The failure text of a call whose ids the host cannot store.
pub(super) const BAD_DEFERRED_IDS: &str = "a deferred call has a deferral id or a call id that the host cannot store";

/// One [`DeferredCall`] for each call. A call with no matching `tool_deferred` row, or with an id
/// that the host cannot store, is a defect: the whole run fails, and no call defers.
pub(super) fn deferred_calls(calls: &[PendingToolCall], session: &[SessionRow], nonce: &str) -> Result<Vec<DeferredCall>, &'static str> {
    let stored = prepare_rows(session, nonce);
    calls
        .iter()
        .map(|call| {
            let raw_args = stored
                .iter()
                .filter(|row| row.kind == TOOL_DEFERRED)
                .find(|row| row.payload.get("deferral_id").and_then(Value::as_str) == Some(call.deferral_id()))
                .and_then(|row| row.payload.get("args"))
                .ok_or(NO_DEFERRED_ROW)?;
            Ok(DeferredCall {
                deferral_id: DeferralId::parse(call.deferral_id()).map_err(|_| BAD_DEFERRED_IDS)?,
                call_id: CallId::parse(call.call_id()).map_err(|_| BAD_DEFERRED_IDS)?,
                tool: call.tool().to_owned(),
                handoff_path: call.handoff_path().to_vec(),
                prompt: call.prompt().to_owned(),
                redacted_args: call.args().clone(),
                args_hash: args_hash(raw_args),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use paigasus_helikon::core::SessionEvent;
    use serde_json::json;

    use super::*;
    use crate::adapters::helikon::session::to_session_row;

    fn deferred_row(id: &str, args: Value) -> SessionRow {
        let raw = PendingToolCall::new(id, format!("call_{id}"), "send_mail", args, "p", vec![]);
        to_session_row(&SessionEvent::tool_deferred(&raw)).expect("row")
    }

    fn redacted(id: &str) -> PendingToolCall {
        PendingToolCall::new(id, format!("call_{id}"), "send_mail", json!({"to": "a", "key": "[REDACTED]"}), "the prompt", vec!["sub".to_owned()])
    }

    #[test]
    fn each_call_hashes_the_raw_args_of_its_own_row() {
        let session = vec![
            deferred_row("d1", json!({"to": "a", "key": "secret-1"})),
            to_session_row(&SessionEvent::UserMessage {
                content: vec![],
                ts: jiff::Timestamp::UNIX_EPOCH,
            })
            .unwrap(),
            deferred_row("d2", json!({"to": "b", "key": "secret-2"})),
        ];
        let got = deferred_calls(&[redacted("d2"), redacted("d1")], &session, "n").expect("calls");
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].deferral_id.as_str(), "d2");
        assert_eq!(got[0].args_hash, args_hash(&json!({"key": "secret-2", "to": "b"})));
        assert_eq!(got[1].args_hash, args_hash(&json!({"key": "secret-1", "to": "a"})));
        // The rest comes from the redacted call.
        assert_eq!(got[1].redacted_args, json!({"to": "a", "key": "[REDACTED]"}));
        assert_eq!(got[1].call_id.as_str(), "call_d1");
        assert_eq!(got[1].prompt, "the prompt");
        assert_eq!(got[1].handoff_path, ["sub"]);
        assert_eq!(got[1].tool, "send_mail");
    }

    /// The hash is over the stored form: a U+0000 in a string is U+FFFD there.
    #[test]
    fn the_hash_is_over_the_stored_form() {
        let session = vec![deferred_row("d1", json!({"s": "a\u{0}b"}))];
        let got = deferred_calls(&[redacted("d1")], &session, "n").expect("calls");
        assert_eq!(got[0].args_hash, args_hash(&json!({"s": "a\u{FFFD}b"})));
    }

    #[test]
    fn a_call_with_no_tool_deferred_row_is_a_defect() {
        let session = vec![deferred_row("d1", json!({}))];
        assert_eq!(deferred_calls(&[redacted("d1"), redacted("d9")], &session, "n"), Err(NO_DEFERRED_ROW));
        assert_eq!(deferred_calls(&[redacted("d1")], &[], "n"), Err(NO_DEFERRED_ROW));
    }

    #[test]
    fn an_id_that_the_host_cannot_store_is_a_defect() {
        let long = "x".repeat(65);
        let session = vec![deferred_row(&long, json!({}))];
        assert_eq!(deferred_calls(&[redacted(&long)], &session, "n"), Err(BAD_DEFERRED_IDS));
    }
}
