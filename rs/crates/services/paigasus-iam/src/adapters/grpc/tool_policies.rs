// SPDX-License-Identifier: Apache-2.0

//! `ToolPolicyGrpc`: the `ToolPolicyService` gRPC server (22 RPCs, SMA-774 Task 13, SMA-775, SMA-781 and the MCP gateway, spec sections
//! 6.2, 7 and 9.1). A thin adapter over `AppState.tool_policies`: check the capability, parse the
//! wire values, call the service with the bearer-resolved actor, convert the result.
//!
//! **Capability (ruling D8).** The service is always registered. Each RPC first checks
//! `state.capabilities.tool_policies` and answers `capability-disabled("iam.tool.policies")` when
//! the feature is off, reads included. The check runs before authorization, so a caller learns
//! nothing about the organization of a disabled deployment.
//!
//! **Authorization lives in the application service.** The tenant RPCs name an organization by
//! PRN. The two floor RPCs have no organization field: the service authorizes them at Root and
//! this adapter takes no PRN from the request for them.
//!
//! **A rejection is a successful response** (`oneof result { accepted, rejected }`).

use std::time::Instant;

use paigasus_iam_core::tool_grant::{GrantLevel, SubjectKind, SubjectRef};
use paigasus_iam_core::tool_policy::{FailMode, ImportFormat, McpServer, ToolKind, ToolPolicyMode, ToolPolicySetKey, ToolPolicySettings, ToolPolicyVersion};
use paigasus_iam_core::{ApiKeyId, TenancyNodeRef};
use paigasus_kernel::Prn;
use paigasus_observability::record_grpc;
use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::tool_policy_service_server::ToolPolicyService;
use tonic::{Request, Response, Status};
use uuid::Uuid;

use super::convert;
use crate::adapters::auth::AuthContext;
use crate::adapters::http::{AppState, ToolPolicySvc};
use crate::adapters::tool_policy_wire::{compiled_or_empty, empty_set, held_to_pb, run_to_pb, served_compiled, version_to_pb};
use crate::application::error::TenancyError;
use crate::application::tool_policies::wire::tool_to_pb;
use crate::application::tool_policies::{CatalogAccepted, GrantAccepted, GrantEnforcement, GrantNameState, HeldTarget, RejectionReason, ToolGrantView, ToolPolicyRejection, WriteResult};

/// The capability key in `capability-disabled` metadata.
const CAPABILITY: &str = "iam.tool.policies";

/// The `ToolPolicyService` gRPC server.
pub struct ToolPolicyGrpc {
    state: AppState,
}

impl ToolPolicyGrpc {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }

    /// The service, or `capability-disabled` when the feature is off.
    fn svc(&self) -> Result<&ToolPolicySvc, Status> {
        match (&self.state.tool_policies, self.state.capabilities.tool_policies) {
            (Some(svc), true) => Ok(svc),
            _ => Err(convert::capability_disabled(CAPABILITY)),
        }
    }
}

fn actor<T>(request: &Request<T>) -> Result<Prn, Status> {
    request
        .extensions()
        .get::<AuthContext>()
        .map(|ctx| ctx.principal_id.prn().clone())
        .ok_or_else(convert::missing_auth_context)
}

fn org_uuid(org_prn: &str) -> Result<Uuid, Status> {
    convert::node_uuid(org_prn, "organization").map(|(id, _)| id)
}

/// The wire kind. `UNSPECIFIED` and an unknown number are a missing field.
fn kind_from_wire(raw: i32) -> Result<ToolKind, Status> {
    match pb::ToolKind::try_from(raw) {
        Ok(pb::ToolKind::Function) => Ok(ToolKind::Function),
        Ok(pb::ToolKind::Custom) => Ok(ToolKind::Custom),
        _ => Err(convert::status_to_grpc(TenancyError::MissingRequiredField("kind"))),
    }
}

/// The set that a held-row RPC names. `UNSPECIFIED` and an unknown kind are a missing field. A
/// tenant needs an organization. The floor takes none: a non-empty `org_prn` is
/// `mutually-exclusive-fields`.
fn held_target_from_wire(raw: i32, org_prn: &str) -> Result<HeldTarget, Status> {
    match pb::ToolPolicySetKind::try_from(raw) {
        Ok(pb::ToolPolicySetKind::Tenant) if org_prn.is_empty() => Err(convert::status_to_grpc(TenancyError::MissingRequiredField("org_prn"))),
        Ok(pb::ToolPolicySetKind::Tenant) => Ok(HeldTarget::Tenant(org_uuid(org_prn)?)),
        Ok(pb::ToolPolicySetKind::Floor) if !org_prn.is_empty() => Err(convert::status_to_grpc(TenancyError::MutuallyExclusiveFields("org_prn"))),
        Ok(pb::ToolPolicySetKind::Floor) => Ok(HeldTarget::Floor),
        _ => Err(convert::status_to_grpc(TenancyError::MissingRequiredField("kind"))),
    }
}

