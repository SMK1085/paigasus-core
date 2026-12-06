// SPDX-License-Identifier: Apache-2.0
//! The vLLM and Ollama captures (SMA-762 spec § 5.4, § 5.5).
//!
//! Each capture in `tests/fixtures/openai/upstreams/` goes through the production `Interceptor`,
//! the production splitter and `Limits { on_failure, ..Limits::defaults() }`, once per
//! `on_failure` value, with a decider that allows all. A body goes through `parse_body`. The
//! computed facts must equal `manifest.json`. `UPDATE_UPSTREAMS=1` rewrites the computed fields of
//! the manifest and keeps every other field.

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use paigasus_gateway_core::{DecidedCall, Format, Limits, Metric, OnFailure, RuleHit, parse_body};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use support::driver::{Outcome, allow_all, block_second, drive};
use support::oracle::{ModelCall, arguments_match, as_model_call, check_i1, payloads, runners};

/// The most rule hits (and dropped-record indices) the interceptor keeps (`MAX_RULE_HITS`). A
/// capture that reaches it fails the test, because its list may be cut (ruling F2).
const MAX_RULE_HITS: usize = 256;

/// The scenarios that ask for a tool call.
const TOOL_SCENARIOS: [&str; 4] = ["single_call", "parallel_calls", "text_then_call", "n2"];

// ---- The manifest schema (spec § 5.4) ------------------------------------------------------------

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Manifest {
    servers: BTreeMap<String, Server>,
    captures: Vec<Entry>,
}

/// The provenance of one server. Task 5 recorded `launch_note`, `host` and `request_notes` in
/// addition to the fields of the brief.
#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Server {
    image: String,
    image_digest: String,
    server_version: String,
    model: String,
    model_revision: String,
    chat_template: String,
    tool_parser: String,
    reasoning_parser: String,
    thinking_switch: String,
    launch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    launch_note: Option<String>,
    host: String,
    request_notes: String,
    captured: String,
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
struct Entry {
    file: String,
    kind: Kind,
    sha256: String,
    http_status: u16,
    run: u32,
    verdict: Verdict,
    calls: Vec<String>,
    rules: Vec<Rule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    block: Option<Facts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    allow: Option<Facts>,
    /// `ok` or the name of the `Malformed` error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parse_body: Option<String>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Stream,
    Body,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Verdict {
    Accept,
    NotParsed,
    Reject,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum RuleDecision {
    Keep,
    Relaxed,
}

/// One rule hit. `decision`, `differential` and `reason` belong to the hit (ruling F1). The
/// checkpoint (Task 8) fills them; until then they are `null`.
#[derive(Serialize, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
struct Rule {
    record: usize,
    /// `RuleClass::as_str`: `malformed` or `deviation`.
    class: String,
    rule: String,
    #[serde(default)]
    decision: Option<RuleDecision>,
    #[serde(default)]
    differential: Option<Differential>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug, Clone)]
#[serde(deny_unknown_fields)]
struct Facts {
    stream_failure: bool,
    dropped_records: Vec<usize>,
    notices: Vec<String>,
    aborted: bool,
    payload_identical: bool,
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
struct Differential {
    client: String,
    effect: String,
}

// ---- Files ---------------------------------------------------------------------------------------

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/openai/upstreams")
}

fn manifest_path() -> PathBuf {
    root().join("manifest.json")
}

fn manifest() -> Manifest {
    let text = std::fs::read_to_string(manifest_path()).unwrap();
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("manifest.json does not parse: {e}"))
}

