// SPDX-License-Identifier: Apache-2.0

//! The bodies, the queries and the answers of the REST agent API (SMA-852 spec §6.5).

use axum::body::Bytes;
use axum::extract::{FromRequest, Request};
use axum::response::{IntoResponse, Response};
use paigasus_agent_host_core::context::{Compaction, ContextPolicyPatch, PromptCache};
use paigasus_agent_host_core::registry::{AgentRecord, AgentWrite, InboxRecord};
use paigasus_kernel::resource_name::Prn;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use uuid::Uuid;

use super::error::AgentApiError;
use crate::adapters::http::error::ApiError;
use crate::application::agents::AdminError;
use crate::application::auth::{IAM_SERVICE, ORGANIZATION};

/// The body of `POST /v1/agents`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBody {
    pub org: String,
    pub name: String,
    pub model: String,
    pub instructions: String,
    pub tools: Vec<String>,
    #[serde(default)]
    pub context: ContextBody,
    /// Absent keeps the stored list on an update. `[]` clears it.
    #[serde(default)]
    pub egress_domains: Option<Vec<String>>,
}

impl CreateBody {
    /// The fields that the caller sets.
    pub fn write(&self) -> Result<AgentWrite, AdminError> {
        write(&self.name, &self.model, &self.instructions, &self.tools, &self.context, self.egress_domains.as_ref())
    }
}

/// The body of `PATCH /v1/agents/{agent}`: the version that the caller read and a full replace.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateBody {
    pub version: u64,
    pub name: String,
    pub model: String,
    pub instructions: String,
    pub tools: Vec<String>,
    #[serde(default)]
    pub context: ContextBody,
    /// Absent keeps the stored list on an update. `[]` clears it.
    #[serde(default)]
    pub egress_domains: Option<Vec<String>>,
}

impl UpdateBody {
    /// The fields that the caller sets.
    pub fn write(&self) -> Result<AgentWrite, AdminError> {
        write(&self.name, &self.model, &self.instructions, &self.tools, &self.context, self.egress_domains.as_ref())
    }
}

/// The context policy in a body. An absent object or an absent field keeps the stored value on an
/// update and gets the default on a create.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextBody {
    /// Read as a JSON value, so a wrong value is the invalid field `context.prompt_cache` and not a
    /// schema error. This is the answer of gRPC. A `null` is an absent field.
    pub prompt_cache: Option<Value>,
    pub overhead_budget_tokens: Option<u32>,
    /// Read as a JSON value, as `prompt_cache` is. A wrong value is the invalid field
    /// `context.compaction`. A `null` is an absent field.
    pub compaction: Option<Value>,
    /// Absent keeps the stored value, `null` clears it (the threshold is then three fifths of the
    /// input room) and a number sets it. This differs on purpose from `prompt_cache`, where `null`
    /// is an absent field.
    #[serde(default, deserialize_with = "present")]
    pub compact_at_tokens: Option<Option<u32>>,
    pub verbatim_runs: Option<u32>,
    pub summary_max_tokens: Option<u32>,
}

/// Wrap a present value in `Some`, so a `null` becomes `Some(None)`. An absent key stays `None`
/// through `#[serde(default)]`.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// The body of `POST /v1/agents/{agent}/inboxes`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindBody {
    pub principal: String,
}

/// The query of `GET /v1/agents`. Each value is read by hand, so a bad value is an answer in the
/// error envelope.
#[derive(Debug, Default, Deserialize)]
pub struct ListQuery {
    pub org: Option<String>,
    pub include_archived: Option<String>,
    pub page_size: Option<String>,
    pub page_token: Option<String>,
}

/// The query of `GET /v1/agents/{agent}/inboxes`.
#[derive(Debug, Default, Deserialize)]
pub struct PageQuery {
    pub page_size: Option<String>,
    pub page_token: Option<String>,
}

