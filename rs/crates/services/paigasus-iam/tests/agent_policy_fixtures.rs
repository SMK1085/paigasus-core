// SPDX-License-Identifier: Apache-2.0

//! The compiled agent policy fixtures of the agent host (SMA-793 Task 7). Each file in
//! `paigasus-agent-host/tests/fixtures/agent_policies/` holds one real answer of
//! `GetCompiledAgentPolicies`. The agent host tests read the files through a fake IAM. This test
//! makes the files drift-proof: it asks IAM again and compares the bytes. Set
//! `UPDATE_AGENT_POLICY_FIXTURES=1` to write the files instead of comparing them.
//! Docker-gated like the other gRPC suites.

mod support;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use paigasus_iam::adapters::grpc;
use paigasus_iam_core::PrincipalId;
use paigasus_iam_core::tool_policy::{STARTER_TOOL_POLICY_SOURCE, tenant_schema_json};
use paigasus_kernel::Prn;
use paigasus_kernel::agent_policy::DEFAULT_AGENT_POLICY;
use paigasus_proto::paigasus::iam::v1::tool_policy_service_client::ToolPolicyServiceClient;
use paigasus_proto::paigasus::iam::v1::{GetCompiledAgentPoliciesRequest, PutAgentPolicySetRequest, put_agent_policy_set_response};
use support::{accepted_result, fake_compiler_script};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tonic::Request;

const TEST_TOOL: &str = "test_external_write";

fn permit_unattended() -> String {
    format!("@id(\"test-unattended\")\npermit(principal, action == Pgs::Agents::Action::\"InvokeToolUnattended\", resource) when {{ context.tool == \"{TEST_TOOL}\" }};\n")
}

fn forbid_invoke() -> String {
    format!("@id(\"test-forbid\")\nforbid(principal, action == Pgs::Agents::Action::\"InvokeTool\", resource) when {{ context.tool == \"{TEST_TOOL}\" }};\n")
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../paigasus-agent-host/tests/fixtures/agent_policies")
}

fn authed<T>(msg: T, token: &str) -> Request<T> {
    let mut req = Request::new(msg);
    support::grpc_bearer(&mut req, token);
    req
}

/// The fixture bytes. The key order is fixed and the file ends with a newline.
fn fixture_bytes(version: u64, cedar: &str, schema_revision: u32) -> String {
    let cedar = serde_json::to_string(cedar).expect("a string is JSON");
    format!("{{\n  \"version\": {version},\n  \"cedar\": {cedar},\n  \"schema_revision\": {schema_revision}\n}}\n")
}

fn check_or_write(name: &str, bytes: &str, update: bool) {
    let path = fixture_dir().join(name);
    if update {
        std::fs::create_dir_all(path.parent().unwrap()).expect("make the fixture directory");
        std::fs::write(&path, bytes).expect("write the fixture");
    } else {
        let committed = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        assert_eq!(committed, bytes, "{name} differs from the IAM output; run with UPDATE_AGENT_POLICY_FIXTURES=1 to write it");
    }
}

#[tokio::test]
async fn the_agent_policy_fixtures_match_iam_output() {
    let update = std::env::var("UPDATE_AGENT_POLICY_FIXTURES").is_ok_and(|v| v == "1");
    let Some((_node, db)) = support::start_migrated_postgres().await else { return };
    let dir = TempDir::new().expect("tempdir");
    let path = fake_compiler_script(dir.path(), &accepted_result(STARTER_TOOL_POLICY_SOURCE, &tenant_schema_json(&[])));
    let (state, idp) = support::state_with_tool_policies(db, true, &path).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let router = grpc::router(state.clone(), Duration::from_secs(10)).await;
    let server = tokio::spawn(async move {
        router.serve_with_incoming(incoming).await.unwrap();
    });
    let ch = tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap();
    let mut client = ToolPolicyServiceClient::new(ch);
    let admin = idp.bearer("fx-admin", Some("fx-admin@example.com"), "paigasus", 3600);
    let admin_prn = support::provision_platform_admin(&state, &admin).await;
    let org_prn = state
        .orgs
        .create(&PrincipalId::from_prn(Prn::parse(&admin_prn).unwrap()), "acme", "Acme")
        .await
        .expect("create the organization")
        .organization
        .id
        .canonical();

    let steps: [(&str, Option<String>); 3] = [
        ("default.json", None),
        ("unattended.json", Some(format!("{DEFAULT_AGENT_POLICY}{}", permit_unattended()))),
        ("forbidden.json", Some(format!("{DEFAULT_AGENT_POLICY}{}{}", permit_unattended(), forbid_invoke()))),
    ];
    let mut version = 0u64;
    for (name, source) in steps {
        if let Some(source) = source {
            let out = client
                .put_agent_policy_set(authed(
                    PutAgentPolicySetRequest {
                        org_prn: org_prn.clone(),
                        source,
                        expected_version: version,
                    },
                    &admin,
                ))
                .await
                .expect("the put is answered")
                .into_inner();
            match out.result {
                Some(put_agent_policy_set_response::Result::Accepted(v)) => version = v.version,
                other => panic!("not accepted: {other:?}"),
            }
        }
        let got = client
            .get_compiled_agent_policies(authed(GetCompiledAgentPoliciesRequest { org_prn: org_prn.clone() }, &admin))
            .await
            .expect("get compiled is served")
            .into_inner();
        assert_eq!(got.version, version, "{name}");
        check_or_write(name, &fixture_bytes(got.version, &got.cedar, got.schema_revision), update);
    }
    server.abort();
}
