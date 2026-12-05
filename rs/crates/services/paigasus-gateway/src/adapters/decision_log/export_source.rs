// SPDX-License-Identifier: Apache-2.0

//! The NATS adapter of the export route (SMA-802). One long-lived client reads the events of one org through
//! a plain ephemeral pull consumer. The consumer is not an ordered consumer: async-nats fixes the
//! inactivity limit of an ordered consumer at 30 s, and the route needs 5 s. A drop guard deletes the consumer
//! on every exit path, also when the request future is dropped (a client that disconnects).

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use async_nats::jetstream::{
    self, ErrorCode,
    consumer::{AckPolicy, DeliverPolicy, pull},
    stream::{ConsumerErrorKind, Stream},
};
use futures::StreamExt;
use secrecy::{ExposeSecret, SecretString};
use time::OffsetDateTime;

use super::jetstream::{STREAM, subject_for};
use super::reader::{ReadResult, ReaderError, connect_options, nats, read_loop};
use crate::application::decision_export::{RecordStream, TraceQuery};
use crate::application::decision_source::DecisionSource;
use paigasus_gateway_core::decision_log::agent_subject;

/// The inbox prefix of `gateway-decision-exporter` (Task 5).
pub const EXPORTER_INBOX_PREFIX: &str = "_INBOX_GW_EXP";
/// The client name that the broker shows for this connection.
const CLIENT_NAME: &str = "paigasus-gateway-decision-trace";
/// How long JetStream keeps a consumer that nobody pulls from. The guard deletes the consumer first; this limit
/// removes one that the guard could not delete.
pub const CONSUMER_INACTIVE_THRESHOLD: Duration = Duration::from_secs(5);

/// How the export source connects.
#[derive(Debug, Clone)]
pub struct ExportConnection {
    pub url: SecretString,
    pub creds_file: Option<PathBuf>,
    pub ca_file: Option<PathBuf>,
}

/// The export source: one client, one consumer per read.
#[derive(Debug, Clone)]
pub struct NatsDecisionSource {
    js: jetstream::Context,
    max_read_bytes: usize,
}

impl NatsDecisionSource {
    /// Make the client. It retries the first connection in the background, so the boot does not wait for NATS.
    ///
    /// # Errors
    ///
    /// [`ReaderError::File`] when the creds file is unreadable.
    pub async fn connect(conn: ExportConnection, max_read_bytes: usize) -> Result<Self, ReaderError> {
        let opts = connect_options(conn.creds_file.as_deref(), conn.ca_file.as_deref(), CLIENT_NAME, EXPORTER_INBOX_PREFIX)
            .await?
            .retry_on_initial_connect();
        let client = opts.connect(conn.url.expose_secret()).await.map_err(|e| nats("connect", e.kind()))?;
        Ok(Self {
            js: jetstream::new(client),
            max_read_bytes,
        })
    }
}

/// A consumer name that no other read and no other gateway instance uses: 122 random bits from a v4 UUID.
fn consumer_name() -> String {
    format!("gwexp-{}", uuid::Builder::from_random_bytes(rand::random()).into_uuid().simple())
}

/// Deletes its consumer when it drops. `Drop` cannot await, so it spawns the delete on the current runtime.
struct ConsumerGuard {
    stream: Stream<()>,
    name: String,
}

impl Drop for ConsumerGuard {
    fn drop(&mut self) {
        let (stream, name) = (self.stream.clone(), std::mem::take(&mut self.name));
        // No runtime (the runtime is shutting down): the 5 s inactivity limit removes the consumer.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = stream.delete_consumer(&name).await;
            });
        }
    }
}

#[async_trait::async_trait]
impl DecisionSource for NatsDecisionSource {
    async fn read(&self, query: &TraceQuery) -> Result<ReadResult, ReaderError> {
        let subject = match query.records {
            RecordStream::Gateway => subject_for(&query.org.to_string()).ok_or_else(|| ReaderError::Nats("the org has no subject".to_owned()))?,
            RecordStream::Agent => agent_subject(query.org),
        };
        let start = query.since.checked_sub(query.max_lag).unwrap_or(SystemTime::UNIX_EPOCH);
        let stream = self.js.get_stream_no_info(STREAM).await.map_err(|e| nats("get stream", e.kind()))?;
        // The name is chosen here, so the guard exists BEFORE the create request leaves. A read that is dropped
        // while the create is in flight then still deletes the consumer (the delete follows the create on the
        // same connection). A delete of a consumer that does not exist is harmless.
        let name = consumer_name();
        let _guard = ConsumerGuard {
            stream: stream.clone(),
            name: name.clone(),
        };
        let consumer = stream
            .create_consumer(pull::Config {
                name: Some(name),
                filter_subject: subject,
                deliver_policy: DeliverPolicy::ByStartTime {
                    start_time: OffsetDateTime::from(start),
                },
                ack_policy: AckPolicy::None,
                inactive_threshold: CONSUMER_INACTIVE_THRESHOLD,
                memory_storage: true,
                ..Default::default()
            })
            .await
            .map_err(|e| match e.kind() {
                ConsumerErrorKind::JetStream(err) if err.error_code() == ErrorCode::MAXIMUM_CONSUMERS_LIMIT => ReaderError::ConsumerLimit,
                kind => nats("create consumer", kind),
            })?;
        let pending = consumer.cached_info().num_pending;
        if pending == 0 {
            return Ok(ReadResult { events: Vec::new(), stopped_at: None });
        }
        let messages = consumer.messages().await.map_err(|e| nats("start read", e.kind()))?;
        read_loop(messages.map(|m| m.map_err(|e| nats("read", e.kind()))), pending, query, self.max_read_bytes).await
    }
}
