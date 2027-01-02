// SPDX-License-Identifier: Apache-2.0

//! The shape of the usage export contract of IAM (SMA-1179).

use paigasus_proto::paigasus::iam::v1::{
    FILE_DESCRIPTOR_SET, GetUsageExportRouteResponse, ListUsageExportResealCandidatesResponse, PutUsageExportTargetRequest, ResealUsageExportTargetRequest, SealedUsageExportSecret, UsageExportRoute,
    UsageExportSecret,
};
use prost::Message;
use prost_types::field_descriptor_proto::Type;
use prost_types::{DescriptorProto, FileDescriptorSet};

const SECRET: &str = "canary-secret";
const BLOB: &[u8] = b"canary-blob";

fn iam_message(name: &str) -> DescriptorProto {
    let set = FileDescriptorSet::decode(FILE_DESCRIPTOR_SET).expect("the descriptor set decodes");
    set.file
        .into_iter()
        .filter(|f| f.package() == "paigasus.iam.v1")
        .flat_map(|f| f.message_type)
        .find(|m| m.name() == name)
        .unwrap_or_else(|| panic!("{name} is in the package"))
}

fn numbers(name: &str) -> Vec<(String, i32)> {
    let mut fields: Vec<(String, i32)> = iam_message(name).field.iter().map(|f| (f.name().to_owned(), f.number())).collect();
    fields.sort_by_key(|(_, number)| *number);
    fields
}

fn pinned(fields: &[(&str, i32)]) -> Vec<(String, i32)> {
    fields.iter().map(|(name, number)| ((*name).to_owned(), *number)).collect()
}

#[test]
fn no_message_prints_a_secret_or_a_blob() {
    let secret = UsageExportSecret { value: SECRET.into() };
    let sealed = SealedUsageExportSecret { blob: BLOB.to_vec().into() };
    let route = UsageExportRoute {
        sealed: Some(sealed.clone()),
        ..Default::default()
    };
    let reseal = ResealUsageExportTargetRequest {
        org_prn: "org-prn".into(),
        target_id: "target-id".into(),
        expected_generation: 7,
        expected_key_id: BLOB.to_vec().into(),
        sealed_blob: BLOB.to_vec().into(),
    };
    let put = PutUsageExportTargetRequest {
        secret: Some(secret.clone()),
        ..Default::default()
    };
    let route_answer = GetUsageExportRouteResponse { route: Some(route.clone()) };
    let list = ListUsageExportResealCandidatesResponse {
        candidates: vec![route],
        ..Default::default()
    };

    // `bytes::Bytes` prints ASCII as text. A `Vec<u8>` prints a list of numbers. Check both forms.
    let byte_list = format!("{:?}", BLOB.to_vec());
    let byte_list = byte_list.trim_matches(|c| c == '[' || c == ']');
    for text in [
        format!("{secret:?}"),
        format!("{sealed:?}"),
        format!("{reseal:?}"),
        format!("{put:?}"),
        format!("{route_answer:?}"),
        format!("{list:?}"),
    ] {
        assert!(!text.contains(SECRET), "{text}");
        assert!(!text.contains("canary-blob"), "{text}");
        assert!(!text.contains(byte_list), "{text}");
    }
    let reseal = format!("{reseal:?}");
    for kept in ["org-prn", "target-id", "expected_generation: 7"] {
        assert!(reseal.contains(kept), "{reseal}");
    }
}

#[test]
fn the_target_has_no_blob_field() {
    for field in iam_message("UsageExportTarget").field {
        assert_ne!(field.r#type(), Type::Bytes, "{}", field.name());
        assert_ne!(field.type_name(), ".paigasus.iam.v1.SealedUsageExportSecret", "{}", field.name());
    }
}

#[test]
fn the_field_numbers_are_pinned() {
    assert_eq!(numbers("UsageExportSettings"), pinned(&[("endpoint", 1), ("langfuse", 2)]));
    assert_eq!(numbers("LangfuseExportSettings"), pinned(&[("public_key", 1)]));
    assert_eq!(
        numbers("UsageExportTarget"),
        pinned(&[
            ("org_prn", 1),
            ("target_id", 2),
            ("settings", 3),
            ("state", 4),
            ("secret_hint", 5),
            ("generation", 6),
            ("created_at", 7),
            ("updated_at", 8),
            ("created_by", 9),
            ("updated_by", 10),
        ])
    );
    assert_eq!(
        numbers("UsageExportRoute"),
        pinned(&[("org_prn", 1), ("target_id", 2), ("settings", 3), ("generation", 4), ("sealed", 5)])
    );
    assert_eq!(
        numbers("ResealUsageExportTargetRequest"),
        pinned(&[("org_prn", 1), ("target_id", 2), ("expected_generation", 3), ("expected_key_id", 4), ("sealed_blob", 5)])
    );
}
