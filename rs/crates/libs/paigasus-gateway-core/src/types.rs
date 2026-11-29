// SPDX-License-Identifier: Apache-2.0
//! The shapes the SMA-747 specs share (spec § 4.1).
//!
//! Every type is `#[non_exhaustive]`: SMA-752 and SMA-754 add variants, and that must not be a
//! breaking change. These types move to `paigasus-kernel` with SMA-752, when a binding needs
//! them (spec D1).

/// Which wire shape a tool call came from.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolCallKind {
    /// OpenAI `tool_calls[]` of type `function`.
    Function,
    /// OpenAI `tool_calls[]` of type `custom`.
    Custom,
    /// OpenAI's legacy `function_call` field (the `functions` API).
    LegacyFunctionCall,
    /// An Anthropic `tool_use` content block.
    AnthropicToolUse,
    /// Any other tool-call shape. Held and decided, never passed unchecked (fail closed).
    Other,
    /// A Responses API `computer_call` item.
    Computer,
    /// A Responses API `local_shell_call` item.
    LocalShell,
    /// A Responses API `shell_call` item.
    Shell,
    /// A Responses API `apply_patch_call` item.
    ApplyPatch,
    /// A Responses API `tool_search_call` item.
    ToolSearch,
    /// A Responses API `mcp_approval_request` item.
    McpApprovalRequest,
}

impl ToolCallKind {
    /// A stable lower-snake label, for reports and tests.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            ToolCallKind::Function => "function",
            ToolCallKind::Custom => "custom",
            ToolCallKind::LegacyFunctionCall => "legacy_function_call",
            ToolCallKind::AnthropicToolUse => "tool_use",
            ToolCallKind::Other => "other",
            ToolCallKind::Computer => "computer",
            ToolCallKind::LocalShell => "local_shell",
            ToolCallKind::Shell => "shell",
            ToolCallKind::ApplyPatch => "apply_patch",
            ToolCallKind::ToolSearch => "tool_search",
            ToolCallKind::McpApprovalRequest => "mcp_approval_request",
        }
    }
}

impl ToolCallKind {
    /// Whether the provider may run a call of this kind itself, so that a gateway block does not
    /// prevent it (SMA-755 § 5.4). No `_` arm: a new kind must be classified here.
    #[must_use]
    pub fn provider_may_run(self) -> bool {
        match self {
            ToolCallKind::Shell | ToolCallKind::ToolSearch => true,
            ToolCallKind::Function
            | ToolCallKind::Custom
            | ToolCallKind::LegacyFunctionCall
            | ToolCallKind::AnthropicToolUse
            | ToolCallKind::Other
            | ToolCallKind::Computer
            | ToolCallKind::LocalShell
            | ToolCallKind::ApplyPatch
            | ToolCallKind::McpApprovalRequest => false,
        }
    }
}

/// One complete tool call, as the decider sees it.
///
/// `arguments` holds (spec § 4.1): the concatenated `function.arguments` string (Function,
/// LegacyFunctionCall); `custom.input` (Custom); the concatenated `partial_json` of an Anthropic
/// stream, or the compact JSON of a non-stream `input` (AnthropicToolUse); and the raw JSON of the
/// whole entry, as a JSON array of its fragments (Other).
///
/// `Debug` shows the sanitized identifiers, the kind and `arguments_len`, never the arguments.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub struct ToolCall {
    /// OpenAI choice index. Always 0 for Anthropic.
    pub choice: u32,
    /// The tool-call index (OpenAI) or the content-block index (Anthropic), as the upstream sent it.
    pub position: u32,
    /// The upstream's call id. `None` for a legacy `function_call`.
    pub id: Option<String>,
    pub name: String,
    /// The tool namespace of a Responses API call. `None` for every other format.
    pub namespace: Option<String>,
    pub kind: ToolCallKind,
    pub arguments: String,
}

impl std::fmt::Debug for ToolCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            choice,
            position,
            id,
            name,
            namespace,
            kind,
            arguments,
        } = self;
        f.debug_struct("ToolCall")
            .field("choice", choice)
            .field("position", position)
            .field("id", &id.as_deref().map(crate::report::sanitize_name))
            .field("name", &crate::report::sanitize_name(name))
            .field("namespace", &namespace.as_deref().map(crate::report::sanitize_name))
            .field("kind", kind)
            .field("arguments_len", &arguments.len())
            .finish_non_exhaustive()
    }
}

