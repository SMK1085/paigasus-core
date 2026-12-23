// SPDX-License-Identifier: Apache-2.0

//! `POST /v1/model-credentials/test` (SMA-995): a signed-in person tests a stored vendor key.
//!
//! The handler authenticates FIRST ([`authenticate_person`]: the Bearer token of a person, no
//! API key, no DPoP) and only then reads and parses the body, so a caller with no valid
//! credential makes the gateway read nothing. It asks no `InvokeModel` and reads no
//! `paigasus-org` header: the scope comes from the body, and [`CredentialTest`] checks the right
//! on it. The route sends no DPoP challenge, because it refuses DPoP.
//!
//! [`CredentialTest`]: crate::application::credential_test::CredentialTest

use axum::extract::{FromRequest, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::AppState;
use super::auth::authenticate_person;
use super::bytes::EnvelopeBytes;
use super::error::GatewayError;
use crate::application::credential_test::{TestReport, TestRequest};

/// The path of the route.
pub const ROUTE: &str = "/v1/model-credentials/test";

/// The cap on one request body of the route. The body is two identifiers.
pub const MAX_REQUEST_BYTES: usize = 4096;

/// The request body. It has no `Debug` (SMA-760): both fields are the text of the caller.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    scope_prn: String,
    credential_id: String,
}

/// The answer of a test that ran.
#[derive(Serialize)]
struct Report {
    outcome: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    vendor_status: Option<u16>,
    generation: i64,
}

fn parse(body: &[u8]) -> Result<TestRequest, GatewayError> {
    let body: Body = serde_json::from_slice(body).map_err(|e| match e.classify() {
        serde_json::error::Category::Data => GatewayError::InvalidRequestSchema,
        _ => GatewayError::BadRequestBody,
    })?;
    let credential_id = Uuid::parse_str(&body.credential_id).map_err(|_| GatewayError::InvalidRequestSchema)?;
    Ok(TestRequest {
        scope_prn: body.scope_prn,
        credential_id,
    })
}

fn report(report: TestReport) -> Response {
    let mut response = axum::Json(Report {
        outcome: report.outcome.as_str(),
        vendor_status: report.vendor_status,
        generation: report.generation,
    })
    .into_response();
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The handler. Order: authenticate, read the body, parse, run.
pub async fn post_credential_test(State(state): State<AppState>, request: Request) -> Response {
    let Some(test) = state.credential_test.clone() else {
        // The router mounts the route only with the use case; this is a defence, not a path.
        return StatusCode::NOT_FOUND.into_response();
    };
    let headers = request.headers().clone();
    // No refusal of this route has a `WWW-Authenticate` header.
    let person = match authenticate_person(state.iam.as_ref(), &headers).await {
        Ok(person) => person,
        Err(err) => return err.into_response(),
    };
    let body = match EnvelopeBytes::from_request(request, &state).await {
        Ok(EnvelopeBytes(body)) => body,
        Err(response) => return response,
    };
    let result = match parse(&body) {
        Ok(request) => test.run(&person, request).await,
        Err(err) => Err(err),
    };
    match result {
        Ok(done) => report(done),
        Err(err) => err.into_response(),
    }
}
