// SPDX-License-Identifier: Apache-2.0

//! The gateway's client-facing error surface: the OpenAI-compatible error envelope and the
//! [`GatewayError`] enum every failed request renders through.
//!
//! SDKs (the OpenAI client libraries our callers use) branch on `error.type`, so the envelope
//! shape is a compatibility contract: `{"error":{"message","type","param","code"}}`. The
//! `message` is always a STATIC, caller-safe string — never IAM/token text, an upstream body, or
//! any other detail that could leak a credential or internal state (mirrors iam's `authn_status`
//! posture of a uniform, non-revealing error body).
//!
//! [`GatewayError`] carries only the auth-path cases G5 needs today; it is deliberately left open
//! for G6/G7 to EXTEND with egress (OpenAI-upstream) cases. Status codes here are binding; the
//! `type`/`code` strings are stable diagnostics.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, SecondsFormat, Utc};
use paigasus_iam_core::model_registry::ApiSupport;
use paigasus_observability::Retryable;
use paigasus_observability::correlation::RETRYABLE_HEADER;
use serde::Serialize;

use crate::adapters::upstream::UpstreamError;
use crate::domain::limits::{BudgetPeriod, LimitRefusal};

/// D8: the OpenAI SDKs retry a 429 twice unless this header says `false`, and they ignore
/// `paigasus-retryable`. Sent only on the two limit refusals.
pub const SHOULD_RETRY_HEADER: &str = "x-should-retry";

/// Rides in the extensions of every rendered `GatewayError` response. The Anthropic route
/// group reads it to re-render the body in its own envelope and to keep every header. An
/// upstream body never carries it, so the re-render layer never touches one (SMA-750 R5).
#[derive(Clone, Copy, Debug)]
pub struct RenderedError(pub GatewayError);

/// The OpenAI-compatible error envelope: a single `error` object. `#[derive(Serialize)]` only —
/// the gateway never deserializes its own error bodies.
#[derive(Debug, Serialize)]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}

/// The body of the OpenAI error envelope. `param` names what is at fault when something is:
/// `StreamingDisabled` names the request field `stream` (SMA-505 D9), and `InvalidOrgHeader` and
/// `OrgRequired` name the request HEADER `paigasus-org` (SMA-635). Naming a header is a
/// deliberate deviation from OpenAI, which uses `param` only for a body field. Every other case
/// leaves it `null`. `code` is a stable machine-readable diagnostic drawn from the canonical
/// registry (`common/v1/error.proto`, SMA-504) — every [`GatewayError`] case emits one, so `code`
/// is no longer `null` in practice; the field stays `Option` because [`ErrorEnvelope`] has no
/// other case that omits it today. `r#type` serializes as `"type"`.
#[derive(Debug, Serialize)]
pub struct ErrorBody {
    pub message: String,
    pub r#type: String,
    pub param: Option<String>,
    pub code: Option<String>,
}

/// Why a decision trace export range was refused (SMA-802 § 5.7). It picks the message of
/// `decision-range-invalid`. No message echoes a query value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RangeRefusal {
    /// A required parameter is absent.
    #[default]
    Missing,
    /// A time value does not parse.
    BadTime,
    /// `since` is later than the current time.
    SinceInFuture,
    /// `since` is not before `until`.
    SinceNotBeforeUntil,
    /// The range is longer than the allowed number of days.
    SpanTooLong { max_days: u32 },
    /// `since` is older than the retention of the decision stream.
    BeforeRetention { retention_days: u32 },
    /// A filter value does not parse.
    BadFilter,
    /// The query holds a parameter that the route does not know.
    UnknownParameter,
    /// A parameter appears more than once.
    DuplicateParameter,
}

/// The longest model name that a `model-not-configured` message repeats. A valid model name can
/// have 128 symbols; a longer label would make every `Result<_, GatewayError>` (and the errors that
/// wrap it) larger than the `Err` size limit. A valid name that is longer gets the general message.
const MAX_MODEL_LABEL_CHARS: usize = 64;
/// The symbols of a valid model name. Each one packs into 7 bits.
const MODEL_LABEL_ALPHABET: &[u8; 68] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._:/@-";
/// 64 symbols of 7 bits.
const MODEL_LABEL_BYTES: usize = MAX_MODEL_LABEL_CHARS * 7 / 8;

/// The model name that a `model-not-configured` message names (SMA-986 spec § 5.5 step 3). It is a
/// copy in a fixed buffer, so [`GatewayError`] stays `Copy`. The buffer packs each symbol into 7
/// bits, so the error stays under the size limit of an `Err` value. It holds a name only when the
/// name is a valid model name of at most 64 symbols (`[A-Za-z0-9._:/@-]`). Another text gives an
/// empty label: the message then does not repeat the name. No model can have an invalid name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ModelLabel {
    len: u8,
    packed: [u8; MODEL_LABEL_BYTES],
}

impl ModelLabel {
    /// The label of `name`, or an empty label when `name` is not a valid model name.
    #[must_use]
    pub fn new(name: &str) -> Self {
        let mut label = Self::default();
        if paigasus_iam_core::model_registry::validate_model_name(name).is_err() || name.len() > MAX_MODEL_LABEL_CHARS {
            return label;
        }
        for (i, b) in name.bytes().enumerate() {
            // A valid name holds only alphabet symbols.
            let Some(code) = MODEL_LABEL_ALPHABET.iter().position(|a| *a == b) else {
                return Self::default();
            };
            for bit in 0..7 {
                if code & (1 << bit) != 0 {
                    let at = i * 7 + bit;
                    label.packed[at / 8] |= 1 << (at % 8);
                }
            }
        }
        // At most 64.
        label.len = u8::try_from(name.len()).unwrap_or(0);
        label
    }

    /// The name, or `None` for an empty label.
    #[must_use]
    pub fn name(&self) -> Option<String> {
        if self.len == 0 {
            return None;
        }
        let mut out = String::with_capacity(usize::from(self.len));
        for i in 0..usize::from(self.len) {
            let mut code = 0usize;
            for bit in 0..7 {
                let at = i * 7 + bit;
                if self.packed[at / 8] & (1 << (at % 8)) != 0 {
                    code |= 1 << bit;
                }
            }
            out.push(char::from(*MODEL_LABEL_ALPHABET.get(code)?));
        }
        Some(out)
    }
}

impl Default for ModelLabel {
    fn default() -> Self {
        Self {
            len: 0,
            packed: [0; MODEL_LABEL_BYTES],
        }
    }
}

impl std::fmt::Debug for ModelLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ModelLabel").field(&self.name()).finish()
    }
}

