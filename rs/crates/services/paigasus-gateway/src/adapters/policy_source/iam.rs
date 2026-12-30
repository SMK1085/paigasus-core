// SPDX-License-Identifier: Apache-2.0

//! The IAM policy source (SMA-775, spec 9.4): the compiled floor and tenant sets, and the tenant
//! settings, fetched from paigasus-iam over gRPC.
//!
//! **The service credential.** The gateway sends its own service credential (an IAM API key that
//! holds `tool_policy_reader`) on the two fetch calls of this module and on no other call. The
//! per-request `IsAuthorized` self-query in `adapters::iam::client` keeps the caller's own key
//! (SMA-446 D9). The credential file is read on every fetch, so a rotation needs no restart. The
//! key, the file content and the policy text are never logged and never put in an error message.

use std::path::PathBuf;

use async_trait::async_trait;
use axum::http::HeaderMap;
use axum::http::header::AUTHORIZATION;
use paigasus_gateway_core::{OnUnavailable, TenantMode};
use paigasus_proto::paigasus::iam::v1::tool_policy_service_client::ToolPolicyServiceClient;
use paigasus_proto::paigasus::iam::v1::{
    CompiledToolPolicySet, GetCompiledFloorPoliciesRequest, GetCompiledFloorPoliciesResponse, GetCompiledToolPoliciesRequest, GetCompiledToolPoliciesResponse, ToolPolicyFailMode, ToolPolicyMode,
    ToolPolicySetKind,
};
use tokio::io::{AsyncRead, AsyncReadExt};
use tonic::metadata::{MetadataMap, MetadataValue};
use tonic::transport::Channel;
use tonic::{Code, Request};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::adapters::iam::client::with_correlation;
use crate::application::bearer::bearer_header;
use crate::domain::tool_policy::{McpRoute, PolicySource, PolicyText, SourceError, TenantPolicies, TenantSettings};

/// The largest credential file that the source reads. A real API key is far smaller.
pub(crate) const MAX_CREDENTIAL_BYTES: usize = 4096;

/// Fetches the tool policies from IAM.
#[derive(Debug, Clone)]
pub struct IamPolicySource {
    client: ToolPolicyServiceClient<Channel>,
    credential_file: PathBuf,
}

impl IamPolicySource {
    /// A source over `channel`. `credential_file` holds the service credential.
    pub fn new(channel: Channel, credential_file: impl Into<PathBuf>) -> Self {
        Self {
            client: ToolPolicyServiceClient::new(channel),
            credential_file: credential_file.into(),
        }
    }

    /// Read the credential file now (R8: on every fetch). The error text holds the error kind only.
    async fn bearer(&self) -> Result<MetadataValue<tonic::metadata::Ascii>, SourceError> {
        read_service_bearer(&self.credential_file).await.map_err(|detail| credential_error(&detail))
    }

    /// `message` as a request that carries the service credential and the correlation id.
    async fn request<T>(&self, message: T) -> Result<Request<T>, SourceError> {
        let bearer = self.bearer().await?;
        let mut req = with_correlation(Request::new(message));
        req.metadata_mut().insert("authorization", bearer);
        Ok(req)
    }
}

/// Read the service credential file now and make the bearer value. The file is read on every
/// call, so a rotation needs no restart. The error is a short detail with the error kind only: it
/// never holds the file content. Shared by the policy source and the model route source.
pub(crate) async fn read_service_bearer(path: &std::path::Path) -> Result<MetadataValue<tonic::metadata::Ascii>, String> {
    bearer_from(tokio::fs::File::open(path).await.map_err(|e| e.kind().to_string())?).await
}

/// The bearer value of the credential in `reader`, with the rules of [`read_service_bearer`]. The
/// reseal command also reads its token from stdin with it (SMA-994).
pub(crate) async fn bearer_from(reader: impl AsyncRead + Unpin) -> Result<MetadataValue<tonic::metadata::Ascii>, String> {
    bearer_of(&read_secret(reader, MAX_CREDENTIAL_BYTES).await?)
}

