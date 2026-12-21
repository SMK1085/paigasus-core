// SPDX-License-Identifier: Apache-2.0

//! The gateway model adapter (SMA-851): the Helikon Anthropic provider behind the model
//! registry. It calls the `/v1/messages` route of the AI Gateway with the key of the agent host.
//!
//! The key is never in a log line, a `Debug` output, a serialized value or an error text. An
//! error names the path of a file, never the content of it.

use std::collections::HashMap;
use std::time::Duration;

use futures::StreamExt;
use futures::stream::BoxStream;
use paigasus_helikon::core::{CancellationToken, Model, ModelCapabilities, ModelError, ModelEvent, ModelRequest};
use paigasus_helikon::runtime_tokio::{RetryPolicy as HelikonRetryPolicy, RetryingModel};
use paigasus_helikon_providers_anthropic::{AnthropicModel, BuildError};
use reqwest::header::HeaderValue;

use super::classify::GatewayBackOff;
use super::model_registry::{ModelRegistry, SharedModel};
use crate::adapters::iam::AvailableModel;
use crate::config::{GatewayConfig, IN_RUN_ATTEMPTS, ModelConfig};
use paigasus_agent_host_core::context::ModelLimits;
use paigasus_agent_host_core::json::canonical_json;

/// The longest `retry-after` that a run waits for. A longer value ends the run with a host fault.
pub const IN_RUN_RETRY_AFTER_MAX: Duration = Duration::from_secs(5);
/// The time limit of the boot probe.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// The `anthropic-version` header value of the probe.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// The key. `Debug` and `Serialize` write `<redacted>`.
#[derive(Clone)]
pub struct GatewayKey(String);

impl GatewayKey {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for GatewayKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GatewayKey(<redacted>)")
    }
}

impl serde::Serialize for GatewayKey {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str("<redacted>")
    }
}

/// An error of the gateway adapter. Every text names the path, never the content.
#[derive(Debug, thiserror::Error)]
pub enum GatewayModelError {
    #[error("cannot read the gateway key file \"{path}\"")]
    KeyRead { path: String },
    #[error("the gateway key file \"{path}\" is empty")]
    KeyEmpty { path: String },
    #[error("the gateway key file \"{path}\" is not UTF-8 text")]
    KeyNotUtf8 { path: String },
    #[error("the gateway key file \"{path}\" starts with a byte order mark")]
    KeyBom { path: String },
    #[error("the gateway key file \"{path}\" has a space, a tab or another white-space character inside the key")]
    KeyInnerWhitespace { path: String },
    #[error("the gateway key file \"{path}\" holds a key that is not valid in an HTTP header")]
    KeyNotHeaderValue { path: String },
    #[error("cannot read the gateway CA file \"{path}\"")]
    CaRead { path: String },
    #[error("the gateway CA file \"{path}\" holds no valid PEM certificate")]
    CaParse { path: String },
    #[error("the gateway CA file \"{path}\" holds no certificate")]
    CaEmpty { path: String },
    #[error("cannot build the HTTP client of the gateway")]
    Client,
    #[error("cannot build the model \"{name}\": {source}")]
    Model {
        name: String,
        #[source]
        source: BuildError,
    },
}

/// Read the key file. The key has no byte order mark, no space at the start or end, and no
/// space inside. A trailing newline is removed.
pub fn read_key(path: &str) -> Result<GatewayKey, GatewayModelError> {
    let path_owned = || path.to_owned();
    let bytes = std::fs::read(path).map_err(|_| GatewayModelError::KeyRead { path: path_owned() })?;
    let text = String::from_utf8(bytes).map_err(|_| GatewayModelError::KeyNotUtf8 { path: path_owned() })?;
    if text.starts_with('\u{feff}') {
        return Err(GatewayModelError::KeyBom { path: path_owned() });
    }
    let key = text.trim();
    if key.is_empty() {
        return Err(GatewayModelError::KeyEmpty { path: path_owned() });
    }
    if key.chars().any(char::is_whitespace) {
        return Err(GatewayModelError::KeyInnerWhitespace { path: path_owned() });
    }
    if HeaderValue::from_str(key).is_err() {
        return Err(GatewayModelError::KeyNotHeaderValue { path: path_owned() });
    }
    Ok(GatewayKey(key.to_owned()))
}

