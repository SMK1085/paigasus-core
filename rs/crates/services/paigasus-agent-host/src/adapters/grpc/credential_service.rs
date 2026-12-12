// SPDX-License-Identifier: Apache-2.0

//! The gRPC `CredentialService` (SMA-919 spec §6.1). Each RPC goes through the common path of
//! [`GrpcSlot`]: the slot, the authentication, then the handler. The handler maps the request
//! and calls `CredentialAdmin`, which owns the access rule and the field rules.
//!
//! **The secret.** A request message holds the secret in a prost `Bytes`. [`draft_from_pb`] moves
//! the bytes into a [`Zeroizing`] buffer at once, and no response type has a secret field. The
//! prost `Bytes` of the request itself cannot be wiped: it is a shared buffer.
//!
//! **Errors.** A field error names the field only. An unknown id and an id of another org give
//! the same `PERMISSION_DENIED`: `CredentialAdmin` enforces that, and this module adds no
//! `NOT_FOUND` of its own.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use paigasus_agent_host_core::ids::PrincipalId;
use paigasus_agent_host_core::registry::PageRequest;
use paigasus_egress_core::{Binding, ClientAuth, CredentialDraft, CredentialKind, CredentialRecord, CredentialSecret, CredentialState, HeaderFormat, HostRules, parse_host_pattern};
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::credential_kind::Kind as PbKind;
use paigasus_proto::paigasus::agents::v1::credential_service_server::{CredentialService, CredentialServiceServer};
use tonic::{Request, Response, Status};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::slot::{GrpcAdmin, GrpcSlot};
use crate::adapters::http::agents::dto::{org_prn, parse_org_prn};
use crate::adapters::iam::Iam;
use crate::application::agents::{AdminError, page_size_of, page_token};
use crate::application::credentials::{CredentialAdmin, ReplaceDraft};
use crate::config::EgressConfig;

impl GrpcAdmin for CredentialAdmin {
    const SERVICE: &'static str = "CredentialService";

    fn iam(&self) -> &Arc<dyn Iam> {
        CredentialAdmin::iam(self)
    }
}

/// The slot of the `CredentialService`.
pub type CredentialGrpcSlot = GrpcSlot<CredentialAdmin>;

/// The `CredentialService` to mount, or `None`. The service exists only with an `[egress]`
/// section: no section, no service, and a call gets `UNIMPLEMENTED`. `main` and the tests share
/// this one decision.
#[must_use]
pub fn mount_credential_service(egress: Option<&EgressConfig>, slot: &CredentialGrpcSlot) -> Option<CredentialServiceServer<CredentialGrpcSlot>> {
    egress.is_some().then(|| CredentialServiceServer::new(slot.clone()))
}

fn invalid(field: &'static str) -> AdminError {
    AdminError::InvalidCredentialField(field)
}

fn org_of(raw: &str) -> Result<Uuid, AdminError> {
    parse_org_prn(raw).map_err(|_| invalid("org_prn"))
}

fn principal_of(raw: &str) -> Result<PrincipalId, AdminError> {
    PrincipalId::parse(raw).map_err(|_| invalid("principal_prn"))
}

fn credential_id(raw: &str) -> Result<Uuid, AdminError> {
    Uuid::parse_str(raw).map_err(|_| invalid("credential_id"))
}

/// The header format of a request value. `UNSPECIFIED` and a number outside the enum are invalid.
fn header_format(number: i32) -> Result<HeaderFormat, AdminError> {
    match pb::HeaderFormat::try_from(number) {
        Ok(pb::HeaderFormat::Bearer) => Ok(HeaderFormat::Bearer),
        Ok(pb::HeaderFormat::Raw) => Ok(HeaderFormat::Raw),
        Ok(pb::HeaderFormat::Unspecified) | Err(_) => Err(invalid("format")),
    }
}

/// The client authentication of a request value. `UNSPECIFIED` is the default
/// (`client_secret_basic`, spec §6.1). A number outside the enum is invalid.
fn client_auth(number: i32) -> Result<ClientAuth, AdminError> {
    match pb::ClientAuth::try_from(number) {
        Ok(pb::ClientAuth::Unspecified | pb::ClientAuth::ClientSecretBasic) => Ok(ClientAuth::ClientSecretBasic),
        Ok(pb::ClientAuth::ClientSecretPost) => Ok(ClientAuth::ClientSecretPost),
        Err(_) => Err(invalid("client_auth")),
    }
}

