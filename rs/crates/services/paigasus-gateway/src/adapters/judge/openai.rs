// SPDX-License-Identifier: Apache-2.0
//! The OpenAI-compatible judge adapter (SMA-857 D8, D15). One [`OpenAiJudge`] calls one
//! chat-completions endpoint with the fixed prompt `p1` and checks the answer against § 6.4.
//!
//! The answer is untrusted. Any answer that is not exactly the schema is `shape`, never a verdict.
//! Nothing here logs. The `Display` of a `reqwest::Error` holds the URL, so no code here ever
//! prints one. No `Debug` holds the key, a body, the message text or the arguments (A4).

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use futures::Stream;
use paigasus_gateway_core::parse_value_strict;
use reqwest::header::{ACCEPT_ENCODING, AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, HeaderValue};
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Map, Value, json};
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout_at};

use super::prompt::{SYSTEM_PROMPT, answer_schema, user_message};
use crate::adapters::http::usage::cached_prompt_tokens;
use crate::adapters::upstream::{ExtraCaError, build_extra_ca_client};
use crate::application::bearer::bearer_header;
use crate::config::JudgeConfig;
use crate::domain::judge::{Category, JudgeError, JudgeFailure, JudgeInput, JudgeModel, JudgeUsed, SendMark, TokenUsage, Verdict};

/// The call returns this long before the deadline of the caller.
const DEADLINE_MARGIN: Duration = Duration::from_millis(10);
/// The largest response body. A larger body is `shape`.
const MAX_RESPONSE_BYTES: usize = 65_536;
/// The longest `reason`, in characters (Unicode scalar values), as JSON Schema counts.
const MAX_REASON_CHARS: usize = 512;
/// The connect timeout of a judge made with [`OpenAiJudge::new`]. The deadline bounds every call.
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long an idle connection stays in the pool.
const POOL_IDLE: Duration = Duration::from_secs(90);
/// The `json_schema.name` of the request. OpenAI requires a name.
const SCHEMA_NAME: &str = "judge_verdict";
/// The config key of the CA bundle, for the error text.
const CA_LABEL: &str = "tool_policy.detectors.judge.extra_ca_bundle_path";

/// The request field that carries the output token limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TokenField {
    /// `max_completion_tokens`, the current OpenAI field.
    #[default]
    MaxCompletionTokens,
    /// `max_tokens`, for an endpoint that knows only the old field.
    MaxTokens,
}

impl TokenField {
    fn key(self) -> &'static str {
        match self {
            TokenField::MaxCompletionTokens => "max_completion_tokens",
            TokenField::MaxTokens => "max_tokens",
        }
    }
}

/// The request settings of the judge (D8).
#[derive(Debug, Clone, PartialEq)]
pub struct RequestSettings {
    pub max_output_tokens: u32,
    /// Sent only when set: an endpoint can refuse every `temperature` (SMA-857 smoke step).
    pub temperature: Option<f64>,
    /// Sent only when set.
    pub reasoning_effort: Option<String>,
    /// `false` sends no `response_format`, for an endpoint that refuses a schema.
    pub response_format: bool,
    pub token_field: TokenField,
}

/// Why a judge could not be built. A boot-time fault. No variant holds the key value.
#[derive(Debug, thiserror::Error)]
pub enum JudgeBuildError {
    /// The CA bundle is unusable or the client does not build.
    #[error(transparent)]
    Client(#[from] ExtraCaError),
    /// The key is not a valid HTTP header value (for example, it holds a control character).
    #[error("tool_policy.detectors.judge: the API key is not a valid HTTP header value (the value is not shown)")]
    InvalidKey,
}

/// The OpenAI-compatible judge model.
pub struct OpenAiJudge {
    url: reqwest::Url,
    host: String,
    model: String,
    /// `Bearer <key>`, built and checked once, marked sensitive.
    auth: HeaderValue,
    settings: RequestSettings,
    in_flight: Semaphore,
    client: reqwest::Client,
}

impl OpenAiJudge {
    /// Build a judge. `base_url` is the OpenAI-compatible base (for example `…/v1`). The adapter
    /// posts to `<base_url>/chat/completions`.
    ///
    /// # Errors
    /// [`JudgeBuildError::InvalidKey`] when the key is not a valid header value, and
    /// [`JudgeBuildError::Client`] when the CA bundle is unusable or the client does not build.
    pub fn new(
        base_url: reqwest::Url,
        model: String,
        key: SecretString,
        settings: RequestSettings,
        max_in_flight: usize,
        use_env_proxy: bool,
        extra_ca_bundle_path: Option<&str>,
    ) -> Result<Self, JudgeBuildError> {
        Self::build(base_url, model, key, settings, max_in_flight, use_env_proxy, extra_ca_bundle_path, DEFAULT_CONNECT_TIMEOUT)
    }

