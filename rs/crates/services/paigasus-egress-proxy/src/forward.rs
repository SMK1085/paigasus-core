// SPDX-License-Identifier: Apache-2.0

//! The inner service of a tunnel (spec §8.4 item 3, §8.6): it forwards a request that the
//! `EgressPolicyLayer` prepared, over the checked connector, to the `CONNECT` host. It answers
//! every failure itself with an error status and sets its outcome (ruling F5), so its error type
//! is `Infallible`.
//!
//! [`RouteInjector`] gives the layer the credential of a tunnel: the static header, or the OAuth
//! access token of the refresh service. It reads the bindings of the run for each request (ruling
//! F12): a credential that a re-check disabled, replaced or dropped stops at once, also on an
//! open tunnel.
//!
//! The 401 rule (spec §8.7): after an upstream 401 on a request that used an OAuth token, the
//! forwarder tells the refresh service, which refreshes in the background when the token is
//! older than 60 s or the answer says `error="invalid_token"`. The request is not replayed.

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use http::header::{CONNECTION, UPGRADE, WWW_AUTHENTICATE};
use http::uri::Authority as UriAuthority;
use http::{HeaderMap, HeaderName, Request, Response, StatusCode, Uri, Version};
use http_body_util::BodyExt as _;
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use paigasus_egress_core::layer::Resolved;
use paigasus_egress_core::{Authority, InjectError, Injector, Outcome, TokenStamp};
use tokio::sync::OwnedSemaphorePermit;
use tokio_util::sync::CancellationToken;

use crate::bindings::{BoundCredential, Route};
use crate::oauth::refresh::{RefreshError, RefreshService};
use crate::proxy::ProxyDeps;
use crate::registry::RunEntry;
use crate::upstream::{BoxBody, BoxError, CheckedConnector, ConnectError, PoolKey, UpstreamClient, UpstreamError, UpstreamPool, client_tls, connect_error, websocket_handshake};

/// The time from sending an upstream request to its response head (and for a websocket
/// handshake). The body is not limited.
pub const UPSTREAM_RESPONSE_TIMEOUT: Duration = Duration::from_secs(60);

/// The ALPN protocols of the upstream clients.
pub const UPSTREAM_ALPN: [&[u8]; 2] = [b"h2", b"http/1.1"];

/// Hop-by-hop response headers (RFC 9110 section 7.6.1). The `Upgrade` and `Connection` of a
/// `101` stay: the client needs them.
const HOP_BY_HOP: [&str; 8] = ["connection", "keep-alive", "proxy-connection", "proxy-authenticate", "te", "trailer", "transfer-encoding", "upgrade"];

/// The `(id, generation)` of the credential of a tunnel route, `None` for an egress domain.
pub fn route_credential(route: &Route) -> Option<&Arc<BoundCredential>> {
    match route {
        Route::Inject(c) => Some(c),
        _ => None,
    }
}

/// The injector of a tunnel: a static credential, an OAuth credential, or none for an egress
/// domain.
pub struct RouteInjector {
    entry: Arc<RunEntry>,
    connect: Authority,
    /// The credential that the tunnel was opened for; `None` for an egress domain.
    bound: Option<Arc<BoundCredential>>,
    refresh: Arc<RefreshService>,
}

impl RouteInjector {
    /// `route` is the route of `connect` when the tunnel was opened (`Inject` or `Pass`).
    pub fn new(entry: Arc<RunEntry>, connect: Authority, route: &Route, refresh: Arc<RefreshService>) -> RouteInjector {
        let bound = route_credential(route).cloned();
        RouteInjector { entry, connect, bound, refresh }
    }
}

