// SPDX-License-Identifier: Apache-2.0

//! The gRPC `OperatorService` (SMA-799 spec §5.1). It maps each request and calls `OperatorAdmin`,
//! which owns the access rule and the removal of private fields. This module adds only the early
//! refusal of an API key.
//!
//! The order of a call: the slot, the agent marker, the credential, the refusal of an API key, and
//! only then the fields of the message. A bad id cannot answer before the caller is checked, and
//! an API key gets `forbidden` before any id is parsed. `OperatorAdmin` refuses a key again. No
//! method of this service is in `AGENT_EGRESS_ALLOWED_METHODS`, so a marked request is refused
//! before the authentication. No log line here holds a caller value.

use std::future::Future;
use std::sync::Arc;

use paigasus_agent_host_core::ids::TimerId;
use paigasus_agent_host_core::ids::{AgentId, InboxId};
use paigasus_agent_host_core::memory::{Expected, MemoryVersion};
use paigasus_agent_host_core::timer::TimerStatus;
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::operator_service_server::{OperatorService, OperatorServiceServer};
use tonic::{Request, Response, Status};
use uuid::Uuid;

use super::slot::{GrpcAdmin, GrpcSlot};
use crate::adapters::http::agents::dto::parse_org_prn;
use crate::adapters::http::service_info::Served;
use crate::adapters::iam::Iam;
use crate::application::agents::AdminError;
use crate::application::auth::Caller;
use crate::application::operator::{
    Access, EventContent, EventDeadReason, EventSummary, InboxEventStatus, OperatedInboxView, OperatorAdmin, OperatorTimerKind, OperatorTimerRow, RunScope, RunView, TimerChange, TimerFilter,
    refuse_api_key,
};

impl GrpcAdmin for OperatorAdmin {
    const SERVICE: &'static str = "OperatorService";

    fn iam(&self) -> &Arc<dyn Iam> {
        OperatorAdmin::iam(self)
    }
}

/// The slot of the `OperatorService`.
pub type OperatorGrpcSlot = GrpcSlot<OperatorAdmin>;

/// The service, when a gRPC listener runs. The slot answers `UNAVAILABLE` until boot installs the
/// admin.
#[must_use]
pub fn mount_operator_service(served: Served, slot: &OperatorGrpcSlot) -> Option<OperatorServiceServer<OperatorGrpcSlot>> {
    served.grpc.then(|| OperatorServiceServer::new(slot.clone()))
}

fn invalid(field: &'static str) -> AdminError {
    AdminError::InvalidField(field)
}

fn inbox_of(raw: &str) -> Result<InboxId, AdminError> {
    InboxId::parse(raw).map_err(|_| invalid("inbox_prn"))
}

fn event_of(raw: &str) -> Result<Uuid, AdminError> {
    Uuid::parse_str(raw).map_err(|_| invalid("event_id"))
}

fn timer_of(raw: &str) -> Result<TimerId, AdminError> {
    Uuid::parse_str(raw).map(TimerId::from_uuid).map_err(|_| invalid("timer_id"))
}

/// `UNSPECIFIED` is the default, which is `live`. A number outside the enum is refused.
fn timer_filter(number: i32) -> Result<TimerFilter, AdminError> {
    match pb::TimerListFilter::try_from(number) {
        Ok(pb::TimerListFilter::Unspecified | pb::TimerListFilter::Live) => Ok(TimerFilter::Live),
        Ok(pb::TimerListFilter::Failed) => Ok(TimerFilter::Failed),
        Err(_) => Err(invalid("filter")),
    }
}

fn timer_status_number(status: TimerStatus) -> pb::TimerStatus {
    match status {
        TimerStatus::Active => pb::TimerStatus::Active,
        TimerStatus::Paused => pb::TimerStatus::Paused,
        TimerStatus::Done => pb::TimerStatus::Done,
        TimerStatus::Cancelled => pb::TimerStatus::Cancelled,
        TimerStatus::Failed => pb::TimerStatus::Failed,
    }
}