fn kind_of(kind: Option<pb::CredentialKind>) -> Result<CredentialKind, AdminError> {
    match kind.and_then(|k| k.kind).ok_or_else(|| invalid("kind"))? {
        PbKind::StaticHeader(k) => Ok(CredentialKind::StaticHeader {
            header: k.header,
            format: header_format(k.format)?,
        }),
        PbKind::Basic(k) => Ok(CredentialKind::Basic { username: k.username }),
        PbKind::OauthRefresh(k) => Ok(CredentialKind::OAuthRefresh {
            token_url: k.token_url,
            client_id: k.client_id,
            scopes: k.scopes,
            client_auth: client_auth(k.client_auth)?,
        }),
        PbKind::OauthClientCredentials(k) => Ok(CredentialKind::OAuthClientCredentials {
            token_url: k.token_url,
            client_id: k.client_id,
            scopes: k.scopes,
            audience: k.audience,
            client_auth: client_auth(k.client_auth)?,
        }),
    }
}

/// The binding of a request. It checks the syntax of each host only: the operator limits (the
/// port list, the wildcard policy and the public suffix list) are the rules of `CredentialAdmin`.
fn binding_of(binding: Option<pb::CredentialBinding>) -> Result<Binding, AdminError> {
    let binding = binding.ok_or_else(|| invalid("binding"))?;
    let mut hosts = Vec::with_capacity(binding.hosts.len());
    for h in &binding.hosts {
        let port = u16::try_from(h.port).map_err(|_| invalid("hosts"))?;
        let rules = HostRules {
            allow_wildcard: true,
            allowed_ports: &[port],
        };
        hosts.push(parse_host_pattern(&h.host, port, &rules).map_err(|_| invalid("hosts"))?);
    }
    let allow_private_cidrs = binding
        .allow_private_cidrs
        .iter()
        .map(|c| c.parse().map_err(|_| invalid("allow_private_cidrs")))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Binding {
        hosts,
        allow_wildcard: binding.allow_wildcard,
        allow_private_cidrs,
        upstream_ca_pem: (!binding.upstream_ca_pem.is_empty()).then_some(binding.upstream_ca_pem),
        placeholder_env: (!binding.placeholder_env.is_empty()).then_some(binding.placeholder_env),
    })
}

/// The secret of a request, in a redacting type. The bytes move into `Zeroizing` buffers here.
fn secret_of(secret: Option<pb::CredentialSecret>) -> Result<CredentialSecret, AdminError> {
    let secret = secret.ok_or_else(|| invalid("secret"))?;
    Ok(CredentialSecret {
        value: Zeroizing::new(secret.value.to_vec()),
        client_secret: (!secret.client_secret.is_empty()).then(|| Zeroizing::new(secret.client_secret.to_vec())),
    })
}

/// The kind, the binding and the secret of a request. A missing part, an `UNSPECIFIED` enum, a bad
/// CIDR and a bad host or port are [`AdminError::InvalidCredentialField`] with the field name.
pub fn draft_from_pb(
    kind: Option<pb::CredentialKind>,
    binding: Option<pb::CredentialBinding>,
    secret: Option<pb::CredentialSecret>,
) -> Result<(CredentialKind, Binding, CredentialSecret), AdminError> {
    Ok((kind_of(kind)?, binding_of(binding)?, secret_of(secret)?))
}

fn state_of(number: i32) -> Result<CredentialState, AdminError> {
    match pb::CredentialState::try_from(number) {
        Ok(pb::CredentialState::Active) => Ok(CredentialState::Active),
        Ok(pb::CredentialState::Disabled) => Ok(CredentialState::Disabled),
        Ok(pb::CredentialState::NeedsReauthorization) => Ok(CredentialState::NeedsReauthorization),
        Ok(pb::CredentialState::Unreadable) => Ok(CredentialState::Unreadable),
        Ok(pb::CredentialState::Unspecified) | Err(_) => Err(invalid("state")),
    }
}

fn state_number(state: CredentialState) -> pb::CredentialState {
    match state {
        CredentialState::Active => pb::CredentialState::Active,
        CredentialState::Disabled => pb::CredentialState::Disabled,
        CredentialState::NeedsReauthorization => pb::CredentialState::NeedsReauthorization,
        CredentialState::Unreadable => pb::CredentialState::Unreadable,
    }
}

/// Sets a protobuf timestamp field from a chrono time. The type is named by the field that it
/// fills, so this crate needs no dependency on `prost-types`.
macro_rules! set_time {
    ($slot:expr, $time:expr) => {{
        let time: DateTime<Utc> = $time;
        $slot = Some(Default::default());
        if let Some(t) = $slot.as_mut() {
            t.seconds = time.timestamp();
            t.nanos = i32::try_from(time.timestamp_subsec_nanos()).unwrap_or(0);
        }
    }};
}

