// SPDX-License-Identifier: Apache-2.0

//! The command `paigasus-gateway model-credentials reseal` (SMA-994 § 5.5, SMA-1045 § 8.1): the clients
//! of IAM (the model credentials and the usage export targets) and of the agent host behind the port
//! [`ResealStore`], and [`run`], which reads the configuration, the keys and the tokens.
//!
//! The operator removes the old private key when the command exits with 0. So these clients drop no
//! row: a row that a client cannot read is a [`BadRow`]. A cursor or a key id that it cannot read is
//! a [`Stop`].
//!
//! The command sends the tokens of the operators, each one only to its own service. It never sends
//! `iam.service_credential_file` or `agents.host.service_credential_file`. It opens no port and starts
//! no logger, because the logger writes to stdout. The generated types of IAM show the blob in their
//! `Debug`, so no code here formats them. The types of the agent host hide it.

use std::io::Write;
use std::time::Duration;

use async_trait::async_trait;
use aws_lc_rs::constant_time::verify_slices_are_equal;
use paigasus_kernel::Prn;
use paigasus_model_seal::{KeyId, KeyRing, RecipientPublicKey, ScopeRef};
use paigasus_proto::error::{AGENTS_DOMAIN, IAM_DOMAIN};
use paigasus_proto::paigasus::agents::v1 as agents_pb;
use paigasus_proto::paigasus::agents::v1::external_agent_service_client::ExternalAgentServiceClient;
use paigasus_proto::paigasus::common::v1::ErrorReason;
use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::model_service_client::ModelServiceClient;
use paigasus_proto::paigasus::iam::v1::usage_export_service_client::UsageExportServiceClient;
use tokio::io::AsyncRead;
use tonic::metadata::{Ascii, MetadataValue};
use tonic::transport::Channel;
use tonic::{Code, Request, Response, Status};
use uuid::Uuid;

use crate::adapters::http::auth::reason_quiet;
use crate::adapters::iam::client::{build_channel, build_link_channel};
use crate::adapters::model_source::iam::provider_of;
use crate::adapters::policy_source::iam::{MAX_CREDENTIAL_BYTES, bearer_from, bearer_of, read_secret, read_service_bearer};
use crate::adapters::upstream::build_extra_ca_client;
use crate::application::model_reseal::{
    AGENT_STORE, AgentArgs, AgentCandidate, AgentPart, BadRow, Candidate, Exit, MODEL_STORE, Page, ResealArgs, ResealStore, Stop, StoreExit, StoreText, TokenSource, USAGE, USAGE_EXPORT_STORE,
    UsageExportCandidate, Written, agent_row_name, combined, model_row_name, parse_args, reseal, split_stdin_tokens, usage_export_row_name,
};
use crate::config::{GatewayConfig, IamTlsConfig};

/// How often one call is sent when the service does not answer.
const TRIES: u32 = 3;
/// The wait between two tries.
const RETRY_WAIT: Duration = Duration::from_millis(500);

/// The names of the two calls that write.
const RESEAL: &str = "ResealModelCredential";
const AGENT_RESEAL: &str = "ResealExternalAgentCredential";
const USAGE_EXPORT_LIST: &str = "ListUsageExportResealCandidates";
const USAGE_EXPORT_RESEAL: &str = "ResealUsageExportTarget";

const IAM_TOKEN: &str = "--iam-credential-file";
const AGENT_TOKEN: &str = "--agent-host-credential-file";

/// The largest stdin with two tokens: each with its label, its space and `\r\n`.
const MAX_STDIN_BYTES: usize = 2 * MAX_CREDENTIAL_BYTES + "iam \r\nagent-host \r\n".len();

type Bearer = MetadataValue<Ascii>;

/// The client of one service, with the token of the operator for this service.
struct Link<C> {
    client: C,
    bearer: Bearer,
    call_timeout: Duration,
}

type IamReseal = Link<ModelServiceClient<Channel>>;
type UsageExportReseal = Link<UsageExportServiceClient<Channel>>;
type AgentReseal = Link<ExternalAgentServiceClient<Channel>>;

