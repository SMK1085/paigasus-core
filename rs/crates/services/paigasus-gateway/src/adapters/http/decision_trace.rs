// SPDX-License-Identifier: Apache-2.0

//! `GET /v1/decisions/trace` (SMA-802 spec 5.7): the tenant export of the gateway tool decision trace.
//!
//! The handler authenticates FIRST (ruling P13), with no `InvokeModel` ask, and only then reads the
//! query. The org comes only from the caller, never from the query. The body is the [`ExportBody`] of
//! the use case: its stream owns the org slot until the body is sent or dropped, so the route sets
//! `Content-Length` itself and never reads the bytes.
//!
//! The handler takes only infallible extractors (`State`, `HeaderMap`, `RawQuery`). An extractor that
//! can reject would answer outside the OpenAI error envelope.

use std::time::SystemTime;

use axum::body::Body;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use percent_encoding::percent_decode_str;

use super::AppState;
use super::auth::{authenticate_export_caller, export_rejection};
use super::error::{GatewayError, RangeRefusal};
use crate::application::decision_export::{parse_filters, parse_time};
use crate::application::decision_trace::TraceRequest;

/// The path of the route.
pub const ROUTE: &str = "/v1/decisions/trace";

/// The `param` of a refusal about the query as a whole (an unknown or a repeated parameter).
pub(super) const QUERY_PARAM: &str = "query";

pub(super) fn invalid(refusal: RangeRefusal, param: &'static str) -> GatewayError {
    GatewayError::DecisionRangeInvalid { refusal, param }
}

/// The handler. Order: authenticate, parse the query, run the use case, answer.
pub async fn get_decision_trace(State(state): State<AppState>, headers: HeaderMap, RawQuery(query): RawQuery) -> Response {
    let Some(export) = state.decision_trace.as_ref() else {
        // The router mounts the route only with the export; this is a defence, not a path.
        return StatusCode::NOT_FOUND.into_response();
    };
    let result = async {
        let caller = authenticate_export_caller(state.iam.as_ref(), &headers, state.dpop_enabled).await?;
        let request = parse_trace_query(query.as_deref())?;
        export.run(&caller, request).await
    }
    .await;
    match result {
        Ok(body) => {
            let len = body.len();
            let mut response = Response::new(Body::from(body));
            let h = response.headers_mut();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
            response
        }
        Err(err) => export_rejection(state.dpop_enabled, &headers, err),
    }
}

/// Percent-decode one part of the query. A `+` stays a `+`: no parameter holds a space, and an RFC 3339
/// offset holds a `+`. Bytes that are not UTF-8 give `None`.
pub(super) fn decode(part: &str) -> Option<String> {
    percent_decode_str(part).decode_utf8().ok().map(std::borrow::Cow::into_owned)
}

/// Check the raw query string of the route.
///
/// # Errors
///
/// `DecisionRangeInvalid` with the refusal and the name of the parameter. An unknown key (`org` too),
/// or a key that appears twice, names the fixed `param` "query". No message echoes a value.
pub fn parse_trace_query(raw: Option<&str>) -> Result<TraceRequest, GatewayError> {
    let (mut since, mut until, mut principal, mut api_key) = (None, None, None, None);
    for part in raw.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        let slot = match decode(key).as_deref() {
            Some("since") => &mut since,
            Some("until") => &mut until,
            Some("principal") => &mut principal,
            Some("api_key") => &mut api_key,
            _ => return Err(invalid(RangeRefusal::UnknownParameter, QUERY_PARAM)),
        };
        if slot.is_some() {
            return Err(invalid(RangeRefusal::DuplicateParameter, QUERY_PARAM));
        }
        *slot = Some(value);
    }
    let time = |name: &'static str, value: Option<&str>| -> Result<SystemTime, GatewayError> {
        let value = value.ok_or_else(|| invalid(RangeRefusal::Missing, name))?;
        let decoded = decode(value).ok_or_else(|| invalid(RangeRefusal::BadTime, name))?;
        parse_time(name, &decoded).map_err(|_| invalid(RangeRefusal::BadTime, name))
    };
    let since = time("since", since)?;
    let until = time("until", until)?;
    let filter = |name: &'static str, value: Option<&str>| -> Result<Option<String>, GatewayError> { value.map(|v| decode(v).ok_or_else(|| invalid(RangeRefusal::BadFilter, name))).transpose() };
    let principal = filter("principal", principal)?;
    let api_key = filter("api_key", api_key)?;
    // Each filter alone first, so the refusal names the right parameter.
    parse_filters(principal.as_deref(), None).map_err(|_| invalid(RangeRefusal::BadFilter, "principal"))?;
    parse_filters(None, api_key.as_deref()).map_err(|_| invalid(RangeRefusal::BadFilter, "api_key"))?;
    let filters = parse_filters(principal.as_deref(), api_key.as_deref()).map_err(|_| invalid(RangeRefusal::BadFilter, "principal"))?;
    Ok(TraceRequest { since, until, filters })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(raw: &str) -> (RangeRefusal, &'static str) {
        match parse_trace_query(Some(raw)).unwrap_err() {
            GatewayError::DecisionRangeInvalid { refusal, param } => (refusal, param),
            other => panic!("unexpected {other:?}"),
        }
    }

    const OK: &str = "since=2026-11-01T00:00:00Z&until=2026-11-02T00:00:00Z";

    #[test]
    fn a_valid_query_parses_with_filters() {
        let r = parse_trace_query(Some(&format!("{OK}&api_key=k1"))).unwrap();
        assert_eq!(r.filters.api_key.as_deref(), Some("k1"));
        assert!(r.since < r.until);
    }

    #[test]
    fn unknown_duplicate_and_missing_are_named() {
        assert_eq!(refusal(&format!("{OK}&org=x")), (RangeRefusal::UnknownParameter, "query"));
        assert_eq!(refusal(&format!("{OK}&since=2026-11-01T00:00:00Z")), (RangeRefusal::DuplicateParameter, "query"));
        assert_eq!(refusal("until=2026-11-02T00:00:00Z"), (RangeRefusal::Missing, "since"));
        assert_eq!(refusal("since=2026-11-02T00:00:00Z"), (RangeRefusal::Missing, "until"));
        assert_eq!(refusal(""), (RangeRefusal::Missing, "since"));
        assert_eq!(refusal(&format!("{OK}&%6Frg=x")), (RangeRefusal::UnknownParameter, "query"));
    }

    #[test]
    fn bad_values_name_their_parameter() {
        assert_eq!(refusal("since=yesterday&until=2026-11-02T00:00:00Z"), (RangeRefusal::BadTime, "since"));
        assert_eq!(refusal(&format!("{OK}&principal=nope")), (RangeRefusal::BadFilter, "principal"));
        assert_eq!(refusal(&format!("{OK}&api_key=")), (RangeRefusal::BadFilter, "api_key"));
        assert_eq!(refusal(&format!("{OK}&api_key=%FF")), (RangeRefusal::BadFilter, "api_key"));
    }

    #[test]
    fn a_plus_is_not_a_space() {
        let plain = parse_trace_query(Some("since=2026-11-01T02:00:00+02:00&until=2026-11-02T00:00:00Z")).unwrap();
        let encoded = parse_trace_query(Some("since=2026-11-01T02:00:00%2B02:00&until=2026-11-02T00:00:00Z")).unwrap();
        assert_eq!(plain, encoded);
    }
}