/// The public view of a stored credential. The store keeps the display columns only, so the
/// fields of the kind that are not display columns (the header, the username, the client id)
/// stay empty. No secret field exists.
#[must_use]
pub fn credential_to_pb(record: &CredentialRecord) -> pb::Credential {
    let display = &record.display;
    let scopes = display.scopes.clone();
    let token_url = display.token_url.clone().unwrap_or_default();
    let kind = match record.kind.as_str() {
        "static_header" => Some(PbKind::StaticHeader(pb::StaticHeaderKind::default())),
        "basic" => Some(PbKind::Basic(pb::BasicKind::default())),
        "oauth_refresh" => Some(PbKind::OauthRefresh(pb::OAuthRefreshKind {
            token_url,
            scopes,
            ..Default::default()
        })),
        "oauth_client_credentials" => Some(PbKind::OauthClientCredentials(pb::OAuthClientCredentialsKind {
            token_url,
            scopes,
            ..Default::default()
        })),
        _ => None,
    };
    let mut out = pb::Credential {
        credential_id: record.id.to_string(),
        org_prn: org_prn(record.org),
        principal_prn: PrincipalId::from_uuid(record.principal).as_prn().canonical(),
        name: record.name.clone(),
        kind: Some(pb::CredentialKind { kind }),
        binding: Some(pb::CredentialBinding {
            hosts: display
                .hosts
                .iter()
                .map(|h| pb::HostPattern {
                    host: h.host().to_owned(),
                    port: u32::from(h.port()),
                })
                .collect(),
            allow_wildcard: display.allow_wildcard,
            allow_private_cidrs: display.allow_private_cidrs.iter().map(ToString::to_string).collect(),
            upstream_ca_pem: String::new(),
            placeholder_env: display.placeholder_env.clone().unwrap_or_default(),
        }),
        state: state_number(record.state).into(),
        generation: record.generation,
        create_time: None,
        created_by: record.created_by.clone(),
        update_time: None,
        updated_by: record.updated_by.clone(),
    };
    set_time!(out.create_time, record.created_at);
    set_time!(out.update_time, record.updated_at);
    out
}

#[tonic::async_trait]
impl CredentialService for CredentialGrpcSlot {
    async fn create_credential(&self, request: Request<pb::CreateCredentialRequest>) -> Result<Response<pb::CreateCredentialResponse>, Status> {
        self.call("CreateCredential", request, |admin, caller, m| async move {
            let org = org_of(&m.org_prn)?;
            let principal = principal_of(&m.principal_prn)?;
            let (kind, binding, secret) = draft_from_pb(m.kind, m.binding, m.secret)?;
            let draft = CredentialDraft { name: m.name, kind, binding, secret };
            let record = admin.create(&caller, org, principal, draft).await?;
            Ok(pb::CreateCredentialResponse {
                credential: Some(credential_to_pb(&record)),
            })
        })
        .await
    }

    async fn get_credential(&self, request: Request<pb::GetCredentialRequest>) -> Result<Response<pb::GetCredentialResponse>, Status> {
        self.call("GetCredential", request, |admin, caller, m| async move {
            let record = admin.get(&caller, credential_id(&m.credential_id)?).await?;
            Ok(pb::GetCredentialResponse {
                credential: Some(credential_to_pb(&record)),
            })
        })
        .await
    }

    async fn list_credentials(&self, request: Request<pb::ListCredentialsRequest>) -> Result<Response<pb::ListCredentialsResponse>, Status> {
        self.call("ListCredentials", request, |admin, caller, m| async move {
            let org = org_of(&m.org_prn)?;
            let principal = m.principal_prn.as_deref().map(principal_of).transpose()?;
            let size = page_size_of(m.page_size)?;
            let after = page_token::decode(&m.page_token, org, false)?;
            let page = admin.list(&caller, org, principal, PageRequest { size, after }).await?;
            Ok(pb::ListCredentialsResponse {
                credentials: page.items.iter().map(credential_to_pb).collect(),
                next_page_token: page.next_after.map(|last| page_token::encode(org, false, last)).unwrap_or_default(),
            })
        })
        .await
    }

    async fn update_credential(&self, request: Request<pb::UpdateCredentialRequest>) -> Result<Response<pb::UpdateCredentialResponse>, Status> {
        self.call("UpdateCredential", request, |admin, caller, m| async move {
            let id = credential_id(&m.credential_id)?;
            let state = m.state.map(state_of).transpose()?;
            let record = admin.update(&caller, id, m.name, state).await?;
            Ok(pb::UpdateCredentialResponse {
                credential: Some(credential_to_pb(&record)),
            })
        })
        .await
    }

