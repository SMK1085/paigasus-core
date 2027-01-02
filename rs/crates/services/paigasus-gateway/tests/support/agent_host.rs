// SPDX-License-Identifier: Apache-2.0
//! SMA-1063: a fake agent host on a loopback port. It serves `AgentRouteService.ListAgentRoutes`,
//! `ListAgentRouteChanges` (SMA-1175) and the two reseal calls of `ExternalAgentService` (SMA-1045), with
//! scripted answers, and records each call, by its kind. The real server is in the crate `paigasus-agent-host`.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::agent_route_service_server::{AgentRouteService, AgentRouteServiceServer};
use paigasus_proto::paigasus::agents::v1::external_agent_service_server::{ExternalAgentService, ExternalAgentServiceServer};
use tonic::transport::Server;
use tonic::{Request, Response, Status};
use uuid::Uuid;

use super::model_iam::{ResealListCall, Script, Scripted, play};

/// One recorded call.
#[derive(Clone, Debug)]
pub struct RoutesCall {
    pub org_prn: String,
    pub accepts_sealed_credentials: bool,
    pub authorization: Option<String>,
}

/// One recorded `ListAgentRouteChanges` call.
#[derive(Clone, Debug)]
pub struct ChangesCall {
    pub epoch: String,
    pub after_seq: i64,
    pub authorization: Option<String>,
}

/// One call that reached `ResealExternalAgentCredential`. The `Debug` of the request hides the blob.
#[derive(Clone)]
pub struct AgentResealCall {
    pub request: pb::ResealExternalAgentCredentialRequest,
    /// The `authorization` metadata of the request, if any.
    pub authorization: Option<String>,
}

/// One call that reached `ClaimAgentProbes`.
#[derive(Clone, Debug)]
pub struct ClaimCall {
    pub max: u32,
    pub kinds: Vec<i32>,
    pub authorization: Option<String>,
}

/// The probe work of the fake and what the gateway sent about it.
struct Probes {
    due: Vec<pb::AgentProbe>,
    /// The answer of the two probe calls when it is set. At the start, the fake has no probe calls.
    failure: Option<Status>,
    /// `ReportAgentObservations` gives no answer.
    hang_reports: bool,
    /// The report calls that reached the fake, with the ones that got no answer.
    report_calls: usize,
    claims: Vec<ClaimCall>,
    reports: Vec<pb::AgentObservationReport>,
}

impl Default for Probes {
    fn default() -> Self {
        Self {
            due: Vec::new(),
            failure: Some(Status::unimplemented("not part of this test")),
            hang_reports: false,
            report_calls: 0,
            claims: Vec::new(),
            reports: Vec::new(),
        }
    }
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
    /// The `epoch` and `as_of_seq` of each routes answer.
    numbers: Arc<Mutex<(String, i64)>>,
    /// At the start, the fake is an agent host that has no `ListAgentRouteChanges`.
    changes_answer: Arc<Mutex<Result<pb::ListAgentRouteChangesResponse, Status>>>,
    changes_calls: Arc<Mutex<Vec<ChangesCall>>>,
    reseal_lists: Arc<Script<pb::ListExternalAgentCredentialsToResealResponse>>,
    reseals: Arc<Script<pb::ResealExternalAgentCredentialResponse>>,
    reseal_list_calls: Arc<Mutex<Vec<ResealListCall>>>,
    reseal_calls: Arc<Mutex<Vec<AgentResealCall>>>,
    probes: Arc<Mutex<Probes>>,
}

fn authorization_of<T>(request: &Request<T>) -> Option<String> {
    request.metadata().get("authorization").and_then(|v| v.to_str().ok()).map(str::to_owned)
}

