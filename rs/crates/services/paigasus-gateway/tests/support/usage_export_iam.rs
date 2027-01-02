// SPDX-License-Identifier: Apache-2.0

//! SMA-1178: the fake IAM `UsageExportService` of the reseal command tests. It has a script of
//! answers and a record of calls for the two reseal RPCs. Each other RPC is `UNIMPLEMENTED`.
//! [`FakeExportIam::routes`] mounts it on the address of the fake `ModelService`.
//!
//! A test binary uses only part of the interface, so the dead-code lint is off for the whole file.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::usage_export_service_server::{UsageExportService, UsageExportServiceServer};
use tonic::{Request, Response, Status};

use super::model_iam::{Script, Scripted, play};

/// One call that reached `ListUsageExportResealCandidates`.
#[derive(Clone, Debug)]
pub struct ExportListCall {
    pub cursor: String,
    pub authorization: Option<String>,
}

/// One call that reached `ResealUsageExportTarget`.
#[derive(Clone, Debug)]
pub struct ExportResealCall {
    pub request: pb::ResealUsageExportTargetRequest,
    pub authorization: Option<String>,
}

#[derive(Default)]
struct State {
    lists: Script<pb::ListUsageExportResealCandidatesResponse>,
    list_calls: Mutex<Vec<ExportListCall>>,
    reseals: Script<pb::ResealUsageExportTargetResponse>,
    reseal_calls: Mutex<Vec<ExportResealCall>>,
}

#[derive(Clone, Default)]
pub struct FakeExportIam {
    state: Arc<State>,
}

struct Fake(Arc<State>);

fn authorization<T>(request: &Request<T>) -> Option<String> {
    request.metadata().get("authorization").and_then(|v| v.to_str().ok()).map(str::to_owned)
}

fn unimplemented<T>() -> Result<Response<T>, Status> {
    Err(Status::unimplemented("the fake does not serve this call"))
}

#[tonic::async_trait]
impl UsageExportService for Fake {
    async fn get_usage_export_target(&self, _: Request<pb::GetUsageExportTargetRequest>) -> Result<Response<pb::GetUsageExportTargetResponse>, Status> {
        unimplemented()
    }

    async fn put_usage_export_target(&self, _: Request<pb::PutUsageExportTargetRequest>) -> Result<Response<pb::PutUsageExportTargetResponse>, Status> {
        unimplemented()
    }

    async fn delete_usage_export_target(&self, _: Request<pb::DeleteUsageExportTargetRequest>) -> Result<Response<pb::DeleteUsageExportTargetResponse>, Status> {
        unimplemented()
    }

    async fn get_usage_export_route(&self, _: Request<pb::GetUsageExportRouteRequest>) -> Result<Response<pb::GetUsageExportRouteResponse>, Status> {
        unimplemented()
    }

    async fn list_usage_export_reseal_candidates(&self, request: Request<pb::ListUsageExportResealCandidatesRequest>) -> Result<Response<pb::ListUsageExportResealCandidatesResponse>, Status> {
        let authorization = authorization(&request);
        self.0.list_calls.lock().unwrap().push(ExportListCall {
            cursor: request.into_inner().cursor,
            authorization,
        });
        play(&self.0.lists).await
    }

    async fn reseal_usage_export_target(&self, request: Request<pb::ResealUsageExportTargetRequest>) -> Result<Response<pb::ResealUsageExportTargetResponse>, Status> {
        let authorization = authorization(&request);
        self.0.reseal_calls.lock().unwrap().push(ExportResealCall {
            request: request.into_inner(),
            authorization,
        });
        play(&self.0.reseals).await
    }
}

impl FakeExportIam {
    /// The service, for `FakeModelIam::start_with`.
    pub fn routes(&self) -> tonic::service::Routes {
        tonic::service::Routes::new(UsageExportServiceServer::new(Fake(Arc::clone(&self.state))))
    }

    pub fn script_lists(&self, answers: Vec<Scripted<pb::ListUsageExportResealCandidatesResponse>>) {
        *self.state.lists.lock().unwrap() = answers.into();
    }

    pub fn script_reseals(&self, answers: Vec<Scripted<pb::ResealUsageExportTargetResponse>>) {
        *self.state.reseals.lock().unwrap() = answers.into();
    }

    pub fn list_calls(&self) -> Vec<ExportListCall> {
        self.state.list_calls.lock().unwrap().clone()
    }

    pub fn reseal_calls(&self) -> Vec<ExportResealCall> {
        self.state.reseal_calls.lock().unwrap().clone()
    }
}
