// SPDX-License-Identifier: Apache-2.0

//! SMA-755 Task 13, § 5.11: the reader and the CLI binary against a real JetStream. Six events of two orgs
//! go into a stream made with `stream_config(STREAM_BYTES)`. The reader returns the four of one org, in stream order. The
//! real `paigasus-gateway decisions export` binary writes a trace file of `@` lines only and exits 0. The
//! reader is bounded by the stored time (`until + max_lag`) and by a raw count (`2 x max_events`).
//!
//! The reader bounds by the JetStream stored time, which is the real clock. So every range here is made
//! around "now", and `decided_at` values are seconds after the start of the test.

use std::path::Path;
use std::time::{Duration, SystemTime};

use async_nats::jetstream;
use bytes::Bytes;
use paigasus_gateway::adapters::decision_log::jetstream as dl_js;
use paigasus_gateway::adapters::decision_log::proto::{from_event, to_event};
use paigasus_gateway::adapters::decision_log::reader::{self, ReaderError};
use paigasus_gateway::application::decision_export::parse_args;
use paigasus_gateway_core::decision_log::{DecisionRecord, RecordHeader, ReportedCall, build_response};
use paigasus_gateway_core::{Basis, BlockCode, DecisionContext, ReportDecision, ReportEntry};
use paigasus_kernel::CedarUid;
use prost::Message;
use tempfile::TempDir;
use testcontainers_modules::nats::Nats;
use testcontainers_modules::testcontainers::{ContainerAsync, ImageExt};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

const ORG_A: &str = "0190a100-0000-7000-8000-0000000000a1";
const ORG_B: &str = "0190a100-0000-7000-8000-0000000000b2";

fn now_secs() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs()
}

fn rfc3339(secs: u64) -> String {
    OffsetDateTime::from_unix_timestamp(i64::try_from(secs).unwrap()).unwrap().format(&Rfc3339).unwrap()
}

/// `--since` and `--until` around `t0`: `[t0 - 10, t0 + 60)`. The stored time of an event of the test is below
/// `t0 + 60`, so the time bound `until + max_lag` does not stop the read.
fn range(t0: u64) -> Vec<String> {
    ["--since".to_owned(), rfc3339(t0 - 10), "--until".to_owned(), rfc3339(t0 + 60)].to_vec()
}

fn record(org: &str, decided: u64, seq: u64, id: u128) -> DecisionRecord {
    let entry = ReportEntry {
        choice: 0,
        position: 0,
        name: "Get_Weather".into(),
        decision: ReportDecision::Block,
        basis: Some(Basis::Decider),
        code: Some(BlockCode::Policy),
        enforced: Some(true),
        reason: None,
    };
    let ctx = DecisionContext::new("prn:pgs:iam:::user/u", format!("prn:pgs:iam:::organization/{org}"), Some("req-1".into()));
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(decided);
    let header = RecordHeader::new(Uuid::from_u128(id), at, Uuid::from_u128(1), seq, Some(Uuid::try_parse(org).unwrap()));
    let mut r = build_response(header, &ctx, &ReportedCall::new(entry, None, None));
    r.principal = Some(CedarUid {
        entity_type: "Pgs::Iam::User".into(),
        entity_id: "u".into(),
    });
    r
}

struct Stack {
    _node: ContainerAsync<Nats>,
    url: String,
    js: jetstream::Context,
}

/// The `max_bytes` of the stream of these tests. JetStream reserves the full `max_bytes` of a stream from the file
/// store when it makes the stream. A broker with no config derives its store from the free disk of the host, so a
/// stream of `MAX_BYTES` (18 GiB) fails with 10047 on a small CI runner. So the stream is small, and the store is
/// fixed (see `STORE_CONF`). No test here depends on the size.
const STREAM_BYTES: i64 = 67_108_864;
/// A broker with a fixed JetStream file store of 1 GiB, so that the tests do not depend on the free disk of the host.
const STORE_CONF: &str = r#"
port: 4222
jetstream: { store_dir: "/tmp/js", max_file_store: 1073741824 }
"#;

