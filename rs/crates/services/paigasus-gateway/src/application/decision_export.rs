// SPDX-License-Identifier: Apache-2.0

//! The pure part of `paigasus-gateway decisions export` (SMA-755 § 5.11): the arguments, the org check, the
//! time filter, the principal and key filters, the removal of duplicates, the order, the gap detection, the
//! summary text and the exit codes. It reads no stream and no clock. The NATS reader is
//! `adapters::decision_log::reader`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use paigasus_gateway_core::decision_log::trace::{Encoded, SkipReason, encode, order_key};
use paigasus_kernel::tool_policy::ActionGroup;
use paigasus_proto::paigasus::gateway::v1 as pb;
use prost::Message;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::adapters::decision_log::proto::from_event;
use crate::domain::parse_org_uuid;

/// The default of `--max-lag`: 1 hour.
pub const DEFAULT_MAX_LAG: Duration = Duration::from_secs(3600);
/// The default of `--max-events`.
pub const DEFAULT_MAX_EVENTS: usize = 5_000_000;
/// The memory budget of one export, 256 MiB.
pub const EXPORT_BUDGET_BYTES: usize = 256 * 1024 * 1024;
/// The most raw event bytes that one read holds: 11 MiB.
///
/// `tests/export_budget.rs` measures the peak of the live bytes with a counting allocator. Each scenario holds
/// the raw events, runs `export()`, joins the lines, and builds the JSON body, with the lines, the joined trace
/// and the body live together. The limit is 90 % of `EXPORT_BUDGET_BYTES` (241 591 905 bytes).
/// - A: `MAX_ROUTE_MAX_EVENTS` smallest events (179 bytes each).
/// - B: maximum-size events (about 65 KiB each) up to `MAX_READ_BYTES`, in two shapes (the longest line, and the
///   widest decoded record).
/// - C: as B, with every capped field full of `\u{1}`, which is the worst case of the escape.
///
/// Measured peaks at 11 MiB and 64 000 events: A 115 MB, B 54 MB (longest line) and 14 MB (widest record),
/// C 209 MB. At 12 MiB and 70 000 events C reaches 319 MB and fails, so the peak does not grow in a line
/// with the raw bytes (the buffers double). At 16 MiB and 93 000 events: A 196 MB, C 359 MB. 11 MiB is the
/// largest MiB for which A, B and C pass. The older per-raw-byte formula did not hold: the fixed cost of one
/// record does not grow with the raw bytes.
pub const MAX_READ_BYTES: usize = 11 * 1024 * 1024;
/// The encoded size of the smallest valid event (measured, 179 bytes).
pub const MIN_EVENT_BYTES: usize = 179;
/// The default `max_events` of the console route. It is `MAX_ROUTE_MAX_EVENTS`: the 100 000 of the plan
/// does not fit into `MAX_READ_BYTES` at `MIN_EVENT_BYTES` (P4).
pub const DEFAULT_ROUTE_MAX_EVENTS: usize = MAX_ROUTE_MAX_EVENTS;
/// The most `max_events` that the console route accepts: `MAX_READ_BYTES / MIN_EVENT_BYTES` (64 437), rounded
/// down to a thousand.
pub const MAX_ROUTE_MAX_EVENTS: usize = 64_000;
/// The store delay that the summary counts, "10 min".
const LATE_AFTER: Duration = Duration::from_secs(600);
/// The most missing sequence numbers that the summary names for one instance.
const MAX_LISTED_GAPS: usize = 20;

/// The usage text.
pub const USAGE: &str = "usage: paigasus-gateway decisions export --org <uuid> --since <rfc3339> --until <rfc3339>\n    \
[--principal <prn>] [--api-key <id>] [--max-lag <n>s|m|h] [--max-events <n>]\n    \
[--out <file>] [--report <file>] [--policy-schema <file>] [--nats-url-file <file>] [--creds <file>] [--ca <file>]\n\
The NATS URL comes from --nats-url-file or from PAIGASUS_NATS_URL. It is never an argument.\n\
--ca is a PEM bundle that REPLACES the system trust store. Without it the system roots are used.\n\
--policy-schema writes a relaxed copy for dogwood replay to <--out>.replay.cedarschema\n       paigasus-gateway decisions relax-schema --policy-schema <file> --out <file>";

/// The exit codes of the command (§ 5.11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Done = 0,
    BadArgs = 1,
    Nats = 2,
    WrongOrg = 3,
    TooMany = 4,
}

impl Exit {
    /// The process exit code.
    #[must_use]
    pub fn code(self) -> u8 {
        self as u8
    }
}

/// Which records of an org a read returns (SMA-793 5.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecordStream {
    /// The gateway records, on `gateway.decision.<org>`.
    #[default]
    Gateway,
    /// The agent records, on `gateway.decision.<org>.agent`.
    Agent,
}

/// What to export: the part of the arguments that the CLI and the console share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceQuery {
    /// The subject that the read filters on.
    pub records: RecordStream,
    pub org: Uuid,
    pub since: SystemTime,
    pub until: SystemTime,
    /// The canonical PRN of the principal, when the export is filtered.
    pub principal: Option<String>,
    pub api_key: Option<String>,
    pub max_lag: Duration,
    pub max_events: usize,
}

/// The arguments of `decisions export`: the query and the CLI options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportArgs {
    pub query: TraceQuery,
    pub out: Option<PathBuf>,
    pub report: Option<PathBuf>,
    pub policy_schema: Option<PathBuf>,
    pub nats_url_file: Option<PathBuf>,
    pub creds: Option<PathBuf>,
    pub ca: Option<PathBuf>,
}

/// The longest `principal` or `api_key` filter, in bytes.
pub const MAX_FILTER_BYTES: usize = 512;

/// The start of an API key secret (`pgs_sk_<keyid>_<secret>`). The `api_key` filter takes the key ID only.
const API_KEY_SECRET_PREFIX: &str = "pgs_sk_";

/// Parse an RFC 3339 time with an offset. The error names `name` and never shows the value.
///
/// # Errors
///
/// A text for the operator when the value is not an RFC 3339 time with an offset.
pub fn parse_time(name: &str, value: &str) -> Result<SystemTime, String> {
    OffsetDateTime::parse(value, &Rfc3339)
        .map(SystemTime::from)
        .map_err(|_| format!("{name} must be an RFC 3339 time with an offset, for example 2026-11-01T00:00:00Z"))
}

/// The filters of one export, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filters {
    /// The canonical PRN.
    pub principal: Option<String>,
    pub api_key: Option<String>,
}

/// Check the filters. A value is not empty and at most [`MAX_FILTER_BYTES`] bytes. The principal is a PRN
/// and the result is its canonical form, so the filter matches the stored spelling.
///
/// # Errors
///
/// A text that names the field. It never shows the value.
pub fn parse_filters(principal: Option<&str>, api_key: Option<&str>) -> Result<Filters, String> {
    let check = |name: &str, v: &str| {
        if v.is_empty() || v.len() > MAX_FILTER_BYTES {
            Err(format!("{name} must have 1 to {MAX_FILTER_BYTES} bytes"))
        } else {
            Ok(())
        }
    };
    let principal = principal
        .map(|v| {
            check("principal", v)?;
            paigasus_kernel::Prn::parse(v).map(|p| p.canonical()).map_err(|_| "principal must be a PRN".to_owned())
        })
        .transpose()?;
    let api_key = api_key
        .map(|v| {
            check("api_key", v)?;
            // The filter matches the key ID. A pasted secret would reach the query string and the audit row.
            if v.contains(API_KEY_SECRET_PREFIX) {
                return Err("api_key must be an API key ID, not an API key secret".to_owned());
            }
            Ok::<String, String>(v.to_owned())
        })
        .transpose()?;
    Ok(Filters { principal, api_key })
}

fn parse_lag(value: &str) -> Result<Duration, String> {
    let bad = || "--max-lag must be <n>s, <n>m or <n>h".to_owned();
    let unit = value.chars().last().ok_or_else(bad)?;
    let scale: u64 = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        _ => return Err(bad()),
    };
    let n: u64 = value[..value.len() - 1].parse().map_err(|_| bad())?;
    n.checked_mul(scale).map(Duration::from_secs).ok_or_else(bad)
}