fn write(name: &str, model: &str, instructions: &str, tools: &[String], context: &ContextBody, egress_domains: Option<&Vec<String>>) -> Result<AgentWrite, AdminError> {
    let prompt_cache = match &context.prompt_cache {
        None => None,
        Some(value) => Some(value.as_str().and_then(PromptCache::parse).ok_or(AdminError::InvalidField("context.prompt_cache"))?),
    };
    let compaction = match &context.compaction {
        None => None,
        Some(value) => Some(value.as_str().and_then(Compaction::parse).ok_or(AdminError::InvalidField("context.compaction"))?),
    };
    Ok(AgentWrite {
        name: name.to_owned(),
        model_id: model.to_owned(),
        instructions: instructions.to_owned(),
        tool_names: tools.to_vec(),
        context: ContextPolicyPatch {
            prompt_cache,
            overhead_budget_tokens: context.overhead_budget_tokens,
            compaction,
            compact_at_tokens: context.compact_at_tokens,
            verbatim_runs: context.verbatim_runs,
            summary_max_tokens: context.summary_max_tokens,
        },
        egress_domains: egress_domains.cloned(),
    })
}

/// The page size of a query. Absent is `0`, which means the default. A value that is not a
/// non-negative integer is [`AdminError::InvalidPagination`].
pub fn page_size(raw: Option<&str>) -> Result<u32, AgentApiError> {
    raw.map_or(Ok(0), |v| v.parse::<u32>().map_err(|_| AgentApiError(AdminError::InvalidPagination)))
}

/// The `include_archived` flag of a query. Absent is `false`. Any other value than `true` or
/// `false` is [`AdminError::InvalidQueryParameter`], as a duplicate key is.
pub fn include_archived(raw: Option<&str>) -> Result<bool, AgentApiError> {
    match raw {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(AgentApiError(AdminError::InvalidQueryParameter)),
    }
}

/// The org of an org PRN. Any other PRN, and a string that is no PRN, is the invalid field `org`.
pub fn parse_org_prn(raw: &str) -> Result<Uuid, AgentApiError> {
    let invalid = || AgentApiError(AdminError::InvalidField("org"));
    let prn = Prn::parse(raw).map_err(|_| invalid())?;
    if prn.service() != IAM_SERVICE || !prn.region().is_empty() || prn.org().is_some() || prn.resource_type() != ORGANIZATION {
        return Err(invalid());
    }
    Ok(prn.resource_id())
}

/// The PRN of an org.
pub(crate) fn org_prn(org: Uuid) -> String {
    Prn::build(IAM_SERVICE, "", None, ORGANIZATION, org).expect("static organization PRN parts are valid").canonical()
}

/// A JSON body, read by hand. A body that is not JSON is `invalid-request-body`, JSON of the wrong
/// shape is `invalid-request-schema`, and a body over the limit is `request-too-large`. Each one
/// answers in the error envelope.
pub struct JsonBody<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for JsonBody<T> {
    type Rejection = Response;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = Bytes::from_request(req, state).await.map_err(|rejection| {
            if rejection.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE {
                ApiError::RequestTooLarge.into_response()
            } else {
                ApiError::BadRequestBody.into_response()
            }
        })?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| AgentApiError(AdminError::InvalidRequestBody).into_response())?;
        serde_json::from_value(value).map(JsonBody).map_err(|_| AgentApiError(AdminError::InvalidRequestSchema).into_response())
    }
}

/// The JSON answer of an agent.
pub fn agent_json(record: &AgentRecord) -> Value {
    let def = &record.definition;
    json!({
        "agent": def.id.as_prn().canonical(),
        "org": org_prn(def.id.org()),
        "name": def.name,
        "model": def.model_id,
        "instructions": def.instructions,
        "tools": def.tool_names,
        "context": {
            "prompt_cache": def.context.prompt_cache.as_str(),
            "overhead_budget_tokens": def.context.overhead_budget_tokens,
            "compaction": def.context.compaction.as_str(),
            "compact_at_tokens": def.context.compact_at_tokens,
            "verbatim_runs": def.context.verbatim_runs,
            "summary_max_tokens": def.context.summary_max_tokens,
        },
        "egress_domains": record.egress_domains,
        "version": record.version,
        "created_at": record.created_at.to_string(),
        "updated_at": record.updated_at.to_string(),
        "archived_at": record.archived_at.map(|t| t.to_string()),
    })
}

/// The JSON answer of an inbox.
pub fn inbox_json(record: &InboxRecord) -> Value {
    let inbox = &record.inbox;
    json!({
        "inbox": inbox.id().as_prn().canonical(),
        "agent": inbox.agent().as_prn().canonical(),
        "principal": inbox.principal().as_prn().canonical(),
        "created_at": inbox.created_at().to_string(),
        "agent_archived_at": record.agent_archived_at.map(|t| t.to_string()),
    })
}