#[tonic::async_trait]
impl AgentRouteService for Fake {
    async fn list_agent_routes(&self, request: Request<pb::ListAgentRoutesRequest>) -> Result<Response<pb::ListAgentRoutesResponse>, Status> {
        let authorization = authorization_of(&request);
        let message = request.into_inner();
        self.calls.lock().unwrap().push(RoutesCall {
            org_prn: message.org_prn,
            accepts_sealed_credentials: message.accepts_sealed_credentials,
            authorization,
        });
        let answer = self.answer.lock().unwrap().clone();
        match answer {
            Answer::Routes(routes) => {
                let (epoch, as_of_seq) = self.numbers.lock().unwrap().clone();
                Ok(Response::new(pb::ListAgentRoutesResponse { routes, epoch, as_of_seq }))
            }
            Answer::Fail(status) => Err(status),
            Answer::Hang => std::future::pending().await,
        }
    }

    async fn list_agent_route_changes(&self, request: Request<pb::ListAgentRouteChangesRequest>) -> Result<Response<pb::ListAgentRouteChangesResponse>, Status> {
        let authorization = authorization_of(&request);
        let message = request.into_inner();
        self.changes_calls.lock().unwrap().push(ChangesCall {
            epoch: message.epoch,
            after_seq: message.after_seq,
            authorization,
        });
        let answer = self.changes_answer.lock().unwrap().clone();
        answer.map(Response::new)
    }

    async fn claim_agent_probes(&self, request: Request<pb::ClaimAgentProbesRequest>) -> Result<Response<pb::ClaimAgentProbesResponse>, Status> {
        let authorization = authorization_of(&request);
        let message = request.into_inner();
        let mut probes = self.probes.lock().unwrap();
        probes.claims.push(ClaimCall {
            max: message.max,
            kinds: message.kinds.clone(),
            authorization,
        });
        if let Some(status) = &probes.failure {
            return Err(status.clone());
        }
        // As the agent host: only the asked kinds.
        let (mut wanted, mut rest): (Vec<_>, Vec<_>) = probes.due.drain(..).partition(|row| message.kinds.contains(&row.kind));
        rest.extend(wanted.split_off(wanted.len().min(message.max.min(50) as usize)));
        probes.due = rest;
        Ok(Response::new(pb::ClaimAgentProbesResponse { probes: wanted, claim_secs: 90 }))
    }

    async fn report_agent_observations(&self, request: Request<pb::ReportAgentObservationsRequest>) -> Result<Response<pb::ReportAgentObservationsResponse>, Status> {
        let reports = request.into_inner().reports;
        let hang = {
            let mut probes = self.probes.lock().unwrap();
            probes.report_calls += 1;
            probes.hang_reports
        };
        if hang {
            std::future::pending::<()>().await;
        }
        let mut probes = self.probes.lock().unwrap();
        if let Some(status) = &probes.failure {
            return Err(status.clone());
        }
        let applied = reports.len() as u32;
        probes.reports.extend(reports);
        Ok(Response::new(pb::ReportAgentObservationsResponse { applied, ignored: 0 }))
    }
}

