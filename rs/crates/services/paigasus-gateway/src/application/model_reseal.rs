// SPDX-License-Identifier: Apache-2.0

//! The pure part of `paigasus-gateway model-credentials reseal` (SMA-994 § 5.5): the arguments, the
//! run loop, the summary and the exit codes. It reads no stream and no configuration. IAM is behind
//! the port [`ResealIam`].
//!
//! The operator removes the old private key when the command exits with 0. So [`Exit::Done`] needs
//! a last list of IAM that is empty. In a dry run, exit 0 comes from the first and only list. The
//! clear vendor key stays in the `Zeroizing` buffer that [`paigasus_model_seal::open`] returns. It
//! is dropped before the call that writes.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Write;
use std::path::PathBuf;

use async_trait::async_trait;
use paigasus_iam_core::model_registry::ModelProvider;
use paigasus_model_seal::{CredentialAad, KeyId, KeyRing, RecipientPublicKey, ScopeRef, SealError, blob_key_id};
use uuid::Uuid;
use zeroize::Zeroizing;

/// The usage text.
pub const USAGE: &str = "usage: paigasus-gateway model-credentials reseal --to-key-id <16 hex> --iam-credential-file <path|-> [--dry-run]";

/// The exit codes of the command (§ 5.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// The last list of IAM was empty.
    Done = 0,
    /// Bad arguments, or the ring does not have the target key.
    BadArgs = 1,
    /// The command stopped early because of an answer of IAM.
    Stopped = 2,
    /// The run ended and credentials remain.
    Remain = 3,
}

impl Exit {
    /// The process exit code.
    #[must_use]
    pub fn code(self) -> u8 {
        self as u8
    }
}

/// Where the service token of the operator comes from. The token is never an argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenSource {
    File(PathBuf),
    Stdin,
}

/// The arguments of `model-credentials reseal`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResealArgs {
    /// The id of the new key.
    pub to: KeyId,
    pub token: TokenSource,
    pub dry_run: bool,
}

/// Read the arguments after `model-credentials reseal`.
///
/// # Errors
///
/// A text for the operator when an argument is unknown, missing, bad or given two times. The exit
/// code is 1. The text never holds a value or an unknown name: it can be a token.
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<ResealArgs, String> {
    let (mut to, mut token, mut dry_run) = (None, None, false);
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
                let v = value()?;
                let source = if v == "-" { TokenSource::Stdin } else { TokenSource::File(PathBuf::from(v)) };
                if token.replace(source).is_some() {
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
    Ok(ResealArgs {
        to: to.ok_or("--to-key-id is required")?,
        token: token.ok_or("--iam-credential-file is required")?,
        dry_run,
    })
}

/// A credential that is sealed to another key than the key of IAM.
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

/// A row that the adapter could not read.
#[derive(Debug)]
pub struct BadRow {
    pub scope_prn: String,
    pub credential_id: String,
}

/// One page of the list of IAM.
#[derive(Debug)]
pub struct Page {
    /// The key that this IAM seals to.
    pub recipient: KeyId,
    pub rows: Vec<Result<Candidate, BadRow>>,
    /// The cursor of the next page.
    pub next: Option<Uuid>,
}

/// The answer of IAM to one write.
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

/// The two calls of IAM that the command uses.
#[async_trait]
pub trait ResealIam: Send + Sync {
    /// The page of candidates after `cursor`.
    async fn list(&self, cursor: Option<Uuid>) -> Result<Page, Stop>;
    /// Replace the blob of `c`, when it still has `expected_key` and the generation of `c`.
    async fn reseal(&self, c: &Candidate, expected_key: KeyId, blob: Vec<u8>) -> Result<Written, Stop>;
}

/// The target key and the counts of one run.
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
            // The first list of IAM. A write run can show them here with `remaining: 0`.
            writeln!(f, "candidates at the start, for each old key id:")?;
            for (key, n) in &self.by_old_key {
                writeln!(f, "  {key}: {n}")?;
            }
        }
        Ok(())
    }
}