/// A page: `{"items":[…],"next_page_token":"…"|null}`.
pub fn page_json(items: Vec<Value>, next: Option<String>) -> Value {
    json!({ "items": items, "next_page_token": next })
}

#[cfg(test)]
mod tests {
    use paigasus_agent_host_core::agent::AgentDefinition;
    use paigasus_agent_host_core::context::{Compaction, ContextPolicy};
    use paigasus_agent_host_core::ids::AgentId;

    use super::*;

    fn create(extra: Value) -> Result<CreateBody, serde_json::Error> {
        let mut body = json!({ "org": "o", "name": "n", "model": "m", "instructions": "i", "tools": [] });
        if let (Some(map), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
            map.extend(extra.clone());
        }
        serde_json::from_value(body)
    }

    #[test]
    fn an_absent_context_is_an_empty_patch() {
        let write = create(json!({})).expect("parses").write().expect("valid");
        assert_eq!(write.context, ContextPolicyPatch::default());
        let write = create(json!({ "context": {} })).expect("parses").write().expect("valid");
        assert_eq!(write.context, ContextPolicyPatch::default());
    }

    #[test]
    fn a_context_with_one_field_sets_only_that_field() {
        let write = create(json!({ "context": { "prompt_cache": "1h" } })).expect("parses").write().expect("valid");
        assert_eq!(
            write.context,
            ContextPolicyPatch {
                prompt_cache: Some(PromptCache::OneHour),
                overhead_budget_tokens: None,
                ..ContextPolicyPatch::default()
            }
        );
        let write = create(json!({ "context": { "overhead_budget_tokens": 800 } })).expect("parses").write().expect("valid");
        assert_eq!(
            write.context,
            ContextPolicyPatch {
                prompt_cache: None,
                overhead_budget_tokens: Some(800),
                ..ContextPolicyPatch::default()
            }
        );
    }

    /// A `null` field is an absent field. A `null` context is a schema error.
    #[test]
    fn a_null_field_is_absent_and_a_null_context_is_refused() {
        let update = |context: Value| serde_json::from_value::<UpdateBody>(json!({ "version": 1, "name": "n", "model": "m", "instructions": "i", "tools": [], "context": context }));
        let stored = ContextPolicy {
            prompt_cache: PromptCache::OneHour,
            overhead_budget_tokens: 700,
            ..ContextPolicy::default()
        };
        for context in [
            json!({ "overhead_budget_tokens": null }),
            json!({ "prompt_cache": null }),
            json!({ "prompt_cache": null, "overhead_budget_tokens": null }),
        ] {
            let patch = update(context.clone()).expect("parses").write().expect("valid").context;
            assert_eq!(patch, ContextPolicyPatch::default(), "{context}");
            assert_eq!(patch.apply_to(&stored), stored, "{context}: the stored value stays");
            assert_eq!(
                create(json!({ "context": context.clone() })).expect("parses").write().expect("valid").context,
                ContextPolicyPatch::default(),
                "{context}"
            );
        }
        assert!(update(Value::Null).is_err());
        assert!(create(json!({ "context": null })).is_err());
        for budget in [json!(-1), json!(1.5), json!("8")] {
            assert!(update(json!({ "overhead_budget_tokens": budget })).is_err(), "{budget}");
        }
    }

    fn patch_of(context: Value) -> ContextPolicyPatch {
        create(json!({ "context": context })).expect("parses").write().expect("valid").context
    }

    #[test]
    fn an_absent_compact_at_tokens_keeps() {
        assert_eq!(patch_of(json!({ "verbatim_runs": 3 })).compact_at_tokens, None);
    }

    #[test]
    fn a_null_compact_at_tokens_clears() {
        assert_eq!(patch_of(json!({ "compact_at_tokens": null })).compact_at_tokens, Some(None));
    }

    #[test]
    fn a_number_compact_at_tokens_sets() {
        assert_eq!(patch_of(json!({ "compact_at_tokens": 9000 })).compact_at_tokens, Some(Some(9000)));
        assert!(create(json!({ "context": { "compact_at_tokens": -1 } })).is_err());
        assert!(create(json!({ "context": { "compact_at_tokens": "9" } })).is_err());
    }