async fn stack(what: &str) -> Option<Stack> {
    stack_with(what, None).await
}

/// `stack`, with a `max_consumers` limit on the stream when given (P8: the plain stack has no accounts).
async fn stack_with(what: &str, max_consumers: Option<i32>) -> Option<Stack> {
    let image = Nats::default()
        .with_cmd(["-c", "/etc/nats-test.conf"])
        .with_copy_to("/etc/nats-test.conf", STORE_CONF.as_bytes().to_vec());
    let node = paigasus_test_docker::start_or_skip(image, what).await?;
    let port = paigasus_test_docker::mapped_port(&node, 4222, what).await;
    let url = format!("nats://127.0.0.1:{port}");
    let js = jetstream::new(async_nats::connect(&url).await.expect("the test client connects"));
    let mut config = dl_js::stream_config(STREAM_BYTES);
    if let Some(n) = max_consumers {
        config.max_consumers = n;
    }
    js.create_stream(config).await.expect("the stream is made");
    Some(Stack { _node: node, url, js })
}

async fn publish(js: &jetstream::Context, r: &DecisionRecord) {
    let subject = dl_js::subject_for(&r.org.unwrap().to_string()).expect("a subject");
    let ack = js.publish(subject, Bytes::from(to_event(r).encode_to_vec())).await.expect("publish");
    ack.await.expect("the PubAck");
}

fn args_with(extra: &[String], url_file: &Path) -> paigasus_gateway::application::decision_export::ExportArgs {
    let mut argv: Vec<String> = vec!["--org".to_owned(), ORG_A.to_owned()];
    argv.extend(extra.iter().cloned());
    argv.extend(["--nats-url-file".to_owned(), url_file.display().to_string()]);
    parse_args(argv).expect("arguments")
}

fn run_cli(url: &str, extra: &[String], out: &Path, report: &Path) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_paigasus-gateway"))
        .args(["decisions", "export", "--org", ORG_A])
        .args(extra)
        .arg("--out")
        .arg(out)
        .arg("--report")
        .arg(report)
        .env("PAIGASUS_NATS_URL", url)
        .output()
        .expect("run the paigasus-gateway binary")
}

fn ids(read: &[paigasus_gateway::application::decision_export::Exported]) -> Vec<u128> {
    read.iter()
        .map(|e| {
            let ev = paigasus_proto::paigasus::gateway::v1::ToolDecisionEvent::decode(e.bytes.as_ref()).expect("a ToolDecisionEvent");
            from_event(ev).expect("an event").decision_id.as_u128()
        })
        .collect()
}

