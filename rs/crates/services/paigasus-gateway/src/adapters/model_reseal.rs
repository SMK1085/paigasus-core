// SPDX-License-Identifier: Apache-2.0

//! The command `paigasus-gateway model-credentials reseal` (SMA-994 § 5.5): the IAM client behind
//! the port [`ResealStore`], and [`run`], which reads the configuration, the keys and the token.
//!
//! This command does not reach the agent host yet (SMA-1045 § 8.1). So a run without `--no-agent-host`
//! never exits with 0, and `--agent-host-credential-file` is an error.
//!
//! The operator removes the old private key when the command exits with 0. So this client drops no
//! row: a row that it cannot read is a [`BadRow`]. A cursor or a key id that it cannot read is a
//! [`Stop`].
//!
//! The command sends the token of the operator, never `iam.service_credential_file`. It opens no
//! port and starts no logger, because the logger writes to stdout. The generated types
//! `ResealModelCredentialRequest`, `ListResealCandidatesResponse` and `SealedSource` show the blob
//! in their `Debug`, so no code here formats them.

use std::io::Write;
use std::time::Duration;

use async_trait::async_trait;
use paigasus_kernel::Prn;
use paigasus_model_seal::{KeyId, KeyRing, ScopeRef};
use paigasus_proto::paigasus::common::v1::ErrorReason;
use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::model_service_client::ModelServiceClient;
use tokio::io::AsyncRead;
use tonic::metadata::{Ascii, MetadataValue};
use tonic::transport::Channel;
use tonic::{Code, Request, Response, Status};
use uuid::Uuid;

use crate::adapters::http::auth::iam_reason_quiet;
use crate::adapters::iam::client::build_channel;
use crate::adapters::model_source::iam::provider_of;
use crate::adapters::policy_source::iam::{bearer_from, read_service_bearer};
use crate::application::model_reseal::{
    AgentArgs, AgentPart, BadRow, Candidate, Exit, MODEL_STORE, Page, ResealArgs, ResealStore, Stop, StoreText, TokenSource, USAGE, Written, combined, model_row_name, parse_args, reseal,
};
use crate::config::GatewayConfig;

/// How often one call is sent when IAM does not answer.
const TRIES: u32 = 3;
/// The wait between two tries.
const RETRY_WAIT: Duration = Duration::from_millis(500);

/// The name of the call that writes.
const RESEAL: &str = "ResealModelCredential";

/// The two reseal calls of IAM, with the token of the operator.
struct IamReseal {
    client: ModelServiceClient<Channel>,
    bearer: MetadataValue<Ascii>,
    call_timeout: Duration,
}

impl IamReseal {
    /// Send `message` with `send`. The call is sent again when IAM does not answer. A second try of
    /// a write is safe: when IAM did the first one, the second one gives `model-credential-changed`.
    async fn call<M, T, F>(&self, message: M, send: impl Fn(ModelServiceClient<Channel>, Request<M>) -> F) -> Result<T, Status>
    where
        M: Clone,
        F: Future<Output = Result<Response<T>, Status>>,
    {
        let mut tries = 1;
        loop {
            let mut request = Request::new(message.clone());
            request.metadata_mut().insert("authorization", self.bearer.clone());
            let status = match tokio::time::timeout(self.call_timeout, send(self.client.clone(), request)).await {
                Ok(Ok(response)) => return Ok(response.into_inner()),
                Ok(Err(status)) => status,
                Err(_) => Status::deadline_exceeded("iam.call_timeout_ms"),
            };
            if tries == TRIES || !no_answer(status.code()) {
                return Err(status);
            }
            tries += 1;
            tokio::time::sleep(RETRY_WAIT).await;
        }
    }
}

#[async_trait]
impl ResealStore for IamReseal {
    type Row = Candidate;

    fn text(&self) -> StoreText {
        MODEL_STORE
    }