/// The held version number. 0 is a missing field.
fn held_version_from_wire(raw: u64) -> Result<u64, Status> {
    if raw == 0 {
        Err(convert::status_to_grpc(TenancyError::MissingRequiredField("held_version")))
    } else {
        Ok(raw)
    }
}

/// The wire mode. `UNSPECIFIED` and an unknown number are a missing field.
fn mode_from_wire(raw: i32) -> Result<ToolPolicyMode, Status> {
    match pb::ToolPolicyMode::try_from(raw) {
        Ok(pb::ToolPolicyMode::Off) => Ok(ToolPolicyMode::Off),
        Ok(pb::ToolPolicyMode::LogOnly) => Ok(ToolPolicyMode::LogOnly),
        Ok(pb::ToolPolicyMode::Enforce) => Ok(ToolPolicyMode::Enforce),
        _ => Err(convert::status_to_grpc(TenancyError::MissingRequiredField("mode"))),
    }
}

fn fail_mode_from_wire(raw: i32) -> Result<FailMode, Status> {
    match pb::ToolPolicyFailMode::try_from(raw) {
        Ok(pb::ToolPolicyFailMode::Open) => Ok(FailMode::Open),
        Ok(pb::ToolPolicyFailMode::Closed) => Ok(FailMode::Closed),
        _ => Err(convert::status_to_grpc(TenancyError::MissingRequiredField("fail_mode"))),
    }
}

/// The wire form of one MCP server. The label key is not on the wire.
pub(crate) fn mcp_server_to_pb(s: &McpServer) -> pb::McpServer {
    pb::McpServer {
        label: s.label.clone(),
        url: s.url.clone(),
        enabled: s.enabled,
        created_at: Some(convert::ts(s.created_at)),
        updated_at: Some(convert::ts(s.updated_at)),
    }
}

fn settings_to_pb(s: &ToolPolicySettings) -> pb::ToolPolicySettings {
    pb::ToolPolicySettings {
        mode: match s.mode {
            ToolPolicyMode::Off => pb::ToolPolicyMode::Off,
            ToolPolicyMode::LogOnly => pb::ToolPolicyMode::LogOnly,
            ToolPolicyMode::Enforce => pb::ToolPolicyMode::Enforce,
        } as i32,
        fail_mode: match s.fail_mode {
            FailMode::Open => pb::ToolPolicyFailMode::Open,
            FailMode::Closed => pb::ToolPolicyFailMode::Closed,
        } as i32,
        updated_at: s.updated_at.map(convert::ts),
        updated_by: s.updated_by.clone().unwrap_or_default(),
        webhooks: s.webhooks.clone(),
        judge: s.judge,
    }
}

fn format_from_wire(raw: i32) -> Result<ImportFormat, Status> {
    match pb::ToolImportFormat::try_from(raw) {
        Ok(pb::ToolImportFormat::OpenaiChatCompletions) => Ok(ImportFormat::OpenAiChatCompletions),
        Ok(pb::ToolImportFormat::OpenaiResponses) => Ok(ImportFormat::OpenAiResponses),
        Ok(pb::ToolImportFormat::McpToolsList) => Ok(ImportFormat::McpToolsList),
        _ => Err(convert::status_to_grpc(TenancyError::MissingRequiredField("format"))),
    }
}

/// Text that holds JSON. A text that does not parse is a `tool-catalog-invalid` rejection.
fn parse_json(text: &str, field: &str) -> Result<serde_json::Value, ToolPolicyRejection> {
    serde_json::from_str(text).map_err(|error| ToolPolicyRejection::new(RejectionReason::CatalogInvalid, format!("{field} is not valid JSON: {error}")))
}

pub(crate) fn rejection_to_pb(r: &ToolPolicyRejection) -> pb::ToolPolicyRejection {
    pb::ToolPolicyRejection {
        policy_id: r.policy_id.clone().unwrap_or_default(),
        line: r.line.unwrap_or(0),
        column: r.column.unwrap_or(0),
        reason: r.reason.code().to_string(),
        message: r.message.clone(),
    }
}