impl<C: Clone> Link<C> {
    /// Send `message` with `send`. The call is sent again when the service does not answer. A second
    /// try of a write is safe: when the service did the first one, the second one says that the
    /// credential changed.
    async fn call<M, T, F>(&self, message: M, send: impl Fn(C, Request<M>) -> F) -> Result<T, Status>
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
                Err(_) => Status::deadline_exceeded("call_timeout_ms"),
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
            // The command reseals them too, so IAM adds no marker row.
            reseals_usage_export: true,
        };
        let sent = self.call(message, |mut client, request| async move { client.list_reseal_candidates(request).await }).await;
        page_of(sent.map_err(|status| iam_stop("ListResealCandidates", &status))?)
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
            Ok(_) => Err(bad_generation(MODEL_STORE.service, RESEAL)),
            Err(status) => match (status.code(), known_reason(&status, &IAM_DOMAIN)) {
                (Code::Aborted, Some(ErrorReason::ModelCredentialChanged)) => Ok(Written::Changed),
                (Code::NotFound, Some(ErrorReason::ModelCredentialNotFound)) => Ok(Written::Gone),
                _ => Err(iam_stop(RESEAL, &status)),
            },
        }
    }
}

#[async_trait]
impl ResealStore for UsageExportReseal {
    type Row = UsageExportCandidate;

    fn text(&self) -> StoreText {
        USAGE_EXPORT_STORE
    }

    async fn list(&self, cursor: Option<Uuid>) -> Result<Page<UsageExportCandidate>, Stop> {
        let message = pb::ListUsageExportResealCandidatesRequest {
            cursor: cursor.map(|c| c.to_string()).unwrap_or_default(),
            limit: 0,
        };
        let sent = self.call(message, |mut client, request| async move { client.list_usage_export_reseal_candidates(request).await }).await;
        usage_export_page_of(sent.map_err(|status| iam_stop(USAGE_EXPORT_LIST, &status))?)
    }

    async fn reseal(&self, c: &UsageExportCandidate, expected_key: KeyId, blob: Vec<u8>) -> Result<Written, Stop> {
        let message = pb::ResealUsageExportTargetRequest {
            org_prn: c.org_prn.clone(),
            target_id: c.target_id.to_string(),
            expected_generation: c.generation,
            expected_key_id: expected_key.as_bytes().to_vec().into(),
            sealed_blob: blob.into(),
        };
        let sent = self.call(message, |mut client, request| async move { client.reseal_usage_export_target(request).await }).await;
        match sent {
            Ok(answer) if Some(answer.generation) == c.generation.checked_add(1) => Ok(Written::Resealed),
            Ok(_) => Err(bad_generation(USAGE_EXPORT_STORE.service, USAGE_EXPORT_RESEAL)),
            Err(status) => match (status.code(), known_reason(&status, &IAM_DOMAIN)) {
                (Code::Aborted, Some(ErrorReason::UsageExportTargetChanged)) => Ok(Written::Changed),
                (Code::NotFound, Some(ErrorReason::UsageExportTargetNotFound)) => Ok(Written::Gone),
                _ => Err(iam_stop(USAGE_EXPORT_RESEAL, &status)),
            },
        }
    }
}

#[async_trait]
impl ResealStore for AgentReseal {
    type Row = AgentCandidate;

    fn text(&self) -> StoreText {
        AGENT_STORE
    }

    async fn list(&self, cursor: Option<Uuid>) -> Result<Page<AgentCandidate>, Stop> {
        let message = agents_pb::ListExternalAgentCredentialsToResealRequest {
            cursor: cursor.map(|c| c.to_string()).unwrap_or_default(),
            limit: 0,
        };
        let sent = self
            .call(message, |mut client, request| async move { client.list_external_agent_credentials_to_reseal(request).await })
            .await;
        agent_page_of(sent.map_err(|status| agent_stop("ListExternalAgentCredentialsToReseal", &status))?)
    }

    async fn reseal(&self, c: &AgentCandidate, expected_key: KeyId, blob: Vec<u8>) -> Result<Written, Stop> {
        let message = agents_pb::ResealExternalAgentCredentialRequest {
            agent_prn: c.agent_prn.clone(),
            expected_generation: c.generation,
            expected_key_id: expected_key.as_bytes().to_vec().into(),
            sealed_blob: blob.into(),
        };
        let sent = self.call(message, |mut client, request| async move { client.reseal_external_agent_credential(request).await }).await;
        match sent {
            Ok(answer) if Some(answer.generation) == c.generation.checked_add(1) => Ok(Written::Resealed),
            Ok(_) => Err(bad_generation(AGENT_STORE.service, AGENT_RESEAL)),
            // The agent host gives this answer also for an archived agent and for a deleted credential.
            Err(status) if status.code() == Code::Aborted && known_reason(&status, &AGENTS_DOMAIN) == Some(ErrorReason::AgentCredentialChanged) => Ok(Written::Changed),
            Err(status) => Err(agent_stop(AGENT_RESEAL, &status)),
        }
    }
}