#[tokio::test]
async fn the_reader_and_the_binary_export_one_org() {
    let Some(stack) = stack("decision_export_nats").await else {
        return;
    };
    let t0 = now_secs();
    // Six events, two orgs, in this stream order. The sequences of ORG_A are 1 to 4.
    for r in [
        record(ORG_A, t0 + 1, 1, 1),
        record(ORG_B, t0 + 1, 1, 2),
        record(ORG_A, t0 + 2, 2, 3),
        record(ORG_A, t0 + 3, 3, 4),
        record(ORG_B, t0 + 2, 2, 5),
        record(ORG_A, t0 + 4, 4, 6),
    ] {
        publish(&stack.js, &r).await;
    }

    let dir = TempDir::new().unwrap();
    let url_file = dir.path().join("nats-url");
    std::fs::write(&url_file, format!("{}\n", stack.url)).unwrap();
    let args = args_with(&range(t0), &url_file);
    let read = reader::read(&args).await.expect("the reader reads");
    assert_eq!(read.len(), 4, "only the events of ORG_A");
    assert_eq!(ids(&read), [1, 3, 4, 6], "in stream order");
    assert!(read.iter().all(|e| e.stored_at >= SystemTime::UNIX_EPOCH + Duration::from_secs(t0)), "stored_at is the JetStream time");

    let out = dir.path().join("trace.log");
    let report = dir.path().join("report.txt");
    let (url2, out2, report2, extra) = (stack.url.clone(), out.clone(), report.clone(), range(t0));
    let output = tokio::task::spawn_blocking(move || run_cli(&url2, &extra, &out2, &report2)).await.unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    let trace = std::fs::read_to_string(&out).unwrap();
    let lines: Vec<&str> = trace.lines().collect();
    assert_eq!(lines.len(), 4, "{trace}");
    assert!(lines.iter().all(|l| l.starts_with('@')), "the trace holds only @ lines: {trace}");
    for (line, ts) in lines.iter().zip([1, 2, 3, 4]) {
        assert!(line.starts_with(&format!("@{} ", t0 + ts)), "{line}");
    }
    assert!(output.stdout.is_empty(), "with --out the trace is not on stdout");
    let r = range(t0);
    assert!(
        stderr.starts_with(&format!("exported 4 decisions for org {ORG_A} from {} to {} (until exclusive)\n", r[1], r[3])),
        "{stderr}"
    );
    assert!(stderr.contains("sequence gaps: none"), "{stderr}");
    assert!(!stderr.contains("the read stopped at"), "the read reached the end of the stream: {stderr}");
    assert_eq!(std::fs::read_to_string(&report).unwrap(), stderr, "the report is the stderr summary");

    // `--policy-schema`: the relaxed copy is written beside the trace, and the summary names it. The records name
    // `Get_Weather`, which the schema does not declare, so the summary counts the four lines as undeclared.
    let schema_text = "namespace Pgs::Iam { entity Principal; entity Organization; entity User; }\n\
namespace Pgs::Gateway { action search appliesTo { principal: [Pgs::Iam::User], resource: [Pgs::Iam::Organization], context: { input: { q: String } } }; }\n";
    let schema = dir.path().join("schema.cedarschema");
    std::fs::write(&schema, schema_text).unwrap();
    let (out_b, report_b) = (dir.path().join("trace2.log"), dir.path().join("report2.txt"));
    let mut extra_b = range(t0);
    extra_b.extend(["--policy-schema".to_owned(), schema.display().to_string()]);
    let (url3, out3, report3) = (stack.url.clone(), out_b.clone(), report_b.clone());
    let output_b = tokio::task::spawn_blocking(move || run_cli(&url3, &extra_b, &out3, &report3)).await.unwrap();
    let stderr_b = String::from_utf8_lossy(&output_b.stderr).to_string();
    assert_eq!(output_b.status.code(), Some(0), "stderr: {stderr_b}");
    let relaxed_file = dir.path().join("trace2.log.replay.cedarschema");
    assert_eq!(
        std::fs::read_to_string(&relaxed_file).unwrap(),
        paigasus_gateway_core::decision_log::replay_schema::relax(schema_text).unwrap()
    );
    assert!(stderr_b.contains(&format!("Replay against {}.", relaxed_file.display())), "{stderr_b}");
    assert!(stderr_b.contains("WARNING: 4 lines name an action that"), "{stderr_b}");

    // A URL on argv is refused at the CLI boundary. The command is complete otherwise (a valid range and a URL in
    // the environment), so only `--nats-url` can make it fail. The error names the flag and never prints its value.
    let bad = std::process::Command::new(env!("CARGO_BIN_EXE_paigasus-gateway"))
        .args(["decisions", "export", "--org", ORG_A])
        .args(range(t0))
        .args(["--nats-url", "nats://user:secret-pw@127.0.0.1:4222"])
        .env("PAIGASUS_NATS_URL", &stack.url)
        .output()
        .unwrap();
    let bad_stderr = String::from_utf8_lossy(&bad.stderr).to_string();
    assert_eq!(bad.status.code(), Some(1), "{bad_stderr}");
    assert!(bad_stderr.contains("unknown argument --nats-url"), "the error names the flag: {bad_stderr}");
    assert!(!bad_stderr.contains("secret-pw") && !bad_stderr.contains("nats://"), "the error never prints the value: {bad_stderr}");
    assert!(bad.stdout.is_empty(), "no trace on a refused command");
}

