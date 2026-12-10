// SPDX-License-Identifier: Apache-2.0

//! The `[telemetry.traces]` config types, the boot checks and the `headers_file` reader
//! (SMA-798 spec 7.2).

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use http::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use url::{Host, Url};

/// The root spans an exporter takes when it lists none (spec 7.2).
pub const DEFAULT_ROOT_SPANS: [&str; 3] = ["agent_host.run", "agent_host.compaction", "agent_host.timer.fire"];

/// The most exporters that boot accepts. The `TraceState` mask has one bit for each exporter,
/// so it fits in a `u32`.
pub const MAX_EXPORTERS: usize = 32;

/// Header names that `headers_file` must not set: the OTLP request sets them itself.
const RESERVED_HEADERS: [&str; 4] = ["content-type", "content-encoding", "content-length", "host"];

/// The most headers that a `headers_file` can hold. A `HeaderMap` panics above 32768 entries, and
/// an OTLP backend needs only a few headers.
pub const MAX_FILE_HEADERS: usize = 64;

/// The `[telemetry.traces]` table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TracesConfig {
    /// The share of root spans that the sampler keeps, from 0.0 to 1.0.
    pub sample_ratio: f64,
    /// The deadline for each processor at shutdown, from 1 to 60 seconds.
    pub shutdown_timeout_secs: u64,
    /// The exporters. An empty list turns trace export off.
    pub exporters: Vec<ExporterConfig>,
}

impl Default for TracesConfig {
    fn default() -> Self {
        Self {
            sample_ratio: 1.0,
            shutdown_timeout_secs: 5,
            exporters: Vec::new(),
        }
    }
}

/// One exporter. The `kind` key selects the variant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExporterConfig {
    /// OTLP over HTTP with protobuf.
    Otlp(OtlpExporterConfig),
}

impl ExporterConfig {
    /// The unique name of the exporter. It labels the metrics and the log lines.
    pub fn name(&self) -> &str {
        match self {
            Self::Otlp(o) => &o.name,
        }
    }
}

/// An OTLP/HTTP exporter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OtlpExporterConfig {
    /// A unique name that matches `[a-z0-9_-]{1,32}`.
    pub name: String,
    /// The full URL of the traces endpoint, used as given.
    pub endpoint: String,
    /// A file with one `name: value` header on each line.
    #[serde(default)]
    pub headers_file: Option<PathBuf>,
    /// A PEM bundle that adds trust anchors to the system store.
    #[serde(default)]
    pub extra_ca_bundle_path: Option<PathBuf>,
    /// Whether message content goes to this exporter.
    #[serde(default)]
    pub capture_content: bool,
    /// The root span names that this exporter takes.
    #[serde(default = "default_root_spans")]
    pub root_spans: Vec<String>,
    /// The timeout of one export request, from 1 to 60 seconds.
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    /// The size of the span queue.
    #[serde(default = "default_max_queue_size")]
    pub max_queue_size: usize,
    /// The most spans in one export request. It is at most `max_queue_size`.
    #[serde(default = "default_max_export_batch_size")]
    pub max_export_batch_size: usize,
    /// The time between two scheduled exports, in milliseconds.
    #[serde(default = "default_scheduled_delay_ms")]
    pub scheduled_delay_ms: u64,
}

fn default_root_spans() -> Vec<String> {
    DEFAULT_ROOT_SPANS.iter().map(|s| (*s).to_string()).collect()
}
fn default_timeout_secs() -> u64 {
    10
}
fn default_max_queue_size() -> usize {
    2048
}
fn default_max_export_batch_size() -> usize {
    512
}
fn default_scheduled_delay_ms() -> u64 {
    5000
}

