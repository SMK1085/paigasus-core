// SPDX-License-Identifier: Apache-2.0

//! The gateway process with its usage service, for the tests of SMA-1158: a fake IAM that knows an
//! administrator, a member, an API key, one team and one project, and a client of `UsageService`.

// Not each test binary that includes this module uses each helper.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use paigasus_iam_core::model_registry::OwnerScope;
use paigasus_proto::paigasus::gateway::v1 as pb;
use paigasus_proto::paigasus::gateway::v1::usage_service_client::UsageServiceClient;
use paigasus_proto::paigasus::iam::v1 as iam_pb;
use prost::Message;
use tempfile::TempDir;
use tonic::transport::Channel;
use uuid::Uuid;

use super::gateway_process::{Gateway, ORG, closed_addr};
use super::model_iam::{FakeModelIam, RoutesBuilder, TEST_PRIVATE_KEY, org_prn, project_prn, team_prn};

/// A second organization, with no person of the tests.
pub const OTHER: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000b2);
/// The team and the project of [`ORG`] that IAM stores.
pub const TEAM: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000c3);
pub const PROJECT: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000d4);

/// The bearer values of the three callers.
pub const KEY: &str = "caller-key";
pub const ADMIN: &str = "admin";
pub const MEMBER: &str = "member";

pub fn principal(n: u128) -> String {
    format!("prn:pgs:iam:::principal/{}", Uuid::from_u128(n))
}

pub fn key_principal() -> String {
    principal(5)
}

pub fn admin_principal() -> String {
    principal(6)
}

pub fn member_principal() -> String {
    principal(7)
}

/// The id of the API key [`KEY`]. IAM gives a UUID, and a record holds no other key id.
pub const KEY_ID: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000e5);

/// One unary gRPC answer: a message, or a status with no message.
fn answer(outcome: Result<Vec<u8>, i32>) -> axum::response::Response {
    let builder = axum::response::Response::builder().header("content-type", "application/grpc");
    let response = match outcome {
        Ok(message) => {
            let mut frame = vec![0u8];
            frame.extend(u32::try_from(message.len()).expect("a short message").to_be_bytes());
            frame.extend(message);
            builder.header("grpc-status", "0").body(axum::body::Body::from(frame))
        }
        Err(code) => builder.header("grpc-status", code.to_string()).body(axum::body::Body::empty()),
    };
    response.expect("a response")
}

fn unary<Req: Message + Default + 'static, Res: Message + 'static>(routes: axum::Router, path: &'static str, call: fn(Req) -> Result<Res, i32>) -> axum::Router {
    routes.route(
        path,
        axum::routing::post(move |body: Bytes| async move {
            let request = Req::decode(&body[5..]).expect("a request message");
            answer(call(request).map(|message| message.encode_to_vec()))
        }),
    )
}

const UNAUTHENTICATED: i32 = 16;
const NOT_FOUND: i32 = 5;
const INVALID_ARGUMENT: i32 = 3;

/// A stored node: the answer only for its stored PRN. A PRN with another organization is a
/// mismatch, as in IAM.
fn stored(asked: &str, id: Uuid, stored: String) -> Result<(String, String), i32> {
    if asked == stored {
        Ok((stored, org_prn(ORG)))
    } else if asked.ends_with(&id.to_string()) {
        Err(INVALID_ARGUMENT)
    } else {
        Err(NOT_FOUND)
    }
}

/// The questions that the fake IAM denied. IAM writes one audit record for each. nextest runs each
/// test in its own process, so the count is the count of one test.
pub static DENIED: AtomicUsize = AtomicUsize::new(0);

