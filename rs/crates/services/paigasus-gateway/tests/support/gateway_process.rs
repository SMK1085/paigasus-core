// SPDX-License-Identifier: Apache-2.0

//! The gateway as a process, with a fake IAM and a fake upstream (SMA-1063, SMA-1148).

use std::io::Read as _;
use std::net::SocketAddr;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use axum::http::StatusCode;
use paigasus_iam_core::model_registry::OwnerScope;
use paigasus_proto::paigasus::iam::v1 as iam_pb;
use prost::Message as _;
use tempfile::TempDir;
use uuid::Uuid;

use super::MockOpenAi;
use super::model_iam::{FakeModelIam, RoutesBuilder, org_prn};

/// The organization of the key of [`fake_iam`].
pub const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);

/// One unary gRPC answer, for the calls of the services that [`FakeModelIam`] does not have.
fn grpc(message: Vec<u8>) -> axum::response::Response {
    let mut frame = vec![0u8];
    frame.extend(u32::try_from(message.len()).expect("a short message").to_be_bytes());
    frame.extend(message);
    axum::response::Response::builder()
        .header("content-type", "application/grpc")
        .header("grpc-status", "0")
        .body(axum::body::Body::from(frame))
        .expect("a response")
}

/// A loopback address that refuses connections.
pub async fn closed_addr() -> SocketAddr {
    tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind").local_addr().expect("addr")
}

/// IAM as the gateway needs it for `/readyz` and for a chat call of an org key of [`ORG`].
pub async fn fake_iam() -> FakeModelIam {
    let (_reporter, health) = tonic_health::server::health_reporter();
    let mut routes = tonic::service::Routes::new(health).into_axum_router();
    let key = iam_pb::IntrospectApiKeyResponse {
        principal_prn: format!("prn:pgs:iam:::principal/{}", Uuid::from_u128(5)),
        status: "active".to_owned(),
        key_id: "key-1".to_owned(),
        scope_prn: org_prn(ORG),
        ..Default::default()
    };
    let allowed = iam_pb::IsAuthorizedResponse { allowed: true, ..Default::default() };
    for (path, answer) in [
        ("/paigasus.iam.v1.AuthnService/IntrospectApiKey", key.encode_to_vec()),
        ("/paigasus.iam.v1.AuthorizationService/IsAuthorized", allowed.encode_to_vec()),
    ] {
        routes = routes.route(path, axum::routing::post(move || async move { grpc(answer) }));
    }
    let iam = FakeModelIam::start_with(tonic::service::Routes::from(routes)).await;
    let mut models = RoutesBuilder::new(ORG);
    let credential = models.credential(OwnerScope::Org, None, "sk-vendor-key-of-the-test");
    models.model(OwnerScope::Org, "chat", "vendor-chat", credential);
    iam.set_routes(ORG, models);
    iam
}

/// The gateway process. The drop kills it.
pub struct Gateway {
    pub child: Child,
    pub url: String,
    pub dir: TempDir,
    pub http: reqwest::Client,
}

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Gateway {
    /// Writes `toml`, whose `http_addr` is `addr`, into `dir` and starts the gateway there.
    pub fn start(dir: TempDir, addr: SocketAddr, toml: &str) -> Self {
        Self::start_with_env(dir, addr, toml, &[])
    }

    /// [`Gateway::start`] with more environment variables.
    pub fn start_with_env(dir: TempDir, addr: SocketAddr, toml: &str, env: &[(&str, &str)]) -> Self {
        std::fs::write(dir.path().join("gateway.toml"), toml).unwrap();
        let log = std::fs::File::create(dir.path().join("log")).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_paigasus-gateway"))
            .current_dir(dir.path())
            .envs(env.iter().copied())
            .stdout(log.try_clone().unwrap())
            .stderr(Stdio::from(log))
            .spawn()
            .expect("start the gateway");
        Self {
            child,
            url: format!("http://{addr}"),
            dir,
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
        }
    }

    pub fn log(&self) -> String {
        let mut text = String::new();
        std::fs::File::open(self.dir.path().join("log")).unwrap().read_to_string(&mut text).unwrap();
        text
    }

    pub async fn wait_ready(&mut self) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(answer) = self.http.get(format!("{}/readyz", self.url)).send().await
                && answer.status() == StatusCode::OK
            {
                return;
            }
            assert!(self.child.try_wait().unwrap().is_none(), "the gateway stopped: {}", self.log());
            assert!(std::time::Instant::now() < deadline, "/readyz is not 200: {}", self.log());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub async fn chat(&self) -> StatusCode {
        self.chat_with(r#"{"model":"chat","messages":[{"role":"user","content":"hi"}]}"#).await
    }

    /// A chat call of the API key with `body`.
    pub async fn chat_with(&self, body: &'static str) -> StatusCode {
        self.http
            .post(format!("{}/v1/chat/completions", self.url))
            .header("authorization", "Bearer caller-key")
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .expect("an answer")
            .status()
    }
}

pub async fn upstream() -> MockOpenAi {
    MockOpenAi::spawn_json(
        StatusCode::OK,
        r#"{"id":"c","object":"chat.completion","created":1,"model":"vendor-chat","choices":[{"index":0,"message":{"role":"assistant","content":"hi"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#,
    )
    .await
}