#[async_trait]
impl Injector for RouteInjector {
    async fn injection(&self) -> Result<Option<Resolved>, InjectError> {
        // Ruling F12: the route of this request, not the route of the tunnel.
        let route = self.entry.current_bindings().route(self.connect.host(), self.connect.port());
        match (route, &self.bound) {
            // The same credential: the same id, kind and binding (the D6 identity), at any
            // generation. A rotation of the refresh token (G + 1) keeps an open tunnel; a new
            // binding, a disable or a drop (Task 8, sticky) stops it. The credential of this
            // request is the current one, so its secret and its token are the current ones.
            (Route::Inject(c), Some(bound)) if same_credential(&c, bound) => match &c.injection {
                Some(injection) => Ok(Some((Arc::clone(injection), None))),
                // An OAuth kind: the access token and its stamp, never an un-injected pass.
                None => match self.refresh.access_token(&c).await {
                    // A re-check may have disabled or replaced the credential while the refresh
                    // ran. The refresh itself is not cancelled (it may store a rotation). A
                    // rotation to a later generation of the same credential still passes.
                    Ok((injection, stamp)) => match self.entry.current_bindings().route(self.connect.host(), self.connect.port()) {
                        Route::Inject(live) if same_credential(&live, bound) => Ok(Some((injection, Some(stamp)))),
                        _ => Err(InjectError::Unusable),
                    },
                    Err(RefreshError::Unusable) => Err(InjectError::Unusable),
                    Err(RefreshError::Failed) => Err(InjectError::RefreshFailed),
                },
            },
            (Route::Pass, None) => Ok(None),
            // The credential was disabled, replaced or dropped, or the host changed its route.
            _ => Err(InjectError::Unusable),
        }
    }
}

/// True when `current` is the credential `bound` of a tunnel, maybe at another generation. The
/// pool key keeps the generation, but the extra CA and the private ranges are part of the
/// binding, so a connection of the old generation is still a connection for this binding.
fn same_credential(current: &BoundCredential, bound: &BoundCredential) -> bool {
    current.id == bound.id && current.kind == bound.kind && current.binding == bound.binding
}

/// The forwarder of one tunnel.
#[derive(Clone)]
pub struct Forward {
    connect: Authority,
    credential: Option<Arc<BoundCredential>>,
    deps: Arc<ProxyDeps>,
    pool: Arc<UpstreamPool>,
    /// The run: a websocket copy ends with it.
    cancel: CancellationToken,
    /// The connection permit of the tunnel: a websocket copy holds it, so a websocket counts
    /// against `max_connections_per_run` for its whole life.
    permit: Arc<OwnedSemaphorePermit>,
}

impl Forward {
    pub fn new(connect: Authority, route: &Route, deps: Arc<ProxyDeps>, pool: Arc<UpstreamPool>, cancel: CancellationToken, permit: Arc<OwnedSemaphorePermit>) -> Forward {
        Forward {
            connect,
            credential: route_credential(route).cloned(),
            deps,
            pool,
            cancel,
            permit,
        }
    }

    /// The pooled connector and client of the route. A credential uses its own private ranges
    /// and extra CA; an egress domain uses no private range (spec §8.3, ruling F14) and the
    /// platform roots.
    fn upstream(&self) -> Result<(CheckedConnector, UpstreamClient), UpstreamError> {
        let deps = &self.deps;
        match &self.credential {
            Some(c) => self.pool.try_entry(PoolKey::Credential(c.id, c.generation), || {
                let tls = client_tls(c.binding.upstream_ca_pem.as_deref(), &UPSTREAM_ALPN)?;
                Ok(CheckedConnector::new(
                    Arc::clone(&deps.resolver),
                    Arc::clone(&deps.addresses),
                    c.binding.allow_private_cidrs.clone().into(),
                    tls,
                ))
            }),
            None => self.pool.try_entry(PoolKey::Egress, || {
                Ok(CheckedConnector::new(
                    Arc::clone(&deps.resolver),
                    Arc::clone(&deps.addresses),
                    Arc::from([]),
                    Arc::clone(&deps.egress_tls),
                ))
            }),
        }
    }