/// The proto timer. The application removed the note and the failure text for an admin of a
/// person's inbox, so the fields are copied as they are.
fn timer_message(row: &OperatorTimerRow) -> pb::OperatorTimer {
    pb::OperatorTimer {
        timer_id: row.id.uuid().to_string(),
        kind: match row.kind {
            OperatorTimerKind::FollowUp => pb::TimerKind::FollowUp,
            OperatorTimerKind::Schedule => pb::TimerKind::Schedule,
        }
        .into(),
        status: timer_status_number(row.status).into(),
        created_at: Some(timestamp(row.created_at)),
        scheduled_at: Some(timestamp(row.scheduled_at)),
        next_fire_at: Some(timestamp(row.next_fire_at)),
        last_fired_at: row.last_fired_at.map(timestamp),
        fire_count: row.fire_count,
        fire_attempts: row.fire_attempts,
        cron: row.cron.clone(),
        tz: row.tz.clone(),
        note: row.note.clone(),
        failure: row.failure.clone(),
    }
}

fn timestamp(time: jiff::Timestamp) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: time.as_second(),
        nanos: time.subsec_nanosecond(),
    }
}

fn access_number(access: Access) -> pb::InboxAccess {
    match access {
        Access::Owner => pb::InboxAccess::Owner,
        Access::Admin => pb::InboxAccess::Admin,
        Access::AdminServiceAccount => pb::InboxAccess::AdminServiceAccount,
    }
}

fn status_filter(number: i32) -> Result<Option<InboxEventStatus>, AdminError> {
    match pb::InboxEventStatus::try_from(number) {
        Ok(pb::InboxEventStatus::Unspecified) => Ok(None),
        Ok(pb::InboxEventStatus::Pending) => Ok(Some(InboxEventStatus::Pending)),
        Ok(pb::InboxEventStatus::Done) => Ok(Some(InboxEventStatus::Done)),
        Ok(pb::InboxEventStatus::Dead) => Ok(Some(InboxEventStatus::Dead)),
        Err(_) => Err(invalid("status")),
    }
}

fn status_number(status: InboxEventStatus) -> pb::InboxEventStatus {
    match status {
        InboxEventStatus::Pending => pb::InboxEventStatus::Pending,
        InboxEventStatus::Done => pb::InboxEventStatus::Done,
        InboxEventStatus::Dead => pb::InboxEventStatus::Dead,
    }
}

fn reason_number(reason: Option<EventDeadReason>) -> pb::EventDeadReason {
    match reason {
        None => pb::EventDeadReason::Unspecified,
        Some(EventDeadReason::MaxAttempts) => pb::EventDeadReason::MaxAttempts,
        Some(EventDeadReason::Screened) => pb::EventDeadReason::Screened,
    }
}

fn inbox_message(view: &OperatedInboxView) -> pb::OperatedInbox {
    pb::OperatedInbox {
        inbox_prn: view.inbox.as_prn().canonical(),
        agent_prn: view.agent.as_prn().canonical(),
        agent_name: view.agent_name.clone(),
        principal_prn: view.principal.as_prn().canonical(),
        access: access_number(view.access).into(),
        dead_events: view.dead_events,
        open_approvals: view.open_approvals,
        agent_archived: view.agent_archived,
    }
}

fn event_message(event: &EventSummary) -> pb::InboxEventSummary {
    pb::InboxEventSummary {
        event_id: event.id.to_string(),
        r#type: event.event_type.clone(),
        source: event.source.clone(),
        received_at: Some(timestamp(event.received_at)),
        status: status_number(event.status).into(),
        attempts: event.attempts,
        dead_reason: reason_number(event.dead_reason).into(),
        waiting_on_approval: event.waiting_on_approval,
        replay_count: event.replay_count,
        replayed_at: event.replayed_at.map(timestamp),
        replayed_by: event.replayed_by.clone().unwrap_or_default(),
    }
}

