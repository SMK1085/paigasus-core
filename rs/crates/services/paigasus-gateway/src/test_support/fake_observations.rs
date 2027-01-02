// SPDX-License-Identifier: Apache-2.0

//! An agent host for the unit tests of the probe worker and of the report task (SMA-1047). It records each
//! call with its time on the clock of tokio.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::time::Instant;

use crate::domain::agent_probe::{AgentObservations, ClaimedWork, ObservationReport, ProbeKind, ProbeWork};
use crate::domain::agent_routes::AgentSourceError;

/// What one report call does.
pub(crate) enum ReportAnswer {
    Fail(AgentSourceError),
    Hang,
}

/// One claim call that the fake got.
#[derive(Clone)]
pub(crate) struct Claim {
    pub(crate) kind: ProbeKind,
    pub(crate) max: u32,
    pub(crate) at: Instant,
    /// The agents of the rows that the fake gave.
    pub(crate) agents: Vec<uuid::Uuid>,
}

#[derive(Default)]
struct Registry {
    /// Each row, with the time at which it is due.
    rows: Vec<(Instant, ProbeWork)>,
    /// A claimed row is due again after this time. `None` removes it.
    due_again: Option<Duration>,
    /// The next claims give these in place of the due rows.
    script: VecDeque<Result<ClaimedWork, AgentSourceError>>,
    claim_time: Option<Duration>,
    claims: Vec<Claim>,
}

#[derive(Default)]
pub(crate) struct FakeObservations {
    registry: Mutex<Registry>,
    reports: Mutex<Vec<(Instant, Vec<ObservationReport>)>>,
    script: Mutex<VecDeque<ReportAnswer>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FakeObservations {
    /// The next report calls do this. Each later call succeeds.
    pub(crate) fn answer_reports(&self, answers: impl IntoIterator<Item = ReportAnswer>) {
        lock(&self.script).extend(answers);
    }

    /// These rows are due now, in this order.
    pub(crate) fn add_due(&self, rows: impl IntoIterator<Item = ProbeWork>) {
        let now = Instant::now();
        lock(&self.registry).rows.extend(rows.into_iter().map(|row| (now, row)));
    }

    /// A claimed row is due again `after` its claim.
    pub(crate) fn due_again(&self, after: Duration) {
        lock(&self.registry).due_again = Some(after);
    }

    /// The next claims give these in place of the due rows.
    pub(crate) fn answer_claims(&self, answers: impl IntoIterator<Item = Result<ClaimedWork, AgentSourceError>>) {
        lock(&self.registry).script.extend(answers);
    }

    /// The length of each claim. The default is 90 s.
    pub(crate) fn claim_time(&self, claim: Duration) {
        lock(&self.registry).claim_time = Some(claim);
    }

    pub(crate) fn claims(&self) -> Vec<Claim> {
        lock(&self.registry).claims.clone()
    }

    /// Each report call, with its time and its entries.
    pub(crate) fn reports(&self) -> Vec<(Instant, Vec<ObservationReport>)> {
        lock(&self.reports).clone()
    }
}

#[async_trait]
impl AgentObservations for FakeObservations {
    async fn claim(&self, kind: ProbeKind, max: u32) -> Result<ClaimedWork, AgentSourceError> {
        let now = Instant::now();
        let mut registry = lock(&self.registry);
        if let Some(answer) = registry.script.pop_front() {
            registry.claims.push(Claim {
                kind,
                max,
                at: now,
                agents: Vec::new(),
            });
            return answer;
        }
        // The agent host gives the rows in the order of their due time.
        registry.rows.sort_by_key(|(due, _)| *due);
        let count = registry.rows.iter().take_while(|(due, _)| *due <= now).count().min(max as usize);
        let work: Vec<ProbeWork> = registry.rows.drain(..count).map(|(_, row)| row).collect();
        if let Some(after) = registry.due_again {
            registry.rows.extend(work.iter().map(|row| (now + after, row.clone())));
        }
        registry.claims.push(Claim {
            kind,
            max,
            at: now,
            agents: work.iter().map(|row| row.agent_id).collect(),
        });
        Ok(ClaimedWork {
            returned: work.len(),
            claim: registry.claim_time.unwrap_or(Duration::from_secs(90)),
            work,
        })
    }

    async fn report(&self, reports: &[ObservationReport]) -> Result<(), AgentSourceError> {
        lock(&self.reports).push((Instant::now(), reports.to_vec()));
        let answer = lock(&self.script).pop_front();
        match answer {
            None => Ok(()),
            Some(ReportAnswer::Fail(error)) => Err(error),
            Some(ReportAnswer::Hang) => std::future::pending().await,
        }
    }
}
