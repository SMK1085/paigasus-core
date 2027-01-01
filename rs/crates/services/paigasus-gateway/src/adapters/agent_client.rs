// SPDX-License-Identifier: Apache-2.0

//! The client of the external agents (SMA-1040, spec SMA-1038 section 8.6).
//!
//! It is built with [`EgressGuard`], as the MCP client is: no proxy, no redirect, `https` to global
//! addresses only, and private addresses only through `[[agents.private_target]]`. It refuses each address
//! of the [`DenyList`], and it makes no call before that list is ready. A target that can be a server whose name did not
//! resolve yet is refused ([`DenyList::holds_back`]). It keeps no idle connection, so
//! each call makes a new connection and the address check runs each time. It never sends a call again: by
//! default, `reqwest` does this for some HTTP/2 errors.
//!
//! The request holds only what [`AgentClients::start`] sets. The `authorization` header holds the credential of
//! the agent from the registry (SMA-1045), and an agent with no credential gets no such header. The header goes
//! over plain `http` too, when a private target permits `http`. No value of an answer header leaves this file.
//! An error holds a class only: no address, no URL and no text of the agent.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures::stream::BoxStream;
use futures::{StreamExt, TryStreamExt};
use paigasus_net_guard::{Lookup, literal_ip};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use reqwest::{StatusCode, Url};
use uuid::Uuid;

use crate::adapters::deny_list::DenyList;
use crate::adapters::egress_guard::{EgressGuard, GuardedClients, refused_by_resolver};
use crate::adapters::upstream::{ExtraCaError, build_extra_ca_client};
use crate::application::agent_credential::AgentBearer;
use crate::config::AgentsConfig;
use crate::domain::agent_call::CallReason;

/// The config key of the CA bundle, for the error text of a failed build.
const CA_KEY: &str = "agents.extra_ca_bundle_path";
/// The `user-agent` of a call.
const GATEWAY_USER_AGENT: &str = "paigasus-gateway";
const EVENT_STREAM: &str = "text/event-stream";

/// Why a call to an agent gave no stream. The client of the gateway sees three reasons only.
/// `agent-credential-refused` and `agent-unavailable` come from this type. `agent-credential-unavailable` comes
/// before the call, when the credential of the agent does not open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentCallError {
    /// The scheme or the address is not permitted for the org, or the URL has user info.
    Address,
    Connect,
    /// No answer headers in `agents.first_byte_timeout_ms`.
    Timeout,
    Redirect,
    /// 401 or 403.
    Credential,
    /// Each other status that is not 200.
    Status,
    /// 200 with a type that is not `text/event-stream`.
    NotSse,
}

impl AgentCallError {
    /// The value of the label `outcome` and of the log field.
    #[must_use]
    pub fn outcome(self) -> &'static str {
        match self {
            Self::Address => "address",
            Self::Connect => "connect",
            Self::Timeout => "timeout",
            Self::Redirect => "redirect",
            Self::Credential => "credential",
            Self::Status => "status",
            Self::NotSse => "not_sse",
        }
    }

    /// The reason in the record of the call.
    #[must_use]
    pub fn reason(self) -> CallReason {
        match self {
            Self::Address => CallReason::AddressRefused,
            Self::Connect => CallReason::Connect,
            Self::Timeout => CallReason::Timeout,
            Self::Redirect => CallReason::Redirect,
            Self::Credential => CallReason::CredentialRefused,
            Self::Status => CallReason::UpstreamStatus,
            Self::NotSse => CallReason::NotSse,
        }
    }
}

/// The connection to the agent broke. It holds no detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamBroken;

/// The bytes of an answer. A drop closes the connection to the agent.
pub type AgentStream = BoxStream<'static, Result<Bytes, StreamBroken>>;

/// The clients of the external agents. Build one time at the start.
pub struct AgentClients {
    clients: GuardedClients,
    denied: Arc<DenyList>,
    first_byte: Duration,
}

impl AgentClients {
    /// # Errors
    /// [`ExtraCaError`] when `agents.extra_ca_bundle_path` cannot be used, or a build fails.
    pub fn build(cfg: &AgentsConfig, denied: Arc<DenyList>, lookup: Arc<dyn Lookup>) -> Result<Self, ExtraCaError> {
        let connect = Duration::from_millis(cfg.connect_timeout_ms);
        let no_deps: Vec<IpAddr> = Vec::new();
        let clients = EgressGuard::new(no_deps, lookup).with_deny_list(Some(Arc::clone(&denied))).build(&cfg.private_target, |guard| {
            build_extra_ca_client(CA_KEY, cfg.extra_ca_bundle_path.as_deref(), connect, |b| {
                guard(b).pool_max_idle_per_host(0).retry(reqwest::retry::never())
            })
        })?;
        Ok(Self {
            clients,
            denied,
            // The limit of the run counts from the start of the call too.
            first_byte: Duration::from_millis(cfg.first_byte_timeout_ms).min(Duration::from_secs(cfg.sse_max_stream_secs)),
        })
    }

