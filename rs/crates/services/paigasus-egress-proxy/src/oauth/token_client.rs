// SPDX-License-Identifier: Apache-2.0

//! The token endpoint client of one credential (spec §8.7). It uses the checked connector of the
//! upstream path (decision D2), so the token host gets the address checks of spec §8.3 with the
//! credential's own private ranges and extra CA. It follows no redirect and uses no proxy.
//!
//! No error text, `Debug` output or log line holds a token, a secret or a response body.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use http::uri::Scheme;
use http::{HeaderValue, Request, StatusCode, Uri};
use http_body_util::{BodyExt as _, Full, LengthLimitError, Limited};
use paigasus_egress_core::{Binding, ClientAuth, CredentialKind, CredentialSecret, DEFAULT_TOKEN_LIFETIME_SECS, check_dns_name};
use serde::Deserialize;
use zeroize::Zeroizing;

use crate::forward::UPSTREAM_ALPN;
use crate::net::{AddressPolicy, Resolver};
use crate::upstream::{CheckedConnector, ConnectError, UpstreamClient, build_client, client_tls, connect_error};

/// The total time of one token call: connect, request and the whole answer.
pub const TOKEN_CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest token answer that is read.
pub const MAX_TOKEN_BODY: usize = 64 * 1024;
/// The shortest access token that is used (decision D7).
pub const MIN_ACCESS_TOKEN_LEN: usize = 16;
/// The longest token life that is believed.
pub const MAX_TOKEN_LIFETIME: Duration = Duration::from_secs(24 * 3600);

/// Why a token call failed. [`TokenError::code`] is the fixed `last_error` text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    /// The endpoint refused the grant (`invalid_grant`): the credential needs a new grant.
    #[error("the token endpoint refused the grant")]
    InvalidGrant,
    /// Another non-success status.
    #[error("the token endpoint answered with an error status")]
    Status,
    /// The answer, or the token URL of the seal, is not valid.
    #[error("the token response is not valid")]
    Invalid,
    #[error("the token endpoint cannot be reached")]
    Unreachable,
    /// No resolved address of the token host passed the address policy.
    #[error("no address of the token endpoint is allowed")]
    AddressDenied,
    #[error("the token call timed out")]
    Timeout,
    /// The answer has a `token_type` other than `bearer` (decision D7).
    #[error("the token type is not supported")]
    UnsupportedTokenType,
}

impl TokenError {
    /// The fixed code that `credential_token.last_error` stores.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidGrant => "invalid_grant",
            Self::Status => "token_endpoint_status",
            Self::Invalid => "token_response_invalid",
            Self::Unreachable => "token_endpoint_unreachable",
            Self::AddressDenied => "address_denied",
            Self::Timeout => "timeout",
            Self::UnsupportedTokenType => "unsupported_token_type",
        }
    }
}

/// A good token answer.
pub struct TokenResponse {
    pub access_token: Zeroizing<Vec<u8>>,
    pub lifetime: Duration,
    /// A new refresh token, when the endpoint rotated it.
    pub refresh_token: Option<Zeroizing<Vec<u8>>>,
}

impl fmt::Debug for TokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenResponse")
            .field("access_token", &"[REDACTED]")
            .field("lifetime", &self.lifetime)
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

/// A failed token call. When the endpoint accepted the grant and rotated the refresh token,
/// but the sidecar refuses the access token (decision D7), `rotated` holds the new refresh
/// token: the old one may be spent, so the caller stores it anyway.
pub struct TokenFailure {
    pub error: TokenError,
    pub rotated: Option<Zeroizing<Vec<u8>>>,
}

impl From<TokenError> for TokenFailure {
    fn from(error: TokenError) -> TokenFailure {
        TokenFailure { error, rotated: None }
    }
}

