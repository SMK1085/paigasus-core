// SPDX-License-Identifier: Apache-2.0
//! The run input (spec 8.3). The gateway builds a new body from the fields that the field table of
//! the spec lists. A field that these types do not know does not get to the agent.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::Rc;

use serde::de::{self, DeserializeOwned, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use super::thread::BoundThreadId;
use crate::report::sanitize_name;

/// The answer header that names the dropped top-level keys.
pub const DROPPED_FIELDS_HEADER: &str = "paigasus-agent-dropped-fields";

/// The version of AG-UI that these types speak.
const PROTOCOL_VERSION: &str = "1.0";

/// The most bytes of `threadId` and of `runId`.
pub const MAX_ID_BYTES: usize = 256;
/// The most bytes of the names in [`DroppedFields`], with their separators.
const MAX_DROPPED_BYTES: usize = 1024;
/// The most bytes that the copies of `subagentRunId` add to a body.
const MAX_COPIED_BYTES: usize = 1024 * 1024;

/// The settings of the run input rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputRules {
    /// `[agents] max_request_bytes`.
    pub max_request_bytes: usize,
    /// The switch `allow_system_messages` of the agent. It adds the roles `system` and `developer`.
    pub allow_system_messages: bool,
}

impl Default for InputRules {
    fn default() -> Self {
        Self {
            max_request_bytes: 4 * 1024 * 1024,
            allow_system_messages: false,
        }
    }
}

/// Why the gateway refuses a run input. The text is safe for the client and for a log: text of the
/// body is in it only as a cut name with a small character set.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InputError {
    #[error("the body is larger than {limit} bytes")]
    TooLarge { limit: usize },
    #[error("the body is not valid JSON")]
    InvalidJson,
    #[error("the body has a duplicate key")]
    DuplicateKey,
    #[error("the body is not a JSON object")]
    NotAnObject,
    #[error("`resume` is not supported")]
    Resume,
    #[error("`{0}` is missing")]
    Missing(&'static str),
    #[error("`{0}` must have 1 to {MAX_ID_BYTES} bytes")]
    IdLength(&'static str),
    /// The value does not have the form of AG-UI 1.0.
    #[error("`{0}` is not valid")]
    Invalid(&'static str),
    #[error("the major version of `protocolVersion` is not supported: the gateway speaks {PROTOCOL_VERSION}")]
    ProtocolVersion,
    #[error("a message with the role `{role}` is not permitted")]
    Role { role: String },
    #[error("the tool call `{id}` has no result after it")]
    ToolCallWithoutResult { id: String },
    #[error("a result of the tool call `{id}` is before the call")]
    ToolResultBeforeCall { id: String },
    #[error("the tool call id `{id}` occurs more than one time")]
    RepeatedToolCall { id: String },
    #[error("a tool call id is empty")]
    EmptyToolCallId,
    /// Some adapters read `<call id>::` as the mark of a subagent message, and drop the message.
    #[error("the id of a tool message starts with the tool call id `{id}` and `::`, and its `toolCallId` does not")]
    SubagentMessageId { id: String },
    #[error("the id `{id}` of a tool message is also the id of a different message")]
    RepeatedToolMessage { id: String },
}

/// The names of the top-level keys that the gateway dropped. The names are cut and clean, so they
/// are safe in a header and in a log line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DroppedFields {
    names: Vec<String>,
    bytes: usize,
    omitted: usize,
}

impl DroppedFields {
    fn add(&mut self, key: &str) {
        let name = if key.is_empty() { "_".to_owned() } else { sanitize_name(key) };
        if self.omitted > 0 || self.bytes + name.len() + 1 > MAX_DROPPED_BYTES {
            self.omitted += 1;
            return;
        }
        self.bytes += name.len() + 1;
        self.names.push(name);
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty() && self.omitted == 0
    }

    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// The number of dropped keys that have no place in [`names`](Self::names).
    #[must_use]
    pub fn omitted(&self) -> usize {
        self.omitted
    }

    /// The value of [`DROPPED_FIELDS_HEADER`]: the names with a comma between them, then `+N` for
    /// the N names that have no place. `None` when the gateway dropped nothing.
    #[must_use]
    pub fn header_value(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut value = self.names.join(",");
        if self.omitted > 0 {
            value.push_str(&format!(",+{}", self.omitted));
        }
        Some(value)
    }
}

/// A run input that passed each rule. It holds content of the caller, so it has no `Debug`.
pub struct RunInput {
    thread_id: String,
    run_id: String,
    /// The members of the new body after `threadId`, as JSON text with no braces.
    members: String,
    dropped: DroppedFields,
}

impl RunInput {
    /// The `threadId` of the client.
    #[must_use]
    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    /// The `runId` of the client. It is not the run id of the gateway.
    #[must_use]
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    #[must_use]
    pub fn dropped(&self) -> &DroppedFields {
        &self.dropped
    }

    /// The body for the agent, with the bound thread id.
    #[must_use]
    pub fn to_body(&self, thread: &BoundThreadId) -> Vec<u8> {
        format!(r#"{{"threadId":"{thread}",{}}}"#, self.members).into_bytes()
    }
}

/// Parse and check the body of a run (spec 8.3).
///
/// # Errors
/// The body breaks a rule. Each error is a 400 `agent-input-refused` of spec 8.8.
pub fn parse_run_input(body: &[u8], rules: &InputRules) -> Result<RunInput, InputError> {
    if body.len() > rules.max_request_bytes {
        return Err(InputError::TooLarge { limit: rules.max_request_bytes });
    }
    check_keys(body)?;
    let members: Members<'_> = serde_json::from_slice(body).map_err(|_| InputError::NotAnObject)?;

    let mut dropped = DroppedFields::default();
    let (mut thread_id, mut run_id, mut parent_run_id, mut version) = (None, None, None, None);
    let (mut messages, mut tools, mut state, mut context) = (None, None, None, None);
    for (key, value) in members.0 {
        // `null` in an optional field is the form of clients from before AG-UI 1.0 for "absent".
        let present = (value.get() != "null").then_some(value);
        match key.as_str() {
            "threadId" => thread_id = present,
            "runId" => run_id = present,
            "parentRunId" => parent_run_id = present,
            "protocolVersion" => version = present,
            "messages" => messages = present,
            "tools" => tools = present,
            "state" => state = present,
            "context" => context = present,
            "resume" => return Err(InputError::Resume),
            _ => dropped.add(&key),
        }
    }

    let thread_id = id(thread_id, "threadId")?;
    let run_id = id(run_id, "runId")?;
    let mut messages = items(messages.ok_or(InputError::Missing("messages"))?, "messages")?
        .into_iter()
        .filter_map(|m| message(m, rules).transpose())
        .collect::<Result<Vec<_>, _>>()?;
    check_tool_calls(&messages)?;
    align_subagents(&mut messages)?;

    let body = Body {
        run_id: &run_id,
        protocol_version: version.map(protocol_version).transpose()?,
        parent_run_id: parent_run_id.map(|v| text(v, "parentRunId")).transpose()?,
        state,
        messages,
        tools: tools.map(|v| objects(v, "tools")).transpose()?,
        context: context.map(|v| objects(v, "context")).transpose()?,
    };
    let json = serde_json::to_string(&body).map_err(|_| InputError::InvalidJson)?;
    let members = json[1..json.len() - 1].to_owned();
    Ok(RunInput { thread_id, run_id, members, dropped })
}

/// The version for the agent. The gateway makes the body new, so it declares its own version. AG-UI 1.0
/// permits a refusal only for a different major version, and says that a value that is not `MAJOR.MINOR` must
/// not stop the run.
fn protocol_version(raw: &RawValue) -> Result<&'static str, InputError> {
    let declared = text(raw, "protocolVersion")?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match declared.split_once('.') {
        Some((major, minor)) if digits(major) && digits(minor) && major.trim_start_matches('0') != "1" => Err(InputError::ProtocolVersion),
        _ => Ok(PROTOCOL_VERSION),
    }
}

/// The body for the agent without `threadId`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Body<'a> {
    run_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    protocol_version: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<&'a RawValue>,
    messages: Vec<Message>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<Tool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<Vec<Context>>,
}