#[tokio::test]
async fn the_reader_stops_at_the_first_message_stored_after_until_plus_max_lag() {
    let Some(stack) = stack("decision_export_nats").await else {
        return;
    };
    let t0 = now_secs();
    publish(&stack.js, &record(ORG_A, t0, 1, 1)).await;
    publish(&stack.js, &record(ORG_A, t0, 2, 2)).await;
    // `until` is the whole second of this instant, so `until + 1 s` is below the stored time of the next two.
    let until = now_secs();
    tokio::time::sleep(Duration::from_secs(4)).await;
    publish(&stack.js, &record(ORG_A, t0, 3, 3)).await;
    publish(&stack.js, &record(ORG_A, t0, 4, 4)).await;

    let dir = TempDir::new().unwrap();
    let url_file = dir.path().join("nats-url");
    std::fs::write(&url_file, &stack.url).unwrap();
    let extra: Vec<String> = [
        "--since".to_owned(),
        rfc3339(until - 100),
        "--until".to_owned(),
        rfc3339(until),
        "--max-lag".to_owned(),
        "1s".to_owned(),
    ]
    .to_vec();
    let read = reader::read(&args_with(&extra, &url_file)).await.expect("the reader reads and ends");
    assert_eq!(ids(&read), [1, 2], "the events stored after until + max_lag are not returned");

    // R13: the read stopped at the bound with later messages in the stream, so the summary says so and
    // names the flag that moves the bound.
    let bounded = reader::read_bounded(&args_with(&extra, &url_file)).await.expect("the reader reads and ends");
    assert!(bounded.stopped_at.is_some(), "the bound ended the read");
    let dir2 = TempDir::new().unwrap();
    let (out, report) = (dir2.path().join("trace.log"), dir2.path().join("report.txt"));
    let (url2, out2, report2, extra2) = (stack.url.clone(), out.clone(), report.clone(), extra.clone());
    let output = tokio::task::spawn_blocking(move || run_cli(&url2, &extra2, &out2, &report2)).await.unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert!(stderr.contains("WARNING: the read stopped at") && stderr.contains("--max-lag"), "{stderr}");
}