fn read(file: &str) -> Vec<u8> {
    std::fs::read(root().join(file)).unwrap_or_else(|e| panic!("{file}: {e}"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// The file name without its directory and its extension, for example `auto-think__n2__r2`.
fn stem(file: &str) -> &str {
    let name = file.rsplit('/').next().unwrap();
    name.rsplit_once('.').map_or(name, |(s, _)| s)
}

/// The scenario and the run number of a capture: the stem part after the first `__`, up to an
/// optional `__r<n>`.
fn scenario_and_run(file: &str) -> (&str, u32) {
    let (_, rest) = stem(file).split_once("__").unwrap_or_else(|| panic!("{file}: no `__` in the name"));
    match rest.rsplit_once("__r") {
        Some((scenario, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => (scenario, n.parse().unwrap()),
        _ => (rest, 1),
    }
}

/// Whether a file in the capture directory is not a capture (spec § 5.5).
fn ignored(name: &str) -> bool {
    name == "README.md" || name == "manifest.json" || name.ends_with(".request.json") || name.ends_with(".py")
}

/// Every file under `upstreams/` that is not ignored, relative to it, sorted.
fn files_on_disk() -> Vec<String> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let name = e.file_name().to_string_lossy().into_owned();
            let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if e.file_type().unwrap().is_dir() {
                walk(&e.path(), &path, out);
            } else if !ignored(&name) {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(&root(), "", &mut out);
    out.sort();
    out
}

// ---- Computing the facts of one capture ----------------------------------------------------------

/// The computed fields of one manifest entry.
#[derive(Debug, PartialEq)]
struct Computed {
    kind: Kind,
    sha256: String,
    verdict: Verdict,
    calls: Vec<String>,
    /// `(record, class, rule)` of each hit, in order.
    rules: Vec<(usize, String, String)>,
    block: Option<Facts>,
    allow: Option<Facts>,
    parse_body: Option<String>,
    /// The rules of the `allow` run, for the prefix check.
    allow_rules: Vec<(usize, String, String)>,
}

fn limits(on_failure: OnFailure) -> Limits {
    Limits { on_failure, ..Limits::defaults() }
}

/// One push of a stream capture under `on_failure`, with allow-all.
fn run_stream(file: &str, bytes: &[u8], on_failure: OnFailure) -> Outcome {
    let o = drive(Format::OpenAiChat, limits(on_failure), &[bytes], &allow_all);
    // These facts have no field in the manifest. If a capture shows one, the schema must grow
    // (spec § 5.4 lets the builder add a fact), so the test stops here.
    assert!(o.finished, "{file} ({on_failure:?}): the interceptor never ended");
    assert!(o.rules.len() < MAX_RULE_HITS, "{file} ({on_failure:?}): {} rule hits reach MAX_RULE_HITS", o.rules.len());
    assert!(o.dropped.len() < MAX_RULE_HITS, "{file} ({on_failure:?}): {} dropped records reach MAX_RULE_HITS", o.dropped.len());
    for m in &o.metrics {
        if let Metric::OnFailure(code) = m {
            assert_eq!(*code, "malformed", "{file} ({on_failure:?}): an on_failure path the manifest has no fact for: {:?}", o.metrics);
        }
    }
    o
}

fn triples(hits: &[RuleHit]) -> Vec<(usize, String, String)> {
    hits.iter().map(|h| (h.record, h.class.as_str().to_owned(), h.rule.to_owned())).collect()
}

/// The text inside each `was blocked (...)` notice of the output, in order.
fn notices(out: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(out);
    let mut v = Vec::new();
    let mut rest = &*text;
    while let Some(i) = rest.find("was blocked (") {
        rest = &rest[i + "was blocked (".len()..];
        let end = rest.find(')').unwrap_or(rest.len());
        v.push(rest[..end].to_owned());
        rest = &rest[end..];
    }
    v
}

fn facts(o: &Outcome, bytes: &[u8]) -> Facts {
    Facts {
        stream_failure: o.metrics.contains(&Metric::OnFailure("malformed")),
        dropped_records: o.dropped.clone(),
        notices: notices(&o.out),
        aborted: o.aborted,
        payload_identical: payloads(&o.out) == payloads(bytes),
    }
}

/// The fewest decided calls a scenario needs for `accept` (ruling T6-CALLS-2): 4 for
/// `parallel_calls`, 1 for `single_call` and `text_then_call` (in every configuration), 1 in
/// choice 0 for `n2`. The check catches calls that a tool parser left in the text. More calls
/// than asked are real calls that the gateway decides, so they pass.
fn min_calls(scenario: &str) -> usize {
    match scenario {
        "parallel_calls" => 4,
        "single_call" | "text_then_call" | "n2" => 1,
        s => panic!("{s} is not a tool scenario"),
    }
}

/// The verdict of a capture from its rules and the choice of each decided call (spec § 5.4,
/// ruling T6-CALLS-2). A rule makes a `reject`. With no rule: a tool scenario with no call is
/// `not_parsed`; a tool scenario with its minimum or more is `accept`; `text_only` with no call is
/// `accept`. Any other case (a partial fallback, or a call in `text_only`) has no verdict in the
/// manifest, because a `reject` needs a rule, so it fails the test here.
fn verdict(file: &str, rules_empty: bool, choices: &[u32]) -> Verdict {
    let (scenario, _) = scenario_and_run(file);
    if !rules_empty {
        return Verdict::Reject;
    }
    if !TOOL_SCENARIOS.contains(&scenario) {
        assert!(
            choices.is_empty(),
            "{file}: no rule fired, and `{scenario}` decided {} calls where it asks for none; the manifest has no verdict for this",
            choices.len()
        );
        return Verdict::Accept;
    }
    if choices.is_empty() {
        return Verdict::NotParsed;
    }
    let counted = if scenario == "n2" { choices.iter().filter(|c| **c == 0).count() } else { choices.len() };
    let min = min_calls(scenario);
    assert!(
        counted >= min,
        "{file}: no rule fired, and {counted} calls were decided where `{scenario}` asks for at least {min}: a partial fallback to text, which the manifest has no verdict for (ruling T6-CALLS-2)"
    );
    Verdict::Accept
}

fn compute(file: &str, bytes: &[u8]) -> Computed {
    let sha256 = sha256_hex(bytes);
    if file.ends_with(".sse") {
        let block = run_stream(file, bytes, OnFailure::Block);
        let allow = run_stream(file, bytes, OnFailure::Allow);
        let calls: Vec<String> = block.decided.iter().map(|(c, _)| c.name.clone()).collect();
        let choices: Vec<u32> = block.decided.iter().map(|(c, _)| c.choice).collect();
        let rules = triples(&block.rules);
        Computed {
            kind: Kind::Stream,
            sha256,
            verdict: verdict(file, rules.is_empty(), &choices),
            calls,
            rules,
            block: Some(facts(&block, bytes)),
            allow: Some(facts(&allow, bytes)),
            parse_body: None,
            allow_rules: triples(&allow.rules),
        }
    } else if file.ends_with(".json") {
        let (parse_body, calls, choices, rules) = match parse_body(Format::OpenAiChat, bytes, Limits::defaults().max_held_bytes) {
            Ok(b) => (
                "ok".to_owned(),
                b.calls.iter().map(|c| c.name.clone()).collect::<Vec<_>>(),
                b.calls.iter().map(|c| c.choice).collect::<Vec<_>>(),
                Vec::new(),
            ),
            Err(e) => (e.0.to_owned(), Vec::new(), Vec::new(), vec![(0, "malformed".to_owned(), e.0.to_owned())]),
        };
        Computed {
            kind: Kind::Body,
            sha256,
            verdict: verdict(file, rules.is_empty(), &choices),
            calls,
            rules,
            block: None,
            allow: None,
            parse_body: Some(parse_body),
            allow_rules: Vec::new(),
        }
    } else {
        panic!("{file}: a capture is `.sse` or `.json`");
    }
}

/// The computed fields that an entry holds, in the same form as [`Computed`].
fn recorded(e: &Entry) -> Computed {
    Computed {
        kind: e.kind,
        sha256: e.sha256.clone(),
        verdict: e.verdict,
        calls: e.calls.clone(),
        rules: e.rules.iter().map(|r| (r.record, r.class.clone(), r.rule.clone())).collect(),
        block: e.block.clone(),
        allow: e.allow.clone(),
        parse_body: e.parse_body.clone(),
        allow_rules: Vec::new(),
    }
}

// ---- UPDATE_UPSTREAMS=1 --------------------------------------------------------------------------

/// Rewrite the computed fields of `manifest.json` (ruling F9). The manifest is read as a `Value`,
/// so the stubs of Task 5 parse. `servers`, `file`, `http_status` and `run` stay as they are.
/// `kind` and `sha256` are checked against the file and never written. A
/// rule keeps its `decision`, `differential` and `reason` when the hit at the same index has the
/// same record, class and rule; otherwise they are `null`.
fn update_manifest() {
    let text = std::fs::read_to_string(manifest_path()).unwrap();
    let mut doc: Value = serde_json::from_str(&text).unwrap();
    let captures = doc["captures"].as_array_mut().expect("`captures` is an array");
    for c in captures {
        let obj = c.as_object_mut().expect("a capture is an object");
        let file = obj["file"].as_str().expect("`file` is a string").to_owned();
        let got = compute(&file, &read(&file));
        let old_rules: Vec<Value> = obj.get("rules").and_then(Value::as_array).cloned().unwrap_or_default();
        let rules: Vec<Value> = got
            .rules
            .iter()
            .enumerate()
            .map(|(i, (record, class, rule))| {
                let same = old_rules.get(i).filter(|o| o["record"] == json!(record) && o["class"] == json!(class) && o["rule"] == json!(rule));
                let keep = |k: &str| same.and_then(|o| o.get(k)).cloned().unwrap_or(Value::Null);
                json!({
                    "record": record,
                    "class": class,
                    "rule": rule,
                    "decision": keep("decision"),
                    "differential": keep("differential"),
                    "reason": keep("reason"),
                })
            })
            .collect();
        // `kind` and `sha256` are recorded facts (`shape.py --select`), never computed ones. A
        // difference means that the capture changed after the recording (anti-goal).
        assert_eq!(obj.get("kind"), Some(&serde_json::to_value(got.kind).unwrap()), "{file}: the recorded kind differs from the file");
        assert_eq!(obj.get("sha256"), Some(&json!(got.sha256)), "{file}: capture changed since recording; restore it");
        obj.insert("verdict".into(), serde_json::to_value(got.verdict).unwrap());
        obj.insert("calls".into(), json!(got.calls));
        obj.insert("rules".into(), Value::Array(rules));
        set(obj, "block", got.block.as_ref().map(|f| serde_json::to_value(f).unwrap()));
        set(obj, "allow", got.allow.as_ref().map(|f| serde_json::to_value(f).unwrap()));
        set(obj, "parse_body", got.parse_body.map(Value::String));
    }
    std::fs::write(manifest_path(), serde_json::to_string_pretty(&doc).unwrap() + "\n").unwrap();
}

fn set(obj: &mut Map<String, Value>, key: &str, v: Option<Value>) {
    match v {
        Some(v) => {
            obj.insert(key.into(), v);
        }
        None => {
            obj.shift_remove(key);
        }
    }
}

// ---- The tests -----------------------------------------------------------------------------------

/// Every capture matches its sha256 (anti-goal: no capture changes after the recording).
#[test]
fn upstream_captures_match_their_sha256() {
    let m = manifest();
    assert!(!m.captures.is_empty(), "the manifest holds no capture");
    for e in &m.captures {
        assert_eq!(sha256_hex(&read(&e.file)), e.sha256, "{}: the capture changed", e.file);
    }
}

/// Each `.sse` or `.json` capture under `vllm/` and `ollama/` has exactly one entry, and each entry
/// has a file. Ignored: README.md, manifest.json, *.request.json, *.py.
#[test]
fn every_upstream_capture_has_one_manifest_entry() {
    let m = manifest();
    let disk = files_on_disk();
    assert!(!disk.is_empty(), "no capture on disk");
    for f in &disk {
        assert!(f.ends_with(".sse") || f.ends_with(".json"), "{f}: a file that is neither a capture nor ignored");
        let server = f.split_once('/').map(|(s, _)| s).unwrap_or_else(|| panic!("{f}: a capture outside a server directory"));
        assert!(m.servers.contains_key(server), "{f}: no server `{server}` in the manifest");
        let n = m.captures.iter().filter(|e| &e.file == f).count();
        assert_eq!(n, 1, "{f}: {n} manifest entries");
    }
    for e in &m.captures {
        assert!(disk.contains(&e.file), "{}: the entry has no file", e.file);
    }
    assert_eq!(disk.len(), m.captures.len());
}

/// The rules of spec § 5.4 between the fields of one entry, with ruling F1: `decision`,
/// `differential` and `reason` belong to each rule. They could be `null` until the checkpoint.
/// The checkpoint is past (2026-12-05), so every rule of a `reject` entry has a decision.
#[test]
fn the_manifest_is_consistent() {
    let m = manifest();
    assert!(!m.captures.is_empty());
    for e in &m.captures {
        let f = &e.file;
        assert_eq!(e.http_status, 200, "{f}");
        assert!(
            e.sha256.len() == 64 && e.sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "{f}: sha256 {}",
            e.sha256
        );
        assert!(root().join(format!("{f}.request.json")).is_file(), "{f}: no request file");
        let server = f.split_once('/').map(|(s, _)| s).unwrap_or("");
        assert!(m.servers.contains_key(server), "{f}: no server `{server}`");
        assert_eq!(e.run, scenario_and_run(f).1, "{f}: the run does not match the name");
        match e.kind {
            Kind::Stream => {
                assert!(f.ends_with(".sse"), "{f}: a stream entry for a non-`.sse` file");
                assert!(
                    e.block.is_some() && e.allow.is_some() && e.parse_body.is_none(),
                    "{f}: a stream has `block` and `allow`, no `parse_body`"
                );
            }
            Kind::Body => {
                assert!(f.ends_with(".json"), "{f}: a body entry for a non-`.json` file");
                assert!(e.parse_body.is_some() && e.block.is_none() && e.allow.is_none(), "{f}: a body has `parse_body`, no `block` or `allow`");
                let ok = e.parse_body.as_deref() == Some("ok");
                assert_eq!(ok, e.rules.is_empty(), "{f}: `parse_body` and `rules` disagree");
                for r in &e.rules {
                    assert!(r.record == 0 && r.class == "malformed", "{f}: a body rule is record 0, class malformed: {r:?}");
                }
            }
        }
        for r in &e.rules {
            assert!(r.class == "malformed" || r.class == "deviation", "{f}: class {}", r.class);
            assert!(!r.rule.is_empty(), "{f}: a rule with no name");
            if e.verdict == Verdict::Reject {
                assert!(r.decision.is_some(), "{f}: rule {} of a reject has no decision", r.rule);
            }
            if r.decision.is_some() {
                assert!(r.differential.is_some(), "{f}: rule {} has a decision and no differential", r.rule);
                assert!(r.reason.as_deref().is_some_and(|s| !s.trim().is_empty()), "{f}: rule {} has a decision and no reason", r.rule);
            }
            if r.decision == Some(RuleDecision::Relaxed) {
                // Anti-goal: a body rule is never relaxed.
                assert_eq!(e.kind, Kind::Stream, "{f}: rule {} is relaxed on a body", r.rule);
            }
        }
        match e.verdict {
            Verdict::Reject => assert!(!e.rules.is_empty(), "{f}: a reject with no rule"),
            Verdict::NotParsed => assert!(e.rules.is_empty() && e.calls.is_empty(), "{f}: not_parsed with rules or calls"),
            Verdict::Accept => {
                assert!(e.rules.is_empty(), "{f}: accept with rules");
                // A tool parser that fell back to text leaves the call in the text (ruling T6-CALLS).
                let bytes = read(f);
                assert!(!bytes.windows(b"<tool_call>".len()).any(|w| w == b"<tool_call>"), "{f}: an accepted capture holds `<tool_call>` text");
            }
        }
    }
}

/// Every computed field equals the manifest. `UPDATE_UPSTREAMS=1` first rewrites the computed
/// fields and keeps `servers`, `http_status`, `run`, and each rule's `decision`, `differential`
/// and `reason`.
#[test]
fn the_manifest_is_current() {
    if std::env::var("UPDATE_UPSTREAMS").as_deref() == Ok("1") {
        update_manifest();
    }
    let m = manifest();
    assert!(!m.captures.is_empty());
    let mut stale = Vec::new();
    for e in &m.captures {
        let got = compute(&e.file, &read(&e.file));
        assert!(
            got.rules.starts_with(&got.allow_rules),
            "{}: the allow rules {:?} are not a prefix of the block rules {:?}",
            e.file,
            got.allow_rules,
            got.rules
        );
        let want = recorded(e);
        let got = Computed { allow_rules: Vec::new(), ..got };
        if got != want {
            stale.push(format!("{}:\n  manifest {want:?}\n  computed {got:?}", e.file));
        }
    }
    assert!(stale.is_empty(), "{} stale entries (run with UPDATE_UPSTREAMS=1):\n{}", stale.len(), stale.join("\n"));
}

/// Whether a client read exactly the `want` calls, in order: the same kind and name, and
/// arguments that match by the oracle's rule ([`arguments_match`]: LangChain reports the parsed
/// arguments as compact JSON).
fn same_calls(got: &[ModelCall], want: &[ModelCall]) -> bool {
    got.len() == want.len() && got.iter().zip(want).all(|(g, w)| g.kind == w.kind && g.name == w.name && arguments_match(g, w))
}

/// For each accepted stream: no RecordDropped or OnFailure metric, payload-identical in both modes,
/// and each of the three OpenAI client models reads the decided calls (kind, name, arguments) with
/// no error.
#[test]
fn accepted_upstream_streams_pass_unchanged() {
    let m = manifest();
    let mut n = 0;
    for e in m.captures.iter().filter(|e| e.kind == Kind::Stream && e.verdict == Verdict::Accept) {
        n += 1;
        let bytes = read(&e.file);
        for on_failure in [OnFailure::Block, OnFailure::Allow] {
            let ctx = format!("{} ({on_failure:?})", e.file);
            let o = run_stream(&e.file, &bytes, on_failure);
            assert!(!o.core_failed(), "{ctx}: {:?}", o.metrics);
            assert!(!o.aborted, "{ctx}: aborted");
            assert_eq!(payloads(&o.out), payloads(&bytes), "{ctx}: not payload-identical");
            let want: Vec<ModelCall> = o.decided.iter().map(|(c, _)| as_model_call(c)).collect();
            for (model, run) in runners(Format::OpenAiChat) {
                let r = run(&o.out);
                assert!(r.error.is_none(), "{ctx}: {model} raised: {:?}", r.error);
                assert!(same_calls(&r.calls, &want), "{ctx}: {model} read\n{:?}\nnot\n{want:?}", r.calls);
            }
        }
    }
    assert!(n > 0, "no accepted stream capture");
}

/// For each `parallel_calls` capture (every server and configuration, stream and body, ruling F3)
/// and each other accepted stream with a call at position 1, under `block_second`: the call at
/// position 1 reaches no client, every other decided call reaches each client, and the output
/// holds a `(policy)` notice. A body that `parse_body` refuses never reaches a client under
/// `block` (the gateway answers 502), so it has nothing to check but its `reject`.
#[test]
fn a_position_block_hides_only_the_second_call() {
    let m = manifest();
    let (mut streams, mut bodies) = (0, 0);
    for e in &m.captures {
        let parallel = scenario_and_run(&e.file).0 == "parallel_calls";
        let bytes = read(&e.file);
        match e.kind {
            Kind::Stream => {
                let o = drive(Format::OpenAiChat, limits(OnFailure::Block), &[&bytes], &block_second);
                let second = o.decided.iter().any(|(c, _)| c.position == 1);
                if !(parallel || (e.verdict == Verdict::Accept && second)) {
                    continue;
                }
                streams += 1;
                let ctx = format!("{} (block_second)", e.file);
                assert!(o.finished, "{ctx}: never ended");
                assert!(second, "{ctx}: no call at position 1 was decided: {:?}", o.decided);
                let want: Vec<ModelCall> = o.decided.iter().filter(|(c, _)| c.position != 1).map(|(c, _)| as_model_call(c)).collect();
                for (model, run) in runners(Format::OpenAiChat) {
                    let r = run(&o.out);
                    assert!(r.error.is_none(), "{ctx}: {model} raised: {:?}", r.error);
                    assert!(same_calls(&r.calls, &want), "{ctx}: {model} read\n{:?}\nnot\n{want:?}", r.calls);
                }
                assert!(notices(&o.out).iter().any(|n| n == "policy"), "{ctx}: no (policy) notice");
            }
            Kind::Body => {
                if !parallel {
                    continue;
                }
                bodies += 1;
                let ctx = format!("{} (block_second)", e.file);
                let Ok(b) = parse_body(Format::OpenAiChat, &bytes, Limits::defaults().max_held_bytes) else {
                    assert_eq!(e.verdict, Verdict::Reject, "{ctx}: parse_body fails, so the entry is a reject");
                    continue;
                };
                assert!(b.calls.iter().any(|c| c.position == 1), "{ctx}: no call at position 1: {:?}", b.calls);
                let want: Vec<(String, String)> = b.calls.iter().filter(|c| c.position != 1).map(|c| (c.name.clone(), c.arguments.clone())).collect();
                let decided: Vec<DecidedCall> = b.calls.iter().map(block_second).map(DecidedCall::from).collect();
                let out = b.apply(&decided).unwrap_or_else(|| panic!("{ctx}: nothing was rewritten"));
                let again = parse_body(Format::OpenAiChat, &out, Limits::defaults().max_held_bytes).unwrap_or_else(|e| panic!("{ctx}: the rewritten body does not parse: {}", e.0));
                let got: Vec<(String, String)> = again.calls.iter().map(|c| (c.name.clone(), c.arguments.clone())).collect();
                assert_eq!(got, want, "{ctx}");
                assert!(notices(&out).iter().any(|n| n == "policy"), "{ctx}: no (policy) notice");
            }
        }
    }
    assert!(streams > 0 && bodies > 0, "position test ran on {streams} streams and {bodies} bodies");
}

/// The most split points per file above 12 KiB (ruling T6-SPLIT).
const MAX_SPLIT_POINTS: usize = 6000;

/// The split points of an upstream capture (ruling T6-SPLIT). A file up to 12 KiB gets every
/// point. A larger one gets every point within 4 bytes of a record boundary, within 48 bytes of
/// either end, and every 97th point. Over [`MAX_SPLIT_POINTS`], the points near the ends stay and
/// the others are sampled at equal intervals. A thinking capture has one record per token, so the
/// shared `split_points` (48 bytes around each boundary) gives almost every point, and the cost of
/// all points grows with the square of the size.
fn upstream_split_points(bytes: &[u8]) -> Vec<usize> {
    let n = bytes.len();
    if n <= 12 * 1024 {
        return (0..=n).collect();
    }
    let ends: std::collections::BTreeSet<usize> = (0..=48).chain(n.saturating_sub(48)..=n).collect();
    let mut rest = std::collections::BTreeSet::new();
    for (i, w) in bytes.windows(2).enumerate() {
        if w == b"\n\n" {
            let c = i + 2;
            rest.extend(c.saturating_sub(4)..=(c + 4).min(n));
        }
    }
    rest.extend((0..=n).step_by(97));
    let rest: Vec<usize> = rest.difference(&ends).copied().collect();
    let room = MAX_SPLIT_POINTS - ends.len();
    let mut at: std::collections::BTreeSet<usize> = if rest.len() > room {
        (0..room).map(|k| rest[k * rest.len() / room]).collect()
    } else {
        rest.into_iter().collect()
    };
    at.extend(ends);
    at.into_iter().collect()
}

/// The `(decision, basis)` of each decision metric, in order.
fn bases(o: &Outcome) -> Vec<(&'static str, &'static str)> {
    o.metrics
        .iter()
        .filter_map(|m| match m {
            Metric::Decision { decision, basis } => Some((*decision, *basis)),
            _ => None,
        })
        .collect()
}

/// For each stream capture and each point of [`upstream_split_points`], under
/// `on_failure = block` and allow-all: the rules and the dropped records equal the one-push run,
/// and the output equals the one-push output. One thread per file.
///
/// The one exception is measured, not assumed (SMA-762 Task 6, ruling T6-C1). The driver answers
/// each `Decide` after each push, so a split also moves the time of a decision. In an `n2` capture,
/// a split after the record that completes the hold of choice 0 lets the decider allow that hold
/// before the `multi_choice_tool_calls` records of choice 1 fail the stream. In the one-push run
/// the failure comes first and blocks the hold. Such an output may differ, but only in a `reject`
/// `n2` capture, only when the decisions differ from the one-push run (the decided calls or the
/// decision bases), only when the split run decided by the decider before its `OnFailure`, and
/// I1 must hold on it: each call a client reads is a decided, allowed call. A different output
/// with the same decisions fails.
#[test]
fn every_split_point_gives_the_same_upstream_output() {
    let m = manifest();
    let streams: Vec<(String, Verdict, Vec<u8>)> = m.captures.iter().filter(|e| e.kind == Kind::Stream).map(|e| (e.file.clone(), e.verdict, read(&e.file))).collect();
    assert!(!streams.is_empty(), "no stream capture");
    let moved_by_file = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for (file, verdict, bytes) in &streams {
            let moved_by_file = &moved_by_file;
            scope.spawn(move || {
                let whole = drive(Format::OpenAiChat, limits(OnFailure::Block), &[bytes], &allow_all);
                let points = upstream_split_points(bytes);
                assert!(!points.is_empty());
                let mut moved = 0usize;
                for i in points {
                    let o = drive(Format::OpenAiChat, limits(OnFailure::Block), &[&bytes[..i], &bytes[i..]], &allow_all);
                    let ctx = format!("{file} split at {i}");
                    assert!(o.finished, "{ctx}: never ended");
                    assert_eq!(o.rules, whole.rules, "{ctx}: the rules differ from the one-push rules");
                    assert_eq!(o.dropped, whole.dropped, "{ctx}: the dropped records differ");
                    if o.out == whole.out {
                        continue;
                    }
                    let differ = "the output differs from the one-push output";
                    assert!(*verdict == Verdict::Reject && scenario_and_run(file).0 == "n2", "{ctx}: {differ}");
                    assert!(o.decided != whole.decided || bases(&o) != bases(&whole), "{ctx}: {differ}, with the same decisions");
                    let at = |p: &dyn Fn(&Metric) -> bool| o.metrics.iter().position(p);
                    let decider = at(&|m| matches!(m, Metric::Decision { basis: "decider", .. }));
                    let failure = at(&|m| matches!(m, Metric::OnFailure(_)));
                    assert!(
                        matches!((decider, failure), (Some(d), Some(f)) if d < f),
                        "{ctx}: {differ}, and no decider decision came before the stream failure: {:?}",
                        o.metrics
                    );
                    check_i1(Format::OpenAiChat, bytes, &o.out, &o.decided, o.core_failed()).unwrap_or_else(|e| panic!("{ctx}: {e}"));
                    moved += 1;
                }
                if moved > 0 {
                    moved_by_file.lock().unwrap().push((file.clone(), moved));
                }
            });
        }
    });
    // Printed for the task report (nextest shows it with `--no-capture`).
    for (file, n) in moved_by_file.into_inner().unwrap() {
        eprintln!("{file}: {n} split points moved a decision before the stream failure");
    }
}

#[test]
fn the_upstream_split_points_are_bounded() {
    let small = vec![b'a'; 12 * 1024];
    assert_eq!(upstream_split_points(&small).len(), small.len() + 1);
    let mut big = Vec::new();
    while big.len() < 90_000 {
        big.extend_from_slice(b"data: {\"x\":1}\n\n");
    }
    let p = upstream_split_points(&big);
    assert!(p.len() <= MAX_SPLIT_POINTS, "{}", p.len());
    assert!(p.windows(2).all(|w| w[0] < w[1]));
    for e in (0..=48).chain(big.len() - 48..=big.len()) {
        assert!(p.contains(&e), "the end point {e} is missing");
    }
}