    async fn forward(self, mut req: Request<Incoming>) -> Response<BoxBody> {
        // The tunnel checked the flag when the request started. The request may have waited since
        // (an OAuth refresh, a host lookup), so the flag is read again right before dispatch.
        if self.deps.suspended.load(std::sync::atomic::Ordering::Acquire) {
            return answer(StatusCode::SERVICE_UNAVAILABLE, Outcome::Suspended);
        }
        let Ok((connector, client)) = self.upstream() else {
            return answer(StatusCode::BAD_GATEWAY, Outcome::UpstreamError);
        };
        // The stamp of the OAuth token that the layer injected, for the 401 rule.
        let stamp = req.extensions().get::<TokenStamp>().copied();
        drop_default_port(&mut req, &self.connect);
        // The upstream connection decides h1 or h2 (ALPN); the client refuses an h2 request
        // on an h1 connection.
        *req.version_mut() = Version::HTTP_11;
        // After the policy, an `Upgrade` header is left only on a websocket handshake.
        if req.headers().contains_key(UPGRADE) {
            return self.websocket(&connector, req, stamp).await;
        }
        let req = req.map(box_body);
        match tokio::time::timeout(UPSTREAM_RESPONSE_TIMEOUT, client.request(req)).await {
            Ok(Ok(response)) => {
                self.after_answer(&response, stamp);
                upstream_response(response)
            }
            Ok(Err(e)) if connect_error(&e) == Some(&ConnectError::AddressDenied) => answer(StatusCode::FORBIDDEN, Outcome::DeniedIp),
            Ok(Err(_)) | Err(_) => answer(StatusCode::BAD_GATEWAY, Outcome::UpstreamError),
        }
    }

    /// A websocket handshake with the credential, then the two streams copied both ways. The
    /// frames are not masked (spec §8.6, R4).
    async fn websocket(&self, connector: &CheckedConnector, mut req: Request<Incoming>, stamp: Option<TokenStamp>) -> Response<BoxBody> {
        let client_side = hyper::upgrade::on(&mut req);
        let req = req.map(box_body);
        match tokio::time::timeout(UPSTREAM_RESPONSE_TIMEOUT, websocket_handshake(connector, req)).await {
            Ok(Ok((response, Some(upstream)))) => {
                let cancel = self.cancel.clone();
                let permit = Arc::clone(&self.permit);
                tokio::spawn(async move {
                    let _permit = permit;
                    let Ok(client) = client_side.await else { return };
                    let mut client = TokioIo::new(client);
                    let mut upstream = TokioIo::new(upstream);
                    tokio::select! {
                        () = cancel.cancelled() => {}
                        _ = tokio::io::copy_bidirectional(&mut client, &mut upstream) => {}
                    }
                });
                response.map(box_body)
            }
            // Not `101`: the upstream answer goes back to the client.
            Ok(Ok((response, None))) => {
                self.after_answer(&response, stamp);
                upstream_response(response)
            }
            Ok(Err(UpstreamError::Connect(ConnectError::AddressDenied))) => answer(StatusCode::FORBIDDEN, Outcome::DeniedIp),
            Ok(Err(_)) | Err(_) => answer(StatusCode::BAD_GATEWAY, Outcome::UpstreamError),
        }
    }
}

impl Forward {
    /// The 401 rule: a 401 on a request with an OAuth token goes to the refresh service, which
    /// checks the token age and the back-off. The request is not replayed.
    fn after_answer(&self, response: &Response<Incoming>, stamp: Option<TokenStamp>) {
        if response.status() != StatusCode::UNAUTHORIZED {
            return;
        }
        if let (Some(stamp), Some(credential)) = (stamp, &self.credential) {
            self.deps.refresh.on_unauthorized(Arc::clone(credential), stamp, says_invalid_token(response.headers()));
        }
    }
}

