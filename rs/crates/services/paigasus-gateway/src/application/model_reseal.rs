// SPDX-License-Identifier: Apache-2.0

//! The pure part of `paigasus-gateway model-credentials reseal` (SMA-994 § 5.5, SMA-1045 § 8.1): the
//! arguments, the run loop, the summary and the exit codes. It reads no stream and no configuration.
//!
//! Three stores hold secrets that are sealed to the key of the gateway: IAM has the model
//! credentials and the usage export targets (SMA-1178), and the agent host has the credentials of
//! the external agents. Each store is behind the port [`ResealStore`], and the loop [`reseal`] runs
//! one time for each store. [`combined`] makes one exit code from the three results.
//!
//! The operator removes the old private key when the command exits with 0. So [`Exit::Done`] needs
//! a last list of the store that is empty. In a dry run, exit 0 comes from the first and only list.
//! The clear credential stays in the `Zeroizing` buffer that the open returns. It is dropped before
//! the call that writes.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Write;
use std::path::PathBuf;

use async_trait::async_trait;
use paigasus_iam_core::model_registry::ModelProvider;
use paigasus_model_seal::{
    AgentCredentialAad, CredentialAad, KeyId, KeyRing, OpenError, RecipientPublicKey, ScopeRef, SealError, UsageExportAad, blob_key_id, open_agent_credential, open_usage_export,
    seal_agent_credential, seal_usage_export,
};
use uuid::Uuid;
use zeroize::Zeroizing;

/// The usage text.
pub const USAGE: &str = "usage: paigasus-gateway model-credentials reseal --to-key-id <16 hex> --iam-credential-file <path|-> (--agent-host-credential-file <path|-> | --no-agent-host) [--dry-run]";

/// The exit codes of the command (SMA-994 § 5.5, SMA-1045 § 8.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// The last list of each store of IAM was empty. The last list of the agent host was empty too,
    /// or the operator said that no agent host exists.
    Done = 0,
    /// Bad arguments or settings, or the ring does not have the target key.
    BadArgs = 1,
    /// The run over a store stopped early, or nobody checked the agent host.
    Stopped = 2,
    /// The run ended and credentials remain in a store.
    Remain = 3,
}

impl Exit {
    /// The process exit code.
    #[must_use]
    pub fn code(self) -> u8 {
        self as u8
    }
}

/// The end of the run over one store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreExit {
    /// The last list of the store was empty.
    Done,
    /// The run stopped early.
    Stopped,
    /// The run ended and credentials remain.
    Remain,
}

/// What the command knows about the credentials of the external agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentPart {
    /// The result of the run over the agent host.
    Ran(StoreExit),
    /// The operator said that no agent host exists.
    NoAgentHost,
    /// Nobody checked them.
    NotChecked,
}

/// The exit code of the command. It is [`Exit::Done`] only when no store can still need the old key.
/// The three parts have the same priorities. The first rule that is true for one part or more gives
/// the code:
///
/// 1. A run stopped early, or nobody checked the agent host: [`Exit::Stopped`].
/// 2. Credentials remain: [`Exit::Remain`].
#[must_use]
pub fn combined(model: StoreExit, usage_exports: StoreExit, agents: AgentPart) -> Exit {
    let iam = [model, usage_exports];
    let agent = match agents {
        AgentPart::Ran(exit) => exit,
        AgentPart::NoAgentHost => StoreExit::Done,
        AgentPart::NotChecked => StoreExit::Stopped,
    };
    if iam.contains(&StoreExit::Stopped) || agent == StoreExit::Stopped {
        Exit::Stopped
    } else if iam.contains(&StoreExit::Remain) || agent == StoreExit::Remain {
        Exit::Remain
    } else {
        Exit::Done
    }
}

/// Where the service token of the operator comes from. The token is never an argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenSource {
    File(PathBuf),
    Stdin,
}

/// The arguments about the agent host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentArgs {
    /// `--agent-host-credential-file`
    Token(TokenSource),
    /// `--no-agent-host`
    NoAgentHost,
    NotGiven,
}

/// The arguments of `model-credentials reseal`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResealArgs {
    /// The id of the new key.
    pub to: KeyId,
    /// The token for IAM.
    pub token: TokenSource,
    pub agents: AgentArgs,
    pub dry_run: bool,
}

/// Read the arguments after `model-credentials reseal`.
///
/// # Errors
///
/// A text for the operator when an argument is unknown, missing, bad or given two times. The exit
/// code is 1. The text never holds a value or an unknown name: it can be a token.
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<ResealArgs, String> {
    let (mut to, mut token, mut agent_token) = (None, None, None);
    let (mut no_agent_host, mut dry_run) = (false, false);
    let source = |v: String| if v == "-" { TokenSource::Stdin } else { TokenSource::File(PathBuf::from(v)) };
    let twice = |flag: &str| format!("{flag} is given two times");
    let mut it = args.into_iter();
    while let Some(flag) = it.next() {
        // A flag is not a value: a run that reads `--dry-run` as a file name writes to IAM.
        let mut value = || it.next().filter(|v| !v.is_empty() && !v.starts_with("--")).ok_or_else(|| format!("missing value for {flag}"));
        match flag.as_str() {
            "--to-key-id" => {
                let id = KeyId::from_hex(&value()?).ok_or("--to-key-id must be 16 hex characters")?;
                if to.replace(id).is_some() {
                    return Err(twice(&flag));
                }
            }
            "--iam-credential-file" => {
                if token.replace(source(value()?)).is_some() {
                    return Err(twice(&flag));
                }
            }
            "--agent-host-credential-file" => {
                if agent_token.replace(source(value()?)).is_some() {
                    return Err(twice(&flag));
                }
            }
            "--no-agent-host" => {
                if std::mem::replace(&mut no_agent_host, true) {
                    return Err(twice(&flag));
                }
            }
            "--dry-run" => {
                if std::mem::replace(&mut dry_run, true) {
                    return Err(twice(&flag));
                }
            }
            other if other.starts_with("--") => return Err("unknown argument (its name is not shown)".to_owned()),
            _ => return Err("unexpected positional argument (the value is not shown)".to_owned()),
        }
    }
    let agents = match (agent_token, no_agent_host) {
        (Some(_), true) => return Err("--no-agent-host and --agent-host-credential-file contradict each other".to_owned()),
        (Some(source), false) => AgentArgs::Token(source),
        (None, true) => AgentArgs::NoAgentHost,
        (None, false) => AgentArgs::NotGiven,
    };
    Ok(ResealArgs {
        to: to.ok_or("--to-key-id is required")?,
        token: token.ok_or("--iam-credential-file is required")?,
        agents,
        dry_run,
    })
}

/// The two tokens in `input`, first the one for IAM and then the one for the agent host. `input` is
/// the text of stdin when both credential files are `-`: one line `iam <token>` and one line
/// `agent-host <token>`, in any order. The labels prevent that a token goes to the wrong service.
/// The caller keeps `input` in a `Zeroizing` buffer.
///
/// # Errors
///
/// One text for each other input. The exit code is 1. The text never holds a part of `input`.
pub fn split_stdin_tokens(input: &str) -> Result<(Zeroizing<String>, Zeroizing<String>), String> {
    let bad = || "with both credential files -, stdin must hold two lines: \"iam <token>\" and \"agent-host <token>\"".to_owned();
    let (mut iam, mut agents) = (None, None);
    // `lines` accepts a last newline and `\r\n`. A third line has a label that is not free.
    for line in input.lines() {
        let (label, token) = line.split_once(' ').ok_or_else(bad)?;
        let slot = match label {
            "iam" => &mut iam,
            "agent-host" => &mut agents,
            _ => return Err(bad()),
        };
        if token.is_empty() || token.contains(|c: char| c.is_whitespace() || c.is_control()) || slot.is_some() {
            return Err(bad());
        }
        *slot = Some(Zeroizing::new(token.to_owned()));
    }
    iam.zip(agents).ok_or_else(bad)
}

/// The words of a store in the messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreText {
    /// The name of the service in a sentence.
    pub service: &'static str,
    /// The start of the output block of the store, without the colon.
    pub heading: &'static str,
}