/// IAM for the gateway: `/readyz`, the chat calls of the key of [`ORG`] and the usage reads.
pub async fn fake_iam() -> FakeModelIam {
    let (_reporter, health) = tonic_health::server::health_reporter();
    let mut routes = tonic::service::Routes::new(health).into_axum_router();
    routes = unary(routes, "/paigasus.iam.v1.AuthnService/IntrospectApiKey", |request: iam_pb::IntrospectApiKeyRequest| {
        if request.token != KEY {
            return Err(UNAUTHENTICATED);
        }
        Ok(iam_pb::IntrospectApiKeyResponse {
            principal_prn: key_principal(),
            status: "active".to_owned(),
            key_id: KEY_ID.to_string(),
            scope_prn: org_prn(ORG),
            ..Default::default()
        })
    });
    routes = unary(routes, "/paigasus.iam.v1.AuthnService/Introspect", |request: iam_pb::IntrospectRequest| {
        let principal_prn = match request.token.as_str() {
            t if t.starts_with(ADMIN) => admin_principal(),
            MEMBER => member_principal(),
            _ => return Err(UNAUTHENTICATED),
        };
        // IAM gives each member the role grant that their rights come from.
        let role_key = if principal_prn == admin_principal() { "org_admin" } else { "org_member" };
        let role_grants = vec![iam_pb::RoleGrantRef {
            scope_prn: org_prn(ORG),
            role_key: role_key.to_owned(),
        }];
        Ok(iam_pb::IntrospectResponse {
            principal_prn,
            status: "active".to_owned(),
            role_grants,
            ..Default::default()
        })
    });
    // The administrator stands for a role that allows `ReadUsage` on each PRN, also a forged one:
    // IAM does not check the organization slot there.
    routes = unary(routes, "/paigasus.iam.v1.AuthorizationService/IsAuthorized", |request: iam_pb::IsAuthorizedRequest| {
        let allowed = match request.principal_prn {
            ref p if *p == member_principal() => request.action == "ReadOwnUsage" && request.resource_prn == org_prn(ORG),
            ref p if *p == admin_principal() => true,
            ref p => *p == key_principal(),
        };
        if !allowed {
            DENIED.fetch_add(1, Ordering::SeqCst);
        }
        Ok(iam_pb::IsAuthorizedResponse { allowed, ..Default::default() })
    });
    routes = unary(routes, "/paigasus.iam.v1.TenancyService/GetTeam", |request: iam_pb::GetTeamRequest| {
        let (prn, org_prn) = stored(&request.prn, TEAM, team_prn(ORG, TEAM))?;
        Ok(iam_pb::GetTeamResponse {
            team: Some(iam_pb::Team { prn, org_prn, ..Default::default() }),
        })
    });
    routes = unary(routes, "/paigasus.iam.v1.TenancyService/GetProject", |request: iam_pb::GetProjectRequest| {
        let (prn, org_prn) = stored(&request.prn, PROJECT, project_prn(ORG, PROJECT))?;
        Ok(iam_pb::GetProjectResponse {
            project: Some(iam_pb::Project { prn, org_prn, ..Default::default() }),
        })
    });
    let iam = FakeModelIam::start_with(tonic::service::Routes::from(routes)).await;
    let mut models = RoutesBuilder::new(ORG);
    let credential = models.credential(OwnerScope::Org, None, "sk-vendor-key-of-the-test");
    models.model(OwnerScope::Org, "chat", "vendor-chat", credential);
    iam.set_routes(ORG, models);
    iam
}

/// The `[usage]` tables for a Postgres store at `database_url`. No retention: the seeded records
/// have a fixed date, and the boot tick of a gateway deletes records that are older than the
/// retention.
pub fn usage_tables(database_url: &str) -> String {
    format!("[usage]\nenabled = true\n[usage.store]\nkind = \"postgres\"\ndatabase_url = \"{database_url}\"\nrecord_retention_months = 0\nrollup_retention_months = 0\n")
}

pub struct UsageGateway {
    pub gateway: Gateway,
    pub grpc: SocketAddr,
}

/// A gateway with `top` before the tables of its file and `tables` at its end. `{grpc}` in `top`
/// is a free address, the `grpc` field.
pub async fn spawn(top: &str, tables: &str, iam: &FakeModelIam, upstream: &str) -> UsageGateway {
    spawn_with_env(top, tables, iam, upstream, &[]).await
}

