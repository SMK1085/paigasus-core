// SPDX-License-Identifier: Apache-2.0

//! The port of the export route (SMA-802): where the decision events of one org come from. The NATS adapter is
//! `adapters::decision_log::export_source`. A test double can stand in for it.

use crate::adapters::decision_log::reader::{ReadResult, ReaderError};
use crate::application::decision_export::TraceQuery;

/// A source of the raw decision events of one org.
#[async_trait::async_trait]
pub trait DecisionSource: Send + Sync {
    /// Read the events of `query.org` that the store holds from `query.since - query.max_lag` on, in stream order.
    /// The read ends at the end of the stream, at `until + max_lag`, or at a limit that is an error.
    ///
    /// # Errors
    ///
    /// [`ReaderError`] when the connection, the consumer or the read fails, or when a limit is passed.
    ///
    /// The read stops at the count of messages that the stream held when the consumer was created. A message
    /// that is published after that point is not read.
    async fn read(&self, query: &TraceQuery) -> Result<ReadResult, ReaderError>;
}
