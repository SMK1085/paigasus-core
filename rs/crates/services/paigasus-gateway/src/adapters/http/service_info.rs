// SPDX-License-Identifier: Apache-2.0

//! `GET /v1/service-info` — the gateway's capability descriptor (ADR-0020, SMA-505).
//!
//! Protected by [`super::auth::require_authenticated`], NOT by `require_iam_auth`: discovery
//! requires a valid credential but no authorization action. The gateway serves the descriptor
//! over HTTP only. Its one tonic service is `UsageService` (SMA-1158), on a port that is there only
//! with usage on; discovery stays on the port that each deployment has (SMA-499 D3).

use axum::{Json, extract::State};
use paigasus_service_info::ServiceInfoDto;

use super::AppState;

pub async fn get_service_info(State(state): State<AppState>) -> Json<ServiceInfoDto> {
    Json(ServiceInfoDto::from(&state.capabilities.descriptor()))
}