    async fn replace_credential_secret(&self, request: Request<pb::ReplaceCredentialSecretRequest>) -> Result<Response<pb::ReplaceCredentialSecretResponse>, Status> {
        self.call("ReplaceCredentialSecret", request, |admin, caller, m| async move {
            let id = credential_id(&m.credential_id)?;
            let (kind, binding, secret) = draft_from_pb(m.kind, m.binding, m.secret)?;
            let record = admin.replace(&caller, id, ReplaceDraft { kind, binding, secret }).await?;
            Ok(pb::ReplaceCredentialSecretResponse {
                credential: Some(credential_to_pb(&record)),
            })
        })
        .await
    }

    async fn delete_credential(&self, request: Request<pb::DeleteCredentialRequest>) -> Result<Response<pb::DeleteCredentialResponse>, Status> {
        self.call("DeleteCredential", request, |admin, caller, m| async move {
            admin.delete(&caller, credential_id(&m.credential_id)?).await?;
            Ok(pb::DeleteCredentialResponse {})
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind() -> Option<pb::CredentialKind> {
        Some(pb::CredentialKind {
            kind: Some(PbKind::StaticHeader(pb::StaticHeaderKind {
                header: "authorization".to_owned(),
                format: pb::HeaderFormat::Bearer.into(),
            })),
        })
    }

    fn binding(host: &str, port: u32, cidr: &str) -> Option<pb::CredentialBinding> {
        Some(pb::CredentialBinding {
            hosts: vec![pb::HostPattern { host: host.to_owned(), port }],
            allow_private_cidrs: if cidr.is_empty() { Vec::new() } else { vec![cidr.to_owned()] },
            ..Default::default()
        })
    }

    fn secret() -> Option<pb::CredentialSecret> {
        Some(pb::CredentialSecret {
            value: b"0123456789abcdef".to_vec().into(),
            client_secret: Default::default(),
        })
    }

    fn field(r: Result<(CredentialKind, Binding, CredentialSecret), AdminError>) -> &'static str {
        match r.expect_err("a field error") {
            AdminError::InvalidCredentialField(f) => f,
            other => panic!("not a field error: {other:?}"),
        }
    }

    #[test]
    fn a_valid_request_converts() {
        let (kind, binding, secret) = draft_from_pb(kind(), binding("api.example.com", 443, ""), secret()).expect("valid");
        assert_eq!(kind.as_str(), "static_header");
        assert_eq!(binding.hosts[0].to_string(), "api.example.com:443");
        assert_eq!(secret.value.len(), 16);
        assert_eq!(format!("{secret:?}"), "CredentialSecret([REDACTED])");
    }

    #[test]
    fn a_missing_part_names_its_field() {
        assert_eq!(field(draft_from_pb(None, binding("a.example.com", 443, ""), secret())), "kind");
        assert_eq!(field(draft_from_pb(kind(), None, secret())), "binding");
        assert_eq!(field(draft_from_pb(kind(), binding("a.example.com", 443, ""), None)), "secret");
        assert_eq!(field(draft_from_pb(Some(pb::CredentialKind { kind: None }), binding("a.example.com", 443, ""), secret())), "kind");
    }

    #[test]
    fn an_unspecified_header_format_is_invalid() {
        let k = Some(pb::CredentialKind {
            kind: Some(PbKind::StaticHeader(pb::StaticHeaderKind {
                header: "authorization".to_owned(),
                format: 0,
            })),
        });
        assert_eq!(field(draft_from_pb(k, binding("a.example.com", 443, ""), secret())), "format");
    }

    #[test]
    fn a_bad_host_port_or_cidr_names_its_field() {
        assert_eq!(field(draft_from_pb(kind(), binding("A.example.com", 443, ""), secret())), "hosts");
        assert_eq!(field(draft_from_pb(kind(), binding("a.example.com", 70_000, ""), secret())), "hosts");
        assert_eq!(field(draft_from_pb(kind(), binding("a.example.com", 443, "not a cidr"), secret())), "allow_private_cidrs");
    }

    #[test]
    fn the_state_numbers_map_and_unspecified_is_invalid() {
        assert_eq!(state_of(1).unwrap(), CredentialState::Active);
        assert_eq!(state_of(2).unwrap(), CredentialState::Disabled);
        assert_eq!(state_of(0).unwrap_err(), AdminError::InvalidCredentialField("state"));
        assert_eq!(state_of(9).unwrap_err(), AdminError::InvalidCredentialField("state"));
    }
}
