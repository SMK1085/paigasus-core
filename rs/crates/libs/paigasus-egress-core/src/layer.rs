// SPDX-License-Identifier: Apache-2.0

//! The egress policy as a `tower` layer: check the request, ask the injector for a credential,
//! rewrite the headers, call the inner service, mask the response.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use http::header::{CONTENT_ENCODING, CONTENT_LENGTH};
use http::{HeaderMap, Request, Response, StatusCode};
use http_body::Body;
use tower::{Layer, Service};
use zeroize::Zeroizing;

use crate::mask::{MaskedBody, mask_header_value};
use crate::outcome::Outcome;
use crate::policy::{Authority, Denial, HeaderPolicy, Injection, check_request};

/// When the OAuth access token of a request was made. The injector puts it into the request
/// extensions, so the 401 rule of the forwarder knows which token the upstream refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenStamp {
    pub refreshed_at: DateTime<Utc>,
}

/// A marker in the response extensions: the response of an injected request was not masked,
/// because its `Content-Encoding` is not `identity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaskSkipped;

/// Why the injector cannot give a credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InjectError {
    /// The credential cannot be used (403, `credential_unusable`).
    #[error("the credential cannot be used")]
    Unusable,
    /// The token refresh failed (502, `refresh_failed`).
    #[error("the token refresh failed")]
    RefreshFailed,
}

/// The injection of one request, and the stamp of its token (only an OAuth token has one).
pub type Resolved = (Arc<Injection>, Option<TokenStamp>);

/// The source of the credential for the host of one tunnel.
#[async_trait]
pub trait Injector: Send + Sync {
    /// `Ok(None)`: no credential applies; the request passes with no injection.
    async fn injection(&self) -> Result<Option<Resolved>, InjectError>;
}

/// The layer. It holds the `CONNECT` authority and the SNI of one tunnel.
#[derive(Clone)]
pub struct EgressPolicyLayer {
    connect: Authority,
    sni: String,
    policy: Arc<HeaderPolicy>,
    injector: Arc<dyn Injector>,
}

impl EgressPolicyLayer {
    pub fn new(connect: Authority, sni: String, policy: Arc<HeaderPolicy>, injector: Arc<dyn Injector>) -> Self {
        EgressPolicyLayer { connect, sni, policy, injector }
    }
}

impl<S> Layer<S> for EgressPolicyLayer {
    type Service = EgressPolicy<S>;

    fn layer(&self, inner: S) -> EgressPolicy<S> {
        EgressPolicy { inner, layer: self.clone() }
    }
}

#[derive(Clone)]
pub struct EgressPolicy<S> {
    inner: S,
    layer: EgressPolicyLayer,
}

fn no_forms() -> Arc<[Zeroizing<Vec<u8>>]> {
    Arc::from(Vec::new())
}

/// An answer of the layer itself: a status, an empty body and the outcome.
fn refusal<RB: Default>(status: StatusCode, outcome: Outcome) -> Response<MaskedBody<RB>> {
    let mut response = Response::new(MaskedBody::new(RB::default(), no_forms()));
    *response.status_mut() = status;
    response.extensions_mut().insert(outcome);
    response
}

fn is_identity(headers: &HeaderMap) -> bool {
    headers
        .get_all(CONTENT_ENCODING)
        .iter()
        .all(|v| v.to_str().is_ok_and(|v| v.split(',').all(|t| t.trim().eq_ignore_ascii_case("identity"))))
}

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