#[tokio::test]
async fn the_reader_stops_with_too_many_above_twice_max_events() {
    let Some(stack) = stack("decision_export_nats").await else {
        return;
    };
    let t0 = now_secs();
    for n in 1..=6u64 {
        publish(&stack.js, &record(ORG_A, t0 + n, n, u128::from(n))).await;
    }
    let dir = TempDir::new().unwrap();
    let url_file = dir.path().join("nats-url");
    std::fs::write(&url_file, &stack.url).unwrap();

    // The cap is 2 x max_events raw messages: 6 messages are inside the cap of --max-events 3 ...
    let mut three = range(t0);
    three.extend(["--max-events".to_owned(), "3".to_owned()]);
    let read = reader::read(&args_with(&three, &url_file)).await.expect("6 messages are not above the cap of 6");
    assert_eq!(read.len(), 6);
    // ... and above the cap of --max-events 2, which is 4. The reader stops before it holds all six.
    let mut two = range(t0);
    two.extend(["--max-events".to_owned(), "2".to_owned()]);
    let err = reader::read(&args_with(&two, &url_file)).await.expect_err("6 messages are above the cap of 4");
    assert!(matches!(err, ReaderError::TooMany), "{err}");

    // The binary exits 4 and writes no trace.
    let out = dir.path().join("trace.log");
    let report = dir.path().join("report.txt");
    let (url, out2, report2) = (stack.url.clone(), out.clone(), report.clone());
    let output = tokio::task::spawn_blocking(move || run_cli(&url, &two, &out2, &report2)).await.unwrap();
    assert_eq!(output.status.code(), Some(4), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert!(!out.exists(), "a failed export writes no trace");
}

// ---- Task 12: the export source (SMA-802) ----

use paigasus_gateway::adapters::decision_log::export_source::{ExportConnection, NatsDecisionSource};
use paigasus_gateway::application::decision_export::{RecordStream, TraceQuery};
use paigasus_gateway::application::decision_source::DecisionSource;
use secrecy::SecretString;

fn trace_query(t0: u64, org: &str) -> TraceQuery {
    TraceQuery {
        records: RecordStream::Gateway,
        org: Uuid::try_parse(org).unwrap(),
        since: SystemTime::UNIX_EPOCH + Duration::from_secs(t0 - 10),
        until: SystemTime::UNIX_EPOCH + Duration::from_secs(t0 + 60),
        principal: None,
        api_key: None,
        max_lag: Duration::from_secs(1),
        max_events: 1_000_000,
    }
}

async fn source(url: &str, max_read_bytes: usize) -> NatsDecisionSource {
    let conn = ExportConnection {
        url: SecretString::from(url.to_owned()),
        creds_file: None,
        ca_file: None,
    };
    NatsDecisionSource::connect(conn, max_read_bytes).await.expect("the source connects")
}

async fn consumer_count(js: &jetstream::Context) -> usize {
    js.get_stream(dl_js::STREAM).await.expect("the stream").cached_info().state.consumer_count
}

/// Poll until the consumer count is `want`, for at most `limit`. Returns the time it took, or the last count.
async fn wait_consumers(js: &jetstream::Context, want: usize, limit: Duration) -> Result<Duration, usize> {
    let start = std::time::Instant::now();
    loop {
        let n = consumer_count(js).await;
        if n == want {
            return Ok(start.elapsed());
        }
        if start.elapsed() > limit {
            return Err(n);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn the_export_source_reads_only_its_org() {
    let Some(stack) = stack("decision_export_nats").await else {
        return;
    };
    let t0 = now_secs();
    for r in [
        record(ORG_A, t0 + 1, 1, 1),
        record(ORG_B, t0 + 1, 1, 2),
        record(ORG_A, t0 + 2, 2, 3),
        record(ORG_B, t0 + 2, 2, 4),
        record(ORG_A, t0 + 3, 3, 5),
    ] {
        publish(&stack.js, &r).await;
    }
    let src = source(&stack.url, 1 << 20).await;
    let read = src.read(&trace_query(t0, ORG_A)).await.expect("the source reads");
    assert_eq!(ids(&read.events), vec![1, 3, 5]);
    assert!(read.stopped_at.is_none());
    let took = wait_consumers(&stack.js, 0, Duration::from_secs(2)).await.expect("the consumer is deleted after a read");
    eprintln!("consumer gone {took:?} after a finished read");
}

#[tokio::test]
async fn a_dropped_read_deletes_its_consumer() {
    let Some(stack) = stack("decision_export_nats").await else {
        return;
    };
    let t0 = now_secs();
    let bytes = Bytes::from(to_event(&record(ORG_A, t0 + 1, 1, 1)).encode_to_vec());
    let subject = dl_js::subject_for(ORG_A).unwrap();
    // Many events, so that the read is still running when the test drops it.
    for _ in 0..40 {
        let mut acks = Vec::new();
        for _ in 0..500 {
            acks.push(stack.js.publish(subject.clone(), bytes.clone()).await.expect("publish"));
        }
        for ack in acks {
            ack.await.expect("the PubAck");
        }
    }
    let src = source(&stack.url, 1 << 30).await;
    let query = trace_query(t0, ORG_A);
    let task = tokio::spawn(async move { src.read(&query).await });
    wait_consumers(&stack.js, 1, Duration::from_secs(5)).await.expect("the read made its consumer");
    assert!(!task.is_finished(), "the read must still run when it is dropped, or the test proves nothing");
    task.abort();
    let _ = task.await;
    let took = wait_consumers(&stack.js, 0, Duration::from_secs(2)).await.expect("the dropped read deleted its consumer");
    eprintln!("consumer gone {took:?} after a dropped read");
}

#[tokio::test]
async fn the_export_source_refuses_more_raw_bytes_than_its_budget() {
    let Some(stack) = stack("decision_export_nats").await else {
        return;
    };
    let t0 = now_secs();
    for n in 1..=20u64 {
        publish(&stack.js, &record(ORG_A, t0 + 1, n, u128::from(n))).await;
    }
    let src = source(&stack.url, 1024).await;
    let err = src.read(&trace_query(t0, ORG_A)).await.expect_err("20 events are above 1 KiB");
    assert!(matches!(err, ReaderError::TooMany), "{err}");
    wait_consumers(&stack.js, 0, Duration::from_secs(2)).await.expect("the consumer is deleted after the error");
}

#[tokio::test]
async fn the_export_source_refuses_more_raw_events_than_twice_max_events() {
    let Some(stack) = stack("decision_export_nats").await else {
        return;
    };
    let t0 = now_secs();
    for n in 1..=6u64 {
        publish(&stack.js, &record(ORG_A, t0 + 1, n, u128::from(n))).await;
    }
    let mut q = trace_query(t0, ORG_A);
    q.max_events = 2;
    let err = source(&stack.url, 1 << 20).await.read(&q).await.expect_err("6 raw events are above the cap of 2 x 2");
    assert!(matches!(err, ReaderError::TooMany), "{err}");
    q.max_events = 3;
    assert_eq!(source(&stack.url, 1 << 20).await.read(&q).await.expect("6 raw events equal the cap of 2 x 3").events.len(), 6);
    wait_consumers(&stack.js, 0, Duration::from_secs(2)).await.expect("the consumer is deleted after the error");
}

#[tokio::test]
async fn the_byte_cap_admits_a_total_that_equals_it() {
    let Some(stack) = stack("decision_export_nats").await else {
        return;
    };
    let t0 = now_secs();
    let r = record(ORG_A, t0 + 1, 1, 1);
    let one = to_event(&r).encode_to_vec().len();
    publish(&stack.js, &r).await;
    publish(&stack.js, &record(ORG_A, t0 + 1, 2, 2)).await;
    let q = trace_query(t0, ORG_A);
    let two = to_event(&record(ORG_A, t0 + 1, 2, 2)).encode_to_vec().len();
    assert_eq!(source(&stack.url, one + two).await.read(&q).await.expect("equal to the cap is inside").events.len(), 2);
    let err = source(&stack.url, one + two - 1).await.read(&q).await.expect_err("one byte above the cap");
    assert!(matches!(err, ReaderError::TooMany), "{err}");
}

#[tokio::test]
async fn a_full_consumer_budget_is_consumer_limit() {
    let Some(stack) = stack_with("decision_export_nats", Some(1)).await else {
        return;
    };
    let t0 = now_secs();
    publish(&stack.js, &record(ORG_A, t0 + 1, 1, 1)).await;
    let stream = stack.js.get_stream(dl_js::STREAM).await.unwrap();
    stream
        .create_consumer(async_nats::jetstream::consumer::pull::Config {
            durable_name: Some("holder".to_owned()),
            ..Default::default()
        })
        .await
        .expect("the one allowed consumer");
    let src = source(&stack.url, 1 << 20).await;
    let err = src.read(&trace_query(t0, ORG_A)).await.expect_err("no free consumer");
    assert!(matches!(err, ReaderError::ConsumerLimit), "{err}");
}