fn bad_generation(service: &str, call: &str) -> Stop {
    Stop(format!("the answer of {service} to {call} has an unexpected generation: the command stops"))
}

/// The service did not answer, so a later try can have another result.
fn no_answer(code: Code) -> bool {
    matches!(code, Code::Unavailable | Code::DeadlineExceeded)
}

/// The reason of `status` in the error domain of the service that answered.
fn known_reason(status: &Status, domain: &str) -> Option<ErrorReason> {
    ErrorReason::from_wire_reason(&reason_quiet(status, domain)?)
}

/// The end of the run over IAM because of `status`.
fn iam_stop(call: &str, status: &Status) -> Stop {
    let hint = match (status.code(), known_reason(status, &IAM_DOMAIN)) {
        (Code::Unimplemented, Some(ErrorReason::CapabilityDisabled)) => ": the capability iam.models is off in IAM",
        (Code::Unimplemented, _) if reason_quiet(status, &IAM_DOMAIN).is_none() => ": IAM is too old and does not have this call",
        // Only a write sends a blob, so only there can the recipient key be the cause.
        (Code::InvalidArgument, Some(ErrorReason::ModelFieldInvalid)) if call == RESEAL => ": IAM can have another recipient key",
        (Code::InvalidArgument, Some(ErrorReason::UsageExportFieldInvalid)) if call == USAGE_EXPORT_RESEAL => ": IAM can have another recipient key",
        // The export calls need a role of their own (SMA-1178).
        (Code::PermissionDenied, Some(ErrorReason::Forbidden)) if call == USAGE_EXPORT_LIST || call == USAGE_EXPORT_RESEAL => ": the account needs the role usage_export_resealer at Root",
        _ => "",
    };
    stop("IAM", call, status, &IAM_DOMAIN, hint)
}

/// The end of the run over the agent host because of `status`.
fn agent_stop(call: &str, status: &Status) -> Stop {
    let hint = match (status.code(), known_reason(status, &AGENTS_DOMAIN)) {
        // Each gRPC server answers this for a service that it does not have.
        (Code::Unimplemented, _) => ": the agent host is too old and does not have this call: update the agent host. The address in agents.host.grpc_addr can also be wrong",
        (Code::InvalidArgument, Some(ErrorReason::InvalidAgentField)) if call == AGENT_RESEAL => ": the agent host can have another recipient key",
        _ => "",
    };
    stop("agent host", call, status, &AGENTS_DOMAIN, hint)
}

/// The end of a run because of `status`. The text has the code and the reason. It never has the
/// message of the status, and it has the reason only when each character is plain.
fn stop(service: &str, call: &str, status: &Status, domain: &str, hint: &str) -> Stop {
    let code = status.code();
    let plain = |r: &String| !r.is_empty() && r.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'));
    let reason = reason_quiet(status, domain).filter(plain).map(|r| format!(" ({r})")).unwrap_or_default();
    let tries = if no_answer(code) { format!(" after {TRIES} tries") } else { String::new() };
    Stop(format!("the {service} call {call} failed{tries} with {code:?}{reason}{hint}"))
}

/// The recipient key id in the answer of `service`.
fn recipient_of(service: &str, bytes: &[u8]) -> Result<KeyId, Stop> {
    let id = <[u8; 8]>::try_from(bytes).map_err(|_| Stop(format!("the recipient key id of {service} is not 8 bytes: the command stops")))?;
    Ok(KeyId::from_bytes(id))
}

/// The cursor of the next page in the answer of `service`. An empty text is the last page. A text
/// that is no cursor is an error: `None` would hide the rows of the next pages.
fn cursor_of(service: &str, text: &str) -> Result<Option<Uuid>, Stop> {
    if text.is_empty() {
        return Ok(None);
    }
    let cursor = Uuid::try_parse(text).map_err(|_| Stop(format!("the page cursor of {service} is not a UUID: the command stops")))?;
    Ok(Some(cursor))
}