/// Read the arguments after `decisions export`. There is no `--nats-url`: a URL can hold credentials, and
/// argv is visible to every process of the host.
///
/// # Errors
///
/// A text for the operator when an argument is unknown, missing or bad. The exit code is 1.
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<ExportArgs, String> {
    let mut org = None;
    let mut since = None;
    let mut until = None;
    let mut principal = None;
    let mut api_key = None;
    let mut max_lag = DEFAULT_MAX_LAG;
    let mut max_events = DEFAULT_MAX_EVENTS;
    let (mut out, mut report, mut policy_schema, mut nats_url_file, mut creds, mut ca) = (None, None, None, None, None, None);
    let mut it = args.into_iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("missing value for {flag}"));
        match flag.as_str() {
            "--org" => {
                let v = value()?;
                org = Some(parse_org_uuid(&v).ok_or_else(|| "--org must be a UUID in the form 8-4-4-4-12".to_owned())?);
            }
            "--since" => since = Some(parse_time("--since", &value()?)?),
            "--until" => until = Some(parse_time("--until", &value()?)?),
            "--principal" => principal = Some(value()?),
            "--api-key" => api_key = Some(value()?),
            "--max-lag" => max_lag = parse_lag(&value()?)?,
            "--max-events" => {
                max_events = value()?.parse().ok().filter(|n| *n > 0).ok_or_else(|| "--max-events must be a positive integer".to_owned())?;
            }
            "--out" => out = Some(PathBuf::from(value()?)),
            "--report" => report = Some(PathBuf::from(value()?)),
            "--policy-schema" => policy_schema = Some(PathBuf::from(value()?)),
            "--nats-url-file" => nats_url_file = Some(PathBuf::from(value()?)),
            "--creds" => creds = Some(PathBuf::from(value()?)),
            "--ca" => ca = Some(PathBuf::from(value()?)),
            // Never print a value: argv can hold a URL with a secret (`--nats-url=nats://u:pw@h`).
            other if other.starts_with("--") => {
                let name = other.split_once('=').map_or(other, |(name, _)| name);
                return Err(format!("unknown argument {name}"));
            }
            _ => return Err("unexpected positional argument (the value is not shown)".to_owned()),
        }
    }
    let org = org.ok_or("--org is required")?;
    let since = since.ok_or("--since is required")?;
    let until = until.ok_or("--until is required")?;
    if since >= until {
        return Err("--since must be before --until".to_owned());
    }
    // The summary write would replace the trace, and the command would still exit 0.
    if let (Some(o), Some(r)) = (&out, &report)
        && same_destination(o, "--out", r, "--report")?
    {
        return Err("--out and --report must be different files".to_owned());
    }
    // Each flag is checked on its own, so the error names the flag and not the field.
    let principal = parse_filters(principal.as_deref(), None).map_err(|e| format!("--principal: {e}"))?.principal;
    let api_key = parse_filters(None, api_key.as_deref()).map_err(|e| format!("--api-key: {e}"))?.api_key;
    if let Some(schema) = &policy_schema {
        let out = out.as_deref().ok_or("--policy-schema needs --out")?;
        let relaxed = relaxed_path(out);
        if same_destination(schema, "--policy-schema", out, "--out")? {
            return Err("--policy-schema and --out must be different files".to_owned());
        }
        if let Some(r) = &report
            && same_destination(schema, "--policy-schema", r, "--report")?
        {
            return Err("--policy-schema and --report must be different files".to_owned());
        }
        if same_destination(schema, "--policy-schema", &relaxed, "the relaxed schema file")? {
            return Err("--policy-schema and the relaxed schema file must be different files".to_owned());
        }
        if same_destination(out, "--out", &relaxed, "the relaxed schema file")? {
            return Err("--out and the relaxed schema file must be different files".to_owned());
        }
        if let Some(r) = &report
            && same_destination(r, "--report", &relaxed, "the relaxed schema file")?
        {
            return Err("--report and the relaxed schema file must be different files".to_owned());
        }
    }
    Ok(ExportArgs {
        query: TraceQuery {
            records: RecordStream::Gateway,
            org,
            since,
            until,
            principal,
            api_key,
            max_lag,
            max_events,
        },
        out,
        report,
        policy_schema,
        nats_url_file,
        creds,
        ca,
    })
}

/// The arguments of `decisions relax-schema`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaxArgs {
    pub policy_schema: PathBuf,
    pub out: PathBuf,
}

/// Read the arguments after `decisions relax-schema`. The command takes no other flag.
///
/// # Errors
///
/// A text for the operator when an argument is unknown, missing or bad. The exit code is 1. The text never
/// holds an argument value.
pub fn parse_relax_args<I: IntoIterator<Item = String>>(args: I) -> Result<RelaxArgs, String> {
    let (mut policy_schema, mut out) = (None, None);
    let mut it = args.into_iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("missing value for {flag}"));
        match flag.as_str() {
            "--policy-schema" => policy_schema = Some(PathBuf::from(value()?)),
            "--out" => out = Some(PathBuf::from(value()?)),
            other if other.starts_with("--") => {
                let name = other.split_once('=').map_or(other, |(name, _)| name);
                return Err(format!("unknown argument {name}"));
            }
            _ => return Err("unexpected positional argument (the value is not shown)".to_owned()),
        }
    }
    let policy_schema = policy_schema.ok_or("--policy-schema is required")?;
    let out = out.ok_or("--out is required")?;
    if same_destination(&policy_schema, "--policy-schema", &out, "--out")? {
        return Err("--policy-schema and --out must be different files".to_owned());
    }
    Ok(RelaxArgs { policy_schema, out })
}

/// The real destination of an output path: the canonical parent directory plus the file name. An empty
/// parent is the current directory. If the file exists, its own canonical path wins, so a symlink to
/// the file resolves to the file. The error names the flag, never the path.
fn resolve_destination(path: &std::path::Path, flag: &str) -> Result<PathBuf, String> {
    if let Ok(real) = path.canonicalize() {
        return Ok(real);
    }
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => std::path::Path::new("."),
    };
    let name = path.file_name().ok_or_else(|| format!("{flag} must name a file"))?;
    let dir = parent.canonicalize().map_err(|_| format!("{flag}: the directory of the file cannot be resolved"))?;
    Ok(dir.join(name))
}

/// True when both paths exist and are the same file: the same device and inode on unix (this catches a hard
/// link and a symlink that resolves to the file), the same canonical path elsewhere. A path that does not
/// exist is never the same file.
pub fn same_existing_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ma.dev() == mb.dev() && ma.ino() == mb.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = (ma, mb);
        matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
    }
}

/// True when the two paths write to the same file. The flags name the paths in an error.
pub fn same_destination(a: &std::path::Path, a_flag: &str, b: &std::path::Path, b_flag: &str) -> Result<bool, String> {
    Ok(resolve_destination(a, a_flag)? == resolve_destination(b, b_flag)? || same_existing_file(a, b))
}

/// The suffix of the relaxed schema file, added to the `--out` path.
pub const RELAXED_SUFFIX: &str = ".replay.cedarschema";

/// The path of the relaxed schema file: the `--out` path plus [`RELAXED_SUFFIX`].
#[must_use]
pub fn relaxed_path(out: &std::path::Path) -> PathBuf {
    let mut name = out.as_os_str().to_owned();
    name.push(RELAXED_SUFFIX);
    PathBuf::from(name)
}

/// One message of the stream: its payload and the time that JetStream stored it.
#[derive(Debug, Clone)]
pub struct Exported {
    pub stored_at: SystemTime,
    pub bytes: Bytes,
}

/// Why the export stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportError {
    /// An event of another org. Exit 3 (A3).
    WrongOrg(String),
    /// More events in the range than `--max-events`. Exit 4.
    TooMany,
}

impl ExportError {
    /// The exit code of the error.
    #[must_use]
    pub fn exit(&self) -> Exit {
        match self {
            ExportError::WrongOrg(_) => Exit::WrongOrg,
            ExportError::TooMany => Exit::TooMany,
        }
    }
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExportError::WrongOrg(what) => write!(f, "an event of another org is in the stream for this org: {what}"),
            ExportError::TooMany => f.write_str("more events in the range than --max-events: use a smaller range"),
        }
    }
}

/// The missing sequence numbers of one instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceGaps {
    pub instance: Uuid,
    pub missing: u64,
    /// The first missing numbers, at most `MAX_LISTED_GAPS`.
    pub listed: Vec<u64>,
}

/// The facts of one export. `Display` is the § 5.11 text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub org: Uuid,
    pub since: SystemTime,
    pub until: SystemTime,
    pub exported: usize,
    /// The skip counts, the largest first.
    pub skipped: Vec<(SkipReason, usize)>,
    pub duplicates: usize,
    pub late: usize,
    pub shared_second: usize,
    pub gaps: Vec<InstanceGaps>,
    pub unregistered: usize,
    /// Exported events of before SMA-855: their `max_severity` is inferred from the kinds (P-8).
    pub severity_inferred: u64,
    /// Events that could not be decoded or mapped: a newer gateway or a forged entry. They are not in the trace.
    pub unmapped: usize,
    /// Set by the reader when the read stopped at `until + max_lag` while the stream held later messages (R5, R13).
    /// An event of the range that JetStream stored after that time (for example after a long NATS outage) is
    /// not in the trace. `export` itself never sets it.
    pub read_stopped_at: Option<SystemTime>,
    /// Set by the reader: the relaxed copy of the schema, as the operator named it (with the suffix).
    /// `export` itself never sets it.
    pub replay_schema: Option<PathBuf>,
    /// Set by the reader: the lines whose action the schema does not declare. `export` itself sets 0.
    pub undeclared: usize,
}

/// The result of an export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    /// The trace lines, in order, with no newline.
    pub lines: Vec<String>,
    /// The `tool.action_id` of each line, in line order. Same length as `lines`.
    pub actions: Vec<String>,
    pub summary: Summary,
}

/// The number of lines whose action is not in the declared set.
#[must_use]
pub fn count_undeclared(actions: &[String], declared: &BTreeSet<String>) -> usize {
    actions.iter().filter(|a| !declared.contains(a.as_str())).count()
}