/// The gateway answered with a redirect. The send fails, so the provider reports a transport
/// error, which is a host fault.
#[derive(Debug, thiserror::Error)]
#[error("the gateway answered with a redirect; the agent host follows no redirect")]
struct RedirectRefused;

/// Build the HTTP client of the gateway. The
/// client follows no redirect, uses no proxy, and uses rustls. A `ca_file` REPLACES the
/// platform roots.
pub fn gateway_client(gateway: &GatewayConfig) -> Result<reqwest::Client, GatewayModelError> {
    let mut builder = reqwest::Client::builder()
        .tls_backend_rustls()
        .redirect(reqwest::redirect::Policy::custom(|attempt| attempt.error(RedirectRefused)))
        .no_proxy()
        .connect_timeout(Duration::from_millis(gateway.connect_timeout_ms))
        .read_timeout(Duration::from_millis(gateway.read_timeout_ms));
    if let Some(path) = &gateway.ca_file {
        let pem = std::fs::read(path).map_err(|_| GatewayModelError::CaRead { path: path.clone() })?;
        let certs = reqwest::Certificate::from_pem_bundle(&pem).map_err(|_| GatewayModelError::CaParse { path: path.clone() })?;
        if certs.is_empty() {
            return Err(GatewayModelError::CaEmpty { path: path.clone() });
        }
        builder = builder.tls_certs_only(certs);
    }
    builder.build().map_err(|_| GatewayModelError::Client)
}

/// Wraps the provider inside `RetryingModel`. A `RateLimited` error with a `retry_after_ms`
/// above `IN_RUN_RETRY_AFTER_MAX` becomes `ModelError::Other(GatewayBackOff)`, from `invoke` and
/// from each stream item, so that the run ends at once and the worker backs off. Every other
/// result passes unchanged. Every method of `Model` goes to the inner model.
pub struct RetryAfterCap<M>(pub M);

fn cap(error: ModelError) -> ModelError {
    match error {
        ModelError::RateLimited { retry_after_ms: Some(ms) } if Duration::from_millis(ms) > IN_RUN_RETRY_AFTER_MAX => ModelError::Other(anyhow::Error::new(GatewayBackOff { retry_after_ms: ms })),
        other => other,
    }
}

#[async_trait::async_trait]
impl<M: Model> Model for RetryAfterCap<M> {
    async fn invoke(&self, request: ModelRequest, cancel: CancellationToken) -> Result<BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
        let stream = self.0.invoke(request, cancel).await.map_err(cap)?;
        Ok(stream.map(|item| item.map_err(cap)).boxed())
    }

    fn capabilities(&self) -> ModelCapabilities {
        self.0.capabilities()
    }

    fn provider(&self) -> &str {
        self.0.provider()
    }

    fn model(&self) -> &str {
        self.0.model()
    }
}

/// Gives every JSON value inside a `ModelRequest` (tool call arguments, tool schemas, tool
/// results, provider data) the canonical key order before the provider builds the body. With
/// `serde_json/preserve_order` on (Cedar turns it on), a `Map` keeps its insertion order, so a
/// value read back from Postgres jsonb would give other bytes than the same value on its first
/// turn, and the prompt cache would miss.
pub struct CanonicalRequest<M>(pub M);

/// The request with every object rebuilt in sorted key order. If the round trip fails, the
/// request stays as it is and a `warn` line says so: the request still goes out, but its bytes
/// can then depend on map order.
fn canonical_request(request: ModelRequest) -> ModelRequest {
    canonical_round_trip(request)
}