/// A boot check refused the config. No variant holds an `f64`, so the host `ConfigError` can
/// derive `Eq`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigCheckError {
    /// The sample ratio is not a number from 0.0 to 1.0.
    #[error("telemetry.traces.sample_ratio must be 0.0 to 1.0")]
    SampleRatio,
    /// The shutdown timeout is out of range.
    #[error("telemetry.traces.shutdown_timeout_secs must be 1 to 60")]
    ShutdownTimeout,
    /// The list is longer than the mask allows.
    #[error("telemetry.traces.exporters has {count} entries, at most {MAX_EXPORTERS} are allowed")]
    TooManyExporters {
        /// The number of exporters in the config.
        count: usize,
    },
    /// The name does not match `[a-z0-9_-]{1,32}`.
    #[error("telemetry.traces.exporters[{index}].name must match [a-z0-9_-]{{1,32}}")]
    Name {
        /// The index of the exporter.
        index: usize,
    },
    /// Two exporters have the same name.
    #[error("telemetry.traces.exporters[{index}].name `{name}` is not unique")]
    DuplicateName {
        /// The index of the second exporter with the name.
        index: usize,
        /// The name.
        name: String,
    },
    /// The endpoint is not an acceptable URL.
    #[error("telemetry.traces.exporters[{index}].endpoint {reason}")]
    Endpoint {
        /// The index of the exporter.
        index: usize,
        /// What is wrong. It never holds the endpoint.
        reason: &'static str,
    },
    /// A header file or content capture goes over plain HTTP to a host that is not loopback.
    #[error(
        "telemetry.traces.exporters[{index}].endpoint must use https when headers_file or \
         capture_content is set and the host is not a loopback host"
    )]
    PlainHttpWithSecrets {
        /// The index of the exporter.
        index: usize,
    },
    /// The list of root spans is empty.
    #[error("telemetry.traces.exporters[{index}].root_spans must not be empty")]
    EmptyRootSpans {
        /// The index of the exporter.
        index: usize,
    },
    /// The request timeout is out of range.
    #[error("telemetry.traces.exporters[{index}].timeout_secs must be 1 to 60")]
    Timeout {
        /// The index of the exporter.
        index: usize,
    },
    /// The queue size is zero.
    #[error("telemetry.traces.exporters[{index}].max_queue_size must be at least 1")]
    QueueSize {
        /// The index of the exporter.
        index: usize,
    },
    /// The batch size is zero or larger than the queue.
    #[error("telemetry.traces.exporters[{index}].max_export_batch_size must be 1 to max_queue_size")]
    BatchSize {
        /// The index of the exporter.
        index: usize,
    },
    /// The scheduled delay is zero.
    #[error("telemetry.traces.exporters[{index}].scheduled_delay_ms must be at least 1")]
    ScheduledDelay {
        /// The index of the exporter.
        index: usize,
    },
}

impl TracesConfig {
    /// Run the boot checks. It returns the first error.
    pub fn validate(&self) -> Result<(), ConfigCheckError> {
        if !(0.0..=1.0).contains(&self.sample_ratio) {
            return Err(ConfigCheckError::SampleRatio);
        }
        if !(1..=60).contains(&self.shutdown_timeout_secs) {
            return Err(ConfigCheckError::ShutdownTimeout);
        }
        if self.exporters.len() > MAX_EXPORTERS {
            return Err(ConfigCheckError::TooManyExporters { count: self.exporters.len() });
        }
        let mut seen: Vec<&str> = Vec::new();
        for (index, exporter) in self.exporters.iter().enumerate() {
            let ExporterConfig::Otlp(o) = exporter;
            check_otlp(index, o)?;
            if seen.contains(&o.name.as_str()) {
                return Err(ConfigCheckError::DuplicateName { index, name: o.name.clone() });
            }
            seen.push(&o.name);
        }
        Ok(())
    }

    /// Whether at least one exporter takes message content.
    pub fn content_capture(&self) -> bool {
        self.exporters.iter().any(|e| {
            let ExporterConfig::Otlp(o) = e;
            o.capture_content
        })
    }

    /// The exporter names, in config order.
    pub fn exporter_names(&self) -> Vec<String> {
        self.exporters.iter().map(|e| e.name().to_string()).collect()
    }
}