    async fn list(&self, cursor: Option<Uuid>) -> Result<Page<Candidate>, Stop> {
        let message = pb::ListResealCandidatesRequest {
            cursor: cursor.map(|c| c.to_string()).unwrap_or_default(),
            limit: 0,
        };
        let sent = self.call(message, |mut client, request| async move { client.list_reseal_candidates(request).await }).await;
        page_of(sent.map_err(|status| stop("ListResealCandidates", &status))?)
    }

    async fn reseal(&self, c: &Candidate, expected_key: KeyId, blob: Vec<u8>) -> Result<Written, Stop> {
        let message = pb::ResealModelCredentialRequest {
            scope_prn: c.scope_prn.clone(),
            credential_id: c.credential_id.to_string(),
            expected_generation: c.generation,
            expected_key_id: expected_key.as_bytes().to_vec().into(),
            sealed_blob: blob.into(),
        };
        let sent = self.call(message, |mut client, request| async move { client.reseal_model_credential(request).await }).await;
        match sent {
            Ok(answer) if Some(answer.generation) == c.generation.checked_add(1) => Ok(Written::Resealed),
            Ok(_) => Err(Stop("the answer of IAM to ResealModelCredential has an unexpected generation: the command stops".to_owned())),
            Err(status) => match (status.code(), known_reason(&status)) {
                (Code::Aborted, Some(ErrorReason::ModelCredentialChanged)) => Ok(Written::Changed),
                (Code::NotFound, Some(ErrorReason::ModelCredentialNotFound)) => Ok(Written::Gone),
                _ => Err(stop(RESEAL, &status)),
            },
        }
    }
}

/// IAM did not answer, so a later try can have another result.
fn no_answer(code: Code) -> bool {
    matches!(code, Code::Unavailable | Code::DeadlineExceeded)
}

fn known_reason(status: &Status) -> Option<ErrorReason> {
    ErrorReason::from_wire_reason(&iam_reason_quiet(status)?)
}

/// The end of the run because of `status`. The text has the code and the reason. It never has the
/// message of the status, and it has the reason only when each character is plain.
fn stop(call: &str, status: &Status) -> Stop {
    let code = status.code();
    let sent = iam_reason_quiet(status);
    let plain = |r: &&String| !r.is_empty() && r.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'));
    let reason = sent.as_ref().filter(plain).map(|r| format!(" ({r})")).unwrap_or_default();
    let hint = match (code, known_reason(status)) {
        (Code::Unimplemented, Some(ErrorReason::CapabilityDisabled)) => ": the capability iam.models is off in IAM",
        (Code::Unimplemented, _) if sent.is_none() => ": IAM is too old and does not have this call",
        // Only this call sends a blob, so only here can the recipient key be the cause.
        (Code::InvalidArgument, Some(ErrorReason::ModelFieldInvalid)) if call == RESEAL => ": IAM can have another recipient key",
        _ => "",
    };
    let tries = if no_answer(code) { format!(" after {TRIES} tries") } else { String::new() };
    Stop(format!("the IAM call {call} failed{tries} with {code:?}{reason}{hint}"))
}

fn page_of(answer: pb::ListResealCandidatesResponse) -> Result<Page<Candidate>, Stop> {
    let recipient = <[u8; 8]>::try_from(answer.recipient_key_id.as_ref()).map_err(|_| Stop("the recipient key id of IAM is not 8 bytes: the command stops".to_owned()))?;
    let next = match answer.next_cursor.as_str() {
        "" => None,
        // `None` would hide the rows of the next pages.
        text => Some(Uuid::try_parse(text).map_err(|_| Stop("the page cursor of IAM is not a UUID: the command stops".to_owned()))?),
    };
    Ok(Page {
        recipient: Some(KeyId::from_bytes(recipient)),
        rows: answer.candidates.into_iter().map(row_of).collect(),
        next,
    })
}

/// The candidate of one row.
fn row_of(row: pb::ResealCandidate) -> Result<Candidate, BadRow> {
    match (Uuid::try_parse(&row.credential_id), owner_of(&row.scope_prn), provider_of(row.provider), row.sealed) {
        (Ok(credential_id), Some((org, scope)), Ok(provider), Some(sealed)) => Ok(Candidate {
            scope_prn: row.scope_prn,
            org,
            scope,
            credential_id,
            provider,
            base_url: row.base_url,
            generation: row.generation,
            blob: sealed.blob.to_vec(),
        }),
        _ => Err(BadRow {
            name: model_row_name(&row.credential_id, &row.scope_prn),
        }),
    }
}

