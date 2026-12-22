// SPDX-License-Identifier: Apache-2.0
//! SMA-986: the IAM model route source against the shared fake `ModelService` on a loopback port.

mod support;

use paigasus_gateway::adapters::model_source::iam::{IamModelRouteSource, MODEL_ROUTES_DECODE_LIMIT};
use paigasus_gateway::domain::model_routes::{ModelRouteSource, SourceError};
use paigasus_iam_core::model_registry::{Grantee, ModelProvider, OwnerScope, RecordState};
use paigasus_proto::paigasus::iam::v1 as pb;
use support::model_iam::{FakeModelIam, org_prn, project_prn, team_prn};
use tonic::Status;
use uuid::Uuid;

const ORG: u128 = 0x0190a100_0000_7000_8000_0000000000a1;

fn id(n: u128) -> Uuid {
    Uuid::from_u128(ORG + n)
}

fn org() -> Uuid {
    Uuid::from_u128(ORG)
}

fn credential_file(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("gateway-iam-key");
    std::fs::write(&path, content).expect("write");
    (dir, path)
}

fn route_credential(n: u128, scope_prn: String, state: pb::ModelState, blob: Option<&[u8]>) -> pb::RouteCredential {
    pb::RouteCredential {
        id: id(n).to_string(),
        scope_prn,
        provider: pb::ModelProvider::OpenaiCompatible as i32,
        base_url: Some("https://llm.example.test".to_owned()),
        state: state as i32,
        generation: 3,
        source: blob.map(|b| pb::route_credential::Source::Sealed(pb::SealedSource { blob: b.to_vec().into() })),
    }
}

fn route_model(n: u128, scope_prn: String, name: &str, credential: u128, state: pb::ModelState) -> pb::RouteModel {
    pb::RouteModel {
        id: id(n).to_string(),
        scope_prn,
        name: name.to_owned(),
        vendor_model: format!("vendor-{name}"),
        credential_id: id(credential).to_string(),
        prices: Some(pb::ModelPrices {
            input: Some("3.50".to_owned()),
            output: Some("15".to_owned()),
            cache_read: None,
            cache_write: None,
        }),
        created_at: Some(prost_types::Timestamp { seconds: 1_700_000_000, nanos: 5 }),
        max_output_tokens: 4096,
        context_window_tokens: 128_000,
        state: state as i32,
    }
}

fn response() -> pb::GetModelRoutesResponse {
    let (team, project) = (id(50), id(60));
    pb::GetModelRoutesResponse {
        credentials: vec![
            route_credential(1, org_prn(org()), pb::ModelState::Active, Some(&[1, 2, 3])),
            route_credential(2, team_prn(org(), team), pb::ModelState::Disabled, None),
        ],
        models: vec![
            route_model(10, org_prn(org()), "fast", 1, pb::ModelState::Active),
            route_model(11, team_prn(org(), team), "slow", 2, pb::ModelState::Disabled),
        ],
        grants: vec![pb::ModelGrant {
            model_id: id(10).to_string(),
            grantee_prn: project_prn(org(), project),
            created_at: None,
        }],
        project_parents: vec![pb::ProjectParent {
            project_id: project.to_string(),
            team_id: team.to_string(),
        }],
    }
}

#[tokio::test]
async fn routes_maps_models_credentials_grants_and_project_parents() {
    let iam = FakeModelIam::start().await;
    iam.set_routes(org(), response());
    let (_dir, path) = credential_file("SERVICE-KEY\n");
    let source = IamModelRouteSource::new(iam.channel(), &path);

    let routes = source.routes(org()).await.expect("routes");

    let set = &routes.set;
    assert_eq!(set.org, org());
    assert_eq!(set.credentials.len(), 2);
    assert_eq!(set.credentials[0].provider, ModelProvider::OpenAiCompatible);
    assert_eq!(set.credentials[0].base_url.as_deref(), Some("https://llm.example.test"));
    assert_eq!(set.credentials[0].generation, 3);
    assert_eq!(set.credentials[1].owner, OwnerScope::Team(id(50)));
    assert_eq!(set.credentials[1].state, RecordState::Disabled);
    // The disabled model stays in the set with its state.
    assert_eq!(set.models.len(), 2);
    assert_eq!(set.models[0].owner, OwnerScope::Org);
    assert_eq!(set.models[0].state, RecordState::Active);
    assert_eq!(set.models[0].prices.input.as_ref().map(|p| p.as_str()), Some("3.5"));
    assert_eq!(set.models[0].prices.output.as_ref().map(|p| p.as_str()), Some("15"));
    assert!(set.models[0].prices.cache_read.is_none());
    assert_eq!(set.models[1].state, RecordState::Disabled);
    assert_eq!(set.grants.len(), 1);
    assert_eq!(set.grants[0].grantee, Grantee::Project(id(60)));
    assert_eq!(set.project_teams.get(&id(60)), Some(&id(50)));
    // A blob for the active credential only. The Debug output shows no bytes.
    assert_eq!(routes.sealed.len(), 1);
    assert_eq!(routes.sealed[&id(1)].as_bytes(), [1, 2, 3]);
    assert!(!format!("{routes:?}").contains("[1, 2, 3]"));
    assert_eq!(iam.calls()[0].org_prn, org_prn(org()));
    assert_eq!(iam.calls()[0].authorization.as_deref(), Some("Bearer SERVICE-KEY"));
}