fn content_message(content: &EventContent) -> pb::InboxEventContent {
    pb::InboxEventContent {
        subject: content.subject.clone(),
        data_json: content.data_json.clone(),
        data_truncated: content.data_truncated,
        last_error: content.last_error.clone(),
    }
}

/// The proto run. The private fields are copied as the store gave them: the store selects them
/// only for a caller who sees private data, so an admin's row holds `None`.
fn run_message(view: &RunView) -> pb::OperatorRun {
    let run = &view.run;
    pb::OperatorRun {
        run_id: run.id.to_string(),
        inbox_prn: run.inbox.as_prn().canonical(),
        status: run.status.clone(),
        report: run.report.clone().unwrap_or_default(),
        error_class: run.error_class.clone().unwrap_or_default(),
        started_at: Some(timestamp(run.started_at)),
        finished_at: run.finished_at.map(timestamp),
        input_tokens: run.input_tokens,
        output_tokens: run.output_tokens,
        access: access_number(view.access).into(),
        final_output: run.final_output.clone(),
        error: run.error.clone(),
    }
}

fn answer_message(answer: &crate::application::operator::TimerAnswer) -> (Option<pb::OperatorTimer>, i32) {
    (Some(timer_message(&answer.timer)), access_number(answer.access).into())
}

impl OperatorGrpcSlot {
    /// `GrpcSlot::call`, then the refusal of an API key before the handler reads any field.
    async fn serve<T, R, F, Fut>(&self, method: &'static str, request: Request<T>, f: F) -> Result<Response<R>, Status>
    where
        F: FnOnce(Arc<OperatorAdmin>, Caller, T) -> Fut,
        Fut: Future<Output = Result<R, AdminError>>,
    {
        self.call(method, request, move |admin, caller, m| async move {
            refuse_api_key(&caller)?;
            f(admin, caller, m).await
        })
        .await
    }
}

#[tonic::async_trait]
impl OperatorService for OperatorGrpcSlot {
    async fn list_operated_inboxes(&self, request: Request<pb::ListOperatedInboxesRequest>) -> Result<Response<pb::ListOperatedInboxesResponse>, Status> {
        self.serve("ListOperatedInboxes", request, |admin, caller, m| async move {
            let org = parse_org_prn(&m.org_prn).map_err(|_| invalid("org_prn"))?;
            let agent = m.agent_prn.as_deref().map(AgentId::parse).transpose().map_err(|_| invalid("agent_prn"))?;
            let (views, next) = admin.list_inboxes(&caller, org, agent, m.needs_attention, m.page_size, &m.page_token).await?;
            Ok(pb::ListOperatedInboxesResponse {
                inboxes: views.iter().map(inbox_message).collect(),
                next_page_token: next.unwrap_or_default(),
            })
        })
        .await
    }

    async fn get_operated_inbox(&self, request: Request<pb::GetOperatedInboxRequest>) -> Result<Response<pb::GetOperatedInboxResponse>, Status> {
        self.serve("GetOperatedInbox", request, |admin, caller, m| async move {
            let inbox = inbox_of(&m.inbox_prn)?;
            let view = admin.get_inbox(&caller, &inbox).await?;
            Ok(pb::GetOperatedInboxResponse {
                inbox: Some(inbox_message(&view)),
                caller_can_approve: Some(admin.caller_can_approve(&caller, view.access)),
            })
        })
        .await
    }

    async fn list_inbox_events(&self, request: Request<pb::ListInboxEventsRequest>) -> Result<Response<pb::ListInboxEventsResponse>, Status> {
        self.serve("ListInboxEvents", request, |admin, caller, m| async move {
            let inbox = inbox_of(&m.inbox_prn)?;
            let status = status_filter(m.status)?;
            let page = admin.list_events(&caller, &inbox, status, m.page_size, &m.page_token).await?;
            Ok(pb::ListInboxEventsResponse {
                events: page.events.iter().map(event_message).collect(),
                next_page_token: page.next_page_token.unwrap_or_default(),
                access: access_number(page.access).into(),
            })
        })
        .await
    }