/// Defines the objects of the field table. An unknown member is dropped, an optional member that is
/// absent or `null` is left out.
macro_rules! wire_objects {
    ($($(#[$doc:meta])* $name:ident { $($field:ident: $ty:ty),* ; $($opt:ident: $opt_ty:ty),* $(,)? })+) => {$(
        $(#[$doc])*
        #[derive(Deserialize, Serialize)]
        #[serde(rename_all = "camelCase")]
        struct $name {
            $($field: $ty,)*
            $(#[serde(default, skip_serializing_if = "Option::is_none")] $opt: Option<$opt_ty>,)*
        }
    )+};
}

wire_objects! {
    /// `SystemMessage`, `DeveloperMessage`.
    InstructionMessage { id: String, role: String, content: String; name: String, encrypted_value: String, metadata: Object, subagent_run_id: String }
    UserMessage { id: String, role: String, content: Content; name: String, encrypted_value: String, metadata: Object, subagent_run_id: String }
    AssistantMessage { id: String, role: String; content: String, tool_calls: List<ToolCall>, name: String, encrypted_value: String, metadata: Object, subagent_run_id: String }
    ToolMessage { id: String, role: String, content: Content, tool_call_id: String; error: String, encrypted_value: String, metadata: Object, subagent_run_id: String }
    ReasoningMessage { id: String, role: String, content: String; encrypted_value: String, metadata: Object, subagent_run_id: String }
    ToolCall { id: String, r#type: FunctionTag, function: Strict<FunctionCall>; encrypted_value: String, metadata: Object }
    FunctionCall { name: String, arguments: String; }
    TextPart { r#type: String, text: String; id: String, metadata: Box<RawValue> }
    /// `ImagePart`, `AudioPart`, `VideoPart`, `DocumentPart`.
    MediaPart { r#type: String, source: Source; id: String, metadata: Box<RawValue> }
    DataSource { r#type: String, value: String, mime_type: String; }
    UrlSource { r#type: String, value: String; mime_type: String }
    FileSource { r#type: String, value: String; mime_type: String, provider: String }
    Tool { name: String, description: String; parameters: Box<RawValue>, metadata: Object }
    Context { description: String, value: String; }
}

/// The only `type` of a tool call.
#[derive(Deserialize, Serialize)]
enum FunctionTag {
    #[serde(rename = "function")]
    Function,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Message {
    Instruction(InstructionMessage),
    User(UserMessage),
    Assistant(AssistantMessage),
    Tool(ToolMessage),
    Reasoning(ReasoningMessage),
}

/// The `content` of a `user` or `tool` message.
#[derive(Serialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Parts(Vec<Part>),
}

#[derive(Serialize)]
#[serde(untagged)]
enum Part {
    Text(TextPart),
    Media(MediaPart),
}

#[derive(Serialize)]
#[serde(untagged)]
enum Source {
    Data(DataSource),
    Url(UrlSource),
    File(FileSource),
}

/// An opaque JSON object. It keeps its text.
#[derive(Serialize)]
#[serde(transparent)]
struct Object(Box<RawValue>);

/// `T` from a JSON object only. A derived `Deserialize` also accepts a list of the values.
#[derive(Serialize)]
#[serde(transparent)]
struct Strict<T>(T);

#[derive(Serialize)]
#[serde(transparent)]
struct List<T>(Vec<T>);

/// Makes a `Deserialize` impl that reads the value as raw text first.
macro_rules! from_raw {
    ($($ty:ty $([$g:ident])? => $read:expr;)+) => {$(
        impl<'de $(, $g: DeserializeOwned)?> Deserialize<'de> for $ty {
            fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let raw = <&RawValue>::deserialize(d)?;
                let read: fn(&RawValue) -> Option<Self> = $read;
                read(raw).ok_or_else(|| de::Error::custom("not an AG-UI 1.0 value"))
            }
        }
    )+};
}

from_raw! {
    Object => |raw| raw.get().starts_with('{').then(|| Object(raw.to_owned()));
    Strict<T> [T] => |raw| object(raw).map(Strict);
    List<T> [T] => |raw| list(raw)?.into_iter().map(object).collect::<Option<_>>().map(List);
    Content => |raw| match raw.get().as_bytes().first() {
        Some(b'"') => serde_json::from_str(raw.get()).ok().map(Content::Text),
        _ => list(raw)?.into_iter().map(part).collect::<Option<_>>().map(Content::Parts),
    };
    Source => |raw| match tag(raw, "type")?.as_str() {
        "data" => object(raw).map(Source::Data),
        "url" => object(raw).map(Source::Url),
        "file" => object(raw).map(Source::File),
        _ => None,
    };
}

fn part(raw: &RawValue) -> Option<Part> {
    match tag(raw, "type")?.as_str() {
        "text" => object(raw).map(Part::Text),
        "image" | "audio" | "video" | "document" => object(raw).map(Part::Media),
        _ => None,
    }
}

/// `None` for an `activity` message: AG-UI 1.0 tells the client to remove it before it sends a run.
fn message(raw: &RawValue, rules: &InputRules) -> Result<Option<Message>, InputError> {
    let role = tag(raw, "role").ok_or(InputError::Invalid("messages"))?;
    let message = match role.as_str() {
        "system" | "developer" if rules.allow_system_messages => object(raw).map(Message::Instruction),
        "user" => object(raw).map(Message::User),
        "assistant" => object(raw).map(Message::Assistant),
        "tool" => object(raw).map(Message::Tool),
        "activity" => return Ok(None),
        "reasoning" => object(raw).map(Message::Reasoning),
        _ => return Err(InputError::Role { role: sanitize_name(&role) }),
    };
    message.map(Some).ok_or(InputError::Invalid("messages"))
}

impl Message {
    fn id(&self) -> &str {
        match self {
            Self::Instruction(m) => &m.id,
            Self::User(m) => &m.id,
            Self::Assistant(m) => &m.id,
            Self::Tool(m) => &m.id,
            Self::Reasoning(m) => &m.id,
        }
    }

    fn tool_calls(&self) -> &[ToolCall] {
        match self {
            Self::Assistant(m) => m.tool_calls.as_ref().map_or(&[], |l| &l.0),
            _ => &[],
        }
    }
}

/// The mark of `ag_ui_strands` for the messages of a subagent: `<call id>::<id>`.
const SUBAGENT_ID_SEPARATOR: &str = "::";

/// Each tool call needs a result after it (spec 8.3). An agent that trusts the history can run a call
/// that has no result, with no approval. Adapters also remove or merge messages before they make the
/// history, so the rule refuses each form in which a result can go away while its call stays.
fn check_tool_calls(messages: &[Message]) -> Result<(), InputError> {
    // The place of the message of each call.
    let mut calls: HashMap<&str, usize> = HashMap::new();
    let mut id_uses: HashMap<&str, usize> = HashMap::new();
    for (at, message) in messages.iter().enumerate() {
        *id_uses.entry(message.id()).or_default() += 1;
        for call in message.tool_calls() {
            if call.id.is_empty() {
                return Err(InputError::EmptyToolCallId);
            }
            if calls.insert(&call.id, at).is_some() {
                return Err(InputError::RepeatedToolCall { id: sanitize_name(&call.id) });
            }
        }
    }

    let mut answered: HashSet<&str> = HashSet::new();
    for (at, message) in messages.iter().enumerate() {
        let Message::Tool(m) = message else { continue };
        let call_id = m.tool_call_id.as_str();
        if call_id.is_empty() {
            return Err(InputError::EmptyToolCallId);
        }
        let call = calls.get(call_id);
        if let Some(call_at) = call {
            if at < *call_at {
                return Err(InputError::ToolResultBeforeCall { id: sanitize_name(call_id) });
            }
            answered.insert(call_id);
        }
        // Strands compares only the text before the first separator with the call ids.
        if let Some((parent, _)) = m.id.split_once(SUBAGENT_ID_SEPARATOR)
            && calls.contains_key(parent)
            && call_id.split_once(SUBAGENT_ID_SEPARATOR).map(|(p, _)| p) != Some(parent)
        {
            return Err(InputError::SubagentMessageId { id: sanitize_name(parent) });
        }
        // LangGraph keeps one message for each id. Only the message of the call can have the id too:
        // then the result replaces the call.
        let shared_with_call = call.is_some_and(|call_at| messages[*call_at].id() == m.id);
        if id_uses[m.id.as_str()] > 1 + usize::from(shared_with_call) {
            return Err(InputError::RepeatedToolMessage { id: sanitize_name(&m.id) });
        }
    }

    let mut all = messages.iter().flat_map(Message::tool_calls);
    match all.find(|call| !answered.contains(call.id.as_str())) {
        Some(call) => Err(InputError::ToolCallWithoutResult { id: sanitize_name(&call.id) }),
        None => Ok(()),
    }
}

/// Gives each result the `subagentRunId` of its call. A result can name the run that executed the
/// tool, so a difference is permitted. But Strands (`subagent_visibility = "attributed"`) and LangGraph
/// drop each message with this field, and a call must not stay without its result.
fn align_subagents(messages: &mut [Message]) -> Result<(), InputError> {
    let mut subagents: HashMap<String, Option<Rc<str>>> = HashMap::new();
    let mut copied = 0;
    for message in messages {
        match message {
            Message::Assistant(m) => {
                // One copy for all calls of the message.
                let subagent: Option<Rc<str>> = m.subagent_run_id.as_deref().map(Rc::from);
                for call in m.tool_calls.iter().flat_map(|l| &l.0) {
                    subagents.insert(call.id.clone(), subagent.clone());
                }
            }
            Message::Tool(m) => {
                let Some(of_call) = subagents.get(&m.tool_call_id).filter(|s| s.as_deref() != m.subagent_run_id.as_deref()) else {
                    continue;
                };
                if let Some(value) = of_call {
                    let json = serde_json::to_string(&**value).map_err(|_| InputError::Invalid("subagentRunId"))?;
                    copied += json.len() + r#","subagentRunId":"#.len();
                    if copied > MAX_COPIED_BYTES {
                        return Err(InputError::Invalid("subagentRunId"));
                    }
                }
                m.subagent_run_id = of_call.as_deref().map(str::to_owned);
            }
            _ => {}
        }
    }
    Ok(())
}

fn id(raw: Option<&RawValue>, name: &'static str) -> Result<String, InputError> {
    let value = text(raw.ok_or(InputError::Missing(name))?, name)?;
    if value.is_empty() || value.len() > MAX_ID_BYTES {
        return Err(InputError::IdLength(name));
    }
    Ok(value)
}

fn text(raw: &RawValue, name: &'static str) -> Result<String, InputError> {
    serde_json::from_str(raw.get()).map_err(|_| InputError::Invalid(name))
}

fn items<'a>(raw: &'a RawValue, name: &'static str) -> Result<Vec<&'a RawValue>, InputError> {
    list(raw).ok_or(InputError::Invalid(name))
}

fn objects<T: DeserializeOwned>(raw: &RawValue, name: &'static str) -> Result<Vec<T>, InputError> {
    items(raw, name)?.into_iter().map(object).collect::<Option<_>>().ok_or(InputError::Invalid(name))
}

fn list(raw: &RawValue) -> Option<Vec<&RawValue>> {
    serde_json::from_str(raw.get()).ok()
}

fn object<T: DeserializeOwned>(raw: &RawValue) -> Option<T> {
    if !raw.get().starts_with('{') {
        return None;
    }
    serde_json::from_str(raw.get()).ok()
}

/// The text value of one member of an object.
fn tag(raw: &RawValue, name: &str) -> Option<String> {
    let members: Members<'_> = serde_json::from_str(raw.get()).ok()?;
    let value = members.0.into_iter().find(|(key, _)| key == name)?.1;
    serde_json::from_str(value.get()).ok()
}

/// The members of one JSON object, in order, with the text of each value. A duplicate key is an
/// error.
pub(super) struct Members<'a>(pub(super) Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for Members<'de> {
    fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Members<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut seen = HashSet::new();
                let mut out = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, &'de RawValue>()? {
                    if !seen.insert(key.clone()) {
                        return Err(de::Error::custom("duplicate key"));
                    }
                    out.push((key, value));
                }
                Ok(Members(out))
            }
        }
        d.deserialize_map(V)
    }
}

/// Walks the whole body and finds a duplicate key at each depth. It also decodes each text, so the
/// raw values that pass later hold no invalid escape. serde_json stops at a depth of 128, and it refuses
/// a number over the range of an f64, as `parse_value_strict` does: agents read it as infinity or fail.
fn check_keys(body: &[u8]) -> Result<(), InputError> {
    let duplicate = Cell::new(false);
    let mut de = serde_json::Deserializer::from_slice(body);
    let walked = Walk(&duplicate).deserialize(&mut de).and_then(|()| de.end());
    match walked {
        Ok(()) => Ok(()),
        Err(_) if duplicate.get() => Err(InputError::DuplicateKey),
        Err(_) => Err(InputError::InvalidJson),
    }
}

#[derive(Clone, Copy)]
struct Walk<'a>(&'a Cell<bool>);

impl<'de> DeserializeSeed<'de> for Walk<'_> {
    type Value = ();
    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Walk<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
    fn visit_str<E>(self, _: &str) -> Result<(), E> {
        Ok(())
    }
    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq.next_element_seed(self)?.is_some() {}
        Ok(())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut seen = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(key) {
                self.0.set(true);
                return Err(de::Error::custom("duplicate key"));
            }
            map.next_value_seed(self)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::super::thread::{EntryPath, ThreadKey, ThreadParts};
    use super::*;
    use crate::debug_guard::assert_no_debug;

    // Holds content of the caller.
    assert_no_debug!(RunInput, Message, Members<'static>);

    fn bound() -> BoundThreadId {
        let parts = ThreadParts {
            path: EntryPath::Interactive,
            org: Uuid::nil(),
            principal: Uuid::nil(),
            agent: Uuid::nil(),
            thread_id: "t",
        };
        ThreadKey::from_bytes(&[1; 32]).unwrap().bind(&parts)
    }

    fn parse(body: &str) -> Result<RunInput, InputError> {
        parse_run_input(body.as_bytes(), &InputRules::default())
    }

    fn sent(body: &Value) -> Value {
        let input = parse(&body.to_string()).unwrap_or_else(|e| panic!("{e}: {body}"));
        serde_json::from_slice(&input.to_body(&bound())).unwrap()
    }

    fn error(body: &Value) -> InputError {
        parse(&body.to_string()).err().unwrap_or_else(|| panic!("accepted: {body}"))
    }

    fn with_messages(messages: Value) -> Value {
        json!({"threadId": "t", "runId": "r", "messages": messages})
    }

    fn call(id: &str) -> Value {
        json!({"id": "a", "role": "assistant", "toolCalls": [{"id": id, "type": "function", "function": {"name": "f", "arguments": "{}"}}]})
    }

    fn result(id: &str) -> Value {
        json!({"id": "b", "role": "tool", "toolCallId": id, "content": "ok"})
    }

    #[test]
    fn the_least_body_gets_the_bound_thread_id() {
        let input = parse(r#"{"threadId":"mine","runId":"r","messages":[]}"#).ok().unwrap();
        assert_eq!((input.thread_id(), input.run_id()), ("mine", "r"));
        assert_eq!(input.dropped().header_value(), None);
        let body = String::from_utf8(input.to_body(&bound())).unwrap();
        assert_eq!(body, format!(r#"{{"threadId":"{}","runId":"r","messages":[]}}"#, bound()));
    }

    /// Each field of the field table of spec 8.3 passes with its value.
    #[test]
    fn each_field_of_the_table_passes() {
        let media = |kind: &str, source: Value| json!({"type": kind, "id": "p", "source": source, "metadata": [1]});
        let body = json!({
            "threadId": "t", "runId": "r", "parentRunId": "p",
            "state": {"a": [null, 1]},
            "messages": [
                {"id": "1", "role": "user", "content": "hi", "name": "n", "encryptedValue": "e", "metadata": {"k": null}, "subagentRunId": "s"},
                {"id": "2", "role": "user", "content": [
                    {"type": "text", "text": "x", "id": "p", "metadata": 1},
                    media("image", json!({"type": "data", "value": "AA==", "mimeType": "image/png"})),
                    media("audio", json!({"type": "url", "value": "https://x.test/a", "mimeType": "audio/mpeg"})),
                    media("video", json!({"type": "file", "value": "f-1", "provider": "openai", "mimeType": "video/mp4"})),
                    media("document", json!({"type": "url", "value": "https://x.test/d"})),
                ]},
                {"id": "3", "role": "assistant", "content": "c", "name": "n", "encryptedValue": "e", "metadata": {}, "subagentRunId": "s",
                 "toolCalls": [{"id": "c1", "type": "function", "function": {"name": "f", "arguments": "{\"a\":1}"}, "encryptedValue": "e", "metadata": {"m": 1}}]},
                {"id": "4", "role": "tool", "content": [{"type": "text", "text": "x"}], "toolCallId": "c1", "error": "no", "encryptedValue": "e", "metadata": {}, "subagentRunId": "s"},
                {"id": "6", "role": "reasoning", "content": "why", "encryptedValue": "e", "metadata": {}, "subagentRunId": "s"},
            ],
            "tools": [{"name": "f", "description": "d", "parameters": {"type": "object"}, "metadata": {"m": 1}}],
            "context": [{"description": "d", "value": "v"}],
        });
        let mut want = body.clone();
        want["threadId"] = json!(bound().to_string());
        assert_eq!(sent(&body), want);
    }

    #[test]
    fn an_unknown_field_is_dropped_at_each_level() {
        let body = json!({
            "threadId": "t", "runId": "r", "x": 1,
            "messages": [
                {"id": "1", "role": "user", "content": [{"type": "text", "text": "x", "x": 1}, {"type": "image", "source": {"type": "url", "value": "u", "provider": "x"}}], "tool_calls": [], "toolCallId": 5},
                {"id": "2", "role": "assistant", "toolCalls": [{"id": "c", "type": "function", "x": 1, "function": {"name": "f", "arguments": "", "x": 1}}]},
                {"id": "3", "role": "tool", "toolCallId": "c", "content": "", "name": "x"},
            ],
            "tools": [{"name": "f", "description": "d", "x": 1}],
            "context": [{"description": "d", "value": "v", "x": 1}],
        });
        let got = sent(&body);
        assert!(!got.to_string().contains("\"x\":1"), "{got}");
        assert_eq!(
            got["messages"][0],
            json!({"id": "1", "role": "user", "content": [{"type": "text", "text": "x"}, {"type": "image", "source": {"type": "url", "value": "u"}}]})
        );
        assert!(got["messages"][2].get("name").is_none());
    }

    #[test]
    fn the_selectors_of_the_adapters_do_not_pass() {
        let body = json!({
            "threadId": "t", "runId": "r", "messages": [], "thread_id": "victim", "protocol_version": "1.0",
            "forwardedProps": {"command": {"resume": true}}, "forwarded_props": {"command": {"resume": true}}, "ThreadId": "victim",
        });
        assert_eq!(sent(&body), json!({"threadId": bound().to_string(), "runId": "r", "messages": []}));
        let input = parse(&body.to_string()).ok().unwrap();
        assert_eq!(input.dropped().header_value().unwrap(), "thread_id,protocol_version,forwardedProps,forwarded_props,ThreadId");
    }

    /// The agent gets the version of the gateway, and never the text of the client.
    #[test]
    fn the_agent_gets_the_version_that_the_gateway_speaks() {
        let with = |version: Value| {
            let mut body = with_messages(json!([]));
            body["protocolVersion"] = version;
            body
        };
        assert!(sent(&with_messages(json!([]))).get("protocolVersion").is_none());
        assert!(sent(&with(json!(null))).get("protocolVersion").is_none());
        // AG-UI 1.0: a value that is not `MAJOR.MINOR` does not stop the run.
        for version in [
            "1.0",
            "1.1",
            "1.10",
            "01.0",
            "1.99999999999999999999",
            "",
            "1",
            "latest",
            "1.0.0",
            "1.x",
            " 1.0",
            "2.",
            "1.0\", \"resume\": [\"",
        ] {
            let body = with(json!(version));
            assert_eq!(sent(&body)["protocolVersion"], "1.0", "{version}");
            assert!(parse(&body.to_string()).ok().unwrap().dropped().is_empty());
        }
        for version in ["0.9", "2.0", "10.0", "11.1", "99999999999999999999.0"] {
            assert_eq!(error(&with(json!(version))), InputError::ProtocolVersion, "{version}");
        }
        for wrong in [json!(1.0), json!(["1.0"]), json!({"v": "1.0"}), json!(true)] {
            assert_eq!(error(&with(wrong)), InputError::Invalid("protocolVersion"));
        }
    }

    #[test]
    fn thread_id_does_not_replace_the_thread_id_field() {
        assert_eq!(error(&json!({"thread_id": "t", "runId": "r", "messages": []})), InputError::Missing("threadId"));
    }

    #[test]
    fn the_necessary_fields() {
        assert_eq!(error(&json!({"runId": "r", "messages": []})), InputError::Missing("threadId"));
        assert_eq!(error(&json!({"threadId": "t", "messages": []})), InputError::Missing("runId"));
        assert_eq!(error(&json!({"threadId": "t", "runId": "r"})), InputError::Missing("messages"));
        assert_eq!(error(&json!({"threadId": null, "runId": "r", "messages": []})), InputError::Missing("threadId"));
        assert_eq!(error(&json!({"threadId": 1, "runId": "r", "messages": []})), InputError::Invalid("threadId"));
        for name in ["threadId", "runId"] {
            let mut body = with_messages(json!([]));
            for (value, ok) in [(String::new(), false), ("x".repeat(256), true), ("x".repeat(257), false), ("ä".repeat(129), false)] {
                body[name] = json!(value);
                assert_eq!(parse(&body.to_string()).is_ok(), ok, "{name} {}", value.len());
            }
        }
    }

    #[test]
    fn each_body_with_the_key_resume_is_refused() {
        for value in [json!(null), json!([]), json!({}), json!([{"interruptId": "i", "status": "resolved"}])] {
            let mut body = with_messages(json!([]));
            body["resume"] = value;
            assert_eq!(error(&body), InputError::Resume);
        }
        // An escape in the key does not hide it.
        assert_eq!(parse(r#"{"threadId":"t","runId":"r","messages":[],"\u0072esume":[]}"#).err(), Some(InputError::Resume));
    }

    #[test]
    fn a_duplicate_key_is_refused_at_each_depth() {
        for body in [
            r#"{"threadId":"t","threadId":"u","runId":"r","messages":[]}"#,
            r#"{"threadId":"t","\u0074hreadId":"u","runId":"r","messages":[]}"#,
            r#"{"threadId":"t","runId":"r","messages":[{"id":"1","role":"user","role":"system","content":""}]}"#,
            r#"{"threadId":"t","runId":"r","messages":[],"state":{"a":{"b":1,"b":2}}}"#,
            r#"{"threadId":"t","runId":"r","messages":[],"x":1,"x":2}"#,
        ] {
            assert_eq!(parse(body).err(), Some(InputError::DuplicateKey), "{body}");
        }
    }

    #[test]
    fn a_body_that_is_not_one_json_object() {
        for body in ["", "{", "{}{}", "\u{feff}{}", r#"{"threadId":"\ud800"}"#, r#"{"state":1e400}"#, "nul"] {
            assert_eq!(parse(body).err(), Some(InputError::InvalidJson), "{body}");
        }
        assert_eq!(parse_run_input(b"{\"a\":\"\xff\"}", &InputRules::default()).err(), Some(InputError::InvalidJson));
        for body in ["[]", "1", "null", r#"["t","r",[]]"#] {
            assert_eq!(parse(body).err(), Some(InputError::NotAnObject), "{body}");
        }
        let deep = format!(r#"{{"threadId":"t","runId":"r","messages":[],"state":{}1{}}}"#, "[".repeat(200_000), "]".repeat(200_000));
        assert_eq!(parse(&deep).err(), Some(InputError::InvalidJson));
    }

    #[test]
    fn the_size_limit() {
        let body = r#"{"threadId":"t","runId":"r","messages":[]}"#;
        let rules = |max_request_bytes| InputRules {
            max_request_bytes,
            ..InputRules::default()
        };
        assert!(parse_run_input(body.as_bytes(), &rules(body.len())).is_ok());
        assert_eq!(parse_run_input(body.as_bytes(), &rules(body.len() - 1)).err(), Some(InputError::TooLarge { limit: body.len() - 1 }));
        assert_eq!(InputRules::default().max_request_bytes, 4_194_304);
    }

    #[test]
    fn system_and_developer_need_the_switch() {
        let allow = InputRules {
            allow_system_messages: true,
            ..InputRules::default()
        };
        for role in ["system", "developer"] {
            let body = with_messages(json!([{"id": "1", "role": role, "content": "x", "name": "n"}]));
            assert_eq!(error(&body), InputError::Role { role: role.into() });
            assert!(parse_run_input(body.to_string().as_bytes(), &allow).is_ok());
        }
        for role in ["System", "function", "root\r\nx: y"] {
            let body = with_messages(json!([{"id": "1", "role": role, "content": "x"}]));
            assert_eq!(parse_run_input(body.to_string().as_bytes(), &allow).err(), Some(InputError::Role { role: sanitize_name(role) }));
        }
    }

    #[test]
    fn a_known_field_with_a_wrong_type_is_refused() {
        for message in [
            json!("x"),
            json!(["1", "user", "x"]),
            json!({"id": "1", "content": "x"}),
            json!({"id": 1, "role": "user", "content": "x"}),
            json!({"role": "user", "content": "x"}),
            json!({"id": "1", "role": "user"}),
            json!({"id": "1", "role": "user", "content": [{"type": "binary", "data": "x"}]}),
            json!({"id": "1", "role": "user", "content": [{"type": "image", "source": {"type": "s3", "value": "x"}}]}),
            json!({"id": "1", "role": "user", "content": [{"type": "image", "source": {"type": "data", "value": "x"}}]}),
            json!({"id": "1", "role": "user", "content": "x", "metadata": []}),
            json!({"id": "1", "role": "assistant", "content": [{"type": "text", "text": "x"}]}),
            json!({"id": "1", "role": "assistant", "toolCalls": [{"id": "c", "type": "custom", "function": {"name": "f", "arguments": ""}}]}),
            json!({"id": "1", "role": "assistant", "toolCalls": [{"id": "c", "type": "function", "function": ["f", ""]}]}),
            json!({"id": "1", "role": "assistant", "toolCalls": [{"id": "c", "type": "function", "function": {"name": "f", "arguments": {}}}]}),
        ] {
            assert_eq!(error(&with_messages(json!([message]))), InputError::Invalid("messages"));
        }
        for (name, value) in [("tools", json!([{"name": "f"}])), ("tools", json!({})), ("context", json!([{"value": "v"}])), ("parentRunId", json!(1))] {
            let mut body = with_messages(json!([]));
            body[name] = value;
            assert_eq!(error(&body), InputError::Invalid(name));
        }
    }

    #[test]
    fn null_in_an_optional_field_is_left_out() {
        let body = json!({
            "threadId": "t", "runId": "r", "parentRunId": null, "state": null, "context": null,
            "messages": [{"id": "1", "role": "assistant", "content": null, "toolCalls": null, "name": null}],
            "tools": [{"name": "f", "description": "d", "parameters": null}],
        });
        let want = json!({
            "threadId": bound().to_string(), "runId": "r",
            "messages": [{"id": "1", "role": "assistant"}],
            "tools": [{"name": "f", "description": "d"}],
        });
        assert_eq!(sent(&body), want);
    }

    #[test]
    fn numbers_keep_their_text() {
        let state = r#"{"a":1.0,"b":12345678901234567890123,"c":1E2,"d":-0,"e":0.10000000000000000001}"#;
        let input = parse(&format!(r#"{{"threadId":"t","runId":"r","messages":[],"state":{state}}}"#)).ok().unwrap();
        assert!(String::from_utf8(input.to_body(&bound())).unwrap().contains(state));
    }

    #[test]
    fn the_tool_call_rule() {
        let no_result = InputError::ToolCallWithoutResult { id: "X".into() };
        let repeated = InputError::RepeatedToolCall { id: "X".into() };
        let before = InputError::ToolResultBeforeCall { id: "X".into() };
        let user = json!({"id": "u", "role": "user", "content": "x"});
        let twice = json!({"id": "a", "role": "assistant", "toolCalls": [call("X")["toolCalls"][0], call("X")["toolCalls"][0]]});
        for (messages, want) in [
            (json!([call("X")]), no_result.clone()),
            (json!([call("X"), user]), no_result.clone()),
            (json!([call("X"), result("Y")]), no_result),
            // "The tool call id of an approved call" of the spike.
            (json!([call("X"), result("X"), call("X")]), repeated.clone()),
            (json!([call("X"), result("X"), call("X"), result("X")]), repeated.clone()),
            (json!([twice, result("X")]), repeated),
            (json!([result("X"), call("X")]), before.clone()),
            (json!([result("X"), call("X"), result("X")]), before),
        ] {
            assert_eq!(error(&history(messages.as_array().unwrap())), want, "{messages}");
        }
        for messages in [json!([call("X"), result("X")]), json!([call("X"), user, result("X"), call("Y"), result("Y")]), json!([result("X")])] {
            assert!(parse(&history(messages.as_array().unwrap()).to_string()).is_ok(), "{messages}");
        }
    }

    /// A list of messages, each with an `id` of its own, except where a message has one.
    fn history(messages: &[Value]) -> Value {
        let mut messages = messages.to_vec();
        for (i, m) in messages.iter_mut().enumerate() {
            if m["id"] == "a" || m["id"] == "b" {
                m["id"] = json!(format!("m{i}"));
            }
        }
        with_messages(json!(messages))
    }

    fn with(mut message: Value, field: &str, value: &str) -> Value {
        message[field] = json!(value);
        message
    }

    /// Adapters drop the messages of a subagent. The call and its result must go or stay together.
    #[test]
    fn a_result_gets_the_subagent_of_its_call() {
        let sub = |m, s| with(m, "subagentRunId", s);
        for (messages, want) in [
            (vec![call("X"), sub(result("X"), "s")], None),
            (vec![call("X"), sub(result("X"), "")], None),
            (vec![sub(call("X"), "s"), result("X")], Some("s")),
            (vec![sub(call("X"), "s"), sub(result("X"), "t")], Some("s")),
            (vec![sub(call("X"), ""), result("X")], Some("")),
            (vec![sub(call("X"), "s"), sub(result("X"), "s")], Some("s")),
            (vec![call("X"), result("X"), sub(result("X"), "s")], None),
        ] {
            let got = sent(&history(&messages));
            for m in got["messages"].as_array().unwrap() {
                assert_eq!(m.get("subagentRunId").and_then(Value::as_str), want, "{messages:?}");
            }
        }
        // A result with no call in the history keeps its value.
        assert_eq!(sent(&history(&[sub(result("X"), "s")]))["messages"][0]["subagentRunId"], "s");
    }

    /// One long value and many results of one call must not make a body of any size.
    #[test]
    fn the_copies_of_a_subagent_run_id_have_a_limit() {
        let body = |tag: &str, results: usize| {
            let mut messages = vec![with(call("X"), "subagentRunId", tag)];
            messages.extend((0..results).map(|_| result("X")));
            history(&messages)
        };
        assert!(parse(&body(&"s".repeat(36), 1000).to_string()).is_ok());
        for (tag, results) in [("s".repeat(100_000), 20), ("\u{1}".repeat(20_000), 20)] {
            assert_eq!(error(&body(&tag, results)), InputError::Invalid("subagentRunId"));
        }
    }

    /// `ag_ui_strands` drops a message with the id `<call id>::...` as a message of a subagent.
    #[test]
    fn a_tool_message_id_does_not_hide_a_result() {
        let want = InputError::SubagentMessageId { id: "X".into() };
        for messages in [
            vec![call("X"), with(result("X"), "id", "X::1")],
            vec![call("X"), with(result("X"), "id", "X::")],
            vec![call("X"), result("X"), call("Y"), with(result("Y"), "id", "X::Y")],
            // The call of the prefix can come later.
            vec![call("Y"), with(result("Y"), "id", "X::Y"), call("X"), result("X")],
        ] {
            assert_eq!(error(&history(&messages)), want, "{messages:?}");
        }
        for messages in [
            vec![call("X"), call("X::y"), with(result("X::y"), "id", "X::y::result"), result("X")],
            vec![call("X"), with(result("X"), "id", "Z::1")],
            vec![call("X"), with(result("X"), "id", "X:1")],
        ] {
            assert!(parse(&history(&messages).to_string()).is_ok(), "{messages:?}");
        }
    }

    /// LangGraph keeps one message for each id, at the place of the first one. So a repeated id can
    /// remove a result, or move it before its call.
    #[test]
    fn a_tool_message_id_is_not_the_id_of_a_different_message() {
        let user = |id: &str| json!({"id": id, "role": "user", "content": "x"});
        let want = InputError::RepeatedToolMessage { id: "t".into() };
        let t = |m| with(m, "id", "t");
        for messages in [
            vec![user("t"), call("X"), t(result("X"))],
            vec![call("X"), t(result("X")), user("t")],
            vec![call("X"), call("Y"), t(result("X")), t(result("Y"))],
            vec![t(call("Y")), call("X"), t(result("X")), result("Y")],
        ] {
            assert_eq!(error(&history(&messages)), want, "{messages:?}");
        }
        // An AG-UI client can give a call message and its result the tool call id as their id.
        for messages in [vec![t(call("X")), t(result("X"))], vec![user("u"), user("u"), call("X"), t(result("X"))]] {
            assert!(parse(&history(&messages).to_string()).is_ok(), "{messages:?}");
        }
    }

    #[test]
    fn an_empty_tool_call_id_is_refused() {
        for messages in [vec![call(""), result("")], vec![result("")]] {
            assert_eq!(error(&history(&messages)), InputError::EmptyToolCallId);
        }
    }

    /// AG-UI 1.0 tells the client to remove them. The tool call rule applies to the rest.
    #[test]
    fn an_activity_message_is_dropped() {
        let activity = json!({"id": "t", "role": "activity", "activityType": "PLAN", "content": {"steps": []}});
        let messages = history(&[activity.clone(), call("X"), with(result("X"), "id", "t")]);
        let got = sent(&messages);
        assert_eq!(got["messages"], json!([messages["messages"][1], messages["messages"][2]]));
        assert_eq!(error(&history(&[call("X"), activity])), InputError::ToolCallWithoutResult { id: "X".into() });
    }

    #[test]
    fn an_error_text_holds_a_clean_id_only() {
        let text = error(&with_messages(json!([call(&format!("x\r\n{}", "é".repeat(500)))]))).to_string();
        assert!(text.is_ascii() && text.len() < 200 && !text.contains(['\r', '\n']), "{text}");
    }

    #[test]
    fn the_dropped_names_have_a_limit_and_are_safe_in_a_header() {
        let mut body = with_messages(json!([]));
        body["bad\r\nname,é"] = json!(1);
        body[""] = json!(1);
        for i in 0..5000 {
            body[format!("key-{i}")] = json!(1);
        }
        let input = parse(&body.to_string()).ok().unwrap();
        let value = input.dropped().header_value().unwrap();
        assert!(value.starts_with("bad__name___,_,key-0,"), "{value}");
        assert!(value.len() < MAX_DROPPED_BYTES + 16);
        assert!(value.ends_with(&format!(",+{}", input.dropped().omitted())));
        assert_eq!(input.dropped().names().len() + input.dropped().omitted(), 5002);
    }
}
