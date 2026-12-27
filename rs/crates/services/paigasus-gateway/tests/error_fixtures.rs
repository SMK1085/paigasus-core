// SPDX-License-Identifier: Apache-2.0

//! Golden bodies of gateway errors (SMA-1029). The agent host tests its failure classes against
//! `tests/fixtures/errors/`, so this test keeps each file byte-equal to the real renderer.

use std::path::Path;

use axum::response::IntoResponse;
use paigasus_gateway::adapters::http::anthropic_error;
use paigasus_gateway::adapters::http::chat::TERMINAL_SSE_ERROR;
use paigasus_gateway::adapters::http::error::{GatewayError, ModelLabel};
use paigasus_gateway::adapters::http::messages::MESSAGES_TERMINAL_SSE_ERROR;
use paigasus_gateway::adapters::http::responses::RESPONSES_TERMINAL_SSE_ERROR;
use paigasus_gateway::domain::limits::BudgetPeriod;
use paigasus_iam_core::model_registry::ApiSupport;

/// `(file stem, error, HTTP status)`.
fn cases() -> [(&'static str, GatewayError, u16); 10] {
    [
        ("invalid_credential", GatewayError::InvalidCredential, 401),
        ("credential_disabled", GatewayError::ModelCredentialDisabled, 403),
        (
            "not_configured",
            GatewayError::ModelNotConfigured {
                model: ModelLabel::new("agent-model"),
            },
            404,
        ),
        (
            "api_unsupported",
            GatewayError::ModelApiUnsupported {
                supported: ApiSupport::ChatCompletions,
            },
            400,
        ),
        ("protocol_mismatch", GatewayError::ModelProtocolMismatch, 400),
        ("bad_request_body", GatewayError::BadRequestBody, 400),
        ("request_too_large", GatewayError::RequestTooLarge, 413),
        ("rate_limited", GatewayError::RateLimited { retry_after_secs: 2 }, 429),
        ("upstream_unavailable", GatewayError::UpstreamUnavailable, 502),
        (
            "budget_exhausted",
            GatewayError::BudgetExhausted {
                // 2026-11-01T00:00:00Z. The body names this time.
                resets_at_unix: 1_793_491_200,
                period: BudgetPeriod::Monthly,
                retry_after_secs: 120,
            },
            429,
        ),
    ]
}

/// Adds a line to `mismatches` when the file `name` does not hold exactly `rendered`.
fn compare(name: &str, rendered: &[u8], mismatches: &mut Vec<String>) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/errors").join(name);
    let rendered_text = String::from_utf8_lossy(rendered);
    match std::fs::read(&path) {
        Ok(file) if file == rendered => {}
        Ok(_) => mismatches.push(format!("differs {name} rendered={rendered_text:?}")),
        Err(err) => mismatches.push(format!("unreadable {name} ({err}) rendered={rendered_text:?}")),
    }
}

#[tokio::test]
async fn the_error_fixtures_match_the_renderer() {
    let mut mismatches = Vec::new();
    for (stem, err, status) in cases() {
        let response = err.into_response();
        assert_eq!(response.status().as_u16(), status, "{stem}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.expect("the body of a gateway error");
        compare(&format!("{stem}.openai.json"), &body, &mut mismatches);
        compare(&format!("{stem}.anthropic.json"), &anthropic_error::render(err, None), &mut mismatches);
    }
    compare("chat_terminal.sse", TERMINAL_SSE_ERROR.as_bytes(), &mut mismatches);
    compare("messages_terminal.sse", MESSAGES_TERMINAL_SSE_ERROR.as_bytes(), &mut mismatches);
    compare("responses_terminal.sse", RESPONSES_TERMINAL_SSE_ERROR.as_bytes(), &mut mismatches);

    // `[messages] enabled = false`: the 404 of `/v1/messages`. The chat route is always mounted.
    let response = anthropic_error::not_found().await;
    assert_eq!(response.status().as_u16(), 404, "route_off");
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.expect("the body of the route-off 404");
    compare("route_off.anthropic.json", &body, &mut mismatches);
    assert!(mismatches.is_empty(), "fixtures differ from the renderer:\n{}", mismatches.join("\n"));
}