/// The JSON round trip of [`canonical_request`], for any value.
fn canonical_round_trip<T: serde::Serialize + serde::de::DeserializeOwned>(request: T) -> T {
    let value = match serde_json::to_value(&request) {
        Ok(value) => value,
        // The serde error text can quote request content, so only a fixed text goes into the log.
        Err(_) => {
            tracing::warn!("the model request was sent without canonical key order: it does not serialize");
            return request;
        }
    };
    match serde_json::from_value(canonical_json(value)) {
        Ok(canonical) => canonical,
        Err(_) => {
            tracing::warn!("the model request was sent without canonical key order: it does not deserialize");
            request
        }
    }
}

#[async_trait::async_trait]
impl<M: Model> Model for CanonicalRequest<M> {
    async fn invoke(&self, request: ModelRequest, cancel: CancellationToken) -> Result<BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
        self.0.invoke(canonical_request(request), cancel).await
    }

    fn capabilities(&self) -> ModelCapabilities {
        self.0.capabilities()
    }

    fn provider(&self) -> &str {
        self.0.provider()
    }

    fn model(&self) -> &str {
        self.0.model()
    }
}

/// One gateway model: the Anthropic provider on `vendor_model`, inside the retry policy and the
/// two wrappers. `name` is the name in an error.
fn build_model(name: &str, vendor_model: &str, gateway: &GatewayConfig, key: &GatewayKey, client: &reqwest::Client) -> Result<SharedModel, GatewayModelError> {
    // Pass the gateway client: the client that `build()` makes has no redirect refusal, no proxy
    // rule, no timeouts and no CA file.
    // No `ExtendedThinking`: A31, compaction + stored-history memory strip + `drop_block`.
    let model = AnthropicModel::messages(vendor_model)
        .base_url(&gateway.base_url)
        .api_key(key.as_str())
        .http_client(client.clone())
        .native_tool_types(false)
        .build()
        .map_err(|source| GatewayModelError::Model { name: name.to_owned(), source })?;
    let policy = HelikonRetryPolicy::new()
        .max_attempts(IN_RUN_ATTEMPTS)
        .base_delay(Duration::from_millis(500))
        .max_delay(Duration::from_secs(5));
    Ok(SharedModel::new(RetryingModel::new(RetryAfterCap(CanonicalRequest(model)), policy)))
}

/// The catalog models of one IAM list (SMA-986 spec §5.6). Each model sends its org model NAME
/// as `model`, because the gateway maps the name to the vendor model. The limits come from IAM.
/// The caller passes only the models that this host can serve. A model that the provider cannot
/// build is left out with a warning that names the model, so one bad model does not stop the
/// others. The error text of the provider holds no credential.
#[must_use]
pub fn build_snapshot(gateway: &GatewayConfig, key: &GatewayKey, client: &reqwest::Client, models: &[AvailableModel]) -> HashMap<String, (SharedModel, ModelLimits)> {
    let mut out = HashMap::with_capacity(models.len());
    for m in models {
        let limits = ModelLimits {
            max_output_tokens: m.max_output_tokens,
            context_window_tokens: m.context_window_tokens,
        };
        match build_model(&m.name, &m.name, gateway, key, client) {
            Ok(model) => {
                out.insert(m.name.clone(), (model, limits));
            }
            Err(error) => tracing::warn!(model = %m.name, %error, "the catalog model cannot be built; the host does not serve it"),
        }
    }
    out
}

/// Register one gateway model for each `[[models]]` entry. It reads the key once and builds the
/// HTTP client once. It returns the probe that the caller starts after the boot.
pub fn register(models: &mut ModelRegistry, gateway: &GatewayConfig, entries: &[ModelConfig]) -> anyhow::Result<GatewayProbe> {
    let key = read_key(&gateway.api_key_file)?;
    let client = gateway_client(gateway)?;
    for entry in entries {
        let shared = build_model(&entry.name, &entry.model, gateway, &key, &client)?;
        let limits = ModelLimits {
            max_output_tokens: entry.max_output_tokens,
            context_window_tokens: entry.context_window_tokens,
        };
        models.register_with_limits(&entry.name, shared, limits);
    }
    Ok(GatewayProbe {
        client,
        base_url: gateway.base_url.clone(),
        key,
    })
}