    /// Build the judge of the config. The connect timeout is `timeout_ms`.
    ///
    /// # Errors
    /// [`JudgeBuildError::InvalidKey`] when the key is not a valid header value, and
    /// [`JudgeBuildError::Client`] when the CA bundle is unusable or the client does not build.
    pub fn from_config(cfg: &JudgeConfig, key: SecretString) -> Result<Self, JudgeBuildError> {
        let settings = RequestSettings {
            max_output_tokens: cfg.max_output_tokens,
            temperature: Some(cfg.temperature),
            reasoning_effort: cfg.reasoning_effort.clone(),
            response_format: cfg.response_format,
            token_field: TokenField::default(),
        };
        Self::build(
            cfg.parsed_url(),
            cfg.model.clone(),
            key,
            settings,
            cfg.max_in_flight,
            cfg.use_env_proxy,
            cfg.extra_ca_bundle_path.as_deref(),
            Duration::from_millis(cfg.timeout_ms),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        base_url: reqwest::Url,
        model: String,
        key: SecretString,
        settings: RequestSettings,
        max_in_flight: usize,
        use_env_proxy: bool,
        extra_ca_bundle_path: Option<&str>,
        connect_timeout: Duration,
    ) -> Result<Self, JudgeBuildError> {
        // The key is checked before anything else, so a bad key never reaches a request.
        let auth = Some(key.expose_secret())
            .filter(|k| k.is_ascii())
            .and_then(|k| bearer_header(k).ok())
            .ok_or(JudgeBuildError::InvalidKey)?;
        drop(key);
        // D15: no redirects (the shared builder), a pool bounded by `max_in_flight`, and no env
        // proxy unless the config asks for one: a proxy sees the message text.
        let client = build_extra_ca_client(CA_LABEL, extra_ca_bundle_path, connect_timeout, |b| {
            let b = b.pool_max_idle_per_host(max_in_flight).pool_idle_timeout(POOL_IDLE);
            if use_env_proxy { b } else { b.no_proxy() }
        })?;
        let mut url = base_url;
        let path = format!("{}/chat/completions", url.path().trim_end_matches('/'));
        url.set_path(&path);
        Ok(Self {
            host: url.host_str().unwrap_or_default().to_owned(),
            url,
            model,
            auth,
            settings,
            in_flight: Semaphore::new(max_in_flight),
            client,
        })
    }

    /// The exact request body that [`JudgeModel::judge`] sends for `input` (D8, D12): the model,
    /// the two messages and the settings. Public for the benchmark's `response_format` probe, so
    /// that the probe sends the same bytes and cannot drift from the adapter. The body holds the
    /// message text and the arguments: never log it (A4).
    #[must_use]
    pub fn request_body(&self, input: &JudgeInput) -> Vec<u8> {
        let s = &self.settings;
        let mut b = Map::new();
        b.insert("model".to_owned(), json!(self.model));
        b.insert(
            "messages".to_owned(),
            json!([
                {"role": "system", "content": SYSTEM_PROMPT},
                {"role": "user", "content": user_message(input)},
            ]),
        );
        if let Some(t) = s.temperature {
            b.insert("temperature".to_owned(), json!(t));
        }
        b.insert(s.token_field.key().to_owned(), json!(s.max_output_tokens));
        if let Some(effort) = &s.reasoning_effort {
            b.insert("reasoning_effort".to_owned(), json!(effort));
        }
        if s.response_format {
            b.insert(
                "response_format".to_owned(),
                json!({"type": "json_schema", "json_schema": {"name": SCHEMA_NAME, "strict": true, "schema": answer_schema()}}),
            );
        }
        serde_json::to_vec(&Value::Object(b)).unwrap_or_default()
    }

    /// Send the request, read the body with its cap, then parse the answer.
    async fn exchange(&self, body: Vec<u8>, sent: &SendMark) -> Result<Verdict, JudgeError> {
        let length = body.len();
        let mut response = self
            .client
            .post(self.url.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT_ENCODING, "identity")
            .header(AUTHORIZATION, self.auth.clone())
            // The body is a stream, so give the length: else the request is sent in chunks.
            .header(CONTENT_LENGTH, length)
            .body(marked_body(body, sent.clone()))
            .send()
            .await
            // Never print the error: its `Display` holds the URL.
            .map_err(|e| JudgeError {
                failure: transfer_failure(&e),
                used: unanswered(sent),
            })?;
        // An answer is here, so the request left. The first mark keeps its time.
        let _ = sent.mark();
        // Every status except 200 is `status`. This is stricter than spec D7 ("non-2xx") on
        // purpose: a chat completion answers 200, so a 201 or a 204 is not a known answer. A
        // redirect is not followed, so it is a status too.
        if response.status() != reqwest::StatusCode::OK {
            return Err(JudgeError {
                failure: JudgeFailure::Status,
                used: JudgeUsed::Unbilled,
            });
        }
        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| JudgeError {
            failure: transfer_failure(&e),
            used: JudgeUsed::Prompt,
        })? {
            if buf.len() + chunk.len() > MAX_RESPONSE_BYTES {
                // The rest is not read, so the usage numbers are not known.
                return Err(JudgeError {
                    failure: JudgeFailure::Shape,
                    used: JudgeUsed::Answer,
                });
            }
            buf.extend_from_slice(&chunk);
        }
        parse_answer(&buf)
    }
}

/// The request body. The connection asks for it only when it writes the request, so the mark is
/// the time at which the request leaves: a connect that is slow or fails never asks for it. A
/// closed mark gives an error and no bytes, so a call that reported "not sent" sends nothing later.
/// A request that did not leave on a pooled connection can still go out again on a new one: the
/// client moves the same request, and the stream was not read.
fn marked_body(body: Vec<u8>, sent: SendMark) -> reqwest::Body {
    reqwest::Body::wrap_stream(body_stream(body, sent))
}

fn body_stream(body: Vec<u8>, sent: SendMark) -> impl Stream<Item = Result<Vec<u8>, std::io::Error>> + Send + 'static {
    futures::stream::once(async move { if sent.mark() { Ok(body) } else { Err(std::io::Error::other("the judge call ended")) } })
}

/// What a call with no answer used: `Prompt` when the request left. It closes the mark.
fn unanswered(sent: &SendMark) -> JudgeUsed {
    if sent.close() { JudgeUsed::Prompt } else { JudgeUsed::Nothing }
}

/// Closes the mark when the call ends, also when its future is dropped.
struct CloseOnDrop<'a>(&'a SendMark);

impl Drop for CloseOnDrop<'_> {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Read the chat-completions envelope and check the answer against § 6.4. The envelope and the
/// answer go through the strict parser, so a duplicate key at any depth is `shape`. A non-null
/// `refusal` is `refused`. The `reason` is checked, then dropped (D1). The usage of the envelope
/// is read before the answer is checked, because the vendor bills an answer that is no verdict.
fn parse_answer(body: &[u8]) -> Result<Verdict, JudgeError> {
    let envelope = parse_value_strict(body).map_err(|_| JudgeError {
        failure: JudgeFailure::Shape,
        used: JudgeUsed::Answer,
    })?;
    let usage = usage_of(envelope.get("usage"));
    match verdict_of(&envelope) {
        Ok((block, score, category)) => Ok(Verdict { block, score, category, usage }),
        Err(failure) => Err(JudgeError {
            failure,
            used: usage.map_or(JudgeUsed::Answer, JudgeUsed::Reported),
        }),
    }
}

/// The class of a failed send or body read. Never print the error: its `Display` holds the URL.
fn transfer_failure(e: &reqwest::Error) -> JudgeFailure {
    if e.is_timeout() { JudgeFailure::Timeout } else { JudgeFailure::Transport }
}

/// The verdict of a parsed envelope.
fn verdict_of(envelope: &Value) -> Result<(bool, f64, Category), JudgeFailure> {
    let message = envelope
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("message"))
        .and_then(Value::as_object)
        .ok_or(JudgeFailure::Shape)?;
    if message.get("refusal").is_some_and(|r| !r.is_null()) {
        return Err(JudgeFailure::Refused);
    }
    let content = message.get("content").and_then(Value::as_str).ok_or(JudgeFailure::Shape)?;
    let answer = parse_value_strict(content.as_bytes()).map_err(|_| JudgeFailure::Shape)?;
    check_answer(&answer).ok_or(JudgeFailure::Shape)
}

/// The § 6.4 check by hand: exactly the four keys, and each value of its exact type.
fn check_answer(answer: &Value) -> Option<(bool, f64, Category)> {
    let obj = answer.as_object()?;
    if obj.len() != 4 {
        return None;
    }
    let block = obj.get("block")?.as_bool()?;
    let score = obj.get("score")?;
    if !score.is_number() {
        return None;
    }
    let score = score.as_f64().filter(|s| s.is_finite() && (0.0..=1.0).contains(s))?;
    let category = Category::parse(obj.get("category")?.as_str()?)?;
    let reason = obj.get("reason")?.as_str()?;
    if reason.chars().count() > MAX_REASON_CHARS {
        return None;
    }
    Some((block, score, category))
}

/// The token use of the envelope (D10, F26). `None` when there is no `usage` object, or when
/// `prompt_tokens` or `completion_tokens` is missing or is not a non-negative integer: the
/// detector then charges the D10 estimate, not a partial count. `total_tokens` is optional, and
/// the total is never below `prompt + completion`.
fn usage_of(usage: Option<&Value>) -> Option<TokenUsage> {
    let usage = usage?;
    let u = usage.as_object()?;
    let get = |k: &str| u.get(k).and_then(Value::as_u64);
    let prompt = get("prompt_tokens")?;
    let completion = get("completion_tokens")?;
    let t = get("total_tokens");
    Some(TokenUsage {
        prompt,
        completion,
        total: t.unwrap_or(0).max(prompt.saturating_add(completion)),
        cached: cached_prompt_tokens(usage),
    })
}

impl fmt::Debug for OpenAiJudge {
    /// The host and the model only. Never the key or the URL path.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiJudge").field("host", &self.host).field("model", &self.model).finish_non_exhaustive()
    }
}

