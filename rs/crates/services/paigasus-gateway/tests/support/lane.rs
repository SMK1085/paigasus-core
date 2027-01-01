// SPDX-License-Identifier: Apache-2.0

//! The harness of the tests of a log lane (SMA-755, SMA-1044): the metrics, Redis and the published messages.
//! Redis is read only through `redis-cli` in the container (`repo:redis-connect-single-site`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use async_nats::jetstream;
use metrics_util::debugging::{DebugValue, Snapshotter};
use testcontainers_modules::redis::Redis;
use testcontainers_modules::testcontainers::ContainerAsync;
use testcontainers_modules::testcontainers::core::ExecCommand;

type SeriesKey = (String, Vec<(String, String)>);

fn series_key(name: &str, labels: &[(&str, &str)]) -> SeriesKey {
    let mut labels: Vec<(String, String)> = labels.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    labels.sort();
    (name.to_owned(), labels)
}

/// A running total of the counters and the histogram counts, and the last value of each gauge.
/// `Snapshotter::snapshot` resets each counter it reads, so a poll must add each snapshot to a total.
/// A test file adds the names of its lane in an `impl Tally` of its own.
pub struct Tally {
    snapshotter: Snapshotter,
    totals: RefCell<HashMap<SeriesKey, u64>>,
    gauges: RefCell<HashMap<SeriesKey, f64>>,
}

impl Tally {
    pub fn new(snapshotter: Snapshotter) -> Self {
        Tally {
            snapshotter,
            totals: RefCell::default(),
            gauges: RefCell::default(),
        }
    }

    fn poll(&self) {
        for (key, _, _, value) in self.snapshotter.snapshot().into_vec() {
            let labels: Vec<(&str, &str)> = key.key().labels().map(|l| (l.key(), l.value())).collect();
            let id = series_key(key.key().name(), &labels);
            match value {
                DebugValue::Counter(n) => *self.totals.borrow_mut().entry(id).or_insert(0) += n,
                DebugValue::Histogram(samples) => *self.totals.borrow_mut().entry(id).or_insert(0) += samples.len() as u64,
                DebugValue::Gauge(v) => {
                    self.gauges.borrow_mut().insert(id, v.into_inner());
                }
            }
        }
    }

    /// The total of a counter or a histogram, or `None` when the series does not exist.
    pub fn series(&self, name: &str, labels: &[(&str, &str)]) -> Option<u64> {
        self.poll();
        self.totals.borrow().get(&series_key(name, labels)).copied()
    }

    /// The total of a counter or a histogram. 0 when the series does not exist.
    pub fn get(&self, name: &str, labels: &[(&str, &str)]) -> u64 {
        self.series(name, labels).unwrap_or(0)
    }

    /// The total of a counter for all its labels.
    pub fn sum(&self, name: &str) -> u64 {
        self.poll();
        self.totals.borrow().iter().filter(|((n, _), _)| n == name).map(|(_, v)| *v).sum()
    }

    /// The last value of the gauge `name` with no label, or `None` before its first set.
    pub fn gauge(&self, name: &str) -> Option<f64> {
        self.labelled_gauge(name, &[])
    }

    pub fn labelled_gauge(&self, name: &str, labels: &[(&str, &str)]) -> Option<f64> {
        self.poll();
        self.gauges.borrow().get(&series_key(name, labels)).copied()
    }

    /// The names of the series that start with `prefix` and have a value that is not zero.
    pub fn not_zero(&self, prefix: &str) -> Vec<String> {
        self.poll();
        let counters = self.totals.borrow();
        let gauges = self.gauges.borrow();
        let counters = counters.iter().filter(|(_, n)| **n != 0).map(|(k, _)| k);
        let gauges = gauges.iter().filter(|(_, v)| **v != 0.0).map(|(k, _)| k);
        counters.chain(gauges).filter(|(name, _)| name.starts_with(prefix)).map(|k| format!("{k:?}")).collect()
    }
}

pub async fn redis_cli(node: &ContainerAsync<Redis>, args: &[&str]) -> String {
    let mut argv = vec!["redis-cli"];
    argv.extend_from_slice(args);
    let mut result = node.exec(ExecCommand::new(argv)).await.expect("exec redis-cli in the test container");
    let out = result.stdout_to_vec().await.expect("redis-cli stdout");
    let code = result.exit_code().await.expect("redis-cli exit status");
    assert_eq!(code, Some(0), "redis-cli {args:?} failed (exit {code:?})");
    String::from_utf8(out).expect("redis-cli output is utf-8").trim().to_string()
}

pub async fn xlen(node: &ContainerAsync<Redis>, key: &str) -> u64 {
    redis_cli(node, &["XLEN", key]).await.parse().expect("an integer XLEN")
}

/// Poll `check` until it holds, or fail after `limit`.
pub async fn wait_for(limit: Duration, what: &str, mut check: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + limit;
    while !check().await {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A Docker network for one container that a test stops. Docker gives a freed bridge address to
/// the next container at once, and the host port of a stopped container can still forward for a
/// short time. On the default bridge, a reconnect after `stop()` can then reach the server of
/// another test. `tag` is a part of the name.
pub fn own_network(tag: &str) -> String {
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).expect("the clock is after 1970").as_nanos();
    format!("paigasus-{tag}-{}-{nanos}", std::process::id())
}

/// One message of a stream.
pub struct Published {
    pub subject: String,
    pub msg_id: String,
    pub payload: Vec<u8>,
}

/// The messages of `stream`, in their order.
pub async fn messages(mut stream: jetstream::stream::Stream) -> Vec<Published> {
    let last = stream.info().await.expect("stream info").state.last_sequence;
    let mut out = Vec::new();
    for seq in 1..=last {
        if let Ok(m) = stream.get_raw_message(seq).await {
            out.push(Published {
                subject: m.subject.to_string(),
                msg_id: m.headers.get("Nats-Msg-Id").map(|v| v.as_str().to_owned()).unwrap_or_default(),
                payload: m.payload.to_vec(),
            });
        }
    }
    out
}
