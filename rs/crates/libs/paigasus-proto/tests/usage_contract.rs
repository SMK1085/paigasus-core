// SPDX-License-Identifier: Apache-2.0

//! The shape of the usage read contract (SMA-1121).

use paigasus_proto::paigasus::gateway::v1::{FILE_DESCRIPTOR_SET, GetUsageReportRequest, UsageBreakdownOrder, UsageRecord, UsageTotals};
use prost::Message;
use prost_types::field_descriptor_proto::Type;
use prost_types::{DescriptorProto, FieldDescriptorProto, FileDescriptorProto, FileDescriptorSet};

fn gateway_files() -> Vec<FileDescriptorProto> {
    let set = FileDescriptorSet::decode(FILE_DESCRIPTOR_SET).expect("the descriptor set decodes");
    set.file.into_iter().filter(|f| f.package() == "paigasus.gateway.v1").collect()
}

/// Each field that a caller can send, as a path from the request message. A new request field fails
/// `every_request_field_is_on_the_allow_list` until a person adds it here on purpose. Before you add
/// one: no field selects the view, and the gateway applies a filter with AND on top of the view, so a
/// filter can only make the result smaller (see `UsageFilter` in `usage.proto`).
const REQUEST_FIELDS: &[&str] = &[
    "GetUsageExportStatusRequest.org_prn",
    "GetUsageRecordRequest.id",
    "GetUsageRecordRequest.scope_prn",
    "GetUsageReportRequest.breakdown_limit",
    "GetUsageReportRequest.breakdown_order",
    "GetUsageReportRequest.breakdowns",
    "GetUsageReportRequest.filter",
    "GetUsageReportRequest.filter.api_key_id",
    "GetUsageReportRequest.filter.calls",
    "GetUsageReportRequest.filter.model_name",
    "GetUsageReportRequest.filter.principal_prn",
    "GetUsageReportRequest.filter.project_id",
    "GetUsageReportRequest.filter.team_id",
    "GetUsageReportRequest.scope_prn",
    "GetUsageReportRequest.since",
    "GetUsageReportRequest.until",
    "ListUsageFacetsRequest.calls",
    "ListUsageFacetsRequest.scope_prn",
    "ListUsageFacetsRequest.since",
    "ListUsageFacetsRequest.until",
    "ListUsageRecordsRequest.filter",
    "ListUsageRecordsRequest.filter.api_key_id",
    "ListUsageRecordsRequest.filter.calls",
    "ListUsageRecordsRequest.filter.model_name",
    "ListUsageRecordsRequest.filter.principal_prn",
    "ListUsageRecordsRequest.filter.project_id",
    "ListUsageRecordsRequest.filter.team_id",
    "ListUsageRecordsRequest.only_estimated",
    "ListUsageRecordsRequest.only_no_price",
    "ListUsageRecordsRequest.outcome",
    "ListUsageRecordsRequest.page_size",
    "ListUsageRecordsRequest.page_token",
    "ListUsageRecordsRequest.request_id",
    "ListUsageRecordsRequest.scope_prn",
    "ListUsageRecordsRequest.since",
    "ListUsageRecordsRequest.until",
    "TestUsageExportRequest.org_prn",
];

/// The message that `type_name` names. `None` for a well-known type, which the walk treats as one value.
fn message<'a>(files: &'a [FileDescriptorProto], type_name: &str) -> Option<&'a DescriptorProto> {
    if type_name.starts_with(".google.protobuf.") {
        return None;
    }
    let found = files.iter().find_map(|f| {
        let mut parts = type_name.strip_prefix('.')?.strip_prefix(f.package())?.strip_prefix('.')?.split('.');
        let first = parts.next()?;
        let top = f.message_type.iter().find(|m| m.name() == first)?;
        parts.try_fold(top, |m, part| m.nested_type.iter().find(|n| n.name() == part))
    });
    Some(found.unwrap_or_else(|| panic!("the walk cannot read {type_name}")))
}

/// Add the path of each field of `type_name`, and of each message below it. `open` holds the message
/// types above this one, so a type that holds itself ends the walk.
fn walk<'a>(files: &'a [FileDescriptorProto], type_name: &'a str, prefix: &str, open: &mut Vec<&'a str>, paths: &mut Vec<String>) {
    let Some(found) = message(files, type_name) else { return };
    if open.contains(&type_name) {
        return;
    }
    open.push(type_name);
    for field in &found.field {
        let path = format!("{prefix}.{}", field.name());
        if !field.type_name().is_empty() && field.r#type() == Type::Message {
            walk(files, field.type_name(), &path, open, paths);
        }
        paths.push(path);
    }
    open.pop();
}

/// The field paths of the request messages of all methods of all services of the package.
fn request_field_paths(files: &[FileDescriptorProto]) -> Vec<String> {
    let mut requests: Vec<&str> = files.iter().flat_map(|f| &f.service).flat_map(|s| &s.method).map(|m| m.input_type()).collect();
    requests.sort_unstable();
    requests.dedup();
    let mut paths = Vec::new();
    for type_name in requests {
        let name = type_name.rsplit('.').next().expect("a message name");
        walk(files, type_name, name, &mut Vec::new(), &mut paths);
    }
    paths.sort();
    paths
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
fn every_request_field_is_on_the_allow_list() {
    assert_eq!(request_field_paths(&gateway_files()), REQUEST_FIELDS);
}

/// The check above must see a field inside a nested message, not only a field of the request.
#[test]
fn a_new_field_in_a_nested_request_message_is_seen() {
    let mut files = gateway_files();
    let filter = files.iter_mut().flat_map(|f| &mut f.message_type).find(|m| m.name() == "UsageFilter").expect("UsageFilter");
    filter.field.push(FieldDescriptorProto {
        name: Some("view_as".to_owned()),
        ..Default::default()
    });
    assert!(request_field_paths(&files).contains(&"ListUsageRecordsRequest.filter.view_as".to_owned()));
}

#[test]
fn the_service_has_four_reads_and_two_export_calls() {
    assert_eq!(
        method_names("UsageService"),
        ["GetUsageReport", "ListUsageFacets", "ListUsageRecords", "GetUsageRecord", "GetUsageExportStatus", "TestUsageExport"]
    );
}

/// A caller that does not know `breakdown_order` sends nothing, so 0 is the default of the field.
#[test]
fn the_breakdown_orders_keep_their_numbers() {
    let orders: Vec<(i32, &str)> = (0..=9).filter_map(|n| UsageBreakdownOrder::try_from(n).ok().map(|order| (n, order.as_str_name()))).collect();
    assert_eq!(
        orders,
        [(0, "USAGE_BREAKDOWN_ORDER_UNSPECIFIED"), (1, "USAGE_BREAKDOWN_ORDER_REQUESTS"), (2, "USAGE_BREAKDOWN_ORDER_COST")]
    );
    assert_eq!(GetUsageReportRequest::default().breakdown_order, UsageBreakdownOrder::Unspecified as i32);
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