fn rfc3339(t: SystemTime) -> String {
    OffsetDateTime::from(t).format(&Rfc3339).unwrap_or_else(|_| "?".to_owned())
}

/// Who reads the report. The CLI text names flags. The console text names fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    Cli,
    Console,
}

/// The kind of one report item: a count, or a warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Count,
    Warning,
}

/// One item of the report. The first line starts the item. Each further line continues it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportItem {
    pub kind: ItemKind,
    pub lines: Vec<String>,
}

fn item(kind: ItemKind, lines: &[String]) -> ReportItem {
    ReportItem { kind, lines: lines.to_vec() }
}

fn one(kind: ItemKind, line: String) -> ReportItem {
    ReportItem { kind, lines: vec![line] }
}

impl Summary {
    /// The report as ordered items, for the CLI and for the console.
    pub fn items(&self, audience: Audience) -> Vec<ReportItem> {
        use ItemKind::{Count, Warning};
        let cli = audience == Audience::Cli;
        let mut items = vec![one(
            Count,
            format!(
                "exported {} decisions for org {} from {} to {} (until exclusive)",
                self.exported,
                self.org,
                rfc3339(self.since),
                rfc3339(self.until)
            ),
        )];
        let total: usize = self.skipped.iter().map(|(_, n)| n).sum();
        if total == 0 {
            items.push(one(Count, "skipped 0".to_owned()));
        } else {
            let parts: Vec<String> = self.skipped.iter().map(|(reason, n)| format!("{n} {}", reason.as_str())).collect();
            items.push(one(Count, format!("skipped {total}: {}", parts.join(", "))));
        }
        if self.unmapped > 0 {
            items.push(one(
                Count,
                format!("{} events could not be mapped (a newer gateway or a forged entry); they are not in the trace", self.unmapped),
            ));
            items.push(one(Warning, format!("WARNING: the trace misses {} events that this tool could not read.", self.unmapped)));
        }
        if let Some(bound) = self.read_stopped_at {
            let lines = if cli {
                [
                    format!("WARNING: the read stopped at {}, which is --until plus --max-lag. The stream holds later", rfc3339(bound)),
                    "messages. A decision of the range that JetStream stored after that time (for example after a long".to_owned(),
                    "NATS outage) is not in the trace. Run the export again with a larger --max-lag to include it.".to_owned(),
                ]
            } else {
                [
                    format!(
                        "WARNING: the read stopped at {}, which is the end of the range plus the maximum lag. The stream holds later",
                        rfc3339(bound)
                    ),
                    "messages. A decision of the range that JetStream stored after that time (for example after a long".to_owned(),
                    "NATS outage) is not in the trace. Ask an operator to run the export with a larger max lag to include it.".to_owned(),
                ]
            };
            items.push(item(Warning, &lines));
        }
        items.push(one(Count, format!("removed {} duplicates; {} decisions arrived later than 10 min", self.duplicates, self.late)));
        items.push(one(Count, format!("{} lines share a second with another line", self.shared_second)));
        if self.gaps.is_empty() {
            items.push(one(Count, "sequence gaps: none (gaps inside the range only)".to_owned()));
        } else {
            let parts: Vec<String> = self
                .gaps
                .iter()
                .map(|g| {
                    let mut numbers: Vec<String> = g.listed.iter().map(u64::to_string).collect();
                    if usize::try_from(g.missing).map_or(true, |m| m > g.listed.len()) {
                        numbers.push("...".to_owned());
                    }
                    format!("instance {}: {} missing ({})", g.instance, g.missing, numbers.join(", "))
                })
                .collect();
            items.push(one(Count, format!("sequence gaps: {} (gaps inside the range only)", parts.join("; "))));
        }
        items.push(item(
            Warning,
            &[
                "WARNING: the trace holds no tool arguments and no tool results.".to_owned(),
                "A policy that reads context.input or context.input_text gets an evaluation error on replay.".to_owned(),
                "A policy that uses a `response` or `error` event in a temporal block never matches.".to_owned(),
            ],
        ));
        if self.severity_inferred > 0 {
            items.push(one(
                Count,
                format!("severity inferred: {} (events of before the detectors: max_severity comes from the kinds)", self.severity_inferred),
            ));
        }
        items.push(one(Warning, "A policy that reads context.call.hosts does not replay correctly: the trace holds hosts: [].".to_owned()));
        let head = "WARNING: Dogwood 1.2 checks each replayed call against its action schema. The trace has no tool".to_owned();
        if let Some(path) = &self.replay_schema {
            let path = path.display();
            items.push(item(
                Warning,
                &[
                    head,
                    "arguments, so with your real schema every call to a tool with a required argument replays as DENY.".to_owned(),
                    format!("Replay against {path}. It is your schema with every context.input attribute and context.input_text"),
                    "optional and the temporal slot attributes removed. Do not deploy or validate against that file.".to_owned(),
                    "A forbid whose evaluation reaches a missing attribute (such as context.input.q or".to_owned(),
                    "context.input_text) gets an error on replay. Cedar skips it, so replay can ALLOW a blocked call.".to_owned(),
                ],
            ));
            if self.undeclared > 0 {
                items.push(item(
                    Warning,
                    &[
                        format!("WARNING: {} lines name an action that {path} does not declare. Dogwood 1.2 denies them", self.undeclared),
                        "(\"nonconforming decision event\"), whatever the policy says.".to_owned(),
                    ],
                ));
            }
        } else {
            let mut lines = vec![
                head,
                "arguments, so a tool with a required argument (context.input) or a Custom tool (context.input_text)".to_owned(),
                "replays as DENY (\"nonconforming decision event\" or \"nonconforming request\").".to_owned(),
            ];
            if cli {
                lines.push("Run the export again with --out <file> --policy-schema <file> to write a relaxed copy for replay,".to_owned());
                lines.push("or run `paigasus-gateway decisions relax-schema`.".to_owned());
            } else {
                lines.extend(
                    [
                        "Make a relaxed copy of your schema with `paigasus-gateway decisions relax-schema` and replay against",
                        "it. Do not deploy or validate against that copy. A forbid whose evaluation reaches a missing",
                        "attribute (such as context.input.q or context.input_text) gets an error on replay. Cedar skips it,",
                        "so replay can ALLOW a blocked call.",
                    ]
                    .map(str::to_owned),
                );
            }
            items.push(item(Warning, &lines));
        }
        if self.unregistered > 0 {
            items.push(item(
                Warning,
                &[
                    format!("WARNING: {} lines are tools that the live gateway put under Unregistered. If your schema does not", self.unregistered),
                    "declare the action, Dogwood 1.2 denies the line (\"nonconforming decision event\"), whatever the".to_owned(),
                    "policy says. If it declares the action, replay takes the action groups from your schema, so".to_owned(),
                    "`action in Unregistered` can decide differently.".to_owned(),
                ],
            ));
        }
        let scope = if cli {
            [
                "WARNING: the trace is one history for the org. A policy with @scope(\"session\") or",
                "@scope(\"key\") replays against the wrong history unless you filter with --principal or",
                "--api-key. Session ids are empty until SMA-753.",
            ]
        } else {
            [
                "WARNING: the trace is one history for the org. A policy with @scope(\"session\") or",
                "@scope(\"key\") replays against the wrong history unless you filter with the Principal field or",
                "the API key field. Session ids are empty until SMA-753.",
            ]
        };
        items.push(item(Warning, &scope.map(str::to_owned)));
        items
    }
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for item in self.items(Audience::Cli) {
            writeln!(f, "{}", item.lines.join("\n  "))?;
        }
        Ok(())
    }
}

/// The gaps of every instance: the missing sequence numbers, in the order of the instance ids. An instance
/// with no gap is not in the result. The trace export and the agent export share this function.
pub(crate) fn instance_gaps(sequences: &BTreeMap<Uuid, BTreeSet<u64>>) -> Vec<InstanceGaps> {
    sequences
        .iter()
        .filter_map(|(instance, seqs)| {
            let (missing, listed) = gaps_of(seqs);
            (missing > 0).then_some(InstanceGaps { instance: *instance, missing, listed })
        })
        .collect()
}

/// The missing numbers of one sorted set: the count, and the first ones.
fn gaps_of(seqs: &BTreeSet<u64>) -> (u64, Vec<u64>) {
    let mut missing = 0u64;
    let mut listed = Vec::new();
    let mut prev: Option<u64> = None;
    for &s in seqs {
        if let Some(p) = prev {
            missing = missing.saturating_add(s - p - 1);
            let mut n = p + 1;
            while n < s && listed.len() < MAX_LISTED_GAPS {
                listed.push(n);
                n += 1;
            }
        }
        prev = Some(s);
    }
    (missing, listed)
}