#[tonic::async_trait]
impl ExternalAgentService for Fake {
    async fn register_external_agent(&self, _: Request<pb::RegisterExternalAgentRequest>) -> Result<Response<pb::RegisterExternalAgentResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }

    async fn get_external_agent(&self, _: Request<pb::GetExternalAgentRequest>) -> Result<Response<pb::GetExternalAgentResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }

    async fn list_external_agents(&self, _: Request<pb::ListExternalAgentsRequest>) -> Result<Response<pb::ListExternalAgentsResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }

    async fn update_external_agent(&self, _: Request<pb::UpdateExternalAgentRequest>) -> Result<Response<pb::UpdateExternalAgentResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }

    async fn set_external_agent_enabled(&self, _: Request<pb::SetExternalAgentEnabledRequest>) -> Result<Response<pb::SetExternalAgentEnabledResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }

    async fn archive_external_agent(&self, _: Request<pb::ArchiveExternalAgentRequest>) -> Result<Response<pb::ArchiveExternalAgentResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }

    async fn list_agent_changes(&self, _: Request<pb::ListAgentChangesRequest>) -> Result<Response<pb::ListAgentChangesResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }

    async fn set_external_agent_credential(&self, _: Request<pb::SetExternalAgentCredentialRequest>) -> Result<Response<pb::SetExternalAgentCredentialResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }

    async fn clear_external_agent_credential(&self, _: Request<pb::ClearExternalAgentCredentialRequest>) -> Result<Response<pb::ClearExternalAgentCredentialResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }

    async fn set_declared_framework(&self, _: Request<pb::SetDeclaredFrameworkRequest>) -> Result<Response<pb::SetDeclaredFrameworkResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }

    async fn list_external_agent_credentials_to_reseal(
        &self,
        request: Request<pb::ListExternalAgentCredentialsToResealRequest>,
    ) -> Result<Response<pb::ListExternalAgentCredentialsToResealResponse>, Status> {
        let authorization = authorization_of(&request);
        let cursor = request.into_inner().cursor;
        self.reseal_list_calls.lock().unwrap().push(ResealListCall {
            cursor,
            authorization,
            reseals_usage_export: false,
        });
        play(&self.reseal_lists).await
    }

    async fn reseal_external_agent_credential(&self, request: Request<pb::ResealExternalAgentCredentialRequest>) -> Result<Response<pb::ResealExternalAgentCredentialResponse>, Status> {
        let authorization = authorization_of(&request);
        let request = request.into_inner();
        self.reseal_calls.lock().unwrap().push(AgentResealCall { request, authorization });
        play(&self.reseals).await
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
        Self::serve_at(addr, true).await
    }

    /// An agent host of an old release: it has the routes and no `ExternalAgentService`.
    pub async fn start_with_routes_only() -> Self {
        Self::serve_at(SocketAddr::from(([127, 0, 0, 1], 0)), false).await
    }

    async fn serve_at(addr: SocketAddr, external_agents: bool) -> Self {
        let listener = tokio::net::TcpListener::bind(addr).await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let fake = Fake {
            answer: Arc::new(Mutex::new(Answer::Routes(Vec::new()))),
            calls: Arc::default(),
            numbers: Arc::default(),
            changes_answer: Arc::new(Mutex::new(Err(Status::unimplemented("no change numbers")))),
            changes_calls: Arc::default(),
            reseal_lists: Arc::default(),
            reseals: Arc::default(),
            reseal_list_calls: Arc::default(),
            reseal_calls: Arc::default(),
            probes: Arc::default(),
        };
        let svc = AgentRouteServiceServer::new(fake.clone());
        let external = external_agents.then(|| ExternalAgentServiceServer::new(fake.clone()));
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            Server::builder()
                .add_service(svc)
                .add_optional_service(external)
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

    /// Set the `epoch` and the `as_of_seq` of the routes answers.
    pub fn number_routes(&self, epoch: &str, as_of_seq: i64) {
        *self.fake.numbers.lock().unwrap() = (epoch.to_owned(), as_of_seq);
    }

    /// Write a change as the registry does: `routes` replace the routes of `org`, and the change feed names the org
    /// with the number 1. Call [`FakeAgentHost::number_routes`] with the number 0 before the first load.
    pub fn commit(&self, org: Uuid, routes: Vec<pb::AgentRoute>, route_changed: bool) {
        let epoch = self.fake.numbers.lock().unwrap().0.clone();
        self.serve(routes);
        self.number_routes(&epoch, 1);
        self.serve_changes(pb::ListAgentRouteChangesResponse {
            epoch,
            next_seq: 1,
            changes: vec![pb::AgentRouteOrgChange {
                org_prn: format!("prn:pgs:iam:::organization/{org}"),
                seq: 1,
                route_seq: i64::from(route_changed),
            }],
            complete: true,
            reset: false,
        });
    }

    /// Serve `ListAgentRouteChanges` with `answer`. Before this call, the fake does not have the RPC.
    pub fn serve_changes(&self, answer: pb::ListAgentRouteChangesResponse) {
        *self.fake.changes_answer.lock().unwrap() = Ok(answer);
    }

    /// Fail each `ListAgentRouteChanges` call with `status`.
    pub fn fail_changes_with(&self, status: Status) {
        *self.fake.changes_answer.lock().unwrap() = Err(status);
    }

    /// The `ListAgentRouteChanges` calls so far, oldest first.
    pub fn changes_calls(&self) -> Vec<ChangesCall> {
        self.fake.changes_calls.lock().unwrap().clone()
    }

    /// The `ListAgentRoutes` calls so far, oldest first.
    pub fn calls(&self) -> Vec<RoutesCall> {
        self.fake.calls.lock().unwrap().clone()
    }

    /// Set the answers of `ListExternalAgentCredentialsToReseal`, in order. The last answer repeats.
    pub fn script_reseal_lists(&self, answers: Vec<Scripted<pb::ListExternalAgentCredentialsToResealResponse>>) {
        *self.fake.reseal_lists.lock().unwrap() = answers.into();
    }

    /// The `ListExternalAgentCredentialsToReseal` calls so far, oldest first.
    pub fn reseal_list_calls(&self) -> Vec<ResealListCall> {
        self.fake.reseal_list_calls.lock().unwrap().clone()
    }

    /// Set the answers of `ResealExternalAgentCredential`, in order. The last answer repeats.
    pub fn script_reseals(&self, answers: Vec<Scripted<pb::ResealExternalAgentCredentialResponse>>) {
        *self.fake.reseals.lock().unwrap() = answers.into();
    }

    /// The `ResealExternalAgentCredential` calls so far, oldest first.
    pub fn reseal_calls(&self) -> Vec<AgentResealCall> {
        self.fake.reseal_calls.lock().unwrap().clone()
    }

    /// Serve the two probe calls. A claim takes `min(max, 50)` rows of `due`. A later call replaces the list.
    pub fn serve_probes(&self, due: Vec<pb::AgentProbe>) {
        let mut probes = self.fake.probes.lock().unwrap();
        probes.due = due;
        probes.failure = None;
    }

    /// Give no answer to `ReportAgentObservations`.
    pub fn hang_reports(&self) {
        self.fake.probes.lock().unwrap().hang_reports = true;
    }

    /// The `ReportAgentObservations` calls so far.
    pub fn report_calls(&self) -> usize {
        self.fake.probes.lock().unwrap().report_calls
    }

    /// Fail the two probe calls with `status`.
    pub fn fail_probes(&self, status: Status) {
        self.fake.probes.lock().unwrap().failure = Some(status);
    }

    /// The `ClaimAgentProbes` calls so far, oldest first.
    pub fn claims(&self) -> Vec<ClaimCall> {
        self.fake.probes.lock().unwrap().claims.clone()
    }

    /// The reports that the fake accepted, in the order of arrival.
    pub fn reports(&self) -> Vec<pb::AgentObservationReport> {
        self.fake.probes.lock().unwrap().reports.clone()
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
        credential_result: 0,
    }
}

/// One due detection of the agent `id` of `org`, with generation 1 (SMA-1052).
pub fn detection_row(org: Uuid, id: u128, url: &str) -> pb::AgentProbe {
    pb::AgentProbe {
        kind: pb::AgentProbeKind::Detection as i32,
        claim_id: format!("d-{id}"),
        ..probe_row(org, id, url, "/ping")
    }
}

/// One due health probe of the agent `id` of `org`, with generation 1.
pub fn probe_row(org: Uuid, id: u128, url: &str, health_path: &str) -> pb::AgentProbe {
    pb::AgentProbe {
        agent_prn: format!("prn:pgs:agents::{org}:agent/{}", Uuid::from_u128(id)),
        org_prn: format!("prn:pgs:iam:::organization/{org}"),
        kind: pb::AgentProbeKind::Health as i32,
        url: url.to_owned(),
        health_path: health_path.to_owned(),
        protocol: pb::ExternalAgentProtocol::AgUi as i32,
        protocol_version: String::new(),
        route_generation: 1,
        claim_id: format!("c-{id}"),
    }
}
