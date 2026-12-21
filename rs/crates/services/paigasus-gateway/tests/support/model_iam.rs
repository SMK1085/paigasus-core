// SPDX-License-Identifier: Apache-2.0
//! SMA-986: the shared fake IAM `ModelService` of the gateway tests (ruling F8). It serves
//! `GetModelRoutes` on a loopback port. A test sets the routes of an org, counts the calls, reads the
//! `authorization` metadata of each call, and makes IAM fail or hang. Later tasks extend it with the
//! other `ModelService` calls and with more scripted behaviour.
//!
//! A test binary uses only part of the interface, so the dead-code lint is off for the whole file.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::model_service_server::{ModelService, ModelServiceServer};
use tonic::transport::{Channel, Endpoint, Server};
use tonic::{Request, Response, Status};
use uuid::Uuid;

/// The PRN of an organization.
pub fn org_prn(org: Uuid) -> String {
    format!("prn:pgs:iam:::organization/{}", org.hyphenated())
}

/// The PRN of a team in `org`.
pub fn team_prn(org: Uuid, team: Uuid) -> String {
    format!("prn:pgs:iam::{}:team/{}", org.hyphenated(), team.hyphenated())
}

/// The PRN of a project in `org`.
pub fn project_prn(org: Uuid, project: Uuid) -> String {
    format!("prn:pgs:iam::{}:project/{}", org.hyphenated(), project.hyphenated())
}

/// One call that reached `GetModelRoutes`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutesCall {
    /// The `org_prn` of the request.
    pub org_prn: String,
    /// The `authorization` metadata of the request, if any.
    pub authorization: Option<String>,
}

/// How the fake answers `GetModelRoutes`.
#[derive(Clone, Debug)]
enum Behavior {
    /// The routes set for the org, or an empty answer.
    Serve,
    /// Every call fails with this status.
    Fail(Status),
    /// Every call waits for ever, after it is recorded.
    Hang,
}

struct State {
    routes: Mutex<HashMap<String, pb::GetModelRoutesResponse>>,
    behavior: Mutex<Behavior>,
    calls: Mutex<Vec<RoutesCall>>,
}

#[derive(Clone)]
struct Fake(Arc<State>);

fn unimplemented<T>() -> Result<Response<T>, Status> {
    Err(Status::unimplemented("not part of this test"))
}

#[tonic::async_trait]
impl ModelService for Fake {
    async fn get_model_routes(&self, request: Request<pb::GetModelRoutesRequest>) -> Result<Response<pb::GetModelRoutesResponse>, Status> {
        let authorization = request.metadata().get("authorization").and_then(|v| v.to_str().ok()).map(str::to_owned);
        let org_prn = request.into_inner().org_prn;
        self.0.calls.lock().unwrap().push(RoutesCall {
            org_prn: org_prn.clone(),
            authorization,
        });
        let behavior = self.0.behavior.lock().unwrap().clone();
        match behavior {
            Behavior::Fail(status) => Err(status),
            Behavior::Hang => std::future::pending().await,
            Behavior::Serve => Ok(Response::new(self.0.routes.lock().unwrap().get(&org_prn).cloned().unwrap_or_default())),
        }
    }

    async fn put_model_credential(&self, _: Request<pb::PutModelCredentialRequest>) -> Result<Response<pb::PutModelCredentialResponse>, Status> {
        unimplemented()
    }
    async fn replace_model_credential_secret(&self, _: Request<pb::ReplaceModelCredentialSecretRequest>) -> Result<Response<pb::ReplaceModelCredentialSecretResponse>, Status> {
        unimplemented()
    }
    async fn delete_model_credential(&self, _: Request<pb::DeleteModelCredentialRequest>) -> Result<Response<pb::DeleteModelCredentialResponse>, Status> {
        unimplemented()
    }
    async fn list_model_credentials(&self, _: Request<pb::ListModelCredentialsRequest>) -> Result<Response<pb::ListModelCredentialsResponse>, Status> {
        unimplemented()
    }
    async fn put_model(&self, _: Request<pb::PutModelRequest>) -> Result<Response<pb::PutModelResponse>, Status> {
        unimplemented()
    }
    async fn delete_model(&self, _: Request<pb::DeleteModelRequest>) -> Result<Response<pb::DeleteModelResponse>, Status> {
        unimplemented()
    }
    async fn list_models(&self, _: Request<pb::ListModelsRequest>) -> Result<Response<pb::ListModelsResponse>, Status> {
        unimplemented()
    }
    async fn put_model_grant(&self, _: Request<pb::PutModelGrantRequest>) -> Result<Response<pb::PutModelGrantResponse>, Status> {
        unimplemented()
    }
    async fn delete_model_grant(&self, _: Request<pb::DeleteModelGrantRequest>) -> Result<Response<pb::DeleteModelGrantResponse>, Status> {
        unimplemented()
    }
    async fn list_model_grants(&self, _: Request<pb::ListModelGrantsRequest>) -> Result<Response<pb::ListModelGrantsResponse>, Status> {
        unimplemented()
    }
    async fn list_available_models(&self, _: Request<pb::ListAvailableModelsRequest>) -> Result<Response<pb::ListAvailableModelsResponse>, Status> {
        unimplemented()
    }
}

/// A running fake IAM on `127.0.0.1`. The server task ends with the test runtime.
pub struct FakeModelIam {
    pub addr: std::net::SocketAddr,
    state: Arc<State>,
}

impl FakeModelIam {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let state = Arc::new(State {
            routes: Mutex::default(),
            behavior: Mutex::new(Behavior::Serve),
            calls: Mutex::default(),
        });
        let svc = ModelServiceServer::new(Fake(Arc::clone(&state)));
        tokio::spawn(async move {
            Server::builder()
                .add_service(svc)
                .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
                .await
                .expect("serve");
        });
        Self { addr, state }
    }

    /// A lazy channel to the fake.
    pub fn channel(&self) -> Channel {
        Endpoint::from_shared(format!("http://{}", self.addr)).expect("uri").connect_lazy()
    }

    /// Set the answer of `GetModelRoutes` for `org`. An org with no routes gets an empty answer.
    pub fn set_routes(&self, org: Uuid, routes: pb::GetModelRoutesResponse) {
        self.state.routes.lock().unwrap().insert(org_prn(org), routes);
    }

    /// Make every later `GetModelRoutes` call fail with `status`.
    pub fn fail_with(&self, status: Status) {
        *self.state.behavior.lock().unwrap() = Behavior::Fail(status);
    }

    /// Make every later `GetModelRoutes` call wait for ever.
    pub fn hang(&self) {
        *self.state.behavior.lock().unwrap() = Behavior::Hang;
    }

    /// Serve the routes again after `fail_with` or `hang`.
    pub fn serve(&self) {
        *self.state.behavior.lock().unwrap() = Behavior::Serve;
    }

    /// The `GetModelRoutes` calls so far, oldest first.
    pub fn calls(&self) -> Vec<RoutesCall> {
        self.state.calls.lock().unwrap().clone()
    }

    /// The number of `GetModelRoutes` calls so far.
    pub fn call_count(&self) -> usize {
        self.state.calls.lock().unwrap().len()
    }
}