/// The words of IAM.
pub const MODEL_STORE: StoreText = StoreText {
    service: "IAM",
    heading: "model credentials",
};

/// The words of the usage export targets of IAM.
pub const USAGE_EXPORT_STORE: StoreText = StoreText {
    service: "IAM",
    heading: "usage export targets",
};

/// The words of the agent host.
pub const AGENT_STORE: StoreText = StoreText {
    service: "the agent host",
    heading: "external agent credentials",
};

/// One credential of a store that is sealed to another key than the key of the store.
pub trait ResealRow: Send + Sync {
    /// For a message, for example "the model credential <id> of <PRN>". Escaped.
    fn name(&self) -> String;
    fn blob(&self) -> &[u8];
    fn generation(&self) -> i64;
    /// Open the stored blob with its own generation.
    ///
    /// # Errors
    ///
    /// The reason why the blob did not open. It holds no data.
    fn open(&self, ring: &KeyRing) -> Result<Zeroizing<String>, OpenError> {
        self.open_as(ring, self.generation(), self.blob())
    }
    /// Open `blob` with `generation`: the check of the own result.
    ///
    /// # Errors
    ///
    /// The reason why the blob did not open. It holds no data.
    fn open_as(&self, ring: &KeyRing, generation: i64, blob: &[u8]) -> Result<Zeroizing<String>, OpenError>;
    /// Seal `secret` to `target` for this row, with `generation`.
    ///
    /// # Errors
    ///
    /// The seal failed. The error holds no data.
    fn seal(&self, target: &RecipientPublicKey, generation: i64, secret: &str) -> Result<Vec<u8>, SealError>;
}

/// A model credential that is sealed to another key than the key of IAM.
pub struct Candidate {
    pub scope_prn: String,
    pub org: Uuid,
    pub scope: ScopeRef,
    pub credential_id: Uuid,
    pub provider: ModelProvider,
    pub base_url: Option<String>,
    pub generation: i64,
    pub blob: Vec<u8>,
}

/// Hides the blob and the base URL.
impl fmt::Debug for Candidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Candidate")
            .field("scope_prn", &self.scope_prn)
            .field("credential_id", &self.credential_id)
            .field("provider", &self.provider)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl Candidate {
    fn aad(&self, generation: i64) -> CredentialAad<'_> {
        CredentialAad {
            org: self.org,
            scope: self.scope,
            credential_id: self.credential_id,
            generation,
            provider: self.provider.as_str(),
            base_url: self.base_url.as_deref(),
        }
    }
}

impl ResealRow for Candidate {
    fn name(&self) -> String {
        model_row_name(&self.credential_id.to_string(), &self.scope_prn)
    }

    fn blob(&self) -> &[u8] {
        &self.blob
    }

    fn generation(&self) -> i64 {
        self.generation
    }

    fn open_as(&self, ring: &KeyRing, generation: i64, blob: &[u8]) -> Result<Zeroizing<String>, OpenError> {
        paigasus_model_seal::open(ring, &self.aad(generation), blob)
    }

    fn seal(&self, target: &RecipientPublicKey, generation: i64, secret: &str) -> Result<Vec<u8>, SealError> {
        paigasus_model_seal::seal(target, &self.aad(generation), secret)
    }
}

/// The name of a model credential in a message. The two texts can come from IAM as they are.
#[must_use]
pub fn model_row_name(credential_id: &str, scope_prn: &str) -> String {
    format!("the model credential {} of {}", credential_id.escape_debug(), scope_prn.escape_debug())
}

/// The credential of an external agent that is sealed to another key than the key of the agent host.
pub struct AgentCandidate {
    pub agent_prn: String,
    pub org: Uuid,
    pub agent_id: Uuid,
    /// As received: the blob is bound to this text.
    pub url: String,
    pub generation: i64,
    pub blob: Vec<u8>,
}

/// Hides the blob and the URL.
impl fmt::Debug for AgentCandidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentCandidate")
            .field("agent_prn", &self.agent_prn)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl AgentCandidate {
    fn aad(&self, generation: i64) -> AgentCredentialAad<'_> {
        AgentCredentialAad {
            org: self.org,
            agent_id: self.agent_id,
            generation,
            url: &self.url,
        }
    }
}

impl ResealRow for AgentCandidate {
    fn name(&self) -> String {
        agent_row_name(&self.agent_prn)
    }

    fn blob(&self) -> &[u8] {
        &self.blob
    }

    fn generation(&self) -> i64 {
        self.generation
    }

    fn open_as(&self, ring: &KeyRing, generation: i64, blob: &[u8]) -> Result<Zeroizing<String>, OpenError> {
        open_agent_credential(ring, &self.aad(generation), blob)
    }

    fn seal(&self, target: &RecipientPublicKey, generation: i64, secret: &str) -> Result<Vec<u8>, SealError> {
        seal_agent_credential(target, &self.aad(generation), secret)
    }
}

/// The name of an agent credential in a message. The text can come from the agent host as it is.
#[must_use]
pub fn agent_row_name(agent_prn: &str) -> String {
    format!("the credential of the external agent {}", agent_prn.escape_debug())
}

/// The secret of a usage export target that is sealed to another key than the key of IAM.
pub struct UsageExportCandidate {
    pub org_prn: String,
    pub org: Uuid,
    pub target_id: Uuid,
    /// As received: the blob is bound to this text.
    pub endpoint: String,
    pub kind: &'static str,
    pub public_ref: Option<String>,
    pub generation: i64,
    pub blob: Vec<u8>,
}

/// Hides the blob and the endpoint.
impl fmt::Debug for UsageExportCandidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsageExportCandidate")
            .field("org_prn", &self.org_prn)
            .field("target_id", &self.target_id)
            .field("kind", &self.kind)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl UsageExportCandidate {
    fn aad(&self, generation: i64) -> UsageExportAad<'_> {
        UsageExportAad {
            org: self.org,
            target_id: self.target_id,
            generation,
            kind: self.kind,
            endpoint: &self.endpoint,
            public_ref: self.public_ref.as_deref(),
        }
    }
}

impl ResealRow for UsageExportCandidate {
    fn name(&self) -> String {
        usage_export_row_name(&self.org_prn)
    }

    fn blob(&self) -> &[u8] {
        &self.blob
    }

    fn generation(&self) -> i64 {
        self.generation
    }

    fn open_as(&self, ring: &KeyRing, generation: i64, blob: &[u8]) -> Result<Zeroizing<String>, OpenError> {
        open_usage_export(ring, &self.aad(generation), blob)
    }

    fn seal(&self, target: &RecipientPublicKey, generation: i64, secret: &str) -> Result<Vec<u8>, SealError> {
        seal_usage_export(target, &self.aad(generation), secret)
    }
}

/// The name of a usage export target in a message. The text can come from IAM as it is.
#[must_use]
pub fn usage_export_row_name(org_prn: &str) -> String {
    format!("the usage export target of {}", org_prn.escape_debug())
}

/// The name of a row that the adapter could not read. Escaped.
#[derive(Debug)]
pub struct BadRow {
    pub name: String,
}

/// One page of the list of a store.
#[derive(Debug)]
pub struct Page<R> {
    /// The key that this store seals to. `None` when the agent host has no public key setting. Then
    /// each stored credential is a row. IAM always sends a key.
    pub recipient: Option<KeyId>,
    pub rows: Vec<Result<R, BadRow>>,
    /// The cursor of the next page.
    pub next: Option<Uuid>,
}

/// The answer of a store to one write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    Resealed,
    /// An admin replaced the secret after the list.
    Changed,
    /// An admin deleted the credential after the list.
    Gone,
}

/// Why the command stops. The text is safe to print.
#[derive(Debug)]
pub struct Stop(pub String);

/// The two calls of a store that the command uses.
#[async_trait]
pub trait ResealStore: Send + Sync {
    type Row: ResealRow;
    fn text(&self) -> StoreText;
    /// The page of rows after `cursor`.
    async fn list(&self, cursor: Option<Uuid>) -> Result<Page<Self::Row>, Stop>;
    /// Replace the blob of `row`, when it still has `expected_key` and the generation of `row`.
    async fn reseal(&self, row: &Self::Row, expected_key: KeyId, blob: Vec<u8>) -> Result<Written, Stop>;
}