    async fn get_inbox_event(&self, request: Request<pb::GetInboxEventRequest>) -> Result<Response<pb::GetInboxEventResponse>, Status> {
        self.serve("GetInboxEvent", request, |admin, caller, m| async move {
            let inbox = inbox_of(&m.inbox_prn)?;
            let event = event_of(&m.event_id)?;
            let detail = admin.get_event(&caller, &inbox, event).await?;
            Ok(pb::GetInboxEventResponse {
                event: Some(event_message(&detail.event)),
                access: access_number(detail.access).into(),
                content: detail.content.as_ref().map(content_message),
                runs: detail.runs.iter().map(run_message).collect(),
            })
        })
        .await
    }

    async fn replay_inbox_event(&self, request: Request<pb::ReplayInboxEventRequest>) -> Result<Response<pb::ReplayInboxEventResponse>, Status> {
        self.serve("ReplayInboxEvent", request, |admin, caller, m| async move {
            let inbox = inbox_of(&m.inbox_prn)?;
            let event = event_of(&m.event_id)?;
            let view = admin.replay(&caller, &inbox, event, m.confirm_end_approval).await?;
            Ok(pb::ReplayInboxEventResponse {
                event: Some(event_message(&view.event.summary)),
                waiting_on_approval: view.waiting_on_approval,
            })
        })
        .await
    }

    async fn list_runs(&self, request: Request<pb::ListRunsRequest>) -> Result<Response<pb::ListRunsResponse>, Status> {
        self.serve("ListRuns", request, |admin, caller, m| async move {
            let scope = match m.scope {
                Some(pb::list_runs_request::Scope::InboxPrn(raw)) => RunScope::Inbox(inbox_of(&raw)?),
                Some(pb::list_runs_request::Scope::AgentPrn(raw)) => RunScope::Agent(AgentId::parse(&raw).map_err(|_| invalid("agent_prn"))?),
                None => return Err(invalid("scope")),
            };
            let (views, next) = admin.list_runs(&caller, scope, m.page_size, &m.page_token).await?;
            Ok(pb::ListRunsResponse {
                runs: views.iter().map(run_message).collect(),
                next_page_token: next.unwrap_or_default(),
            })
        })
        .await
    }

    async fn list_memory_files(&self, request: Request<pb::ListMemoryFilesRequest>) -> Result<Response<pb::ListMemoryFilesResponse>, Status> {
        self.serve("ListMemoryFiles", request, |admin, caller, m| async move {
            let inbox = inbox_of(&m.inbox_prn)?;
            let view = admin.list_memory(&caller, &inbox).await?;
            Ok(pb::ListMemoryFilesResponse {
                files: view
                    .files
                    .iter()
                    .map(|f| pb::MemoryFileSummary {
                        path: f.path.as_str().to_owned(),
                        size_bytes: f.size_bytes,
                    })
                    .collect(),
                access: access_number(view.access).into(),
                run_active: view.run_active,
                max_file_bytes: view.max_file_bytes,
            })
        })
        .await
    }

    /// The raw path goes to `OperatorAdmin`. The adapter parses only the inbox, so a bad path
    /// cannot answer a caller who has no access.
    async fn get_memory_file(&self, request: Request<pb::GetMemoryFileRequest>) -> Result<Response<pb::GetMemoryFileResponse>, Status> {
        self.serve("GetMemoryFile", request, |admin, caller, m| async move {
            let inbox = inbox_of(&m.inbox_prn)?;
            let view = admin.get_memory(&caller, &inbox, &m.path).await?;
            Ok(pb::GetMemoryFileResponse {
                path: view.path.as_str().to_owned(),
                content: view.content,
                version: view.version.as_str().to_owned(),
                access: access_number(view.access).into(),
                run_active: view.run_active,
                max_file_bytes: view.max_file_bytes,
            })
        })
        .await
    }