/// True when a `WWW-Authenticate` value has the auth parameter `error=invalid_token` (RFC 6750
/// §3), as a token or a quoted string, in any case of the name.
fn says_invalid_token(headers: &HeaderMap) -> bool {
    headers.get_all(WWW_AUTHENTICATE).iter().filter_map(|v| v.to_str().ok()).any(has_invalid_token)
}

/// A lexical element of a `WWW-Authenticate` value (RFC 7235 §2.1 and §4.1).
#[derive(Debug, PartialEq)]
enum Lex {
    /// A token, or a scheme name.
    Word(String),
    /// A quoted-string, with the backslash escapes resolved.
    Quoted(String),
    Equals,
}

/// Split a value into words, quoted strings and `=`. A comma or a space outside a quoted
/// string only separates; inside a quoted string it is text.
fn lex_challenges(value: &str) -> Vec<Lex> {
    let mut out = Vec::new();
    let mut chars = value.chars().peekable();
    while let Some(&c) = chars.peek() {
        match c {
            ',' | ' ' | '\t' => {
                chars.next();
            }
            '=' => {
                chars.next();
                out.push(Lex::Equals);
            }
            '"' => {
                chars.next();
                let mut text = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => text.extend(chars.next()),
                        c => text.push(c),
                    }
                }
                out.push(Lex::Quoted(text));
            }
            _ => {
                let mut word = String::new();
                while let Some(&c) = chars.peek() {
                    if matches!(c, ',' | ' ' | '\t' | '=' | '"') {
                        break;
                    }
                    word.push(c);
                    chars.next();
                }
                out.push(Lex::Word(word));
            }
        }
    }
    out
}

/// True when one header value has `error` = `invalid_token` as an auth-param of any challenge.
/// A param is a word, `=`, then a word or a quoted string; a scheme name is a word that no `=`
/// follows.
fn has_invalid_token(value: &str) -> bool {
    lex_challenges(value).windows(3).any(|w| match w {
        [Lex::Word(name), Lex::Equals, Lex::Word(v) | Lex::Quoted(v)] => name.eq_ignore_ascii_case("error") && v == "invalid_token",
        _ => false,
    })
}

impl tower::Service<Request<Incoming>> for Forward {
    type Response = Response<BoxBody>;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Response<BoxBody>, Infallible>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: Request<Incoming>) -> Self::Future {
        let this = self.clone();
        Box::pin(async move { Ok(this.forward(req).await) })
    }
}

fn box_body<B>(body: B) -> BoxBody
where
    B: hyper::body::Body<Data = bytes::Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    body.map_err(Into::into).boxed_unsync()
}

/// An answer of the forwarder: a status, an empty body and the outcome.
fn answer(status: StatusCode, outcome: Outcome) -> Response<BoxBody> {
    let mut response = Response::new(BoxBody::default());
    *response.status_mut() = status;
    response.extensions_mut().insert(outcome);
    response
}

/// The upstream response with its hop-by-hop headers removed (not for a `101`).
fn upstream_response(response: Response<Incoming>) -> Response<BoxBody> {
    let mut response = response.map(box_body);
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        remove_hop_by_hop(response.headers_mut());
    }
    response
}

fn remove_hop_by_hop(headers: &mut HeaderMap) {
    let named: Vec<HeaderName> = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|t| HeaderName::from_bytes(t.trim().as_bytes()).ok())
        .collect();
    for name in named {
        headers.remove(name);
    }
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
}