impl ToolCall {
    /// The item `id` of a Responses `local_shell_call`, which a later `local_shell_call_output`
    /// can name its call by. `arguments` holds the whole item for this kind. `None` for every
    /// other kind, and for a missing or non-string `id`.
    #[must_use]
    pub fn item_id(&self) -> Option<String> {
        if self.kind != ToolCallKind::LocalShell {
            return None;
        }
        let v: serde_json::Value = serde_json::from_str(&self.arguments).ok()?;
        v.get("id")?.as_str().map(str::to_owned)
    }

    /// `"<namespace>.<name>"`, or `name` when the call has no namespace.
    #[must_use]
    pub fn display_name(&self) -> String {
        match &self.namespace {
            Some(ns) => format!("{ns}.{}", self.name),
            None => self.name.clone(),
        }
    }
}

/// The decider's answer for one call.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Block {
        code: BlockCode,
    },
    /// Allowed, but a block with `would` would have applied. The call goes through and the
    /// report shows `enforced: false` (SMA-752 D28).
    Observe {
        would: BlockCode,
    },
}

impl Decision {
    #[must_use]
    pub fn is_allow(self) -> bool {
        matches!(self, Decision::Allow | Decision::Observe { .. })
    }
}

/// Why a call was blocked.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlockCode {
    /// A policy refused it (SMA-752).
    Policy,
    /// Unused on purpose: a finding is a signal and never blocks a call by itself (SMA-855 D2).
    /// Only a policy that reads the findings blocks, with `Policy`.
    Detector,
    /// A hold exceeded `max_held_bytes` or `max_hold_secs` (D13, D14).
    HoldLimit,
    /// A record or the assembly was not in canonical form (D5–D9).
    Malformed,
    /// The stream ended before the call was complete (D10, D11).
    Truncated,
    /// The decider failed, timed out, or returned the wrong number of decisions (D18).
    DeciderError,
    /// The tool policy could not be evaluated (SMA-752).
    PolicyUnavailable,
}

impl BlockCode {
    /// Every code, for tests that must cover them all.
    pub const ALL: [BlockCode; 7] = [
        BlockCode::Policy,
        BlockCode::Detector,
        BlockCode::HoldLimit,
        BlockCode::Malformed,
        BlockCode::Truncated,
        BlockCode::DeciderError,
        BlockCode::PolicyUnavailable,
    ];

    /// The kebab-case label used in the notice and in reports (§ 4.5).
    #[must_use]
    pub fn as_kebab(self) -> &'static str {
        match self {
            BlockCode::Policy => "policy",
            BlockCode::Detector => "detector",
            BlockCode::HoldLimit => "hold-limit",
            BlockCode::Malformed => "malformed",
            BlockCode::Truncated => "truncated",
            BlockCode::DeciderError => "decider-error",
            BlockCode::PolicyUnavailable => "policy-unavailable",
        }
    }
}

/// How a decision was reached (§ 5.3).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    Decider,
    OnFailure,
}

impl Basis {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Basis::Decider => "decider",
            Basis::OnFailure => "on_failure",
        }
    }
}

/// One hold: an OpenAI choice, an Anthropic content block (D10, D11), or a whole Responses
/// API response. `Response` is the last variant, so it sorts after every `Block`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HoldKey {
    Choice(u32),
    Block(u32),
    Response,
}