fn page_of(answer: pb::ListResealCandidatesResponse) -> Result<Page<Candidate>, Stop> {
    Ok(Page {
        recipient: Some(recipient_of(MODEL_STORE.service, &answer.recipient_key_id)?),
        next: cursor_of(MODEL_STORE.service, &answer.next_cursor)?,
        rows: answer.candidates.into_iter().map(row_of).collect(),
    })
}

fn usage_export_page_of(answer: pb::ListUsageExportResealCandidatesResponse) -> Result<Page<UsageExportCandidate>, Stop> {
    Ok(Page {
        recipient: Some(recipient_of(USAGE_EXPORT_STORE.service, &answer.recipient_key_id)?),
        next: cursor_of(USAGE_EXPORT_STORE.service, &answer.next_cursor)?,
        rows: answer.candidates.into_iter().map(usage_export_row_of).collect(),
    })
}

/// The candidate of one usage export target. A row with an unset `backend` is a failed row, and
/// never a skipped one: the command cannot build its AAD.
fn usage_export_row_of(row: pb::UsageExportRoute) -> Result<UsageExportCandidate, BadRow> {
    let settings = row.settings.and_then(|s| s.backend.map(|backend| (s.endpoint, backend)));
    match (organization_of(&row.org_prn), Uuid::try_parse(&row.target_id), settings, row.sealed) {
        (Some(org), Ok(target_id), Some((endpoint, pb::usage_export_settings::Backend::Langfuse(langfuse))), Some(sealed)) if !endpoint.is_empty() => Ok(UsageExportCandidate {
            org_prn: row.org_prn,
            org,
            target_id,
            endpoint,
            kind: "langfuse",
            public_ref: Some(langfuse.public_key),
            generation: row.generation,
            blob: sealed.blob.to_vec(),
        }),
        _ => Err(BadRow {
            name: usage_export_row_name(&row.org_prn),
        }),
    }
}

/// The id of an organization PRN.
fn organization_of(text: &str) -> Option<Uuid> {
    let prn = Prn::parse(text).ok().filter(|p| p.service() == "iam" && p.resource_type() == "organization")?;
    Some(prn.resource_id())
}

fn agent_page_of(answer: agents_pb::ListExternalAgentCredentialsToResealResponse) -> Result<Page<AgentCandidate>, Stop> {
    let recipient = match answer.recipient_key_id.as_ref() {
        // The agent host has no public key setting.
        [] => None,
        bytes => Some(recipient_of(AGENT_STORE.service, bytes)?),
    };
    Ok(Page {
        recipient,
        next: cursor_of(AGENT_STORE.service, &answer.next_cursor)?,
        rows: answer.credentials.into_iter().map(agent_row_of).collect(),
    })
}

/// The candidate of one row of the agent host. The host never stores an empty URL.
fn agent_row_of(row: agents_pb::ExternalAgentCredentialToReseal) -> Result<AgentCandidate, BadRow> {
    match (agent_of(&row.agent_prn), row.sealed) {
        (Some((org, agent_id)), Some(sealed)) if !row.url.is_empty() => Ok(AgentCandidate {
            agent_prn: row.agent_prn,
            org,
            agent_id,
            url: row.url,
            generation: sealed.generation,
            blob: sealed.blob.to_vec(),
        }),
        _ => Err(BadRow { name: agent_row_name(&row.agent_prn) }),
    }
}

/// The organization and the id of an agent PRN.
fn agent_of(text: &str) -> Option<(Uuid, Uuid)> {
    let prn = Prn::parse(text).ok().filter(|p| p.service() == "agents" && p.resource_type() == "agent")?;
    Some((prn.org()?, prn.resource_id()))
}

/// The candidate of one row of IAM.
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