impl fmt::Debug for TokenFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenFailure")
            .field("error", &self.error)
            .field("rotated", &self.rotated.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

/// The client of one credential's token endpoint.
pub struct TokenClient {
    client: UpstreamClient,
    token_url: Uri,
}

impl TokenClient {
    /// The client for the token URL of `kind`, with the private ranges (already intersected
    /// with the operator limit) and the extra CA of `binding`.
    pub fn new(kind: &CredentialKind, binding: &Binding, resolver: Arc<dyn Resolver>, addresses: Arc<dyn AddressPolicy>) -> Result<TokenClient, TokenError> {
        let url = match kind {
            CredentialKind::OAuthRefresh { token_url, .. } | CredentialKind::OAuthClientCredentials { token_url, .. } => token_url,
            _ => return Err(TokenError::Invalid),
        };
        let token_url = token_uri(url)?;
        let tls = client_tls(binding.upstream_ca_pem.as_deref(), &UPSTREAM_ALPN).map_err(|_| TokenError::Invalid)?;
        let connector = CheckedConnector::new(resolver, addresses, binding.allow_private_cidrs.clone().into(), tls);
        Ok(TokenClient {
            client: build_client(connector),
            token_url,
        })
    }

    /// One token call with the grant of `kind` and the secrets of `secret`, under a total
    /// timeout of 10 s.
    pub async fn request(&self, kind: &CredentialKind, secret: &CredentialSecret) -> Result<TokenResponse, TokenFailure> {
        let (auth, form) = token_form(kind, secret)?;
        let mut builder = Request::post(self.token_url.clone())
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(ACCEPT, "application/json");
        if let Some(auth) = auth {
            builder = builder.header(AUTHORIZATION, auth);
        }
        let body = Full::new(Bytes::copy_from_slice(form.as_bytes())).map_err(|never| match never {}).boxed_unsync();
        let request = builder.body(body).map_err(|_| TokenError::Invalid)?;
        let call = async {
            let response = self.client.request(request).await.map_err(|e| match connect_error(&e) {
                Some(ConnectError::AddressDenied) => TokenError::AddressDenied,
                Some(ConnectError::Timeout) => TokenError::Timeout,
                Some(ConnectError::InvalidUri) => TokenError::Invalid,
                _ => TokenError::Unreachable,
            })?;
            let status = response.status();
            let body = Limited::new(response.into_body(), MAX_TOKEN_BODY).collect().await.map_err(|e| {
                if e.downcast_ref::<LengthLimitError>().is_some() {
                    TokenError::Invalid
                } else {
                    TokenError::Unreachable
                }
            })?;
            parse_token_response(status, &body.to_bytes())
        };
        tokio::time::timeout(TOKEN_CALL_TIMEOUT, call).await.map_err(|_| TokenError::Timeout)?
    }
}

/// The token URL of a seal: `https`, no userinfo, a DNS name (no IP literal), a port other than
/// 0. The worker can seal any plaintext, so the checks of the API run again here. The host is
/// lower-cased.
fn token_uri(url: &str) -> Result<Uri, TokenError> {
    let uri: Uri = url.parse().map_err(|_| TokenError::Invalid)?;
    if uri.scheme() != Some(&Scheme::HTTPS) {
        return Err(TokenError::Invalid);
    }
    let authority = uri.authority().ok_or(TokenError::Invalid)?;
    if authority.as_str().contains('@') {
        return Err(TokenError::Invalid);
    }
    let host = authority.host().to_ascii_lowercase();
    check_dns_name(&host).map_err(|_| TokenError::Invalid)?;
    let tail = &authority.as_str()[authority.host().len()..];
    let port = match tail.strip_prefix(':') {
        None if tail.is_empty() => String::new(),
        Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|p| p != 0) => format!(":{p}"),
        _ => return Err(TokenError::Invalid),
    };
    let path = uri.path_and_query().map_or("/", |pq| pq.as_str());
    format!("https://{host}{port}{path}").parse().map_err(|_| TokenError::Invalid)
}

/// Append `name=value` (`application/x-www-form-urlencoded`) to `out`.
fn push(out: &mut Zeroizing<String>, name: &str, value: &[u8]) {
    if !out.is_empty() {
        out.push('&');
    }
    out.push_str(name);
    out.push('=');
    for piece in form_urlencoded::byte_serialize(value) {
        out.push_str(piece);
    }
}

/// The form-encoding of `value`, for the `client_secret_basic` pair (RFC 6749 §2.3.1).
fn url_encoded(value: &[u8]) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(value.len() * 3));
    for piece in form_urlencoded::byte_serialize(value) {
        out.push_str(piece);
    }
    out
}