fn check_otlp(index: usize, o: &OtlpExporterConfig) -> Result<(), ConfigCheckError> {
    let name_ok = (1..=32).contains(&o.name.len()) && o.name.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'));
    if !name_ok {
        return Err(ConfigCheckError::Name { index });
    }
    let endpoint = |reason| ConfigCheckError::Endpoint { index, reason };
    let url = Url::parse(&o.endpoint).map_err(|_| endpoint("is not a valid URL"))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(endpoint("must use the scheme http or https"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(endpoint("must not hold user info"));
    }
    if url.query().is_some() {
        return Err(endpoint("must not hold a query"));
    }
    if url.scheme() == "http" && (o.headers_file.is_some() || o.capture_content) && !is_loopback(&url) {
        return Err(ConfigCheckError::PlainHttpWithSecrets { index });
    }
    if o.root_spans.is_empty() {
        return Err(ConfigCheckError::EmptyRootSpans { index });
    }
    if !(1..=60).contains(&o.timeout_secs) {
        return Err(ConfigCheckError::Timeout { index });
    }
    if o.max_queue_size < 1 {
        return Err(ConfigCheckError::QueueSize { index });
    }
    if o.max_export_batch_size < 1 || o.max_export_batch_size > o.max_queue_size {
        return Err(ConfigCheckError::BatchSize { index });
    }
    if o.scheduled_delay_ms < 1 {
        return Err(ConfigCheckError::ScheduledDelay { index });
    }
    Ok(())
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(d)) => d == "localhost",
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        None => false,
    }
}

/// The headers of a `headers_file`. The values are secrets, so `Debug` prints the names only.
#[derive(Default)]
pub struct SecretHeaders(HeaderMap);

impl SecretHeaders {
    /// The headers as name and value pairs.
    pub fn iter(&self) -> impl Iterator<Item = (&HeaderName, &HeaderValue)> {
        self.0.iter()
    }
}

impl std::fmt::Debug for SecretHeaders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.0.keys().map(HeaderName::as_str)).finish()
    }
}

/// A `headers_file` could not be read. No variant holds a header value.
#[derive(Debug, thiserror::Error)]
pub enum HeadersFileError {
    /// The file could not be read.
    #[error("cannot read headers file {}", path.display())]
    Read {
        /// The path of the file.
        path: PathBuf,
        /// The cause. An I/O error holds no file content.
        #[source]
        source: std::io::Error,
    },
    /// A line is not a valid header.
    #[error("headers file {} line {line}: {reason}", path.display())]
    Line {
        /// The path of the file.
        path: PathBuf,
        /// The 1-based line number.
        line: usize,
        /// What is wrong. It never holds the value.
        reason: &'static str,
    },
}

/// Read a `headers_file`: one `name: value` header on each line. It accepts CRLF line ends, empty
/// lines and spaces around the name and the value.
pub fn read_headers_file(path: &Path) -> Result<SecretHeaders, HeadersFileError> {
    let text = std::fs::read_to_string(path).map_err(|source| HeadersFileError::Read { path: path.to_path_buf(), source })?;
    let mut map = HeaderMap::new();
    for (i, raw) in text.split('\n').enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.trim().is_empty() {
            continue;
        }
        let fail = |reason| HeadersFileError::Line {
            path: path.to_path_buf(),
            line: i + 1,
            reason,
        };
        let (name, value) = line.split_once(':').ok_or_else(|| fail("no ':' separator"))?;
        let name = HeaderName::from_bytes(name.trim().as_bytes()).map_err(|_| fail("invalid header name"))?;
        if RESERVED_HEADERS.contains(&name.as_str()) {
            return Err(fail("reserved header name"));
        }
        let value = value.trim();
        if value.is_empty() {
            return Err(fail("empty header value"));
        }
        let mut value = HeaderValue::from_str(value).map_err(|_| fail("invalid header value"))?;
        if map.len() >= MAX_FILE_HEADERS {
            return Err(fail("too many headers"));
        }
        // A sensitive value prints as `Sensitive` in a `Debug` of the request, and HTTP/2 does
        // not index it.
        value.set_sensitive(true);
        map.append(name, value);
    }
    Ok(SecretHeaders(map))
}

#[cfg(test)]
mod tests {
    use super::*;
    use figment::Figment;
    use figment::providers::{Format, Toml};
    use std::path::PathBuf;