    #[test]
    fn the_compaction_fields_map() {
        let patch = patch_of(json!({ "compaction": "rotate", "verbatim_runs": 4, "summary_max_tokens": 512 }));
        assert_eq!(
            patch,
            ContextPolicyPatch {
                compaction: Some(Compaction::Rotate),
                verbatim_runs: Some(4),
                summary_max_tokens: Some(512),
                ..ContextPolicyPatch::default()
            }
        );
        for (text, mode) in [("summarize", Compaction::Summarize), ("off", Compaction::Off)] {
            assert_eq!(patch_of(json!({ "compaction": text })).compaction, Some(mode));
        }
        assert_eq!(
            create(json!({ "context": { "compaction": "none" } })).expect("parses").write().unwrap_err(),
            AdminError::InvalidField("context.compaction")
        );
        assert!(create(json!({ "context": { "compaction": null } })).is_ok());
    }

    /// An unknown or non-string value is the invalid field, as in gRPC. It is no schema error.
    #[test]
    fn a_bad_prompt_cache_or_compaction_is_an_invalid_field() {
        for (key, field) in [("prompt_cache", "context.prompt_cache"), ("compaction", "context.compaction")] {
            for bad in [json!("10m"), json!("none"), json!("OFF"), json!(5), json!(true), json!([]), json!({})] {
                let err = create(json!({ "context": { key: bad.clone() } })).expect("parses").write().unwrap_err();
                assert_eq!(err, AdminError::InvalidField(field), "{key} {bad}");
            }
        }
    }

    #[test]
    fn an_unknown_context_key_is_refused() {
        assert!(create(json!({ "context": { "compaction_mode": true } })).is_err());
        assert!(create(json!({ "context": { "prompt_cache": "10m" } })).is_ok(), "a bad value is no schema error");
    }

    #[test]
    fn the_agent_json_holds_the_context() {
        let record = AgentRecord {
            definition: AgentDefinition {
                id: AgentId::new(Uuid::from_u128(1), Uuid::from_u128(2)),
                name: "n".into(),
                model_id: "m".into(),
                instructions: "i".into(),
                tool_names: Vec::new(),
                context: ContextPolicy {
                    prompt_cache: PromptCache::Off,
                    overhead_budget_tokens: 700,
                    ..ContextPolicy::default()
                },
            },
            egress_domains: Vec::new(),
            version: 1,
            created_at: jiff::Timestamp::UNIX_EPOCH,
            updated_at: jiff::Timestamp::UNIX_EPOCH,
            archived_at: None,
        };
        assert_eq!(
            agent_json(&record)["context"],
            json!({
                "prompt_cache": "off", "overhead_budget_tokens": 700,
                "compaction": "summarize", "compact_at_tokens": null, "verbatim_runs": 2, "summary_max_tokens": 4096,
            })
        );
    }

    #[test]
    fn the_agent_json_holds_the_compaction_fields() {
        let mut record = AgentRecord {
            definition: AgentDefinition {
                id: AgentId::new(Uuid::from_u128(1), Uuid::from_u128(2)),
                name: "n".into(),
                model_id: "m".into(),
                instructions: "i".into(),
                tool_names: Vec::new(),
                context: ContextPolicy {
                    compaction: Compaction::Rotate,
                    compact_at_tokens: Some(9000),
                    verbatim_runs: 5,
                    summary_max_tokens: 300,
                    ..ContextPolicy::default()
                },
            },
            egress_domains: Vec::new(),
            version: 1,
            created_at: jiff::Timestamp::UNIX_EPOCH,
            updated_at: jiff::Timestamp::UNIX_EPOCH,
            archived_at: None,
        };
        let context = agent_json(&record)["context"].clone();
        assert_eq!(context["compaction"], "rotate");
        assert_eq!(context["compact_at_tokens"], 9000);
        assert_eq!((context["verbatim_runs"].clone(), context["summary_max_tokens"].clone()), (json!(5), json!(300)));
        record.definition.context.compact_at_tokens = None;
        assert_eq!(agent_json(&record)["context"]["compact_at_tokens"], Value::Null);
    }
}