/// The client authentication header (if any) and the form of a token call. The client secret is
/// `secret.client_secret` for `OAuthRefresh` and `secret.value` for `OAuthClientCredentials`
/// (PR 1 ruling).
fn token_form(kind: &CredentialKind, secret: &CredentialSecret) -> Result<(Option<HeaderValue>, Zeroizing<String>), TokenError> {
    let mut form = Zeroizing::new(String::with_capacity(512));
    let (client_id, scopes, client_auth, client_secret): (&str, &[String], ClientAuth, Option<&[u8]>) = match kind {
        CredentialKind::OAuthRefresh { client_id, scopes, client_auth, .. } => {
            push(&mut form, "grant_type", b"refresh_token");
            push(&mut form, "refresh_token", &secret.value);
            (client_id, scopes, *client_auth, secret.client_secret.as_deref().map(Vec::as_slice))
        }
        CredentialKind::OAuthClientCredentials {
            client_id,
            scopes,
            audience,
            client_auth,
            ..
        } => {
            push(&mut form, "grant_type", b"client_credentials");
            if let Some(audience) = audience {
                push(&mut form, "audience", audience.as_bytes());
            }
            (client_id, scopes, *client_auth, Some(secret.value.as_slice()))
        }
        _ => return Err(TokenError::Invalid),
    };
    if !scopes.is_empty() {
        push(&mut form, "scope", scopes.join(" ").as_bytes());
    }
    let auth = match (client_secret, client_auth) {
        // A public client: its id in the form, no authentication.
        (None, _) => {
            push(&mut form, "client_id", client_id.as_bytes());
            None
        }
        (Some(client_secret), ClientAuth::ClientSecretPost) => {
            push(&mut form, "client_id", client_id.as_bytes());
            push(&mut form, "client_secret", client_secret);
            None
        }
        (Some(client_secret), ClientAuth::ClientSecretBasic) => {
            let mut pair = url_encoded(client_id.as_bytes());
            pair.push(':');
            pair.push_str(&url_encoded(client_secret));
            let mut value = Zeroizing::new(String::from("Basic "));
            value.push_str(&STANDARD.encode(pair.as_bytes()));
            let mut value = HeaderValue::from_str(&value).map_err(|_| TokenError::Invalid)?;
            value.set_sensitive(true);
            Some(value)
        }
    };
    Ok((auth, form))
}

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ExpiresIn {
    Number(u64),
    Text(String),
}