/// Run `model-credentials reseal` with the arguments after `reseal`. The output block of each store
/// goes to `out`, and each problem goes to `err`. A stop in one store does not prevent the other one.
pub async fn run(args: Vec<String>, stdin: impl AsyncRead + Unpin, out: &mut (dyn Write + Send), err: &mut (dyn Write + Send)) -> Exit {
    // A failed write to `out` or `err` does not change the exit code: the code tells what the stores have.
    let args = match parse_args(args) {
        Ok(args) => args,
        Err(text) => {
            let _ = writeln!(err, "error: {text}\n{USAGE}");
            return Exit::BadArgs;
        }
    };
    let Connected {
        iam,
        usage_exports,
        agents,
        ring,
        target,
    } = match connect(&args, stdin).await {
        Ok(parts) => parts,
        Err(text) => {
            let _ = writeln!(err, "error: {text}");
            return Exit::BadArgs;
        }
    };
    let model = reseal_store(&iam, &ring, &target, args.dry_run, out, err).await;
    let part = match agents {
        Some(agents) => AgentPart::Ran(reseal_store(&agents, &ring, &target, args.dry_run, out, err).await),
        None => {
            let (part, note) = if args.agents == AgentArgs::NoAgentHost {
                (AgentPart::NoAgentHost, " (--no-agent-host)")
            } else {
                let _ = writeln!(
                    err,
                    "nobody checked the credentials of the external agents: this gateway has no [agents.host]. Run the command in a gateway that has it, or give --no-agent-host when no agent host exists"
                );
                (AgentPart::NotChecked, "")
            };
            let _ = writeln!(out, "{}: not checked{note}", AGENT_STORE.heading).and_then(|()| out.flush());
            part
        }
    };
    // The order of the output: model credentials, external agent credentials, usage export targets.
    let exports = reseal_store(&usage_exports, &ring, &target, args.dry_run, out, err).await;
    combined(model, exports, part)
}

/// Run over one store and print its output block.
async fn reseal_store<S: ResealStore>(store: &S, ring: &KeyRing, target: &RecipientPublicKey, dry_run: bool, out: &mut (dyn Write + Send), err: &mut (dyn Write + Send)) -> StoreExit {
    let (summary, exit) = reseal(store, ring, target, dry_run, err).await;
    let _ = write!(out, "{}:\n{summary}", store.text().heading).and_then(|()| out.flush());
    exit
}

/// All that a run needs.
struct Connected {
    iam: IamReseal,
    /// The usage export targets: the channel and the token of `iam`.
    usage_exports: UsageExportReseal,
    /// `None` when the gateway has no `[agents.host]`.
    agents: Option<AgentReseal>,
    ring: KeyRing,
    /// The key of `--to-key-id`, from `ring`.
    target: RecipientPublicKey,
}

/// Read the configuration, the private keys and the tokens, and make the clients. It sends nothing.
/// The error text has no value of the configuration, because a value can be a credential.
async fn connect(args: &ResealArgs, stdin: impl AsyncRead + Unpin) -> Result<Connected, String> {
    let config = GatewayConfig::load().map_err(|_| "the gateway configuration does not load (the values are not shown)")?;
    // The gateway shows the warnings of the validation when it starts.
    config
        .validate()
        .map_err(|_| "the gateway configuration is not valid (the values are not shown; the gateway shows the reason when it starts)")?;
    // `[agents] enabled = false` does not count: the agent host can have credentials all the same.
    let host = config.agents.host.as_ref();
    let agent_token = match &args.agents {
        AgentArgs::NoAgentHost if host.is_some() => return Err("--no-agent-host is wrong: this gateway has [agents.host]".to_owned()),
        AgentArgs::NotGiven if host.is_some() => return Err(format!("{AGENT_TOKEN} is required: this gateway has [agents.host]")),
        AgentArgs::NoAgentHost | AgentArgs::NotGiven => None,
        AgentArgs::Token(source) => Some(source),
    };
    // This error names the path of a key file and never its bytes.
    let ring = KeyRing::load(&config.model_credentials.private_key_files).map_err(|e| format!("model_credentials.private_key_files: {e}"))?;
    let target = ring.public_key(&args.to).ok_or_else(|| format!("the key ring does not have the target key {}", args.to))?.clone();
    let (iam_bearer, agent_bearer) = read_tokens(&args.token, agent_token, stdin).await?;
    check_ca("iam", &config.iam.tls, config.iam.call_timeout_ms)?;
    if let Some(host) = host {
        check_ca("agents.host", &host.tls, host.call_timeout_ms)?;
    }
    let channel = build_channel(&config.iam).map_err(|_| "the connection settings of [iam] are not valid (the values are not shown)")?;
    let usage_exports = Link {
        client: UsageExportServiceClient::new(channel.clone()),
        bearer: iam_bearer.clone(),
        call_timeout: Duration::from_millis(config.iam.call_timeout_ms),
    };
    let iam = Link {
        client: ModelServiceClient::new(channel),
        bearer: iam_bearer,
        call_timeout: Duration::from_millis(config.iam.call_timeout_ms),
    };
    // With an agent host, the match above makes sure that there is a token.
    let agents = match host.zip(agent_bearer) {
        Some((host, bearer)) => {
            let channel =
                build_link_channel("agents.host", &host.grpc_addr, &host.tls, host.call_timeout_ms).map_err(|_| "the connection settings of [agents.host] are not valid (the values are not shown)")?;
            Some(Link {
                client: ExternalAgentServiceClient::new(channel),
                bearer,
                call_timeout: Duration::from_millis(host.call_timeout_ms),
            })
        }
        None => None,
    };
    Ok(Connected {
        iam,
        usage_exports,
        agents,
        ring,
        target,
    })
}