/// All bytes of `reader`, at most `max`. The buffer has its full size from the start: a buffer that
/// grows leaves a copy of the secret that nothing clears.
pub(crate) async fn read_secret(mut reader: impl AsyncRead + Unpin, max: usize) -> Result<Zeroizing<Vec<u8>>, String> {
    // One byte more than the limit, so an oversized file is detected without reading it whole.
    let mut raw = Zeroizing::new(vec![0; max + 1]);
    let mut len = 0;
    while len < raw.len() {
        match reader.read(&mut raw[len..]).await.map_err(|e| e.kind().to_string())? {
            0 => break,
            n => len += n,
        }
    }
    if len > max {
        return Err(too_large(max));
    }
    raw.truncate(len);
    Ok(raw)
}

/// The bearer value of the credential `raw`. ASCII whitespace around it is not a part of it.
pub(crate) fn bearer_of(raw: &[u8]) -> Result<MetadataValue<tonic::metadata::Ascii>, String> {
    if raw.len() > MAX_CREDENTIAL_BYTES {
        return Err(too_large(MAX_CREDENTIAL_BYTES));
    }
    let key = std::str::from_utf8(raw).map_err(|_| "invalid data".to_owned())?.trim_matches(|c: char| c.is_ascii_whitespace());
    if key.is_empty() {
        return Err("empty".to_owned());
    }
    // A header value permits a non-ASCII character. A metadata value does not.
    let value = Some(key).filter(|k| k.is_ascii()).and_then(|k| bearer_header(k).ok()).ok_or("invalid data")?;
    // tonic has no direct conversion. The map moves the value: it makes no new copy of the credential,
    // and the value stays marked as sensitive.
    let headers = HeaderMap::from_iter([(AUTHORIZATION, value)]);
    Ok(MetadataMap::from_headers(headers).remove("authorization").expect("the map holds the value"))
}

fn too_large(max: usize) -> String {
    format!("too large (over {max} bytes)")
}

fn credential_error(detail: &str) -> SourceError {
    SourceError::Io(format!("service credential file: {detail}"))
}

/// A failed call: `NOT_FOUND` is "not found", every other status is an I/O error with its code.
fn status_error(status: &tonic::Status, what: &str) -> SourceError {
    if status.code() == Code::NotFound {
        SourceError::NotFound(what.to_owned())
    } else {
        SourceError::Io(format!("iam {:?}", status.code()))
    }
}

#[async_trait]
impl PolicySource for IamPolicySource {
    async fn floor(&self) -> Result<PolicyText, SourceError> {
        let req = self.request(GetCompiledFloorPoliciesRequest { version: None }).await?;
        let resp = self.client.clone().get_compiled_floor_policies(req).await.map_err(|s| status_error(&s, "floor"))?;
        floor_from_response(resp.into_inner())
    }

    async fn tenant(&self, org: Uuid) -> Result<TenantPolicies, SourceError> {
        let org_prn = format!("prn:pgs:iam:::organization/{}", org.hyphenated());
        let req = self.request(GetCompiledToolPoliciesRequest { org_prn, version: None }).await?;
        let resp = self.client.clone().get_compiled_tool_policies(req).await.map_err(|s| status_error(&s, "tenant"))?;
        tenant_from_response(org, resp.into_inner())
    }
}

fn malformed(why: &str) -> SourceError {
    SourceError::Malformed(why.to_owned())
}

/// The kind check that the floor set and the tenant set share.
fn check_kind(set: &CompiledToolPolicySet, kind: ToolPolicySetKind) -> Result<(), SourceError> {
    if ToolPolicySetKind::try_from(set.kind) != Ok(kind) {
        return Err(malformed("the set has the wrong kind"));
    }
    Ok(())
}

/// The checks of a set with no settings (the floor). SMA-753 spec P6: the conditions are copied
/// as they are; the cache maps and validates them at load. A malformed condition makes the set
/// unavailable there, not here.
fn check_set(set: &CompiledToolPolicySet, kind: ToolPolicySetKind) -> Result<(), SourceError> {
    check_kind(set, kind)
}