    fn parse(toml: &str) -> Result<TracesConfig, Box<figment::Error>> {
        Figment::from(Toml::string(toml)).extract().map_err(Box::new)
    }

    fn exporter(name: &str, endpoint: &str) -> OtlpExporterConfig {
        let cfg = parse(&format!("[[exporters]]\nkind = \"otlp\"\nname = \"{name}\"\nendpoint = \"{endpoint}\"\n")).expect("parse");
        match cfg.exporters.into_iter().next().expect("one exporter") {
            ExporterConfig::Otlp(o) => o,
        }
    }

    fn cfg_of(e: OtlpExporterConfig) -> TracesConfig {
        TracesConfig {
            exporters: vec![ExporterConfig::Otlp(e)],
            ..TracesConfig::default()
        }
    }

    fn ok_exporter() -> OtlpExporterConfig {
        exporter("tempo", "http://localhost:4318/v1/traces")
    }

    fn write_headers(content: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("headers");
        std::fs::write(&path, content).expect("write");
        (dir, path)
    }

    #[test]
    fn the_defaults_match_the_spec() {
        let cfg = parse(
            "[[exporters]]\nkind = \"otlp\"\nname = \"tempo\"\n\
             endpoint = \"http://localhost:4318/v1/traces\"\n",
        )
        .expect("parse");
        assert_eq!(cfg.sample_ratio, 1.0);
        assert_eq!(cfg.shutdown_timeout_secs, 5);
        let ExporterConfig::Otlp(o) = &cfg.exporters[0];
        assert_eq!(o.name, "tempo");
        assert!(!o.capture_content);
        assert_eq!(o.root_spans, ["agent_host.run", "agent_host.compaction", "agent_host.timer.fire"]);
        assert_eq!(o.timeout_secs, 10);
        assert_eq!(o.max_queue_size, 2048);
        assert_eq!(o.max_export_batch_size, 512);
        assert_eq!(o.scheduled_delay_ms, 5000);
        assert!(o.headers_file.is_none());
        assert!(o.extra_ca_bundle_path.is_none());
        assert_eq!(DEFAULT_ROOT_SPANS, ["agent_host.run", "agent_host.compaction", "agent_host.timer.fire"]);
        assert_eq!(MAX_EXPORTERS, 32);
        let d = TracesConfig::default();
        assert_eq!((d.sample_ratio, d.shutdown_timeout_secs, d.exporters.len()), (1.0, 5, 0));
        assert_eq!(cfg.validate(), Ok(()));
        assert_eq!(cfg.exporters[0].name(), "tempo");
    }

    #[test]
    fn an_unknown_kind_or_key_is_refused() {
        assert!(parse("[[exporters]]\nkind = \"grpc\"\nname = \"a\"\nendpoint = \"http://h\"\n").is_err());
        assert!(parse("[[exporters]]\nkind = \"otlp\"\nname = \"a\"\nendpoint = \"http://h\"\nextra = 1\n").is_err());
        assert!(parse("bogus = 1\n").is_err());
    }

    #[test]
    fn a_duplicate_name_is_refused() {
        let cfg = TracesConfig {
            exporters: vec![ExporterConfig::Otlp(exporter("a", "https://h/v1/traces")), ExporterConfig::Otlp(exporter("a", "https://h/v1/traces"))],
            ..TracesConfig::default()
        };
        let err = cfg.validate().expect_err("duplicate");
        assert!(matches!(err, ConfigCheckError::DuplicateName { index: 1, .. }), "{err:?}");
        assert!(err.to_string().contains("exporters[1].name"), "{err}");
    }

    #[test]
    fn a_name_outside_the_pattern_is_refused() {
        let long = "a".repeat(33);
        for bad in ["", long.as_str(), "Tempo", "a.b"] {
            let mut e = ok_exporter();
            e.name = bad.to_string();
            let err = cfg_of(e).validate().expect_err(bad);
            assert!(matches!(err, ConfigCheckError::Name { index: 0 }), "{bad}: {err:?}");
        }
        let mut e = ok_exporter();
        e.name = "a".repeat(32);
        assert_eq!(cfg_of(e).validate(), Ok(()));
        let mut e = ok_exporter();
        e.name = "a-b_9".to_string();
        assert_eq!(cfg_of(e).validate(), Ok(()));
    }