/// Make the export from the messages of the stream, in stream order.
///
/// # Errors
///
/// [`ExportError`]: an event of another org, or too many events.
pub fn export(args: &TraceQuery, events: impl IntoIterator<Item = Exported>) -> Result<Export, ExportError> {
    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut sequences: BTreeMap<Uuid, BTreeSet<u64>> = BTreeMap::new();
    let mut kept = Vec::new();
    let (mut duplicates, mut late, mut unmapped) = (0usize, 0usize, 0usize);
    for ev in events {
        // An event that cannot be decoded or mapped is skipped and counted: a newer gateway or a forged entry
        // must not stop the export of the other events. The org check reads the raw `org_id` first, so an event
        // of another org is exit 3 even when the rest of it cannot be mapped.
        let Ok(event) = pb::ToolDecisionEvent::decode(ev.bytes.as_ref()) else {
            unmapped += 1;
            continue;
        };
        if Uuid::try_parse(&event.org_id).is_ok_and(|o| o != args.org) {
            return Err(ExportError::WrongOrg(format!("decision {} has org {}", event.decision_id, event.org_id)));
        }
        let Ok(record) = from_event(event) else {
            unmapped += 1;
            continue;
        };
        if record.org != Some(args.org) {
            return Err(ExportError::WrongOrg(format!("decision {} has org {:?}", record.decision_id, record.org)));
        }
        if record.decided_at < args.since || record.decided_at >= args.until {
            continue;
        }
        if !seen.insert(record.decision_id) {
            duplicates += 1;
            continue;
        }
        if seen.len() > args.max_events {
            return Err(ExportError::TooMany);
        }
        if ev.stored_at.duration_since(record.decided_at).is_ok_and(|d| d > LATE_AFTER) {
            late += 1;
        }
        sequences.entry(record.instance_id).or_default().insert(record.sequence);
        if args.principal.as_deref().is_some_and(|p| p != record.principal_prn) || args.api_key.as_deref().is_some_and(|k| record.api_key_id.as_deref() != Some(k)) {
            continue;
        }
        kept.push(record);
    }

    kept.sort_by_key(order_key);

    let mut lines = Vec::new();
    let mut actions = Vec::new();
    let mut seconds: Vec<i64> = Vec::new();
    let mut skips: BTreeMap<usize, (SkipReason, usize)> = BTreeMap::new();
    let mut unregistered = 0usize;
    let mut severity_inferred = 0u64;
    for record in kept.drain(..) {
        match encode(&record) {
            Encoded::Line(line) => {
                if record.cedar.as_ref().is_some_and(|c| c.action_group == ActionGroup::Unregistered) {
                    unregistered += 1;
                }
                if record.cedar.as_ref().is_some_and(|c| c.severity_inferred) {
                    severity_inferred += 1;
                }
                seconds.push(line.ts());
                lines.push(line.to_string());
                actions.push(record.tool.action_id.clone());
            }
            Encoded::Skipped(reason) => {
                let rank = [SkipReason::RequestSide, SkipReason::NoOrg, SkipReason::NoPrincipal, SkipReason::Truncated, SkipReason::UnsafeActionId]
                    .iter()
                    .position(|r| *r == reason)
                    .unwrap_or(usize::MAX);
                skips.entry(rank).or_insert((reason, 0)).1 += 1;
            }
        }
    }
    // The lines are in order, so the lines of one second are next to each other.
    let mut shared_second = 0usize;
    let mut i = 0;
    while i < seconds.len() {
        let run = seconds[i..].iter().take_while(|s| **s == seconds[i]).count();
        if run > 1 {
            shared_second += run;
        }
        i += run;
    }
    let mut skipped: Vec<(SkipReason, usize)> = skips.into_values().collect();
    // A stable sort keeps the enum order for equal counts.
    skipped.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let gaps = instance_gaps(&sequences);
    Ok(Export {
        summary: Summary {
            org: args.org,
            since: args.since,
            until: args.until,
            exported: lines.len(),
            skipped,
            duplicates,
            late,
            shared_second,
            gaps,
            unregistered,
            severity_inferred,
            unmapped,
            read_stopped_at: None,
            replay_schema: None,
            undeclared: 0,
        },
        lines,
        actions,
    })
}

#[cfg(test)]
mod tests {
    use paigasus_gateway_core::decision_log::{CedarDetail, DecisionRecord, FindingRecord, RecordBasis, RecordHeader, ReportedCall, Side, build_response};
    use paigasus_gateway_core::{Basis, BlockCode, DecisionContext, ReportDecision, ReportEntry};
    use paigasus_kernel::CedarUid;
    use paigasus_kernel::tool_policy::{Declared, Effect};

    use super::*;
    use crate::adapters::decision_log::proto::to_event;

    const ORG: &str = "0190a100-0000-7000-8000-0000000000a1";
    const OTHER_ORG: &str = "0190a100-0000-7000-8000-0000000000b2";
    const T0: u64 = 1_700_000_000;
    const RANGE: [&str; 4] = ["--since", "2023-11-14T22:13:20Z", "--until", "2023-11-14T22:13:30Z"];

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    // `T0` is 2023-11-14T22:13:20Z, so the range of `args_of` is [T0, T0 + 10).
    fn args_of(extra: &[&str]) -> ExportArgs {
        let mut v: Vec<String> = ["--org", ORG].iter().chain(RANGE.iter()).map(ToString::to_string).collect();
        v.extend(extra.iter().map(ToString::to_string));
        parse_args(v).expect("valid arguments")
    }

    fn record(org: &str, decided: u64, instance: u128, seq: u64, id: u128) -> DecisionRecord {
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
        let header = RecordHeader::new(Uuid::from_u128(id), at(decided), Uuid::from_u128(instance), seq, Some(Uuid::try_parse(org).unwrap()));
        let mut r = build_response(header, &ctx, &ReportedCall::new(entry, None, None));
        r.principal = Some(CedarUid {
            entity_type: "Pgs::Iam::User".into(),
            entity_id: "u".into(),
        });
        r
    }

    fn exported(r: &DecisionRecord, stored_after: u64) -> Exported {
        Exported {
            stored_at: r.decided_at + Duration::from_secs(stored_after),
            bytes: Bytes::from(to_event(r).encode_to_vec()),
        }
    }

    fn plain(decided: u64, seq: u64, id: u128) -> Exported {
        exported(&record(ORG, decided, 1, seq, id), 1)
    }

    #[test]
    fn lines_are_in_order_and_until_is_exclusive() {
        let args = args_of(&[]);
        let events = vec![plain(T0 + 7, 3, 3), plain(T0 + 10, 4, 4), plain(T0 + 3, 2, 2), plain(T0 - 1, 1, 1), plain(T0, 5, 5)];
        let out = export(&args.query, events).expect("export");
        assert_eq!(out.lines.len(), 3, "since is inclusive, until is exclusive");
        assert!(out.lines[0].starts_with(&format!("@{T0} ")), "{}", out.lines[0]);
        assert!(out.lines[1].starts_with(&format!("@{} ", T0 + 3)));
        assert!(out.lines[2].starts_with(&format!("@{} ", T0 + 7)));
        assert!(out.lines.iter().all(|l| l.starts_with('@')));
    }

    #[test]
    fn an_event_of_another_org_is_exit_3() {
        let args = args_of(&[]);
        let foreign = exported(&record(OTHER_ORG, T0 + 1, 1, 1, 1), 1);
        let err = export(&args.query, vec![plain(T0 + 2, 2, 2), foreign]).unwrap_err();
        assert!(matches!(err, ExportError::WrongOrg(_)), "{err:?}");
        assert_eq!(err.exit(), Exit::WrongOrg);
        assert_eq!(err.exit().code(), 3);
        // An event outside the time range still stops the export: the org check comes first.
        let outside = exported(&record(OTHER_ORG, T0 + 500, 1, 1, 9), 1);
        assert!(matches!(export(&args.query, vec![outside]), Err(ExportError::WrongOrg(_))));
    }

    #[test]
    fn late_events_inside_max_lag_are_kept_and_counted() {
        let args = args_of(&[]);
        let late = exported(&record(ORG, T0 + 1, 1, 1, 1), 11 * 60);
        let on_time = exported(&record(ORG, T0 + 2, 1, 2, 2), 10 * 60);
        let out = export(&args.query, vec![late, on_time]).expect("export");
        assert_eq!(out.lines.len(), 2, "a late event is kept");
        assert_eq!(out.summary.late, 1, "exactly 10 min is not later than 10 min");
        assert!(out.summary.to_string().contains("1 decisions arrived later than 10 min"));
    }

    #[test]
    fn duplicates_are_removed_and_counted() {
        let args = args_of(&[]);
        let a = plain(T0 + 1, 1, 1);
        let out = export(&args.query, vec![a.clone(), plain(T0 + 2, 2, 2), a]).expect("export");
        assert_eq!(out.lines.len(), 2);
        assert_eq!(out.summary.duplicates, 1);
        assert!(out.summary.to_string().contains("removed 1 duplicates;"));
    }

    #[test]
    fn sequence_gaps_per_instance() {
        let args = args_of(&[]);
        let a = |seq, id| exported(&record(ORG, T0 + 1, 1, seq, id), 1);
        let b = |seq, id| exported(&record(ORG, T0 + 1, 2, seq, id), 1);
        let out = export(&args.query, vec![a(1, 1), a(2, 2), a(5, 5), b(1, 11), b(2, 12)]).expect("export");
        assert_eq!(out.summary.gaps.len(), 1, "only instance 1 has a gap");
        let text = out.summary.to_string();
        assert!(text.contains(&format!("sequence gaps: instance {}: 2 missing (3, 4)", Uuid::from_u128(1))), "{text}");
        assert!(text.contains("inside the range only"));
    }

