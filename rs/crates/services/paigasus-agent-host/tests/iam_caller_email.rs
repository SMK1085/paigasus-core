// SPDX-License-Identifier: Apache-2.0

//! `Iam::caller_email` against a fake gRPC IAM (SMA-792). The adapter reads `WhoAmI` with the
//! caller's own credential, and returns the `email` field.

mod support;

use paigasus_agent_host::adapters::iam::{CallerCredential, Iam, IamClient};
use paigasus_agent_host::config::{IamClientConfig, IamTlsConfig};
use support::fake_iam::{FakeIam, serve_grpc};
use uuid::Uuid;

#[tokio::test]
async fn caller_email_sends_the_callers_credential() {
    let iam = FakeIam::new("unused-key", Uuid::from_u128(1));
    iam.set_who_am_i_email("a@b.test");
    let (addr, server) = serve_grpc(iam.clone()).await;
    let client = IamClient::connect(&IamClientConfig {
        grpc_addr: format!("http://{addr}"),
        tls: IamTlsConfig::LoopbackInsecure,
        call_timeout_ms: 2000,
    })
    .expect("connect");

    let email = client.caller_email(&CallerCredential::Bearer("caller-token".into())).await.expect("caller_email");
    assert_eq!(email, "a@b.test");
    assert_eq!(iam.who_am_i_credentials(), vec!["Bearer caller-token".to_owned()]);

    // A service account has no email: the answer is empty.
    iam.set_who_am_i_email("");
    let none = client.caller_email(&CallerCredential::ApiKey("sk-key".into())).await.expect("caller_email");
    assert_eq!(none, "");
    assert_eq!(iam.who_am_i_credentials().last().map(String::as_str), Some("Bearer sk-key"));
    server.abort();
}