/// The organization and the owner scope of a scope PRN. `None` for a PRN that cannot own a
/// credential, Root included.
fn owner_of(text: &str) -> Option<(Uuid, ScopeRef)> {
    let prn = Prn::parse(text).ok().filter(|p| p.service() == "iam")?;
    let id = prn.resource_id();
    match (prn.resource_type(), prn.org()) {
        ("organization", None) => Some((id, ScopeRef::Org)),
        ("team", Some(org)) => Some((org, ScopeRef::Team(id))),
        ("project", Some(org)) => Some((org, ScopeRef::Project(id))),
        _ => None,
    }
}

/// Run `model-credentials reseal` with the arguments after `reseal`. The summary goes to `out`, and
/// each problem goes to `err`.
pub async fn run(args: Vec<String>, stdin: impl AsyncRead + Unpin, out: &mut (dyn Write + Send), err: &mut (dyn Write + Send)) -> Exit {
    // A failed write to `out` or `err` does not change the exit code: the code tells what IAM has.
    let args = match parse_args(args) {
        Ok(args) => args,
        Err(text) => {
            let _ = writeln!(err, "error: {text}\n{USAGE}");
            return Exit::BadArgs;
        }
    };
    let (iam, ring) = match connect(&args, stdin).await {
        Ok(parts) => parts,
        Err(text) => {
            let _ = writeln!(err, "error: {text}");
            return Exit::BadArgs;
        }
    };
    let (summary, exit) = reseal(&iam, &ring, args.to, args.dry_run, err).await;
    let _ = write!(out, "{summary}").and_then(|()| out.flush());
    let agents = if args.agents == AgentArgs::NoAgentHost {
        AgentPart::NoAgentHost
    } else {
        let _ = writeln!(
            err,
            "nobody checked the credentials of the external agents: this command cannot do it yet. Give --no-agent-host only when no agent host exists"
        );
        AgentPart::NotChecked
    };
    combined(exit, agents)
}

/// Read the configuration, the private keys and the token, and make the client. It sends nothing.
/// The error text has no value of the configuration, because a value can be a credential.
async fn connect(args: &ResealArgs, stdin: impl AsyncRead + Unpin) -> Result<(IamReseal, KeyRing), String> {
    let config = GatewayConfig::load().map_err(|_| "the gateway configuration does not load (the values are not shown)")?;
    // The gateway shows the warnings of the validation when it starts.
    config
        .validate()
        .map_err(|_| "the gateway configuration is not valid (the values are not shown; the gateway shows the reason when it starts)")?;
    match &args.agents {
        AgentArgs::Token(_) => return Err("--agent-host-credential-file: this command cannot reseal the credentials of the external agents yet".to_owned()),
        AgentArgs::NoAgentHost if config.agents.host.is_some() => return Err("--no-agent-host is wrong: this gateway has [agents.host]".to_owned()),
        AgentArgs::NoAgentHost | AgentArgs::NotGiven => {}
    }
    // This error names the path of a key file and never its bytes.
    let ring = KeyRing::load(&config.model_credentials.private_key_files).map_err(|e| format!("model_credentials.private_key_files: {e}"))?;
    let bearer = match &args.token {
        TokenSource::File(path) => read_service_bearer(path).await,
        TokenSource::Stdin => bearer_from(stdin).await,
    }
    .map_err(|detail| format!("the token of --iam-credential-file: {detail}"))?;
    let channel = build_channel(&config.iam).map_err(|_| "the connection settings of [iam] are not valid (the values are not shown)")?;
    let iam = IamReseal {
        client: ModelServiceClient::new(channel),
        bearer,
        call_timeout: Duration::from_millis(config.iam.call_timeout_ms),
    };
    Ok((iam, ring))
}