/// Only the refresh token of an answer. It is read before the access token is decoded, so a
/// bad access token still leaves the rotation.
#[derive(Deserialize)]
struct RotationOnly {
    #[serde(default)]
    refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct RawToken {
    access_token: String,
    #[serde(default)]
    token_type: Option<String>,
    #[serde(default)]
    expires_in: Option<ExpiresIn>,
    #[serde(default)]
    refresh_token: Option<String>,
}

/// The token answer of `status` and `body` (spec §8.7, decision D7). A refused access token
/// still gives back the rotated refresh token of the answer ([`TokenFailure`]).
fn parse_token_response(status: StatusCode, body: &[u8]) -> Result<TokenResponse, TokenFailure> {
    if !status.is_success() {
        if status.is_client_error() && serde_json::from_slice::<ErrorBody>(body).is_ok_and(|e| e.error == "invalid_grant") {
            return Err(TokenError::InvalidGrant.into());
        }
        return Err(TokenError::Status.into());
    }
    let rotated = |refresh_token: Option<String>| refresh_token.filter(|t| !t.is_empty()).map(|t| Zeroizing::new(t.into_bytes()));
    let Ok(raw) = serde_json::from_slice::<RawToken>(body) else {
        // The access token does not decode (a number, a missing field): the refresh token of the
        // answer may still be a rotation, and the old one may be spent.
        let refresh_token = serde_json::from_slice::<RotationOnly>(body).ok().and_then(|r| rotated(r.refresh_token));
        return Err(TokenFailure {
            error: TokenError::Invalid,
            rotated: refresh_token,
        });
    };
    let refresh_token = rotated(raw.refresh_token);
    match check_access(Zeroizing::new(raw.access_token.into_bytes()), raw.token_type.as_deref(), raw.expires_in) {
        Ok((access_token, lifetime)) => Ok(TokenResponse {
            access_token,
            lifetime,
            refresh_token,
        }),
        Err(error) => Err(TokenFailure { error, rotated: refresh_token }),
    }
}

/// The checks of decision D7 on the access token, and its life.
fn check_access(access_token: Zeroizing<Vec<u8>>, token_type: Option<&str>, expires_in: Option<ExpiresIn>) -> Result<(Zeroizing<Vec<u8>>, Duration), TokenError> {
    if token_type.is_some_and(|t| !t.eq_ignore_ascii_case("bearer")) {
        return Err(TokenError::UnsupportedTokenType);
    }
    if access_token.len() < MIN_ACCESS_TOKEN_LEN {
        return Err(TokenError::Invalid);
    }
    // A `Bearer` credential is one token (RFC 6750, `b64token`): a space or a tab would split it.
    if access_token.iter().any(|b| matches!(b, b' ' | b'\t')) {
        return Err(TokenError::Invalid);
    }
    // The token must make a valid `Authorization` value.
    let mut header = Zeroizing::new(b"Bearer ".to_vec());
    header.extend_from_slice(&access_token);
    if HeaderValue::from_bytes(&header).is_err() {
        return Err(TokenError::Invalid);
    }
    let seconds = match expires_in {
        None => DEFAULT_TOKEN_LIFETIME_SECS,
        Some(ExpiresIn::Number(n)) => n,
        Some(ExpiresIn::Text(t)) => t.trim().parse().map_err(|_| TokenError::Invalid)?,
    };
    Ok((access_token, Duration::from_secs(seconds).min(MAX_TOKEN_LIFETIME)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(value: &str, client_secret: Option<&str>) -> CredentialSecret {
        CredentialSecret {
            value: Zeroizing::new(value.as_bytes().to_vec()),
            client_secret: client_secret.map(|s| Zeroizing::new(s.as_bytes().to_vec())),
        }
    }

    fn refresh(client_auth: ClientAuth) -> CredentialKind {
        CredentialKind::OAuthRefresh {
            token_url: "https://idp.test/token".into(),
            client_id: "my client:1".into(),
            scopes: vec!["a".into(), "b".into()],
            client_auth,
        }
    }

    fn basic_pair(header: &HeaderValue) -> String {
        let encoded = header.to_str().unwrap().strip_prefix("Basic ").expect("a Basic header");
        String::from_utf8(STANDARD.decode(encoded).unwrap()).unwrap()
    }

    #[test]
    fn client_authentication_forms() {
        // client_secret_basic: the url-encoded id and secret in the header, not in the form.
        let (auth, form) = token_form(&refresh(ClientAuth::ClientSecretBasic), &secret("rt/1", Some("s&c:ret"))).unwrap();
        let auth = auth.expect("a Basic header");
        assert!(auth.is_sensitive());
        assert_eq!(basic_pair(&auth), "my+client%3A1:s%26c%3Aret");
        assert_eq!(form.as_str(), "grant_type=refresh_token&refresh_token=rt%2F1&scope=a+b");

        // client_secret_post: both in the form.
        let (auth, form) = token_form(&refresh(ClientAuth::ClientSecretPost), &secret("rt", Some("sec"))).unwrap();
        assert!(auth.is_none());
        assert_eq!(form.as_str(), "grant_type=refresh_token&refresh_token=rt&scope=a+b&client_id=my+client%3A1&client_secret=sec");

        // A public client (no client secret): the id only, with either client_auth.
        for client_auth in [ClientAuth::ClientSecretBasic, ClientAuth::ClientSecretPost] {
            let (auth, form) = token_form(&refresh(client_auth), &secret("rt", None)).unwrap();
            assert!(auth.is_none(), "{client_auth:?}");
            assert_eq!(form.as_str(), "grant_type=refresh_token&refresh_token=rt&scope=a+b&client_id=my+client%3A1");
        }

        // Client credentials: the secret is `value`, `client_secret` is never used.
        let kind = CredentialKind::OAuthClientCredentials {
            token_url: "https://idp.test/token".into(),
            client_id: "cc".into(),
            scopes: Vec::new(),
            audience: Some("api://x".into()),
            client_auth: ClientAuth::ClientSecretBasic,
        };
        let (auth, form) = token_form(&kind, &secret("the-value", Some("not-this"))).unwrap();
        assert_eq!(basic_pair(&auth.unwrap()), "cc:the-value");
        assert_eq!(form.as_str(), "grant_type=client_credentials&audience=api%3A%2F%2Fx", "no empty scope");
        let kind = CredentialKind::OAuthClientCredentials {
            token_url: "https://idp.test/token".into(),
            client_id: "cc".into(),
            scopes: vec!["s".into()],
            audience: None,
            client_auth: ClientAuth::ClientSecretPost,
        };
        let (auth, form) = token_form(&kind, &secret("the-value", Some("not-this"))).unwrap();
        assert!(auth.is_none());
        assert_eq!(form.as_str(), "grant_type=client_credentials&scope=s&client_id=cc&client_secret=the-value");
    }

    #[test]
    fn a_static_kind_has_no_token_form_and_no_client() {
        let kind = CredentialKind::Basic { username: "u".into() };
        assert_eq!(token_form(&kind, &secret("x", None)).err(), Some(TokenError::Invalid));
    }

    /// The answer, with the error code only.
    fn parse(status: StatusCode, body: &[u8]) -> Result<TokenResponse, TokenError> {
        parse_token_response(status, body).map_err(|f| f.error)
    }

    fn ok(body: serde_json::Value) -> Result<TokenResponse, TokenError> {
        parse(StatusCode::OK, body.to_string().as_bytes())
    }

    const TOKEN: &str = "an-access-token-16b";

    #[test]
    fn a_good_answer_gives_the_token_and_its_life() {
        let r = ok(serde_json::json!({"access_token": TOKEN, "token_type": "Bearer", "expires_in": 120, "refresh_token": "rt2"})).unwrap();
        assert_eq!(r.access_token.as_slice(), TOKEN.as_bytes());
        assert_eq!(r.lifetime, Duration::from_secs(120));
        assert_eq!(r.refresh_token.as_deref().map(Vec::as_slice), Some(b"rt2".as_slice()));
        // Any case of `bearer`, or no token_type.
        for token_type in [serde_json::json!("bearer"), serde_json::json!("BEARER"), serde_json::Value::Null] {
            let mut body = serde_json::json!({"access_token": TOKEN});
            if !token_type.is_null() {
                body["token_type"] = token_type;
            }
            assert!(ok(body).is_ok());
        }
        // An empty refresh token is no rotation.
        assert!(ok(serde_json::json!({"access_token": TOKEN, "refresh_token": ""})).unwrap().refresh_token.is_none());
    }

    #[test]
    fn the_life_defaults_to_300_seconds_and_is_capped_at_24_hours() {
        assert_eq!(ok(serde_json::json!({"access_token": TOKEN})).unwrap().lifetime, Duration::from_secs(300));
        assert_eq!(ok(serde_json::json!({"access_token": TOKEN, "expires_in": 10_000_000})).unwrap().lifetime, Duration::from_secs(86_400));
        assert_eq!(ok(serde_json::json!({"access_token": TOKEN, "expires_in": "90"})).unwrap().lifetime, Duration::from_secs(90));
        assert_eq!(ok(serde_json::json!({"access_token": TOKEN, "expires_in": -1})).err(), Some(TokenError::Invalid));
    }

    #[test]
    fn a_short_token_is_refused() {
        // Decision D7: 15 bytes is too short, 16 is enough.
        assert_eq!(ok(serde_json::json!({"access_token": "a".repeat(15)})).err(), Some(TokenError::Invalid));
        assert!(ok(serde_json::json!({"access_token": "a".repeat(16)})).is_ok());
    }

    #[test]
    fn a_token_type_other_than_bearer_is_refused() {
        for token_type in ["mac", "DPoP", "bearer2", ""] {
            assert_eq!(
                ok(serde_json::json!({"access_token": TOKEN, "token_type": token_type})).err(),
                Some(TokenError::UnsupportedTokenType),
                "{token_type}"
            );
        }
    }

    #[test]
    fn a_token_with_a_space_or_a_tab_is_refused_and_keeps_the_rotation() {
        for bad in ["abcd efgh ijkl mnop", "abcdefgh\tijklmnop", " leading-space-token-1", "trailing-space-token-1 "] {
            assert_eq!(ok(serde_json::json!({"access_token": bad})).err(), Some(TokenError::Invalid), "{bad:?}");
        }
        let body = serde_json::json!({"access_token": "abcd efgh ijkl mnop", "refresh_token": "rt-new"}).to_string();
        let failure = parse_token_response(StatusCode::OK, body.as_bytes()).expect_err("refused");
        assert!(failure.rotated.is_some(), "the rotation is kept");
        assert!(ok(serde_json::json!({"access_token": "abcd.efgh-ijkl_mnop~+/=="})).is_ok(), "token68 characters pass");
    }

    #[test]
    fn a_token_that_is_not_a_header_value_is_refused() {
        assert_eq!(ok(serde_json::json!({"access_token": "abcdefgh\r\nijklmnopq"})).err(), Some(TokenError::Invalid));
    }

    #[test]
    fn error_answers_map_to_fixed_errors() {
        let invalid_grant = serde_json::json!({"error": "invalid_grant", "error_description": "secret text"}).to_string();
        assert_eq!(parse(StatusCode::BAD_REQUEST, invalid_grant.as_bytes()).err(), Some(TokenError::InvalidGrant));
        assert_eq!(parse(StatusCode::UNAUTHORIZED, invalid_grant.as_bytes()).err(), Some(TokenError::InvalidGrant));
        // `invalid_grant` only counts as a client error.
        assert_eq!(parse(StatusCode::INTERNAL_SERVER_ERROR, invalid_grant.as_bytes()).err(), Some(TokenError::Status));
        let other = serde_json::json!({"error": "invalid_client"}).to_string();
        assert_eq!(parse(StatusCode::BAD_REQUEST, other.as_bytes()).err(), Some(TokenError::Status));
        assert_eq!(parse(StatusCode::OK, b"not json").err(), Some(TokenError::Invalid));
        assert_eq!(parse(StatusCode::OK, b"{}").err(), Some(TokenError::Invalid));
    }

    #[test]
    fn a_refused_access_token_gives_back_the_rotated_refresh_token() {
        let body = serde_json::json!({"access_token": "short", "refresh_token": "rt-new"}).to_string();
        let failure = parse_token_response(StatusCode::OK, body.as_bytes()).expect_err("refused");
        assert_eq!(failure.error, TokenError::Invalid);
        assert_eq!(failure.rotated.as_deref().map(Vec::as_slice), Some(b"rt-new".as_slice()));
        assert!(!format!("{failure:?}").contains("rt-new"), "the Debug hides the token");
        let body = serde_json::json!({"access_token": TOKEN, "token_type": "mac", "refresh_token": "rt-new"}).to_string();
        let failure = parse_token_response(StatusCode::OK, body.as_bytes()).expect_err("refused");
        assert_eq!(failure.error, TokenError::UnsupportedTokenType);
        assert!(failure.rotated.is_some());
        // The access token does not decode at all: the rotation is still kept.
        let body = serde_json::json!({"access_token": 42, "refresh_token": "rt-new"}).to_string();
        let failure = parse_token_response(StatusCode::OK, body.as_bytes()).expect_err("refused");
        assert_eq!(failure.error, TokenError::Invalid);
        assert_eq!(failure.rotated.as_deref().map(Vec::as_slice), Some(b"rt-new".as_slice()));
        let body = serde_json::json!({"refresh_token": "rt-new"}).to_string();
        assert!(parse_token_response(StatusCode::OK, body.as_bytes()).expect_err("no access token").rotated.is_some());
        assert!(parse_token_response(StatusCode::OK, b"not json").expect_err("not json").rotated.is_none());
        // No rotation in the answer: nothing to keep.
        let body = serde_json::json!({"access_token": "short"}).to_string();
        assert!(parse_token_response(StatusCode::OK, body.as_bytes()).expect_err("refused").rotated.is_none());
    }

    #[test]
    fn every_error_has_its_fixed_code() {
        let all = [
            (TokenError::InvalidGrant, "invalid_grant"),
            (TokenError::Status, "token_endpoint_status"),
            (TokenError::Invalid, "token_response_invalid"),
            (TokenError::Unreachable, "token_endpoint_unreachable"),
            (TokenError::AddressDenied, "address_denied"),
            (TokenError::Timeout, "timeout"),
            (TokenError::UnsupportedTokenType, "unsupported_token_type"),
        ];
        for (error, code) in all {
            assert_eq!(error.code(), code);
        }
    }

    #[test]
    fn the_debug_of_a_token_response_hides_the_tokens() {
        let r = ok(serde_json::json!({"access_token": TOKEN, "refresh_token": "the-refresh-token"})).unwrap();
        let shown = format!("{r:?}");
        assert!(!shown.contains(TOKEN) && !shown.contains("the-refresh-token"), "{shown}");
    }

    #[test]
    fn the_token_url_must_be_https_with_a_dns_host() {
        assert_eq!(token_uri("https://IdP.Test/oauth/token?x=1").unwrap(), "https://idp.test/oauth/token?x=1");
        assert_eq!(token_uri("https://idp.test:8443/t").unwrap(), "https://idp.test:8443/t");
        for bad in [
            "http://idp.test/t",
            "https://user:pw@idp.test/t",
            "https://10.0.0.1/t",
            "https://[::1]/t",
            "https://idp.test:0/t",
            "https://idp.test:99999/t",
            "idp.test/t",
            "https://*.idp.test/t",
        ] {
            assert_eq!(token_uri(bad).err(), Some(TokenError::Invalid), "{bad}");
        }
    }
}