    #[test]
    fn a_huge_gap_is_counted_without_a_loop_and_listed_in_part() {
        let args = args_of(&[]);
        let out = export(&args.query, vec![plain(T0 + 1, 1, 1), plain(T0 + 2, 1_000_000_000_000, 2)]).expect("export");
        assert_eq!(out.summary.gaps[0].missing, 999_999_999_998);
        assert_eq!(out.summary.gaps[0].listed.len(), MAX_LISTED_GAPS);
        assert!(out.summary.to_string().contains(", ...)"));
    }

    #[test]
    fn more_than_max_events_is_exit_4() {
        let args = args_of(&["--max-events", "2"]);
        assert!(export(&args.query, vec![plain(T0 + 1, 1, 1), plain(T0 + 2, 2, 2)]).is_ok(), "exactly the limit is allowed");
        let err = export(&args.query, vec![plain(T0 + 1, 1, 1), plain(T0 + 2, 2, 2), plain(T0 + 3, 3, 3)]).unwrap_err();
        assert_eq!(err, ExportError::TooMany);
        assert_eq!(err.exit().code(), 4);
    }

    #[test]
    fn the_summary_has_every_warning() {
        let args = args_of(&[]);
        let mut unregistered = record(ORG, T0 + 1, 1, 1, 1);
        unregistered.cedar = Some(CedarDetail::new(
            Effect::Deny,
            vec![],
            vec![],
            false,
            Vec::new(),
            None,
            Declared::Unknown,
            ActionGroup::Unregistered,
            Duration::ZERO,
        ));
        unregistered.basis = RecordBasis::Policy;
        let shared = record(ORG, T0 + 1, 1, 2, 2);
        let later = record(ORG, T0 + 4, 1, 3, 3);
        let mut request_a = record(ORG, T0 + 2, 1, 4, 4);
        request_a.side = Side::Request;
        let mut request_b = record(ORG, T0 + 2, 1, 5, 5);
        request_b.side = Side::Request;
        let mut unsafe_id = record(ORG, T0 + 3, 1, 6, 6);
        unsafe_id.tool.action_id = "a(b)".into();
        let mut truncated = record(ORG, T0 + 3, 1, 7, 7);
        truncated.tool.truncated = true;
        let events: Vec<Exported> = [&unregistered, &shared, &later, &request_a, &request_b, &unsafe_id, &truncated]
            .into_iter()
            .map(|r| exported(r, 1))
            .collect();
        let out = export(&args.query, events).expect("export");
        let expected = format!(
            "exported 3 decisions for org {ORG} from 2023-11-14T22:13:20Z to 2023-11-14T22:13:30Z (until exclusive)\n\
skipped 4: 2 request side, 1 truncated, 1 unsafe action id\n\
removed 0 duplicates; 0 decisions arrived later than 10 min\n\
2 lines share a second with another line\n\
sequence gaps: none (gaps inside the range only)\n\
WARNING: the trace holds no tool arguments and no tool results.\n  \
A policy that reads context.input or context.input_text gets an evaluation error on replay.\n  \
A policy that uses a `response` or `error` event in a temporal block never matches.\n\
A policy that reads context.call.hosts does not replay correctly: the trace holds hosts: [].\n\
WARNING: Dogwood 1.2 checks each replayed call against its action schema. The trace has no tool\n  \
arguments, so a tool with a required argument (context.input) or a Custom tool (context.input_text)\n  \
replays as DENY (\"nonconforming decision event\" or \"nonconforming request\").\n  \
Run the export again with --out <file> --policy-schema <file> to write a relaxed copy for replay,\n  \
or run `paigasus-gateway decisions relax-schema`.\n\
WARNING: 1 lines are tools that the live gateway put under Unregistered. If your schema does not\n  \
declare the action, Dogwood 1.2 denies the line (\"nonconforming decision event\"), whatever the\n  \
policy says. If it declares the action, replay takes the action groups from your schema, so\n  \
`action in Unregistered` can decide differently.\n\
WARNING: the trace is one history for the org. A policy with @scope(\"session\") or\n  \
@scope(\"key\") replays against the wrong history unless you filter with --principal or\n  \
--api-key. Session ids are empty until SMA-753.\n"
        );
        assert_eq!(out.summary.to_string(), expected);
    }

    fn summary_with_every_line() -> Summary {
        Summary {
            org: ORG.parse().expect("uuid"),
            since: at(T0),
            until: at(T0 + 10),
            exported: 3,
            skipped: vec![(SkipReason::RequestSide, 2), (SkipReason::Truncated, 1)],
            duplicates: 4,
            late: 5,
            shared_second: 6,
            gaps: vec![InstanceGaps {
                instance: Uuid::from_u128(1),
                missing: 5,
                listed: vec![2, 3],
            }],
            unregistered: 1,
            severity_inferred: 2,
            unmapped: 1,
            read_stopped_at: Some(at(T0 + 3610)),
            replay_schema: None,
            undeclared: 0,
        }
    }

    #[test]
    fn the_summary_has_every_conditional_line() {
        let expected = format!(
            "exported 3 decisions for org {ORG} from 2023-11-14T22:13:20Z to 2023-11-14T22:13:30Z (until exclusive)\n\
skipped 3: 2 request side, 1 truncated\n\
1 events could not be mapped (a newer gateway or a forged entry); they are not in the trace\n\
WARNING: the trace misses 1 events that this tool could not read.\n\
WARNING: the read stopped at 2023-11-14T23:13:30Z, which is --until plus --max-lag. The stream holds later\n  \
messages. A decision of the range that JetStream stored after that time (for example after a long\n  \
NATS outage) is not in the trace. Run the export again with a larger --max-lag to include it.\n\
removed 4 duplicates; 5 decisions arrived later than 10 min\n\
6 lines share a second with another line\n\
sequence gaps: instance 00000000-0000-0000-0000-000000000001: 5 missing (2, 3, ...) (gaps inside the range only)\n\
WARNING: the trace holds no tool arguments and no tool results.\n  \
A policy that reads context.input or context.input_text gets an evaluation error on replay.\n  \
A policy that uses a `response` or `error` event in a temporal block never matches.\n\
severity inferred: 2 (events of before the detectors: max_severity comes from the kinds)\n\
A policy that reads context.call.hosts does not replay correctly: the trace holds hosts: [].\n\
WARNING: Dogwood 1.2 checks each replayed call against its action schema. The trace has no tool\n  \
arguments, so a tool with a required argument (context.input) or a Custom tool (context.input_text)\n  \
replays as DENY (\"nonconforming decision event\" or \"nonconforming request\").\n  \
Run the export again with --out <file> --policy-schema <file> to write a relaxed copy for replay,\n  \
or run `paigasus-gateway decisions relax-schema`.\n\
WARNING: 1 lines are tools that the live gateway put under Unregistered. If your schema does not\n  \
declare the action, Dogwood 1.2 denies the line (\"nonconforming decision event\"), whatever the\n  \
policy says. If it declares the action, replay takes the action groups from your schema, so\n  \
`action in Unregistered` can decide differently.\n\
WARNING: the trace is one history for the org. A policy with @scope(\"session\") or\n  \
@scope(\"key\") replays against the wrong history unless you filter with --principal or\n  \
--api-key. Session ids are empty until SMA-753.\n"
        );
        assert_eq!(summary_with_every_line().to_string(), expected);
    }

    #[test]
    fn display_is_the_cli_items_joined() {
        let s = summary_with_every_line();
        let joined: String = s.items(Audience::Cli).iter().map(|i| format!("{}\n", i.lines.join("\n  "))).collect();
        assert_eq!(s.to_string(), joined);
    }

    #[test]
    fn the_console_items_name_fields_not_flags() {
        let text: Vec<String> = summary_with_every_line().items(Audience::Console).into_iter().flat_map(|i| i.lines).collect();
        let flags = ["--max-lag", "--principal", "--api-key", "--policy-schema", "--out"];
        assert!(text.iter().all(|l| flags.iter().all(|f| !l.contains(f))), "{text:?}");
        assert!(text.iter().any(|l| l.contains("the Principal field")));
        assert!(text.iter().any(|l| l.contains("Ask an operator")));
        assert!(text.iter().any(|l| l.contains("`paigasus-gateway decisions relax-schema`")), "{text:?}");
        assert!(text.iter().any(|l| l.contains("Do not deploy or validate against that copy.")), "{text:?}");
        assert!(text.iter().any(|l| l.contains("so replay can ALLOW a blocked call.")), "{text:?}");
        // The CLI text of the same summary names the flags, so the test can see a leak.
        let cli: Vec<String> = summary_with_every_line().items(Audience::Cli).into_iter().flat_map(|i| i.lines).collect();
        assert!(cli.iter().any(|l| l.contains("--policy-schema")));
    }