/// [`paigasus_model_seal::seal`], or a bad seal in a test of the self-check.
type SealFn = dyn Fn(&RecipientPublicKey, &CredentialAad<'_>, &str) -> Result<Vec<u8>, SealError> + Send + Sync;

/// Reseal each credential of IAM to the key `to`. A dry run opens each blob and writes nothing.
/// Each problem goes to `err` when it occurs.
pub async fn reseal(iam: &dyn ResealIam, ring: &KeyRing, to: KeyId, dry_run: bool, err: &mut (dyn Write + Send)) -> (Summary, Exit) {
    reseal_with(iam, ring, to, dry_run, err, &paigasus_model_seal::seal).await
}

async fn reseal_with(iam: &dyn ResealIam, ring: &KeyRing, to: KeyId, dry_run: bool, err: &mut (dyn Write + Send), seal: &SealFn) -> (Summary, Exit) {
    let mut summary = Summary::new(to, dry_run);
    // A failed write to `err` has no other place to go.
    let Some(target) = ring.public_key(&to) else {
        let _ = writeln!(err, "the key ring does not have the target key {to}");
        return (summary, Exit::BadArgs);
    };
    let exit = match run(iam, ring, target, seal, &mut summary, err).await {
        Ok(()) if summary.remaining == Some(0) => Exit::Done,
        Ok(()) => Exit::Remain,
        Err(Stop(text)) => {
            let _ = writeln!(err, "{text}");
            Exit::Stopped
        }
    };
    (summary, exit)
}

/// The first pass over all pages, and then the second list.
async fn run(iam: &dyn ResealIam, ring: &KeyRing, target: &RecipientPublicKey, seal: &SealFn, summary: &mut Summary, err: &mut (dyn Write + Send)) -> Result<(), Stop> {
    let to = target.id();
    let mut cursor = None;
    let mut seen = 0;
    loop {
        let page = list_page(iam, to, cursor).await?;
        for row in page.rows {
            seen += 1;
            let c = match row {
                Ok(c) => c,
                Err(bad) => {
                    summary.failed += 1;
                    let _ = writeln!(err, "cannot read the model credential {} of {}", bad.credential_id.escape_debug(), bad.scope_prn.escape_debug());
                    continue;
                }
            };
            let old_key = blob_key_id(&c.blob);
            let name = old_key.map_or_else(|| "unreadable".to_owned(), |k| k.to_hex());
            *summary.by_old_key.entry(name).or_default() += 1;
            match prepare(ring, target, seal, summary.dry_run, &c) {
                Ok(None) => {}
                Ok(Some((expected_key, blob))) => match iam.reseal(&c, expected_key, blob).await? {
                    Written::Resealed => summary.resealed += 1,
                    Written::Changed => summary.changed += 1,
                    Written::Gone => summary.gone += 1,
                },
                Err(reason) => {
                    summary.failed += 1;
                    let _ = writeln!(err, "cannot reseal the model credential {} of {}: {reason}", c.credential_id, c.scope_prn.escape_debug());
                }
            }
        }
        cursor = next_cursor(cursor, page.next)?;
        if cursor.is_none() {
            break;
        }
    }
    // The second list finds a credential that changed during the run.
    summary.remaining = Some(if summary.dry_run { seen } else { count(iam, to).await? });
    Ok(())
}

/// The number of rows in the full list.
async fn count(iam: &dyn ResealIam, to: KeyId) -> Result<usize, Stop> {
    let mut cursor = None;
    let mut rows = 0;
    loop {
        let page = list_page(iam, to, cursor).await?;
        rows += page.rows.len();
        cursor = next_cursor(cursor, page.next)?;
        if cursor.is_none() {
            return Ok(rows);
        }
    }
}

/// One page, from an IAM that seals to `to`. An IAM with another key would list the wrong rows.
async fn list_page(iam: &dyn ResealIam, to: KeyId, cursor: Option<Uuid>) -> Result<Page, Stop> {
    let page = iam.list(cursor).await?;
    if page.recipient != to {
        return Err(Stop(format!("IAM seals to the key {}, not to the target key {to}: the command stops", page.recipient)));
    }
    Ok(page)
}

/// `next`, when it is after `last`. Another value can make a loop with no end.
fn next_cursor(last: Option<Uuid>, next: Option<Uuid>) -> Result<Option<Uuid>, Stop> {
    match next {
        Some(n) if Some(n) <= last => Err(Stop("the page cursor of IAM does not increase: the command stops".to_owned())),
        next => Ok(next),
    }
}

/// Open the blob of `c` and seal the secret to `target`, with the generation plus 1. The result is
/// the old key id and the new blob, or `None` in a dry run. The error is a reason class. It holds no
/// data. The clear key drops when this function returns.
fn prepare(ring: &KeyRing, target: &RecipientPublicKey, seal: &SealFn, dry_run: bool, c: &Candidate) -> Result<Option<(KeyId, Vec<u8>)>, &'static str> {
    let old_key = blob_key_id(&c.blob).ok_or("format")?;
    let old = CredentialAad {
        org: c.org,
        scope: c.scope,
        credential_id: c.credential_id,
        generation: c.generation,
        provider: c.provider.as_str(),
        base_url: c.base_url.as_deref(),
    };
    let secret: Zeroizing<String> = paigasus_model_seal::open(ring, &old, &c.blob).map_err(|e| e.as_reason())?;
    if dry_run {
        return Ok(None);
    }
    let new = CredentialAad {
        generation: c.generation.checked_add(1).ok_or("generation")?,
        ..old
    };
    let blob = seal(target, &new, &secret).map_err(|_| "self_check")?;
    // The self-check: a blob that does not give the same secret back is never written.
    let again = paigasus_model_seal::open(ring, &new, &blob).map_err(|_| "self_check")?;
    if *again != *secret {
        return Err("self_check");
    }
    Ok(Some((old_key, blob)))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use paigasus_model_seal::{RecipientPublicKey, open, seal};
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

    fn copy(c: &Candidate) -> Candidate {
        Candidate {
            scope_prn: c.scope_prn.clone(),
            org: c.org,
            scope: c.scope,
            credential_id: c.credential_id,
            provider: c.provider,
            base_url: c.base_url.clone(),
            generation: c.generation,
            blob: c.blob.clone(),
        }
    }

    type Hook = Box<dyn Fn(usize, &mut State) + Send>;

    /// The IAM of the tests.
    struct State {
        rows: Vec<Candidate>,
        /// Rows that the adapter cannot read: `(id, scope PRN, credential id text)`.
        bad: Vec<(Uuid, String, String)>,
        recipient: KeyId,
        /// The recipient of one list call, by its number.
        other_recipient: Option<(usize, KeyId)>,
        /// Runs after list call `n` took its rows.
        after_list: Hook,
        /// The write call with this number gives a `Stop`.
        stop_write: Option<usize>,
        /// The `next` of each page, in place of the real one.
        fixed_next: Option<Uuid>,
        lists: usize,
        writes: usize,
    }

    struct FakeIam(Mutex<State>);

    impl FakeIam {
        fn new(rows: Vec<Candidate>) -> Self {
            Self(Mutex::new(State {
                rows,
                bad: Vec::new(),
                recipient: to(),
                other_recipient: None,
                after_list: Box::new(|_, _| {}),
                stop_write: None,
                fixed_next: None,
                lists: 0,
                writes: 0,
            }))
        }

        fn set(&self, f: impl FnOnce(&mut State)) {
            f(&mut self.0.lock().unwrap());
        }

        fn calls(&self) -> (usize, usize) {
            let s = self.0.lock().unwrap();
            (s.lists, s.writes)
        }

        fn row(&self, n: u128) -> Candidate {
            let s = self.0.lock().unwrap();
            copy(s.rows.iter().find(|c| c.credential_id == Uuid::from_u128(n)).expect("a row"))
        }
    }

    #[async_trait]
    impl ResealIam for FakeIam {
        async fn list(&self, cursor: Option<Uuid>) -> Result<Page, Stop> {
            let mut s = self.0.lock().unwrap();
            let call = s.lists;
            s.lists += 1;
            assert!(call < 20, "the command loops");
            let recipient = match s.other_recipient {
                Some((n, key)) if n == call => key,
                _ => s.recipient,
            };
            let mut all: Vec<(Uuid, Result<Candidate, BadRow>)> = s.rows.iter().filter(|c| blob_key_id(&c.blob) != Some(s.recipient)).map(|c| (c.credential_id, Ok(copy(c)))).collect();
            all.extend(s.bad.iter().map(|(id, prn, text)| {
                (
                    *id,
                    Err(BadRow {
                        scope_prn: prn.clone(),
                        credential_id: text.clone(),
                    }),
                )
            }));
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

        async fn reseal(&self, c: &Candidate, expected_key: KeyId, blob: Vec<u8>) -> Result<Written, Stop> {
            let mut s = self.0.lock().unwrap();
            let call = s.writes;
            s.writes += 1;
            if s.stop_write == Some(call) {
                return Err(Stop("IAM did not answer".to_owned()));
            }
            let Some(row) = s.rows.iter_mut().find(|r| r.credential_id == c.credential_id) else {
                return Ok(Written::Gone);
            };
            if blob_key_id(&row.blob) != Some(expected_key) || row.generation != c.generation {
                return Ok(Written::Changed);
            }
            row.blob = blob;
            row.generation += 1;
            Ok(Written::Resealed)
        }
    }

    async fn run(iam: &FakeIam, dry_run: bool) -> (Summary, Exit, String) {
        let mut err = Vec::new();
        let (summary, exit) = reseal(iam, &full_ring(), to(), dry_run, &mut err).await;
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

    #[tokio::test]
    async fn a_full_run_reseals_all_and_exits_0() {
        let iam = FakeIam::new(vec![candidate(1, 1), candidate(2, 1), candidate(3, 3)]);
        let (summary, exit, err) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit), ((3, 0, 0, 0, Some(0)), Exit::Done), "{err}");
        // Two pages, then the second list.
        assert_eq!(iam.calls(), (3, 3));
        for n in 1..=3 {
            assert_resealed(&iam, n);
        }
    }

    #[tokio::test]
    async fn a_second_run_finds_nothing() {
        let iam = FakeIam::new(vec![candidate(1, 1)]);
        assert_eq!(run(&iam, false).await.1, Exit::Done);
        let (summary, exit, _) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit), ((0, 0, 0, 0, Some(0)), Exit::Done));
        assert_eq!(iam.calls().1, 1);
    }

    #[tokio::test]
    async fn a_dry_run_writes_nothing() {
        let iam = FakeIam::new(vec![candidate(1, 1), candidate(2, 1), candidate(3, 3)]);
        let (summary, exit, _) = run(&iam, true).await;
        assert_eq!((counts(&summary), exit), ((0, 0, 0, 0, Some(3)), Exit::Remain));
        assert!(summary.dry_run);
        assert_eq!(iam.calls(), (2, 0));

        let empty = FakeIam::new(Vec::new());
        let (summary, exit, _) = run(&empty, true).await;
        assert_eq!((summary.remaining, exit), (Some(0), Exit::Done));
    }

    #[tokio::test]
    async fn a_dry_run_reports_a_blob_that_does_not_open() {
        let iam = FakeIam::new(vec![candidate(1, 1), candidate(2, 9)]);
        let (summary, exit, err) = run(&iam, true).await;
        assert_eq!((counts(&summary), exit), ((0, 0, 0, 1, Some(2)), Exit::Remain));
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
        assert_eq!((counts(&summary), exit), ((0, 1, 1, 0, Some(0)), Exit::Done), "{err}");
    }

    #[tokio::test]
    async fn a_blob_that_does_not_open_is_reported_and_the_run_continues() {
        let mut corrupt = candidate(2, 1);
        *corrupt.blob.last_mut().unwrap() ^= 1;
        let mut header = candidate(4, 1);
        header.blob = vec![7; 3];
        let iam = FakeIam::new(vec![candidate(1, 1), corrupt, candidate(3, 9), header, candidate(5, 1)]);
        let (summary, exit, err) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit), ((2, 0, 0, 3, Some(3)), Exit::Remain), "{err}");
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
        iam.set(|s| s.bad.push((Uuid::from_u128(1), "prn:bad\n\u{1b}[2J".to_owned(), "id\rbad".to_owned())));
        let (summary, exit, err) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit), ((1, 0, 0, 1, Some(1)), Exit::Remain), "{err}");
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
        assert_eq!((counts(&summary), exit), ((0, 0, 0, 1, Some(1)), Exit::Remain), "{err}");
        assert_eq!(iam.calls().1, 0);
    }

    #[tokio::test]
    async fn another_recipient_key_stops_the_run() {
        // The first page, the second page, the second list.
        for (call, writes, resealed) in [(0, 0, 0), (1, 2, 2), (2, 3, 3)] {
            let iam = FakeIam::new(vec![candidate(1, 1), candidate(2, 1), candidate(3, 1)]);
            iam.set(|s| s.other_recipient = Some((call, id_of(1))));
            let (summary, exit, err) = run(&iam, false).await;
            assert_eq!((counts(&summary), exit), ((resealed, 0, 0, 0, None), Exit::Stopped), "call {call}: {err}");
            assert_eq!(iam.calls(), (call + 1, writes), "call {call}");
            assert!(err.contains(&id_of(1).to_hex()) && err.contains(&to().to_hex()), "{err}");
        }
    }

    #[tokio::test]
    async fn a_missing_target_key_is_bad_args() {
        let iam = FakeIam::new(vec![candidate(1, 1)]);
        let mut err = Vec::new();
        let (summary, exit) = reseal(&iam, &ring_of(&[1]), to(), false, &mut err).await;
        assert_eq!((summary.remaining, exit), (None, Exit::BadArgs));
        assert_eq!(iam.calls(), (0, 0));
        assert!(String::from_utf8(err).unwrap().contains(&to().to_hex()));
    }

    #[tokio::test]
    async fn a_stop_ends_the_run_and_keeps_the_counts() {
        let iam = FakeIam::new(vec![candidate(1, 1), candidate(2, 1), candidate(3, 1)]);
        iam.set(|s| s.stop_write = Some(1));
        let (summary, exit, err) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit), ((1, 0, 0, 0, None), Exit::Stopped));
        assert_eq!(iam.calls(), (1, 2));
        assert!(err.contains("IAM did not answer"), "{err}");
    }

    #[tokio::test]
    async fn a_cursor_that_does_not_increase_stops_the_run() {
        for next in [Uuid::from_u128(2), Uuid::from_u128(1)] {
            let iam = FakeIam::new(vec![candidate(1, 1), candidate(2, 1), candidate(3, 1)]);
            iam.set(|s| s.fixed_next = Some(next));
            let (summary, exit, _) = run(&iam, true).await;
            assert_eq!((summary.remaining, exit), (None, Exit::Stopped));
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
        assert_eq!((counts(&summary), exit), ((1, 0, 0, 0, Some(1)), Exit::Remain), "{err}");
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
                    s.bad.push((Uuid::from_u128(3), "prn:bad".to_owned(), "bad".to_owned()));
                    s.stop_write = stop_write;
                });
                iam
            };
            let (good, bad) = (make(), make());
            let (summary, exit, err) = run(&good, false).await;
            assert!(!err.is_empty());
            let (bad_summary, bad_exit) = reseal(&bad, &full_ring(), to(), false, &mut BadWriter).await;
            assert_eq!((bad_summary.to_string(), bad_exit, bad.calls()), (summary.to_string(), exit, good.calls()));
            assert_eq!(exit, if stop_write.is_some() { Exit::Stopped } else { Exit::Remain });
        }
    }

    /// The new blob does not give the secret back, or the seal fails.
    #[tokio::test]
    async fn a_new_blob_that_fails_the_self_check_is_not_written() {
        type TestSeal = fn(&RecipientPublicKey, &CredentialAad<'_>, &str) -> Result<Vec<u8>, SealError>;
        let other_secret: TestSeal = |pk, aad, _| seal(pk, aad, "another secret");
        let other_aad: TestSeal = |pk, aad, secret| seal(pk, &CredentialAad { base_url: None, ..*aad }, secret);
        let failed: TestSeal = |_, _, _| Err(SealError::Seal);
        for bad_seal in [other_secret, other_aad, failed] {
            let iam = FakeIam::new(vec![candidate(1, 1)]);
            let mut err = Vec::new();
            let (summary, exit) = reseal_with(&iam, &full_ring(), to(), false, &mut err, &bad_seal).await;
            let err = String::from_utf8(err).unwrap();
            assert_eq!((counts(&summary), exit), ((0, 0, 0, 1, Some(1)), Exit::Remain), "{err}");
            assert_eq!(iam.calls().1, 0);
            assert!(err.contains("self_check") && !err.contains("secret"), "{err}");
        }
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
            s.bad.push((Uuid::from_u128(6), "prn:bad".to_owned(), "bad".to_owned()));
            s.stop_write = Some(3);
            s.after_list = Box::new(|n, s| {
                if n == 0 {
                    s.rows.retain(|c| c.credential_id != Uuid::from_u128(2));
                    s.rows.iter_mut().find(|c| c.credential_id == Uuid::from_u128(1)).unwrap().generation += 1;
                }
            });
        });
        let (summary, exit, err) = run(&iam, false).await;
        assert_eq!((counts(&summary), exit), ((1, 1, 1, 3, None), Exit::Stopped), "{err}");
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