pub(crate) fn rejections_to_pb(rejections: &[ToolPolicyRejection]) -> pb::ToolPolicyRejections {
    pb::ToolPolicyRejections {
        rejections: rejections.iter().map(rejection_to_pb).collect(),
    }
}

fn accepted_to_pb(a: &CatalogAccepted) -> pb::CatalogWriteAccepted {
    pb::CatalogWriteAccepted {
        catalog_revision: a.catalog_revision,
        tool_policy_set_version: a.set_version,
        tools: a.tools.iter().map(tool_to_pb).collect(),
        skipped: a
            .skipped
            .iter()
            .map(|(index, ty)| pb::SkippedImportEntry {
                index: u32::try_from(*index).unwrap_or(u32::MAX),
                r#type: ty.clone(),
            })
            .collect(),
    }
}

fn set_result(r: Result<WriteResult<ToolPolicyVersion>, TenancyError>) -> Result<Result<pb::ToolPolicySetVersion, pb::ToolPolicyRejections>, Status> {
    match r.map_err(convert::status_to_grpc)? {
        WriteResult::Accepted(v) => Ok(Ok(version_to_pb(&v).map_err(convert::status_to_grpc)?)),
        WriteResult::Rejected(rejections) => Ok(Err(rejections_to_pb(&rejections))),
    }
}

fn catalog_result(r: Result<WriteResult<CatalogAccepted>, TenancyError>) -> Result<Result<pb::CatalogWriteAccepted, pb::ToolPolicyRejections>, Status> {
    match r.map_err(convert::status_to_grpc)? {
        WriteResult::Accepted(a) => Ok(Ok(accepted_to_pb(&a))),
        WriteResult::Rejected(rejections) => Ok(Err(rejections_to_pb(&rejections))),
    }
}

/// The wire form of an agent set version. Version 0 is the default set: it has no creation time.
fn agent_version_to_pb(v: &paigasus_iam_core::agent_policy::AgentPolicyVersion) -> pb::AgentPolicySetVersion {
    pb::AgentPolicySetVersion {
        org_id: v.org.to_string(),
        version: v.version,
        source: v.source.clone(),
        schema_revision: v.schema_revision,
        created_by: v.created_by.clone(),
        created_at: (v.version > 0).then(|| convert::ts(v.created_at)),
    }
}

/// The subject of a grant RPC. A missing oneof, a PRN that does not parse or that names neither a
/// team nor a project, and a key id that does not parse are `InvalidArgument`. An organization PRN
/// parses as a tenancy node, so it is refused here.
pub(crate) fn subject_from_pb(subject: Option<pb::ToolGrantSubject>) -> Result<SubjectRef, Status> {
    use pb::tool_grant_subject::Subject;
    match subject.and_then(|s| s.subject) {
        None => Err(convert::status_to_grpc(TenancyError::MissingRequiredField("subject"))),
        Some(Subject::NodePrn(text)) => {
            let prn = Prn::parse(&text).map_err(|e| convert::status_to_grpc(TenancyError::InvalidPrn(e.kind().to_owned())))?;
            match TenancyNodeRef::from_prn(prn) {
                Ok(TenancyNodeRef::Team(id)) => Ok(SubjectRef::Node(id.prn().clone())),
                Ok(TenancyNodeRef::Project(id)) => Ok(SubjectRef::Node(id.prn().clone())),
                Ok(TenancyNodeRef::Organization(_)) | Err(_) => Err(convert::status_to_grpc(TenancyError::InvalidPrn(text))),
            }
        }
        Some(Subject::ApiKeyId(text)) => text
            .parse::<ApiKeyId>()
            .map(SubjectRef::Key)
            .map_err(|_| convert::status_to_grpc(TenancyError::InvalidUuid("api_key_id"))),
    }
}

fn level_to_pb(level: GrantLevel) -> i32 {
    let level = match level {
        GrantLevel::Org => pb::ToolGrantLevel::Org,
        GrantLevel::Team => pb::ToolGrantLevel::Team,
        GrantLevel::Project => pb::ToolGrantLevel::Project,
    };
    level as i32
}

/// The level that a blocking subject kind stands for. A key never blocks a name.
fn kind_level_to_pb(kind: SubjectKind) -> i32 {
    let level = match kind {
        SubjectKind::Team => pb::ToolGrantLevel::Team,
        SubjectKind::Project => pb::ToolGrantLevel::Project,
        SubjectKind::Key => pb::ToolGrantLevel::Unspecified,
    };
    level as i32
}

