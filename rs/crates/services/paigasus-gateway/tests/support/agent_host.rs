// SPDX-License-Identifier: Apache-2.0
//! SMA-1063: a fake agent host. It serves only `AgentRouteService.ListAgentRoutes` on a loopback port,
//! with a scripted answer, and records each call. The real server is in the crate `paigasus-agent-host`.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::agent_route_service_server::{AgentRouteService, AgentRouteServiceServer};
use tonic::transport::Server;
use tonic::{Request, Response, Status};
use uuid::Uuid;

/// One recorded call.
#[derive(Clone, Debug)]
pub struct RoutesCall {
    pub org_prn: String,
    pub accepts_sealed_credentials: bool,
    pub authorization: Option<String>,
}

#[derive(Clone)]
enum Answer {
    Routes(Vec<pb::AgentRoute>),
    Fail(Status),
    Hang,
}

#[derive(Clone)]
struct Fake {
    answer: Arc<Mutex<Answer>>,
    calls: Arc<Mutex<Vec<RoutesCall>>>,
}

#[tonic::async_trait]
impl AgentRouteService for Fake {
    async fn list_agent_routes(&self, request: Request<pb::ListAgentRoutesRequest>) -> Result<Response<pb::ListAgentRoutesResponse>, Status> {
        let authorization = request.metadata().get("authorization").and_then(|v| v.to_str().ok()).map(str::to_owned);
        let message = request.into_inner();
        self.calls.lock().unwrap().push(RoutesCall {
            org_prn: message.org_prn,
            accepts_sealed_credentials: message.accepts_sealed_credentials,
            authorization,
        });
        let answer = self.answer.lock().unwrap().clone();
        match answer {
            Answer::Routes(routes) => Ok(Response::new(pb::ListAgentRoutesResponse { routes })),
            Answer::Fail(status) => Err(status),
            Answer::Hang => std::future::pending().await,
        }
    }
}

/// A running fake. [`FakeAgentHost::stop`] ends it and closes its connections.
pub struct FakeAgentHost {
    pub addr: SocketAddr,
    fake: Fake,
    task: tokio::task::JoinHandle<()>,
    stop: tokio::sync::oneshot::Sender<()>,
}

impl FakeAgentHost {
    pub async fn start() -> Self {
        Self::start_at(SocketAddr::from(([127, 0, 0, 1], 0))).await
    }

    pub async fn start_at(addr: SocketAddr) -> Self {
        let listener = tokio::net::TcpListener::bind(addr).await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let fake = Fake {
            answer: Arc::new(Mutex::new(Answer::Routes(Vec::new()))),
            calls: Arc::default(),
        };
        let svc = AgentRouteServiceServer::new(fake.clone());
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            Server::builder()
                .add_service(svc)
                .serve_with_incoming_shutdown(tokio_stream::wrappers::TcpListenerStream::new(listener), async {
                    let _ = stopped.await;
                })
                .await
                .expect("serve");
        });
        Self { addr, fake, task, stop }
    }

    pub fn serve(&self, routes: Vec<pb::AgentRoute>) {
        *self.fake.answer.lock().unwrap() = Answer::Routes(routes);
    }

    pub fn fail_with(&self, status: Status) {
        *self.fake.answer.lock().unwrap() = Answer::Fail(status);
    }

    pub fn hang(&self) {
        *self.fake.answer.lock().unwrap() = Answer::Hang;
    }

    pub fn calls(&self) -> Vec<RoutesCall> {
        self.fake.calls.lock().unwrap().clone()
    }

    pub async fn stop(self) {
        let _ = self.stop.send(());
        self.task.await.expect("a clean stop");
    }
}

/// An AG-UI route of `org` that permits interactive calls.
pub fn route(org: Uuid, label: &str) -> pb::AgentRoute {
    pb::AgentRoute {
        agent_prn: format!("prn:pgs:agents::{org}:agent/{}", Uuid::from_u128(0xa6e47)),
        label: label.to_owned(),
        description: "a test agent".to_owned(),
        url: "https://agent.example.test/invocations".to_owned(),
        protocol: pb::ExternalAgentProtocol::AgUi as i32,
        protocol_version: String::new(),
        route_generation: 1,
        entry_paths: vec![pb::AgentEntryPath::Interactive as i32],
        allow_system_messages: false,
        sealed_credential: None,
    }
}
