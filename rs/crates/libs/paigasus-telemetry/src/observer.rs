// SPDX-License-Identifier: Apache-2.0

//! The observer trait. The host implements it to count dropped spans and export failures.

/// Why the pipeline dropped a span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DropReason {
    /// The queue of the exporter was full.
    QueueFull,
    /// The exporter was shutting down.
    Shutdown,
}

impl DropReason {
    /// Every reason, in a fixed order.
    pub const ALL: [Self; 2] = [Self::QueueFull, Self::Shutdown];

    /// The metric label value of the reason.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::QueueFull => "queue_full",
            Self::Shutdown => "shutdown",
        }
    }
}

/// Receives the events of the trace export pipeline. A method must not block.
pub trait TraceExportObserver: Send + Sync + 'static {
    /// `count` spans of `exporter` were dropped for `reason`.
    fn spans_dropped(&self, exporter: &str, reason: DropReason, count: u64);
    /// An export call of `exporter` failed.
    fn export_failed(&self, exporter: &str);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_reason_labels_are_the_metric_values() {
        assert_eq!(DropReason::QueueFull.as_str(), "queue_full");
        assert_eq!(DropReason::Shutdown.as_str(), "shutdown");
        assert_eq!(DropReason::ALL.len(), 2);
    }
}