fn enforcement_to_pb(state: GrantEnforcement) -> i32 {
    let level = match state {
        GrantEnforcement::Enforced => pb::ToolGrantEnforcement::Enforced,
        GrantEnforcement::LogOnly => pb::ToolGrantEnforcement::LogOnly,
        GrantEnforcement::Off => pb::ToolGrantEnforcement::Off,
        GrantEnforcement::NoTenantSet => pb::ToolGrantEnforcement::NoTenantSet,
    };
    level as i32
}

fn grant_view_to_pb(view: &ToolGrantView) -> pb::GetToolGrantResponse {
    pb::GetToolGrantResponse {
        restricted: view.grant.is_some(),
        names: view
            .names
            .iter()
            .map(|n| pb::ToolGrantName {
                name: n.name.clone(),
                state: match n.state {
                    GrantNameState::Effective => pb::ToolGrantNameState::Effective,
                    GrantNameState::BlockedAbove => pb::ToolGrantNameState::BlockedAbove,
                    GrantNameState::NotInCatalog => pb::ToolGrantNameState::NotInCatalog,
                } as i32,
                blocked_at: n.blocked_at.map_or(pb::ToolGrantLevel::Unspecified as i32, kind_level_to_pb),
            })
            .collect(),
        revision: view.grant.as_ref().map_or(0, |g| g.revision),
        set_by: view.grant.as_ref().map(|g| g.set_by.clone()).unwrap_or_default(),
        set_at_level: view.grant.as_ref().map_or(pb::ToolGrantLevel::Unspecified as i32, |g| level_to_pb(g.set_at_level)),
        updated_at: view.grant.as_ref().map(|g| convert::ts(g.updated_at)),
        parent_effective: view
            .parent_effective
            .iter()
            .map(|p| pb::ToolGrantParentName {
                name: p.name.clone(),
                new_not_selected: p.new_not_selected,
            })
            .collect(),
        enforcement: enforcement_to_pb(view.enforcement),
    }
}

fn grant_accepted_to_pb(a: &GrantAccepted) -> pb::ToolGrantWriteAccepted {
    pb::ToolGrantWriteAccepted {
        revision: a.revision,
        grants_version: a.grants_version,
    }
}

fn single_rejection(rejection: ToolPolicyRejection) -> pb::ToolPolicyRejections {
    rejections_to_pb(&[rejection])
}