    #[test]
    fn the_schema_and_unregistered_lines_are_warnings() {
        let mut s = summary_with_every_line();
        for audience in [Audience::Cli, Audience::Console] {
            let items = s.items(audience);
            let kind_of = |needle: &str| items.iter().find(|i| i.lines[0].contains(needle)).map(|i| i.kind);
            assert_eq!(kind_of("Dogwood 1.2 checks"), Some(ItemKind::Warning));
            assert_eq!(kind_of("Unregistered"), Some(ItemKind::Warning));
        }
        s.replay_schema = Some("/tmp/acme.log.replay.cedarschema".into());
        s.undeclared = 2;
        let items = s.items(Audience::Cli);
        let kind_of = |needle: &str| items.iter().find(|i| i.lines[0].contains(needle)).map(|i| i.kind);
        assert_eq!(kind_of("lines name an action"), Some(ItemKind::Warning));
    }

    #[test]
    fn the_hosts_line_is_a_warning_and_the_counts_are_counts() {
        let items = summary_with_every_line().items(Audience::Console);
        let kind_of = |needle: &str| items.iter().find(|i| i.lines[0].contains(needle)).map(|i| i.kind);
        assert_eq!(kind_of("context.call.hosts"), Some(ItemKind::Warning));
        assert_eq!(kind_of("removed "), Some(ItemKind::Count));
        assert_eq!(kind_of("could not be mapped"), Some(ItemKind::Count));
        assert_eq!(kind_of("the trace misses"), Some(ItemKind::Warning));
    }

    const WITH_FLAG: &str = "WARNING: Dogwood 1.2 checks each replayed call against its action schema. The trace has no tool\n  \
arguments, so with your real schema every call to a tool with a required argument replays as DENY.\n  \
Replay against /tmp/acme.log.replay.cedarschema. It is your schema with every context.input attribute and context.input_text\n  \
optional and the temporal slot attributes removed. Do not deploy or validate against that file.\n  \
A forbid whose evaluation reaches a missing attribute (such as context.input.q or\n  \
context.input_text) gets an error on replay. Cedar skips it, so replay can ALLOW a blocked call.\n";

    #[test]
    fn the_summary_names_the_relaxed_file() {
        let mut out = export(&args_of(&[]).query, vec![plain(T0 + 1, 1, 1)]).expect("export");
        out.summary.replay_schema = Some("/tmp/acme.log.replay.cedarschema".into());
        out.summary.undeclared = 0;
        let text = out.summary.to_string();
        assert!(text.contains(WITH_FLAG), "{text}");
        assert!(!text.contains("Run the export again"), "{text}");
        assert!(!text.contains("lines name an action"), "{text}");
    }

    #[test]
    fn the_summary_counts_undeclared_lines() {
        let mut out = export(&args_of(&[]).query, vec![plain(T0 + 1, 1, 1)]).expect("export");
        out.summary.replay_schema = Some("/tmp/acme.log.replay.cedarschema".into());
        out.summary.undeclared = 2;
        let text = out.summary.to_string();
        let block = "WARNING: 2 lines name an action that /tmp/acme.log.replay.cedarschema does not declare. Dogwood 1.2 denies them\n  \
(\"nonconforming decision event\"), whatever the policy says.\n";
        assert!(text.contains(&format!("{WITH_FLAG}{block}")), "{text}");
    }

    #[test]
    fn count_undeclared_counts_lines_whose_action_is_not_declared() {
        let actions: Vec<String> = ["search", "x", "search", "y"].iter().map(ToString::to_string).collect();
        let declared: BTreeSet<String> = ["search".to_owned()].into();
        assert_eq!(count_undeclared(&actions, &declared), 2);
        assert_eq!(count_undeclared(&actions, &BTreeSet::new()), 4);
        assert_eq!(count_undeclared(&[], &declared), 0);
    }

    #[test]
    fn the_export_lists_the_action_of_each_line() {
        let out = export(&args_of(&[]).query, vec![plain(T0 + 1, 1, 1), plain(T0 + 2, 2, 2)]).expect("export");
        assert_eq!(out.actions.len(), out.lines.len());
        assert!(!out.lines.is_empty());
        for (line, action) in out.lines.iter().zip(&out.actions) {
            assert!(line.contains(&format!("Action::\"{action}\"::request")), "{line}");
        }
    }

    #[test]
    fn the_summary_counts_inferred_severities_and_warns_about_hosts() {
        let old = |seq: u64, id: u128| {
            let mut r = record(ORG, T0 + seq, 1, seq, id);
            r.cedar = Some(CedarDetail::new(
                Effect::Allow,
                vec![],
                vec![],
                false,
                vec![FindingRecord::new("name_collision", None, "", "")],
                None,
                Declared::Yes,
                ActionGroup::Catalog,
                Duration::ZERO,
            ));
            let mut e = to_event(&r);
            e.cedar.as_mut().unwrap().findings = vec![pb::Finding {
                kind: "name_collision".into(),
                ..Default::default()
            }];
            Exported {
                stored_at: r.decided_at + Duration::from_secs(1),
                bytes: Bytes::from(e.encode_to_vec()),
            }
        };
        let out = export(&args_of(&[]).query, vec![old(1, 1), old(2, 2), plain(T0 + 3, 3, 3)]).expect("export");
        assert_eq!(out.summary.severity_inferred, 2);
        assert!(out.lines[0].contains("max_severity: 3,"), "{}", out.lines[0]);
        let text = out.summary.to_string();
        assert!(text.contains("severity inferred: 2"), "{text}");
        assert!(text.contains("A policy that reads context.call.hosts does not replay correctly: the trace holds hosts: []."), "{text}");
    }

    #[test]
    fn principal_and_api_key_filters_select_one_history() {
        const PA: &str = "prn:pgs:iam:::user/0190a100-0000-7000-8000-0000000000c3";
        const PB: &str = "prn:pgs:iam:::user/0190a100-0000-7000-8000-0000000000c4";
        let mk = |principal: &str, key: Option<&str>, seq: u64, id: u128| {
            let mut r = record(ORG, T0 + seq, 1, seq, id);
            r.principal_prn = principal.to_owned();
            r.api_key_id = key.map(ToOwned::to_owned);
            exported(&r, 1)
        };
        let all = || vec![mk(PA, Some("k1"), 1, 1), mk(PB, Some("k2"), 2, 2), mk(PA, Some("k2"), 3, 3), mk(PB, None, 4, 4)];
        assert_eq!(export(&args_of(&[]).query, all()).unwrap().lines.len(), 4);
        assert_eq!(export(&args_of(&["--principal", PA]).query, all()).unwrap().lines.len(), 2);
        assert_eq!(export(&args_of(&["--api-key", "k2"]).query, all()).unwrap().lines.len(), 2);
        let both = export(&args_of(&["--principal", PA, "--api-key", "k2"]).query, all()).unwrap();
        assert_eq!(both.lines.len(), 1);
        assert!(both.lines[0].starts_with(&format!("@{} ", T0 + 3)));
        // A filter does not make a sequence gap: the gaps are those of the whole org in the range.
        assert!(both.summary.gaps.is_empty(), "sequences 1 to 4 are all seen, so the filter makes no gap");
    }

    #[test]
    fn the_export_ignores_an_unknown_field() {
        let mut ev = plain(T0 + 1, 1, 1);
        let mut raw = ev.bytes.to_vec();
        // Field 999, varint 1: the tag (999 << 3) is 7992, as a varint 0xB8 0x3E.
        raw.extend_from_slice(&[0xB8, 0x3E, 0x01]);
        ev.bytes = Bytes::from(raw);
        let out = export(&args_of(&[]).query, vec![ev]).expect("an unknown field is not an error");
        assert_eq!(out.lines.len(), 1);
    }

    #[test]
    fn a_garbage_event_is_skipped_and_counted() {
        let bad = Exported {
            stored_at: at(T0),
            bytes: Bytes::from_static(b"\xff\xff\xff"),
        };
        let out = export(&args_of(&[]).query, vec![bad, plain(T0 + 1, 1, 1)]).expect("a bad event does not stop the export");
        assert_eq!(out.lines.len(), 1);
        assert_eq!(out.summary.unmapped, 1);
    }

    /// An event with an enum value that this tool does not know.
    fn unknown_enum(org: &str, id: u128) -> Exported {
        let mut event = to_event(&record(org, T0 + 2, 1, 9, id));
        event.side = 99;
        Exported {
            stored_at: at(T0 + 3),
            bytes: Bytes::from(event.encode_to_vec()),
        }
    }

    #[test]
    fn an_unmappable_event_is_skipped_and_counted_with_a_warning() {
        let out = export(&args_of(&[]).query, vec![plain(T0 + 1, 1, 1), unknown_enum(ORG, 2), plain(T0 + 3, 3, 3)]).expect("export");
        assert_eq!(out.lines.len(), 2, "the other events are exported");
        assert_eq!(out.summary.unmapped, 1);
        let text = out.summary.to_string();
        assert!(text.contains("1 events could not be mapped (a newer gateway or a forged entry); they are not in the trace\n"), "{text}");
        assert!(text.contains("WARNING: the trace misses 1 events"), "{text}");
        let none = export(&args_of(&[]).query, vec![plain(T0 + 1, 1, 1)]).expect("export");
        assert!(!none.summary.to_string().contains("could not be mapped"));
    }

    #[test]
    fn an_unmappable_event_of_another_org_is_still_exit_3() {
        let err = export(&args_of(&[]).query, vec![unknown_enum(OTHER_ORG, 2)]).unwrap_err();
        assert_eq!(err.exit(), Exit::WrongOrg);
    }

