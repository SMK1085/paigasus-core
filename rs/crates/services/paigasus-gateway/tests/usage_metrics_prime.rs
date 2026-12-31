// SPDX-License-Identifier: Apache-2.0

//! Every usage series reads 0 right after the fan-out starts (SMA-1122). Its own binary: the
//! Prometheus recorder is process-global, and no other test here may move a value first.

mod support;

use std::sync::Arc;

use async_trait::async_trait;
use paigasus_gateway::application::usage_fanout::{UsageFanout, UsageQueueSettings};
use paigasus_gateway::domain::usage::{UsageBackend, UsageBackendError, UsageLoss, UsageRecord};
use support::limits::sample;

struct Accepts;

#[async_trait]
impl UsageBackend for Accepts {
    async fn write(&self, _batch: &[Arc<UsageRecord>]) -> Result<(), UsageBackendError> {
        Ok(())
    }

    async fn write_losses(&self, _batch: uuid::Uuid, _losses: &[UsageLoss]) -> Result<(), UsageBackendError> {
        Ok(())
    }
}

#[tokio::test]
async fn every_usage_series_reads_zero_after_boot() {
    let handle = paigasus_observability::init("test-gateway-usage-prime");
    let (_fanout, _tasks) = UsageFanout::start(Arc::new(Accepts), UsageQueueSettings::default());
    let out = handle.render();
    let mut series: Vec<(&str, Vec<(&str, &str)>)> = Vec::new();
    for kind in ["model", "judge"] {
        series.push(("gateway_usage_records_total", vec![("kind", kind)]));
    }
    series.push(("gateway_usage_written_total", vec![("sink", "store")]));
    for reason in ["queue_full", "refusal_shed", "system_shed", "rejected", "backend_panic", "worker_dead", "shutdown", "loss_rejected"] {
        series.push(("gateway_usage_dropped_total", vec![("sink", "store"), ("reason", reason)]));
    }
    series.push(("gateway_usage_queue_depth", vec![("sink", "store")]));
    for (name, labels) in &series {
        assert_eq!(sample(&out, name, labels), Some(0.0), "{name}{labels:?} must read 0 after boot:\n{out}");
    }
}
