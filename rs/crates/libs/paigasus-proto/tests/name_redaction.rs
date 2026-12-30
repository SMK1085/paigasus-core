// SPDX-License-Identifier: Apache-2.0

//! A `{:?}` of a message that holds a display name does not print the name (SMA-1121).

use paigasus_proto::paigasus::gateway::v1::{UsageBreakdownRow, UsageFacet, UsageRecord};
use paigasus_proto::paigasus::iam::v1::{GetScopeModelRoutesResponse, IntrospectApiKeyResponse};

fn name() -> String {
    "MARKER-name".to_string()
}

fn assert_redacted(value: &dyn std::fmt::Debug, keeps: &str) {
    for text in [format!("{value:?}"), format!("{value:#?}")] {
        assert!(!text.contains("MARKER"), "{text}");
        assert!(text.contains("<redacted>") && text.contains(keeps), "{text}");
    }
}

#[test]
fn introspect_api_key_response() {
    let value = IntrospectApiKeyResponse {
        key_id: "kept-id".into(),
        principal_name: name(),
        ..Default::default()
    };
    assert_redacted(&value, "kept-id");
}

#[test]
fn scope_model_routes_response() {
    let value = GetScopeModelRoutesResponse {
        team_id: "kept-id".into(),
        team_name: name(),
        project_name: name(),
        ..Default::default()
    };
    assert_redacted(&value, "kept-id");
}

#[test]
fn usage_record() {
    let value = UsageRecord {
        id: "kept-id".into(),
        team_name: name(),
        project_name: name(),
        principal_name: name(),
        ..Default::default()
    };
    assert_redacted(&value, "kept-id");
}

#[test]
fn usage_breakdown_row() {
    let value = UsageBreakdownRow {
        id: "kept-id".into(),
        name: name(),
        ..Default::default()
    };
    assert_redacted(&value, "kept-id");
}

#[test]
fn usage_facet() {
    let value = UsageFacet {
        id: "kept-id".into(),
        name: name(),
        ..Default::default()
    };
    assert_redacted(&value, "kept-id");
}