    fn base(extra: &[&str]) -> Vec<String> {
        let mut v: Vec<String> = ["--org", ORG].iter().map(ToString::to_string).collect();
        v.extend(extra.iter().map(ToString::to_string));
        v
    }

    #[test]
    fn since_not_before_until_is_exit_1() {
        let same = base(&["--since", "2026-01-01T00:00:00Z", "--until", "2026-01-01T00:00:00Z"]);
        assert!(parse_args(same).unwrap_err().contains("before"));
        let reversed = base(&["--since", "2026-01-02T00:00:00Z", "--until", "2026-01-01T00:00:00Z"]);
        assert!(parse_args(reversed).is_err());
        // The same instant in two offsets is equal, so it is refused too.
        let offsets = base(&["--since", "2026-01-01T02:00:00+02:00", "--until", "2026-01-01T00:00:00Z"]);
        assert!(parse_args(offsets).is_err());
        assert_eq!(Exit::BadArgs.code(), 1);
    }

    #[test]
    fn a_time_without_an_offset_is_exit_1() {
        let v = base(&["--since", "2026-01-01T00:00:00", "--until", "2026-01-02T00:00:00Z"]);
        let err = parse_args(v).unwrap_err();
        assert!(err.contains("--since") && err.contains("offset"), "{err}");
        let ok = parse_args(base(&["--since", "2026-01-01T00:00:00+02:00", "--until", "2026-01-02T00:00:00Z"])).unwrap();
        // 2026-01-01T00:00:00Z is 1767225600, and +02:00 is two hours earlier.
        assert_eq!(ok.query.since, at(1_767_225_600 - 7200));
    }

    #[test]
    fn an_upper_case_org_is_canonical() {
        let v: Vec<String> = ["--org", "0190A100-0000-7000-8000-0000000000A1", "--since", "2026-01-01T00:00:00Z", "--until", "2026-01-02T00:00:00Z"]
            .iter()
            .map(ToString::to_string)
            .collect();
        let a = parse_args(v).unwrap();
        assert_eq!(a.query.org.to_string(), ORG);
        assert_eq!(a.query.max_lag, Duration::from_secs(3600));
        assert_eq!(a.query.max_events, 5_000_000);
        // A brace form is refused by `parse_org_uuid`.
        let braces: Vec<String> = ["--org", "{0190a100-0000-7000-8000-0000000000a1}", "--since", "2026-01-01T00:00:00Z", "--until", "2026-01-02T00:00:00Z"]
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(parse_args(braces).is_err());
    }

    #[test]
    fn the_url_is_never_read_from_argv() {
        let v = base(&["--since", "2026-01-01T00:00:00Z", "--until", "2026-01-02T00:00:00Z", "--nats-url", "nats://user:pw@host:4222"]);
        let err = parse_args(v).unwrap_err();
        assert!(err.contains("unknown argument"), "{err}");
        assert!(!err.contains("pw"), "the value must not be echoed: {err}");
    }

    /// R13: the summary warns when the read stopped at `until + max_lag`, and only then.
    #[test]
    fn the_summary_warns_when_the_read_stopped_at_the_bound() {
        let mut out = export(&args_of(&[]).query, Vec::new()).expect("export");
        assert!(!out.summary.to_string().contains("the read stopped at"));
        out.summary.read_stopped_at = Some(at(T0 + 3600));
        let text = out.summary.to_string();
        assert!(text.contains("WARNING: the read stopped at") && text.contains("--max-lag"), "{text}");
    }

    #[test]
    fn an_unknown_argument_never_echoes_a_value() {
        let range = ["--since", "2026-01-01T00:00:00Z", "--until", "2026-01-02T00:00:00Z"];
        // An `=value` flag: only the name shows.
        let mut v: Vec<&str> = range.to_vec();
        v.push("--nats-url=nats://user:pw@host:4222");
        let err = parse_args(base(&v)).unwrap_err();
        assert!(err.contains("--nats-url") && !err.contains("pw") && !err.contains("nats://"), "{err}");
        // A stray positional value: no content at all.
        let mut v: Vec<&str> = range.to_vec();
        v.push("nats://user:pw@host:4222");
        let err = parse_args(base(&v)).unwrap_err();
        assert!(err.contains("positional") && !err.contains("pw") && !err.contains("nats://"), "{err}");
    }

    #[test]
    fn out_and_report_must_be_different_files() {
        let range = ["--since", "2026-01-01T00:00:00Z", "--until", "2026-01-02T00:00:00Z"];
        let mut v: Vec<&str> = range.to_vec();
        v.extend(["--out", "t.log", "--report", "t.log"]);
        assert!(parse_args(base(&v)).unwrap_err().contains("different files"));
    }

    fn export_args_with(out: &std::path::Path, report: &std::path::Path) -> Result<ExportArgs, String> {
        let range = ["--since", "2026-01-01T00:00:00Z", "--until", "2026-01-02T00:00:00Z"];
        let (o, r) = (out.to_str().unwrap(), report.to_str().unwrap());
        let mut v: Vec<&str> = range.to_vec();
        v.extend(["--out", o, "--report", r]);
        parse_args(base(&v))
    }

    #[test]
    fn out_and_report_that_resolve_to_one_file_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        // The same file through a `..` segment.
        std::fs::create_dir(real.join("sub")).unwrap();
        let alias = real.join("sub").join("..").join("trace.dw");
        let err = export_args_with(&real.join("trace.dw"), &alias).unwrap_err();
        assert!(err.contains("different files"), "{err}");
        // A relative path against an absolute path to the same file (the current directory is not changed).
        let cwd = std::env::current_dir().unwrap();
        let name = format!("sma755-resolve-{}.dw", std::process::id());
        let err = export_args_with(std::path::Path::new(&name), &cwd.join(&name)).unwrap_err();
        assert!(err.contains("different files"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn out_and_report_that_alias_by_symlink_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let file = real.join("trace.dw");
        std::fs::write(&file, b"x").unwrap();
        let link = real.join("alias.dw");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let err = export_args_with(&file, &link).unwrap_err();
        assert!(err.contains("different files"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn out_and_report_that_are_hard_links_are_refused_before_any_write() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let (out, report) = (real.join("trace.dw"), real.join("report.txt"));
        std::fs::write(&out, "original").unwrap();
        std::fs::hard_link(&out, &report).unwrap();
        let err = export_args_with(&out, &report).unwrap_err();
        assert!(err.contains("different files"), "{err}");
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "original");
        assert_eq!(std::fs::read_to_string(&report).unwrap(), "original");
    }

    #[test]
    fn out_and_report_in_one_directory_with_different_names_are_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        assert!(export_args_with(&real.join("trace.dw"), &real.join("report.txt")).is_ok());
    }

    #[test]
    fn an_unresolvable_output_directory_is_a_usage_error() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let err = export_args_with(&real.join("missing").join("trace.dw"), &real.join("report.txt")).unwrap_err();
        assert!(err.contains("--out") && err.contains("cannot be resolved"), "{err}");
    }

    const SPAN4: [&str; 4] = ["--since", "2026-01-01T00:00:00Z", "--until", "2026-01-02T00:00:00Z"];

    fn four_args(schema: &std::path::Path, out: &std::path::Path, report: &std::path::Path) -> Result<ExportArgs, String> {
        let mut v: Vec<&str> = SPAN4.to_vec();
        v.extend(["--policy-schema", schema.to_str().unwrap(), "--out", out.to_str().unwrap(), "--report", report.to_str().unwrap()]);
        parse_args(base(&v))
    }

    #[test]
    fn policy_schema_needs_out() {
        let mut v: Vec<&str> = SPAN4.to_vec();
        v.extend(["--policy-schema", "s.cedarschema"]);
        assert!(parse_args(base(&v)).unwrap_err().contains("--policy-schema needs --out"));
    }

    #[test]
    fn the_relaxed_path_is_out_plus_the_suffix() {
        assert_eq!(relaxed_path(std::path::Path::new("/tmp/acme.log")), PathBuf::from("/tmp/acme.log.replay.cedarschema"));
        assert_eq!(relaxed_path(std::path::Path::new("t.log")), PathBuf::from("t.log.replay.cedarschema"));
        let mut v: Vec<&str> = SPAN4.to_vec();
        v.extend(["--out", "t.log", "--policy-schema", "s"]);
        assert_eq!(parse_args(base(&v)).unwrap().policy_schema, Some(PathBuf::from("s")));
    }

    #[cfg(unix)]
    #[test]
    fn each_pair_of_the_four_paths_that_alias_is_refused() {
        // The paths: 0 policy schema, 1 out, 2 report, 3 the relaxed file (derived from out).
        for (i, j) in [(0, 1), (0, 2), (0, 3), (1, 2), (1, 3), (2, 3)] {
            let dir = tempfile::tempdir().unwrap();
            let real = dir.path().canonicalize().unwrap();
            let out = real.join("t.log");
            let p = [real.join("s.cedarschema"), out.clone(), real.join("r.txt"), relaxed_path(&out)];
            std::fs::write(&p[i], "x").unwrap();
            std::fs::hard_link(&p[i], &p[j]).unwrap();
            let err = four_args(&p[0], &p[1], &p[2]).unwrap_err();
            assert!(err.contains("different files"), "pair {i},{j}: {err}");
        }
        let mut v: Vec<&str> = SPAN4.to_vec();
        v.extend(["--policy-schema", "t.log", "--out", "t.log"]);
        assert!(parse_args(base(&v)).unwrap_err().contains("different files"));
        let mut v: Vec<&str> = SPAN4.to_vec();
        v.extend(["--out", "t.log", "--policy-schema", "r.txt", "--report", "r.txt"]);
        assert!(parse_args(base(&v)).unwrap_err().contains("different files"));
    }