    async fn put_memory_file(&self, request: Request<pb::PutMemoryFileRequest>) -> Result<Response<pb::PutMemoryFileResponse>, Status> {
        self.serve("PutMemoryFile", request, |admin, caller, m| async move {
            let inbox = inbox_of(&m.inbox_prn)?;
            // `must_not_exist = false` and an absent `expected` are not valid: both become `None`,
            // and `OperatorAdmin` answers `invalid-agent-field` after the access check.
            let expected = match m.expected {
                Some(pb::put_memory_file_request::Expected::MustNotExist(true)) => Some(Expected::Absent),
                Some(pb::put_memory_file_request::Expected::Version(version)) => Some(Expected::Version(MemoryVersion::new(version))),
                Some(pb::put_memory_file_request::Expected::MustNotExist(false)) | None => None,
            };
            admin.put_memory(&caller, &inbox, &m.path, m.content, expected).await?;
            Ok(pb::PutMemoryFileResponse {})
        })
        .await
    }

    async fn delete_memory_file(&self, request: Request<pb::DeleteMemoryFileRequest>) -> Result<Response<pb::DeleteMemoryFileResponse>, Status> {
        self.serve("DeleteMemoryFile", request, |admin, caller, m| async move {
            let inbox = inbox_of(&m.inbox_prn)?;
            admin.delete_memory(&caller, &inbox, &m.path, &m.version).await?;
            Ok(pb::DeleteMemoryFileResponse {})
        })
        .await
    }

    async fn list_timers(&self, request: Request<pb::ListTimersRequest>) -> Result<Response<pb::ListTimersResponse>, Status> {
        self.serve("ListTimers", request, |admin, caller, m| async move {
            let inbox = inbox_of(&m.inbox_prn)?;
            let filter = timer_filter(m.filter)?;
            let page = admin.list_timers(&caller, &inbox, filter, m.page_size, &m.page_token).await?;
            Ok(pb::ListTimersResponse {
                timers: page.timers.iter().map(timer_message).collect(),
                next_page_token: page.next_page_token,
                access: access_number(page.access).into(),
            })
        })
        .await
    }

    /// The three writes parse the inbox, then the id. Both come after the refusal of an API key.
    /// The error of a bad id names the field and not the text.
    async fn pause_timer(&self, request: Request<pb::PauseTimerRequest>) -> Result<Response<pb::PauseTimerResponse>, Status> {
        self.serve("PauseTimer", request, |admin, caller, m| async move {
            let inbox = inbox_of(&m.inbox_prn)?;
            let timer = timer_of(&m.timer_id)?;
            let answer = admin.change_timer(&caller, &inbox, timer, TimerChange::Pause).await?;
            let (timer, access) = answer_message(&answer);
            Ok(pb::PauseTimerResponse { timer, access })
        })
        .await
    }

    async fn resume_timer(&self, request: Request<pb::ResumeTimerRequest>) -> Result<Response<pb::ResumeTimerResponse>, Status> {
        self.serve("ResumeTimer", request, |admin, caller, m| async move {
            let inbox = inbox_of(&m.inbox_prn)?;
            let timer = timer_of(&m.timer_id)?;
            let answer = admin.change_timer(&caller, &inbox, timer, TimerChange::Resume).await?;
            let (timer, access) = answer_message(&answer);
            Ok(pb::ResumeTimerResponse { timer, access })
        })
        .await
    }

    async fn cancel_timer(&self, request: Request<pb::CancelTimerRequest>) -> Result<Response<pb::CancelTimerResponse>, Status> {
        self.serve("CancelTimer", request, |admin, caller, m| async move {
            let inbox = inbox_of(&m.inbox_prn)?;
            let timer = timer_of(&m.timer_id)?;
            let answer = admin.change_timer(&caller, &inbox, timer, TimerChange::Cancel).await?;
            let (timer, access) = answer_message(&answer);
            Ok(pb::CancelTimerResponse { timer, access })
        })
        .await
    }
}