    /// Send `body` to the agent at `url`, with its credential when it has one, and return its event stream.
    ///
    /// # Errors
    /// The class of the failure.
    pub async fn start(&self, org: Uuid, url: &str, bearer: Option<&AgentBearer>, body: Vec<u8>) -> Result<AgentStream, AgentCallError> {
        let url = Url::parse(url).map_err(|_| AgentCallError::Address)?;
        // `reqwest` makes a second `Authorization` header of the user info.
        if !url.username().is_empty() || url.password().is_some() {
            return Err(AgentCallError::Address);
        }
        let (guarded, _) = self.clients.pick(org, url.scheme()).map_err(|_| AgentCallError::Address)?;
        // The route checks this first. An incomplete list must refuse here too.
        if !self.denied.ready() {
            return Err(AgentCallError::Address);
        }
        // A server whose name did not resolve yet: the list cannot refuse its address.
        if let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default())
            && self.denied.holds_back(host, port)
        {
            return Err(AgentCallError::Address);
        }
        // An IP literal does not reach the resolver.
        if literal_ip(&url).is_some_and(|ip| !guarded.permits(ip)) {
            return Err(AgentCallError::Address);
        }
        let mut request = guarded
            .client
            .post(url)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, EVENT_STREAM)
            .header(USER_AGENT, GATEWAY_USER_AGENT)
            .body(body);
        if let Some(bearer) = bearer {
            request = request.header(AUTHORIZATION, bearer.header_value());
        }
        let answer = match tokio::time::timeout(self.first_byte, request.send()).await {
            Err(_) => return Err(AgentCallError::Timeout),
            Ok(Err(e)) if refused_by_resolver(&e) => return Err(AgentCallError::Address),
            Ok(Err(e)) if e.is_timeout() => return Err(AgentCallError::Timeout),
            Ok(Err(_)) => return Err(AgentCallError::Connect),
            Ok(Ok(answer)) => answer,
        };
        match answer.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(AgentCallError::Credential),
            status if status.is_redirection() => return Err(AgentCallError::Redirect),
            _ => return Err(AgentCallError::Status),
        }
        let is_sse = answer
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case(EVENT_STREAM));
        if !is_sse {
            return Err(AgentCallError::NotSse);
        }
        Ok(answer.bytes_stream().map_err(|_| StreamBroken).boxed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::adapters::deny_list::DenyName;
    use crate::config::PrivateTarget;
    use futures::future::BoxFuture;
    use std::net::SocketAddr;
    use tokio::net::TcpListener;

    #[test]
    fn each_error_has_its_reason() {
        use AgentCallError::{Address, Connect, Credential, NotSse, Redirect, Status, Timeout};
        for (error, want) in [
            (Address, CallReason::AddressRefused),
            (Connect, CallReason::Connect),
            (Timeout, CallReason::Timeout),
            (Redirect, CallReason::Redirect),
            (Credential, CallReason::CredentialRefused),
            (Status, CallReason::UpstreamStatus),
            (NotSse, CallReason::NotSse),
        ] {
            assert_eq!(error.reason(), want, "{error:?}");
        }
    }

    struct NoNames;

    impl Lookup for NoNames {
        fn lookup(&self, _host: &str, _port: u16) -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
            Box::pin(async { Err(std::io::Error::other("no such name")) })
        }
    }

    /// SMA-1148: while the store name is not resolved, a target on its port or with its host name gets no
    /// connection. Another target is called.
    #[tokio::test]
    async fn a_target_that_can_be_an_unresolved_server_is_not_called() {
        let store = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let other = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let (store_port, other_port) = (store.local_addr().expect("address").port(), other.local_addr().expect("address").port());
        let org = Uuid::from_u128(1);
        let cfg = AgentsConfig {
            private_target: vec![PrivateTarget {
                org,
                cidrs: vec!["127.0.0.0/8".to_owned()],
            }],
            ..AgentsConfig::default()
        };
        let name = DenyName {
            host: "db.example.test".to_owned(),
            port: store_port,
            origin: "usage.store.database_url".to_owned(),
            wait: false,
        };
        let denied = Arc::new(DenyList::new(vec![name], Vec::new(), Arc::new(NoNames)));
        let clients = AgentClients::build(&cfg, denied, Arc::new(NoNames)).expect("clients");

        for url in [format!("http://127.0.0.1:{store_port}/run"), format!("http://DB.Example.Test.:{other_port}/run")] {
            let result = clients.start(org, &url, None, Vec::new()).await;
            assert_eq!(result.err(), Some(AgentCallError::Address), "{url}");
        }

        let url = format!("http://127.0.0.1:{other_port}/run");
        let (result, connected) = tokio::join!(clients.start(org, &url, None, Vec::new()), async {
            tokio::time::timeout(Duration::from_secs(10), other.accept()).await.map(drop)
        });
        assert!(connected.is_ok(), "a connection to the other target");
        assert_eq!(result.err(), Some(AgentCallError::Connect));
        assert!(tokio::time::timeout(Duration::from_millis(100), store.accept()).await.is_err(), "a connection to the store port");
    }
}