/// Every way a gateway request can fail with a client-facing error. Auth-path cases only for now;
/// G6/G7 extend this enum with egress cases (upstream unavailable, bad gateway, …). The HTTP
/// status each maps to is a binding part of the contract (see [`GatewayError::into_response`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(strum::EnumIter))]
pub enum GatewayError {
    /// No usable `Authorization: Bearer <key>` credential on the request → 401.
    MissingBearer,
    /// The credential was rejected by IAM (invalid/expired/revoked/inactive) → 401.
    InvalidCredential,
    /// SMA-700: the DPoP proof is missing or invalid, at the gateway or by IAM's
    /// `invalid-dpop-proof` → 401. The middleware adds the `WWW-Authenticate: DPoP` challenge.
    InvalidDpopProof,
    /// IAM authorized the caller's identity but denied the action → 403 (IAM audited the denial).
    AuthzDenied,
    /// The introspection succeeded but returned no scope PRN — a plumbing bug, surfaced as a
    /// distinct 500 diagnostic rather than a silent deny.
    MissingScope,
    /// IAM was unreachable or returned a transport/backend error → 503 (retryable).
    IamUnavailable,
    /// An unexpected internal fault (e.g. our self-query hit IAM's cross-principal exposure gate,
    /// which should be impossible) → 500. The reachable auth-path 500s (`MissingScope`, an
    /// unexpected authz error mapped to this case) are logged at the middleware with non-secret
    /// context (`principal_prn`, `key_id`); the response body stays generic.
    Internal,
    // ---- egress (OpenAI-upstream) cases (G7) -------------------------------------------------
    /// The request body could not be read or parsed as JSON — a syntax error, a truncated body,
    /// or an empty one → 400. Since SMA-588, `EnvelopeBytes` (`bytes.rs`) also routes its own
    /// 400 arm here: a body that failed to BUFFER, e.g. a dropped connection mid-upload, not
    /// only one that buffered but failed to PARSE — so the wire message names neither cause. A
    /// body that parses but does not match the target type is `InvalidRequestSchema` since
    /// SMA-588.
    BadRequestBody,
    /// The request body was syntactically valid JSON but did not match
    /// `ChatCompletionRequest` → 400. Split out of `BadRequestBody` by SMA-588 so
    /// `invalid-request-body` means "malformed or unreadable" on this service exactly as it
    /// does on IAM.
    ///
    /// The status stays 400, unlike IAM's 422 for the same code. That asymmetry is deliberate
    /// (spec decision 5): the OpenAI SDKs map status to an exception class, and OpenAI's own
    /// API answers 400 for a bad chat-completions body, so 422 would break the wire
    /// compatibility that is this service's purpose.
    InvalidRequestSchema,
    /// The request body exceeded the configured byte limit → 413. Before SMA-588 this answered
    /// with axum's own plain-text rejection, OUTSIDE the OpenAI envelope — the last request-path
    /// escape in this service.
    RequestTooLarge,
    /// The OpenAI upstream could not be reached (connect/transport/build failure) → 502.
    UpstreamUnavailable,
    /// The upstream answered with a redirect, which the gateway never follows (D16) → 502. It has
    /// the wire body of `UpstreamUnavailable`. Not retryable: the same request meets the same redirect.
    UpstreamRedirected,
    /// A non-stream upstream answer was larger than the configured byte cap (SMA-759) → 502.
    /// Not retryable: the same request meets the same oversize answer. Both envelopes send
    /// `x-should-retry: false`.
    UpstreamResponseTooLarge,
    /// The OpenAI upstream did not respond within a configured timeout → 504.
    UpstreamTimeout,
    /// Streaming is disabled by configuration and the request asked for it → 400. Carries
    /// `param: "stream"` so the client sees exactly which field was refused (SMA-505 D9).
    StreamingDisabled,
    /// The `paigasus-org` header is not ONE organization UUID in the 36-character form → 400,
    /// `param: "paigasus-org"` (SMA-635).
    InvalidOrgHeader,
    /// An OIDC caller sent no `paigasus-org` header, and reaches zero or several organizations →
    /// 400, `param: "paigasus-org"` (SMA-635 D3).
    OrgRequired,
    // ---- limits (SMA-677) --------------------------------------------------------------------
    /// The principal or its org is over its request rate (D3) → 429, `type: "requests"`,
    /// `Retry-After`, `x-should-retry: true`. Retryable.
    RateLimited { retry_after_secs: u32 },
    /// The org used its token budget for the current period (D6) → 429,
    /// `type: "insufficient_quota"`, `x-should-retry: false`. Not retryable: a retry in seconds
    /// cannot succeed, and each retry costs 2-3 IAM RPCs before the refusal.
    BudgetExhausted {
        resets_at_unix: i64,
        period: BudgetPeriod,
        /// The seconds until `resets_at_unix`. Only the Anthropic rendering sends it.
        retry_after_secs: u32,
    },

    // ---- tool interception (SMA-749) ---------------------------------------------------------
    /// Interception is on with `on_failure = "block"`, and a 2xx non-stream answer could not be
    /// classified, so its tool calls could not be checked → 502. Retry unknown: another answer
    /// from the same upstream may or may not be well-formed.
    ToolInterceptionMalformedResponse,

    // ---- Responses API ingress (SMA-769) -----------------------------------------------------
    /// A `/v1/responses` request asked for server-side state (`previous_response_id`,
    /// `conversation`, `prompt`, an `item_reference` input item) with tool interception on, or
    /// for background mode → 400. `param` names the refused field. Not retryable: the same
    /// request is refused again.
    ResponsesStatefulNotSupported { param: &'static str },

    // ---- blocked structured results (SMA-776) ------------------------------------------------
    /// An enforced block of a `computer_call_output`, which has no field for a notice → 400,
    /// `param: "input"`. Not retryable: the same request is refused again.
    ToolResultUnreplaceable,

    // ---- tenant decision trace export (SMA-802) ----------------------------------------------
    /// The export range or a query parameter is refused → 400. `param` names the query
    /// parameter at fault (`"query"` for an unknown or duplicate one). Not retryable.
    DecisionRangeInvalid { refusal: RangeRefusal, param: &'static str },
    /// The export call carried a DPoP-bound token → 401. The route takes Bearer only, so no
    /// DPoP challenge is sent. Not retryable.
    DecisionExportDpopUnsupported,
    /// The API key is a team or project key → 403. Not retryable.
    DecisionExportKeyScope,
    /// The API key has no organization → 400, same code as `DecisionExportKeyScope`. Not retryable.
    DecisionExportRootKey,
    /// The range holds more decisions than the route returns → 413. Not retryable.
    DecisionExportTooLarge { max_events: u32 },
    /// The decision trace store could not answer → 503. Retryable.
    DecisionExportUnavailable,
    /// The MCP route names a server the organization has not registered, or has disabled → 404. Not retryable.
    McpServerNotFound,
    /// The gateway could not read the MCP server registry → 503. Retryable.
    McpRegistryUnavailable,
    /// The gateway could not reach the MCP server, or the address check refused it → 502. Retryable.
    McpUpstreamUnavailable,
    /// The MCP server refused the upstream credential → 502. Not retryable.
    McpUpstreamUnauthorized,
    /// The MCP request uses a protocol version or era the gateway does not support → 400. Not retryable.
    McpProtocolUnsupported,
    /// SMA-986: the key scope cannot call a model (a root key, or a PRN of another service) → 403.
    /// Not retryable.
    ModelScopeInvalid,
    /// SMA-986: the gateway could not read the model routes of the caller scope, and no entry is
    /// young enough to serve → 503. Retryable.
    ModelRegistryUnavailable,
    /// SMA-986: the caller has no active model with this name → 404. The message names the model,
    /// never the list. Not retryable.
    ModelNotConfigured { model: ModelLabel },
    /// SMA-986: the provider of the model does not fit the endpoint → 400. Not retryable.
    ModelProtocolMismatch,
    /// SMA-986: the vendor key of the model is disabled → 403. Not retryable.
    ModelCredentialDisabled,
    /// SMA-1029: the model does not support this OpenAI route → 400. `supported` is the value of
    /// the model, so the message can name the route that it serves. Not retryable.
    ModelApiUnsupported { supported: ApiSupport },
    /// SMA-986: the gateway cannot use the vendor key of the model (no secret, a blob that does not
    /// open, or a base URL that the address rules refuse) → 503. `Unknown`: the cause can be a key
    /// rotation in progress or a configuration fault.
    ModelCredentialUnavailable,
    // ---- vendor key test (SMA-995) -----------------------------------------------------------
    /// The key is not in the list of the scope of the test → 404. Not retryable.
    CredentialTestNotFound,
    /// The test of a vendor key is for a signed-in person, and the caller sent an API key → 403.
    /// Not retryable.
    CredentialTestCallerUnsupported,
    /// The test of a vendor key got a DPoP-bound token → 401, same code as
    /// `CredentialTestCallerUnsupported`. Not retryable.
    CredentialTestDpopUnsupported,
    /// SMA-1158: a usage read with the DPoP scheme → 401. The usage reads take a Bearer token or an
    /// API key.
    UsageDpopUnsupported,
    /// SMA-1158: an API key asks for usage outside its own scope → 403, before any IAM question.
    UsageScopeOutsideKey,
    // ---- external agents (SMA-1040) ----------------------------------------------------------
    /// No agent for this caller on this route → 404. One answer for an unknown label, a disabled
    /// agent, a different org, a different protocol, a missing entry path and a refused
    /// `InvokeAgent`, so the caller cannot find out which labels exist. Not retryable.
    AgentNotFound,
    /// The gateway cannot read the agent registry, or the list of refused addresses is not
    /// complete → 503. Retryable.
    AgentRegistryUnavailable,
    /// The run input breaks a rule → 400. The route gives the text of the rule
    /// ([`GatewayError::into_response_with`]). Not retryable.
    AgentInputRefused,
    /// The gateway could not open the sealed credential of the agent, so it did not call the agent
    /// → 502 (SMA-1045). `Unknown`: the cause can be a key rotation in progress or a configuration
    /// fault.
    AgentCredentialUnavailable,
    /// The agent answered 401 or 403 to the gateway → 502. Not retryable.
    AgentCredentialRefused,
    /// The agent gave no usable answer → 502. One reason for each cause, so the caller cannot use
    /// the gateway to scan addresses. `Unknown`: the agent can have started the run.
    AgentUnavailable,
}

/// Map a request-side tool-policy refusal (SMA-776 § 6.5). An unreadable turn and an unknown
/// `tool_choice` stay `invalid-request-body`.
impl From<crate::application::tool_policy::Refusal> for GatewayError {
    fn from(refusal: crate::application::tool_policy::Refusal) -> Self {
        use crate::application::tool_policy::Refusal;
        match refusal {
            Refusal::UnreadableTurn | Refusal::UnknownToolChoice => GatewayError::BadRequestBody,
            Refusal::UnreplaceableResult => GatewayError::ToolResultUnreplaceable,
        }
    }
}

/// Map a limit refusal (SMA-677 § 4.5). `Unscoped` is the D2 fail-closed case: a scope with no
/// org is a parse mismatch or an IAM defect, so it is a plain `500 internal`.
impl From<LimitRefusal> for GatewayError {
    fn from(refusal: LimitRefusal) -> Self {
        match refusal {
            LimitRefusal::RateLimited { retry_after_secs, .. } => GatewayError::RateLimited { retry_after_secs },
            LimitRefusal::BudgetExhausted {
                period,
                resets_at_unix,
                retry_after_secs,
            } => GatewayError::BudgetExhausted {
                resets_at_unix,
                period,
                retry_after_secs,
            },
            LimitRefusal::Unscoped => GatewayError::Internal,
        }
    }
}

/// Map an [`UpstreamError`] (egress send/connect/timeout/build/CA-bundle failure) to its
/// client-facing [`GatewayError`]: a fired timeout is a `504`; every other transport/connect/
/// build/CA-bundle failure is a `502` (upstream unreachable/misbuilt — a bad
/// `upstream.openai.extra_ca_bundle_path` prevents the client from ever being built, same as a
/// `Build` failure). A non-2xx upstream is NOT an `UpstreamError` (G6 returns it as a
/// `UpstreamResponse::Full` for verbatim passthrough), with one exception: a non-2xx body over
/// the size cap is `UpstreamError::BodyTooLarge`, and it reaches this mapping.
impl From<UpstreamError> for GatewayError {
    fn from(err: UpstreamError) -> Self {
        match err {
            UpstreamError::Timeout { .. } => GatewayError::UpstreamTimeout,
            UpstreamError::Redirect { .. } => GatewayError::UpstreamRedirected,
            UpstreamError::BodyTooLarge { .. } => GatewayError::UpstreamResponseTooLarge,
            UpstreamError::Connect { .. } | UpstreamError::Transport { .. } | UpstreamError::Build { .. } | UpstreamError::CaBundle { .. } | UpstreamError::InvalidHeaderValue { .. } => {
                GatewayError::UpstreamUnavailable
            }
        }
    }
}

/// Map a failed organization resolution (SMA-635 spec §4.2) to its 400.
impl From<crate::domain::OrgResolutionError> for GatewayError {
    fn from(err: crate::domain::OrgResolutionError) -> Self {
        match err {
            crate::domain::OrgResolutionError::InvalidOrgHeader => GatewayError::InvalidOrgHeader,
            crate::domain::OrgResolutionError::OrgRequired => GatewayError::OrgRequired,
        }
    }
}

/// The static message of a range refusal. It never echoes a query value. The two refusals that
/// carry a number get their message from [`GatewayError::message`].
fn range_refusal_message(refusal: RangeRefusal) -> &'static str {
    match refusal {
        RangeRefusal::Missing => "A required query parameter is missing. Send since and until.",
        RangeRefusal::BadTime => "A time value is not valid. Use an RFC 3339 time, for example 2026-11-01T00:00:00Z.",
        RangeRefusal::SinceInFuture => "since is in the future.",
        RangeRefusal::SinceNotBeforeUntil => "since must be before until.",
        RangeRefusal::SpanTooLong { .. } => "The range is longer than the maximum span. Export a shorter range at a time.",
        RangeRefusal::BeforeRetention { .. } => "The range starts before the retention of the decision stream.",
        RangeRefusal::BadFilter => "A filter value is not valid.",
        RangeRefusal::UnknownParameter => "The query holds a parameter that this route does not know.",
        RangeRefusal::DuplicateParameter => "A query parameter appears more than once.",
    }
}

impl GatewayError {
    /// The bound `(status, type, code, param)` plus a static, caller-safe message for each case.
    /// `type` is one of OpenAI's coarse error kinds (SDKs read it); `code` is the canonical
    /// registry spelling every case now emits (SMA-504 — `Internal` no longer emits `None`);
    /// `param` names the request field at fault, or `None`.
    /// The registry code of the answer, or `None` for an answer with no code. The usage record of
    /// a request holds only this code, never a vendor text (SMA-1122).
    #[must_use]
    pub fn code(self) -> Option<&'static str> {
        self.parts().2
    }

