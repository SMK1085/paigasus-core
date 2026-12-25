// SPDX-License-Identifier: Apache-2.0

//! SMA-995: the gateway reads the credentials of a scope with the CALLER's token, never with its
//! own service credential. IAM then proves that the caller can read the scope.

mod support;

use std::time::Duration;

use paigasus_gateway::adapters::iam::client::{CallerCredential, CredentialSummary, Iam, IamClient, IamError};
use paigasus_gateway::config::{IamClientConfig, IamTlsConfig};
use paigasus_iam_core::model_registry::RecordState;
use paigasus_proto::paigasus::iam::v1 as pb;
use support::model_iam::{FakeModelIam, team_prn};
use uuid::Uuid;

/// A client of the fake, with a service credential in its config, as a deployed gateway has one.
async fn client(iam: &FakeModelIam, service_credential_file: &std::path::Path) -> IamClient {
    std::fs::write(service_credential_file, "gateway-service-credential\n").expect("write");
    let cfg = IamClientConfig {
        grpc_addr: format!("http://{}", iam.addr),
        tls: IamTlsConfig::LoopbackInsecure,
        service_credential_file: Some(service_credential_file.to_str().expect("utf-8").to_owned()),
        call_timeout_ms: Duration::from_secs(10).as_millis() as u64,
    };
    IamClient::connect(&cfg).await.expect("lazy connect")
}

fn row(id: &str, state: i32, generation: i64) -> pb::ModelCredential {
    pb::ModelCredential {
        id: id.to_owned(),
        state,
        generation,
        ..Default::default()
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("paigasus-gw-{name}-{}", std::process::id()))
}

#[tokio::test]
async fn list_model_credentials_sends_the_callers_token_and_the_scope() {
    let iam = FakeModelIam::start().await;
    let (first, second) = (Uuid::from_u128(1), Uuid::from_u128(2));
    iam.set_credentials(Ok(vec![
        row(&first.to_string(), pb::ModelState::Active as i32, 1),
        row(&second.to_string(), pb::ModelState::Disabled as i32, 7),
    ]));
    let file = scratch("caller-token");
    let client = client(&iam, &file).await;
    let scope = team_prn(Uuid::from_u128(10), Uuid::from_u128(11));
    let ids = paigasus_observability::RequestIds {
        request_id: Uuid::from_u128(3),
        correlation_id: Uuid::from_u128(4),
    };

    let summaries = paigasus_observability::correlation::scope_for_test(ids, client.list_model_credentials(&CallerCredential::ApiKey("caller-key".into()), &scope))
        .await
        .expect("an answer");
    std::fs::remove_file(&file).expect("remove");

    assert_eq!(
        summaries,
        vec![
            CredentialSummary {
                id: first,
                state: RecordState::Active,
                generation: 1
            },
            CredentialSummary {
                id: second,
                state: RecordState::Disabled,
                generation: 7
            },
        ]
    );
    let calls = iam.credential_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].authorization.as_deref(), Some("Bearer caller-key"));
    assert_eq!(calls[0].scope_prn, scope);
    assert_eq!(calls[0].correlation_id, Some(ids.correlation_id.to_string()));
}

#[tokio::test]
async fn a_malformed_credential_row_is_an_error() {
    let iam = FakeModelIam::start().await;
    let file = scratch("malformed-row");
    let client = client(&iam, &file).await;
    let good = Uuid::from_u128(1).to_string();
    let active = pb::ModelState::Active as i32;
    for bad in [row("not-a-uuid", active, 1), row(&good, pb::ModelState::Unspecified as i32, 1), row(&good, 99, 1)] {
        // A good row before the bad one: the whole answer fails, and no row is dropped in silence.
        iam.set_credentials(Ok(vec![row(&good, active, 1), bad.clone()]));
        let err = client.list_model_credentials(&CallerCredential::Bearer("tok".into()), "s").await.expect_err("a malformed row");
        match err {
            IamError::Rpc(status) => assert_eq!(status.code(), tonic::Code::Internal, "{bad:?}: {status:?}"),
            other => panic!("expected IamError::Rpc, got {other:?}"),
        }
    }
    std::fs::remove_file(&file).expect("remove");
}

#[tokio::test]
async fn a_refusal_of_iam_keeps_its_code() {
    let iam = FakeModelIam::start().await;
    let file = scratch("refusal");
    let client = client(&iam, &file).await;
    iam.set_credentials(Err(tonic::Status::permission_denied("no")));
    let err = client.list_model_credentials(&CallerCredential::Bearer("tok".into()), "s").await.expect_err("a refusal");
    std::fs::remove_file(&file).expect("remove");
    match err {
        IamError::Rpc(status) => assert_eq!(status.code(), tonic::Code::PermissionDenied, "{status:?}"),
        other => panic!("expected IamError::Rpc, got {other:?}"),
    }
}
