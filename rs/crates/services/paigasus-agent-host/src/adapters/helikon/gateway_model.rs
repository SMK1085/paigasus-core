// SPDX-License-Identifier: Apache-2.0

//! The gateway model adapter (SMA-851): the Helikon providers behind the model registry. An
//! `anthropic` model calls the `/v1/messages` route of the AI Gateway (the Anthropic provider).
//! An `openai` or `openai_compatible` model uses the OpenAI provider (SMA-996). A model that
//! supports only the Responses API calls the `/v1/responses` route, with `store: false`
//! (SMA-1033). Each other model of these two providers calls the `/v1/chat/completions` route.
//! Each call uses the key of the agent host.
//!
//! The key is never in a log line, a `Debug` output, a serialized value or an error text. An
//! error names the path of a file, never the content of it.

use std::collections::HashMap;
use std::task::Poll;
use std::time::Duration;

use futures::StreamExt;
use futures::stream::BoxStream;
use paigasus_helikon::core::{CancellationToken, Model, ModelCapabilities, ModelError, ModelEvent, ModelRequest};
use paigasus_helikon::runtime_tokio::{RetryPolicy as HelikonRetryPolicy, RetryingModel};
use paigasus_helikon_providers_anthropic::{AnthropicModel, BuildError};
use paigasus_helikon_providers_openai::{BuildError as OpenAiBuildError, OpenAiModel, OutputLimitField};
use reqwest::header::HeaderValue;
use tokio::time::Instant;

use super::classify::{GatewayBackOff, MODEL_SILENT};
use super::model_registry::SharedModel;
use crate::adapters::iam::{AvailableModel, AvailableProvider};
use crate::config::{GatewayConfig, IN_RUN_ATTEMPTS};
use paigasus_agent_host_core::context::ModelLimits;
use paigasus_agent_host_core::json::canonical_json;
use paigasus_iam_core::model_registry::ApiSupport;

/// The longest `retry-after` that a run waits for. A longer value ends the run with a host fault.
pub const IN_RUN_RETRY_AFTER_MAX: Duration = Duration::from_secs(5);
/// The time limit of the boot probe.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// The `anthropic-version` header value of the probe.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// The provider name of an `openai_compatible` model in `Model::provider` and in traces.
const OPENAI_COMPATIBLE_PROVIDER: &str = "openai_compatible";

/// The environment variable of the OpenAI admin key. The agent host never uses it.
pub const OPENAI_ADMIN_KEY_ENV: &str = "OPENAI_ADMIN_KEY";

