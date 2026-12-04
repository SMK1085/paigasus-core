// SPDX-License-Identifier: Apache-2.0

//! The NATS reader of `paigasus-gateway decisions export` (SMA-755 § 5.11, P-13). It reads the events of one
//! org from `GATEWAY_DECISIONS` with an ordered, ephemeral pull consumer, and `run` is the whole command.
//! An error text never holds the NATS URL, because a URL can hold credentials.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use async_nats::jetstream::{self, consumer::DeliverPolicy, consumer::pull::OrderedConfig};
use futures::StreamExt;
use time::OffsetDateTime;

use super::guarded_write::{FileIdentity, WriteError, write_guarded_ids};
use super::jetstream::{STREAM, subject_for};
use super::replay_schema::read_policy_schema;
use crate::application::decision_export::{Exit, ExportArgs, Exported, TraceQuery, USAGE, count_undeclared, export, parse_args, relaxed_path, same_existing_file};
use paigasus_gateway_core::decision_log::replay_schema::{gateway_actions, relax};

/// The inbox prefix of `gateway-decision-reader` (P-13).
pub const READER_INBOX_PREFIX: &str = "_INBOX_GW_RD";
/// The client name that the broker shows for this connection.
const CLIENT_NAME: &str = "paigasus-gateway-decision-export";
/// How long the reader waits for the next message of the stream.
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// The CLI reader has no byte cap, only the count cap.
const CLI_MAX_READ_BYTES: usize = usize::MAX;
/// The environment variable of the NATS URL.
pub const URL_ENV: &str = "PAIGASUS_NATS_URL";

