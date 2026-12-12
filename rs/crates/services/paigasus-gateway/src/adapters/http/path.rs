// SPDX-License-Identifier: Apache-2.0

//! The house path extractor: `StringPath` takes one text segment and answers a refused segment
//! inside the gateway envelope instead of axum's plain-text rejection (SMA-756).
//!
//! `Path<String>` cannot fail to parse. The one client-side rejection is a segment whose
//! percent-decoding is not valid UTF-8. No registered MCP label can look like that, so the
//! gateway answers it as it answers every unknown label: 404 `mcp-server-not-found`, the same
//! body. A rejection that axum classes 5xx is a route bug and keeps axum's own response.

use axum::extract::rejection::PathRejection;
use axum::extract::{FromRequestParts, Path};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};

use super::error::GatewayError;

/// One text path segment, with the gateway envelope on rejection.
pub struct StringPath(pub String);

impl<S: Send + Sync> FromRequestParts<S> for StringPath {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match Path::<String>::from_request_parts(parts, state).await {
            Ok(Path(value)) => Ok(StringPath(value)),
            Err(rejection) if is_client_error(&rejection) => Err(GatewayError::McpServerNotFound.into_response()),
            Err(rejection) => Err(rejection.into_response()),
        }
    }
}

fn is_client_error(rejection: &PathRejection) -> bool {
    match rejection {
        PathRejection::FailedToDeserializePathParams(e) => e.status() == StatusCode::BAD_REQUEST,
        _ => false,
    }
}