    #[test]
    fn an_unparsable_endpoint_is_refused() {
        let mut e = ok_exporter();
        e.endpoint = "not a url".to_string();
        let err = cfg_of(e).validate().expect_err("unparsable");
        assert!(matches!(err, ConfigCheckError::Endpoint { index: 0, .. }), "{err:?}");
        assert!(err.to_string().contains("exporters[0].endpoint"), "{err}");
    }

    #[test]
    fn a_scheme_other_than_http_or_https_is_refused() {
        let mut e = ok_exporter();
        e.endpoint = "ftp://h/v1/traces".to_string();
        let err = cfg_of(e).validate().expect_err("scheme");
        assert!(matches!(err, ConfigCheckError::Endpoint { index: 0, .. }), "{err:?}");
    }

    #[test]
    fn an_endpoint_with_userinfo_or_a_query_is_refused() {
        for bad in ["http://u:p@h/x", "http://h/x?a=1", "https://u@h/x"] {
            let mut e = ok_exporter();
            e.endpoint = bad.to_string();
            let err = cfg_of(e).validate().expect_err(bad);
            assert!(matches!(err, ConfigCheckError::Endpoint { index: 0, .. }), "{bad}: {err:?}");
        }
    }

    #[test]
    fn only_a_loopback_host_may_use_plain_http_with_secrets() {
        for secret in ["headers_file", "capture_content"] {
            let with = |endpoint: &str| {
                let mut e = ok_exporter();
                e.endpoint = endpoint.to_string();
                if secret == "headers_file" {
                    e.headers_file = Some(PathBuf::from("/run/secrets/h"));
                } else {
                    e.capture_content = true;
                }
                cfg_of(e).validate()
            };
            for good in [
                "http://localhost:4318/v1/traces",
                "http://127.0.0.1:4318/v1/traces",
                "http://[::1]:4318/v1/traces",
                "https://remote.example.com/v1/traces",
            ] {
                assert_eq!(with(good), Ok(()), "{secret}: {good}");
            }
            for bad in ["http://10.0.0.1/v1/traces", "http://localhost.example.com/v1/traces"] {
                let err = with(bad).expect_err(bad);
                assert!(matches!(err, ConfigCheckError::PlainHttpWithSecrets { index: 0 }), "{secret}: {bad}: {err:?}");
            }
        }
        let mut e = ok_exporter();
        e.endpoint = "http://remote.example.com/v1/traces".to_string();
        assert_eq!(cfg_of(e).validate(), Ok(()));
    }

    #[test]
    fn an_empty_root_spans_is_refused() {
        let mut e = ok_exporter();
        e.root_spans.clear();
        let err = cfg_of(e).validate().expect_err("empty");
        assert!(matches!(err, ConfigCheckError::EmptyRootSpans { index: 0 }), "{err:?}");
    }

    #[test]
    fn a_timeout_out_of_range_is_refused() {
        for (v, ok) in [(0, false), (61, false), (1, true), (60, true)] {
            let mut e = ok_exporter();
            e.timeout_secs = v;
            let r = cfg_of(e).validate();
            assert_eq!(r.is_ok(), ok, "timeout_secs {v}: {r:?}");
            if let Err(err) = r {
                assert!(err.to_string().contains("exporters[0].timeout_secs must be 1 to 60"), "{err}");
            }
        }
    }

    #[test]
    fn a_sample_ratio_out_of_range_is_refused() {
        for (v, ok) in [(-0.1, false), (1.1, false), (f64::NAN, false), (0.0, true), (1.0, true)] {
            let cfg = TracesConfig {
                sample_ratio: v,
                ..TracesConfig::default()
            };
            let r = cfg.validate();
            assert_eq!(r.is_ok(), ok, "sample_ratio {v}: {r:?}");
        }
    }