    pub(crate) fn parts(self) -> (StatusCode, &'static str, Option<&'static str>, Option<&'static str>, &'static str) {
        match self {
            GatewayError::MissingBearer => (
                StatusCode::UNAUTHORIZED,
                "invalid_request_error",
                Some("missing-authorization"),
                None,
                "Missing bearer credentials in the Authorization header.",
            ),
            GatewayError::InvalidCredential => (StatusCode::UNAUTHORIZED, "invalid_request_error", Some("invalid-api-key"), None, "Invalid credential."),
            GatewayError::InvalidDpopProof => (StatusCode::UNAUTHORIZED, "invalid_request_error", Some("invalid-dpop-proof"), None, "Invalid DPoP proof."),
            GatewayError::AuthzDenied => (
                StatusCode::FORBIDDEN,
                "invalid_request_error",
                Some("insufficient-permissions"),
                None,
                "The caller is not permitted to perform this action.",
            ),
            GatewayError::MissingScope => (StatusCode::INTERNAL_SERVER_ERROR, "api_error", Some("missing-scope"), None, "Internal error."),
            GatewayError::IamUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "api_error",
                Some("iam-unavailable"),
                None,
                "The authorization service is temporarily unavailable.",
            ),
            GatewayError::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "api_error", Some("internal"), None, "Internal error."),
            GatewayError::BadRequestBody => (StatusCode::BAD_REQUEST, "invalid_request_error", Some("invalid-request-body"), None, "Invalid request body."),
            GatewayError::InvalidRequestSchema => (
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                Some("invalid-request-schema"),
                None,
                "The request body does not match the expected schema.",
            ),
            GatewayError::RequestTooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "invalid_request_error",
                Some("request-too-large"),
                None,
                "The request body is too large.",
            ),
            GatewayError::UpstreamUnavailable | GatewayError::UpstreamRedirected => (
                StatusCode::BAD_GATEWAY,
                "api_error",
                Some("upstream-unavailable"),
                None,
                "The upstream model provider is temporarily unavailable.",
            ),
            GatewayError::UpstreamResponseTooLarge => (StatusCode::BAD_GATEWAY, "api_error", Some("upstream-response-too-large"), None, "The upstream response is too large."),
            GatewayError::UpstreamTimeout => (StatusCode::GATEWAY_TIMEOUT, "api_error", Some("upstream-timeout"), None, "The upstream model provider timed out."),
            GatewayError::StreamingDisabled => (
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                Some("streaming-disabled"),
                Some("stream"),
                "Streamed completions are not enabled on this deployment.",
            ),
            GatewayError::InvalidOrgHeader => (
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                Some("invalid-org-header"),
                Some("paigasus-org"),
                "The paigasus-org header must hold exactly one organization UUID in the 36-character form.",
            ),
            GatewayError::OrgRequired => (
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                Some("org-required"),
                Some("paigasus-org"),
                "Send the paigasus-org header with the organization UUID: the gateway cannot choose one organization for this user.",
            ),
            GatewayError::RateLimited { .. } => (
                StatusCode::TOO_MANY_REQUESTS,
                "requests",
                Some("rate-limited"),
                None,
                "Too many requests. Wait for the number of seconds in the Retry-After header, then try again.",
            ),
            GatewayError::BudgetExhausted { .. } => (
                StatusCode::TOO_MANY_REQUESTS,
                "insufficient_quota",
                Some("budget-exhausted"),
                None,
                "The organization token budget for this period is used up.",
            ),
            GatewayError::ToolInterceptionMalformedResponse => (
                StatusCode::BAD_GATEWAY,
                "api_error",
                Some("tool-interception-malformed-response"),
                None,
                "The upstream model provider returned a response the gateway could not check.",
            ),
            GatewayError::ResponsesStatefulNotSupported { param } => (
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                Some("responses-stateful-not-supported"),
                Some(param),
                "Stateful Responses API requests are not supported by this gateway.",
            ),
            GatewayError::ToolResultUnreplaceable => (
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                Some("tool-result-unreplaceable"),
                Some("input"),
                "A blocked computer_call_output cannot be replaced. Remove the computer call and its output from the input.",
            ),
            GatewayError::DecisionRangeInvalid { refusal, param } => (
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                Some("decision-range-invalid"),
                Some(param),
                range_refusal_message(refusal),
            ),
            GatewayError::DecisionExportDpopUnsupported => (
                StatusCode::UNAUTHORIZED,
                "invalid_request_error",
                Some("decision-export-dpop-unsupported"),
                None,
                "The decision trace export does not accept a DPoP-bound token. Use a Bearer API key.",
            ),
            GatewayError::DecisionExportKeyScope => (
                StatusCode::FORBIDDEN,
                "invalid_request_error",
                Some("decision-export-key-scope"),
                None,
                "The decision trace export needs an organization-level API key. A team or project key cannot export.",
            ),
            GatewayError::DecisionExportRootKey => (
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                Some("decision-export-key-scope"),
                None,
                "The decision trace export needs an API key that belongs to an organization.",
            ),
            GatewayError::DecisionExportTooLarge { .. } => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "invalid_request_error",
                Some("decision-export-too-large"),
                None,
                "The range holds too many decisions. Use a smaller range.",
            ),
            GatewayError::DecisionExportUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "api_error",
                Some("decision-export-unavailable"),
                None,
                "The decision trace is temporarily unavailable. Try again later.",
            ),
            GatewayError::McpServerNotFound => (
                StatusCode::NOT_FOUND,
                "invalid_request_error",
                Some("mcp-server-not-found"),
                None,
                "The MCP server is not registered for this organization.",
            ),
            GatewayError::McpRegistryUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "api_error",
                Some("mcp-registry-unavailable"),
                None,
                "The MCP server registry is temporarily unavailable. Try again later.",
            ),
            GatewayError::McpUpstreamUnavailable => (
                StatusCode::BAD_GATEWAY,
                "api_error",
                Some("mcp-upstream-unavailable"),
                None,
                "The MCP server is unavailable. Try again later.",
            ),
            GatewayError::McpUpstreamUnauthorized => (
                StatusCode::BAD_GATEWAY,
                "api_error",
                Some("mcp-upstream-unauthorized"),
                None,
                "The MCP server refused the upstream credential.",
            ),
            GatewayError::McpProtocolUnsupported => (
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                Some("mcp-protocol-unsupported"),
                None,
                "The MCP protocol version is not supported.",
            ),
            GatewayError::ModelScopeInvalid => (
                StatusCode::FORBIDDEN,
                "invalid_request_error",
                Some("model-scope-invalid"),
                None,
                "This key cannot call a model. Use an organization, team or project key.",
            ),
            GatewayError::ModelRegistryUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "api_error",
                Some("model-registry-unavailable"),
                None,
                "The model registry is temporarily unavailable. Try again later.",
            ),
            GatewayError::ModelNotConfigured { .. } => (
                StatusCode::NOT_FOUND,
                "invalid_request_error",
                Some("model-not-configured"),
                Some("model"),
                "The model is not configured for this caller.",
            ),
            GatewayError::ModelProtocolMismatch => (
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                Some("model-protocol-mismatch"),
                Some("model"),
                "The model does not support the protocol of this endpoint.",
            ),
            GatewayError::ModelApiUnsupported { supported } => (
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                Some("model-api-unsupported"),
                Some("model"),
                match supported {
                    ApiSupport::ChatCompletions => "The model does not support this endpoint. It supports only /v1/chat/completions.",
                    ApiSupport::Responses => "The model does not support this endpoint. It supports only /v1/responses.",
                    // A model that supports both routes is never refused.
                    ApiSupport::Both => "The model does not support this endpoint.",
                },
            ),
            GatewayError::ModelCredentialDisabled => (
                StatusCode::FORBIDDEN,
                "invalid_request_error",
                Some("model-credential-disabled"),
                None,
                "The vendor key of the model is disabled.",
            ),
            GatewayError::ModelCredentialUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "api_error",
                Some("model-credential-unavailable"),
                None,
                "The vendor key of the model is temporarily unavailable. Try again later.",
            ),
            GatewayError::CredentialTestNotFound => (
                StatusCode::NOT_FOUND,
                "invalid_request_error",
                Some("model-credential-test-not-found"),
                None,
                "The vendor key does not exist in this scope.",
            ),
            GatewayError::CredentialTestCallerUnsupported => (
                StatusCode::FORBIDDEN,
                "invalid_request_error",
                Some("model-credential-test-caller-unsupported"),
                None,
                "Only a signed-in person can test a vendor key. An API key cannot.",
            ),
            GatewayError::CredentialTestDpopUnsupported => (
                StatusCode::UNAUTHORIZED,
                "invalid_request_error",
                Some("model-credential-test-caller-unsupported"),
                None,
                "The vendor key test does not accept a DPoP-bound token. Use a Bearer token.",
            ),
            GatewayError::UsageDpopUnsupported => (
                StatusCode::UNAUTHORIZED,
                "invalid_request_error",
                Some("usage-dpop-unsupported"),
                None,
                "The usage reads do not accept a DPoP-bound token. Use a Bearer token.",
            ),
            GatewayError::UsageScopeOutsideKey => (
                StatusCode::FORBIDDEN,
                "invalid_request_error",
                Some("insufficient-permissions"),
                None,
                "The caller is not permitted to perform this action.",
            ),
            GatewayError::AgentNotFound => (
                StatusCode::NOT_FOUND,
                "invalid_request_error",
                Some("agent-not-found"),
                None,
                "The agent does not exist, or the caller cannot use it.",
            ),
            GatewayError::AgentRegistryUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "api_error",
                Some("agent-registry-unavailable"),
                None,
                "The agent registry is temporarily unavailable. Try again later.",
            ),
            GatewayError::AgentInputRefused => (StatusCode::BAD_REQUEST, "invalid_request_error", Some("agent-input-refused"), None, "The run input is not valid."),
            GatewayError::AgentCredentialUnavailable => (
                StatusCode::BAD_GATEWAY,
                "api_error",
                Some("agent-credential-unavailable"),
                None,
                "The credential of the agent is not available. Ask an administrator.",
            ),
            GatewayError::AgentCredentialRefused => (
                StatusCode::BAD_GATEWAY,
                "api_error",
                Some("agent-credential-refused"),
                None,
                "The agent refused the authentication of the gateway.",
            ),
            GatewayError::AgentUnavailable => (StatusCode::BAD_GATEWAY, "api_error", Some("agent-unavailable"), None, "The agent is unavailable. Try again later."),
        }
    }

    /// The caller-safe message. Static for every case except the budget refusal, which names the
    /// period and the reset instant (D8) — never a count and never the org id.
    pub(crate) fn message(self) -> String {
        match self {
            GatewayError::BudgetExhausted { resets_at_unix, period, .. } => match DateTime::<Utc>::from_timestamp(resets_at_unix, 0) {
                Some(instant) => format!(
                    "The organization token budget for {} is used up. It resets at {}.",
                    period.label_at_reset(resets_at_unix),
                    instant.to_rfc3339_opts(SecondsFormat::Secs, true)
                ),
                // An instant outside chrono's range is a corrupt record: name no period, no instant.
                None => self.parts().4.to_owned(),
            },
            GatewayError::DecisionRangeInvalid {
                refusal: RangeRefusal::SpanTooLong { max_days },
                ..
            } => format!("The range is longer than {max_days} days. Export at most {max_days} days at a time."),
            GatewayError::DecisionRangeInvalid {
                refusal: RangeRefusal::BeforeRetention { retention_days },
                ..
            } => format!("The range starts more than {retention_days} days ago. The decision stream keeps {retention_days} days."),
            GatewayError::DecisionExportTooLarge { max_events } => {
                format!("The range holds more than {max_events} decisions. Use a smaller range.")
            }
            GatewayError::ModelNotConfigured { model } => match model.name() {
                Some(name) => format!("The model {name} is not configured for this caller."),
                None => self.parts().4.to_owned(),
            },
            other => other.parts().4.to_owned(),
        }
    }

    /// Whether a client should retry (spec D4). `true` ONLY for transient dependency failures.
    /// The two internal cases are `Unknown` rather than `false`: the gateway cannot tell a
    /// transient fault from a bug, and a confident `false` there would be worse than the
    /// status-class guess this replaces.
    pub fn retryable(self) -> Retryable {
        match self {
            Self::IamUnavailable
            | Self::UpstreamUnavailable
            | Self::UpstreamTimeout
            | Self::RateLimited { .. }
            | Self::DecisionExportUnavailable
            | Self::McpRegistryUnavailable
            | Self::ModelRegistryUnavailable
            | Self::AgentRegistryUnavailable => Retryable::Yes,
            Self::Internal | Self::MissingScope | Self::ToolInterceptionMalformedResponse | Self::ModelCredentialUnavailable | Self::AgentCredentialUnavailable => Retryable::Unknown,
            // A timed-out `tools/call` may already have run the tool upstream, so a retry is not
            // known to be safe. The reason has one value for every cause and method, so the
            // client cannot use the gateway to scan ports (spec section 5.2.5).
            // The same two reasons hold for a run of an external agent (SMA-1040).
            Self::McpUpstreamUnavailable | Self::AgentUnavailable => Retryable::Unknown,
            Self::MissingBearer
            | Self::InvalidCredential
            | Self::InvalidDpopProof
            | Self::AuthzDenied
            | Self::BadRequestBody
            | Self::InvalidRequestSchema
            | Self::RequestTooLarge
            | Self::StreamingDisabled
            | Self::UpstreamRedirected
            | Self::UpstreamResponseTooLarge
            | Self::InvalidOrgHeader
            | Self::OrgRequired
            | Self::ResponsesStatefulNotSupported { .. }
            | Self::ToolResultUnreplaceable
            | Self::DecisionRangeInvalid { .. }
            | Self::DecisionExportDpopUnsupported
            | Self::DecisionExportKeyScope
            | Self::DecisionExportRootKey
            | Self::DecisionExportTooLarge { .. }
            | Self::BudgetExhausted { .. }
            | Self::McpServerNotFound
            | Self::McpUpstreamUnauthorized
            | Self::McpProtocolUnsupported
            | Self::ModelScopeInvalid
            | Self::ModelNotConfigured { .. }
            | Self::ModelProtocolMismatch
            | Self::ModelApiUnsupported { .. }
            | Self::ModelCredentialDisabled
            | Self::CredentialTestNotFound
            | Self::CredentialTestCallerUnsupported
            | Self::CredentialTestDpopUnsupported
            | Self::UsageDpopUnsupported
            | Self::UsageScopeOutsideKey
            | Self::AgentNotFound
            | Self::AgentInputRefused
            | Self::AgentCredentialRefused => Retryable::No,
        }
    }

    /// The bound HTTP status of this case (the first element of `parts`).
    #[must_use]
    pub fn status(self) -> StatusCode {
        self.parts().0
    }
}