/// Which provider wire format a stream or body uses.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    OpenAiChat,
    AnthropicMessages,
    /// The OpenAI Responses API (`/v1/responses`, SMA-769).
    OpenAiResponses,
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANARY: &str = "CANARY-ARGS-7f3a";

    fn call(args: &str) -> ToolCall {
        ToolCall {
            choice: 0,
            position: 1,
            id: Some("call_1".into()),
            name: "read_file".into(),
            namespace: None,
            kind: ToolCallKind::Function,
            arguments: args.into(),
        }
    }

    #[test]
    fn debug_hides_tool_call_content() {
        let args = format!(r#"{{"key":"{CANARY}"}}"#);
        let v = call(&args);
        assert_eq!(
            format!("{v:?}"),
            format!(
                "ToolCall {{ choice: 0, position: 1, id: Some(\"call_1\"), name: \"read_file\", namespace: None, kind: Function, arguments_len: {}, .. }}",
                args.len()
            )
        );
        assert!(!format!("{v:#?}").contains(CANARY));
    }

    #[test]
    fn debug_sanitizes_identifiers() {
        let mut v = call("{}");
        v.name = "read file\n".into();
        v.id = Some("call\"1".into());
        v.namespace = Some("ns \u{e9}".into());
        let s = format!("{v:?}");
        assert!(s.contains("name: \"read_file_\""), "{s}");
        assert!(s.contains("id: Some(\"call_1\")"), "{s}");
        assert!(s.contains("namespace: Some(\"ns___\")"), "{s}");
    }

    #[test]
    fn debug_bounds_a_long_name() {
        let mut v = call("{}");
        v.name = "a".repeat(4096);
        let s = format!("{v:?}");
        assert!(s.contains(&format!("name: \"{}\"", "a".repeat(128))), "{s}");
    }

    #[test]
    fn debug_of_empty_arguments() {
        let mut v = call("");
        v.id = None;
        let s = format!("{v:?}");
        assert!(s.contains("id: None"), "{s}");
        assert!(s.contains("arguments_len: 0"), "{s}");
    }

    #[test]
    fn provider_may_run_per_kind() {
        use ToolCallKind::*;
        for (k, want) in [
            (Function, false),
            (Custom, false),
            (LegacyFunctionCall, false),
            (AnthropicToolUse, false),
            (Other, false),
            (Computer, false),
            (LocalShell, false),
            (Shell, true),
            (ApplyPatch, false),
            (ToolSearch, true),
            (McpApprovalRequest, false),
        ] {
            assert_eq!(k.provider_may_run(), want, "{k:?}");
        }
    }

    #[test]
    fn block_codes_have_stable_kebab_labels() {
        let all = [
            BlockCode::Policy,
            BlockCode::Detector,
            BlockCode::HoldLimit,
            BlockCode::Malformed,
            BlockCode::Truncated,
            BlockCode::DeciderError,
            BlockCode::PolicyUnavailable,
        ];
        assert_eq!(all, BlockCode::ALL);
        let labels: Vec<&str> = all.iter().map(|c| c.as_kebab()).collect();
        assert_eq!(labels, ["policy", "detector", "hold-limit", "malformed", "truncated", "decider-error", "policy-unavailable"]);
    }

    #[test]
    fn observe_is_an_allow() {
        assert!(Decision::Observe { would: BlockCode::Policy }.is_allow());
    }

    #[test]
    fn only_allow_is_allow() {
        assert!(Decision::Allow.is_allow());
        assert!(!Decision::Block { code: BlockCode::Policy }.is_allow());
    }

    #[test]
    fn kinds_and_bases_have_labels() {
        assert_eq!(ToolCallKind::LegacyFunctionCall.as_str(), "legacy_function_call");
        assert_eq!(ToolCallKind::AnthropicToolUse.as_str(), "tool_use");
        assert_eq!(Basis::OnFailure.as_str(), "on_failure");
    }

    #[test]
    fn hold_keys_order_choices_before_blocks() {
        let mut keys = vec![HoldKey::Block(0), HoldKey::Choice(1), HoldKey::Choice(0)];
        keys.sort();
        assert_eq!(keys, [HoldKey::Choice(0), HoldKey::Choice(1), HoldKey::Block(0)]);
    }

    #[test]
    fn responses_kinds_have_labels() {
        let got = [
            ToolCallKind::Computer,
            ToolCallKind::LocalShell,
            ToolCallKind::Shell,
            ToolCallKind::ApplyPatch,
            ToolCallKind::ToolSearch,
            ToolCallKind::McpApprovalRequest,
        ]
        .map(ToolCallKind::as_str);
        assert_eq!(got, ["computer", "local_shell", "shell", "apply_patch", "tool_search", "mcp_approval_request"]);
    }

    #[test]
    fn a_namespace_prefixes_the_display_name() {
        let mut c = ToolCall {
            choice: 0,
            position: 0,
            id: None,
            name: "f".to_owned(),
            namespace: Some("ns".to_owned()),
            kind: ToolCallKind::Function,
            arguments: String::new(),
        };
        assert_eq!(c.display_name(), "ns.f");
        c.namespace = None;
        assert_eq!(c.display_name(), "f");
    }

    #[test]
    fn the_response_hold_sorts_last() {
        let mut keys = vec![HoldKey::Response, HoldKey::Block(0), HoldKey::Choice(0)];
        keys.sort();
        assert_eq!(keys, [HoldKey::Choice(0), HoldKey::Block(0), HoldKey::Response]);
    }
}