/// The tenant part of a `GetCompiledToolPolicies` answer. Version 0 is a valid empty set.
///
/// The history conditions and the window limit are copied from the set (SMA-753 spec P6). They
/// change only with the set version, so the version token covers them.
pub(crate) fn tenant_from_response(org: Uuid, r: GetCompiledToolPoliciesResponse) -> Result<TenantPolicies, SourceError> {
    let set = r.set.ok_or_else(|| malformed("the answer has no set"))?;
    let settings = r.settings.ok_or_else(|| malformed("the answer has no settings"))?;
    check_kind(&set, ToolPolicySetKind::Tenant)?;
    if set.version > 0 && Uuid::try_parse(&set.org_id).ok() != Some(org) {
        return Err(malformed("the set belongs to another organization"));
    }
    let mode = match ToolPolicyMode::try_from(settings.mode) {
        Ok(ToolPolicyMode::Off) => TenantMode::Off,
        Ok(ToolPolicyMode::LogOnly) => TenantMode::LogOnly,
        Ok(ToolPolicyMode::Enforce) => TenantMode::Enforce,
        _ => return Err(malformed("the tenant mode is unspecified or unknown")),
    };
    let (on_unavailable, fail) = match ToolPolicyFailMode::try_from(settings.fail_mode) {
        Ok(ToolPolicyFailMode::Open) => (OnUnavailable::Open, "open"),
        Ok(ToolPolicyFailMode::Closed) => (OnUnavailable::Closed, "closed"),
        _ => return Err(malformed("the fail mode is unspecified or unknown")),
    };
    // R7: a change of the set version, the mode, the fail mode, the webhook list or the judge opt-in (SMA-857
    // PD14) changes the token. The catalog
    // and the text change only with the set version.
    // The opt-in list is stored sorted and unique by IAM. The source sorts and de-duplicates again
    // and keeps a name that fails the name rule: the pipeline refuses such a name later.
    let mut webhooks = settings.webhooks;
    webhooks.sort();
    webhooks.dedup();
    // Each name has its length in front (`<len>.<name>`), so the token is injective: `["a","b"]` and `["a,b"]`,
    // or `[]` and `[""]`, give different tokens.
    let hooks = webhooks.iter().map(|w| format!("{}.{w}", w.len())).collect::<Vec<_>>().join(",");
    // The judge field is always the last three bytes (`:j0` or `:j1`), so the token stays injective.
    let judge = settings.judge;
    let mut version = format!("t{}:{}:{}:{}:j{}", set.version, mode.as_str(), fail, hooks, u8::from(judge));
    // SMA-756: a registry change alone must change the token, or the cache would keep the stored
    // list. An empty registry adds nothing, so the token of a tenant with no server is unchanged.
    let mcp_servers = routes_from(r.mcp_servers);
    if !mcp_servers.is_empty() {
        // Length first, so the token is injective. It holds the URL in clear and is never logged.
        let list = mcp_servers
            .iter()
            .map(|m| format!("{}.{}={}.{}", m.label_key.len(), m.label_key, m.url.as_str().len(), m.url))
            .collect::<Vec<_>>()
            .join(",");
        version.push_str(&format!(":m{list}"));
    }
    let settings = Some(TenantSettings {
        mode,
        on_unavailable,
        webhooks: webhooks.into(),
        judge,
    });
    Ok(TenantPolicies {
        text: set.cedar_policies,
        catalog: set.catalog_names,
        version,
        settings,
        conditions: set.conditions,
        max_window_ms: set.max_window_ms,
        mcp_servers,
    })
}

/// The enabled servers of an answer as routes (SMA-756 § 5.1.2), sorted by `label_key`. A server is
/// skipped, and logged with the scheme and host only, when its URL does not parse, has a scheme
/// other than `http` or `https`, or has user info. User info would become a second
/// `Authorization` header next to the route credential. A second server with the same label key
/// is skipped: IAM keeps the key unique.
fn routes_from(servers: Vec<paigasus_proto::paigasus::iam::v1::McpServer>) -> Vec<McpRoute> {
    let mut routes: Vec<McpRoute> = Vec::with_capacity(servers.len());
    for server in servers {
        if !server.enabled {
            continue;
        }
        let Ok(url) = reqwest::Url::parse(&server.url) else {
            tracing::warn!(url = %paigasus_net_guard::redact_url(&server.url), reason = "unparsable", "an MCP server of the registry is skipped");
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            tracing::warn!(url = %paigasus_net_guard::redact_url(&server.url), reason = "scheme", "an MCP server of the registry is skipped");
            continue;
        }
        if !url.username().is_empty() || url.password().is_some() {
            tracing::warn!(url = %paigasus_net_guard::redact_url(&server.url), reason = "userinfo", "an MCP server of the registry is skipped");
            continue;
        }
        let label_key = paigasus_kernel::tool_policy::normalise(&server.label);
        if routes.iter().any(|r| r.label_key == label_key) {
            tracing::warn!(url = %paigasus_net_guard::redact_url(&server.url), reason = "duplicate_label", "an MCP server of the registry is skipped");
            continue;
        }
        routes.push(McpRoute { label: server.label, label_key, url });
    }
    // A stable sort: the token does not depend on the order of IAM. The duplicate rule above keeps the
    // first server in IAM order among equal keys.
    routes.sort_by(|a, b| a.label_key.cmp(&b.label_key));
    routes
}