/// Port 443 leaves the upstream URI, so `Host` and `:authority` name the host only, as most
/// clients send it (a signed request covers the host). The `CONNECT` host stays the only source.
fn drop_default_port<B>(req: &mut Request<B>, connect: &Authority) {
    if connect.port() != 443 {
        return;
    }
    let mut parts = req.uri().clone().into_parts();
    let Ok(authority) = UriAuthority::try_from(connect.host()) else { return };
    parts.authority = Some(authority);
    if let Ok(uri) = Uri::from_parts(parts) {
        *req.uri_mut() = uri;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paigasus_egress_core::parse_connect;

    #[test]
    fn port_443_leaves_the_upstream_uri_and_another_port_stays() {
        let mut req = Request::get("https://api.test:443/a?b=1").body(()).unwrap();
        drop_default_port(&mut req, &parse_connect("api.test:443").unwrap());
        assert_eq!(req.uri(), "https://api.test/a?b=1");

        let mut req = Request::get("https://api.test:8443/a").body(()).unwrap();
        drop_default_port(&mut req, &parse_connect("api.test:8443").unwrap());
        assert_eq!(req.uri(), "https://api.test:8443/a");
    }

    #[test]
    fn only_the_error_parameter_invalid_token_counts() {
        let says = |values: &[&str]| {
            let mut headers = HeaderMap::new();
            for v in values {
                headers.append(WWW_AUTHENTICATE, v.parse().unwrap());
            }
            says_invalid_token(&headers)
        };
        assert!(says(&[r#"Bearer error="invalid_token""#]));
        assert!(says(&[r#"Bearer realm="api", error="invalid_token", error_description="expired""#]));
        assert!(says(&["Bearer realm=api,Error=invalid_token"]));
        assert!(says(&[r#"Bearer error= "invalid_token""#]), "a space after the equals sign");
        assert!(says(&[r#"Bearer error ="invalid_token""#]), "a space before the equals sign");
        assert!(says(&[r#"Bearer realm="api", error = "invalid_token""#]));
        assert!(!says(&[r#"Bearer xerror= "invalid_token""#]), "another name");
        assert!(says(&[r#"Basic realm="x""#, r#"Bearer error="invalid_token""#]), "any of the values");
        assert!(!says(&[]));
        assert!(!says(&[r#"Bearer realm="api""#]));
        assert!(!says(&[r#"Bearer error="insufficient_scope""#]));
        assert!(!says(&[r#"Bearer error_description="invalid_token""#]), "another parameter");
        assert!(!says(&[r#"Bearer error="invalid_token_x""#]));
    }

    #[test]
    fn quoting_follows_the_auth_param_syntax() {
        let says = |value: &str| has_invalid_token(value);
        assert!(says("Bearer error=invalid_token"), "plain");
        assert!(says(r#"Bearer error="invalid_token""#), "quoted");
        assert!(says(r#"BEARER ERROR="invalid_token""#), "case of the scheme and the name");
        assert!(!says(r#"Bearer error_description="the error=invalid_token was seen""#), "text in another quoted value");
        assert!(
            !says(r#"Bearer error="insufficient_scope", error_description="x, error=invalid_token""#),
            "after a comma in a quoted value"
        );
        assert!(
            says(r#"Bearer error_description="a, b=c \"quoted\" d", error="invalid_token""#),
            "a quoted value with a comma, an equals sign and an escaped quote"
        );
        assert!(!says(r#"Bearer error_description="a \" error=invalid_token""#), "an escaped quote does not end the value");
        assert!(says(r#"Basic realm="x", Bearer realm="api", error="invalid_token""#), "two challenges in one value");
        assert!(!says(r#"Basic error="x", Bearer realm="api, error=invalid_token""#));
        assert!(says(r#"Bearer error = "invalid_token""#), "spaces around the equals sign");
    }

    #[test]
    fn hop_by_hop_response_headers_are_removed() {
        let mut headers = HeaderMap::new();
        headers.insert("connection", "x-private, keep-alive".parse().unwrap());
        headers.insert("x-private", "1".parse().unwrap());
        headers.insert("transfer-encoding", "chunked".parse().unwrap());
        headers.insert("content-type", "text/plain".parse().unwrap());
        remove_hop_by_hop(&mut headers);
        assert_eq!(headers.len(), 1);
        assert!(headers.contains_key("content-type"));
    }
}