/// The target key and the counts of the run over one store.
#[derive(Debug)]
pub struct Summary {
    /// The operator compares it with the new key id. A run to the old key can also exit with 0.
    pub target: KeyId,
    pub resealed: usize,
    pub changed: usize,
    pub gone: usize,
    pub failed: usize,
    /// `None` when the run stopped before it knew the number.
    pub remaining: Option<usize>,
    /// By key id in hex; `unreadable` for a blob with a bad header.
    pub by_old_key: BTreeMap<String, usize>,
    pub dry_run: bool,
}

impl Summary {
    /// The summary of a run that did nothing yet.
    #[must_use]
    pub fn new(target: KeyId, dry_run: bool) -> Self {
        Self {
            target,
            resealed: 0,
            changed: 0,
            gone: 0,
            failed: 0,
            remaining: None,
            by_old_key: BTreeMap::new(),
            dry_run,
        }
    }
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.dry_run {
            writeln!(f, "dry run: nothing was written")?;
        }
        writeln!(f, "target key: {}", self.target)?;
        writeln!(f, "resealed: {}", self.resealed)?;
        writeln!(f, "changed: {}", self.changed)?;
        writeln!(f, "gone: {}", self.gone)?;
        writeln!(f, "failed: {}", self.failed)?;
        match self.remaining {
            Some(n) => writeln!(f, "remaining: {n}")?,
            None => writeln!(f, "remaining: unknown")?,
        }
        if !self.by_old_key.is_empty() {
            // The first list of the store. A write run can show them here with `remaining: 0`.
            writeln!(f, "candidates at the start, for each old key id:")?;
            for (key, n) in &self.by_old_key {
                writeln!(f, "  {key}: {n}")?;
            }
        }
        Ok(())
    }
}

/// Reseal each credential of `store` to the key `target`. `ring` must have its private key, for the
/// check of each new blob. A dry run opens each blob and writes nothing. Each problem goes to `err`
/// when it occurs.
pub async fn reseal<S: ResealStore>(store: &S, ring: &KeyRing, target: &RecipientPublicKey, dry_run: bool, err: &mut (dyn Write + Send)) -> (Summary, StoreExit) {
    let mut summary = Summary::new(target.id(), dry_run);
    let exit = match run(store, ring, target, &mut summary, err).await {
        Ok(()) if summary.remaining == Some(0) => StoreExit::Done,
        Ok(()) => StoreExit::Remain,
        Err(Stop(text)) => {
            // A failed write to `err` has no other place to go.
            let _ = writeln!(err, "{text}");
            StoreExit::Stopped
        }
    };
    (summary, exit)
}

/// The first pass over all pages, and then the second list.
async fn run<S: ResealStore>(store: &S, ring: &KeyRing, target: &RecipientPublicKey, summary: &mut Summary, err: &mut (dyn Write + Send)) -> Result<(), Stop> {
    let to = target.id();
    let mut cursor = None;
    let mut seen = 0;
    loop {
        let page = list_page(store, to, cursor).await?;
        for row in page.rows {
            seen += 1;
            let row = match row {
                Ok(row) => row,
                Err(BadRow { name }) => {
                    summary.failed += 1;
                    let _ = writeln!(err, "cannot read {name}");
                    continue;
                }
            };
            let old_key = blob_key_id(row.blob()).map_or_else(|| "unreadable".to_owned(), |k| k.to_hex());
            *summary.by_old_key.entry(old_key).or_default() += 1;
            match prepare(ring, target, summary.dry_run, &row) {
                Ok(None) => {}
                Ok(Some((expected_key, blob))) => match store.reseal(&row, expected_key, blob).await? {
                    Written::Resealed => summary.resealed += 1,
                    Written::Changed => summary.changed += 1,
                    Written::Gone => summary.gone += 1,
                },
                Err(reason) => {
                    summary.failed += 1;
                    let _ = writeln!(err, "cannot reseal {}: {reason}", row.name());
                }
            }
        }
        cursor = next_cursor(store, cursor, page.next)?;
        if cursor.is_none() {
            break;
        }
    }
    // The second list finds a credential that changed during the run.
    summary.remaining = Some(if summary.dry_run { seen } else { count(store, to).await? });
    Ok(())
}

/// The number of rows in the full list.
async fn count<S: ResealStore>(store: &S, to: KeyId) -> Result<usize, Stop> {
    let mut cursor = None;
    let mut rows = 0;
    loop {
        let page = list_page(store, to, cursor).await?;
        rows += page.rows.len();
        cursor = next_cursor(store, cursor, page.next)?;
        if cursor.is_none() {
            return Ok(rows);
        }
    }
}

/// One page, from a store that seals to `to`. A store with another key would list the wrong rows. A
/// store with no key refuses each new credential, so it needs no key while it has no rows.
async fn list_page<S: ResealStore>(store: &S, to: KeyId, cursor: Option<Uuid>) -> Result<Page<S::Row>, Stop> {
    let page = store.list(cursor).await?;
    let service = store.text().service;
    match page.recipient {
        Some(key) if key == to => Ok(page),
        Some(key) => Err(Stop(format!("{service} seals to the key {key}, not to the target key {to}: the command stops"))),
        None if page.rows.is_empty() => Ok(page),
        // Only the agent host can have no key, so the text names its setting.
        None => Err(Stop(format!(
            "{service} has no public key setting (external_agents.recipient_public_key_file) and has stored credentials: the command stops"
        ))),
    }
}

/// `next`, when it is after `last`. Another value can make a loop with no end.
fn next_cursor<S: ResealStore>(store: &S, last: Option<Uuid>, next: Option<Uuid>) -> Result<Option<Uuid>, Stop> {
    match next {
        Some(n) if Some(n) <= last => Err(Stop(format!("the page cursor of {} does not increase: the command stops", store.text().service))),
        next => Ok(next),
    }
}