/// Why the read failed.
#[derive(Debug, thiserror::Error)]
pub enum ReaderError {
    /// No URL. Exit 1.
    #[error("no NATS URL: give --nats-url-file or set {URL_ENV}")]
    NoUrl,
    /// The raw message count passed `2 x --max-events` before the end of the read. Exit 4.
    #[error("more than twice --max-events messages in the read window: use a smaller range")]
    TooMany,
    /// JetStream refused a new consumer: the stream is at its consumer limit (code 10026). The console route
    /// turns this into 429.
    #[error("the decision stream has no free consumer")]
    ConsumerLimit,
    /// A file could not be read. The text names the path, never the content.
    #[error("{what} {path} could not be read")]
    File { what: &'static str, path: String },
    /// A step of the NATS exchange failed. The text holds the step and the error kind only.
    #[error("NATS error: {0}")]
    Nats(String),
}

impl ReaderError {
    fn exit(&self) -> Exit {
        match self {
            ReaderError::NoUrl => Exit::BadArgs,
            ReaderError::TooMany => Exit::TooMany,
            ReaderError::File { .. } | ReaderError::Nats(_) | ReaderError::ConsumerLimit => Exit::Nats,
        }
    }
}

pub(super) fn nats(step: &str, kind: impl std::fmt::Debug) -> ReaderError {
    ReaderError::Nats(format!("{step}: {kind:?}"))
}

fn nats_url(args: &ExportArgs) -> Result<String, ReaderError> {
    let url = match &args.nats_url_file {
        Some(path) => std::fs::read_to_string(path).map_err(|_| ReaderError::File {
            what: "--nats-url-file",
            path: path.display().to_string(),
        })?,
        None => std::env::var(URL_ENV).map_err(|_| ReaderError::NoUrl)?,
    };
    let url = url.trim().to_owned();
    if url.is_empty() { Err(ReaderError::NoUrl) } else { Ok(url) }
}

/// The connect options that the CLI reader and the export source share: the creds callback (a rotation-safe
/// re-read of the file), the client name, the inbox prefix and the CA bundle. The caller adds what is its own.
///
/// # Errors
///
/// [`ReaderError::File`] when the creds file is unreadable or is no credentials file.
pub(super) async fn connect_options(creds: Option<&std::path::Path>, ca: Option<&std::path::Path>, name: &str, inbox_prefix: &str) -> Result<async_nats::ConnectOptions, ReaderError> {
    let mut opts = match creds {
        Some(path) => {
            let path = path.display().to_string();
            let raw = tokio::fs::read_to_string(&path).await.map_err(|_| ReaderError::File { what: "--creds", path: path.clone() })?;
            paigasus_nats_creds::parse_credentials(&raw).map_err(|_| ReaderError::File { what: "--creds", path: path.clone() })?;
            async_nats::ConnectOptions::with_auth_callback(move |nonce| {
                let path = path.clone();
                async move { paigasus_nats_creds::auth_from_credentials(&path, &nonce).await }
            })
        }
        None => async_nats::ConnectOptions::new(),
    };
    opts = opts.name(name).custom_inbox_prefix(inbox_prefix);
    if let Some(ca) = ca {
        opts = opts.add_root_certificates(PathBuf::from(ca));
    }
    Ok(opts)
}

async fn connect(args: &ExportArgs, url: &str) -> Result<async_nats::Client, ReaderError> {
    let opts = connect_options(args.creds.as_deref(), args.ca.as_deref(), CLIENT_NAME, READER_INBOX_PREFIX).await?;
    opts.connect(url).await.map_err(|e| nats("connect", e.kind()))
}

/// What the reader returns: the events, and the time bound when the read stopped at it (R13).
#[derive(Debug)]
pub struct ReadResult {
    pub events: Vec<Exported>,
    /// `Some(until + max_lag)` when a message stored after that time ended the read, so that the stream holds
    /// later messages. `None` when the read reached the end of the stream, the count `num_pending` or the raw cap.
    pub stopped_at: Option<SystemTime>,
}

/// Read the events of `args.query.org` that JetStream stored from `since - max_lag` on, in stream order. The end of
/// the read is the first of three limits (P-13):
/// - the `num_pending` of the consumer at its creation;
/// - the first message that JetStream stored after `until + max_lag` (symmetric to the start at
///   `since - max_lag`; that message is not returned). The summary warns when this ended the read (R5, R13);
/// - a raw count above `2 x max_events` (saturating), which is `ReaderError::TooMany` (exit 4). This keeps
///   the buffer bounded before `export` makes its exact check of the unique events in the range.
///
/// # Errors
///
/// [`ReaderError`] when the URL, the connection, the consumer or the read fails.
pub async fn read(args: &ExportArgs) -> Result<Vec<Exported>, ReaderError> {
    read_bounded(args).await.map(|r| r.events)
}

/// [`read`], with the time bound that ended the read, for the summary warning (R13).
///
/// # Errors
///
/// [`ReaderError`] when the URL, the connection, the consumer or the read fails.
pub async fn read_bounded(args: &ExportArgs) -> Result<ReadResult, ReaderError> {
    let url = nats_url(args)?;
    let client = connect(args, &url).await?;
    let js = jetstream::new(client);
    let subject = subject_for(&args.query.org.to_string()).ok_or_else(|| ReaderError::Nats("the org has no subject".to_owned()))?;
    let start = args.query.since.checked_sub(args.query.max_lag).unwrap_or(SystemTime::UNIX_EPOCH);
    let stream = js.get_stream_no_info(STREAM).await.map_err(|e| nats("get stream", e.kind()))?;
    let consumer = stream
        .create_consumer(OrderedConfig {
            filter_subject: subject,
            deliver_policy: DeliverPolicy::ByStartTime {
                start_time: OffsetDateTime::from(start),
            },
            ..Default::default()
        })
        .await
        .map_err(|e| nats("create consumer", e.kind()))?;
    let pending = consumer.cached_info().num_pending;
    if pending == 0 {
        return Ok(ReadResult { events: Vec::new(), stopped_at: None });
    }
    let messages = consumer.messages().await.map_err(|e| nats("start read", e.kind()))?;
    read_loop(messages.map(|m| m.map_err(|e| nats("read", e.kind()))), pending, &args.query, CLI_MAX_READ_BYTES).await
}

/// The read loop of both readers. It reads messages until the first of four limits (P-13):
/// the `pending` count, the first message stored after `until + max_lag`, the raw count `2 x max_events`, and
/// `max_bytes` raw bytes. The byte limit stops BEFORE it admits a message that would pass it, so a read never
/// holds more than `max_bytes`; it fails with `TooMany`, not with a cut trace. A gap of 30 s with no message is
/// an error.
pub(super) async fn read_loop<S>(mut messages: S, pending: u64, query: &TraceQuery, max_bytes: usize) -> Result<ReadResult, ReaderError>
where
    S: futures::Stream<Item = Result<jetstream::Message, ReaderError>> + Unpin,
{
    let mut out: Vec<Exported> = Vec::new();
    let mut bytes = 0usize;
    let cap = query.max_events.saturating_mul(2);
    // `None` when the bound does not fit into a `SystemTime`: then there is no time bound.
    let stop_after = query.until.checked_add(query.max_lag);
    while (out.len() as u64) < pending {
        let next = tokio::time::timeout(IDLE_TIMEOUT, messages.next())
            .await
            .map_err(|_| ReaderError::Nats("read: no message for 30 s".to_owned()))?;
        let msg = match next {
            Some(Ok(msg)) => msg,
            Some(Err(e)) => return Err(e),
            None => return Err(ReaderError::Nats("read: the stream ended".to_owned())),
        };
        let info = msg.info().map_err(|e| ReaderError::Nats(format!("read: bad message info: {e}")))?;
        let stored_at = SystemTime::from(info.published);
        if let Some(bound) = stop_after.filter(|bound| stored_at > *bound) {
            return Ok(ReadResult { events: out, stopped_at: Some(bound) });
        }
        bytes = bytes.saturating_add(msg.message.payload.len());
        if bytes > max_bytes {
            return Err(ReaderError::TooMany);
        }
        out.push(Exported {
            stored_at,
            bytes: msg.message.payload.clone(),
        });
        if out.len() > cap {
            return Err(ReaderError::TooMany);
        }
    }
    Ok(ReadResult { events: out, stopped_at: None })
}

/// Write the trace. The result holds the identity of the `--out` file, or nothing when the trace goes to stdout.
fn write_all(args: &ExportArgs, protected: &[&Path], identities: &[FileIdentity], lines: &[String]) -> Result<Option<FileIdentity>, WriteError> {
    let mut text = lines.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    match &args.out {
        Some(path) => write_guarded_ids(path, protected, identities, text.as_bytes()).map(Some),
        None => std::io::stdout().lock().write_all(text.as_bytes()).map(|()| None).map_err(WriteError::Io),
    }
}

/// The whole command, after `decisions export`: read, export, write. The trace goes to `--out` or stdout. The
/// summary goes to stderr and to `--report`.
pub async fn run(args: Vec<String>) -> Exit {
    let args = match parse_args(args) {
        Ok(a) => a,
        Err(text) => {
            eprintln!("error: {text}\n{USAGE}");
            return Exit::BadArgs;
        }
    };
    // The schema work comes first, so that a bad schema never starts a NATS read.
    let relaxed = match &args.policy_schema {
        Some(path) => {
            let prepared = read_policy_schema(path).and_then(|input| {
                let relaxed = relax(&input.text).map_err(|e| e.to_string())?;
                let declared = gateway_actions(&relaxed).map_err(|e| e.to_string())?;
                Ok((relaxed, declared, input.identity))
            });
            match prepared {
                Ok(pair) => Some(pair),
                Err(e) => {
                    eprintln!("error: {e}");
                    return Exit::BadArgs;
                }
            }
        }
        None => None,
    };
    let read = match read_bounded(&args).await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return e.exit();
        }
    };
    let mut result = match export(&args.query, read.events) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return e.exit();
        }
    };
    result.summary.read_stopped_at = read.stopped_at;
    // `parse_args` makes sure that `--out` is set when `--policy-schema` is set.
    let relaxed_file = args.out.as_deref().filter(|_| relaxed.is_some()).map(relaxed_path);
    if let Some((_, declared, _)) = &relaxed {
        result.summary.replay_schema = relaxed_file.clone();
        result.summary.undeclared = count_undeclared(&result.actions, declared);
    }
    let summary = result.summary.to_string();
    // A hard link or a symlink made after `parse_args` must not let the trace replace another input or output.
    if let Some(out) = &args.out
        && let Some(flag) = out_alias(out, args.policy_schema.as_deref(), args.report.as_deref(), relaxed_file.as_deref())
    {
        eprintln!("error: --out must not be the same file as {flag}");
        return Exit::BadArgs;
    }
    let trace_protected: Vec<&Path> = args.policy_schema.iter().chain(args.report.iter()).map(PathBuf::as_path).chain(relaxed_file.as_deref()).collect();
    // The identity of the opened schema does not depend on its path after the read.
    let schema_ids: Vec<FileIdentity> = relaxed.iter().map(|(_, _, identity)| *identity).collect();
    let trace_id = match write_all(&args, &trace_protected, &schema_ids, &result.lines) {
        Ok(identity) => identity,
        Err(WriteError::Alias) => {
            eprintln!("error: --out must not be the same file as --policy-schema, --report or the relaxed schema file");
            return Exit::BadArgs;
        }
        Err(WriteError::Io(e)) => {
            eprintln!("error: the trace could not be written: {e}");
            return Exit::Nats;
        }
    };
    // A finished output stays protected by its identity, even if another process renames it later.
    let mut done_ids: Vec<FileIdentity> = schema_ids.iter().copied().chain(trace_id).collect();
    if let (Some((text, _, _)), Some(path)) = (&relaxed, &relaxed_file) {
        let others: Vec<&Path> = args.out.iter().chain(args.report.iter()).chain(args.policy_schema.iter()).map(PathBuf::as_path).collect();
        match write_guarded_ids(path, &others, &done_ids, text.as_bytes()) {
            Ok(identity) => done_ids.push(identity),
            Err(WriteError::Alias) => {
                eprintln!("error: the relaxed schema file must not be the same file as --out, --report or --policy-schema");
                return Exit::BadArgs;
            }
            Err(WriteError::Io(e)) => {
                eprintln!("error: the relaxed schema could not be written: {e}");
                return Exit::Nats;
            }
        }
    }
    eprint!("{summary}");
    if let Some(path) = &args.report {
        let others: Vec<&Path> = args.out.iter().chain(args.policy_schema.iter()).map(PathBuf::as_path).chain(relaxed_file.as_deref()).collect();
        match write_guarded_ids(path, &others, &done_ids, summary.as_bytes()) {
            Ok(_) => {}
            Err(WriteError::Alias) => {
                eprintln!("error: {}", report_alias_text(relaxed_file.is_some()));
                return Exit::BadArgs;
            }
            Err(WriteError::Io(e)) => {
                eprintln!("error: the report could not be written: {e}");
                return Exit::Nats;
            }
        }
    }
    Exit::Done
}