impl IntoResponse for GatewayError {
    fn into_response(self) -> Response {
        self.into_response_with(self.message())
    }
}

impl GatewayError {
    /// The answer with a text that the case does not know. `message` goes to the client: the caller
    /// makes sure that it holds no secret and no text of an upstream.
    pub(crate) fn into_response_with(self, message: String) -> Response {
        let (status, r#type, code, param, _) = self.parts();
        let envelope = ErrorEnvelope {
            error: ErrorBody {
                message,
                r#type: r#type.to_owned(),
                param: param.map(str::to_owned),
                code: code.map(str::to_owned),
            },
        };
        let mut response = (status, Json(envelope)).into_response();
        response.extensions_mut().insert(RenderedError(self));
        let headers = response.headers_mut();
        headers.insert(RETRYABLE_HEADER, HeaderValue::from_static(self.retryable().as_wire()));
        match self {
            GatewayError::RateLimited { retry_after_secs } => {
                headers.insert(header::RETRY_AFTER, HeaderValue::from(retry_after_secs.max(1)));
                headers.insert(SHOULD_RETRY_HEADER, HeaderValue::from_static("true"));
            }
            GatewayError::BudgetExhausted { .. } | GatewayError::UpstreamResponseTooLarge => {
                headers.insert(SHOULD_RETRY_HEADER, HeaderValue::from_static("false"));
            }
            _ => {}
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    use crate::adapters::upstream::Provider;
    use crate::domain::limits::{BudgetPeriod, LimitRefusal, RefusalReason};

    /// 2026-11-01T00:00:00Z.
    const NOV_1: i64 = 1_793_491_200;

    async fn body_json(resp: Response) -> serde_json::Value {
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn a_rate_refusal_is_429_requests_with_retry_after() {
        let resp = GatewayError::RateLimited { retry_after_secs: 17 }.into_response();
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(resp.headers()["retry-after"], "17");
        assert_eq!(resp.headers()["paigasus-retryable"], "true");
        assert_eq!(resp.headers()["x-should-retry"], "true");
        let body = body_json(resp).await;
        assert_eq!(body["error"]["type"], "requests");
        assert_eq!(body["error"]["code"], "rate-limited");
        assert!(body["error"]["param"].is_null());
    }

    #[tokio::test]
    async fn retry_after_is_never_zero() {
        let resp = GatewayError::RateLimited { retry_after_secs: 0 }.into_response();
        assert_eq!(resp.headers()["retry-after"], "1");
    }

    #[tokio::test]
    async fn a_budget_refusal_is_429_insufficient_quota_and_not_retryable() {
        let resp = GatewayError::BudgetExhausted {
            resets_at_unix: NOV_1,
            period: BudgetPeriod::Monthly,
            retry_after_secs: 100,
        }
        .into_response();
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(resp.headers()["paigasus-retryable"], "false");
        assert_eq!(resp.headers()["x-should-retry"], "false");
        assert!(resp.headers().get("retry-after").is_none(), "a retry in seconds cannot succeed");
        let body = body_json(resp).await;
        assert_eq!(body["error"]["type"], "insufficient_quota");
        assert_eq!(body["error"]["code"], "budget-exhausted");
        assert_eq!(body["error"]["message"], "The organization token budget for 2026-10 is used up. It resets at 2026-11-01T00:00:00Z.");
    }

    #[tokio::test]
    async fn an_out_of_range_reset_instant_does_not_panic() {
        for resets_at_unix in [i64::MAX, i64::MIN] {
            let resp = GatewayError::BudgetExhausted {
                resets_at_unix,
                period: BudgetPeriod::Monthly,
                retry_after_secs: 100,
            }
            .into_response();
            assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(resp.headers()["paigasus-retryable"], "false");
            assert_eq!(resp.headers()["x-should-retry"], "false");
            let body = body_json(resp).await;
            assert_eq!(body["error"]["message"], "The organization token budget for this period is used up.");
        }
    }

    #[tokio::test]
    async fn the_budget_message_names_the_period_kind() {
        let weekly = body_json(
            GatewayError::BudgetExhausted {
                resets_at_unix: 1_791_158_400,
                period: BudgetPeriod::Weekly,
                retry_after_secs: 100,
            }
            .into_response(),
        )
        .await;
        assert_eq!(weekly["error"]["message"], "The organization token budget for 2026-W40 is used up. It resets at 2026-10-05T00:00:00Z.");
        let daily = body_json(
            GatewayError::BudgetExhausted {
                resets_at_unix: 1_790_985_600,
                period: BudgetPeriod::Daily,
                retry_after_secs: 100,
            }
            .into_response(),
        )
        .await;
        assert_eq!(daily["error"]["message"], "The organization token budget for 2026-10-02 is used up. It resets at 2026-10-03T00:00:00Z.");
    }

    #[test]
    fn a_limit_refusal_maps_one_to_one() {
        assert_eq!(
            GatewayError::from(LimitRefusal::RateLimited {
                retry_after_secs: 3,
                reason: RefusalReason::OrgRate
            }),
            GatewayError::RateLimited { retry_after_secs: 3 }
        );
        assert_eq!(
            GatewayError::from(LimitRefusal::BudgetExhausted {
                period: BudgetPeriod::Daily,
                resets_at_unix: NOV_1,
                retry_after_secs: 42
            }),
            GatewayError::BudgetExhausted {
                resets_at_unix: NOV_1,
                period: BudgetPeriod::Daily,
                retry_after_secs: 42
            }
        );
        assert_eq!(GatewayError::from(LimitRefusal::Unscoped), GatewayError::Internal, "D2/Q11: fail-closed as 500 internal");
    }

    #[tokio::test]
    async fn only_the_refusals_and_the_too_large_502_carry_x_should_retry() {
        use strum::IntoEnumIterator;
        for err in GatewayError::iter() {
            let has = err.into_response().headers().contains_key("x-should-retry");
            assert_eq!(
                has,
                matches!(err, GatewayError::RateLimited { .. } | GatewayError::BudgetExhausted { .. } | GatewayError::UpstreamResponseTooLarge),
                "{err:?}"
            );
        }
    }

    /// SMA-700 § 4.10: the envelope of a refused DPoP proof. `status()` is what the middleware
    /// reads to decide on the challenge.
    #[tokio::test]
    async fn an_invalid_dpop_proof_is_a_401_envelope() {
        let resp = GatewayError::InvalidDpopProof.into_response();
        assert_eq!(resp.headers()["paigasus-retryable"], "false");
        assert!(resp.headers().get("www-authenticate").is_none(), "IntoResponse adds no challenge; the middleware does");
        let body = body_json(resp).await;
        assert_eq!(body["error"]["type"], "invalid_request_error");
        assert_eq!(body["error"]["code"], "invalid-dpop-proof");
        assert_eq!(body["error"]["message"], "Invalid DPoP proof.");
        assert!(body["error"]["param"].is_null());
        assert_eq!(GatewayError::InvalidDpopProof.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(GatewayError::RateLimited { retry_after_secs: 1 }.status(), StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn each_case_maps_to_its_bound_status() {
        assert_eq!(GatewayError::MissingBearer.into_response().status(), StatusCode::UNAUTHORIZED);
        assert_eq!(GatewayError::InvalidCredential.into_response().status(), StatusCode::UNAUTHORIZED);
        assert_eq!(GatewayError::InvalidDpopProof.into_response().status(), StatusCode::UNAUTHORIZED);
        assert_eq!(GatewayError::AuthzDenied.into_response().status(), StatusCode::FORBIDDEN);
        assert_eq!(GatewayError::MissingScope.into_response().status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(GatewayError::IamUnavailable.into_response().status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(GatewayError::Internal.into_response().status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(GatewayError::BadRequestBody.into_response().status(), StatusCode::BAD_REQUEST);
        assert_eq!(GatewayError::InvalidRequestSchema.into_response().status(), StatusCode::BAD_REQUEST);
        assert_eq!(GatewayError::RequestTooLarge.into_response().status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(GatewayError::UpstreamUnavailable.into_response().status(), StatusCode::BAD_GATEWAY);
        assert_eq!(GatewayError::UpstreamTimeout.into_response().status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(GatewayError::StreamingDisabled.into_response().status(), StatusCode::BAD_REQUEST);
        assert_eq!(GatewayError::InvalidOrgHeader.into_response().status(), StatusCode::BAD_REQUEST);
        assert_eq!(GatewayError::OrgRequired.into_response().status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            GatewayError::ResponsesStatefulNotSupported { param: "previous_response_id" }.into_response().status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(GatewayError::RateLimited { retry_after_secs: 1 }.into_response().status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            GatewayError::BudgetExhausted {
                resets_at_unix: 0,
                period: BudgetPeriod::Monthly,
                retry_after_secs: 1
            }
            .into_response()
            .status(),
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[tokio::test]
    async fn openai_error_maps_timeout_to_504_and_the_rest_to_502() {
        // A real `reqwest::Error` has no public constructor; wrap a genuine one (fresh per variant,
        // since `reqwest::Error` is not `Clone`) and assert the mapping. The request-time
        // classification INTO these variants is G6's concern.
        assert_eq!(
            GatewayError::from(UpstreamError::Timeout {
                provider: Provider::OpenAi,
                source: dead_port_error().await
            }),
            GatewayError::UpstreamTimeout
        );
        assert_eq!(
            GatewayError::from(UpstreamError::Connect {
                provider: Provider::OpenAi,
                source: dead_port_error().await
            }),
            GatewayError::UpstreamUnavailable
        );
        assert_eq!(
            GatewayError::from(UpstreamError::Transport {
                provider: Provider::OpenAi,
                source: dead_port_error().await
            }),
            GatewayError::UpstreamUnavailable
        );
        assert_eq!(
            GatewayError::from(UpstreamError::Build {
                provider: Provider::OpenAi,
                source: dead_port_error().await
            }),
            GatewayError::UpstreamUnavailable
        );
        assert_eq!(
            GatewayError::from(UpstreamError::CaBundle {
                provider: Provider::OpenAi,
                path: "/x".to_string(),
                source: "boom".into()
            }),
            GatewayError::UpstreamUnavailable
        );
        assert_eq!(
            GatewayError::from(UpstreamError::BodyTooLarge {
                provider: Provider::OpenAi,
                status: StatusCode::OK,
                head: Box::default(),
                read: 0,
                limit: 1
            }),
            GatewayError::UpstreamResponseTooLarge
        );
    }

    #[tokio::test]
    async fn a_redirect_maps_to_502_and_is_not_retryable() {
        assert_eq!(
            GatewayError::from(UpstreamError::Redirect {
                provider: Provider::Anthropic,
                status: StatusCode::TEMPORARY_REDIRECT
            }),
            GatewayError::UpstreamRedirected
        );
        let resp = GatewayError::UpstreamRedirected.into_response();
        assert_eq!(resp.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(resp.headers()["paigasus-retryable"], "false");
        assert_eq!(body_json(resp).await["error"]["code"], "upstream-unavailable");
    }

    /// Produce a genuine `reqwest::Error` (no public constructor) by dialing an unroutable port.
    async fn dead_port_error() -> reqwest::Error {
        reqwest::Client::new()
            .get("http://127.0.0.1:1")
            .timeout(std::time::Duration::from_millis(50))
            .send()
            .await
            .expect_err("connection to a dead port fails")
    }

    #[tokio::test]
    async fn body_is_the_openai_envelope_shape() {
        let body = body_json(GatewayError::InvalidCredential.into_response()).await;
        // Exact OpenAI shape: a single `error` object with message/type/param/code.
        let err = body.get("error").expect("envelope has a top-level `error` object");
        assert!(err.get("message").and_then(|m| m.as_str()).is_some_and(|m| !m.is_empty()));
        assert_eq!(err["type"], "invalid_request_error");
        assert_eq!(err["code"], "invalid-api-key");
        assert!(
            err["param"].is_null(),
            "InvalidCredential names nothing at fault, so param is null (StreamingDisabled, InvalidOrgHeader and OrgRequired set it)"
        );
    }

    /// SMA-504 rename 16: `Internal` emitted a NULL code, so a client could not distinguish it
    /// from any other `api_error`. It now emits the registry's `internal`.
    #[tokio::test]
    async fn internal_case_serializes_the_canonical_internal_code() {
        let body = body_json(GatewayError::Internal.into_response()).await;
        assert_eq!(body["error"]["type"], "api_error");
        assert_eq!(body["error"]["code"], "internal");
    }

    #[tokio::test]
    async fn error_message_never_echoes_internal_detail() {
        // Belt-and-braces: the static messages are caller-safe (no token/IAM text). Assert the
        // generic 500s do not reveal which internal path failed.
        for err in [GatewayError::MissingScope, GatewayError::Internal] {
            let body = body_json(err.into_response()).await;
            assert_eq!(body["error"]["message"], "Internal error.");
        }
    }

    /// AC 6: every code `GatewayError` can emit is declared in the canonical registry.
    /// Enumerated via `strum::EnumIter` off the type itself, so a variant added later is
    /// included automatically — there is no second list that can be left un-extended.
    #[test]
    fn every_gateway_code_is_declared_in_the_canonical_registry() {
        use paigasus_proto::paigasus::common::v1::ErrorReason;
        use strum::IntoEnumIterator;

        for err in GatewayError::iter() {
            let (_, _, code, _, _) = err.parts();
            let code = code.expect("SMA-504: the Internal case no longer emits a null code");
            assert!(ErrorReason::from_wire_reason(code).is_some(), "GatewayError::{err:?} emits {code:?}, absent from common/v1/error.proto");
        }
    }

    /// SMA-759: an over-cap upstream body is a 502 that tells the client not to retry.
    #[tokio::test]
    async fn upstream_response_too_large_is_a_502_that_says_do_not_retry() {
        use paigasus_observability::Retryable;

        let resp = GatewayError::UpstreamResponseTooLarge.into_response();
        assert_eq!(resp.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(resp.headers()["x-should-retry"], "false");
        assert_eq!(resp.headers()["paigasus-retryable"], Retryable::No.as_wire());
        let body = body_json(resp).await;
        assert_eq!(body["error"]["code"], "upstream-response-too-large");
        assert_eq!(body["error"]["type"], "api_error");
    }

    /// D4's table, asserted exhaustively so a new variant must state its retryability.
    #[test]
    fn retryability_matches_the_documented_table() {
        use paigasus_observability::Retryable;
        use strum::IntoEnumIterator;

        for err in GatewayError::iter() {
            let want = match err {
                GatewayError::IamUnavailable
                | GatewayError::UpstreamUnavailable
                | GatewayError::UpstreamTimeout
                | GatewayError::RateLimited { .. }
                | GatewayError::DecisionExportUnavailable
                | GatewayError::McpRegistryUnavailable
                | GatewayError::ModelRegistryUnavailable
                | GatewayError::AgentRegistryUnavailable => Retryable::Yes,
                GatewayError::Internal
                | GatewayError::MissingScope
                | GatewayError::ToolInterceptionMalformedResponse
                | GatewayError::McpUpstreamUnavailable
                | GatewayError::AgentUnavailable
                | GatewayError::AgentCredentialUnavailable
                | GatewayError::ModelCredentialUnavailable => Retryable::Unknown,
                GatewayError::BudgetExhausted { .. } | GatewayError::UpstreamResponseTooLarge | GatewayError::ModelApiUnsupported { .. } => Retryable::No,
                _ => Retryable::No,
            };
            assert_eq!(err.retryable(), want, "{err:?}");
        }
    }

    #[tokio::test]
    async fn credential_test_errors_map_to_their_status_and_reason() {
        use paigasus_proto::paigasus::common::v1::ErrorReason;

        for (err, status, reason) in [
            (GatewayError::CredentialTestNotFound, 404, ErrorReason::ModelCredentialTestNotFound),
            (GatewayError::CredentialTestCallerUnsupported, 403, ErrorReason::ModelCredentialTestCallerUnsupported),
            (GatewayError::CredentialTestDpopUnsupported, 401, ErrorReason::ModelCredentialTestCallerUnsupported),
            (GatewayError::AgentNotFound, 404, ErrorReason::AgentNotFound),
            (GatewayError::AgentRegistryUnavailable, 503, ErrorReason::AgentRegistryUnavailable),
            (GatewayError::AgentInputRefused, 400, ErrorReason::AgentInputRefused),
            (GatewayError::AgentCredentialUnavailable, 502, ErrorReason::AgentCredentialUnavailable),
            (GatewayError::AgentCredentialRefused, 502, ErrorReason::AgentCredentialRefused),
            (GatewayError::AgentUnavailable, 502, ErrorReason::AgentUnavailable),
        ] {
            let resp = err.into_response();
            assert_eq!(resp.status().as_u16(), status, "{err:?}");
            let retryable = match err {
                GatewayError::AgentRegistryUnavailable => "true",
                GatewayError::AgentUnavailable | GatewayError::AgentCredentialUnavailable => "unknown",
                _ => "false",
            };
            assert_eq!(resp.headers()["paigasus-retryable"], retryable, "{err:?}");
            let body = body_json(resp).await;
            assert_eq!(ErrorReason::from_wire_reason(body["error"]["code"].as_str().expect("a code")), Some(reason), "{err:?}");
        }
    }

    /// SMA-1045 spec section 7.4: the texts of the two 502 answers for the credential of an external
    /// agent. The second text is also correct for an agent with no credential. The status, the code and
    /// the retry header are in the table above.
    #[tokio::test]
    async fn the_agent_credential_errors_have_their_envelope() {
        for (err, message) in [
            (GatewayError::AgentCredentialUnavailable, "The credential of the agent is not available. Ask an administrator."),
            (GatewayError::AgentCredentialRefused, "The agent refused the authentication of the gateway."),
        ] {
            let body = body_json(err.into_response()).await;
            assert_eq!(body["error"]["type"], "api_error", "{err:?}");
            assert_eq!(body["error"]["message"], message, "{err:?}");
            assert!(body["error"]["param"].is_null(), "{err:?}");
        }
    }

    #[tokio::test]
    async fn mcp_errors_map_to_their_status_and_reason() {
        use paigasus_proto::paigasus::common::v1::ErrorReason;

        for (err, status, reason) in [
            (GatewayError::McpServerNotFound, 404, ErrorReason::McpServerNotFound),
            (GatewayError::McpRegistryUnavailable, 503, ErrorReason::McpRegistryUnavailable),
            (GatewayError::McpUpstreamUnavailable, 502, ErrorReason::McpUpstreamUnavailable),
            (GatewayError::McpUpstreamUnauthorized, 502, ErrorReason::McpUpstreamUnauthorized),
            (GatewayError::McpProtocolUnsupported, 400, ErrorReason::McpProtocolUnsupported),
        ] {
            let resp = err.into_response();
            assert_eq!(resp.status().as_u16(), status, "{err:?}");
            let body = body_json(resp).await;
            let code = body["error"]["code"].as_str().unwrap();
            assert_eq!(ErrorReason::from_wire_reason(code), Some(reason), "{err:?} emits {code:?}");
        }
        assert_eq!(GatewayError::McpRegistryUnavailable.retryable(), paigasus_observability::Retryable::Yes);
        assert_eq!(GatewayError::McpUpstreamUnavailable.retryable(), paigasus_observability::Retryable::Unknown);
        assert_eq!(GatewayError::McpServerNotFound.retryable(), paigasus_observability::Retryable::No);
    }

    #[tokio::test]
    async fn model_errors_map_to_their_status_and_reason() {
        use paigasus_proto::paigasus::common::v1::ErrorReason;

        for (err, status, reason) in [
            (GatewayError::ModelScopeInvalid, 403, ErrorReason::ModelScopeInvalid),
            (GatewayError::ModelRegistryUnavailable, 503, ErrorReason::ModelRegistryUnavailable),
            (GatewayError::ModelNotConfigured { model: ModelLabel::new("fast") }, 404, ErrorReason::ModelNotConfigured),
            (GatewayError::ModelProtocolMismatch, 400, ErrorReason::ModelProtocolMismatch),
            (GatewayError::ModelCredentialDisabled, 403, ErrorReason::ModelCredentialDisabled),
            (GatewayError::ModelCredentialUnavailable, 503, ErrorReason::ModelCredentialUnavailable),
        ] {
            let resp = err.into_response();
            assert_eq!(resp.status().as_u16(), status, "{err:?}");
            let body = body_json(resp).await;
            let code = body["error"]["code"].as_str().unwrap();
            assert_eq!(ErrorReason::from_wire_reason(code), Some(reason), "{err:?} emits {code:?}");
        }
        assert_eq!(GatewayError::ModelRegistryUnavailable.retryable(), paigasus_observability::Retryable::Yes);
        assert_eq!(GatewayError::ModelCredentialUnavailable.retryable(), paigasus_observability::Retryable::Unknown);
        assert_eq!(GatewayError::ModelScopeInvalid.retryable(), paigasus_observability::Retryable::No);

        // SMA-1029: the message names the route that the model supports.
        for (supported, route) in [(ApiSupport::ChatCompletions, "/v1/chat/completions"), (ApiSupport::Responses, "/v1/responses")] {
            let err = GatewayError::ModelApiUnsupported { supported };
            assert_eq!(err.retryable(), paigasus_observability::Retryable::No);
            let resp = err.into_response();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            let body = body_json(resp).await;
            let code = body["error"]["code"].as_str().unwrap();
            assert_eq!(ErrorReason::from_wire_reason(code), Some(ErrorReason::ModelApiUnsupported), "{err:?} emits {code:?}");
            assert_eq!(body["error"]["type"], "invalid_request_error");
            assert_eq!(body["error"]["param"], "model");
            assert_eq!(body["error"]["message"], format!("The model does not support this endpoint. It supports only {route}."));
        }
    }

    #[tokio::test]
    async fn model_not_configured_names_the_model_and_only_a_valid_name() {
        let named = GatewayError::ModelNotConfigured {
            model: ModelLabel::new("claude-sonnet-4-5"),
        };
        assert_eq!(named.message(), "The model claude-sonnet-4-5 is not configured for this caller.");
        // A text that no model can have is not repeated.
        for bad in ["", "has space", "\"quoted\"", &"a".repeat(129)] {
            let err = GatewayError::ModelNotConfigured { model: ModelLabel::new(bad) };
            assert_eq!(err.message(), "The model is not configured for this caller.", "{bad:?}");
        }
        let longest = "a".repeat(64);
        assert_eq!(ModelLabel::new(&longest).name(), Some(longest.clone()));
        // A valid name that is longer than the label gets the general message.
        assert_eq!(ModelLabel::new(&"a".repeat(65)).name(), None);
        // Every symbol of the alphabet survives the packing.
        for all in ["ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz", "z0123456789._:/@-"] {
            assert_eq!(ModelLabel::new(all).name().as_deref(), Some(all));
        }
        assert_eq!(ModelLabel::new("org/gpt-4o@2024:mini_v1.5").name().as_deref(), Some("org/gpt-4o@2024:mini_v1.5"));
        assert!(std::mem::size_of::<GatewayError>() <= 64, "{}", std::mem::size_of::<GatewayError>());
        let body = body_json(named.into_response()).await;
        assert_eq!(body["error"]["param"], "model");
    }

    #[tokio::test]
    async fn the_export_errors_have_their_status_code_and_param() {
        use paigasus_proto::paigasus::common::v1::ErrorReason;

        let span = GatewayError::DecisionRangeInvalid {
            refusal: RangeRefusal::SpanTooLong { max_days: 30 },
            param: "until",
        };
        for (err, status, reason) in [
            (span, 400, ErrorReason::DecisionRangeInvalid),
            (GatewayError::DecisionExportDpopUnsupported, 401, ErrorReason::DecisionExportDpopUnsupported),
            (GatewayError::DecisionExportKeyScope, 403, ErrorReason::DecisionExportKeyScope),
            (GatewayError::DecisionExportRootKey, 400, ErrorReason::DecisionExportKeyScope),
            (GatewayError::DecisionExportTooLarge { max_events: 100_000 }, 413, ErrorReason::DecisionExportTooLarge),
            (GatewayError::DecisionExportUnavailable, 503, ErrorReason::DecisionExportUnavailable),
        ] {
            let resp = err.into_response();
            assert_eq!(resp.status().as_u16(), status, "{err:?}");
            let body = body_json(resp).await;
            let code = body["error"]["code"].as_str().unwrap();
            assert_eq!(ErrorReason::from_wire_reason(code), Some(reason), "{err:?} emits {code:?}");
        }
        let body = body_json(span.into_response()).await;
        assert_eq!(body["error"]["param"], "until");
        assert_eq!(body["error"]["message"], "The range is longer than 30 days. Export at most 30 days at a time.");
        assert!(crate::adapters::http::auth::dpop_challenge(true, crate::adapters::http::auth::SchemeUsed::Dpop, &GatewayError::DecisionExportDpopUnsupported).is_none());
        assert!(crate::adapters::http::auth::dpop_challenge(true, crate::adapters::http::auth::SchemeUsed::Dpop, &GatewayError::CredentialTestDpopUnsupported).is_none());
    }

    #[test]
    fn the_export_limit_messages_name_the_limit_and_no_query_value() {
        let msg = |refusal| GatewayError::DecisionRangeInvalid { refusal, param: "since" }.message();
        assert_eq!(
            msg(RangeRefusal::BeforeRetention { retention_days: 30 }),
            "The range starts more than 30 days ago. The decision stream keeps 30 days."
        );
        assert_eq!(msg(RangeRefusal::SinceNotBeforeUntil), "since must be before until.");
        assert_eq!(msg(RangeRefusal::SinceInFuture), "since is in the future.");
        assert_eq!(
            GatewayError::DecisionExportTooLarge { max_events: 100_000 }.message(),
            "The range holds more than 100000 decisions. Use a smaller range."
        );
    }

    /// SMA-769: the stateful refusal names the refused field in `param`, and the message and
    /// type are fixed. Not retryable: the same request is refused again.
    #[tokio::test]
    async fn the_stateful_refusal_names_its_field() {
        use paigasus_observability::Retryable;

        let err = GatewayError::ResponsesStatefulNotSupported { param: "previous_response_id" };
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
        assert_eq!(err.retryable(), Retryable::No);
        let resp = err.into_response();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(resp.headers()["paigasus-retryable"], "false");
        let body = body_json(resp).await;
        assert_eq!(body["error"]["type"], "invalid_request_error");
        assert_eq!(body["error"]["code"], "responses-stateful-not-supported");
        assert_eq!(body["error"]["param"], "previous_response_id");
        assert_eq!(body["error"]["message"], "Stateful Responses API requests are not supported by this gateway.");
    }

    /// SMA-776: the computer refusal names `input`, and its message names no tool and no content.
    #[tokio::test]
    async fn the_unreplaceable_result_refusal_names_the_input() {
        use paigasus_observability::Retryable;

        use crate::application::tool_policy::Refusal;
        assert_eq!(GatewayError::from(Refusal::UnreadableTurn), GatewayError::BadRequestBody);
        assert_eq!(GatewayError::from(Refusal::UnknownToolChoice), GatewayError::BadRequestBody);
        let err = GatewayError::from(Refusal::UnreplaceableResult);
        assert_eq!(err, GatewayError::ToolResultUnreplaceable);
        assert_eq!(err.retryable(), Retryable::No);
        let resp = err.into_response();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(resp.headers()["paigasus-retryable"], "false");
        let body = body_json(resp).await;
        assert_eq!(body["error"]["type"], "invalid_request_error");
        assert_eq!(body["error"]["code"], "tool-result-unreplaceable");
        assert_eq!(body["error"]["param"], "input");
        assert_eq!(
            body["error"]["message"],
            "A blocked computer_call_output cannot be replaced. Remove the computer call and its output from the input."
        );
    }

    #[tokio::test]
    async fn every_error_response_carries_a_retryable_header() {
        assert_eq!(GatewayError::IamUnavailable.into_response().headers()["paigasus-retryable"], "true");
        assert_eq!(GatewayError::InvalidCredential.into_response().headers()["paigasus-retryable"], "false");
        assert_eq!(GatewayError::Internal.into_response().headers()["paigasus-retryable"], "unknown");
    }

    /// AC 3: the OpenAI envelope's key set is EXACTLY message/type/param/code. SDKs branch on
    /// `type`, so this shape is a binding external contract — the ids ride in headers precisely
    /// so this assertion keeps holding.
    #[tokio::test]
    async fn the_openai_error_object_key_set_is_unchanged() {
        let body = body_json(GatewayError::InvalidCredential.into_response()).await;
        let keys: std::collections::BTreeSet<&str> = body["error"].as_object().expect("an object").keys().map(String::as_str).collect();
        assert_eq!(keys, ["code", "message", "param", "type"].into_iter().collect::<std::collections::BTreeSet<_>>());
    }

    /// SMA-588: a schema mismatch is its own code, reconverging `invalid-request-body` on "malformed
    /// or unreadable" across both services. The STATUS stays 400 (spec decision 5): the OpenAI SDKs
    /// map status to an exception class, so 422 would move every affected body out of a caller's
    /// `BadRequestError` handler, and OpenAI's own API answers 400 here.
    #[test]
    fn a_schema_mismatch_has_its_own_code_on_an_unchanged_status() {
        let resp = GatewayError::InvalidRequestSchema.into_response();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(GatewayError::InvalidRequestSchema.retryable(), Retryable::No);
    }

    /// SMA-635 spec §4.5: both org codes name the HEADER in `param` — a deviation from OpenAI,
    /// which uses `param` for a body field. The resolution errors map one to one.
    #[tokio::test]
    async fn the_org_codes_name_the_header_in_param() {
        for (err, code) in [(GatewayError::InvalidOrgHeader, "invalid-org-header"), (GatewayError::OrgRequired, "org-required")] {
            let body = body_json(err.into_response()).await;
            assert_eq!(body["error"]["code"], code);
            assert_eq!(body["error"]["param"], "paigasus-org");
            assert_eq!(body["error"]["type"], "invalid_request_error");
            assert_eq!(err.retryable(), Retryable::No);
        }
        assert_eq!(GatewayError::from(crate::domain::OrgResolutionError::InvalidOrgHeader), GatewayError::InvalidOrgHeader);
        assert_eq!(GatewayError::from(crate::domain::OrgResolutionError::OrgRequired), GatewayError::OrgRequired);
    }

    /// SMA-635 spec §4.1: the code stays `invalid-api-key` (a compatibility contract), and the
    /// message no longer says "API key", because a user bearer is rejected with it too.
    #[tokio::test]
    async fn the_invalid_credential_message_names_a_credential() {
        let body = body_json(GatewayError::InvalidCredential.into_response()).await;
        assert_eq!(body["error"]["code"], "invalid-api-key");
        assert_eq!(body["error"]["message"], "Invalid credential.");
    }
}