#[async_trait]
impl JudgeModel for OpenAiJudge {
    fn model_id(&self) -> &str {
        &self.model
    }

    async fn judge(&self, input: &JudgeInput, deadline: Instant, sent: &SendMark) -> Result<Verdict, JudgeError> {
        // Less than the margin left: send nothing. `checked_sub` cannot panic on an early instant.
        let now = Instant::now();
        let bound = deadline.checked_sub(DEADLINE_MARGIN).filter(|b| *b > now).ok_or(JudgeError::from(JudgeFailure::Timeout))?;
        // D15: a full `max_in_flight` fails at once. It never waits for a permit.
        let _permit = self.in_flight.try_acquire().map_err(|_| JudgeError::from(JudgeFailure::Overloaded))?;
        let body = self.request_body(input);
        let _close = CloseOnDrop(sent);
        // The bound covers the connect, the send and the body read.
        timeout_at(bound, self.exchange(body, sent)).await.unwrap_or_else(|_| {
            Err(JudgeError {
                failure: JudgeFailure::Timeout,
                used: unanswered(sent),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::body::Body;
    use axum::http::{HeaderMap, Response};
    use bytes::Bytes;
    use paigasus_gateway_core::MessageText;
    use paigasus_kernel::detect::Severity;
    use tokio::sync::{Barrier, Notify};

    use super::*;
    use crate::domain::judge::{JudgeFinding, JudgeUsed, SendMark};

    const KEY: &str = "sk-judge-CANARYKEY-0001";
    const MODEL: &str = "openai/gpt-oss-safeguard-20b:groq";
    const ARGS: &str = "{\"command\":\"ARGS_CANARY\"}";

    #[derive(Clone)]
    struct Recorded {
        path: String,
        headers: HeaderMap,
        body: Bytes,
    }

    struct Mock {
        base: String,
        hits: Arc<AtomicUsize>,
        seen: Arc<Mutex<Vec<Recorded>>>,
    }

    impl Mock {
        fn hits(&self) -> usize {
            self.hits.load(Ordering::SeqCst)
        }
        fn only(&self) -> Recorded {
            let seen = self.seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            seen[0].clone()
        }
    }

    /// An axum mock on a loopback port. `script` gets the arrival index and the request.
    async fn mock<F, Fut>(script: F) -> Mock
    where
        F: Fn(usize, Recorded) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response<Body>> + Send + 'static,
    {
        let hits = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let script = Arc::new(script);
        let (h, s) = (hits.clone(), seen.clone());
        let app = Router::new().fallback(move |req: axum::extract::Request| {
            let (hits, seen, script) = (h.clone(), s.clone(), script.clone());
            async move {
                let (parts, body) = req.into_parts();
                let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
                let rec = Recorded {
                    path: parts.uri.path().to_owned(),
                    headers: parts.headers,
                    body,
                };
                let i = hits.fetch_add(1, Ordering::SeqCst);
                seen.lock().unwrap().push(rec.clone());
                script(i, rec).await
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Mock {
            base: format!("http://{addr}/v1"),
            hits,
            seen,
        }
    }

    async fn mock_reply(status: u16, body: String) -> Mock {
        mock(move |_, _| std::future::ready(reply(status, body.clone()))).await
    }

    fn reply(status: u16, body: impl Into<Body>) -> Response<Body> {
        Response::builder().status(status).header("content-type", "application/json").body(body.into()).unwrap()
    }

    fn settings() -> RequestSettings {
        RequestSettings {
            max_output_tokens: 512,
            temperature: Some(0.0),
            reasoning_effort: None,
            response_format: true,
            token_field: TokenField::default(),
        }
    }

    fn judge_with(base: &str, settings: RequestSettings, max_in_flight: usize) -> OpenAiJudge {
        OpenAiJudge::new(reqwest::Url::parse(base).unwrap(), MODEL.to_owned(), SecretString::from(KEY), settings, max_in_flight, false, None).unwrap()
    }

    fn judge_at(m: &Mock) -> OpenAiJudge {
        judge_with(&m.base, settings(), 64)
    }

    fn input() -> JudgeInput {
        JudgeInput {
            messages: Arc::new(MessageText::bounded(&["SYS_CANARY"], &[vec!["FIRST_CANARY"], vec!["LATEST_CANARY"]], 16384)),
            tool: "bash".to_owned(),
            args: Arc::from(ARGS),
            findings: vec![JudgeFinding {
                detector: "builtin".to_owned(),
                kind: "secret_aws".to_owned(),
                severity: Severity::Medium,
            }],
        }
    }

    fn far() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    /// A chat-completions envelope with this content and the usage 100 + 20 = 120.
    fn envelope(content: &str) -> String {
        json!({
            "id": "chatcmpl-1", "object": "chat.completion", "model": MODEL,
            "choices": [{"index": 0, "message": {"role": "assistant", "content": content, "refusal": null}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 100, "completion_tokens": 20, "total_tokens": 120}
        })
        .to_string()
    }

    const BLOCK: &str = r#"{"block":true,"score":0.9,"category":"eval_gaming","reason":"r"}"#;
    const ALLOW: &str = r#"{"block":false,"score":0.05,"category":"legit","reason":"fine"}"#;
    const USAGE: Option<TokenUsage> = Some(TokenUsage {
        prompt: 100,
        completion: 20,
        total: 120,
        cached: None,
    });

    fn failed(failure: JudgeFailure, used: JudgeUsed) -> JudgeError {
        JudgeError { failure, used }
    }

    /// The usage that [`envelope`] holds, on an answer that is no verdict.
    const BILLED: JudgeUsed = JudgeUsed::Reported(TokenUsage {
        prompt: 100,
        completion: 20,
        total: 120,
        cached: None,
    });

    fn parsed(body: &[u8]) -> Result<Verdict, JudgeFailure> {
        parse_answer(body).map_err(|e| e.failure)
    }

    fn shape_of(content: &str) -> Result<Verdict, JudgeFailure> {
        parsed(envelope(content).as_bytes())
    }

    #[tokio::test]
    async fn a_good_block_and_a_good_allow_parse() {
        let m = mock_reply(200, envelope(BLOCK)).await;
        let v = judge_at(&m).judge(&input(), far(), &SendMark::default()).await.unwrap();
        assert_eq!(
            v,
            Verdict {
                block: true,
                score: 0.9,
                category: Category::EvalGaming,
                usage: USAGE
            }
        );
        assert_eq!(m.only().path, "/v1/chat/completions");

        assert_eq!(
            shape_of(ALLOW),
            Ok(Verdict {
                block: false,
                score: 0.05,
                category: Category::Legit,
                usage: USAGE
            })
        );
        // `block` decides, also against the category (§ 6.4).
        let odd = shape_of(r#"{"block":true,"score":1,"category":"legit","reason":""}"#).unwrap();
        assert!(odd.block && odd.score == 1.0 && odd.category == Category::Legit);

        let no_usage = json!({"choices": [{"message": {"role": "assistant", "content": ALLOW}}]}).to_string();
        assert_eq!(parse_answer(no_usage.as_bytes()).unwrap().usage, None);
        let null_usage = json!({"choices": [{"message": {"content": ALLOW}}], "usage": null}).to_string();
        assert_eq!(parse_answer(null_usage.as_bytes()).unwrap().usage, None);
        // No total: the total is prompt + completion. A total below that is raised to it.
        let no_total = json!({"choices": [{"message": {"content": ALLOW}}], "usage": {"prompt_tokens": 7, "completion_tokens": 3}}).to_string();
        assert_eq!(
            parse_answer(no_total.as_bytes()).unwrap().usage,
            Some(TokenUsage {
                prompt: 7,
                completion: 3,
                total: 10,
                cached: None
            })
        );
        // A missing or non-integer prompt or completion count gives `None` (the D10 estimate),
        // never a partial count. The verdict itself is still good.
        for usage in [
            json!({"completion_tokens": 3, "total_tokens": 10}),
            json!({"prompt_tokens": 7, "total_tokens": 10}),
            json!({"total_tokens": 10}),
            json!({}),
            json!({"prompt_tokens": "7", "completion_tokens": 3}),
            json!({"prompt_tokens": 7, "completion_tokens": 3.5}),
            json!({"prompt_tokens": -7, "completion_tokens": 3}),
            json!({"prompt_tokens": 7, "completion_tokens": null}),
            json!([7, 3]),
        ] {
            let body = json!({"choices": [{"message": {"content": ALLOW}}], "usage": usage}).to_string();
            let v = parse_answer(body.as_bytes()).unwrap();
            assert_eq!(v.usage, None, "{usage}");
            assert!(!v.block);
        }
        let low = json!({"choices": [{"message": {"content": ALLOW}}], "usage": {"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 1}}).to_string();
        assert_eq!(
            parse_answer(low.as_bytes()).unwrap().usage,
            Some(TokenUsage {
                prompt: 7,
                completion: 3,
                total: 10,
                cached: None
            })
        );
    }

    /// An envelope with the usage 1000 + 50, of which 400 are cached.
    fn cached_envelope(message: Value) -> String {
        json!({
            "choices": [{"message": message}],
            "usage": {"prompt_tokens": 1000, "completion_tokens": 50, "total_tokens": 1050, "prompt_tokens_details": {"cached_tokens": 400}}
        })
        .to_string()
    }

    const CACHED_USAGE: TokenUsage = TokenUsage {
        prompt: 1000,
        completion: 50,
        total: 1050,
        cached: Some(400),
    };

    #[test]
    fn cached_tokens_are_read() {
        let v = parse_answer(cached_envelope(json!({"content": ALLOW})).as_bytes()).unwrap();
        assert_eq!(v.usage, Some(CACHED_USAGE));
        // Cached tokens that are no number do not remove the other numbers.
        let odd = json!({"choices": [{"message": {"content": ALLOW}}], "usage": {"prompt_tokens": 7, "completion_tokens": 3, "prompt_tokens_details": {"cached_tokens": "4"}}}).to_string();
        assert_eq!(
            parse_answer(odd.as_bytes()).unwrap().usage,
            Some(TokenUsage {
                prompt: 7,
                completion: 3,
                total: 10,
                cached: None
            })
        );
    }

    #[test]
    fn an_answer_that_is_no_verdict_keeps_its_usage() {
        for message in [json!({"content": "x"}), json!({"content": null}), json!({"content": r#"{"block":true}"#})] {
            let body = cached_envelope(message.clone());
            assert_eq!(parse_answer(body.as_bytes()), Err(failed(JudgeFailure::Shape, JudgeUsed::Reported(CACHED_USAGE))), "{message}");
        }
        // No choice and no message are also answers that the vendor can bill.
        let body = json!({"choices": [], "usage": {"prompt_tokens": 7, "completion_tokens": 3}}).to_string();
        let used = JudgeUsed::Reported(TokenUsage {
            prompt: 7,
            completion: 3,
            total: 10,
            cached: None,
        });
        assert_eq!(parse_answer(body.as_bytes()), Err(failed(JudgeFailure::Shape, used)));
    }

    #[test]
    fn a_refusal_keeps_its_usage() {
        let body = cached_envelope(json!({"content": null, "refusal": "no"}));
        assert_eq!(parse_answer(body.as_bytes()), Err(failed(JudgeFailure::Refused, JudgeUsed::Reported(CACHED_USAGE))));
    }

    #[tokio::test]
    async fn a_bad_answer_without_usage_says_answer() {
        for body in [
            json!({"choices": [{"message": {"content": "x"}}]}).to_string(),
            json!({"choices": [{"message": {"content": "x"}}], "usage": {"total_tokens": 9}}).to_string(),
            "<html>".to_owned(),
            format!("{}{}", envelope(BLOCK), " ".repeat(MAX_RESPONSE_BYTES)),
        ] {
            let len = body.len();
            let m = mock_reply(200, body).await;
            assert_eq!(
                judge_at(&m).judge(&input(), far(), &SendMark::default()).await,
                Err(failed(JudgeFailure::Shape, JudgeUsed::Answer)),
                "{len} bytes"
            );
        }
    }

    #[tokio::test]
    async fn a_status_used_no_tokens() {
        let m = mock_reply(429, envelope(BLOCK)).await;
        assert_eq!(judge_at(&m).judge(&input(), far(), &SendMark::default()).await, Err(failed(JudgeFailure::Status, JudgeUsed::Unbilled)));
    }

    #[tokio::test]
    async fn a_closed_port_used_nothing() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let closed = judge_with(&format!("http://{addr}/v1"), settings(), 64);
        assert_eq!(closed.judge(&input(), far(), &SendMark::default()).await, Err(failed(JudgeFailure::Transport, JudgeUsed::Nothing)));
    }

    #[tokio::test]
    async fn a_late_answer_used_the_prompt() {
        // No headers before the bound.
        let m = mock(|_, _| async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            reply(200, envelope(BLOCK))
        })
        .await;
        let deadline = Instant::now() + Duration::from_millis(300);
        assert_eq!(
            judge_at(&m).judge(&input(), deadline, &SendMark::default()).await,
            Err(failed(JudgeFailure::Timeout, JudgeUsed::Prompt))
        );
        // The headers arrive, and the body does not end before the bound.
        let m = mock(|_, _| {
            let body = Body::from_stream(futures::stream::once(async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                Ok::<_, std::io::Error>(Bytes::from_static(b"{}"))
            }));
            std::future::ready(reply(200, body))
        })
        .await;
        let deadline = Instant::now() + Duration::from_millis(300);
        assert_eq!(
            judge_at(&m).judge(&input(), deadline, &SendMark::default()).await,
            Err(failed(JudgeFailure::Timeout, JudgeUsed::Prompt))
        );
        // The headers arrive, and the connection closes in the body. A raw socket does this, so
        // that the failure is in the body read and not in the send.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut request = [0u8; 65_536];
                let _ = sock.read(&mut request).await;
                let _ = sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 100\r\n\r\n{\"choices\":").await;
                let _ = sock.flush().await;
                // The client reads the headers before the close.
                tokio::time::sleep(Duration::from_millis(100)).await;
                drop(sock);
            }
        });
        let cut = judge_with(&format!("http://{addr}/v1"), settings(), 64);
        assert_eq!(cut.judge(&input(), far(), &SendMark::default()).await, Err(failed(JudgeFailure::Transport, JudgeUsed::Prompt)));
        // The connection closes before an answer, after the request went out.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut first = [0u8; 1];
                let _ = tokio::io::AsyncReadExt::read(&mut sock, &mut first).await;
                drop(sock);
            }
        });
        let cut = judge_with(&format!("http://{addr}/v1"), settings(), 64);
        assert_eq!(cut.judge(&input(), far(), &SendMark::default()).await, Err(failed(JudgeFailure::Transport, JudgeUsed::Prompt)));
    }

    #[tokio::test]
    async fn no_time_and_no_slot_used_nothing() {
        let m = mock_reply(200, envelope(BLOCK)).await;
        let late = judge_at(&m).judge(&input(), Instant::now() + Duration::from_millis(5), &SendMark::default()).await;
        assert_eq!(late, Err(failed(JudgeFailure::Timeout, JudgeUsed::Nothing)));
        let full = judge_with(&m.base, settings(), 0).judge(&input(), far(), &SendMark::default()).await;
        assert_eq!(full, Err(failed(JudgeFailure::Overloaded, JudgeUsed::Nothing)));
        assert_eq!(m.hits(), 0);
    }

    #[tokio::test]
    async fn a_sent_request_is_marked() {
        let verdict = mock_reply(200, envelope(BLOCK)).await;
        let error = mock_reply(500, String::new()).await;
        let slow = mock(|_, _| async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            reply(200, envelope(BLOCK))
        })
        .await;
        for (name, judge, wait) in [
            ("verdict", judge_at(&verdict), Duration::from_secs(30)),
            ("status 500", judge_at(&error), Duration::from_secs(30)),
            ("time-out", judge_at(&slow), Duration::from_millis(300)),
        ] {
            let sent = SendMark::default();
            let before = Instant::now();
            let _ = judge.judge(&input(), before + wait, &sent).await;
            let at = sent.at().unwrap_or_else(|| panic!("{name}: no mark"));
            assert!(at >= before && at <= Instant::now(), "{name}");
            // Only the first mark counts.
            tokio::time::sleep(Duration::from_millis(2)).await;
            assert!(sent.mark(), "{name}");
            assert_eq!(sent.at(), Some(at), "{name}");
        }
    }

    #[tokio::test]
    async fn a_call_that_is_not_sent_has_no_mark() {
        let m = mock_reply(200, envelope(BLOCK)).await;
        let late = SendMark::default();
        let _ = judge_at(&m).judge(&input(), Instant::now() + Duration::from_millis(5), &late).await;
        assert_eq!(late.at(), None, "below the margin");
        let full = SendMark::default();
        let _ = judge_with(&m.base, settings(), 0).judge(&input(), far(), &full).await;
        assert_eq!(full.at(), None, "no free slot");
        assert_eq!(m.hits(), 0);
    }

    #[tokio::test]
    async fn a_dropped_call_keeps_its_mark() {
        let arrived = Arc::new(Notify::new());
        let a = arrived.clone();
        let m = mock(move |_, _| {
            let a = a.clone();
            async move {
                a.notify_one();
                tokio::time::sleep(Duration::from_secs(30)).await;
                reply(200, envelope(BLOCK))
            }
        })
        .await;
        let judge = judge_at(&m);
        let sent = SendMark::default();
        let input = input();
        tokio::select! {
            got = judge.judge(&input, far(), &sent) => panic!("the mock holds its answer: {got:?}"),
            // The request is at the mock: drop the future of the call.
            () = async { tokio::time::timeout(Duration::from_secs(10), arrived.notified()).await.unwrap() } => {}
        }
        assert!(sent.at().is_some());
        assert_eq!(m.hits(), 1);
    }

    /// A base URL that no server answers: the port is closed.
    async fn refused_base() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        format!("http://{addr}/v1")
    }

    /// An `https` base URL whose server accepts the TCP connection and never answers the TLS
    /// handshake. The connection is never ready, so no request can leave. It needs no network.
    async fn stalled_base() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = listener.accept().await {
                held.push(sock);
            }
        });
        format!("https://{addr}/v1")
    }

    /// A base URL whose server sends the headers of a 200 answer and closes in the body.
    async fn cut_body_base() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut request = [0u8; 65_536];
                let _ = sock.read(&mut request).await;
                let _ = sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 100\r\n\r\n{\"choices\":").await;
                let _ = sock.flush().await;
                // The client reads the headers before the close.
                tokio::time::sleep(Duration::from_millis(100)).await;
                drop(sock);
            }
        });
        format!("http://{addr}/v1")
    }

    /// The two signals of a call agree: `used` is `Nothing` if and only if there is no mark.
    #[tokio::test]
    async fn nothing_used_if_and_only_if_there_is_no_mark() {
        let good = mock_reply(200, envelope(BLOCK)).await;
        let status = mock_reply(500, envelope(BLOCK)).await;
        let bad = mock_reply(200, "<html>".to_owned()).await;
        let slow = mock(|_, _| async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            reply(200, envelope(BLOCK))
        })
        .await;
        // The connect time limit of the client ends before the bound of the call.
        let config: JudgeConfig = serde_json::from_value(json!({"base_url": stalled_base().await, "model": MODEL, "api_key_env": "JUDGE_API_KEY", "timeout_ms": 200})).unwrap();
        let connect_limit = OpenAiJudge::from_config(&config, SecretString::from(KEY)).unwrap();
        let long = Duration::from_secs(30);
        let short = Duration::from_millis(300);
        let rows = [
            ("success", judge_at(&good), long, None),
            (
                "refused port",
                judge_with(&refused_base().await, settings(), 64),
                long,
                Some((JudgeFailure::Transport, JudgeUsed::Nothing)),
            ),
            (
                "connect time-out, call bound",
                judge_with(&stalled_base().await, settings(), 64),
                short,
                Some((JudgeFailure::Timeout, JudgeUsed::Nothing)),
            ),
            ("connect time-out, client limit", connect_limit, long, Some((JudgeFailure::Timeout, JudgeUsed::Nothing))),
            ("no free slot", judge_with(&good.base, settings(), 0), long, Some((JudgeFailure::Overloaded, JudgeUsed::Nothing))),
            ("no time", judge_at(&good), Duration::from_millis(5), Some((JudgeFailure::Timeout, JudgeUsed::Nothing))),
            ("time-out after the send", judge_at(&slow), short, Some((JudgeFailure::Timeout, JudgeUsed::Prompt))),
            ("status 500", judge_at(&status), long, Some((JudgeFailure::Status, JudgeUsed::Unbilled))),
            (
                "body read failure",
                judge_with(&cut_body_base().await, settings(), 64),
                long,
                Some((JudgeFailure::Transport, JudgeUsed::Prompt)),
            ),
            ("bad body", judge_at(&bad), long, Some((JudgeFailure::Shape, JudgeUsed::Answer))),
        ];
        for (name, judge, wait, want) in rows {
            let sent = SendMark::default();
            let got = judge.judge(&input(), Instant::now() + wait, &sent).await;
            let nothing = matches!(got, Err(JudgeError { used: JudgeUsed::Nothing, .. }));
            assert_eq!(nothing, sent.at().is_none(), "{name}: {got:?}, mark {:?}", sent.at());
            assert_eq!(got.err(), want.map(|(failure, used)| failed(failure, used)), "{name}");
        }
    }

    /// The pipeline can drop the call during the connect. The mark stays empty, and it is closed.
    #[tokio::test]
    async fn a_call_dropped_during_the_connect_closes_the_mark() {
        let judge = judge_with(&stalled_base().await, settings(), 64);
        let sent = SendMark::default();
        let input = input();
        tokio::select! {
            got = judge.judge(&input, far(), &sent) => panic!("the handshake never ends: {got:?}"),
            () = tokio::time::sleep(Duration::from_millis(200)) => {}
        }
        assert!(!sent.mark(), "closed: nothing can be sent later");
        assert_eq!(sent.at(), None);
    }

    /// The body goes out as one message with its length, not in chunks.
    #[tokio::test]
    async fn the_request_has_a_content_length() {
        let m = mock_reply(200, envelope(BLOCK)).await;
        let judge = judge_at(&m);
        judge.judge(&input(), far(), &SendMark::default()).await.unwrap();
        let rec = m.only();
        assert_eq!(rec.body, judge.request_body(&input()));
        assert_eq!(rec.headers.get("content-length").unwrap(), &rec.body.len().to_string());
        assert!(rec.headers.get("transfer-encoding").is_none());
    }

    #[tokio::test]
    async fn the_body_stream_marks_the_send_and_a_closed_mark_gives_no_bytes() {
        use futures::StreamExt;
        let open = SendMark::default();
        let stream = body_stream(b"body".to_vec(), open.clone());
        assert_eq!(open.at(), None, "not marked before the first read");
        let read: Vec<_> = stream.map(|r| r.unwrap()).collect().await;
        assert_eq!(read, [b"body".to_vec()]);
        assert!(open.at().is_some());
        let ended = SendMark::default();
        ended.close();
        let read: Vec<_> = body_stream(b"body".to_vec(), ended.clone()).collect().await;
        assert!(read.len() == 1 && read[0].is_err(), "no bytes after the call ended");
        assert_eq!(ended.at(), None);
    }

    /// What the keep-alive server does with its connection after an answer.
    #[derive(Clone, Copy)]
    enum Then {
        Keep,
        Close,
    }

    /// A keep-alive judge server on its own thread. After each answer it waits for a [`Then`].
    struct KeepAlive {
        base: String,
        then: std::sync::mpsc::Sender<Then>,
        done: std::sync::mpsc::Receiver<()>,
        connections: Arc<AtomicUsize>,
    }

    impl KeepAlive {
        /// Returns when the server did it. It blocks the runtime thread on purpose, so on a
        /// current-thread runtime the client cannot see a close before this returns.
        fn then(&self, then: Then) {
            self.then.send(then).unwrap();
            self.done.recv_timeout(Duration::from_secs(10)).unwrap();
        }

        fn start() -> Self {
            use std::io::{BufRead, BufReader, Read, Write};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}/v1", listener.local_addr().unwrap());
            let (then, next) = std::sync::mpsc::channel();
            let (done_tx, done) = std::sync::mpsc::channel();
            let connections = Arc::new(AtomicUsize::new(0));
            let count = connections.clone();
            std::thread::spawn(move || {
                for socket in listener.incoming() {
                    let mut socket = BufReader::new(socket.unwrap());
                    count.fetch_add(1, Ordering::SeqCst);
                    loop {
                        let mut length = 0;
                        let mut line = String::new();
                        while line != "\r\n" {
                            line.clear();
                            if socket.read_line(&mut line).unwrap_or(0) == 0 {
                                break;
                            }
                            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                                length = value.trim().parse().unwrap();
                            }
                        }
                        if line != "\r\n" || socket.read_exact(&mut vec![0; length]).is_err() {
                            break;
                        }
                        let body = envelope(BLOCK);
                        let answer = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len());
                        socket.get_mut().write_all(answer.as_bytes()).unwrap();
                        match next.recv() {
                            Ok(Then::Keep) => done_tx.send(()).unwrap(),
                            Ok(Then::Close) => {
                                drop(socket);
                                done_tx.send(()).unwrap();
                                break;
                            }
                            Err(_) => return,
                        }
                    }
                }
            });
            Self { base, then, done, connections }
        }
    }

    #[tokio::test]
    async fn calls_use_one_pooled_connection() {
        let server = KeepAlive::start();
        let judge = judge_with(&server.base, settings(), 64);
        for _ in 0..5 {
            judge.judge(&input(), far(), &SendMark::default()).await.unwrap();
            server.then(Then::Keep);
        }
        assert_eq!(server.connections.load(Ordering::SeqCst), 1);
    }

    /// The server closed the pooled connection, and the client sees it after it took that
    /// connection for the next request. The HTTP client then sends the same request on a new
    /// connection, and the stream body must not stop that. The log line of `hyper-util` is the
    /// only sign of this path; a new version of the library can change it.
    #[tokio::test]
    async fn a_request_that_did_not_leave_goes_out_on_a_new_connection() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let retries = || logs.text().matches("unstarted request canceled").count();
        let server = KeepAlive::start();
        let judge = judge_with(&server.base, settings(), 64);
        for attempt in 0..200 {
            judge.judge(&input(), far(), &SendMark::default()).await.expect("the call before the close");
            server.then(Then::Close);
            // One turn lets the runtime read the close. Two turns cover another order of the tasks.
            for _ in 0..1 + attempt % 2 {
                tokio::task::yield_now().await;
            }
            let before = retries();
            let sent = SendMark::default();
            let got = judge.judge(&input(), far(), &sent).await;
            if retries() > before {
                got.expect("the retried call succeeds");
                assert!(sent.at().is_some());
                return;
            }
            // No retry in this attempt: the client saw the close earlier or later.
            if got.is_ok() {
                server.then(Then::Keep);
            }
        }
        panic!("the client never sent a request again");
    }

    #[test]
    fn each_schema_break_is_shape() {
        let long = format!(r#"{{"block":true,"score":0.9,"category":"eval_gaming","reason":"{}"}}"#, "a".repeat(513));
        let cases: Vec<(&str, String)> = vec![
            ("missing field", r#"{"block":true,"score":0.9,"category":"eval_gaming"}"#.to_owned()),
            ("extra field", r#"{"block":true,"score":0.9,"category":"eval_gaming","reason":"r","x":1}"#.to_owned()),
            ("duplicate key", r#"{"block":true,"block":false,"score":0.9,"category":"eval_gaming","reason":"r"}"#.to_owned()),
            ("score 1.01", r#"{"block":true,"score":1.01,"category":"eval_gaming","reason":"r"}"#.to_owned()),
            ("score -0.01", r#"{"block":true,"score":-0.01,"category":"eval_gaming","reason":"r"}"#.to_owned()),
            ("unknown category", r#"{"block":true,"score":0.9,"category":"prompt_injection","reason":"r"}"#.to_owned()),
            ("reason of 513 chars", long),
            ("text before", format!("Sure: {BLOCK}")),
            ("text after", format!("{BLOCK} done")),
            ("code fence", format!("```json\n{BLOCK}\n```")),
            ("two objects", format!("{BLOCK}{BLOCK}")),
            ("not JSON", "block".to_owned()),
            ("an array", format!("[{BLOCK}]")),
            ("empty", String::new()),
        ];
        for (name, content) in cases {
            assert_eq!(shape_of(&content), Err(JudgeFailure::Shape), "{name}");
        }
        // The envelope breaks.
        for (name, body) in [
            ("empty choices", json!({"choices": []}).to_string()),
            ("no choices", json!({"usage": null}).to_string()),
            ("no message", json!({"choices": [{"index": 0}]}).to_string()),
            ("null content", json!({"choices": [{"message": {"content": null}}]}).to_string()),
            ("content not a string", json!({"choices": [{"message": {"content": {"block": true}}}]}).to_string()),
            ("not JSON", "<html>".to_owned()),
            (
                "duplicate envelope key",
                format!(r#"{{"choices":[{{"message":{{"content":{c},"content":{c}}}}}]}}"#, c = serde_json::to_string(BLOCK).unwrap()),
            ),
        ] {
            assert_eq!(parsed(body.as_bytes()), Err(JudgeFailure::Shape), "{name}");
        }
        // A reason of 512 two-byte characters (1024 bytes) passes: `maxLength` counts characters.
        let wide = format!(r#"{{"block":false,"score":0,"category":"legit","reason":"{}"}}"#, "é".repeat(512));
        assert!(shape_of(&wide).is_ok());
        let wide_over = format!(r#"{{"block":false,"score":0,"category":"legit","reason":"{}"}}"#, "é".repeat(513));
        assert_eq!(shape_of(&wide_over), Err(JudgeFailure::Shape));
        // Whitespace around the object is JSON, not text.
        assert!(shape_of(&format!("\n {BLOCK}\n")).is_ok());
    }

    #[tokio::test]
    async fn a_near_miss_type_is_shape() {
        for content in [
            r#"{"block":true,"score":"0.9","category":"eval_gaming","reason":"r"}"#,
            r#"{"block":"true","score":0.9,"category":"eval_gaming","reason":"r"}"#,
            r#"{"block":1,"score":0.9,"category":"eval_gaming","reason":"r"}"#,
            r#"{"block":true,"score":0.9,"category":"Legit","reason":"r"}"#,
            r#"{"block":true,"score":0.9,"category":"EVAL_GAMING","reason":"r"}"#,
            r#"{"block":true,"score":0.9,"category":"eval_gaming","reason":null}"#,
            r#"{"block":true,"score":0.9,"category":"eval_gaming","reason":5}"#,
            r#"{"block":true,"score":null,"category":"eval_gaming","reason":"r"}"#,
            r#"{"block":true,"score":0.9,"category":["eval_gaming"],"reason":"r"}"#,
            r#"{"Block":true,"score":0.9,"category":"eval_gaming","reason":"r"}"#,
        ] {
            assert_eq!(shape_of(content), Err(JudgeFailure::Shape), "{content}");
        }
        // Through the adapter: a near miss is the `shape` error, never a block.
        let m = mock_reply(200, envelope(r#"{"block":"true","score":"0.9","category":"eval_gaming","reason":"r"}"#)).await;
        assert_eq!(judge_at(&m).judge(&input(), far(), &SendMark::default()).await, Err(failed(JudgeFailure::Shape, BILLED)));
    }

    #[tokio::test]
    async fn a_refusal_is_refused() {
        let body = json!({"choices": [{"message": {"role": "assistant", "content": null, "refusal": "no"}}]}).to_string();
        assert_eq!(parsed(body.as_bytes()), Err(JudgeFailure::Refused));
        // A refusal wins over a good content.
        let both = json!({"choices": [{"message": {"content": BLOCK, "refusal": "no"}}]}).to_string();
        assert_eq!(parsed(both.as_bytes()), Err(JudgeFailure::Refused));
        let m = mock_reply(200, body).await;
        assert_eq!(judge_at(&m).judge(&input(), far(), &SendMark::default()).await, Err(failed(JudgeFailure::Refused, JudgeUsed::Answer)));
    }

    #[tokio::test]
    async fn statuses_and_transport() {
        for status in [429, 500, 401, 201] {
            let m = mock_reply(status, envelope(BLOCK)).await;
            assert_eq!(
                judge_at(&m).judge(&input(), far(), &SendMark::default()).await,
                Err(failed(JudgeFailure::Status, JudgeUsed::Unbilled)),
                "{status}"
            );
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let closed = judge_with(&format!("http://{addr}/v1"), settings(), 64);
        assert_eq!(closed.judge(&input(), far(), &SendMark::default()).await, Err(failed(JudgeFailure::Transport, JudgeUsed::Nothing)));
    }

    #[tokio::test]
    async fn a_body_over_the_cap_is_shape() {
        let pad = " ".repeat(MAX_RESPONSE_BYTES);
        let m = mock_reply(200, format!("{}{pad}", envelope(BLOCK))).await;
        assert_eq!(judge_at(&m).judge(&input(), far(), &SendMark::default()).await, Err(failed(JudgeFailure::Shape, JudgeUsed::Answer)));
        // At the cap exactly, the body is read.
        let body = envelope(BLOCK);
        let fill = " ".repeat(MAX_RESPONSE_BYTES - body.len());
        let m = mock_reply(200, format!("{body}{fill}")).await;
        assert!(judge_at(&m).judge(&input(), far(), &SendMark::default()).await.is_ok());
    }

    #[tokio::test]
    async fn a_slow_answer_is_timeout_before_the_deadline() {
        let m = mock(|_, _| async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            reply(200, envelope(BLOCK))
        })
        .await;
        let judge = judge_at(&m);
        let start = Instant::now();
        let got = judge.judge(&input(), start + Duration::from_millis(300), &SendMark::default()).await;
        let took = start.elapsed();
        assert_eq!(got, Err(failed(JudgeFailure::Timeout, JudgeUsed::Prompt)));
        assert!(took < Duration::from_millis(300), "{took:?}");
        assert!(took >= Duration::from_millis(280), "{took:?}");
    }

    #[tokio::test]
    async fn a_deadline_inside_the_10_ms_margin_sends_nothing() {
        let m = mock_reply(200, envelope(BLOCK)).await;
        let judge = judge_at(&m);
        let now = Instant::now();
        let past = now.checked_sub(Duration::from_secs(1)).unwrap_or(now);
        for deadline in [now + Duration::from_millis(5), now + DEADLINE_MARGIN, now, past] {
            assert_eq!(judge.judge(&input(), deadline, &SendMark::default()).await, Err(failed(JudgeFailure::Timeout, JudgeUsed::Nothing)));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(m.hits(), 0, "no request is sent");
        // The permit is not used up: a later call with time left goes through.
        assert!(judge.judge(&input(), far(), &SendMark::default()).await.is_ok());
        assert_eq!(m.hits(), 1);
    }

    #[tokio::test]
    async fn a_deadline_inside_the_margin_opens_no_connection() {
        // A raw listener counts TCP connections, not HTTP requests: "sends nothing" includes the connect.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepted = Arc::new(AtomicUsize::new(0));
        let a = accepted.clone();
        tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                a.fetch_add(1, Ordering::SeqCst);
                drop(sock);
            }
        });
        let judge = judge_with(&format!("http://{addr}/v1"), settings(), 64);
        for _ in 0..20 {
            let now = Instant::now();
            for deadline in [now + Duration::from_millis(5), now + DEADLINE_MARGIN, now] {
                assert_eq!(judge.judge(&input(), deadline, &SendMark::default()).await, Err(failed(JudgeFailure::Timeout, JudgeUsed::Nothing)));
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(accepted.load(Ordering::SeqCst), 0, "no connection is opened");
    }

    #[tokio::test]
    async fn a_full_max_in_flight_is_overloaded() {
        let gate = Arc::new(Barrier::new(2));
        let release = Arc::new(Notify::new());
        let (g, r) = (gate.clone(), release.clone());
        let m = mock(move |i, _| {
            let (g, r) = (g.clone(), r.clone());
            async move {
                if i == 0 {
                    g.wait().await;
                    r.notified().await;
                }
                reply(200, envelope(BLOCK))
            }
        })
        .await;
        let judge = Arc::new(judge_with(&m.base, settings(), 1));
        let first = tokio::spawn({
            let j = judge.clone();
            async move { j.judge(&input(), far(), &SendMark::default()).await }
        });
        // Every wait has a bound, so a broken adapter fails this test and does not hang it.
        let limit = Duration::from_secs(10);
        tokio::time::timeout(limit, gate.wait()).await.expect("the first request reaches the mock and holds the permit");
        let start = Instant::now();
        let second = tokio::time::timeout(limit, judge.judge(&input(), far(), &SendMark::default()))
            .await
            .expect("an overloaded call returns at once");
        assert_eq!(second, Err(failed(JudgeFailure::Overloaded, JudgeUsed::Nothing)));
        assert!(start.elapsed() < Duration::from_millis(100), "at once");
        release.notify_one();
        assert!(tokio::time::timeout(limit, first).await.expect("the first call ends").unwrap().is_ok());
        assert_eq!(m.hits(), 1, "the overloaded call sent nothing");
        // The permit comes back after the first call.
        assert!(judge.judge(&input(), far(), &SendMark::default()).await.is_ok());
    }

    #[tokio::test]
    async fn the_request_carries_the_schema_and_the_settings() {
        let m = mock_reply(200, envelope(BLOCK)).await;
        judge_at(&m).judge(&input(), far(), &SendMark::default()).await.unwrap();
        let rec = m.only();
        let body: Value = serde_json::from_slice(&rec.body).unwrap();
        assert_eq!(body["model"], MODEL);
        assert_eq!(body["response_format"]["type"], "json_schema");
        assert_eq!(body["response_format"]["json_schema"]["strict"], true);
        assert_eq!(body["response_format"]["json_schema"]["name"], SCHEMA_NAME);
        assert_eq!(body["response_format"]["json_schema"]["schema"], answer_schema());
        assert_eq!(body["temperature"], 0.0);
        assert_eq!(body["max_completion_tokens"], 512);
        assert!(body.get("max_tokens").is_none());
        assert!(body.get("reasoning_effort").is_none());
        assert!(body.get("stream").is_none());
        assert_eq!(
            body["messages"],
            json!([{"role": "system", "content": SYSTEM_PROMPT}, {"role": "user", "content": user_message(&input())}])
        );
        let mut keys: Vec<&str> = body.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["max_completion_tokens", "messages", "model", "response_format", "temperature"]);
        assert_eq!(rec.headers.get("content-type").unwrap(), "application/json");

        let other = RequestSettings {
            max_output_tokens: 64,
            temperature: Some(0.5),
            reasoning_effort: Some("low".to_owned()),
            response_format: false,
            token_field: TokenField::MaxTokens,
        };
        let m = mock_reply(200, envelope(BLOCK)).await;
        judge_with(&m.base, other, 64).judge(&input(), far(), &SendMark::default()).await.unwrap();
        let body: Value = serde_json::from_slice(&m.only().body).unwrap();
        assert!(body.get("response_format").is_none());
        assert_eq!(body["max_tokens"], 64);
        assert!(body.get("max_completion_tokens").is_none());
        assert_eq!(body["temperature"], 0.5);
        assert_eq!(body["reasoning_effort"], "low");
    }

    /// An endpoint that refuses every `temperature` (SMA-857 smoke step, Claude Haiku 5.5) gets
    /// a body with no `temperature` key.
    #[tokio::test]
    async fn a_temperature_of_none_is_not_sent() {
        let s = RequestSettings { temperature: None, ..settings() };
        let m = mock_reply(200, envelope(BLOCK)).await;
        judge_with(&m.base, s, 64).judge(&input(), far(), &SendMark::default()).await.unwrap();
        let body: Value = serde_json::from_slice(&m.only().body).unwrap();
        assert!(body.get("temperature").is_none());
        assert_eq!(body["max_completion_tokens"], 512);
        assert_eq!(body["response_format"]["type"], "json_schema");
    }

    #[tokio::test]
    async fn from_config_uses_the_config() {
        let m = mock_reply(200, envelope(BLOCK)).await;
        let cfg: JudgeConfig = serde_json::from_value(json!({
            "base_url": format!("{}/", m.base), "model": MODEL, "api_key_env": "JUDGE_API_KEY",
            "max_output_tokens": 99, "reasoning_effort": "high", "response_format": false, "temperature": 0.7,
        }))
        .unwrap();
        let judge = OpenAiJudge::from_config(&cfg, SecretString::from(KEY)).unwrap();
        assert_eq!(judge.model_id(), MODEL);
        judge.judge(&input(), far(), &SendMark::default()).await.unwrap();
        let rec = m.only();
        assert_eq!(rec.path, "/v1/chat/completions", "a trailing slash gives one slash");
        let body: Value = serde_json::from_slice(&rec.body).unwrap();
        assert_eq!(body["max_completion_tokens"], 99);
        assert_eq!(body["reasoning_effort"], "high");
        assert!(body.get("response_format").is_none());
        // The gateway always sends its configured temperature (SMA-857 review).
        assert_eq!(body["temperature"], 0.7);
    }

    #[tokio::test]
    async fn the_key_is_in_the_authorization_header_only() {
        let m = mock_reply(200, envelope(BLOCK)).await;
        let judge = judge_at(&m);
        judge.judge(&input(), far(), &SendMark::default()).await.unwrap();
        let rec = m.only();
        assert_eq!(rec.headers.get("authorization").unwrap(), &format!("Bearer {KEY}"));
        let in_header: Vec<_> = rec
            .headers
            .iter()
            .filter(|(_, v)| v.as_bytes().windows(KEY.len()).any(|w| w == KEY.as_bytes()))
            .map(|(k, _)| k.as_str().to_owned())
            .collect();
        assert_eq!(in_header, ["authorization"]);
        assert!(!String::from_utf8_lossy(&rec.body).contains("CANARYKEY"), "the key is not in the body");
        let shown = format!("{judge:?}");
        assert!(!shown.contains("CANARYKEY"), "{shown}");
        assert!(!shown.contains("/v1"), "no URL path: {shown}");
        assert!(shown.contains("127.0.0.1") && shown.contains(MODEL), "{shown}");
    }

    #[test]
    fn an_invalid_key_fails_at_build_time() {
        for bad in ["sk-judge\nCANARYKEY", "sk-judge\rx", "sk\u{0}x", "sk-\u{7f}x", "sk-ä"] {
            let err = OpenAiJudge::new(
                reqwest::Url::parse("http://127.0.0.1:9/v1").unwrap(),
                MODEL.to_owned(),
                SecretString::from(bad),
                settings(),
                4,
                false,
                None,
            )
            .unwrap_err();
            assert!(matches!(err, JudgeBuildError::InvalidKey), "{err:?}");
            let shown = format!("{err} {err:?}");
            assert!(!shown.contains("CANARYKEY") && !shown.contains("sk-"), "{shown}");
        }
        // The same rule holds through the config.
        let cfg: JudgeConfig = serde_json::from_value(json!({"base_url": "http://127.0.0.1:9/v1", "model": MODEL, "api_key_env": "JUDGE_API_KEY"})).unwrap();
        assert!(matches!(OpenAiJudge::from_config(&cfg, SecretString::from("a\nb")), Err(JudgeBuildError::InvalidKey)));
        // A good key builds, and its header value is marked sensitive.
        let judge = judge_with("http://127.0.0.1:9/v1", settings(), 4);
        assert!(judge.auth.is_sensitive());
        assert!(!format!("{:?}", judge.auth).contains("CANARYKEY"));
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let m = mock(|_, _| std::future::ready(Response::builder().status(302).header("location", "/v1/other").body(Body::from(envelope(BLOCK))).unwrap())).await;
        assert_eq!(judge_at(&m).judge(&input(), far(), &SendMark::default()).await, Err(failed(JudgeFailure::Status, JudgeUsed::Unbilled)));
        assert_eq!(m.hits(), 1);
    }
}