/// The boot probe: one `GET /v1/models` with the key of the agent host.
#[derive(Debug)]
pub struct GatewayProbe {
    client: reqwest::Client,
    base_url: String,
    key: GatewayKey,
}

/// The result of the probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    Passed(u16),
    CredentialRejected(u16),
    RouteMissing,
    Unexpected(u16),
    Unreachable,
}

impl GatewayProbe {
    /// Send the request and log one line. The line never holds the key.
    pub async fn run(self) -> ProbeOutcome {
        let url = format!("{}/v1/models", self.base_url.trim_end_matches('/'));
        let Ok(mut key) = HeaderValue::from_str(self.key.as_str()) else {
            // `read_key` checked this value, so this does not happen.
            tracing::warn!("the gateway probe failed: the key is not a header value");
            return ProbeOutcome::Unreachable;
        };
        key.set_sensitive(true);
        let sent = self
            .client
            .get(url)
            .header("x-api-key", key)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .timeout(PROBE_TIMEOUT)
            .send()
            .await;
        match sent {
            Ok(response) => {
                let status = response.status().as_u16();
                match status {
                    200..=299 => {
                        tracing::info!(status, "the gateway probe passed");
                        ProbeOutcome::Passed(status)
                    }
                    401 | 403 => {
                        tracing::warn!(status, "the gateway probe failed: the gateway rejected the agent host credential");
                        ProbeOutcome::CredentialRejected(status)
                    }
                    404 => {
                        tracing::warn!("the gateway probe failed: the route is off or missing; set [messages] enabled = true on the gateway");
                        ProbeOutcome::RouteMissing
                    }
                    _ => {
                        tracing::warn!(status, "the gateway probe failed: unexpected status");
                        ProbeOutcome::Unexpected(status)
                    }
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "the gateway probe failed: the gateway is not reachable");
                ProbeOutcome::Unreachable
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;
    use futures::stream;

    use super::*;

    const KEY: &str = "sk-gw-1";

    fn write(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> String {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().to_owned()
    }

    fn gateway(base_url: &str, key_file: &str, ca_file: Option<&str>) -> GatewayConfig {
        GatewayConfig {
            base_url: base_url.to_owned(),
            api_key_file: key_file.to_owned(),
            ca_file: ca_file.map(str::to_owned),
            connect_timeout_ms: 1000,
            read_timeout_ms: 5000,
        }
    }

    fn entry(name: &str, limit: u32) -> ModelConfig {
        serde_json::from_value(serde_json::json!({"name": name, "provider": "anthropic", "model": "claude-x", "max_output_tokens": limit, "context_window_tokens": 200000})).unwrap()
    }

    #[test]
    fn the_key_file_rules_hold() {
        let dir = tempfile::tempdir().unwrap();
        for content in ["sk-gw-1\n", "sk-gw-1\r\n"] {
            let path = write(&dir, "ok", content.as_bytes());
            assert_eq!(read_key(&path).unwrap().as_str(), KEY);
        }
        type Check = fn(&GatewayModelError) -> bool;
        let cases: Vec<(&str, Vec<u8>, Check)> = vec![
            ("empty", b"".to_vec(), |e| matches!(e, GatewayModelError::KeyEmpty { .. })),
            ("blank", b"  \n".to_vec(), |e| matches!(e, GatewayModelError::KeyEmpty { .. })),
            ("bom", "\u{feff}sk-gw-1".as_bytes().to_vec(), |e| matches!(e, GatewayModelError::KeyBom { .. })),
            ("inner", b"sk gw".to_vec(), |e| matches!(e, GatewayModelError::KeyInnerWhitespace { .. })),
            ("utf8", vec![0xff, 0xfe], |e| matches!(e, GatewayModelError::KeyNotUtf8 { .. })),
            ("header", "sk-\u{7f}".as_bytes().to_vec(), |e| matches!(e, GatewayModelError::KeyNotHeaderValue { .. })),
        ];
        for (name, content, check) in cases {
            let path = write(&dir, name, &content);
            let err = read_key(&path).expect_err(name);
            assert!(check(&err), "{name}: {err:?}");
            for text in [err.to_string(), format!("{err:?}")] {
                assert!(text.contains(&path), "{name}: the text names the path");
                assert!(!text.contains(KEY), "{name}: the text holds the content");
            }
        }
        let missing = dir.path().join("missing").to_str().unwrap().to_owned();
        let err = read_key(&missing).expect_err("missing");
        assert!(matches!(err, GatewayModelError::KeyRead { .. }));
        assert!(err.to_string().contains(&missing));
    }

    #[test]
    fn the_key_debug_and_serialize_are_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let key = read_key(&write(&dir, "k", KEY.as_bytes())).unwrap();
        let debug = format!("{key:?}");
        let json = serde_json::to_string(&key).unwrap();
        assert!(debug.contains("<redacted>") && !debug.contains(KEY), "{debug}");
        assert_eq!(json, "\"<redacted>\"");
    }

    #[test]
    fn the_ca_file_rules_hold() {
        let dir = tempfile::tempdir().unwrap();
        let key = write(&dir, "k", KEY.as_bytes());
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let good = write(&dir, "good.pem", cert.cert.pem().as_bytes());
        assert!(gateway_client(&gateway("https://gw.example", &key, Some(&good))).is_ok());
        assert!(gateway_client(&gateway("https://gw.example", &key, None)).is_ok());
        let missing = dir.path().join("none.pem").to_str().unwrap().to_owned();
        assert!(matches!(gateway_client(&gateway("https://gw.example", &key, Some(&missing))), Err(GatewayModelError::CaRead { .. })));
        let junk = write(&dir, "junk.pem", b"x");
        assert!(matches!(
            gateway_client(&gateway("https://gw.example", &key, Some(&junk))),
            Err(GatewayModelError::CaParse { .. } | GatewayModelError::CaEmpty { .. })
        ));
        let empty = write(&dir, "empty.pem", b"");
        assert!(matches!(gateway_client(&gateway("https://gw.example", &key, Some(&empty))), Err(GatewayModelError::CaEmpty { .. })));
    }

    #[test]
    fn register_registers_each_entry_with_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let key = write(&dir, "k", KEY.as_bytes());
        let mut models = ModelRegistry::default();
        let probe = register(&mut models, &gateway("http://127.0.0.1:1", &key, None), &[entry("a", 16000), entry("b", 800)]).unwrap();
        assert!(models.model("a").is_some());
        assert!(models.model("b").is_some());
        assert!(models.model("c").is_none());
        let both = |max_output_tokens| {
            Some(ModelLimits {
                max_output_tokens,
                context_window_tokens: 200_000,
            })
        };
        assert_eq!(models.limits("a"), both(16000));
        assert_eq!(models.limits("b"), both(800));
        let shared = models.model("a").unwrap();
        assert_eq!(shared.provider(), "anthropic");
        assert_eq!(shared.model(), "claude-x");
        drop(probe);
    }

    #[test]
    fn no_built_value_or_boot_error_shows_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let key_path = write(&dir, "k", KEY.as_bytes());
        let mut models = ModelRegistry::default();
        let probe = register(&mut models, &gateway("http://127.0.0.1:1", &key_path, None), &[entry("a", 10)]).unwrap();
        assert!(!format!("{probe:?}").contains(KEY));
        let client = gateway_client(&gateway("http://127.0.0.1:1", &key_path, None)).unwrap();
        let builder = AnthropicModel::messages("claude-x").base_url("http://127.0.0.1:1").api_key(KEY).http_client(client);
        assert!(!format!("{builder:?}").contains(KEY));
        let model = builder.build().unwrap();
        assert!(!format!("{model:?}").contains(KEY));
        // A `Model { .. }` error: a base URL that does not parse makes the provider refuse the build.
        let err = AnthropicModel::messages("claude-x").base_url("not a url").api_key(KEY).build().map(|_| ()).unwrap_err();
        let boot = GatewayModelError::Model { name: "a".to_owned(), source: err };
        assert!(!format!("{boot} {boot:?}").contains(KEY));
    }

    /// A model whose stream has one scripted item.
    struct Scripted(Mutex<Option<ModelError>>);

    #[async_trait::async_trait]
    impl Model for Scripted {
        async fn invoke(&self, _request: ModelRequest, _cancel: CancellationToken) -> Result<BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
            let err = self.0.lock().unwrap().take().expect("one call");
            Ok(stream::iter(vec![Err(err)]).boxed())
        }

        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }

        fn provider(&self) -> &str {
            "scripted-provider"
        }

        fn model(&self) -> &str {
            "scripted-model"
        }
    }

    async fn first_error(error: ModelError) -> ModelError {
        let model = RetryAfterCap(Scripted(Mutex::new(Some(error))));
        let mut s = model.invoke(ModelRequest::default(), CancellationToken::new()).await.expect("a stream");
        s.next().await.expect("one item").expect_err("an error")
    }

    #[tokio::test]
    async fn a_long_retry_after_leaves_the_run_at_once() {
        match first_error(ModelError::RateLimited { retry_after_ms: Some(120_000) }).await {
            ModelError::Other(e) => assert_eq!(e.downcast_ref::<GatewayBackOff>(), Some(&GatewayBackOff { retry_after_ms: 120_000 })),
            other => panic!("expected Other, got {other:?}"),
        }
        assert!(matches!(
            first_error(ModelError::RateLimited { retry_after_ms: Some(1_000) }).await,
            ModelError::RateLimited { retry_after_ms: Some(1_000) }
        ));
        assert!(matches!(
            first_error(ModelError::RateLimited { retry_after_ms: None }).await,
            ModelError::RateLimited { retry_after_ms: None }
        ));
        // The same mapping on an `invoke` error.
        struct Failing;
        #[async_trait::async_trait]
        impl Model for Failing {
            async fn invoke(&self, _r: ModelRequest, _c: CancellationToken) -> Result<BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
                Err(ModelError::RateLimited { retry_after_ms: Some(60_000) })
            }
            fn capabilities(&self) -> ModelCapabilities {
                ModelCapabilities::default()
            }
        }
        let err = RetryAfterCap(Failing).invoke(ModelRequest::default(), CancellationToken::new()).await.err().expect("an error");
        assert!(matches!(err, ModelError::Other(_)));
        let wrapped = RetryAfterCap(Scripted(Mutex::new(None)));
        assert_eq!(wrapped.provider(), "scripted-provider");
        assert_eq!(wrapped.model(), "scripted-model");
    }

    type Seen = Arc<Mutex<Vec<HeaderMap>>>;

    async fn fake(status: StatusCode) -> (String, Seen) {
        let seen: Seen = Arc::default();
        let app = Router::new()
            .route(
                "/v1/models",
                get(move |State(seen): State<Seen>, headers: HeaderMap| async move {
                    seen.lock().unwrap().push(headers);
                    status
                }),
            )
            .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}"), seen)
    }

    type Bodies = Arc<Mutex<Vec<axum::body::Bytes>>>;

    /// A fake gateway that keeps each `/v1/messages` body and answers 400.
    async fn fake_messages() -> (String, Bodies) {
        let bodies: Bodies = Arc::default();
        let app = Router::new()
            .route(
                "/v1/messages",
                axum::routing::post(|State(bodies): State<Bodies>, body: axum::body::Bytes| async move {
                    bodies.lock().unwrap().push(body);
                    StatusCode::BAD_REQUEST
                }),
            )
            .with_state(bodies.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}"), bodies)
    }

    /// A request with one user turn and one tool call. The arguments have the keys in `keys`
    /// insertion order.
    fn request_with_args(keys: [&str; 3]) -> ModelRequest {
        let mut args = serde_json::Map::new();
        for k in keys {
            args.insert(k.to_owned(), serde_json::Value::from(format!("v-{k}")));
        }
        let mut request = ModelRequest::new();
        request.messages = serde_json::from_value(serde_json::json!([
            {"type": "user_message", "content": [{"type": "text", "text": "hi"}]},
            {"type": "tool_call", "call_id": "call-1", "name": "memory", "args": serde_json::Value::Object(args)},
        ]))
        .unwrap();
        request
    }

    /// A request with every `Item` and `ContentPart` variant, a cache hint, a temperature and a
    /// provider tool type. Its objects have unsorted keys.
    fn request_with_every_variant() -> ModelRequest {
        use paigasus_helikon::core::{CacheBreakpoints, CacheHint, CacheTtl, ToolDef};
        let mut request = ModelRequest::new();
        request.messages = serde_json::from_value(serde_json::json!([
            {"type": "system", "content": [{"type": "text", "text": "sys"}]},
            {"type": "user_message", "content": [
                {"type": "text", "text": "hi"},
                {"type": "image", "source": {"type": "url", "url": "https://example.test/i.png"}},
                {"type": "audio", "source": {"type": "base64", "mime_type": "audio/wav", "data": "AAAA"}},
            ]},
            {"type": "assistant_message", "agent": "agent-a", "content": [
                {"type": "reasoning", "text": "think"},
                {"type": "tool_use", "call_id": "c1", "name": "memory", "args": {"z": 1, "a": {"y": 2, "b": [{"q": 1, "c": 2}]}}},
                {"type": "provider_data", "provider": "anthropic", "call_id": "c1", "data": {"z": 1, "a": 2}},
                {"type": "provider_data", "provider": "anthropic", "data": {"z": 1, "a": 2}},
            ]},
            {"type": "assistant_message", "content": [{"type": "text", "text": "no agent"}]},
            {"type": "tool_call", "call_id": "c2", "name": "memory", "args": {"z": 1, "a": 2}},
            {"type": "tool_result", "call_id": "c2", "content": [
                {"type": "text", "text": "done"},
                {"type": "tool_result", "call_id": "c1", "content": [{"type": "text", "text": "nested"}]},
            ]},
        ]))
        .unwrap();
        let mut tool = ToolDef::new(
            "memory",
            "the memory tool",
            serde_json::json!({"type": "object", "properties": {"z": {"type": "string"}, "a": {"type": "integer"}}}),
        );
        tool.provider_types = vec![serde_json::from_value(serde_json::json!({"provider": "anthropic", "type": "memory_20250818", "params": {"z": 1, "a": 2}})).unwrap()];
        request.tools = vec![tool];
        request.model_settings.temperature = Some(0.5);
        let mut breakpoints = CacheBreakpoints::none();
        breakpoints.system = true;
        breakpoints.last_message = true;
        breakpoints.after_message = Some(2);
        request.model_settings.cache = Some(CacheHint::new(breakpoints, CacheTtl::OneHour));
        request
    }

    /// The canonical round trip keeps every field of every variant: the request after
    /// `canonical_request` serializes to the same `Value` (map equality ignores the key order).
    #[test]
    fn the_canonical_round_trip_keeps_every_field() {
        let request = request_with_every_variant();
        let before = serde_json::to_value(&request).unwrap();
        let after = serde_json::to_value(canonical_request(request.clone())).unwrap();
        assert_eq!(after, before);
        // Positive controls: the request holds every variant, and the bytes did change order.
        let text = before.to_string();
        for needle in [
            "\"system\"",
            "user_message",
            "assistant_message",
            "tool_call",
            "\"tool_result\"",
            "\"image\"",
            "\"audio\"",
            "reasoning",
            "tool_use",
            "provider_data",
            "memory_20250818",
            "\"temperature\":0.5",
            "after_message",
        ] {
            assert!(text.contains(needle), "the request has no {needle}: {text}");
        }
        assert_ne!(serde_json::to_string(&canonical_request(request)).unwrap(), text, "the canonical bytes are sorted");
    }

    /// R11a: the same tool call arguments, built as maps with other key insertion orders, give
    /// byte-identical bodies through `register` (the wrapper and the provider). The bytes must not
    /// depend on the order of a map, or a value read back from jsonb makes the prompt cache miss.
    #[tokio::test]
    async fn the_body_bytes_do_not_depend_on_the_key_order_of_a_map() {
        let (base_url, bodies) = fake_messages().await;
        let dir = tempfile::tempdir().unwrap();
        let key = write(&dir, "k", KEY.as_bytes());
        let mut models = ModelRegistry::default();
        register(&mut models, &gateway(&base_url, &key, None), &[entry("m", 1000)]).unwrap();
        let model = models.model("m").unwrap();

        let orders = [["path", "command", "file_text"], ["file_text", "command", "path"]];
        // Precondition: the two requests serialize differently before the wrapper.
        let raw: Vec<String> = orders.iter().map(|o| serde_json::to_string(&request_with_args(*o)).unwrap()).collect();
        assert_ne!(raw[0], raw[1], "positive control: the maps keep their insertion order in this build");

        let mut sent = Vec::new();
        for order in orders {
            let before = bodies.lock().unwrap().len();
            if let Ok(mut stream) = model.invoke(request_with_args(order), CancellationToken::new()).await {
                while stream.next().await.is_some() {}
            }
            sent.push(bodies.lock().unwrap()[before].clone());
        }
        assert!(String::from_utf8_lossy(&sent[0]).contains("v-file_text"), "positive control: the body holds the arguments");
        assert_eq!(sent[0], sent[1], "the body bytes depend on the key order of a map");
    }

    fn probe(base_url: &str) -> GatewayProbe {
        let dir = tempfile::tempdir().unwrap();
        let key = write(&dir, "k", KEY.as_bytes());
        let mut models = ModelRegistry::default();
        register(&mut models, &gateway(base_url, &key, None), &[]).unwrap()
    }

    /// C-M3: the serde error text can quote request content, so the warn line holds a fixed text
    /// only. The type serializes as a string and reads back only as a number, so the read fails
    /// with an error that quotes the string.
    #[test]
    fn a_failed_round_trip_logs_no_request_content() {
        const MARKER: &str = "zq-request-marker-5e1a";
        #[derive(Debug, PartialEq)]
        struct OneWay(String);
        impl serde::Serialize for OneWay {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(&self.0)
            }
        }
        impl<'de> serde::Deserialize<'de> for OneWay {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                <u64 as serde::Deserialize>::deserialize(d).map(|n| Self(n.to_string()))
            }
        }
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        assert_eq!(canonical_round_trip(OneWay(MARKER.to_owned())), OneWay(MARKER.to_owned()), "the value goes out as it is");
        let text = logs.text();
        assert!(text.contains("the model request was sent without canonical key order: it does not deserialize"), "{text}");
        assert!(!text.contains(MARKER), "the log line quotes the request: {text}");
    }

    #[tokio::test]
    async fn the_probe_sends_the_key_and_the_version_and_logs_the_outcome() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let (url, seen) = fake(StatusCode::UNAUTHORIZED).await;
        assert_eq!(probe(&url).run().await, ProbeOutcome::CredentialRejected(401));
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert_eq!(seen[0].get("x-api-key").unwrap(), KEY);
            assert_eq!(seen[0].get("anthropic-version").unwrap(), ANTHROPIC_VERSION);
        }
        let text = logs.text();
        assert!(text.contains("the gateway rejected the agent host credential"), "{text}");
        assert!(!text.contains(KEY));

        let (url, _seen) = fake(StatusCode::OK).await;
        assert_eq!(probe(&format!("{url}/")).run().await, ProbeOutcome::Passed(200));
        assert!(logs.text().contains("the gateway probe passed"));
        assert_eq!(logs.text().matches("probe failed").count(), 1, "only the first probe failed");

        let (url, _seen) = fake(StatusCode::NOT_FOUND).await;
        assert_eq!(probe(&url).run().await, ProbeOutcome::RouteMissing);
        let (url, _seen) = fake(StatusCode::BAD_GATEWAY).await;
        assert_eq!(probe(&url).run().await, ProbeOutcome::Unexpected(502));

        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_url = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        assert_eq!(probe(&closed_url).run().await, ProbeOutcome::Unreachable);
        assert!(!logs.text().contains(KEY));
    }
}