/// Remove [`OPENAI_ADMIN_KEY_ENV`] from the environment of the process (SMA-996 sweep item 5).
///
/// The OpenAI client library reads the default key of each model from the environment, before the
/// provider sets the key of the agent host. With `OPENAI_ADMIN_KEY` set and `OPENAI_API_KEY` not
/// set, it logs `Using OPENAI_ADMIN_KEY, OPENAI_API_KEY not set` at warn level for each OpenAI
/// model that it builds. The key of the agent host replaces that value, so the line is wrong. The
/// provider and the library have no setting that stops the read, so the host removes the
/// variable. No part of the host reads it.
///
/// # Safety
///
/// No other thread may run, because a change of the environment races with each read of it.
/// `main` calls it before it starts the runtime.
pub unsafe fn clear_unused_openai_env() {
    // SAFETY: the caller guarantees that no other thread runs.
    unsafe { std::env::remove_var(OPENAI_ADMIN_KEY_ENV) };
}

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
    #[error("cannot build the model \"{name}\": {source}")]
    OpenAiModel {
        name: String,
        #[source]
        source: OpenAiBuildError,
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

/// Marks the transport error of a silent call with [`MODEL_SILENT`]. A call is silent when it
/// gave no item for at least `limit`, the read timeout of the gateway client. The provider gives
/// every failure of the link as `ModelError::Transport` with a text, so the time is the only sure
/// sign of a read timeout.
///
/// The client starts its read timer again when a piece of data arrives. The item of that data comes
/// out later, after the parse, and one piece can give many items. So the wrapper keeps the start of
/// the poll that ended a wait: the data cannot arrive before that poll. The measured time is thus
/// never less than the read timeout when that timeout ends the call. Data that gives no item (a
/// ping) does not count, so a link that breaks after a long time with only pings counts as silent.
struct SilentModel<M> {
    inner: M,
    limit: Duration,
}

fn mark_silent(error: ModelError, waited: Duration, limit: Duration) -> ModelError {
    match error {
        ModelError::Transport(m) if waited >= limit => ModelError::Transport(format!("{MODEL_SILENT}: {m}")),
        other => other,
    }
}

#[async_trait::async_trait]
impl<M: Model> Model for SilentModel<M> {
    async fn invoke(&self, request: ModelRequest, cancel: CancellationToken) -> Result<BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
        let limit = self.limit;
        let mut last = Instant::now();
        let mut stream = self.inner.invoke(request, cancel).await.map_err(|e| mark_silent(e, last.elapsed(), limit))?;
        let mut waiting = false;
        let marked = futures::stream::poll_fn(move |cx| {
            let now = Instant::now();
            match stream.poll_next_unpin(cx) {
                Poll::Pending => {
                    waiting = true;
                    Poll::Pending
                }
                Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(mark_silent(e, last.elapsed(), limit)))),
                Poll::Ready(item) => {
                    if std::mem::take(&mut waiting) {
                        last = now;
                    }
                    Poll::Ready(item)
                }
            }
        });
        Ok(marked.boxed())
    }

    fn capabilities(&self) -> ModelCapabilities {
        self.inner.capabilities()
    }

    fn provider(&self) -> &str {
        self.inner.provider()
    }

    fn model(&self) -> &str {
        self.inner.model()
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

/// The base URL of the OpenAI provider. The provider adds `/chat/completions` or `/responses`,
/// so this adds the `/v1` of the gateway route once.
pub(crate) fn openai_base_url(base_url: &str) -> String {
    format!("{}/v1", base_url.trim_end_matches('/'))
}

/// The capabilities of an OpenAI-family model. The provider of the registry decides them. The
/// name table of the provider crate does not apply, because `model` holds the org model name.
/// `responses` adds `reasoning`. The host stores no response at the vendor, so
/// `server_managed_state` stays off.
fn openai_capabilities(provider: AvailableProvider, responses: bool) -> ModelCapabilities {
    let base = ModelCapabilities::empty().with_streaming().with_tools();
    let base = if responses { base.with_reasoning() } else { base };
    match provider {
        AvailableProvider::OpenAi => base.with_parallel_tool_calls(),
        // `build_model` does not call this for `anthropic`.
        AvailableProvider::OpenAiCompatible | AvailableProvider::Anthropic => base,
    }
}

/// The request field of the output token limit on Chat Completions. OpenAI reasoning models
/// refuse `max_tokens`. Many compatible servers know only `max_tokens`. The Responses route does
/// not use this value: the provider sends `max_output_tokens` there.
fn output_limit_field(provider: AvailableProvider) -> OutputLimitField {
    match provider {
        AvailableProvider::OpenAi => OutputLimitField::MaxCompletionTokens,
        // `build_model` does not call this for `anthropic`.
        AvailableProvider::OpenAiCompatible | AvailableProvider::Anthropic => OutputLimitField::MaxTokens,
    }
}

/// The retry policy and the three wrappers, the same for every provider. `SilentModel` is inside
/// the retry, so it measures each attempt alone.
fn wrapped(model: impl Model + 'static, gateway: &GatewayConfig) -> SharedModel {
    let policy = HelikonRetryPolicy::new()
        .max_attempts(IN_RUN_ATTEMPTS)
        .base_delay(Duration::from_millis(500))
        .max_delay(Duration::from_secs(5));
    let silent = SilentModel {
        inner: model,
        limit: Duration::from_millis(gateway.read_timeout_ms),
    };
    SharedModel::new(RetryingModel::new(RetryAfterCap(CanonicalRequest(silent)), policy))
}

/// One gateway model: the provider of the model's vendor on the model `name`, inside the retry
/// policy and the three wrappers.
fn build_model(model: &AvailableModel, gateway: &GatewayConfig, key: &GatewayKey, client: &reqwest::Client) -> Result<SharedModel, GatewayModelError> {
    let name = model.name.as_str();
    // Pass the gateway client: the client that `build()` makes has no redirect refusal, no proxy
    // rule, no timeouts and no CA file.
    match model.provider {
        AvailableProvider::Anthropic => {
            // No `ExtendedThinking`: A31, compaction + stored-history memory strip + `drop_block`.
            let built = AnthropicModel::messages(name)
                .base_url(&gateway.base_url)
                .api_key(key.as_str())
                .http_client(client.clone())
                .native_tool_types(false)
                .build()
                .map_err(|source| GatewayModelError::Model { name: name.to_owned(), source })?;
            Ok(wrapped(built, gateway))
        }
        provider @ (AvailableProvider::OpenAi | AvailableProvider::OpenAiCompatible) => {
            // Only a model with no Chat Completions support uses the Responses API.
            let responses = model.api_support == Some(ApiSupport::Responses);
            // Never format this builder: it holds the key.
            let builder = if responses { OpenAiModel::responses(name).store(false) } else { OpenAiModel::chat(name) };
            // `Model::provider` and the `gen_ai.provider.name` of a trace give the IAM provider.
            // The builder default is `openai`.
            let builder = match provider {
                AvailableProvider::OpenAiCompatible => builder.provider_name(OPENAI_COMPATIBLE_PROVIDER),
                _ => builder,
            };
            let built = builder
                .base_url(openai_base_url(&gateway.base_url))
                .api_key(key.as_str())
                // The provider reads `OPENAI_ORG_ID` and `OPENAI_PROJECT_ID` of the host process.
                // Those values must not reach the gateway, and a bad value makes it panic. An
                // empty value sends no header.
                .organization("")
                .project("")
                .http_client(client.clone())
                .with_capabilities(openai_capabilities(provider, responses))
                .output_limit_field(output_limit_field(provider))
                .build()
                .map_err(|source| GatewayModelError::OpenAiModel { name: name.to_owned(), source })?;
            Ok(wrapped(built, gateway))
        }
    }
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
        match build_model(m, gateway, key, client) {
            Ok(model) => {
                out.insert(m.name.clone(), (model, limits));
            }
            Err(error) => tracing::warn!(model = %m.name, %error, "the catalog model cannot be built; the host does not serve it"),
        }
    }
    out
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
    /// A probe of `gateway`. It reads the key once and builds the HTTP client once. The caller
    /// starts it after the boot.
    ///
    /// # Errors
    ///
    /// The key file or the CA file cannot be read, or the HTTP client cannot be built.
    pub fn new(gateway: &GatewayConfig) -> Result<Self, GatewayModelError> {
        Ok(Self {
            client: gateway_client(gateway)?,
            base_url: gateway.base_url.clone(),
            key: read_key(&gateway.api_key_file)?,
        })
    }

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
                        tracing::warn!(
                            "the gateway probe failed: the route is off or missing; agents on anthropic models need [messages] enabled = true on the gateway; agents on openai and openai_compatible models use /v1/chat/completions, which is always mounted, or /v1/responses, which needs [responses] enabled = true"
                        );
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

    fn listed(name: &str, limit: u32) -> AvailableModel {
        AvailableModel {
            name: name.to_owned(),
            provider: AvailableProvider::Anthropic,
            max_output_tokens: limit,
            context_window_tokens: 200_000,
            api_support: None,
        }
    }

    /// The catalog models of `entries`, built as the catalog builds them.
    fn snapshot(gateway: &GatewayConfig, entries: &[AvailableModel]) -> HashMap<String, (SharedModel, ModelLimits)> {
        let key = read_key(&gateway.api_key_file).unwrap();
        build_snapshot(gateway, &key, &gateway_client(gateway).unwrap(), entries)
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

    fn listed_as(name: &str, provider: AvailableProvider, limit: u32) -> AvailableModel {
        AvailableModel {
            provider,
            api_support: (provider != AvailableProvider::Anthropic).then_some(ApiSupport::Both),
            ..listed(name, limit)
        }
    }

    /// An OpenAI-family model that supports only the Responses API.
    fn responses_model(name: &str, provider: AvailableProvider) -> AvailableModel {
        AvailableModel {
            api_support: Some(ApiSupport::Responses),
            ..listed_as(name, provider, 800)
        }
    }

    #[test]
    fn the_openai_base_url_adds_v1_once() {
        assert_eq!(openai_base_url("https://gw.example"), "https://gw.example/v1");
        assert_eq!(openai_base_url("https://gw.example/"), "https://gw.example/v1");
        assert_eq!(openai_base_url("https://gw.example/ai/"), "https://gw.example/ai/v1");
    }

    #[test]
    fn the_openai_capabilities_follow_the_provider() {
        let compatible = ModelCapabilities::empty().with_streaming().with_tools();
        for (provider, chat) in [(AvailableProvider::OpenAi, compatible.with_parallel_tool_calls()), (AvailableProvider::OpenAiCompatible, compatible)] {
            assert_eq!(openai_capabilities(provider, false), chat, "{provider:?}");
            assert_eq!(openai_capabilities(provider, true), chat.with_reasoning(), "{provider:?}");
            assert!(!openai_capabilities(provider, true).server_managed_state, "{provider:?}");
        }
    }

    #[test]
    fn build_snapshot_builds_anthropic_and_chat_by_provider() {
        let dir = tempfile::tempdir().unwrap();
        let key = write(&dir, "k", KEY.as_bytes());
        // `gpt-6-luna` has no tools on the Chat backend in the table of the provider crate. The
        // capabilities must come from the provider of the registry, not from the name.
        let models = snapshot(
            &gateway("http://127.0.0.1:1", &key, None),
            &[
                listed_as("a", AvailableProvider::Anthropic, 16000),
                listed_as("gpt-6-luna", AvailableProvider::OpenAi, 800),
                listed_as("local", AvailableProvider::OpenAiCompatible, 900),
                responses_model("o-resp", AvailableProvider::OpenAi),
                responses_model("local-resp", AvailableProvider::OpenAiCompatible),
            ],
        );
        assert_eq!(models.len(), 5);
        assert!(!models.contains_key("c"));
        let both = |max_output_tokens| ModelLimits {
            max_output_tokens,
            context_window_tokens: 200_000,
        };
        assert_eq!(models["a"].1, both(16000));
        assert_eq!(models["gpt-6-luna"].1, both(800));
        assert_eq!(models["local"].1, both(900));
        // The literal names: an `openai_compatible` model reports its own provider, not `openai`.
        for (name, provider) in [
            ("a", "anthropic"),
            ("gpt-6-luna", "openai"),
            ("local", "openai_compatible"),
            ("o-resp", "openai"),
            ("local-resp", "openai_compatible"),
        ] {
            assert_eq!(models[name].0.provider(), provider, "{name}");
            assert_eq!(models[name].0.model(), name);
        }
        let anthropic = AnthropicModel::messages("a").api_key(KEY).native_tool_types(false).build().unwrap();
        assert_eq!(models["a"].0.capabilities(), anthropic.capabilities());
        assert_eq!(models["gpt-6-luna"].0.capabilities(), openai_capabilities(AvailableProvider::OpenAi, false));
        assert_eq!(models["local"].0.capabilities(), openai_capabilities(AvailableProvider::OpenAiCompatible, false));
        assert_eq!(models["o-resp"].0.capabilities(), openai_capabilities(AvailableProvider::OpenAi, true));
        assert_eq!(models["local-resp"].0.capabilities(), openai_capabilities(AvailableProvider::OpenAiCompatible, true));
    }

    /// The path, the headers and the JSON body of one request.
    type Requests = Arc<Mutex<Vec<(String, HeaderMap, serde_json::Value)>>>;

    /// A fake gateway that keeps each request and answers 400.
    async fn fake_any() -> (String, Requests) {
        let requests: Requests = Arc::default();
        let app = Router::new()
            .fallback(|State(requests): State<Requests>, uri: axum::http::Uri, headers: HeaderMap, body: axum::body::Bytes| async move {
                requests.lock().unwrap().push((uri.path().to_owned(), headers, serde_json::from_slice(&body).unwrap()));
                StatusCode::BAD_REQUEST
            })
            .with_state(requests.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}"), requests)
    }

    #[tokio::test]
    async fn build_snapshot_sends_a_model_to_the_route_of_its_api_support() {
        let dir = tempfile::tempdir().unwrap();
        let key = write(&dir, "k", KEY.as_bytes());
        let (url, requests) = fake_any().await;
        // A trailing slash on the configured URL does not give `//v1`.
        let config = gateway(&format!("{url}/"), &key, None);
        for (name, provider, chat_field, chat_absent) in [
            ("gpt", AvailableProvider::OpenAi, "max_completion_tokens", "max_tokens"),
            ("local", AvailableProvider::OpenAiCompatible, "max_tokens", "max_completion_tokens"),
        ] {
            for api_support in [Some(ApiSupport::Responses), Some(ApiSupport::Both), Some(ApiSupport::ChatCompletions), None] {
                let case = format!("{name} {api_support:?}");
                let model = AvailableModel {
                    api_support,
                    ..listed_as(name, provider, 800)
                };
                let models = snapshot(&config, &[model]);
                let mut request = request_with_args(["a", "b", "c"]);
                request.model_settings.max_output_tokens = Some(64);
                if let Ok(mut answer) = models[name].0.invoke(request, CancellationToken::new()).await {
                    while answer.next().await.is_some() {}
                }
                let (path, headers, body) = requests.lock().unwrap().pop().expect("one request");
                assert_eq!(headers["authorization"], format!("Bearer {KEY}").as_str(), "{case}");
                assert_eq!(body["model"], name, "{case}");
                if api_support == Some(ApiSupport::Responses) {
                    assert_eq!(path, "/v1/responses", "{case}");
                    assert_eq!(body["store"], false, "{case}: {body}");
                    assert_eq!(body["include"], serde_json::json!(["reasoning.encrypted_content"]), "{case}: {body}");
                    assert_eq!(body["max_output_tokens"], 64, "{case}: {body}");
                    assert!(!headers.contains_key("openai-organization"), "{case}: {headers:?}");
                    assert!(!headers.contains_key("openai-project"), "{case}: {headers:?}");
                } else {
                    assert_eq!(path, "/v1/chat/completions", "{case}");
                    assert!(body.get("store").is_none(), "{case}: {body}");
                    assert_eq!(body[chat_field], 64, "{case}: {body}");
                    assert!(body.get(chat_absent).is_none(), "{case}: {body}");
                }
            }
        }
    }

    #[tokio::test]
    async fn the_openai_env_of_the_host_does_not_reach_the_gateway() {
        // The test sets process-wide variables. It is safe only with one test per process, which
        // nextest gives. Under `cargo test` the other tests of this binary share the process, so
        // the test does nothing there.
        if std::env::var("NEXTEST_EXECUTION_MODE").as_deref() != Ok("process-per-test") {
            eprintln!("the_openai_env_of_the_host_does_not_reach_the_gateway runs only under cargo nextest (one test per process); skipped");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let key = write(&dir, "k", KEY.as_bytes());
        let (url, requests) = fake_any().await;
        let config = gateway(&url, &key, None);
        // A value with a newline is not a header value: the provider panics if it keeps it.
        for value in ["org-of-the-host", "bad\nvalue"] {
            // SAFETY: nextest runs each test in its own process (checked above). The runtime of
            // this test has one thread, and the fake gateway task reads no environment variable.
            unsafe {
                std::env::set_var("OPENAI_ORG_ID", value);
                std::env::set_var("OPENAI_PROJECT_ID", value);
            }
            for model in [listed_as("gpt", AvailableProvider::OpenAi, 800), responses_model("gpt", AvailableProvider::OpenAi)] {
                let api_support = model.api_support;
                let models = snapshot(&config, &[model]);
                if let Ok(mut answer) = models["gpt"].0.invoke(request_with_args(["a", "b", "c"]), CancellationToken::new()).await {
                    while answer.next().await.is_some() {}
                }
                let (_, headers, _) = requests.lock().unwrap().pop().expect("one request");
                assert!(!headers.contains_key("openai-organization"), "{value:?} {api_support:?}: {headers:?}");
                assert!(!headers.contains_key("openai-project"), "{value:?} {api_support:?}: {headers:?}");
            }
        }
    }

    /// Sweep item 5: the OpenAI client library logs that it uses `OPENAI_ADMIN_KEY` when the host
    /// has that variable and no `OPENAI_API_KEY`. After `clear_unused_openai_env`, a build logs no
    /// such line. The first build is the positive control.
    #[test]
    fn an_openai_admin_key_of_the_host_is_not_logged_after_the_clear() {
        // The test sets process-wide variables. It is safe only with one test per process, which
        // nextest gives. Under `cargo test` the other tests of this binary share the process, so
        // the test does nothing there.
        if std::env::var("NEXTEST_EXECUTION_MODE").as_deref() != Ok("process-per-test") {
            eprintln!("an_openai_admin_key_of_the_host_is_not_logged_after_the_clear runs only under cargo nextest (one test per process); skipped");
            return;
        }
        const LINE: &str = "Using OPENAI_ADMIN_KEY";
        let dir = tempfile::tempdir().unwrap();
        let key = write(&dir, "k", KEY.as_bytes());
        let config = gateway("http://127.0.0.1:1", &key, None);
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        // SAFETY: nextest runs each test in its own process (checked above), and this test starts
        // no thread.
        unsafe {
            std::env::remove_var("OPENAI_API_KEY");
            std::env::set_var(OPENAI_ADMIN_KEY_ENV, "sk-admin-of-the-host");
        }
        let _ = snapshot(&config, &[listed_as("gpt", AvailableProvider::OpenAi, 800)]);
        assert_eq!(logs.text().matches(LINE).count(), 1, "positive control: {}", logs.text());
        // SAFETY: as above.
        unsafe { clear_unused_openai_env() };
        let _ = snapshot(&config, &[listed_as("gpt", AvailableProvider::OpenAi, 800)]);
        assert_eq!(logs.text().matches(LINE).count(), 1, "a build after the clear logged the line: {}", logs.text());
        assert!(!logs.text().contains("sk-admin-of-the-host"), "{}", logs.text());
    }

    #[test]
    fn no_built_value_or_boot_error_shows_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let key_path = write(&dir, "k", KEY.as_bytes());
        let probe = GatewayProbe::new(&gateway("http://127.0.0.1:1", &key_path, None)).unwrap();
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

        // The OpenAI models. The host never formats an OpenAI builder.
        let client = gateway_client(&gateway("http://127.0.0.1:1", &key_path, None)).unwrap();
        let model = OpenAiModel::chat("gpt-x").base_url("http://127.0.0.1:1/v1").api_key(KEY).http_client(client).build().unwrap();
        assert!(!format!("{model:?}").contains(KEY));
        let err = OpenAiModel::chat("gpt-x").base_url("not a url").api_key(KEY).build().map(|_| ()).unwrap_err();
        let boot = GatewayModelError::OpenAiModel { name: "a".to_owned(), source: err };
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

    /// A model whose stream gives each step at its time after the call starts, as data that arrives
    /// on the link. A step whose time is over comes at once.
    struct Timed(Vec<(Duration, Option<ModelError>)>);

    #[async_trait::async_trait]
    impl Model for Timed {
        async fn invoke(&self, _r: ModelRequest, _c: CancellationToken) -> Result<BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
            let start = Instant::now();
            let steps = self
                .0
                .iter()
                .map(|(at, error)| {
                    let item = match error {
                        Some(ModelError::Transport(m)) => Err(ModelError::Transport(m.clone())),
                        Some(_) => Err(ModelError::Unavailable),
                        None => Ok(ModelEvent::TokenDelta { text: "t".to_owned() }),
                    };
                    (start + *at, item)
                })
                .collect::<Vec<_>>();
            Ok(stream::iter(steps)
                .then(|(at, item)| async move {
                    if at > Instant::now() {
                        tokio::time::sleep_until(at).await;
                    }
                    item
                })
                .boxed())
        }
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }
    }

    /// The error that ends the stream of `steps`, with a read timeout of 1000 ms. The reader works
    /// for `reader_ms` after each item.
    async fn timed_error(steps: Vec<(u64, Option<ModelError>)>, reader_ms: u64) -> ModelError {
        let steps = steps.into_iter().map(|(ms, error)| (Duration::from_millis(ms), error)).collect();
        let model = SilentModel {
            inner: Timed(steps),
            limit: Duration::from_millis(1000),
        };
        let mut s = model.invoke(ModelRequest::default(), CancellationToken::new()).await.expect("a stream");
        while let Some(item) = s.next().await {
            if let Err(e) = item {
                return e;
            }
            tokio::time::sleep(Duration::from_millis(reader_ms)).await;
        }
        panic!("the stream ended with no error");
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_transport_error_after_the_read_timeout_is_silent() {
        let broken = || Some(ModelError::Transport("x".into()));
        let silent = format!("{MODEL_SILENT}: x");
        for (steps, reader_ms, want) in [
            // No item before the error.
            (vec![(1000, broken())], 0, silent.as_str()),
            (vec![(999, broken())], 0, "x"),
            (vec![(0, broken())], 0, "x"),
            // An item before the error: the time starts again.
            (vec![(5, None), (1005, broken())], 0, silent.as_str()),
            (vec![(900, None), (1800, broken())], 0, "x"),
            // One piece of data at 100 ms gives three items, and the reader is slow. The time counts
            // from the arrival of the data, not from the last item.
            (vec![(100, None), (100, None), (100, None), (1100, broken())], 200, silent.as_str()),
        ] {
            let shown = format!("{steps:?}");
            match timed_error(steps, reader_ms).await {
                ModelError::Transport(m) => assert_eq!(m, want, "{shown}"),
                other => panic!("{shown}: expected Transport, got {other:?}"),
            }
        }
        // A 5xx that comes late keeps its class.
        assert!(matches!(timed_error(vec![(5000, Some(ModelError::Unavailable))], 0).await, ModelError::Unavailable));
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

    /// A fake gateway that keeps each `/v1/messages` and `/v1/chat/completions` body and answers
    /// 400.
    async fn fake_messages() -> (String, Bodies) {
        let bodies: Bodies = Arc::default();
        let keep = axum::routing::post(|State(bodies): State<Bodies>, body: axum::body::Bytes| async move {
            bodies.lock().unwrap().push(body);
            StatusCode::BAD_REQUEST
        });
        let app = Router::new().route("/v1/messages", keep.clone()).route("/v1/chat/completions", keep).with_state(bodies.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}"), bodies)
    }

    /// RUSTSEC-2026-0733 (SMA-1115): a byte order mark at the start of an event stream must not
    /// panic a provider. The first two bytes of the body come alone, so the mark is split.
    #[tokio::test]
    async fn a_byte_order_mark_at_the_start_of_a_stream_does_not_panic_a_provider() {
        const ANTHROPIC: &str = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"a\",\"content\":[],\"stop_reason\":null,\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello, nice to meet you!\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        );
        let dir = tempfile::tempdir().unwrap();
        let key = write(&dir, "k", KEY.as_bytes());
        for (model, sse) in [
            (listed("m", 800), ANTHROPIC),
            (listed_as("m", AvailableProvider::OpenAi, 800), include_str!("../../../tests/fixtures/openai/chat_text.sse")),
            (responses_model("m", AvailableProvider::OpenAi), include_str!("../../../tests/fixtures/openai/responses_text.sse")),
        ] {
            // With two marks, the second mark stays. It must be on a line that has no effect.
            for start in ["\u{feff}", "\u{feff}\u{feff}: c\n"] {
                let body = format!("{start}{sse}").into_bytes();
                let app = Router::new().fallback(move || {
                    let parts = [body[..1].to_vec(), body[1..2].to_vec(), body[2..].to_vec()];
                    let chunks = stream::iter(parts).then(|part| async move {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        Ok::<_, std::convert::Infallible>(part)
                    });
                    async move { ([("content-type", "text/event-stream")], axum::body::Body::from_stream(chunks)) }
                });
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let url = format!("http://{}", listener.local_addr().unwrap());
                tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
                let models = snapshot(&gateway(&url, &key, None), std::slice::from_ref(&model));
                let mut answer = models["m"].0.invoke(request_with_args(["a", "b", "c"]), CancellationToken::new()).await.unwrap();
                let mut text = String::new();
                while let Some(event) = answer.next().await {
                    if let ModelEvent::TokenDelta { text: delta } = event.unwrap() {
                        text.push_str(&delta);
                    }
                }
                assert!(!text.is_empty(), "{:?} {:?} {start:?}", model.provider, model.api_support);
            }
        }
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
    /// byte-identical bodies through `build_snapshot` (the wrapper and the provider). The bytes must not
    /// depend on the order of a map, or a value read back from jsonb makes the prompt cache miss.
    #[tokio::test]
    async fn the_body_bytes_do_not_depend_on_the_key_order_of_a_map() {
        let (base_url, bodies) = fake_messages().await;
        let dir = tempfile::tempdir().unwrap();
        let key = write(&dir, "k", KEY.as_bytes());
        let models = snapshot(&gateway(&base_url, &key, None), &[listed("m", 1000), listed_as("g", AvailableProvider::OpenAi, 1000)]);

        let orders = [["path", "command", "file_text"], ["file_text", "command", "path"]];
        // Precondition: the two requests serialize differently before the wrapper.
        let raw: Vec<String> = orders.iter().map(|o| serde_json::to_string(&request_with_args(*o)).unwrap()).collect();
        assert_ne!(raw[0], raw[1], "positive control: the maps keep their insertion order in this build");

        for name in ["m", "g"] {
            let model = models[name].0.clone();
            let mut sent = Vec::new();
            for order in orders {
                let before = bodies.lock().unwrap().len();
                if let Ok(mut stream) = model.invoke(request_with_args(order), CancellationToken::new()).await {
                    while stream.next().await.is_some() {}
                }
                sent.push(bodies.lock().unwrap()[before].clone());
            }
            assert!(String::from_utf8_lossy(&sent[0]).contains("v-file_text"), "{name}: positive control: the body holds the arguments");
            assert_eq!(sent[0], sent[1], "{name}: the body bytes depend on the key order of a map");
        }
    }

    fn probe(base_url: &str) -> GatewayProbe {
        let dir = tempfile::tempdir().unwrap();
        let key = write(&dir, "k", KEY.as_bytes());
        GatewayProbe::new(&gateway(base_url, &key, None)).unwrap()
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

        // `fake` keeps only a `GET /v1/models`. Any other request gets the 404 of the router and
        // is not kept. So one kept request proves that each outcome is the answer of that route.
        let (url, seen) = fake(StatusCode::OK).await;
        assert_eq!(probe(&format!("{url}/")).run().await, ProbeOutcome::Passed(200));
        assert_eq!(seen.lock().unwrap().len(), 1, "one GET /v1/models, also with a trailing slash");
        assert!(logs.text().contains("the gateway probe passed"));
        assert_eq!(logs.text().matches("probe failed").count(), 1, "only the first probe failed");

        let (url, seen) = fake(StatusCode::NOT_FOUND).await;
        assert_eq!(probe(&url).run().await, ProbeOutcome::RouteMissing);
        assert_eq!(seen.lock().unwrap().len(), 1, "the 404 came from GET /v1/models");
        let (url, seen) = fake(StatusCode::BAD_GATEWAY).await;
        assert_eq!(probe(&url).run().await, ProbeOutcome::Unexpected(502));
        assert_eq!(seen.lock().unwrap().len(), 1);

        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_url = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        assert_eq!(probe(&closed_url).run().await, ProbeOutcome::Unreachable);
        assert!(!logs.text().contains(KEY));
    }

    #[tokio::test]
    async fn the_probe_404_says_which_agents_need_the_messages_route() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let (url, seen) = fake(StatusCode::NOT_FOUND).await;
        assert_eq!(probe(&url).run().await, ProbeOutcome::RouteMissing);
        assert_eq!(seen.lock().unwrap().len(), 1, "the 404 came from GET /v1/models, not from a wrong path");
        let text = logs.text();
        assert!(
            text.contains(
                "the gateway probe failed: the route is off or missing; agents on anthropic models need [messages] enabled = true on the gateway; agents on openai and openai_compatible models use /v1/chat/completions, which is always mounted, or /v1/responses, which needs [responses] enabled = true"
            ),
            "{text}"
        );
    }
}
