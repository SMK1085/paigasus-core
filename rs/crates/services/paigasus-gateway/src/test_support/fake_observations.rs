// SPDX-License-Identifier: Apache-2.0

//! An agent host for the unit tests of the probe worker and of the report task (SMA-1047). It records each
//! call with its time on the clock of tokio.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use tokio::time::Instant;

use crate::domain::agent_probe::{AgentObservations, ClaimedWork, ObservationReport};
use crate::domain::agent_routes::AgentSourceError;

/// What one report call does.
pub(crate) enum ReportAnswer {
    Fail(AgentSourceError),
    Hang,
}

#[derive(Default)]
pub(crate) struct FakeObservations {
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

    /// Each report call, with its time and its entries.
    pub(crate) fn reports(&self) -> Vec<(Instant, Vec<ObservationReport>)> {
        lock(&self.reports).clone()
    }
}

#[async_trait]
impl AgentObservations for FakeObservations {
    async fn claim(&self, _max: u32) -> Result<ClaimedWork, AgentSourceError> {
        Ok(ClaimedWork {
            returned: 0,
            work: Vec::new(),
            claim: std::time::Duration::from_secs(90),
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