/// The error text for a `--report` file that aliases another output. The text names the relaxed schema file
/// only when one is written.
fn report_alias_text(has_relaxed_file: bool) -> &'static str {
    if has_relaxed_file {
        "--report must be a different file from --out and the relaxed schema file"
    } else {
        "--out and --report must be different files"
    }
}

/// The flag whose file is the same existing file as `--out`, if any.
fn out_alias(out: &Path, policy_schema: Option<&Path>, report: Option<&Path>, relaxed: Option<&Path>) -> Option<&'static str> {
    [("--policy-schema", policy_schema), ("--report", report), ("the relaxed schema file", relaxed)]
        .into_iter()
        .find(|(_, other)| other.is_some_and(|other| same_existing_file(out, other)))
        .map(|(flag, _)| flag)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::adapters::decision_log::guarded_write::write_guarded;

    #[test]
    fn a_relaxed_file_hard_linked_to_a_renamed_policy_schema_is_refused_and_the_schema_stays() {
        let dir = tempfile::tempdir().unwrap();
        let (schema, moved, relaxed) = (
            dir.path().join("policy.cedarschema"),
            dir.path().join("moved.cedarschema"),
            dir.path().join("trace.dw.replay.cedarschema"),
        );
        std::fs::write(&schema, "schema").unwrap();
        let read = super::super::replay_schema::read_policy_schema(&schema).unwrap();
        std::fs::rename(&schema, &moved).unwrap();
        std::fs::hard_link(&moved, &relaxed).unwrap();
        let result = write_guarded_ids(&relaxed, &[&schema], &[read.identity], "relaxed".as_bytes());
        assert!(matches!(result, Err(WriteError::Alias)));
        assert_eq!(std::fs::read_to_string(&moved).unwrap(), "schema");
    }

    #[test]
    fn a_hard_link_relaxed_file_to_the_policy_schema_is_refused_and_the_schema_stays() {
        let dir = tempfile::tempdir().unwrap();
        let (schema, relaxed) = (dir.path().join("policy.cedarschema"), dir.path().join("trace.dw.replay.cedarschema"));
        std::fs::write(&schema, "schema").unwrap();
        std::fs::hard_link(&schema, &relaxed).unwrap();
        assert!(matches!(write_guarded(&relaxed, &[&schema], "relaxed".as_bytes()), Err(WriteError::Alias)));
        assert_eq!(std::fs::read_to_string(&schema).unwrap(), "schema");
    }

    #[test]
    fn a_hard_link_out_to_the_policy_schema_is_found_before_the_trace_write() {
        let dir = tempfile::tempdir().unwrap();
        let (schema, out) = (dir.path().join("policy.cedarschema"), dir.path().join("trace.dw"));
        std::fs::write(&schema, "schema").unwrap();
        std::fs::hard_link(&schema, &out).unwrap();
        assert_eq!(out_alias(&out, Some(&schema), None, None), Some("--policy-schema"));
        assert_eq!(std::fs::read_to_string(&schema).unwrap(), "schema");
    }

    #[test]
    fn a_hard_link_report_is_refused_and_the_trace_stays() {
        let dir = tempfile::tempdir().unwrap();
        let (out, report) = (dir.path().join("trace.dw"), dir.path().join("report.txt"));
        std::fs::write(&out, "trace").unwrap();
        std::fs::hard_link(&out, &report).unwrap();
        assert!(matches!(write_guarded(&report, &[&out], "summary".as_bytes()), Err(WriteError::Alias)));
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "trace");
    }

    #[test]
    fn a_dangling_symlink_report_to_the_trace_is_refused_and_the_trace_stays() {
        let dir = tempfile::tempdir().unwrap();
        let (out, report) = (dir.path().join("trace.dw"), dir.path().join("report.txt"));
        std::os::unix::fs::symlink(&out, &report).unwrap();
        // The up-front check ran while the trace did not exist. Now the trace is written.
        std::fs::write(&out, "trace").unwrap();
        assert!(matches!(write_guarded(&report, &[&out], "summary".as_bytes()), Err(WriteError::Alias)));
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "trace");
    }

    #[test]
    fn a_hard_link_relaxed_file_is_refused_and_the_trace_stays() {
        let dir = tempfile::tempdir().unwrap();
        let (out, relaxed) = (dir.path().join("trace.dw"), dir.path().join("trace.dw.replay.cedarschema"));
        std::fs::write(&out, "trace").unwrap();
        std::fs::hard_link(&out, &relaxed).unwrap();
        assert!(matches!(write_guarded(&relaxed, &[&out], "relaxed".as_bytes()), Err(WriteError::Alias)));
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "trace");
    }

    #[test]
    fn a_dangling_symlink_relaxed_file_to_the_trace_is_refused_and_the_trace_stays() {
        let dir = tempfile::tempdir().unwrap();
        let (out, relaxed) = (dir.path().join("trace.dw"), dir.path().join("trace.dw.replay.cedarschema"));
        std::os::unix::fs::symlink(&out, &relaxed).unwrap();
        std::fs::write(&out, "trace").unwrap();
        assert!(matches!(write_guarded(&relaxed, &[&out], "relaxed".as_bytes()), Err(WriteError::Alias)));
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "trace");
    }

    #[test]
    fn a_report_that_is_a_hard_link_of_the_relaxed_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (out, relaxed, report) = (dir.path().join("trace.dw"), dir.path().join("trace.dw.replay.cedarschema"), dir.path().join("report.txt"));
        std::fs::write(&out, "trace").unwrap();
        std::fs::write(&relaxed, "relaxed").unwrap();
        std::fs::hard_link(&relaxed, &report).unwrap();
        assert!(matches!(write_guarded(&report, &[&out, &relaxed], "summary".as_bytes()), Err(WriteError::Alias)));
        assert_eq!(std::fs::read_to_string(&relaxed).unwrap(), "relaxed");
    }

    #[test]
    fn a_hard_link_out_to_the_policy_schema_made_after_parse_is_refused_by_the_trace_write() {
        let dir = tempfile::tempdir().unwrap();
        let (schema, out) = (dir.path().join("policy.cedarschema"), dir.path().join("trace.dw"));
        std::fs::write(&schema, "schema").unwrap();
        std::fs::hard_link(&schema, &out).unwrap();
        assert!(matches!(write_guarded(&out, &[&schema], b"trace"), Err(WriteError::Alias)));
        assert_eq!(std::fs::read_to_string(&schema).unwrap(), "schema");
    }

    #[test]
    fn a_hard_link_report_to_the_policy_schema_is_refused_and_the_schema_stays() {
        let dir = tempfile::tempdir().unwrap();
        let (schema, out, report) = (dir.path().join("policy.cedarschema"), dir.path().join("trace.dw"), dir.path().join("report.txt"));
        std::fs::write(&schema, "schema").unwrap();
        std::fs::hard_link(&schema, &report).unwrap();
        assert!(matches!(write_guarded(&report, &[&out, &schema], b"summary"), Err(WriteError::Alias)));
        assert_eq!(std::fs::read_to_string(&schema).unwrap(), "schema");
    }

    #[test]
    fn a_hard_link_out_to_the_relaxed_file_is_found_before_the_trace_write() {
        let dir = tempfile::tempdir().unwrap();
        let (relaxed, out) = (dir.path().join("r.cedarschema"), dir.path().join("trace.dw"));
        std::fs::write(&relaxed, "relaxed").unwrap();
        std::fs::hard_link(&relaxed, &out).unwrap();
        assert_eq!(out_alias(&out, None, None, Some(&relaxed)), Some("the relaxed schema file"));
    }

    #[test]
    fn distinct_destinations_are_not_an_out_alias() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, c, d) = (dir.path().join("a"), dir.path().join("b"), dir.path().join("c"), dir.path().join("d"));
        for p in [&a, &b, &c, &d] {
            std::fs::write(p, "x").unwrap();
        }
        assert_eq!(out_alias(&a, Some(&b), Some(&c), Some(&d)), None);
    }

    #[test]
    fn the_report_alias_text_names_the_relaxed_file_only_when_there_is_one() {
        assert_eq!(report_alias_text(false), "--out and --report must be different files");
        assert_eq!(report_alias_text(true), "--report must be a different file from --out and the relaxed schema file");
    }

    #[test]
    fn a_relaxed_file_hard_linked_to_a_renamed_trace_is_refused_by_the_trace_identity() {
        let dir = tempfile::tempdir().unwrap();
        let (out, moved, relaxed) = (dir.path().join("trace.dw"), dir.path().join("moved.dw"), dir.path().join("trace.dw.replay.cedarschema"));
        let trace_id = write_guarded_ids(&out, &[], &[], b"trace").unwrap();
        std::fs::rename(&out, &moved).unwrap();
        std::fs::hard_link(&moved, &relaxed).unwrap();
        // The `--out` path does not exist now, so only the identity can find the alias.
        let result = write_guarded_ids(&relaxed, &[&out], &[trace_id], b"relaxed");
        assert!(matches!(result, Err(WriteError::Alias)));
        assert_eq!(std::fs::read_to_string(&moved).unwrap(), "trace");
    }

    #[test]
    fn a_report_hard_linked_to_a_renamed_relaxed_file_is_refused_by_the_relaxed_identity() {
        let dir = tempfile::tempdir().unwrap();
        let (out, relaxed, moved, report) = (
            dir.path().join("trace.dw"),
            dir.path().join("trace.dw.replay.cedarschema"),
            dir.path().join("moved.cedarschema"),
            dir.path().join("report.txt"),
        );
        let trace_id = write_guarded_ids(&out, &[], &[], b"trace").unwrap();
        let relaxed_id = write_guarded_ids(&relaxed, &[&out], &[trace_id], b"relaxed").unwrap();
        std::fs::rename(&relaxed, &moved).unwrap();
        std::fs::hard_link(&moved, &report).unwrap();
        let result = write_guarded_ids(&report, &[&out, &relaxed], &[trace_id, relaxed_id], b"summary");
        assert!(matches!(result, Err(WriteError::Alias)));
        assert_eq!(std::fs::read_to_string(&moved).unwrap(), "relaxed");
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "trace");
    }

    #[test]
    fn distinct_outputs_are_all_written_with_the_kept_identities() {
        let dir = tempfile::tempdir().unwrap();
        let (out, relaxed, report) = (dir.path().join("trace.dw"), dir.path().join("trace.dw.replay.cedarschema"), dir.path().join("report.txt"));
        let trace_id = write_guarded_ids(&out, &[&relaxed, &report], &[], b"trace").unwrap();
        let relaxed_id = write_guarded_ids(&relaxed, &[&out, &report], &[trace_id], b"relaxed").unwrap();
        write_guarded_ids(&report, &[&out, &relaxed], &[trace_id, relaxed_id], b"summary").unwrap();
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "trace");
        assert_eq!(std::fs::read_to_string(&relaxed).unwrap(), "relaxed");
        assert_eq!(std::fs::read_to_string(&report).unwrap(), "summary");
    }

    #[test]
    fn two_different_files_still_work() {
        let dir = tempfile::tempdir().unwrap();
        let (out, report) = (dir.path().join("trace.dw"), dir.path().join("report.txt"));
        std::fs::write(&out, "trace").unwrap();
        assert!(write_guarded(&report, &[&out], "summary".as_bytes()).is_ok());
        assert_eq!(std::fs::read_to_string(&report).unwrap(), "summary");
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "trace");
    }
}