/// Open the blob of `row` and seal the secret to `target`, with the generation plus 1. The result is
/// the old key id and the new blob, or `None` in a dry run. The error is a reason class. It holds no
/// data. The clear credential drops when this function returns.
fn prepare<R: ResealRow>(ring: &KeyRing, target: &RecipientPublicKey, dry_run: bool, row: &R) -> Result<Option<(KeyId, Vec<u8>)>, &'static str> {
    let old_key = blob_key_id(row.blob()).ok_or("format")?;
    let secret: Zeroizing<String> = row.open(ring).map_err(|e| e.as_reason())?;
    if dry_run {
        return Ok(None);
    }
    let generation = row.generation().checked_add(1).ok_or("generation")?;
    let blob = row.seal(target, generation, &secret).map_err(|_| "self_check")?;
    // The self-check: a blob that does not give the same secret back is never written.
    let again = row.open_as(ring, generation, &blob).map_err(|_| "self_check")?;
    if *again != *secret {
        return Err("self_check");
    }
    Ok(Some((old_key, blob)))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use paigasus_model_seal::{RecipientPublicKey, open, open_agent_credential, open_usage_export, seal, seal_usage_export};
    use zeroize::Zeroizing;

    use super::*;

    const URL: &str = "https://canary-url.example/v1";
    const PAGE: usize = 2;

    fn ring_of(seeds: &[u8]) -> KeyRing {
        KeyRing::new(seeds.iter().map(|s| Zeroizing::new([*s; 32])).collect()).expect("a ring")
    }

    fn id_of(seed: u8) -> KeyId {
        ring_of(&[seed]).ids()[0]
    }

    fn pk_of(seed: u8) -> RecipientPublicKey {
        ring_of(&[seed]).public_key(&id_of(seed)).expect("a key").clone()
    }

    /// The old keys are 1 and 3, the new key is 2.
    fn full_ring() -> KeyRing {
        ring_of(&[1, 2, 3])
    }

    fn to() -> KeyId {
        id_of(2)
    }

    fn secret_of(n: u128) -> String {
        format!("canary-secret-{n}")
    }

    fn aad(c: &Candidate) -> CredentialAad<'_> {
        CredentialAad {
            org: c.org,
            scope: c.scope,
            credential_id: c.credential_id,
            generation: c.generation,
            provider: c.provider.as_str(),
            base_url: c.base_url.as_deref(),
        }
    }

    fn candidate(n: u128, seed: u8) -> Candidate {
        let mut c = Candidate {
            scope_prn: format!("prn:pgs:iam::org/{n}"),
            org: Uuid::from_u128(100),
            scope: ScopeRef::Team(Uuid::from_u128(200)),
            credential_id: Uuid::from_u128(n),
            provider: ModelProvider::OpenAiCompatible,
            base_url: Some(URL.to_owned()),
            generation: 4,
            blob: Vec::new(),
        };
        c.blob = seal(&pk_of(seed), &aad(&c), &secret_of(n)).expect("a seal");
        c
    }

    fn agent(n: u128, seed: u8) -> AgentCandidate {
        let mut c = AgentCandidate {
            agent_prn: format!("prn:pgs:agents::org:external-agent/{n}"),
            org: Uuid::from_u128(100),
            agent_id: Uuid::from_u128(n),
            url: URL.to_owned(),
            generation: 4,
            blob: Vec::new(),
        };
        c.blob = seal_agent_credential(&pk_of(seed), &agent_aad(&c, 4, URL), &secret_of(n)).expect("a seal");
        c
    }

    fn agent_aad<'a>(c: &AgentCandidate, generation: i64, url: &'a str) -> AgentCredentialAad<'a> {
        AgentCredentialAad {
            org: c.org,
            agent_id: c.agent_id,
            generation,
            url,
        }
    }

    /// A row that the store of the tests can keep.
    trait TestRow: ResealRow + 'static {
        const TEXT: StoreText;
        fn id(&self) -> Uuid;
        fn copy(&self) -> Self;
        fn write(&mut self, blob: Vec<u8>);
    }

    impl TestRow for Candidate {
        const TEXT: StoreText = MODEL_STORE;

        fn id(&self) -> Uuid {
            self.credential_id
        }

        fn copy(&self) -> Self {
            Self {
                scope_prn: self.scope_prn.clone(),
                org: self.org,
                scope: self.scope,
                credential_id: self.credential_id,
                provider: self.provider,
                base_url: self.base_url.clone(),
                generation: self.generation,
                blob: self.blob.clone(),
            }
        }

        fn write(&mut self, blob: Vec<u8>) {
            self.blob = blob;
            self.generation += 1;
        }
    }

    impl TestRow for AgentCandidate {
        const TEXT: StoreText = AGENT_STORE;

        fn id(&self) -> Uuid {
            self.agent_id
        }

        fn copy(&self) -> Self {
            Self {
                agent_prn: self.agent_prn.clone(),
                org: self.org,
                agent_id: self.agent_id,
                url: self.url.clone(),
                generation: self.generation,
                blob: self.blob.clone(),
            }
        }

        fn write(&mut self, blob: Vec<u8>) {
            self.blob = blob;
            self.generation += 1;
        }
    }

    type Hook<R> = Box<dyn Fn(usize, &mut State<R>) + Send>;

    /// The store of the tests.
    struct State<R> {
        rows: Vec<R>,
        /// Rows that the adapter cannot read: `(id, name)`.
        bad: Vec<(Uuid, String)>,
        /// `None`: the store has no key, so each blob is a row.
        recipient: Option<KeyId>,
        /// The recipient of one list call, by its number.
        other_recipient: Option<(usize, KeyId)>,
        /// Runs after list call `n` took its rows.
        after_list: Hook<R>,
        /// The write call with this number gives a `Stop`.
        stop_write: Option<usize>,
        /// The `next` of each page, in place of the real one.
        fixed_next: Option<Uuid>,
        /// The first page of each list has no rows and a cursor.
        empty_first_page: bool,
        lists: usize,
        writes: usize,
    }

    struct Fake<R>(Mutex<State<R>>);

    type FakeIam = Fake<Candidate>;
    type FakeAgents = Fake<AgentCandidate>;

    impl<R: TestRow> Fake<R> {
        fn new(rows: Vec<R>) -> Self {
            Self(Mutex::new(State {
                rows,
                bad: Vec::new(),
                recipient: Some(to()),
                other_recipient: None,
                after_list: Box::new(|_, _| {}),
                stop_write: None,
                fixed_next: None,
                empty_first_page: false,
                lists: 0,
                writes: 0,
            }))
        }

        fn set(&self, f: impl FnOnce(&mut State<R>)) {
            f(&mut self.0.lock().unwrap());
        }

        fn calls(&self) -> (usize, usize) {
            let s = self.0.lock().unwrap();
            (s.lists, s.writes)
        }

        fn row(&self, n: u128) -> R {
            let s = self.0.lock().unwrap();
            s.rows.iter().find(|c| c.id() == Uuid::from_u128(n)).expect("a row").copy()
        }
    }

    #[async_trait]
    impl<R: TestRow> ResealStore for Fake<R> {
        type Row = R;

        fn text(&self) -> StoreText {
            R::TEXT
        }

        async fn list(&self, cursor: Option<Uuid>) -> Result<Page<R>, Stop> {
            let mut s = self.0.lock().unwrap();
            let call = s.lists;
            s.lists += 1;
            assert!(call < 20, "the command loops");
            let recipient = match s.other_recipient {
                Some((n, key)) if n == call => Some(key),
                _ => s.recipient,
            };
            if s.empty_first_page && cursor.is_none() {
                return Ok(Page {
                    recipient,
                    rows: Vec::new(),
                    next: Some(Uuid::nil()),
                });
            }
            let needs_reseal = |c: &&R| s.recipient.is_none() || blob_key_id(c.blob()) != s.recipient;
            let mut all: Vec<(Uuid, Result<R, BadRow>)> = s.rows.iter().filter(needs_reseal).map(|c| (c.id(), Ok(c.copy()))).collect();
            all.extend(s.bad.iter().map(|(id, name)| (*id, Err(BadRow { name: name.clone() }))));
            all.retain(|(id, _)| Some(*id) > cursor);
            all.sort_by_key(|(id, _)| *id);
            let more = all.len() > PAGE;
            all.truncate(PAGE);
            let next = s.fixed_next.or_else(|| if more { all.last().map(|(id, _)| *id) } else { None });
            let hook = std::mem::replace(&mut s.after_list, Box::new(|_, _| {}));
            hook(call, &mut s);
            s.after_list = hook;
            Ok(Page {
                recipient,
                rows: all.into_iter().map(|(_, row)| row).collect(),
                next,
            })
        }

        async fn reseal(&self, c: &R, expected_key: KeyId, blob: Vec<u8>) -> Result<Written, Stop> {
            let mut s = self.0.lock().unwrap();
            let call = s.writes;
            s.writes += 1;
            if s.stop_write == Some(call) {
                return Err(Stop("IAM did not answer".to_owned()));
            }
            let Some(row) = s.rows.iter_mut().find(|r| r.id() == c.id()) else {
                return Ok(Written::Gone);
            };
            if blob_key_id(row.blob()) != Some(expected_key) || row.generation() != c.generation() {
                return Ok(Written::Changed);
            }
            row.write(blob);
            Ok(Written::Resealed)
        }
    }

    async fn run<R: TestRow>(iam: &Fake<R>, dry_run: bool) -> (Summary, StoreExit, String) {
        let mut err = Vec::new();
        let (summary, exit) = reseal(iam, &full_ring(), &pk_of(2), dry_run, &mut err).await;
        (summary, exit, String::from_utf8(err).expect("UTF-8"))
    }

    fn counts(s: &Summary) -> (usize, usize, usize, usize, Option<usize>) {
        (s.resealed, s.changed, s.gone, s.failed, s.remaining)
    }

    fn assert_resealed(iam: &FakeIam, n: u128) {
        let row = iam.row(n);
        assert_eq!(row.generation, 5);
        assert_eq!(open(&ring_of(&[2]), &aad(&row), &row.blob).expect("opens with the new key only").as_str(), secret_of(n));
    }

    fn args(list: &[&str]) -> Result<ResealArgs, String> {
        parse_args(list.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn parse_args_accepts_the_documented_forms() {
        let hex = to().to_hex();
        let file = args(&["--to-key-id", &hex, "--iam-credential-file", "/run/token"]).unwrap();
        assert_eq!(
            file,
            ResealArgs {
                to: to(),
                token: TokenSource::File(PathBuf::from("/run/token")),
                agents: AgentArgs::NotGiven,
                dry_run: false
            }
        );
        let upper = hex.to_ascii_uppercase();
        let stdin = args(&["--dry-run", "--iam-credential-file", "-", "--to-key-id", &upper]).unwrap();
        assert_eq!(
            stdin,
            ResealArgs {
                to: to(),
                token: TokenSource::Stdin,
                agents: AgentArgs::NotGiven,
                dry_run: true
            }
        );
    }

    #[test]
    fn parse_args_refuses_bad_input() {
        let hex = "0123456789abcdef";
        let token = "canary-token";
        let cases: &[&[&str]] = &[
            &["--iam-credential-file", "-"],
            &["--to-key-id", hex],
            &["--to-key-id", "0123456789abcde", "--iam-credential-file", "-"],
            &["--to-key-id", token, "--iam-credential-file", "-"],
            &["--to-key-id", hex, "--iam-credential-file", "-", "--token", token],
            &["--to-key-id", hex, "--iam-credential-file", "-", "--token=canary-token"],
            &["--to-key-id", hex, "--iam-credential-file", "-", token],
            &["--to-key-id", hex, "--to-key-id", hex, "--iam-credential-file", "-"],
            &["--to-key-id", hex, "--iam-credential-file", "-", "--iam-credential-file", token],
            &["--to-key-id", hex, "--iam-credential-file", "-", "--dry-run", "--dry-run"],
            &["--iam-credential-file", "-", "--to-key-id"],
            &["--to-key-id", hex, "--iam-credential-file"],
            &["--to-key-id", hex, "--iam-credential-file", ""],
            &["--to-key-id", hex, "--iam-credential-file", "-", "--canary-token"],
        ];
        for case in cases {
            let text = args(case).expect_err(&format!("{case:?}"));
            assert!(!text.contains(token), "{case:?}: {text}");
        }
    }

    /// A flag that is read as a value makes a write run of a dry run.
    #[test]
    fn parse_args_refuses_a_flag_as_a_value() {
        let hex = "0123456789abcdef";
        let cases: &[(&[&str], &str)] = &[
            (&["--to-key-id", hex, "--iam-credential-file", "--dry-run"], "missing value for --iam-credential-file"),
            (&["--iam-credential-file", "-", "--to-key-id", "--dry-run"], "missing value for --to-key-id"),
        ];
        for (case, text) in cases {
            assert_eq!(args(case).expect_err(&format!("{case:?}")), *text);
        }
    }

    #[test]
    fn the_exit_codes_are_the_documented_ones() {
        assert_eq!([Exit::Done, Exit::BadArgs, Exit::Stopped, Exit::Remain].map(Exit::code), [0, 1, 2, 3]);
    }

    /// Exit code 0 permits the deletion of the private key. So each expected value is a literal, and
    /// no rule of [`combined`] computes it.
    #[test]
    fn the_exit_code_covers_the_three_stores() {
        use AgentPart::{NoAgentHost, NotChecked, Ran};
        use StoreExit::{Done, Remain, Stopped};
        // Model credentials, usage exports, external agents.
        let cases = [
            (Done, Done, Ran(Done), Exit::Done),
            (Done, Done, NoAgentHost, Exit::Done),
            (Done, Done, NotChecked, Exit::Stopped),
            (Done, Done, Ran(Remain), Exit::Remain),
            (Done, Done, Ran(Stopped), Exit::Stopped),
            (Remain, Done, Ran(Done), Exit::Remain),
            (Remain, Done, NoAgentHost, Exit::Remain),
            (Remain, Done, Ran(Remain), Exit::Remain),
            (Remain, Done, Ran(Stopped), Exit::Stopped),
            (Remain, Done, NotChecked, Exit::Stopped),
            (Stopped, Done, Ran(Done), Exit::Stopped),
            (Stopped, Done, Ran(Stopped), Exit::Stopped),
            (Stopped, Done, Ran(Remain), Exit::Stopped),
            (Stopped, Done, NoAgentHost, Exit::Stopped),
            (Stopped, Done, NotChecked, Exit::Stopped),
            // The export store does not complete.
            (Done, Remain, Ran(Done), Exit::Remain),
            (Done, Remain, NoAgentHost, Exit::Remain),
            (Done, Remain, Ran(Remain), Exit::Remain),
            (Done, Remain, Ran(Stopped), Exit::Stopped),
            (Done, Remain, NotChecked, Exit::Stopped),
            (Done, Stopped, Ran(Done), Exit::Stopped),
            (Done, Stopped, NoAgentHost, Exit::Stopped),
            (Done, Stopped, Ran(Remain), Exit::Stopped),
            (Done, Stopped, Ran(Stopped), Exit::Stopped),
            (Done, Stopped, NotChecked, Exit::Stopped),
            (Remain, Remain, Ran(Done), Exit::Remain),
            (Remain, Stopped, Ran(Done), Exit::Stopped),
            (Stopped, Remain, Ran(Done), Exit::Stopped),
            (Stopped, Stopped, Ran(Done), Exit::Stopped),
        ];
        for (model, exports, agents, exit) in cases {
            assert_eq!(combined(model, exports, agents), exit, "{model:?} {exports:?} {agents:?}");
        }
    }

    fn export(n: u128, seed: u8) -> UsageExportCandidate {
        let mut c = UsageExportCandidate {
            org_prn: format!("prn:pgs:iam:::organization/{}", Uuid::from_u128(n)),
            org: Uuid::from_u128(n),
            target_id: Uuid::from_u128(n + 1000),
            endpoint: URL.to_owned(),
            kind: "langfuse",
            public_ref: Some("pk-lf-1".to_owned()),
            generation: 4,
            blob: Vec::new(),
        };
        c.blob = seal_usage_export(&pk_of(seed), &export_aad(&c, 4), &secret_of(n)).expect("a seal");
        c
    }

    fn export_aad(c: &UsageExportCandidate, generation: i64) -> UsageExportAad<'_> {
        UsageExportAad {
            org: c.org,
            target_id: c.target_id,
            generation,
            kind: "langfuse",
            endpoint: &c.endpoint,
            public_ref: Some("pk-lf-1"),
        }
    }

    impl TestRow for UsageExportCandidate {
        const TEXT: StoreText = USAGE_EXPORT_STORE;

        fn id(&self) -> Uuid {
            self.org
        }

        fn copy(&self) -> Self {
            Self {
                org_prn: self.org_prn.clone(),
                org: self.org,
                target_id: self.target_id,
                endpoint: self.endpoint.clone(),
                kind: self.kind,
                public_ref: self.public_ref.clone(),
                generation: self.generation,
                blob: self.blob.clone(),
            }
        }

        fn write(&mut self, blob: Vec<u8>) {
            self.blob = blob;
            self.generation += 1;
        }
    }

    #[tokio::test]
    async fn an_export_row_is_resealed_and_checked() {
        let iam = Fake::new(vec![export(1, 1), export(2, 3)]);
        let (summary, exit, err) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit, err.as_str()), ((2, 0, 0, 0, Some(0)), StoreExit::Done, ""));
        let row = iam.row(1);
        assert_eq!(row.generation, 5);
        let opened = open_usage_export(&ring_of(&[2]), &export_aad(&row, 5), &row.blob).expect("opens with the new key only");
        assert_eq!(opened.as_str(), secret_of(1));
        assert_eq!(row.name(), format!("the usage export target of {}", row.org_prn));
        let debug = format!("{row:?}");
        assert!(!debug.contains("canary") && !debug.contains("blob"), "{debug}");
    }

    const BASE: [&str; 4] = ["--to-key-id", "0123456789abcdef", "--iam-credential-file", "-"];

    fn with_base(more: &[&str]) -> Result<ResealArgs, String> {
        args(&[&BASE[..], more].concat())
    }

    #[test]
    fn parse_args_reads_the_arguments_of_the_agent_host() {
        let both = with_base(&["--agent-host-credential-file", "-"]).unwrap();
        assert_eq!((both.token, both.agents), (TokenSource::Stdin, AgentArgs::Token(TokenSource::Stdin)));
        let file = with_base(&["--agent-host-credential-file", "/run/agent"]).unwrap();
        assert_eq!(file.agents, AgentArgs::Token(TokenSource::File(PathBuf::from("/run/agent"))));
        assert_eq!(with_base(&["--no-agent-host"]).unwrap().agents, AgentArgs::NoAgentHost);
        assert_eq!(with_base(&[]).unwrap().agents, AgentArgs::NotGiven);
    }

    #[test]
    fn parse_args_refuses_bad_arguments_of_the_agent_host() {
        const CONTRADICTION: &str = "--no-agent-host and --agent-host-credential-file contradict each other";
        let cases: &[(&[&str], &str)] = &[
            (&["--no-agent-host", "--agent-host-credential-file", "canary"], CONTRADICTION),
            (&["--agent-host-credential-file", "canary", "--no-agent-host"], CONTRADICTION),
            (&["--no-agent-host", "--no-agent-host"], "--no-agent-host is given two times"),
            (
                &["--agent-host-credential-file", "canary", "--agent-host-credential-file", "-"],
                "--agent-host-credential-file is given two times",
            ),
            (&["--agent-host-credential-file", "--dry-run"], "missing value for --agent-host-credential-file"),
            (&["--agent-host-credential-file"], "missing value for --agent-host-credential-file"),
        ];
        for (case, text) in cases {
            assert_eq!(with_base(case).expect_err(&format!("{case:?}")), *text);
        }
    }

    #[test]
    fn the_usage_names_each_argument() {
        let unknown = args(&["--no-such-flag"]).unwrap_err();
        let flags: Vec<&str> = USAGE.split(|c: char| c != '-' && !c.is_ascii_lowercase()).filter(|w| w.starts_with("--")).collect();
        assert_eq!(flags.len(), 5, "{flags:?}");
        for flag in flags {
            assert_ne!(args(&[flag]).unwrap_err(), unknown, "{flag}");
        }
    }

    #[test]
    fn split_stdin_tokens_reads_the_two_lines_in_both_orders() {
        for input in [
            "iam canary-a\nagent-host canary-b",
            "iam canary-a\nagent-host canary-b\n",
            "agent-host canary-b\niam canary-a\n",
            "iam canary-a\r\nagent-host canary-b\r\n",
            "agent-host canary-b\r\niam canary-a",
        ] {
            let (iam, agents) = split_stdin_tokens(input).unwrap_or_else(|e| panic!("{input:?}: {e}"));
            assert_eq!((iam.as_str(), agents.as_str()), ("canary-a", "canary-b"), "{input:?}");
        }
    }

    #[test]
    fn split_stdin_tokens_refuses_each_other_input_with_one_text() {
        for input in [
            "",
            "\n",
            "iam canary-a",
            "iam canary-a\n",
            "canary-a\ncanary-b\n",
            "iam canary-a\ncanary-b",
            "IAM canary-a\nagent-host canary-b",
            "iam canary-a\nhost canary-b",
            "iam canary-a\niam canary-b",
            "agent-host canary-a\nagent-host canary-b",
            "iam \nagent-host canary-b",
            "iam\nagent-host canary-b",
            "iam canary-a\nagent-host ",
            "iam canary-a\nagent-host canary-b\niam canary-c",
            "iam canary-a\nagent-host canary-b\ncanary-c",
            // Empty lines.
            "\niam canary-a\nagent-host canary-b",
            "iam canary-a\n\nagent-host canary-b",
            "iam canary-a\nagent-host canary-b\n\n",
            // A space or a control character in a token or before a label.
            "iam canary a\nagent-host canary-b",
            "iam  canary-a\nagent-host canary-b",
            "iam canary-a \nagent-host canary-b",
            " iam canary-a\nagent-host canary-b",
            "iam\tcanary-a\nagent-host canary-b",
            "iam canary\ta\nagent-host canary-b",
            "iam canary-a\nagent-host canary-b\r",
        ] {
            let text = split_stdin_tokens(input).expect_err(&format!("{input:?}"));
            assert_eq!(text, "with both credential files -, stdin must hold two lines: \"iam <token>\" and \"agent-host <token>\"", "{input:?}");
        }
    }

    #[tokio::test]
    async fn a_full_run_reseals_all_and_exits_0() {
        let iam = FakeIam::new(vec![candidate(1, 1), candidate(2, 1), candidate(3, 3)]);
        let (summary, exit, err) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit), ((3, 0, 0, 0, Some(0)), StoreExit::Done), "{err}");
        // Two pages, then the second list.
        assert_eq!(iam.calls(), (3, 3));
        for n in 1..=3 {
            assert_resealed(&iam, n);
        }
    }

    #[tokio::test]
    async fn a_second_run_finds_nothing() {
        let iam = FakeIam::new(vec![candidate(1, 1)]);
        assert_eq!(run(&iam, false).await.1, StoreExit::Done);
        let (summary, exit, _) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit), ((0, 0, 0, 0, Some(0)), StoreExit::Done));
        assert_eq!(iam.calls().1, 1);
    }

    #[tokio::test]
    async fn a_dry_run_writes_nothing() {
        let iam = FakeIam::new(vec![candidate(1, 1), candidate(2, 1), candidate(3, 3)]);
        let (summary, exit, _) = run(&iam, true).await;
        assert_eq!((counts(&summary), exit), ((0, 0, 0, 0, Some(3)), StoreExit::Remain));
        assert!(summary.dry_run);
        assert_eq!(iam.calls(), (2, 0));

        let empty = FakeIam::new(Vec::new());
        let (summary, exit, _) = run(&empty, true).await;
        assert_eq!((summary.remaining, exit), (Some(0), StoreExit::Done));
    }

    #[tokio::test]
    async fn a_dry_run_reports_a_blob_that_does_not_open() {
        let iam = FakeIam::new(vec![candidate(1, 1), candidate(2, 9)]);
        let (summary, exit, err) = run(&iam, true).await;
        assert_eq!((counts(&summary), exit), ((0, 0, 0, 1, Some(2)), StoreExit::Remain));
        assert!(err.contains("unknown_key_id"), "{err}");
        assert_eq!(iam.calls().1, 0);
    }

    #[tokio::test]
    async fn a_changed_and_a_deleted_credential_are_counted() {
        let iam = FakeIam::new(vec![candidate(1, 1), candidate(2, 1)]);
        iam.set(|s| {
            s.after_list = Box::new(|n, s| {
                if n == 0 {
                    // An admin replaced credential 1 and deleted credential 2.
                    let mut replaced = candidate(1, 2);
                    replaced.generation += 1;
                    s.rows = vec![replaced];
                }
            });
        });
        let (summary, exit, err) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit), ((0, 1, 1, 0, Some(0)), StoreExit::Done), "{err}");
    }

    #[tokio::test]
    async fn a_blob_that_does_not_open_is_reported_and_the_run_continues() {
        let mut corrupt = candidate(2, 1);
        *corrupt.blob.last_mut().unwrap() ^= 1;
        let mut header = candidate(4, 1);
        header.blob = vec![7; 3];
        let iam = FakeIam::new(vec![candidate(1, 1), corrupt, candidate(3, 9), header, candidate(5, 1)]);
        let (summary, exit, err) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit), ((2, 0, 0, 3, Some(3)), StoreExit::Remain), "{err}");
        for (n, reason) in [(2, "aad_mismatch"), (3, "unknown_key_id"), (4, "format")] {
            let line = err.lines().find(|l| l.contains(&Uuid::from_u128(n).to_string())).expect("a line");
            assert!(line.contains(&format!("prn:pgs:iam::org/{n}")) && line.contains(reason), "{line}");
        }
        assert_eq!(summary.by_old_key.get("unreadable"), Some(&1));
        assert_resealed(&iam, 1);
        assert_resealed(&iam, 5);
    }

    #[tokio::test]
    async fn a_bad_row_is_failed_and_does_not_panic() {
        let iam = FakeIam::new(vec![candidate(2, 1)]);
        iam.set(|s| s.bad.push((Uuid::from_u128(1), model_row_name("id\rbad", "prn:bad\n\u{1b}[2J"))));
        let (summary, exit, err) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit), ((1, 0, 0, 1, Some(1)), StoreExit::Remain), "{err}");
        assert_resealed(&iam, 2);
        assert_eq!(err.lines().count(), 1, "{err:?}");
        assert!(!err.trim_end_matches('\n').chars().any(char::is_control), "{err:?}");
        assert!(err.contains("prn:bad\\n\\u{1b}[2J") && err.contains("id\\rbad"), "{err:?}");
    }

    #[tokio::test]
    async fn the_largest_generation_is_failed_and_does_not_panic() {
        let mut last = candidate(1, 1);
        last.generation = i64::MAX;
        last.blob = seal(&pk_of(1), &aad(&last), &secret_of(1)).unwrap();
        let iam = FakeIam::new(vec![last]);
        let (summary, exit, err) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit), ((0, 0, 0, 1, Some(1)), StoreExit::Remain), "{err}");
        assert_eq!(iam.calls().1, 0);
    }

    #[tokio::test]
    async fn another_recipient_key_stops_the_run() {
        // The first page, the second page, the second list.
        for (call, writes, resealed) in [(0, 0, 0), (1, 2, 2), (2, 3, 3)] {
            let iam = FakeIam::new(vec![candidate(1, 1), candidate(2, 1), candidate(3, 1)]);
            iam.set(|s| s.other_recipient = Some((call, id_of(1))));
            let (summary, exit, err) = run(&iam, false).await;
            assert_eq!((counts(&summary), exit), ((resealed, 0, 0, 0, None), StoreExit::Stopped), "call {call}: {err}");
            assert_eq!(iam.calls(), (call + 1, writes), "call {call}");
            assert!(err.contains(&id_of(1).to_hex()) && err.contains(&to().to_hex()), "{err}");
        }
    }

    #[tokio::test]
    async fn a_stop_ends_the_run_and_keeps_the_counts() {
        let iam = FakeIam::new(vec![candidate(1, 1), candidate(2, 1), candidate(3, 1)]);
        iam.set(|s| s.stop_write = Some(1));
        let (summary, exit, err) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit), ((1, 0, 0, 0, None), StoreExit::Stopped));
        assert_eq!(iam.calls(), (1, 2));
        assert!(err.contains("IAM did not answer"), "{err}");
    }

    #[tokio::test]
    async fn a_cursor_that_does_not_increase_stops_the_run() {
        for next in [Uuid::from_u128(2), Uuid::from_u128(1)] {
            let iam = FakeIam::new(vec![candidate(1, 1), candidate(2, 1), candidate(3, 1)]);
            iam.set(|s| s.fixed_next = Some(next));
            let (summary, exit, _) = run(&iam, true).await;
            assert_eq!((summary.remaining, exit), (None, StoreExit::Stopped));
            assert_eq!(iam.calls().0, 2);
        }
    }

    #[tokio::test]
    async fn a_new_candidate_during_the_run_remains() {
        let iam = FakeIam::new(vec![candidate(5, 1)]);
        iam.set(|s| {
            s.after_list = Box::new(|n, s| {
                if n == 0 {
                    s.rows.push(candidate(1, 1));
                }
            });
        });
        let (summary, exit, err) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit), ((1, 0, 0, 0, Some(1)), StoreExit::Remain), "{err}");
    }

    #[tokio::test]
    async fn the_old_key_ids_are_counted() {
        let iam = FakeIam::new(vec![candidate(1, 1), candidate(2, 3), candidate(3, 1)]);
        let (summary, _, _) = run(&iam, false).await;
        assert_eq!(summary.by_old_key, BTreeMap::from([(id_of(1).to_hex(), 2), (id_of(3).to_hex(), 1)]));
        let text = summary.to_string();
        assert!(text.contains(&format!("{}: 2", id_of(1))) && text.contains(&format!("{}: 1", id_of(3))), "{text}");
    }

    #[test]
    fn the_summary_names_each_count() {
        let mut summary = Summary {
            resealed: 1,
            changed: 2,
            gone: 3,
            failed: 4,
            remaining: Some(5),
            ..Summary::new(to(), false)
        };
        let target = format!("target key: {}\n", to().to_hex());
        assert_eq!(summary.to_string(), format!("{target}resealed: 1\nchanged: 2\ngone: 3\nfailed: 4\nremaining: 5\n"));
        summary.remaining = None;
        summary.dry_run = true;
        summary.by_old_key.insert("unreadable".to_owned(), 6);
        assert_eq!(
            summary.to_string(),
            format!("dry run: nothing was written\n{target}resealed: 1\nchanged: 2\ngone: 3\nfailed: 4\nremaining: unknown\ncandidates at the start, for each old key id:\n  unreadable: 6\n")
        );
    }

    /// A writer that always fails, as a closed stderr.
    struct BadWriter;

    impl Write for BadWriter {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
    }

    #[tokio::test]
    async fn a_failed_error_writer_changes_no_result() {
        // A bad row, a blob that does not open, and (in the second case) a stop.
        for stop_write in [None, Some(1)] {
            let make = || {
                let iam = FakeIam::new(vec![candidate(1, 1), candidate(2, 9), candidate(4, 1)]);
                iam.set(|s| {
                    s.bad.push((Uuid::from_u128(3), model_row_name("bad", "prn:bad")));
                    s.stop_write = stop_write;
                });
                iam
            };
            let (good, bad) = (make(), make());
            let (summary, exit, err) = run(&good, false).await;
            assert!(!err.is_empty());
            let (bad_summary, bad_exit) = reseal(&bad, &full_ring(), &pk_of(2), false, &mut BadWriter).await;
            assert_eq!((bad_summary.to_string(), bad_exit, bad.calls()), (summary.to_string(), exit, good.calls()));
            assert_eq!(exit, if stop_write.is_some() { StoreExit::Stopped } else { StoreExit::Remain });
        }
    }

    type TestSeal = fn(&RecipientPublicKey, &CredentialAad<'_>, &str) -> Result<Vec<u8>, SealError>;

    /// A row with a bad seal.
    struct BadSeal(Candidate, TestSeal);

    impl ResealRow for BadSeal {
        fn name(&self) -> String {
            self.0.name()
        }

        fn blob(&self) -> &[u8] {
            self.0.blob()
        }

        fn generation(&self) -> i64 {
            self.0.generation()
        }

        fn open(&self, ring: &KeyRing) -> Result<Zeroizing<String>, OpenError> {
            self.0.open(ring)
        }

        fn open_as(&self, ring: &KeyRing, generation: i64, blob: &[u8]) -> Result<Zeroizing<String>, OpenError> {
            self.0.open_as(ring, generation, blob)
        }

        fn seal(&self, target: &RecipientPublicKey, generation: i64, secret: &str) -> Result<Vec<u8>, SealError> {
            (self.1)(target, &CredentialAad { generation, ..aad(&self.0) }, secret)
        }
    }

    impl TestRow for BadSeal {
        const TEXT: StoreText = MODEL_STORE;

        fn id(&self) -> Uuid {
            self.0.id()
        }

        fn copy(&self) -> Self {
            Self(self.0.copy(), self.1)
        }

        fn write(&mut self, blob: Vec<u8>) {
            self.0.write(blob);
        }
    }

    /// The new blob does not give the secret back, or the seal fails.
    #[tokio::test]
    async fn a_new_blob_that_fails_the_self_check_is_not_written() {
        let other_secret: TestSeal = |pk, aad, _| seal(pk, aad, "another secret");
        let other_aad: TestSeal = |pk, aad, secret| seal(pk, &CredentialAad { base_url: None, ..*aad }, secret);
        let failed: TestSeal = |_, _, _| Err(SealError::Seal);
        for bad_seal in [other_secret, other_aad, failed] {
            let iam = Fake::new(vec![BadSeal(candidate(1, 1), bad_seal)]);
            let (summary, exit, err) = run(&iam, false).await;
            assert_eq!((counts(&summary), exit), ((0, 0, 0, 1, Some(1)), StoreExit::Remain), "{err}");
            assert_eq!(iam.calls().1, 0);
            assert!(err.contains("self_check") && !err.contains("secret"), "{err}");
        }
    }

    /// The texts of SMA-994, byte for byte.
    #[tokio::test]
    async fn the_messages_for_the_model_credentials_do_not_change() {
        let iam = FakeIam::new(vec![candidate(2, 9)]);
        iam.set(|s| s.bad.push((Uuid::from_u128(1), model_row_name("bad-id", "prn:bad"))));
        let expected = format!(
            "cannot read the model credential bad-id of prn:bad\ncannot reseal the model credential {} of prn:pgs:iam::org/2: unknown_key_id\n",
            Uuid::from_u128(2)
        );
        assert_eq!(run(&iam, false).await.2, expected);

        iam.set(|s| s.recipient = Some(id_of(1)));
        let expected = format!("IAM seals to the key {}, not to the target key {}: the command stops\n", id_of(1), to());
        assert_eq!(run(&iam, false).await.2, expected);

        let iam = FakeIam::new(vec![candidate(1, 1)]);
        iam.set(|s| s.fixed_next = Some(Uuid::from_u128(1)));
        assert_eq!(run(&iam, true).await.2, "the page cursor of IAM does not increase: the command stops\n");
    }

    #[tokio::test]
    async fn an_agent_blob_is_sealed_with_the_next_generation_and_the_same_url() {
        let store = FakeAgents::new(vec![agent(1, 1), agent(2, 1), agent(3, 3)]);
        let (summary, exit, err) = run(&store, false).await;
        assert_eq!((counts(&summary), exit, err.as_str()), ((3, 0, 0, 0, Some(0)), StoreExit::Done, ""));
        assert_eq!(store.calls(), (3, 3));
        let new = ring_of(&[2]);
        for n in 1..=3 {
            let row = store.row(n);
            let open = |generation, url| open_agent_credential(&new, &agent_aad(&row, generation, url), &row.blob);
            assert_eq!(open(5, URL).expect("opens with the new key only").as_str(), secret_of(n));
            assert_eq!(open(4, URL).err(), Some(OpenError::AadMismatch));
            assert_eq!(open(5, "https://canary-url.example/v2").err(), Some(OpenError::AadMismatch));
        }
    }

    #[tokio::test]
    async fn a_store_with_no_key_and_no_rows_is_complete() {
        for (empty_first_page, dry_run, lists) in [(false, false, 2), (false, true, 1), (true, false, 4), (true, true, 2)] {
            let store = FakeAgents::new(Vec::new());
            store.set(|s| {
                s.recipient = None;
                s.empty_first_page = empty_first_page;
            });
            let (summary, exit, err) = run(&store, dry_run).await;
            assert_eq!((counts(&summary), exit, err.as_str()), ((0, 0, 0, 0, Some(0)), StoreExit::Done, ""));
            assert_eq!(store.calls(), (lists, 0));
        }
    }

    const NO_KEY: &str = "the agent host has no public key setting (external_agents.recipient_public_key_file) and has stored credentials: the command stops\n";

    #[tokio::test]
    async fn a_store_with_no_key_and_rows_stops() {
        for (empty_first_page, lists) in [(false, 1), (true, 2)] {
            for dry_run in [false, true] {
                // A row that the adapter cannot read is a stored credential too.
                for bad in [false, true] {
                    let store = FakeAgents::new(if bad { Vec::new() } else { vec![agent(1, 1)] });
                    store.set(|s| {
                        s.recipient = None;
                        s.empty_first_page = empty_first_page;
                        if bad {
                            s.bad.push((Uuid::from_u128(1), agent_row_name("prn:bad")));
                        }
                    });
                    let (summary, exit, err) = run(&store, dry_run).await;
                    assert_eq!((counts(&summary), exit, err.as_str()), ((0, 0, 0, 0, None), StoreExit::Stopped, NO_KEY));
                    assert_eq!(store.calls(), (lists, 0));
                }
            }
        }
    }

    #[tokio::test]
    async fn a_store_that_loses_its_key_during_the_run_stops() {
        let store = FakeAgents::new(vec![agent(1, 1)]);
        store.set(|s| {
            s.after_list = Box::new(|n, s| {
                if n == 0 {
                    s.recipient = None;
                }
            });
        });
        let (summary, exit, err) = run(&store, false).await;
        assert_eq!((counts(&summary), exit, err.as_str()), ((1, 0, 0, 0, None), StoreExit::Stopped, NO_KEY));
        assert_eq!(store.calls(), (2, 1));
    }

    #[tokio::test]
    async fn a_store_with_a_different_key_stops() {
        let store = FakeAgents::new(vec![agent(1, 1)]);
        store.set(|s| s.recipient = Some(id_of(3)));
        let (summary, exit, err) = run(&store, false).await;
        assert_eq!((counts(&summary), exit), ((0, 0, 0, 0, None), StoreExit::Stopped));
        assert_eq!(err, format!("the agent host seals to the key {}, not to the target key {}: the command stops\n", id_of(3), to()));
        assert_eq!(store.calls(), (1, 0));
    }

    #[tokio::test]
    async fn the_messages_for_the_agent_credentials_name_the_agent_only() {
        let store = FakeAgents::new(vec![agent(2, 9)]);
        store.set(|s| s.bad.push((Uuid::from_u128(1), agent_row_name("prn:bad\n\u{1b}[2J"))));
        let (summary, exit, err) = run(&store, false).await;
        assert_eq!((counts(&summary), exit), ((0, 0, 0, 2, Some(2)), StoreExit::Remain));
        assert_eq!(
            err,
            "cannot read the credential of the external agent prn:bad\\n\\u{1b}[2J\n\
             cannot reseal the credential of the external agent prn:pgs:agents::org:external-agent/2: unknown_key_id\n"
        );

        let store = FakeAgents::new(vec![agent(1, 1)]);
        store.set(|s| s.fixed_next = Some(Uuid::from_u128(1)));
        assert_eq!(run(&store, true).await.2, "the page cursor of the agent host does not increase: the command stops\n");

        let row = agent(1, 1);
        let debug: String = format!("{row:?}{row:#?}").chars().filter(|c| !c.is_whitespace()).collect();
        assert!(debug.contains("external-agent/1") && !debug.contains("canary"), "{debug}");
        assert!(!debug.contains(&format!("{:?}", row.blob).replace(' ', "")[1..40]), "{debug}");
    }

    #[tokio::test]
    async fn no_output_holds_a_key_a_url_or_a_blob() {
        let mut corrupt = candidate(3, 1);
        *corrupt.blob.last_mut().unwrap() ^= 1;
        let rows = vec![candidate(1, 1), candidate(2, 1), corrupt, candidate(4, 9), candidate(5, 1), candidate(7, 1)];
        let blobs: Vec<Vec<u8>> = rows.iter().map(|c| c.blob.clone()).collect();
        let debug: String = rows.iter().map(|c| format!("{c:?}{c:#?}")).collect();
        let iam = FakeIam::new(rows);
        iam.set(|s| {
            s.bad.push((Uuid::from_u128(6), model_row_name("bad", "prn:bad")));
            s.stop_write = Some(3);
            s.after_list = Box::new(|n, s| {
                if n == 0 {
                    s.rows.retain(|c| c.credential_id != Uuid::from_u128(2));
                    s.rows.iter_mut().find(|c| c.credential_id == Uuid::from_u128(1)).unwrap().generation += 1;
                }
            });
        });
        let (summary, exit, err) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit), ((1, 1, 1, 3, None), StoreExit::Stopped), "{err}");
        let out = format!("{summary}{summary:?}{err}{debug}");
        for canary in ["canary-secret", "canary-url"] {
            assert!(!out.contains(canary), "{out}");
        }
        for blob in blobs {
            let list = format!("{blob:?}");
            let compact: String = out.chars().filter(|c| !c.is_whitespace()).collect();
            assert!(!compact.contains(&list.replace(' ', "")[1..40]), "{out}");
        }
    }
}