/// The floor of a `GetCompiledFloorPolicies` answer. Version 0 is a valid empty floor (R6).
pub(crate) fn floor_from_response(r: GetCompiledFloorPoliciesResponse) -> Result<PolicyText, SourceError> {
    let set = r.set.ok_or_else(|| malformed("the answer has no set"))?;
    check_set(&set, ToolPolicySetKind::Floor)?;
    Ok(PolicyText {
        text: set.cedar_policies,
        version: format!("f{}", set.version),
        conditions: set.conditions,
        max_window_ms: set.max_window_ms,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use paigasus_proto::paigasus::iam::v1::{HistoryCondition, ToolPolicySettings};

    use super::*;

    const ORG: &str = "0190a100-0000-7000-8000-0000000000a1";

    #[test]
    fn a_bearer_value_is_sensitive_and_only_ascii_text_gives_one() {
        let value = bearer_of(b" SERVICE-KEY\r\n").expect("a value");
        assert_eq!(value.as_encoded_bytes(), b"Bearer SERVICE-KEY");
        assert!(value.is_sensitive());
        for raw in ["KEY\nKEY".as_bytes(), "KEY-ä".as_bytes(), b"KEY\xff"] {
            assert_eq!(bearer_of(raw).err().as_deref(), Some("invalid data"));
        }
    }

    fn org() -> Uuid {
        Uuid::try_parse(ORG).expect("uuid")
    }

    fn set(version: u64) -> CompiledToolPolicySet {
        CompiledToolPolicySet {
            kind: ToolPolicySetKind::Tenant as i32,
            org_id: ORG.to_owned(),
            version,
            cedar_policies: "permit(principal, action, resource);".to_owned(),
            catalog_names: vec!["read_file".to_owned()],
            ..Default::default()
        }
    }

    fn settings(mode: ToolPolicyMode, fail: ToolPolicyFailMode) -> ToolPolicySettings {
        ToolPolicySettings {
            mode: mode as i32,
            fail_mode: fail as i32,
            ..Default::default()
        }
    }

    fn with_hooks(names: &[&str]) -> ToolPolicySettings {
        ToolPolicySettings {
            webhooks: names.iter().map(|n| (*n).to_owned()).collect(),
            ..settings(ToolPolicyMode::Enforce, ToolPolicyFailMode::Closed)
        }
    }

    fn response(set: CompiledToolPolicySet, settings: ToolPolicySettings) -> GetCompiledToolPoliciesResponse {
        GetCompiledToolPoliciesResponse {
            set: Some(set),
            settings: Some(settings),
            floor_version: 3,
            mcp_servers: Vec::new(),
        }
    }

    fn condition() -> HistoryCondition {
        HistoryCondition {
            slot: "h0".to_owned(),
            policy_id: "p".to_owned(),
            ..Default::default()
        }
    }

    fn is_malformed<T: std::fmt::Debug>(r: Result<T, SourceError>) -> bool {
        matches!(r, Err(SourceError::Malformed(_)))
    }

    #[test]
    fn a_tenant_response_maps_text_catalog_settings_and_token() {
        let t = tenant_from_response(org(), response(set(7), settings(ToolPolicyMode::Enforce, ToolPolicyFailMode::Open))).expect("maps");
        assert_eq!(t.text, "permit(principal, action, resource);");
        assert_eq!(t.catalog, ["read_file"]);
        assert_eq!(t.version, "t7:enforce:open::j0");
        assert_eq!(
            t.settings,
            Some(TenantSettings {
                mode: TenantMode::Enforce,
                on_unavailable: OnUnavailable::Open,
                webhooks: Arc::from([]),
                judge: false,
            })
        );
    }

    #[test]
    fn a_judge_flag_change_alone_changes_the_token() {
        let judge = |on: bool| ToolPolicySettings {
            judge: on,
            ..settings(ToolPolicyMode::Enforce, ToolPolicyFailMode::Closed)
        };
        let on = tenant_from_response(org(), response(set(3), judge(true))).expect("on");
        let off = tenant_from_response(org(), response(set(3), judge(false))).expect("off");
        assert_eq!(on.version, "t3:enforce:closed::j1");
        assert_eq!(off.version, "t3:enforce:closed::j0");
        assert!(on.settings.expect("settings").judge);
        assert!(!off.settings.expect("settings").judge);
    }

    #[test]
    fn a_settings_change_alone_changes_the_version_token() {
        let a = tenant_from_response(org(), response(set(7), settings(ToolPolicyMode::Enforce, ToolPolicyFailMode::Open))).expect("a");
        let b = tenant_from_response(org(), response(set(7), settings(ToolPolicyMode::LogOnly, ToolPolicyFailMode::Open))).expect("b");
        let c = tenant_from_response(org(), response(set(7), settings(ToolPolicyMode::Enforce, ToolPolicyFailMode::Closed))).expect("c");
        assert_eq!(
            [a.version.as_str(), b.version.as_str(), c.version.as_str()],
            ["t7:enforce:open::j0", "t7:log_only:open::j0", "t7:enforce:closed::j0"]
        );
    }

    #[test]
    fn a_webhook_list_change_alone_changes_the_token() {
        let a = tenant_from_response(org(), response(set(3), with_hooks(&["acme_dlp"]))).unwrap();
        let b = tenant_from_response(org(), response(set(3), with_hooks(&[]))).unwrap();
        assert_eq!(a.version, "t3:enforce:closed:8.acme_dlp:j0");
        assert_eq!(b.version, "t3:enforce:closed::j0");
    }

    #[test]
    fn an_unsorted_or_doubled_list_gives_the_sorted_token() {
        let t = tenant_from_response(org(), response(set(3), with_hooks(&["b", "a", "b"]))).unwrap();
        assert_eq!(t.version, "t3:enforce:closed:1.a,1.b:j0");
        assert_eq!(&*t.settings.unwrap().webhooks, ["a", "b"]);
    }

    #[test]
    fn the_token_tells_apart_lists_that_a_plain_join_would_merge() {
        let token = |names: &[&str]| tenant_from_response(org(), response(set(3), with_hooks(names))).unwrap().version;
        assert_ne!(token(&["a", "b"]), token(&["a,b"]));
        assert_ne!(token(&[]), token(&[""]));
    }

    #[test]
    fn a_bad_name_keeps_the_tenant_set_and_is_not_malformed() {
        let t = tenant_from_response(org(), response(set(3), with_hooks(&["Bad Name\u{7}"]))).expect("not malformed");
        assert_eq!(t.text, "permit(principal, action, resource);");
        assert_eq!(&*t.settings.unwrap().webhooks, ["Bad Name\u{7}"]);
    }

    #[test]
    fn version_0_is_an_empty_tenant_set() {
        let empty = CompiledToolPolicySet {
            kind: ToolPolicySetKind::Tenant as i32,
            ..Default::default()
        };
        let t = tenant_from_response(org(), response(empty, settings(ToolPolicyMode::Off, ToolPolicyFailMode::Closed))).expect("valid");
        assert_eq!((t.text.as_str(), t.catalog.len(), t.version.as_str()), ("", 0, "t0:off:closed::j0"));
    }

    #[test]
    fn a_set_with_a_history_condition_loads_with_its_text_catalog_and_settings() {
        // The set loads in every mode, with its text, its catalog and its settings.
        for (mode, fail, token) in [
            (ToolPolicyMode::LogOnly, ToolPolicyFailMode::Closed, "t2:log_only:closed::j0"),
            (ToolPolicyMode::Enforce, ToolPolicyFailMode::Open, "t2:enforce:open::j0"),
            (ToolPolicyMode::Off, ToolPolicyFailMode::Closed, "t2:off:closed::j0"),
        ] {
            let mut s = set(2);
            s.conditions.push(condition());
            let t = tenant_from_response(org(), response(s, settings(mode, fail))).expect("loads");
            assert_eq!(
                (t.text.as_str(), t.catalog.as_slice(), t.version.as_str()),
                ("permit(principal, action, resource);", ["read_file".to_owned()].as_slice(), token)
            );
            assert!(t.settings.is_some());
        }
        // The org check and the kind check still refuse a set with a condition.
        let mut other = set(2);
        other.conditions.push(condition());
        other.org_id = "0190a100-0000-7000-8000-0000000000b2".to_owned();
        assert!(is_malformed(tenant_from_response(org(), response(other, settings(ToolPolicyMode::Off, ToolPolicyFailMode::Open)))));
        let mut floor_kind = set(2);
        floor_kind.conditions.push(condition());
        floor_kind.kind = ToolPolicySetKind::Floor as i32;
        assert!(is_malformed(tenant_from_response(org(), response(floor_kind, settings(ToolPolicyMode::Off, ToolPolicyFailMode::Open)))));
    }

    #[test]
    fn the_iam_source_copies_the_conditions_and_the_window() {
        let mut tenant = set(2);
        tenant.conditions.push(condition());
        tenant.max_window_ms = 86_400_000;
        let t = tenant_from_response(org(), response(tenant, settings(ToolPolicyMode::Enforce, ToolPolicyFailMode::Closed))).expect("loads");
        assert_eq!((t.conditions.len(), t.max_window_ms), (1, 86_400_000));
        assert_eq!(t.conditions[0], condition());
        let floor = GetCompiledFloorPoliciesResponse {
            set: Some(CompiledToolPolicySet {
                kind: ToolPolicySetKind::Floor as i32,
                version: 4,
                conditions: vec![condition()],
                max_window_ms: 86_400_000,
                ..Default::default()
            }),
        };
        let f = floor_from_response(floor).expect("loads");
        assert_eq!((f.conditions.len(), f.max_window_ms), (1, 86_400_000));
        assert_eq!(f.conditions[0], condition());
    }

    #[test]
    fn an_unspecified_mode_or_fail_mode_is_malformed() {
        assert!(is_malformed(tenant_from_response(
            org(),
            response(set(1), settings(ToolPolicyMode::Unspecified, ToolPolicyFailMode::Open))
        )));
        assert!(is_malformed(tenant_from_response(
            org(),
            response(set(1), settings(ToolPolicyMode::Off, ToolPolicyFailMode::Unspecified))
        )));
        let unknown = ToolPolicySettings {
            mode: 99,
            fail_mode: ToolPolicyFailMode::Open as i32,
            ..Default::default()
        };
        assert!(is_malformed(tenant_from_response(org(), response(set(1), unknown))));
        // An absent set or absent settings is malformed too, and so is a floor-kind set.
        assert!(is_malformed(tenant_from_response(org(), GetCompiledToolPoliciesResponse::default())));
        let no_settings = GetCompiledToolPoliciesResponse {
            set: Some(set(1)),
            settings: None,
            floor_version: 0,
            mcp_servers: Vec::new(),
        };
        assert!(is_malformed(tenant_from_response(org(), no_settings)));
        let mut floor_kind = set(1);
        floor_kind.kind = ToolPolicySetKind::Floor as i32;
        assert!(is_malformed(tenant_from_response(org(), response(floor_kind, settings(ToolPolicyMode::Off, ToolPolicyFailMode::Open)))));
    }

    #[test]
    fn a_set_for_another_org_is_malformed() {
        let mut s = set(2);
        s.org_id = "0190a100-0000-7000-8000-0000000000b2".to_owned();
        assert!(is_malformed(tenant_from_response(org(), response(s, settings(ToolPolicyMode::Off, ToolPolicyFailMode::Open)))));
        let mut s = set(2);
        s.org_id = String::new();
        assert!(is_malformed(tenant_from_response(org(), response(s, settings(ToolPolicyMode::Off, ToolPolicyFailMode::Open)))));
    }

    #[test]
    fn an_empty_floor_is_valid_and_a_floor_with_a_condition_loads() {
        let floor = |version, conditions: Vec<HistoryCondition>| GetCompiledFloorPoliciesResponse {
            set: Some(CompiledToolPolicySet {
                kind: ToolPolicySetKind::Floor as i32,
                version,
                cedar_policies: "forbid(principal, action, resource);".to_owned(),
                conditions,
                ..Default::default()
            }),
        };
        let ok = floor_from_response(floor(4, vec![])).expect("valid");
        assert_eq!((ok.text.as_str(), ok.version.as_str()), ("forbid(principal, action, resource);", "f4"));
        assert_eq!(floor_from_response(floor(0, vec![])).expect("empty floor").version, "f0");
        // A floor with a condition loads with its text.
        let with = floor_from_response(floor(4, vec![condition()])).expect("loads");
        assert_eq!((with.text.as_str(), with.version.as_str()), ("forbid(principal, action, resource);", "f4"));
        assert!(is_malformed(floor_from_response(GetCompiledFloorPoliciesResponse::default())));
        let tenant_kind = GetCompiledFloorPoliciesResponse { set: Some(set(1)) };
        assert!(is_malformed(floor_from_response(tenant_kind)));
    }

    fn server(label: &str, url: &str, enabled: bool) -> paigasus_proto::paigasus::iam::v1::McpServer {
        paigasus_proto::paigasus::iam::v1::McpServer {
            label: label.to_owned(),
            url: url.to_owned(),
            enabled,
            ..Default::default()
        }
    }

    fn tenant_with(servers: Vec<paigasus_proto::paigasus::iam::v1::McpServer>) -> TenantPolicies {
        let r = GetCompiledToolPoliciesResponse {
            set: Some(set(2)),
            settings: Some(settings(ToolPolicyMode::Enforce, ToolPolicyFailMode::Closed)),
            mcp_servers: servers,
            ..Default::default()
        };
        tenant_from_response(org(), r).expect("valid")
    }

    #[test]
    fn a_url_with_userinfo_is_skipped() {
        let t = tenant_with(vec![
            server("a", "https://user:pass@mcp.example.com/x", true),
            server("b", "https://user@mcp.example.com/x", true),
            server("c", "https://:pass@mcp.example.com/x", true),
            server("ok", "https://mcp.example.com/x", true),
        ]);
        let labels: Vec<&str> = t.mcp_servers.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["ok"]);
    }

    #[test]
    fn a_url_that_does_not_parse_or_has_another_scheme_is_skipped() {
        let t = tenant_with(vec![
            server("bad", "not a url", true),
            server("ftp", "ftp://mcp.example.com/x", true),
            server("file", "file:///etc/passwd", true),
            server("off", "https://mcp.example.com/off", false),
            server("ok", "http://mcp.example.com:8080/x", true),
        ]);
        let labels: Vec<&str> = t.mcp_servers.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["ok"]);
    }

    #[test]
    fn the_registry_is_part_of_the_version_token() {
        let none = tenant_with(vec![]);
        assert_eq!(none.version, "t2:enforce:closed::j0", "an empty registry keeps the old token");
        let one = tenant_with(vec![server("a", "https://mcp.example.com/1", true)]);
        let other = tenant_with(vec![server("a", "https://mcp.example.com/2", true)]);
        assert_ne!(one.version, none.version);
        assert_ne!(one.version, other.version);
    }

    #[test]
    fn a_duplicate_label_key_is_skipped_and_the_first_wins() {
        let t = tenant_with(vec![server("Git", "https://mcp.example.com/first", true), server("git", "https://mcp.example.com/second", true)]);
        assert_eq!(t.mcp_servers.len(), 1);
        assert_eq!(t.mcp_servers[0].url.as_str(), "https://mcp.example.com/first");
    }

    #[test]
    fn the_registry_is_sorted_by_label_key_and_the_token_ignores_iam_order() {
        let a = tenant_with(vec![server("b", "https://mcp.example.com/b", true), server("A", "https://mcp.example.com/a", true)]);
        let b = tenant_with(vec![server("A", "https://mcp.example.com/a", true), server("b", "https://mcp.example.com/b", true)]);
        let keys: Vec<&str> = a.mcp_servers.iter().map(|m| m.label_key.as_str()).collect();
        assert_eq!(keys, ["a", "b"]);
        assert_eq!(a.version, b.version);
    }
}