#[tonic::async_trait]
impl ToolPolicyService for ToolPolicyGrpc {
    async fn get_tool_grant(&self, request: Request<pb::GetToolGrantRequest>) -> Result<Response<pb::GetToolGrantResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::GetToolGrantResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let subject = subject_from_pb(req.subject)?;
            let view = svc.get_tool_grant(&actor, &subject).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(grant_view_to_pb(&view)))
        }
        .await;
        record_grpc("ToolPolicy", "GetToolGrant", started, &result);
        result
    }

    async fn put_tool_grant(&self, request: Request<pb::PutToolGrantRequest>) -> Result<Response<pb::PutToolGrantResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::PutToolGrantResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let subject = subject_from_pb(req.subject)?;
            let result = match svc.put_tool_grant(&actor, &subject, &req.names, req.expected_revision).await.map_err(convert::status_to_grpc)? {
                WriteResult::Accepted(a) => pb::put_tool_grant_response::Result::Accepted(grant_accepted_to_pb(&a)),
                WriteResult::Rejected(rejections) => pb::put_tool_grant_response::Result::Rejected(rejections_to_pb(&rejections)),
            };
            Ok(Response::new(pb::PutToolGrantResponse { result: Some(result) }))
        }
        .await;
        record_grpc("ToolPolicy", "PutToolGrant", started, &result);
        result
    }

    async fn delete_tool_grant(&self, request: Request<pb::DeleteToolGrantRequest>) -> Result<Response<pb::DeleteToolGrantResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::DeleteToolGrantResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let subject = subject_from_pb(req.subject)?;
            let result = match svc.delete_tool_grant(&actor, &subject, req.expected_revision).await.map_err(convert::status_to_grpc)? {
                WriteResult::Accepted(a) => pb::delete_tool_grant_response::Result::Accepted(grant_accepted_to_pb(&a)),
                WriteResult::Rejected(rejections) => pb::delete_tool_grant_response::Result::Rejected(rejections_to_pb(&rejections)),
            };
            Ok(Response::new(pb::DeleteToolGrantResponse { result: Some(result) }))
        }
        .await;
        record_grpc("ToolPolicy", "DeleteToolGrant", started, &result);
        result
    }

    async fn put_agent_policy_set(&self, request: Request<pb::PutAgentPolicySetRequest>) -> Result<Response<pb::PutAgentPolicySetResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::PutAgentPolicySetResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = org_uuid(&req.org_prn)?;
            let result = match svc.put_agent_set(&actor, org, &req.source, req.expected_version).await.map_err(convert::status_to_grpc)? {
                WriteResult::Accepted(v) => pb::put_agent_policy_set_response::Result::Accepted(agent_version_to_pb(&v)),
                WriteResult::Rejected(rejections) => pb::put_agent_policy_set_response::Result::Rejected(rejections_to_pb(&rejections)),
            };
            Ok(Response::new(pb::PutAgentPolicySetResponse { result: Some(result) }))
        }
        .await;
        record_grpc("ToolPolicy", "PutAgentPolicySet", started, &result);
        result
    }

    async fn get_agent_policy_set(&self, request: Request<pb::GetAgentPolicySetRequest>) -> Result<Response<pb::GetAgentPolicySetResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::GetAgentPolicySetResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = org_uuid(&req.org_prn)?;
            let v = svc.get_agent_set(&actor, org).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(pb::GetAgentPolicySetResponse { set: Some(agent_version_to_pb(&v)) }))
        }
        .await;
        record_grpc("ToolPolicy", "GetAgentPolicySet", started, &result);
        result
    }

    async fn get_compiled_agent_policies(&self, request: Request<pb::GetCompiledAgentPoliciesRequest>) -> Result<Response<pb::GetCompiledAgentPoliciesResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::GetCompiledAgentPoliciesResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = org_uuid(&req.org_prn)?;
            let v = svc.get_compiled_agent_set(&actor, org).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(pb::GetCompiledAgentPoliciesResponse {
                version: v.version,
                cedar: v.cedar,
                schema_revision: v.schema_revision,
            }))
        }
        .await;
        record_grpc("ToolPolicy", "GetCompiledAgentPolicies", started, &result);
        result
    }

    async fn put_tool(&self, request: Request<pb::PutToolRequest>) -> Result<Response<pb::PutToolResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::PutToolResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = org_uuid(&req.org_prn)?;
            let kind = kind_from_wire(req.kind)?;
            let schema = if req.input_schema_json.is_empty() {
                Ok(None)
            } else {
                parse_json(&req.input_schema_json, "input_schema_json").map(Some)
            };
            let outcome = match schema {
                Ok(schema) => catalog_result(svc.put_tool(&actor, org, &req.name, kind, schema, req.expected_catalog_revision).await)?,
                Err(rejection) => Err(single_rejection(rejection)),
            };
            Ok(Response::new(pb::PutToolResponse {
                result: Some(match outcome {
                    Ok(a) => pb::put_tool_response::Result::Accepted(a),
                    Err(r) => pb::put_tool_response::Result::Rejected(r),
                }),
            }))
        }
        .await;
        record_grpc("ToolPolicy", "PutTool", started, &result);
        result
    }

    async fn delete_tool(&self, request: Request<pb::DeleteToolRequest>) -> Result<Response<pb::DeleteToolResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::DeleteToolResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = org_uuid(&req.org_prn)?;
            let outcome = catalog_result(svc.delete_tool(&actor, org, &req.name, req.expected_catalog_revision).await)?;
            Ok(Response::new(pb::DeleteToolResponse {
                result: Some(match outcome {
                    Ok(a) => pb::delete_tool_response::Result::Accepted(a),
                    Err(r) => pb::delete_tool_response::Result::Rejected(r),
                }),
            }))
        }
        .await;
        record_grpc("ToolPolicy", "DeleteTool", started, &result);
        result
    }

    async fn list_tools(&self, request: Request<pb::ListToolsRequest>) -> Result<Response<pb::ListToolsResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::ListToolsResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = org_uuid(&req.org_prn)?;
            let page = convert::to_page(req.limit, req.offset).map_err(convert::status_to_grpc)?;
            let (tools, catalog_revision) = svc.list_tools(&actor, org, page).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(pb::ListToolsResponse {
                tools: tools.iter().map(tool_to_pb).collect(),
                catalog_revision,
            }))
        }
        .await;
        record_grpc("ToolPolicy", "ListTools", started, &result);
        result
    }

    async fn import_tools(&self, request: Request<pb::ImportToolsRequest>) -> Result<Response<pb::ImportToolsResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::ImportToolsResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = org_uuid(&req.org_prn)?;
            let format = format_from_wire(req.format)?;
            let namespace = Some(req.namespace.as_str()).filter(|n| !n.is_empty());
            let outcome = match parse_json(&req.document_json, "document_json") {
                Ok(document) => catalog_result(svc.import_tools(&actor, org, format, &document, namespace, req.replace, req.expected_catalog_revision).await)?,
                Err(rejection) => Err(single_rejection(rejection)),
            };
            Ok(Response::new(pb::ImportToolsResponse {
                result: Some(match outcome {
                    Ok(a) => pb::import_tools_response::Result::Accepted(a),
                    Err(r) => pb::import_tools_response::Result::Rejected(r),
                }),
            }))
        }
        .await;
        record_grpc("ToolPolicy", "ImportTools", started, &result);
        result
    }

    /// Adds or updates one MCP server. The stored URL is the parsed form (`Url::as_str`): the
    /// host in lower case, no default port, `/` for an empty path, an IDN host in punycode, and
    /// no dot segments. The response returns that form.
    async fn put_mcp_server(&self, request: Request<pb::PutMcpServerRequest>) -> Result<Response<pb::PutMcpServerResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::PutMcpServerResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = org_uuid(&req.org_prn)?;
            let out = svc.put_mcp_server(&actor, org, &req.label, &req.url, req.enabled).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(pb::PutMcpServerResponse {
                server: Some(mcp_server_to_pb(&out.server)),
                created: out.created,
                url_changed: out.url_changed,
            }))
        }
        .await;
        record_grpc("ToolPolicy", "PutMcpServer", started, &result);
        result
    }

    async fn delete_mcp_server(&self, request: Request<pb::DeleteMcpServerRequest>) -> Result<Response<pb::DeleteMcpServerResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::DeleteMcpServerResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = org_uuid(&req.org_prn)?;
            let deleted = svc.delete_mcp_server(&actor, org, &req.label).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(pb::DeleteMcpServerResponse { deleted }))
        }
        .await;
        record_grpc("ToolPolicy", "DeleteMcpServer", started, &result);
        result
    }

    async fn list_mcp_servers(&self, request: Request<pb::ListMcpServersRequest>) -> Result<Response<pb::ListMcpServersResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::ListMcpServersResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = org_uuid(&req.org_prn)?;
            let servers = svc.list_mcp_servers(&actor, org).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(pb::ListMcpServersResponse {
                servers: servers.iter().map(mcp_server_to_pb).collect(),
            }))
        }
        .await;
        record_grpc("ToolPolicy", "ListMcpServers", started, &result);
        result
    }

    async fn put_tool_policy_set(&self, request: Request<pb::PutToolPolicySetRequest>) -> Result<Response<pb::PutToolPolicySetResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::PutToolPolicySetResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = org_uuid(&req.org_prn)?;
            let outcome = set_result(svc.put_set(&actor, org, &req.source, req.expected_version).await)?;
            Ok(Response::new(pb::PutToolPolicySetResponse {
                result: Some(match outcome {
                    Ok(v) => pb::put_tool_policy_set_response::Result::Accepted(v),
                    Err(r) => pb::put_tool_policy_set_response::Result::Rejected(r),
                }),
            }))
        }
        .await;
        record_grpc("ToolPolicy", "PutToolPolicySet", started, &result);
        result
    }

    async fn get_tool_policy_set(&self, request: Request<pb::GetToolPolicySetRequest>) -> Result<Response<pb::GetToolPolicySetResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::GetToolPolicySetResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = org_uuid(&req.org_prn)?;
            let set = match svc.get_set(&actor, org, req.version).await.map_err(convert::status_to_grpc)? {
                Some(v) => version_to_pb(&v).map_err(convert::status_to_grpc)?,
                None => empty_set(ToolPolicySetKey::Tenant(org)),
            };
            Ok(Response::new(pb::GetToolPolicySetResponse { set: Some(set) }))
        }
        .await;
        record_grpc("ToolPolicy", "GetToolPolicySet", started, &result);
        result
    }

    async fn put_floor_policy_set(&self, request: Request<pb::PutFloorPolicySetRequest>) -> Result<Response<pb::PutFloorPolicySetResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::PutFloorPolicySetResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let outcome = set_result(svc.put_floor(&actor, &req.source, req.expected_version).await)?;
            Ok(Response::new(pb::PutFloorPolicySetResponse {
                result: Some(match outcome {
                    Ok(v) => pb::put_floor_policy_set_response::Result::Accepted(v),
                    Err(r) => pb::put_floor_policy_set_response::Result::Rejected(r),
                }),
            }))
        }
        .await;
        record_grpc("ToolPolicy", "PutFloorPolicySet", started, &result);
        result
    }

    async fn get_floor_policy_set(&self, request: Request<pb::GetFloorPolicySetRequest>) -> Result<Response<pb::GetFloorPolicySetResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::GetFloorPolicySetResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let set = match svc.get_floor(&actor, req.version).await.map_err(convert::status_to_grpc)? {
                Some(v) => version_to_pb(&v).map_err(convert::status_to_grpc)?,
                None => empty_set(ToolPolicySetKey::Floor),
            };
            Ok(Response::new(pb::GetFloorPolicySetResponse { set: Some(set) }))
        }
        .await;
        record_grpc("ToolPolicy", "GetFloorPolicySet", started, &result);
        result
    }

    async fn get_tool_policy_settings(&self, request: Request<pb::GetToolPolicySettingsRequest>) -> Result<Response<pb::GetToolPolicySettingsResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::GetToolPolicySettingsResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = org_uuid(&req.org_prn)?;
            let settings = svc.get_settings(&actor, org).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(pb::GetToolPolicySettingsResponse {
                settings: Some(settings_to_pb(&settings)),
            }))
        }
        .await;
        record_grpc("ToolPolicy", "GetToolPolicySettings", started, &result);
        result
    }

    /// Writes the settings of one organization. The first enable to `LOG_ONLY` also saves the
    /// starter set, and `starter_version` names it.
    ///
    /// **A race on the first enable.** When two first enables run at the same time, the loser
    /// gets a version conflict (the gRPC code `ABORTED`, HTTP 409). IAM writes nothing for the
    /// loser. The change of the winner is saved. The loser reads the settings and sends its
    /// request again if it still needs a change. The retry succeeds.
    async fn put_tool_policy_settings(&self, request: Request<pb::PutToolPolicySettingsRequest>) -> Result<Response<pb::PutToolPolicySettingsResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::PutToolPolicySettingsResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = org_uuid(&req.org_prn)?;
            let mode = mode_from_wire(req.mode)?;
            let fail_mode = fail_mode_from_wire(req.fail_mode)?;
            let accepted = svc
                .put_settings(&actor, org, mode, fail_mode, req.webhooks.map(|w| w.names), req.judge)
                .await
                .map_err(convert::status_to_grpc)?;
            Ok(Response::new(pb::PutToolPolicySettingsResponse {
                settings: Some(settings_to_pb(&accepted.settings)),
                starter_version: accepted.starter_version,
            }))
        }
        .await;
        record_grpc("ToolPolicy", "PutToolPolicySettings", started, &result);
        result
    }

    async fn get_compiled_tool_policies(&self, request: Request<pb::GetCompiledToolPoliciesRequest>) -> Result<Response<pb::GetCompiledToolPoliciesResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::GetCompiledToolPoliciesResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = org_uuid(&req.org_prn)?;
            let fetched = svc.get_compiled(&actor, org, req.version).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(pb::GetCompiledToolPoliciesResponse {
                set: Some(served_compiled(&fetched, org).map_err(convert::status_to_grpc)?),
                settings: Some(settings_to_pb(&fetched.settings)),
                floor_version: fetched.floor_version,
                mcp_servers: fetched.mcp_servers.iter().map(mcp_server_to_pb).collect(),
            }))
        }
        .await;
        record_grpc("ToolPolicy", "GetCompiledToolPolicies", started, &result);
        result
    }

    async fn get_compiled_floor_policies(&self, request: Request<pb::GetCompiledFloorPoliciesRequest>) -> Result<Response<pb::GetCompiledFloorPoliciesResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::GetCompiledFloorPoliciesResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let floor = svc.get_compiled_floor(&actor, req.version).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(pb::GetCompiledFloorPoliciesResponse {
                set: Some(compiled_or_empty(floor.as_ref(), ToolPolicySetKey::Floor).map_err(convert::status_to_grpc)?),
            }))
        }
        .await;
        record_grpc("ToolPolicy", "GetCompiledFloorPolicies", started, &result);
        result
    }

    /// Lists the held rows. An empty `org_prn` lists every set, the floor included, and needs
    /// `ManageToolPolicyRecompile`. `limit` 0 is the default page size of 50. A `limit` above 200
    /// is `invalid-pagination`. These are the limits of every other IAM list RPC.
    async fn list_held_tool_policy_versions(&self, request: Request<pb::ListHeldToolPolicyVersionsRequest>) -> Result<Response<pb::ListHeldToolPolicyVersionsResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::ListHeldToolPolicyVersionsResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let org = if req.org_prn.is_empty() { None } else { Some(org_uuid(&req.org_prn)?) };
            let page = convert::to_page(req.limit, req.offset).map_err(convert::status_to_grpc)?;
            let held = svc.list_held(&actor, org, page).await.map_err(convert::status_to_grpc)?;
            let versions = held.iter().map(held_to_pb).collect::<Result<Vec<_>, _>>().map_err(convert::status_to_grpc)?;
            Ok(Response::new(pb::ListHeldToolPolicyVersionsResponse { versions }))
        }
        .await;
        record_grpc("ToolPolicy", "ListHeldToolPolicyVersions", started, &result);
        result
    }

    async fn accept_held_tool_policy_version(&self, request: Request<pb::AcceptHeldToolPolicyVersionRequest>) -> Result<Response<pb::AcceptHeldToolPolicyVersionResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::AcceptHeldToolPolicyVersionResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let target = held_target_from_wire(req.kind, &req.org_prn)?;
            let held_version = held_version_from_wire(req.held_version)?;
            let version = svc.accept_held(&actor, target, held_version).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(pb::AcceptHeldToolPolicyVersionResponse {
                accepted: Some(version_to_pb(&version).map_err(convert::status_to_grpc)?),
            }))
        }
        .await;
        record_grpc("ToolPolicy", "AcceptHeldToolPolicyVersion", started, &result);
        result
    }

    async fn discard_held_tool_policy_version(&self, request: Request<pb::DiscardHeldToolPolicyVersionRequest>) -> Result<Response<pb::DiscardHeldToolPolicyVersionResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::DiscardHeldToolPolicyVersionResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let req = request.into_inner();
            let target = held_target_from_wire(req.kind, &req.org_prn)?;
            let held_version = held_version_from_wire(req.held_version)?;
            let held = svc.discard_held(&actor, target, held_version).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(pb::DiscardHeldToolPolicyVersionResponse {
                discarded: Some(held_to_pb(&held).map_err(convert::status_to_grpc)?),
            }))
        }
        .await;
        record_grpc("ToolPolicy", "DiscardHeldToolPolicyVersion", started, &result);
        result
    }

    /// Runs the re-compile job once and waits for it. A caller needs `ManageToolPolicyRecompile`.
    /// The run can last longer than the request timeout of the server when many sets are stale.
    async fn run_tool_policy_recompile(&self, request: Request<pb::RunToolPolicyRecompileRequest>) -> Result<Response<pb::RunToolPolicyRecompileResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<pb::RunToolPolicyRecompileResponse>, Status> = async {
            let svc = self.svc()?;
            let actor = actor(&request)?;
            let run = svc.run_recompile(&actor).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(run_to_pb(&run)))
        }
        .await;
        record_grpc("ToolPolicy", "RunToolPolicyRecompile", started, &result);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use strum::IntoEnumIterator;

    /// All nine rejection reasons reach the wire message with their registered code.
    #[test]
    fn every_rejection_reason_converts_with_its_code() {
        let reasons: Vec<RejectionReason> = RejectionReason::iter().collect();
        assert_eq!(reasons.len(), 14);
        for reason in reasons {
            let wire = rejection_to_pb(&ToolPolicyRejection::new(reason, "m"));
            assert_eq!(wire.reason, reason.code());
            assert_eq!((wire.policy_id.as_str(), wire.line, wire.column, wire.message.as_str()), ("", 0, 0, "m"));
        }
    }

    #[test]
    fn a_kind_or_format_that_is_not_set_is_a_missing_field() {
        assert!(kind_from_wire(pb::ToolKind::Unspecified as i32).is_err());
        assert!(kind_from_wire(99).is_err());
        assert!(format_from_wire(0).is_err());
        assert_eq!(kind_from_wire(pb::ToolKind::Custom as i32).unwrap(), ToolKind::Custom);
    }
}
