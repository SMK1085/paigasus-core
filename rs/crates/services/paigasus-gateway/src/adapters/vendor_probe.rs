// SPDX-License-Identifier: Apache-2.0

//! The [`VendorProbe`] of the credential test (SMA-995): `GET /v1/models` through the client that
//! the model calls use, so it has the same address check, TLS roots and redirect rule. It reads
//! the status only. It logs nothing: the caller logs the outcome and the cause.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use paigasus_iam_core::model_registry::ModelProvider;
use reqwest::{StatusCode, Url};
use uuid::Uuid;

use crate::adapters::egress_guard::refused_by_resolver;
use crate::adapters::upstream::UpstreamError;
use crate::adapters::upstream_pool::{ClientRefused, ModelClients};
use crate::application::credential_test::{ProbeResult, VendorProbe};
use crate::application::model_routes::UpstreamKey;

/// Probes a vendor with the pooled model clients.
#[derive(Debug)]
pub struct ModelClientsProbe {
    pub clients: Arc<ModelClients>,
    /// The longest wait for the status of the vendor.
    pub timeout: Duration,
}

#[async_trait]
impl VendorProbe for ModelClientsProbe {
    async fn probe(&self, org: Uuid, provider: ModelProvider, base_url: Option<&str>, key: &UpstreamKey) -> ProbeResult {
        let client = match self.clients.client_for(org, provider, base_url) {
            Ok(client) => client,
            Err(refusal) => return refused(refusal),
        };
        match client.probe_models(key, self.timeout).await {
            // The base URL of the client is the effective one: with no `base_url`, it is the
            // operator's default.
            Ok(status) => answered(provider, client.base_url(), status),
            Err(UpstreamError::InvalidHeaderValue { .. }) => ProbeResult::KeyInvalid,
            Err(e) => ProbeResult::Unreachable { cause: cause(&e) },
        }
    }
}

/// The result for an answer of the server at `base`, the effective base URL of the client.
fn answered(provider: ModelProvider, base: &str, status: StatusCode) -> ProbeResult {
    ProbeResult::Answered {
        status: status.as_u16(),
        vendor_address: vendor_address(provider, base),
    }
}

/// The result when [`ModelClients::client_for`] gives no client.
fn refused(refusal: ClientRefused) -> ProbeResult {
    match refusal {
        ClientRefused::Scheme | ClientRefused::Address => ProbeResult::AddressRefused,
        ClientRefused::ProviderOff => ProbeResult::ProviderOff,
    }
}

/// True when `base` is the API of the vendor of `provider`: `https`, the host of the vendor, the
/// default port and an empty path. Only such a server proves a key with a 2xx answer (spec A5). An
/// `openai_compatible` credential has no vendor.
#[must_use]
pub fn vendor_address(provider: ModelProvider, base: &str) -> bool {
    let host = match provider {
        ModelProvider::Anthropic => "api.anthropic.com",
        ModelProvider::OpenAi => "api.openai.com",
        ModelProvider::OpenAiCompatible => return false,
    };
    Url::parse(base).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some(host)
            && url.port_or_known_default() == Some(443)
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

/// A short fixed word for why no answer came. It holds no URL, host or vendor text.
fn cause(error: &UpstreamError) -> &'static str {
    let (UpstreamError::Connect { source, .. } | UpstreamError::Timeout { source, .. } | UpstreamError::Transport { source, .. }) = error else {
        return "transport";
    };
    if refused_by_resolver(source) {
        "address_refused"
    } else if source.is_timeout() {
        "timeout"
    } else if in_chain(source, is_tls) {
        "tls"
    } else if source.is_dns() {
        "dns"
    } else if source.is_connect() {
        "connect"
    } else {
        "transport"
    }
}

/// True when `found` is true for `error` or one of its sources.
fn in_chain(error: &(dyn Error + 'static), found: impl Fn(&(dyn Error + 'static)) -> bool) -> bool {
    let mut next = Some(error);
    while let Some(e) = next {
        if found(e) {
            return true;
        }
        next = e.source();
    }
    false
}

/// A rustls failure: `tokio-rustls` gives it as an I/O error of the kind `InvalidData`, which can
/// be inside another I/O error.
fn is_tls(error: &(dyn Error + 'static)) -> bool {
    let mut io = error.downcast_ref::<std::io::Error>();
    while let Some(e) = io {
        if e.kind() == std::io::ErrorKind::InvalidData {
            return true;
        }
        io = e.get_ref().and_then(|inner| inner.downcast_ref::<std::io::Error>());
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::adapters::upstream_pool::UpstreamTimeouts;
    use crate::config::OpenAiConfig;

    #[test]
    fn a_client_refusal_is_a_probe_result() {
        assert_eq!(refused(ClientRefused::Scheme), ProbeResult::AddressRefused);
        assert_eq!(refused(ClientRefused::Address), ProbeResult::AddressRefused);
        assert_eq!(refused(ClientRefused::ProviderOff), ProbeResult::ProviderOff);
    }

    /// The clients with no `base_url` of a credential, for the default URLs of the vendors, count
    /// as the vendor's address. The test builds clients and sends nothing.
    #[test]
    fn the_default_vendor_clients_answer_from_the_vendor_address() {
        let openai = OpenAiConfig {
            base_url: "https://api.openai.com".to_owned(),
            extra_ca_bundle_path: None,
        };
        let timeouts = UpstreamTimeouts {
            connect: Duration::from_secs(5),
            first_byte: Duration::from_secs(30),
            stream_idle: Duration::from_secs(30),
        };
        // No `[upstream.anthropic]` table: the pool uses its own default URL.
        let clients = ModelClients::operator(&openai, None, timeouts).expect("clients build");
        for provider in [ModelProvider::Anthropic, ModelProvider::OpenAi] {
            let client = clients.client_for(Uuid::from_u128(1), provider, None).expect("a client");
            assert_eq!(
                answered(provider, client.base_url(), StatusCode::OK),
                ProbeResult::Answered { status: 200, vendor_address: true },
                "{provider:?}"
            );
        }
    }

    #[test]
    fn only_the_api_of_the_vendor_is_a_vendor_address() {
        use ModelProvider::{Anthropic, OpenAi, OpenAiCompatible};
        let table = [
            (Anthropic, "https://api.anthropic.com", true),
            (Anthropic, "https://api.anthropic.com/", true),
            (Anthropic, "https://API.Anthropic.COM", true),
            (Anthropic, "https://api.anthropic.com:443", true),
            (OpenAi, "https://api.openai.com", true),
            (OpenAi, "https://api.openai.com/", true),
            (OpenAi, "https://API.OPENAI.COM/", true),
            (Anthropic, "https://api.openai.com", false),
            (OpenAi, "https://api.anthropic.com", false),
            (OpenAi, "http://api.openai.com", false),
            (OpenAi, "https://api.openai.com:8443", false),
            (OpenAi, "https://api.openai.com/v1", false),
            (OpenAi, "https://api.openai.com//", false),
            (OpenAi, "https://api.openai.com?x=1", false),
            (OpenAi, "https://api.openai.com#x", false),
            (OpenAi, "https://user@api.openai.com", false),
            (OpenAi, "https://api.openai.com.evil.test", false),
            (OpenAi, "not a url", false),
            (OpenAiCompatible, "https://api.openai.com", false),
            (OpenAiCompatible, "https://api.anthropic.com", false),
        ];
        for (provider, base, want) in table {
            assert_eq!(vendor_address(provider, base), want, "{provider:?} {base}");
        }
    }
}