/// [`spawn`] with more environment variables.
pub async fn spawn_with_env(top: &str, tables: &str, iam: &FakeModelIam, upstream: &str, env: &[(&str, &str)]) -> UsageGateway {
    let dir = TempDir::new().unwrap();
    let file = |name: &str, bytes: &[u8]| -> String {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).expect("write");
        path.to_str().map(str::to_owned).expect("utf-8")
    };
    let iam_key = file("iam-key", b"iam-credential-of-the-test");
    let model_key = file("model-key", &TEST_PRIVATE_KEY);
    let addr = closed_addr().await;
    let grpc = closed_addr().await;
    let top = top.replace("{grpc}", &grpc.to_string());
    let iam = iam.addr;
    let text = format!(
        r#"
        http_addr = "{addr}"
        log_level = "debug"
        {top}
        [upstream.openai]
        base_url = "{upstream}"
        [model_credentials]
        private_key_files = ["{model_key}"]
        [iam]
        grpc_addr = "http://{iam}"
        service_credential_file = "{iam_key}"
        tls = {{ mode = "loopback_insecure" }}
{tables}
        "#
    );
    UsageGateway {
        gateway: Gateway::start_with_env(dir, addr, &text, env),
        grpc,
    }
}

/// [`spawn`] with the listener and a store at `database_url`.
pub async fn spawn_serving(database_url: &str, iam: &FakeModelIam, upstream: &str) -> UsageGateway {
    spawn("grpc_addr = \"{grpc}\"", &usage_tables(database_url), iam, upstream).await
}

impl UsageGateway {
    pub async fn client(&self) -> UsageServiceClient<Channel> {
        let endpoint = tonic::transport::Endpoint::from_shared(format!("http://{}", self.grpc)).expect("an endpoint");
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(channel) = endpoint.connect().await {
                return UsageServiceClient::new(channel);
            }
            assert!(Instant::now() < deadline, "no usage listener: {}", self.gateway.log());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub async fn metrics(&self) -> String {
        let url = format!("{}/metrics", self.gateway.url);
        self.gateway.http.get(url).send().await.expect("metrics").text().await.expect("text")
    }

    pub async fn until_metric(&self, line: &str) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let text = self.metrics().await;
            if text.lines().any(|l| l == line) {
                return;
            }
            assert!(Instant::now() < deadline, "{line}: {text}\n{}", self.gateway.log());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Ready, and the store is migrated.
    pub async fn wait_store(&mut self) {
        self.gateway.wait_ready().await;
        self.until_metric("gateway_usage_store_up 1").await;
    }

    pub async fn capabilities(&self) -> String {
        let url = format!("{}/v1/service-info", self.gateway.url);
        let answer = self.gateway.http.get(url).bearer_auth(KEY).send().await.expect("service info");
        answer.text().await.expect("text")
    }

    /// Sends `SIGTERM` to the process that this test started, and waits for its end.
    pub async fn stop(&mut self, within: Duration) -> std::process::ExitStatus {
        let sent = std::process::Command::new("kill").arg("-TERM").arg(self.gateway.child.id().to_string()).status().expect("kill");
        assert!(sent.success());
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = self.gateway.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "the gateway did not stop: {}", self.gateway.log());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// `message` with the bearer `token`.
pub fn bearer<T>(token: &str, message: T) -> tonic::Request<T> {
    let mut request = tonic::Request::new(message);
    request.metadata_mut().insert("authorization", format!("Bearer {token}").parse().expect("a header value"));
    request
}

/// December 2026, the month of the seeded records and of no record of a test call.
pub fn december() -> (Option<prost_types::Timestamp>, Option<prost_types::Timestamp>) {
    let at = |seconds| Some(prost_types::Timestamp { seconds, nanos: 0 });
    (at(1_796_083_200), at(1_798_761_600))
}

/// The last day and the next one.
pub fn today() -> (Option<prost_types::Timestamp>, Option<prost_types::Timestamp>) {
    let now = i64::try_from(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("after 1970").as_secs()).expect("a time");
    let at = |seconds| Some(prost_types::Timestamp { seconds, nanos: 0 });
    (at(now - 86_400), at(now + 86_400))
}

pub fn report_of(scope_prn: String, (since, until): (Option<prost_types::Timestamp>, Option<prost_types::Timestamp>)) -> pb::GetUsageReportRequest {
    pb::GetUsageReportRequest {
        scope_prn,
        since,
        until,
        ..Default::default()
    }
}

pub fn records_of(scope_prn: String, (since, until): (Option<prost_types::Timestamp>, Option<prost_types::Timestamp>)) -> pb::ListUsageRecordsRequest {
    pb::ListUsageRecordsRequest {
        scope_prn,
        since,
        until,
        ..Default::default()
    }
}