#[tokio::test]
async fn the_credential_file_is_read_again_for_each_fetch() {
    let iam = FakeModelIam::start().await;
    let (_dir, path) = credential_file("KEY-ONE");
    let source = IamModelRouteSource::new(iam.channel(), &path);
    source.routes(org()).await.expect("first");
    std::fs::write(&path, "KEY-TWO").expect("rotate");
    source.routes(org()).await.expect("second");

    let bearers: Vec<_> = iam.calls().into_iter().map(|c| c.authorization).collect();
    assert_eq!(bearers, [Some("Bearer KEY-ONE".to_owned()), Some("Bearer KEY-TWO".to_owned())]);
}

#[tokio::test]
async fn an_unknown_provider_is_a_decode_error() {
    let iam = FakeModelIam::start().await;
    let mut r = response();
    r.credentials[0].provider = pb::ModelProvider::Unspecified as i32;
    iam.set_routes(org(), r);
    let (_dir, path) = credential_file("K");
    let err = IamModelRouteSource::new(iam.channel(), &path).routes(org()).await.expect_err("decode");
    assert!(matches!(err, SourceError::Decode(_)), "{err:?}");
}

#[tokio::test]
async fn an_unknown_model_state_and_a_foreign_owner_are_decode_errors() {
    let (_dir, path) = credential_file("K");
    for mutate in [
        (|r: &mut pb::GetModelRoutesResponse| r.models[0].state = pb::ModelState::Unspecified as i32) as fn(&mut pb::GetModelRoutesResponse),
        |r| r.models[0].scope_prn = org_prn(Uuid::from_u128(1)),
        |r| r.models[0].created_at = None,
        |r| r.credentials[0].state = pb::ModelState::Unspecified as i32,
        |r| r.credentials[0].scope_prn = org_prn(Uuid::from_u128(1)),
        |r| r.grants[0].grantee_prn = project_prn(Uuid::from_u128(1), id(60)),
    ] {
        let iam = FakeModelIam::start().await;
        let mut r = response();
        mutate(&mut r);
        iam.set_routes(org(), r);
        let err = IamModelRouteSource::new(iam.channel(), &path).routes(org()).await.expect_err("decode");
        assert!(matches!(err, SourceError::Decode(_)), "{err:?}");
    }
}

#[tokio::test]
async fn an_iam_failure_and_a_missing_credential_file_are_unavailable() {
    let iam = FakeModelIam::start().await;
    iam.fail_with(Status::unavailable("down"));
    let (_dir, path) = credential_file("K");
    let err = IamModelRouteSource::new(iam.channel(), &path).routes(org()).await.expect_err("unavailable");
    assert!(matches!(err, SourceError::Unavailable(_)), "{err:?}");

    let missing = path.with_file_name("absent");
    let err = IamModelRouteSource::new(iam.channel(), &missing).routes(org()).await.expect_err("unavailable");
    assert!(matches!(err, SourceError::Unavailable(_)), "{err:?}");
    assert_eq!(iam.call_count(), 1, "no call without a credential");
}

/// An answer over the tonic default decode limit of 4 MiB decodes: the client uses
/// `MODEL_ROUTES_DECODE_LIMIT` (SMA-1014 tracks an org-wide bound).
#[tokio::test]
async fn an_answer_over_four_mebibytes_decodes() {
    const TONIC_DEFAULT_DECODE_LIMIT: usize = 4 * 1024 * 1024;
    const BLOB: usize = 2 * TONIC_DEFAULT_DECODE_LIMIT;
    const _: () = assert!(BLOB < MODEL_ROUTES_DECODE_LIMIT);
    let iam = FakeModelIam::start().await;
    let blob = vec![9_u8; BLOB];
    let mut r = response();
    r.credentials[0] = route_credential(1, org_prn(org()), pb::ModelState::Active, Some(&blob));
    iam.set_routes(org(), r);
    let (_dir, path) = credential_file("K");

    let routes = IamModelRouteSource::new(iam.channel(), &path).routes(org()).await.expect("an answer of 8 MiB decodes");

    assert_eq!(routes.sealed[&id(1)].as_bytes().len(), BLOB);
}