    #[test]
    fn more_than_32_exporters_are_refused() {
        let many = |n: usize| TracesConfig {
            exporters: (0..n).map(|i| ExporterConfig::Otlp(exporter(&format!("e{i}"), "https://h/v1/traces"))).collect(),
            ..TracesConfig::default()
        };
        assert_eq!(many(32).validate(), Ok(()));
        let err = many(33).validate().expect_err("33");
        assert!(matches!(err, ConfigCheckError::TooManyExporters { count: 33 }), "{err:?}");
    }

    #[test]
    fn the_queue_and_batch_sizes_are_checked() {
        type Mutate = Box<dyn Fn(&mut OtlpExporterConfig)>;
        type Case = (&'static str, Mutate, ConfigCheckError);
        let cases: Vec<Case> = vec![
            ("queue 0", Box::new(|e| e.max_queue_size = 0), ConfigCheckError::QueueSize { index: 0 }),
            ("batch 0", Box::new(|e| e.max_export_batch_size = 0), ConfigCheckError::BatchSize { index: 0 }),
            (
                "batch > queue",
                Box::new(|e| {
                    e.max_queue_size = 10;
                    e.max_export_batch_size = 11;
                }),
                ConfigCheckError::BatchSize { index: 0 },
            ),
            ("delay 0", Box::new(|e| e.scheduled_delay_ms = 0), ConfigCheckError::ScheduledDelay { index: 0 }),
        ];
        for (label, mutate, expected) in cases {
            let mut e = ok_exporter();
            mutate(&mut e);
            assert_eq!(cfg_of(e).validate(), Err(expected), "{label}");
        }
        let mut e = ok_exporter();
        e.max_queue_size = 10;
        e.max_export_batch_size = 10;
        e.scheduled_delay_ms = 1;
        assert_eq!(cfg_of(e).validate(), Ok(()));
    }

    #[test]
    fn the_shutdown_timeout_is_checked() {
        for (v, ok) in [(0, false), (61, false), (1, true), (60, true)] {
            let cfg = TracesConfig {
                shutdown_timeout_secs: v,
                ..TracesConfig::default()
            };
            let r = cfg.validate();
            assert_eq!(r.is_ok(), ok, "shutdown_timeout_secs {v}: {r:?}");
        }
    }

    #[test]
    fn a_headers_file_error_names_the_line_and_not_the_value() {
        let (_dir, path) = write_headers("Authorization: Bearer ok\nx-key sk-secret-1\n");
        let err = read_headers_file(&path).expect_err("bad line");
        let text = err.to_string();
        assert!(text.contains(path.to_str().expect("utf8")), "{text}");
        assert!(text.contains("line 2"), "{text}");
        assert!(!text.contains("sk-secret-1"), "{text}");
        assert!(!format!("{err:?}").contains("sk-secret-1"));
        // A bad value line must not echo the value either.
        let (_d2, p2) = write_headers("x-a: sk-secret-2\u{7}\n");
        let err = read_headers_file(&p2).expect_err("bad value");
        assert!(!err.to_string().contains("sk-secret-2"));
        assert!(!format!("{err:?}").contains("sk-secret-2"));
        // A missing file names the path, and keeps the I/O cause.
        let missing = path.with_file_name("missing");
        let err = read_headers_file(&missing).expect_err("missing");
        assert!(err.to_string().contains(missing.to_str().expect("utf8")));
        let source = std::error::Error::source(&err).and_then(|s| s.downcast_ref::<std::io::Error>()).expect("an io source");
        assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn an_empty_header_value_is_refused() {
        for text in ["Authorization:\n", "x-ok: 1\nAuthorization:   \r\n"] {
            let (_dir, path) = write_headers(text);
            let err = read_headers_file(&path).expect_err(text);
            let line = text.matches('\n').count();
            assert!(matches!(err, HeadersFileError::Line { line: l, reason: "empty header value", .. } if l == line), "{text:?}: {err:?}");
        }
    }

    #[test]
    fn every_header_value_is_sensitive() {
        let (_dir, path) = write_headers("Authorization: Bearer sk-lf-1\nlangfuse-project-id: p1\n");
        let h = read_headers_file(&path).expect("parse");
        assert_eq!(h.iter().count(), 2);
        for (name, value) in h.iter() {
            assert!(value.is_sensitive(), "{name}");
            assert!(!format!("{value:?}").contains("sk-lf-1"), "{name}");
        }
    }

    #[test]
    fn a_reserved_header_name_is_refused() {
        for name in ["Content-Type", "content-encoding", "Content-Length", "HOST"] {
            let (_dir, path) = write_headers(&format!("{name}: x\n"));
            let err = read_headers_file(&path).expect_err(name);
            assert!(matches!(err, HeadersFileError::Line { line: 1, .. }), "{name}: {err:?}");
        }
    }

    #[test]
    fn a_headers_file_holds_at_most_the_header_limit() {
        let lines = |n: usize| (1..=n).map(|i| format!("x-h{i}: v\n")).collect::<String>();
        let (_dir, path) = write_headers(&lines(MAX_FILE_HEADERS));
        assert_eq!(read_headers_file(&path).expect("the limit parses").iter().count(), MAX_FILE_HEADERS);
        let (_dir, path) = write_headers(&lines(MAX_FILE_HEADERS + 1));
        let err = read_headers_file(&path).expect_err("one header over the limit");
        assert!(
            matches!(err, HeadersFileError::Line { line, reason: "too many headers", .. } if line == MAX_FILE_HEADERS + 1),
            "{err:?}"
        );
        // The repeated name also counts: `HeaderMap::len` counts every value.
        let (_dir, path) = write_headers(&"x-same: v\n".repeat(MAX_FILE_HEADERS + 1));
        assert!(read_headers_file(&path).is_err(), "a repeated name over the limit");
    }

    #[test]
    fn an_invalid_header_value_is_refused() {
        let (_dir, path) = write_headers("x-a: a\u{7}b\n");
        let err = read_headers_file(&path).expect_err("control byte");
        assert!(matches!(err, HeadersFileError::Line { line: 1, .. }), "{err:?}");
    }

    #[test]
    fn a_crlf_headers_file_parses() {
        let (_dir, path) = write_headers("Authorization: Bearer sk-lf-1\r\nlangfuse-project-id:  p1 \r\n\r\n");
        let h = read_headers_file(&path).expect("parse");
        let pairs: Vec<(String, String)> = h.iter().map(|(k, v)| (k.as_str().to_string(), v.to_str().expect("ascii").to_string())).collect();
        assert_eq!(pairs.len(), 2, "{pairs:?}");
        assert!(pairs.contains(&("authorization".into(), "Bearer sk-lf-1".into())));
        assert!(pairs.contains(&("langfuse-project-id".into(), "p1".into())));
        assert!(pairs.iter().all(|(_, v)| !v.contains('\r')));
    }

    #[test]
    fn the_headers_debug_shows_names_only() {
        let (_dir, path) = write_headers("Authorization: Bearer sk-lf-1\n");
        let h = read_headers_file(&path).expect("parse");
        let text = format!("{h:?}");
        assert!(text.contains("authorization"), "{text}");
        assert!(!text.contains("sk-lf-1"), "{text}");
    }

    #[test]
    fn content_capture_is_true_when_one_exporter_opts_in() {
        let mut a = exporter("a", "https://h/v1/traces");
        let mut b = exporter("b", "https://h/v1/traces");
        let none = TracesConfig {
            exporters: vec![ExporterConfig::Otlp(a.clone()), ExporterConfig::Otlp(b.clone())],
            ..TracesConfig::default()
        };
        assert!(!none.content_capture());
        assert_eq!(none.exporter_names(), vec!["a".to_string(), "b".to_string()]);
        b.capture_content = true;
        a.capture_content = false;
        let one = TracesConfig {
            exporters: vec![ExporterConfig::Otlp(a), ExporterConfig::Otlp(b)],
            ..TracesConfig::default()
        };
        assert!(one.content_capture());
        assert!(!TracesConfig::default().content_capture());
    }
}