/// Check the CA file of the link `table`. tonic takes a file with no certificate and then trusts nothing,
/// so a trial build of a client finds a bad file before the first call. The trial build also refuses a file
/// with one bad certificate, which tonic accepts. The error has no path.
fn check_ca(table: &str, tls: &IamTlsConfig, timeout_ms: u64) -> Result<(), String> {
    let IamTlsConfig::Tls { ca_cert_path: Some(path), .. } = tls else { return Ok(()) };
    let key = format!("{table}.tls ca_cert_path");
    match build_extra_ca_client(&key, Some(path), Duration::from_millis(timeout_ms), |b| b) {
        Ok(_) => Ok(()),
        Err(_) => Err(format!(
            "the file of {key} cannot be used (the path is not shown): it must be readable, have a certificate in PEM form, and each certificate in it must be valid"
        )),
    }
}

/// The bearer values for IAM and for the agent host. It reads stdin one time at most. Two equal
/// tokens are an error: the agent host would get a token that IAM accepts for the vendor keys.
async fn read_tokens(iam: &TokenSource, agents: Option<&TokenSource>, mut stdin: impl AsyncRead + Unpin) -> Result<(Bearer, Option<Bearer>), String> {
    if let (TokenSource::Stdin, Some(TokenSource::Stdin)) = (iam, agents) {
        let text = read_secret(stdin, MAX_STDIN_BYTES).await.map_err(|detail| format!("the tokens on stdin: {detail}"))?;
        // Bytes that are not UTF-8 are not two lines, so they get the text for an empty stdin.
        let (iam, agents) = split_stdin_tokens(std::str::from_utf8(&text).unwrap_or_default())?;
        return different(token_of(IAM_TOKEN, bearer_of(iam.as_bytes()))?, Some(token_of(AGENT_TOKEN, bearer_of(agents.as_bytes()))?));
    }
    let iam = read_token(IAM_TOKEN, iam, &mut stdin).await?;
    let agents = match agents {
        Some(source) => Some(read_token(AGENT_TOKEN, source, &mut stdin).await?),
        None => None,
    };
    different(iam, agents)
}

/// The token of the argument `flag`.
async fn read_token(flag: &str, source: &TokenSource, stdin: impl AsyncRead + Unpin) -> Result<Bearer, String> {
    let read = match source {
        TokenSource::File(path) => read_service_bearer(path).await,
        TokenSource::Stdin => bearer_from(stdin).await,
    };
    token_of(flag, read)
}

/// Check the token of the argument `flag`. A token has no space. A line `iam <token>` has one, and a
/// header value permits it, so the label and the token would go to the service as one text.
fn token_of(flag: &str, read: Result<Bearer, String>) -> Result<Bearer, String> {
    let bearer = read.map_err(|detail| format!("the token of {flag}: {detail}"))?;
    let token = bearer.as_encoded_bytes().strip_prefix(b"Bearer ").unwrap_or_default();
    if token.is_empty() || token.iter().any(u8::is_ascii_whitespace) {
        return Err(format!(
            "the token of {flag}: invalid data (it has a space). A label is necessary only when both credential files are -"
        ));
    }
    Ok(bearer)
}

fn different(iam: Bearer, agents: Option<Bearer>) -> Result<(Bearer, Option<Bearer>), String> {
    let equal = |agents: &Bearer| verify_slices_are_equal(iam.as_encoded_bytes(), agents.as_encoded_bytes()).is_ok();
    if agents.as_ref().is_some_and(equal) {
        return Err(format!(
            "{IAM_TOKEN} and {AGENT_TOKEN} hold the same token: the agent host needs a token of its own (role agent_credential_resealer)"
        ));
    }
    Ok((iam, agents))
}