impl<S, B, RB> Service<Request<B>> for EgressPolicy<S>
where
    S: Service<Request<B>, Response = Response<RB>> + Clone + Send + 'static,
    S::Future: Send + 'static,
    S::Error: Send + 'static,
    B: Send + 'static,
    RB: Body<Data = Bytes> + Default + Send + 'static,
{
    type Response = Response<MaskedBody<RB>>;
    type Error = S::Error;
    type Future = BoxFuture<Result<Self::Response, Self::Error>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: Request<B>) -> Self::Future {
        // The clone is not ready; the service that was polled ready is the one that is called.
        let clone = self.inner.clone();
        let mut inner = std::mem::replace(&mut self.inner, clone);
        let layer = self.layer.clone();
        Box::pin(async move {
            let (mut parts, body) = request.into_parts();
            if let Err(denial) = check_request(&layer.connect, &layer.sni, &parts) {
                let outcome = match denial {
                    Denial::Fronting => Outcome::DeniedFronting,
                    Denial::Method => Outcome::DeniedMethod,
                };
                return Ok(refusal(denial.status(), outcome));
            }
            let resolved = match layer.injector.injection().await {
                Ok(resolved) => resolved,
                Err(InjectError::Unusable) => return Ok(refusal(StatusCode::FORBIDDEN, Outcome::CredentialUnusable)),
                Err(InjectError::RefreshFailed) => return Ok(refusal(StatusCode::BAD_GATEWAY, Outcome::RefreshFailed)),
            };
            let (injection, stamp) = match resolved {
                Some((injection, stamp)) => (Some(injection), stamp),
                None => (None, None),
            };
            // A request that cannot be rebuilt for the upstream is never forwarded.
            if layer.policy.prepare(&mut parts, &layer.connect, injection.as_deref()).is_err() {
                return Ok(refusal(StatusCode::BAD_GATEWAY, Outcome::UpstreamError));
            }
            if let Some(stamp) = stamp {
                parts.extensions.insert(stamp);
            }
            let response = inner.call(Request::from_parts(parts, body)).await?;
            let (mut head, body) = response.into_parts();
            let Some(injection) = injection else {
                if head.extensions.get::<Outcome>().is_none() {
                    head.extensions.insert(Outcome::Passed);
                }
                return Ok(Response::from_parts(head, MaskedBody::new(body, no_forms())));
            };
            // Every header value of an injected response is masked, whatever the body does.
            let forms = injection.mask_forms();
            // The encoding is read from the original headers: a secret such as `identity` would
            // otherwise change the header value before the check.
            let identity = is_identity(&head.headers);
            let mut masked = HeaderMap::with_capacity(head.headers.len());
            for (name, value) in &head.headers {
                let value_masked = mask_header_value(value, forms);
                // A masked `Content-Length` is not a number. The body length does not change, so
                // the header is dropped and the transport sets the framing.
                if name == CONTENT_LENGTH && value_masked != *value {
                    continue;
                }
                // `identity` means no coding. A masked value would name a coding that does not
                // exist, so the header goes, like an absent one.
                if name == CONTENT_ENCODING && identity && value_masked != *value {
                    continue;
                }
                masked.append(name.clone(), value_masked);
            }
            head.headers = masked;
            let trailer_forms: Arc<[Zeroizing<Vec<u8>>]> = Arc::from(forms.to_vec());
            let body_forms = if identity {
                Arc::clone(&trailer_forms)
            } else {
                // The log line names no header value and no secret.
                tracing::warn!("response body not masked: content-encoding is not identity");
                head.extensions.insert(MaskSkipped);
                no_forms()
            };
            // The forwarder may have set its own outcome (`denied_ip`, `upstream_error`).
            if head.extensions.get::<Outcome>().is_none() {
                head.extensions.insert(Outcome::Injected);
            }
            // Trailers are text, never compressed, so they are masked in every case.
            Ok(Response::from_parts(head, MaskedBody::with_trailer_forms(body, body_forms, trailer_forms)))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use futures::executor::block_on;
    use http::{HeaderValue, Method};
    use http_body_util::{BodyExt as _, Full};
    use tower::ServiceExt as _;
    use tower::service_fn;

    use super::*;
    use crate::policy::parse_connect;

    const TOKEN: &str = "sekrit-token-value-0123";

    struct Fake(Result<Option<Resolved>, InjectError>);

    #[async_trait]
    impl Injector for Fake {
        async fn injection(&self) -> Result<Option<Resolved>, InjectError> {
            self.0.clone()
        }
    }

    fn bearer(stamp: Option<TokenStamp>) -> Fake {
        Fake(Ok(Some((Arc::new(Injection::bearer(TOKEN.as_bytes()).unwrap()), stamp))))
    }

    /// What the inner service saw, and how the inner service answers.
    #[derive(Clone, Default)]
    struct Probe {
        calls: Arc<AtomicUsize>,
        seen: Arc<Mutex<Vec<http::request::Parts>>>,
    }

    fn run(injector: Fake, sni: &str, request: Request<Full<Bytes>>, answer: impl Fn() -> Response<Full<Bytes>> + Clone + Send + 'static) -> (Probe, Response<MaskedBody<Full<Bytes>>>) {
        let probe = Probe::default();
        let p = probe.clone();
        let inner = service_fn(move |req: Request<Full<Bytes>>| {
            let p = p.clone();
            let answer = answer.clone();
            async move {
                p.calls.fetch_add(1, Ordering::SeqCst);
                p.seen.lock().unwrap().push(req.into_parts().0);
                Ok::<_, std::convert::Infallible>(answer())
            }
        });
        let layer = EgressPolicyLayer::new(parse_connect("api.test:443").unwrap(), sni.to_owned(), Arc::new(HeaderPolicy::default()), Arc::new(injector));
        let response = block_on(layer.layer(inner).oneshot(request)).unwrap();
        (probe, response)
    }

    fn req(method: Method) -> Request<Full<Bytes>> {
        Request::builder()
            .method(method)
            .uri("/v1/items")
            .header("host", "api.test")
            .header("authorization", "Bearer agent-key")
            .header("x-api-key", "agent-key")
            .body(Full::new(Bytes::new()))
            .unwrap()
    }

    fn ok(body: &'static str) -> impl Fn() -> Response<Full<Bytes>> + Clone + Send + 'static {
        move || Response::builder().header("x-echo", TOKEN).body(Full::new(Bytes::from(body))).unwrap()
    }

    fn body_of(response: Response<MaskedBody<Full<Bytes>>>) -> Vec<u8> {
        block_on(response.into_body().collect()).unwrap().to_bytes().to_vec()
    }

    fn has(hay: &[u8], needle: &str) -> bool {
        hay.windows(needle.len()).any(|w| w == needle.as_bytes())
    }

    #[test]
    fn a_denied_request_never_reaches_the_inner_service() {
        let (probe, r) = run(bearer(None), "other.test", req(Method::GET), ok("x"));
        assert_eq!(r.status(), StatusCode::MISDIRECTED_REQUEST);
        assert_eq!(r.extensions().get::<Outcome>(), Some(&Outcome::DeniedFronting));
        assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
        assert!(body_of(r).is_empty());

        let (probe, r) = run(bearer(None), "api.test", req(Method::TRACE), ok("x"));
        assert_eq!(r.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(r.extensions().get::<Outcome>(), Some(&Outcome::DeniedMethod));
        assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn an_unusable_credential_gives_403_and_a_refresh_failure_gives_502() {
        let (probe, r) = run(Fake(Err(InjectError::Unusable)), "api.test", req(Method::GET), ok("x"));
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        assert_eq!(r.extensions().get::<Outcome>(), Some(&Outcome::CredentialUnusable));
        assert_eq!(probe.calls.load(Ordering::SeqCst), 0);

        let (probe, r) = run(Fake(Err(InjectError::RefreshFailed)), "api.test", req(Method::GET), ok("x"));
        assert_eq!(r.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(r.extensions().get::<Outcome>(), Some(&Outcome::RefreshFailed));
        assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn the_inner_service_sees_the_injected_header_and_no_agent_credential() {
        let stamp = TokenStamp { refreshed_at: Utc::now() };
        let (probe, _) = run(bearer(Some(stamp)), "api.test", req(Method::GET), ok("x"));
        let seen = probe.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let parts = &seen[0];
        let values: Vec<_> = parts.headers.get_all("authorization").iter().collect();
        assert_eq!(values, [&HeaderValue::from_str(&format!("Bearer {TOKEN}")).unwrap()]);
        assert!(!parts.headers.contains_key("x-api-key"));
        assert_eq!(parts.extensions.get::<TokenStamp>(), Some(&stamp));
    }

    #[test]
    fn an_injected_response_is_masked_and_a_compressed_one_is_not() {
        let text: &'static str = "echo sekrit-token-value-0123 tail";
        let (_, r) = run(bearer(None), "api.test", req(Method::GET), ok(text));
        assert_eq!(r.extensions().get::<Outcome>(), Some(&Outcome::Injected));
        assert!(r.extensions().get::<MaskSkipped>().is_none());
        assert!(!has(r.headers().get("x-echo").unwrap().as_bytes(), TOKEN));
        let body = body_of(r);
        assert_eq!(body.len(), text.len());
        assert!(!has(&body, TOKEN));

        // An explicit `identity` is masked like an absent header.
        let identity = move || Response::builder().header("content-encoding", "Identity").body(Full::new(Bytes::from(text))).unwrap();
        let (_, r) = run(bearer(None), "api.test", req(Method::GET), identity);
        assert!(r.extensions().get::<MaskSkipped>().is_none());
        assert!(!has(&body_of(r), TOKEN));

        let gzip = move || {
            Response::builder()
                .header("content-encoding", "gzip")
                .header("x-echo", TOKEN)
                .body(Full::new(Bytes::from(text)))
                .unwrap()
        };
        let (_, r) = run(bearer(None), "api.test", req(Method::GET), gzip);
        assert!(r.extensions().get::<MaskSkipped>().is_some());
        // The headers of an injected response are masked, even when the body is not.
        assert!(!has(r.headers().get("x-echo").unwrap().as_bytes(), TOKEN));
        assert_eq!(body_of(r), text.as_bytes());
    }

    /// A body of fixed frames. The layer needs a body that has a `Default`.
    #[derive(Default)]
    struct Frames(std::collections::VecDeque<http_body::Frame<Bytes>>);

    impl Body for Frames {
        type Data = Bytes;
        type Error = std::convert::Infallible;

        fn poll_frame(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
            Poll::Ready(self.0.pop_front().map(Ok))
        }
    }

    #[test]
    fn a_compressed_response_still_has_its_trailers_masked() {
        let inner = service_fn(|_req: Request<Full<Bytes>>| async move {
            let mut trailers = HeaderMap::new();
            trailers.insert("x-echo", HeaderValue::from_static(TOKEN));
            let frames = Frames([http_body::Frame::data(Bytes::from_static(b"zipped")), http_body::Frame::trailers(trailers)].into());
            Ok::<_, std::convert::Infallible>(Response::builder().header("content-encoding", "gzip").body(frames).unwrap())
        });
        let layer = EgressPolicyLayer::new(parse_connect("api.test:443").unwrap(), "api.test".to_owned(), Arc::new(HeaderPolicy::default()), Arc::new(bearer(None)));
        let response = block_on(layer.layer(inner).oneshot(req(Method::GET))).unwrap();
        assert!(response.extensions().get::<MaskSkipped>().is_some());
        let collected = block_on(response.into_body().collect()).unwrap();
        let trailers = collected.trailers().cloned().expect("trailers");
        assert!(!has(trailers["x-echo"].as_bytes(), TOKEN), "the trailer is masked");
        assert_eq!(&collected.to_bytes()[..], b"zipped", "the compressed data is not masked");
    }

    #[test]
    fn a_secret_named_identity_does_not_switch_off_the_body_mask() {
        let injector = Fake(Ok(Some((Arc::new(Injection::bearer(b"identity").unwrap()), None))));
        let answer = || Response::builder().header("content-encoding", "identity").body(Full::new(Bytes::from("echo identity tail"))).unwrap();
        let (_, r) = run(injector, "api.test", req(Method::GET), answer);
        assert!(r.extensions().get::<MaskSkipped>().is_none());
        assert!(r.headers().get("content-encoding").is_none(), "no masked coding is sent");
        let body = body_of(r);
        assert!(!has(&body, "identity"));
    }

    #[test]
    fn a_content_length_that_equals_the_secret_is_not_returned_masked() {
        let injector = Fake(Ok(Some((Arc::new(Injection::bearer(b"123456789").unwrap()), None))));
        let answer = || {
            Response::builder()
                .header("content-length", "123456789")
                .header("x-echo", "123456789")
                .body(Full::new(Bytes::new()))
                .unwrap()
        };
        let (_, r) = run(injector, "api.test", req(Method::GET), answer);
        assert!(r.headers().get("content-length").is_none());
        assert!(!has(r.headers().get("x-echo").unwrap().as_bytes(), "123456789"));

        // An unchanged, valid length stays.
        let answer = || Response::builder().header("content-length", "5").body(Full::new(Bytes::from("hello"))).unwrap();
        let (_, r) = run(bearer(None), "api.test", req(Method::GET), answer);
        assert_eq!(r.headers().get("content-length").unwrap(), "5");
    }

    #[test]
    fn a_passed_request_gets_no_injection_and_no_masking() {
        let text: &'static str = "echo sekrit-token-value-0123 tail";
        let gzip = move || Response::builder().header("content-encoding", "gzip").body(Full::new(Bytes::from(text))).unwrap();
        let (probe, r) = run(Fake(Ok(None)), "api.test", req(Method::GET), gzip);
        assert_eq!(r.extensions().get::<Outcome>(), Some(&Outcome::Passed));
        assert!(r.extensions().get::<MaskSkipped>().is_none());
        let seen = probe.seen.lock().unwrap();
        // No injection: the agent header stays.
        assert_eq!(seen[0].headers.get("x-api-key").unwrap(), "agent-key");
        drop(seen);
        assert_eq!(body_of(r), text.as_bytes());

        let (_, r) = run(Fake(Ok(None)), "api.test", req(Method::GET), ok(text));
        assert_eq!(body_of(r), text.as_bytes());
    }

    #[test]
    fn an_outcome_set_by_the_inner_service_is_kept() {
        let denied = || {
            let mut r = Response::new(Full::new(Bytes::new()));
            *r.status_mut() = StatusCode::FORBIDDEN;
            r.extensions_mut().insert(Outcome::DeniedIp);
            r
        };
        let (_, r) = run(bearer(None), "api.test", req(Method::GET), denied);
        assert_eq!(r.extensions().get::<Outcome>(), Some(&Outcome::DeniedIp));
    }
}
