// SPDX-License-Identifier: Apache-2.0

//! The shape of the usage read contract (SMA-1121).

use paigasus_proto::paigasus::gateway::v1::{FILE_DESCRIPTOR_SET, UsageRecord, UsageTotals};
use prost::Message;
use prost_types::{FileDescriptorProto, FileDescriptorSet};

fn gateway_files() -> Vec<FileDescriptorProto> {
    let set = FileDescriptorSet::decode(FILE_DESCRIPTOR_SET).expect("the descriptor set decodes");
    set.file.into_iter().filter(|f| f.package() == "paigasus.gateway.v1").collect()
}

fn field_names(message: &str) -> Vec<String> {
    let files = gateway_files();
    let found = files
        .iter()
        .flat_map(|f| &f.message_type)
        .find(|m| m.name() == message)
        .unwrap_or_else(|| panic!("{message} is in the package"));
    found.field.iter().map(|f| f.name().to_owned()).collect()
}

fn method_names(service: &str) -> Vec<String> {
    let files = gateway_files();
    let found = files
        .iter()
        .flat_map(|f| &f.service)
        .find(|s| s.name() == service)
        .unwrap_or_else(|| panic!("{service} is in the package"));
    found.method.iter().map(|m| m.name().to_owned()).collect()
}

#[test]
fn no_request_field_selects_the_view() {
    for name in ["GetUsageReportRequest", "ListUsageFacetsRequest", "ListUsageRecordsRequest", "GetUsageRecordRequest"] {
        let fields = field_names(name);
        assert!(fields.contains(&"scope_prn".to_owned()), "{name}");
        for word in ["visibility", "own", "view", "org_id"] {
            assert!(!fields.iter().any(|f| f == word), "{name} has {word}");
        }
    }
}

#[test]
fn the_service_has_the_four_reads() {
    assert_eq!(method_names("UsageService"), ["GetUsageReport", "ListUsageFacets", "ListUsageRecords", "GetUsageRecord"]);
}

#[test]
fn a_missing_cost_and_a_zero_cost_are_different() {
    assert_eq!(UsageTotals::default().cost_usd, None);
    assert_eq!(UsageRecord::default().input_tokens, None);
}

#[test]
fn the_attribution_fields_are_additive() {
    use paigasus_proto::paigasus::iam::v1::{GetScopeModelRoutesResponse, IntrospectApiKeyResponse};
    let old = IntrospectApiKeyResponse {
        key_id: "k".into(),
        ..Default::default()
    };
    assert_eq!((old.principal_name.as_str(), old.key_prefix.as_str()), ("", ""));
    let scope = GetScopeModelRoutesResponse::default();
    assert_eq!((scope.team_id.as_str(), scope.team_name.as_str(), scope.project_name.as_str()), ("", "", ""));
}
