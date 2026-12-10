// SPDX-License-Identifier: Apache-2.0

//! The credential model: kinds, bindings, secrets and states.

use std::fmt;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::host::HostPattern;

/// How a static header value is built from the secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeaderFormat {
    /// `Bearer <secret>`
    Bearer,
    /// `<secret>` as it is
    Raw,
}

/// How an OAuth client authenticates at the token endpoint.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientAuth {
    #[default]
    ClientSecretBasic,
    ClientSecretPost,
}

/// The kind of a credential and the fields that only this kind has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CredentialKind {
    StaticHeader {
        header: String,
        format: HeaderFormat,
    },
    Basic {
        username: String,
    },
    #[serde(rename = "oauth_refresh")]
    OAuthRefresh {
        token_url: String,
        client_id: String,
        #[serde(default)]
        scopes: Vec<String>,
        #[serde(default)]
        client_auth: ClientAuth,
    },
    #[serde(rename = "oauth_client_credentials")]
    OAuthClientCredentials {
        token_url: String,
        client_id: String,
        #[serde(default)]
        scopes: Vec<String>,
        #[serde(default)]
        audience: Option<String>,
        #[serde(default)]
        client_auth: ClientAuth,
    },
}

impl CredentialKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::StaticHeader { .. } => "static_header",
            Self::Basic { .. } => "basic",
            Self::OAuthRefresh { .. } => "oauth_refresh",
            Self::OAuthClientCredentials { .. } => "oauth_client_credentials",
        }
    }
}

/// Where a credential may go and how it appears in the sandbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub hosts: Vec<HostPattern>,
    #[serde(default)]
    pub allow_wildcard: bool,
    #[serde(default)]
    pub allow_private_cidrs: Vec<ipnet::IpNet>,
    #[serde(default)]
    pub upstream_ca_pem: Option<String>,
    #[serde(default)]
    pub placeholder_env: Option<String>,
}

/// The secret bytes. The `Debug` output never holds them.
pub struct CredentialSecret {
    pub value: Zeroizing<Vec<u8>>,
    pub client_secret: Option<Zeroizing<Vec<u8>>>,
}

impl fmt::Debug for CredentialSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CredentialSecret([REDACTED])")
    }
}

/// The life-cycle state of a stored credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialState {
    Active,
    Disabled,
    NeedsReauthorization,
    Unreadable,
}

impl CredentialState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Disabled => "disabled",
            Self::NeedsReauthorization => "needs_reauthorization",
            Self::Unreadable => "unreadable",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "active" => Some(Self::Active),
            "disabled" => Some(Self::Disabled),
            "needs_reauthorization" => Some(Self::NeedsReauthorization),
            "unreadable" => Some(Self::Unreadable),
            _ => None,
        }
    }
}

/// Limits that the operator sets for all credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperatorLimits {
    pub allowed_ports: Vec<u16>,
    pub allow_private_cidrs: Vec<ipnet::IpNet>,
    pub max_credentials_per_principal: u32,
}

/// A credential as a caller submits it, before it is sealed.
#[derive(Debug)]
pub struct CredentialDraft {
    pub name: String,
    pub kind: CredentialKind,
    pub binding: Binding,
    pub secret: CredentialSecret,
}
