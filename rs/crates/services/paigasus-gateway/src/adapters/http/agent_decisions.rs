// SPDX-License-Identifier: Apache-2.0

//! `GET /v1/decisions/agent` (SMA-793 5.9): the tenant export of the agent decision records, as JSON lines.
//!
//! It follows `GET /v1/decisions/trace`: authenticate first, then read the query. The org comes only from the
//! key scope. The query has `since`, `until`, `principal` and `agent`. Any other key is refused.

use axum::body::Body;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::AppState;
use super::auth::{authenticate_export_caller, export_rejection};
use super::decision_trace::{QUERY_PARAM, decode, invalid};
use super::error::{GatewayError, RangeRefusal};
use crate::application::agent_decision_export::AgentExportRequest;
use crate::application::decision_export::{parse_filters, parse_time};

/// The path of the route.
pub const ROUTE: &str = "/v1/decisions/agent";

/// The handler. Order: authenticate, parse the query, run the use case, answer.
pub async fn get_agent_decisions(State(state): State<AppState>, headers: HeaderMap, RawQuery(query): RawQuery) -> Response {
    let Some(export) = state.agent_export.as_ref() else {
        // The router mounts the route only with the export; this is a defence, not a path.
        return StatusCode::NOT_FOUND.into_response();
    };
    let result = async {
        let caller = authenticate_export_caller(state.iam.as_ref(), &headers, state.dpop_enabled).await?;
        let request = parse_agent_query(query.as_deref())?;
        export.run(&caller, request).await
    }
    .await;
    match result {
        Ok(body) => {
            let len = body.len();
            let mut response = Response::new(Body::from(body));
            let h = response.headers_mut();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/x-ndjson"));
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
            response
        }
        Err(err) => export_rejection(state.dpop_enabled, &headers, err),
    }
}

/// Check the raw query string of the route.
///
/// # Errors
///
/// `DecisionRangeInvalid` with the refusal and the name of the parameter. An unknown key (`org` too), or a key
/// that appears twice, names the fixed `param` "query". No message echoes a value.
pub fn parse_agent_query(raw: Option<&str>) -> Result<AgentExportRequest, GatewayError> {
    let (mut since, mut until, mut principal, mut agent) = (None, None, None, None);
    for part in raw.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        let slot = match decode(key).as_deref() {
            Some("since") => &mut since,
            Some("until") => &mut until,
            Some("principal") => &mut principal,
            Some("agent") => &mut agent,
            _ => return Err(invalid(RangeRefusal::UnknownParameter, QUERY_PARAM)),
        };
        if slot.is_some() {
            return Err(invalid(RangeRefusal::DuplicateParameter, QUERY_PARAM));
        }
        *slot = Some(value);
    }
    let time = |name: &'static str, value: Option<&str>| -> Result<std::time::SystemTime, GatewayError> {
        let value = value.ok_or_else(|| invalid(RangeRefusal::Missing, name))?;
        let decoded = decode(value).ok_or_else(|| invalid(RangeRefusal::BadTime, name))?;
        parse_time(name, &decoded).map_err(|_| invalid(RangeRefusal::BadTime, name))
    };
    let since = time("since", since)?;
    let until = time("until", until)?;
    // Both filters are PRNs. `parse_filters` checks the length and returns the canonical form.
    let prn = |name: &'static str, value: Option<&str>| -> Result<Option<String>, GatewayError> {
        let Some(value) = value else { return Ok(None) };
        let decoded = decode(value).ok_or_else(|| invalid(RangeRefusal::BadFilter, name))?;
        let filters = parse_filters(Some(&decoded), None).map_err(|_| invalid(RangeRefusal::BadFilter, name))?;
        Ok(filters.principal)
    };
    let principal = prn("principal", principal)?;
    let agent = prn("agent", agent)?;
    Ok(AgentExportRequest { since, until, principal, agent })
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = "since=2026-11-01T00:00:00Z&until=2026-11-02T00:00:00Z";

    fn refusal(raw: &str) -> (RangeRefusal, &'static str) {
        match parse_agent_query(Some(raw)).unwrap_err() {
            GatewayError::DecisionRangeInvalid { refusal, param } => (refusal, param),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn a_valid_query_parses_with_both_filters() {
        let user = "prn:pgs:iam::0190a100-0000-7000-8000-0000000000a1:user/0190a1b2-0000-7000-8000-0000000000c3";
        let agent = "prn:pgs:agents::0190a100-0000-7000-8000-0000000000a1:agent/0190a1b2-0000-7000-8000-0000000000d4";
        let r = parse_agent_query(Some(&format!("{OK}&principal={user}&agent={agent}"))).unwrap();
        assert_eq!(r.principal.as_deref(), Some(user));
        assert_eq!(r.agent.as_deref(), Some(agent));
    }

    #[test]
    fn unknown_keys_and_bad_values_are_named() {
        assert_eq!(refusal(&format!("{OK}&org=x")), (RangeRefusal::UnknownParameter, "query"));
        assert_eq!(refusal(&format!("{OK}&api_key=k")), (RangeRefusal::UnknownParameter, "query"));
        assert_eq!(refusal(&format!("{OK}&agent=a&agent=b")), (RangeRefusal::DuplicateParameter, "query"));
        assert_eq!(refusal(&format!("{OK}&agent=nope")), (RangeRefusal::BadFilter, "agent"));
        assert_eq!(refusal(&format!("{OK}&principal=")), (RangeRefusal::BadFilter, "principal"));
        assert_eq!(refusal("until=2026-11-02T00:00:00Z"), (RangeRefusal::Missing, "since"));
    }
}