    #[test]
    fn four_different_paths_are_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        assert!(four_args(&real.join("s.cedarschema"), &real.join("t.log"), &real.join("r.txt")).is_ok());
    }

    #[test]
    fn max_lag_units_and_other_flags() {
        let range = ["--since", "2026-01-01T00:00:00Z", "--until", "2026-01-02T00:00:00Z"];
        let mut flags: Vec<&str> = range.to_vec();
        flags.extend(["--max-lag", "90m", "--out", "t.log", "--report", "r.txt", "--creds", "c", "--ca", "ca", "--nats-url-file", "u"]);
        let a = parse_args(base(&flags)).unwrap();
        assert_eq!(a.query.max_lag, Duration::from_secs(5400));
        assert_eq!(a.out.as_deref(), Some(std::path::Path::new("t.log")));
        assert_eq!(a.report.as_deref(), Some(std::path::Path::new("r.txt")));
        assert!(a.creds.is_some() && a.ca.is_some() && a.nats_url_file.is_some());
        for bad in ["5", "5d", "m", "-1h", ""] {
            let mut v: Vec<&str> = range.to_vec();
            v.extend(["--max-lag", bad]);
            assert!(parse_args(base(&v)).is_err(), "{bad:?}");
        }
        assert!(parse_args(base(&["--since", "2026-01-01T00:00:00Z"])).is_err(), "--until is required");
        assert!(parse_args(vec!["--since".to_owned()]).unwrap_err().contains("missing value"));
    }

    #[test]
    fn a_principal_filter_is_canonical() {
        let upper = "prn:pgs:iam:::user/0190A100-0000-7000-8000-0000000000C3";
        let canonical = "prn:pgs:iam:::user/0190a100-0000-7000-8000-0000000000c3";
        let f = parse_filters(Some(upper), None).unwrap();
        assert_eq!(f.principal.as_deref(), Some(canonical));
        let mk = |principal: &str, seq: u64, id: u128| {
            let mut r = record(ORG, T0 + seq, 1, seq, id);
            r.principal_prn = principal.to_owned();
            exported(&r, 1)
        };
        let events = || vec![mk(canonical, 1, 1), mk("prn:pgs:iam:::user/0190a100-0000-7000-8000-0000000000c4", 2, 2), mk(canonical, 3, 3)];
        let mut with_upper = args_of(&[]).query;
        with_upper.principal = f.principal;
        let mut with_canonical = args_of(&[]).query;
        with_canonical.principal = parse_filters(Some(canonical), None).unwrap().principal;
        let a = export(&with_upper, events()).unwrap();
        let b = export(&with_canonical, events()).unwrap();
        assert_eq!(a.lines.len(), 2, "the filter keeps the two lines of the principal");
        assert_eq!(a.lines, b.lines);
        // The CLI flag takes the same path.
        assert_eq!(args_of(&["--principal", upper]).query.principal.as_deref(), Some(canonical));
    }

    #[test]
    fn an_api_key_filter_that_looks_like_a_secret_is_refused_without_its_value() {
        let secret = "pgs_sk_abc123_topsecretvalue";
        let err = parse_filters(None, Some(secret)).unwrap_err();
        assert!(err.contains("api_key") && !err.contains("topsecretvalue") && !err.contains(secret), "{err}");
        assert!(parse_filters(None, Some("abc123")).is_ok());
        // A leading space (a copy-paste) must not let the secret through (CodeRabbit, PR 565).
        let spaced = format!(" {secret}");
        let err = parse_filters(None, Some(&spaced)).unwrap_err();
        assert!(err.contains("api_key") && !err.contains("topsecretvalue"), "{err}");
        let mut argv: Vec<String> = ["--org", ORG].iter().chain(RANGE.iter()).map(ToString::to_string).collect();
        argv.extend(["--api-key".to_owned(), secret.to_owned()]);
        let err = parse_args(argv).unwrap_err();
        assert!(err.contains("--api-key") && !err.contains("topsecretvalue"), "{err}");
    }

    #[test]
    fn a_filter_over_512_bytes_or_empty_or_not_a_prn_is_refused_without_its_value() {
        let long = "k".repeat(513);
        assert!(parse_filters(None, Some(&long)).unwrap_err().contains("api_key"));
        assert!(parse_filters(None, Some(&"k".repeat(512))).is_ok());
        assert!(parse_filters(Some(""), None).unwrap_err().contains("principal"));
        assert!(parse_filters(None, Some("")).is_err());
        let err = parse_filters(Some("not a prn"), None).unwrap_err();
        assert!(err.contains("principal") && !err.contains("not a prn"), "{err}");
        let err = parse_filters(None, Some(&long)).unwrap_err();
        assert!(!err.contains(&long));
        // A principal over the limit is refused before it is parsed, and its value is not echoed.
        let big = format!("prn:pgs:iam:::user/{}", "a".repeat(600));
        assert!(!parse_filters(Some(&big), None).unwrap_err().contains(&big));
        // The CLI: a value that is not a PRN is a usage error (exit 1), and the text does not hold the value.
        let mut v = base(&["--since", "2026-01-01T00:00:00Z", "--until", "2026-01-02T00:00:00Z"]);
        v.extend(["--principal".to_owned(), "secret-value".to_owned()]);
        let err = parse_args(v).unwrap_err();
        assert!(err.contains("--principal") && !err.contains("secret-value"), "{err}");
    }

    #[test]
    fn parse_time_accepts_an_offset_and_refuses_none() {
        assert_eq!(parse_time("since", "2026-01-01T02:00:00+02:00").unwrap(), parse_time("since", "2026-01-01T00:00:00Z").unwrap());
        let err = parse_time("since", "2026-01-01T00:00:00").unwrap_err();
        assert!(err.contains("since") && !err.contains("2026-01-01T00"), "{err}");
    }

    #[test]
    fn the_route_caps_are_consistent_with_the_smallest_event() {
        let q = args_of(&[]).query;
        // The smallest valid event: every optional field empty.
        let mut small = record(ORG, T0 + 1, 1, 1, 4);
        small.request_id = None;
        small.scope_prn = String::new();
        small.ingress = String::new();
        small.model = String::new();
        small.principal_prn = String::new();
        small.tool.name = "a".into();
        small.tool.action_id = "a".into();
        let min_event = to_event(&small).encode_to_vec().len();
        assert_eq!(export(&q, vec![exported(&small, 1)]).unwrap().lines.len(), 1, "the smallest event is valid");
        assert_eq!(MIN_EVENT_BYTES, min_event, "MIN_EVENT_BYTES pins the smallest valid event");
        // `tests/export_budget.rs` measures the memory peak of these limits.
        const { assert!(MAX_ROUTE_MAX_EVENTS <= MAX_READ_BYTES / MIN_EVENT_BYTES) };
        assert_eq!(MAX_ROUTE_MAX_EVENTS, MAX_READ_BYTES / MIN_EVENT_BYTES / 1000 * 1000);
        const { assert!(DEFAULT_ROUTE_MAX_EVENTS <= MAX_ROUTE_MAX_EVENTS) };
    }

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn relax_schema_needs_both_flags() {
        assert_eq!(parse_relax_args(strs(&["--policy-schema", "s.json"])).unwrap_err(), "--out is required");
        assert_eq!(parse_relax_args(strs(&["--out", "o.cedarschema"])).unwrap_err(), "--policy-schema is required");
    }

    #[test]
    fn relax_schema_out_must_not_be_the_input() {
        let dir = tempfile::TempDir::new().unwrap();
        let input = dir.path().join("s.json");
        std::fs::write(&input, "x").unwrap();
        let p = input.to_str().unwrap();
        let err = parse_relax_args(strs(&["--policy-schema", p, "--out", p])).unwrap_err();
        assert_eq!(err, "--policy-schema and --out must be different files");
        #[cfg(unix)]
        {
            let link = dir.path().join("link.json");
            std::fs::hard_link(&input, &link).unwrap();
            let err = parse_relax_args(strs(&["--policy-schema", p, "--out", link.to_str().unwrap()])).unwrap_err();
            assert_eq!(err, "--policy-schema and --out must be different files");
        }
        let ok = parse_relax_args(strs(&["--policy-schema", p, "--out", dir.path().join("o").to_str().unwrap()])).unwrap();
        assert_eq!(ok.policy_schema, input);
    }

    #[test]
    fn relax_schema_never_echoes_a_value() {
        let err = parse_relax_args(strs(&["--x=secret"])).unwrap_err();
        assert_eq!(err, "unknown argument --x");
        assert!(!err.contains("secret"));
        let err = parse_relax_args(strs(&["secret"])).unwrap_err();
        assert!(err.contains("positional") && !err.contains("secret"), "{err}");
    }
}
