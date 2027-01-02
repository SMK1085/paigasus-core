// SPDX-License-Identifier: Apache-2.0

//! The route source over `AgentRouteService` of the agent host: `ListAgentRoutes` and
//! `ListAgentRouteChanges` (SMA-1175).
//!
//! The credential of this link is a key of its own (`agents.host.service_credential_file`), not the IAM
//! credential of the gateway. The file is read for each call, so a rotation needs no restart. The key is
//! never logged and never put in an error.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use aws_lc_rs::constant_time::verify_slices_are_equal;
use paigasus_kernel::Prn;
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::agent_route_service_client::AgentRouteServiceClient;
use tonic::metadata::{Ascii, MetadataValue};
use tonic::transport::Channel;
use tonic::{Code, Request, Response, Status};
use uuid::Uuid;

use super::AgentHostAddress;
use crate::adapters::iam::client::with_correlation;
use crate::adapters::policy_source::iam::read_service_bearer;
use crate::domain::agent_routes::{
    AgentProtocol, AgentRoute, AgentRouteSource, AgentSourceError, EntryPath, OrgAgentRoutes, OrgRouteChange, OrgRouteLoad, RouteChanges, RouteCursor, SealedAgentCredential,
};
use crate::domain::model_routes::SealedSecret;

/// The largest `ListAgentRoutes` answer that the gateway decodes: 8 MiB. The answer has no pages, and
/// the tonic default of 4 MiB is too small (SMA-1045).
///
/// The largest route, in bytes: PRN 95, label 64, description 2048 (512 characters of 4 bytes), URL
/// 2048, blob 4153 (4096 + 57), and tags, lengths and numbers at most 48. The total is 8456. 500
/// routes are 4 228 000 bytes. The agent host sets these limits: the 500 is the largest value of
/// `external_agents.max_per_org`, and it also limits the description to 512 characters, the URL to
/// 2048 bytes and the credential to 4096 bytes. When one of them changes, change this value too.
pub const AGENT_ROUTES_DECODE_LIMIT: usize = 8 * 1024 * 1024;

/// The credential of the link to the agent host.
#[derive(Clone)]
pub struct LinkCredential {
    /// `agents.host.service_credential_file`.
    pub file: PathBuf,
    /// `iam.service_credential_file`. The agent host sees the credential of the link, so the two must differ.
    pub iam_file: Option<PathBuf>,
}

impl LinkCredential {
    /// Read the credential now. It compares the value with the IAM credential at each read, because a rotation
    /// can change the two files after the start. When it cannot compare them, it gives no credential.
    ///
    /// # Errors
    ///
    /// A text that names the config key and the kind of the error. It holds no value and no path.
    pub async fn read(&self) -> Result<MetadataValue<Ascii>, String> {
        let own = read_service_bearer(&self.file).await.map_err(|e| format!("agents.host.service_credential_file: {e}"))?;
        if let Some(iam_file) = &self.iam_file {
            let iam = read_service_bearer(iam_file).await.map_err(|e| format!("iam.service_credential_file: {e}"))?;
            if verify_slices_are_equal(own.as_encoded_bytes(), iam.as_encoded_bytes()).is_ok() {
                return Err("agents.host.service_credential_file holds the credential of iam.service_credential_file: the agent host needs a credential of its own (role agent_gateway)".to_owned());
            }
        }
        Ok(own)
    }
}

/// Reads the routes from the agent host.
pub struct GrpcAgentRouteSource {
    client: AgentRouteServiceClient<Channel>,
    credential: LinkCredential,
    call_timeout: Duration,
    address: Arc<AgentHostAddress>,
}

impl GrpcAgentRouteSource {
    /// A source over `channel`. It makes no call before `address` is resolved.
    pub fn new(channel: Channel, credential: LinkCredential, call_timeout: Duration, address: Arc<AgentHostAddress>) -> Self {
        Self {
            client: AgentRouteServiceClient::new(channel).max_decoding_message_size(AGENT_ROUTES_DECODE_LIMIT),
            credential,
            call_timeout,
            address,
        }
    }
}

impl GrpcAgentRouteSource {
    /// Make one call with the credential of the link, the time limit and the error mapping of this link.
    async fn call<T, R, F>(&self, message: T, rpc: impl FnOnce(AgentRouteServiceClient<Channel>, Request<T>) -> F) -> Result<R, AgentSourceError>
    where
        F: Future<Output = Result<Response<R>, Status>>,
    {
        if self.address.addresses().is_none() {
            return Err(AgentSourceError::Unresolved);
        }
        let bearer = self.credential.read().await.map_err(AgentSourceError::Unavailable)?;
        let mut req = with_correlation(Request::new(message));
        req.metadata_mut().insert("authorization", bearer);
        // The timer covers the complete call: the connection, the headers, the message and the trailers.
        let answer = tokio::time::timeout(self.call_timeout, rpc(self.client.clone(), req)).await.map_err(|_| AgentSourceError::Timeout)?;
        match answer {
            Ok(resp) => Ok(resp.into_inner()),
            // The message of the status can hold text of the peer. The code is sufficient.
            Err(status) => Err(match status.code() {
                Code::Unimplemented => AgentSourceError::Unsupported,
                // tonic also gives `Unavailable` when it gets no connection.
                code @ (Code::Unavailable | Code::Unauthenticated | Code::PermissionDenied) => AgentSourceError::Unavailable(format!("agent host {code:?}")),
                code => AgentSourceError::Rejected(code.description()),
            }),
        }
    }
}

#[async_trait]
impl AgentRouteSource for GrpcAgentRouteSource {
    async fn routes(&self, org: Uuid) -> Result<OrgRouteLoad, AgentSourceError> {
        let message = pb::ListAgentRoutesRequest {
            org_prn: format!("prn:pgs:iam:::organization/{}", org.hyphenated()),
            // SMA-1045: without this, the host leaves out each agent that has a credential.
            accepts_sealed_credentials: true,
        };
        let answer = self.call(message, |mut client, req| async move { client.list_agent_routes(req).await }).await?;
        routes_from_response(org, answer)
    }

    async fn changes(&self, cursor: Option<&RouteCursor>) -> Result<RouteChanges, AgentSourceError> {
        // An empty epoch and the number 0: no cursor.
        let message = pb::ListAgentRouteChangesRequest {
            epoch: cursor.map(|c| c.epoch.clone()).unwrap_or_default(),
            after_seq: cursor.map_or(0, |c| c.seq),
        };
        let answer = self.call(message, |mut client, req| async move { client.list_agent_route_changes(req).await }).await?;
        changes_from_response(cursor, answer)
    }
}

/// The page of changes after `cursor`. As for the routes, one wrong value makes the complete answer
/// wrong: a caller that skips a change, or that moves its cursor back, would miss a change for ever.
fn changes_from_response(cursor: Option<&RouteCursor>, answer: pb::ListAgentRouteChangesResponse) -> Result<RouteChanges, AgentSourceError> {
    if answer.epoch.is_empty() {
        return Err(AgentSourceError::Decode("the changes have no epoch"));
    }
    if answer.reset && !answer.changes.is_empty() {
        return Err(AgentSourceError::Decode("a reset has changes"));
    }
    if !answer.reset && cursor.is_some_and(|c| answer.next_seq < c.seq) {
        return Err(AgentSourceError::Decode("next_seq is below the cursor"));
    }
    let changes = answer.changes.into_iter().map(org_change_of).collect::<Result<_, _>>()?;
    Ok(RouteChanges {
        epoch: answer.epoch,
        next_seq: answer.next_seq,
        changes,
        complete: answer.complete,
        reset: answer.reset,
    })
}

fn org_change_of(change: pb::AgentRouteOrgChange) -> Result<OrgRouteChange, AgentSourceError> {
    let prn = Prn::parse(&change.org_prn).map_err(|_| AgentSourceError::Decode("org_prn is not a PRN"))?;
    if prn.service() != "iam" || prn.resource_type() != "organization" {
        return Err(AgentSourceError::Decode("org_prn is not the PRN of an organization"));
    }
    if change.seq < 1 {
        return Err(AgentSourceError::Decode("a change has no number"));
    }
    Ok(OrgRouteChange {
        org: prn.resource_id(),
        seq: change.seq,
        route_seq: change.route_seq,
    })
}

/// The routes of `org`. One wrong row makes the complete answer wrong, so that the old entry stays in
/// use for its remaining time: the gateway does not guess which rows it can trust. An unknown protocol
/// or entry path is not a wrong row, because a newer agent host can send one. It permits no call.
fn routes_from_response(org: Uuid, answer: pb::ListAgentRoutesResponse) -> Result<OrgRouteLoad, AgentSourceError> {
    let mut routes = OrgAgentRoutes::default();
    for r in answer.routes {
        let entry_paths = r.entry_paths().filter_map(entry_path_of).collect::<BTreeSet<_>>();
        let protocol = match r.protocol() {
            pb::ExternalAgentProtocol::AgUi => AgentProtocol::AgUi,
            pb::ExternalAgentProtocol::Unspecified => AgentProtocol::Unknown,
        };
        let agent_id = agent_id_of(org, &r.agent_prn)?;
        if r.label.is_empty() {
            return Err(AgentSourceError::Decode("a route has no label"));
        }
        if r.url.is_empty() {
            return Err(AgentSourceError::Decode("a route has no URL"));
        }
        let added = routes.insert(AgentRoute {
            agent_id,
            label: r.label,
            description: r.description,
            url: r.url,
            protocol,
            protocol_version: r.protocol_version,
            generation: r.route_generation,
            entry_paths,
            allow_system_messages: r.allow_system_messages,
            // A present message is a credential, also with a bad blob. The open refuses that blob.
            sealed_credential: r.sealed_credential.map(|s| SealedAgentCredential {
                blob: SealedSecret::new(s.blob.into()),
                generation: s.generation,
            }),
        });
        if !added {
            return Err(AgentSourceError::Decode("a label occurs twice"));
        }
    }
    Ok(OrgRouteLoad {
        routes,
        epoch: answer.epoch,
        as_of_seq: answer.as_of_seq,
    })
}

fn entry_path_of(path: pb::AgentEntryPath) -> Option<EntryPath> {
    match path {
        pb::AgentEntryPath::Interactive => Some(EntryPath::Interactive),
        pb::AgentEntryPath::AgentCall => Some(EntryPath::AgentCall),
        pb::AgentEntryPath::Inbox => Some(EntryPath::Inbox),
        pb::AgentEntryPath::Unspecified => None,
    }
}

/// The id of the agent PRN `text`. The agent must belong to `org`.
fn agent_id_of(org: Uuid, text: &str) -> Result<Uuid, AgentSourceError> {
    let prn = Prn::parse(text).map_err(|_| AgentSourceError::Decode("agent_prn is not a PRN"))?;
    if prn.service() != "agents" || prn.resource_type() != "agent" {
        return Err(AgentSourceError::Decode("agent_prn is not the PRN of an agent"));
    }
    if prn.org() != Some(org) {
        return Err(AgentSourceError::Decode("agent_prn belongs to another organization"));
    }
    Ok(prn.resource_id())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
    const AGENT: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000b2);

    fn row() -> pb::AgentRoute {
        pb::AgentRoute {
            agent_prn: format!("prn:pgs:agents::{ORG}:agent/{AGENT}"),
            label: "Bot".to_owned(),
            description: "d".to_owned(),
            url: "https://agent.example.test/invocations".to_owned(),
            protocol: pb::ExternalAgentProtocol::AgUi as i32,
            protocol_version: String::new(),
            route_generation: 7,
            entry_paths: vec![pb::AgentEntryPath::Interactive as i32],
            allow_system_messages: true,
            sealed_credential: None,
            credential_result: 0,
        }
    }

    fn read(rows: Vec<pb::AgentRoute>) -> Result<OrgAgentRoutes, AgentSourceError> {
        routes_from_response(ORG, pb::ListAgentRoutesResponse { routes: rows, ..Default::default() }).map(|load| load.routes)
    }

    fn cursor(seq: i64) -> RouteCursor {
        RouteCursor { epoch: "e1".to_owned(), seq }
    }

    fn change() -> pb::AgentRouteOrgChange {
        pb::AgentRouteOrgChange {
            org_prn: format!("prn:pgs:iam:::organization/{ORG}"),
            seq: 8,
            route_seq: 8,
        }
    }

    fn answer() -> pb::ListAgentRouteChangesResponse {
        pb::ListAgentRouteChangesResponse {
            epoch: "e1".to_owned(),
            next_seq: 8,
            changes: vec![change()],
            complete: true,
            reset: false,
        }
    }

    #[test]
    fn a_change_with_a_bad_org_prn_makes_the_answer_a_decode_error() {
        let bad = [
            "canary".to_owned(),
            String::new(),
            format!("prn:pgs:agents:::organization/{ORG}"),
            format!("prn:pgs:iam:::root/{ORG}"),
            format!("prn:pgs:iam::{ORG}:team/{AGENT}"),
        ];
        for org_prn in bad {
            let mut a = answer();
            a.changes.push(pb::AgentRouteOrgChange { org_prn: org_prn.clone(), ..change() });
            let err = changes_from_response(Some(&cursor(7)), a).expect_err(&org_prn);
            assert!(matches!(err, AgentSourceError::Decode(_)), "{org_prn}");
            assert!(!err.to_string().contains("canary"), "{err}");
        }
    }

    #[test]
    fn a_change_with_a_number_below_one_is_a_decode_error() {
        for seq in [0, -1] {
            let mut a = answer();
            a.changes[0].seq = seq;
            assert!(matches!(changes_from_response(Some(&cursor(7)), a), Err(AgentSourceError::Decode(_))), "{seq}");
        }
        // `route_seq` 0 is an org whose first change is a reseal.
        let mut a = answer();
        a.changes[0].route_seq = 0;
        assert_eq!(changes_from_response(Some(&cursor(7)), a).expect("valid").changes[0].route_seq, 0);
    }

    #[test]
    fn an_answer_with_an_empty_epoch_is_a_decode_error() {
        let mut a = answer();
        a.epoch = String::new();
        assert!(matches!(changes_from_response(None, a), Err(AgentSourceError::Decode(_))));
    }

    #[test]
    fn a_next_seq_below_the_cursor_without_reset_is_a_decode_error() {
        assert!(matches!(changes_from_response(Some(&cursor(9)), answer()), Err(AgentSourceError::Decode(_))));
        assert!(changes_from_response(Some(&cursor(8)), answer()).is_ok(), "an equal number is valid");
        // A reset can go below the cursor: the database of the agent host was restored.
        let mut reset = answer();
        reset.changes = Vec::new();
        reset.reset = true;
        assert_eq!(changes_from_response(Some(&cursor(9)), reset).expect("a reset").next_seq, 8);
    }

    #[test]
    fn a_reset_answer_with_changes_is_a_decode_error() {
        let mut a = answer();
        a.reset = true;
        assert!(matches!(changes_from_response(Some(&cursor(7)), a), Err(AgentSourceError::Decode(_))));
    }

    fn sealed(blob: Vec<u8>, generation: i64) -> Option<pb::SealedAgentCredential> {
        Some(pb::SealedAgentCredential { blob: blob.into(), generation })
    }

    #[test]
    fn each_field_of_a_route_is_read() {
        let mut r = row();
        r.sealed_credential = sealed(vec![0x5a; 60], 3);
        let routes = read(vec![r]).expect("routes");
        let route = routes.get("bot").expect("the route");
        assert_eq!(
            **route,
            AgentRoute {
                agent_id: AGENT,
                label: "Bot".to_owned(),
                description: "d".to_owned(),
                url: "https://agent.example.test/invocations".to_owned(),
                protocol: AgentProtocol::AgUi,
                protocol_version: String::new(),
                generation: 7,
                entry_paths: BTreeSet::from([EntryPath::Interactive]),
                allow_system_messages: true,
                sealed_credential: Some(SealedAgentCredential {
                    blob: SealedSecret::new(vec![0x5a; 60]),
                    generation: 3
                }),
            }
        );
        assert!(route.permits(EntryPath::Interactive));
    }

    /// A message that is present is a credential. The open of the blob fails later, for that agent only.
    #[test]
    fn a_credential_with_a_bad_blob_is_still_a_credential() {
        let mut empty = row();
        empty.sealed_credential = sealed(Vec::new(), 1);
        let mut short = row();
        short.label = "other".to_owned();
        short.sealed_credential = sealed(vec![7; 5], 2);
        let routes = read(vec![empty, short]).expect("the answer is good");
        assert_eq!(routes.iter().count(), 2);
        assert_eq!(
            routes.get("bot").expect("the route").sealed_credential,
            Some(SealedAgentCredential {
                blob: SealedSecret::new(Vec::new()),
                generation: 1
            })
        );
        assert_eq!(
            routes.get("other").expect("the route").sealed_credential,
            Some(SealedAgentCredential {
                blob: SealedSecret::new(vec![7; 5]),
                generation: 2
            })
        );
    }

    #[test]
    fn no_message_is_no_credential() {
        let routes = read(vec![row()]).expect("routes");
        assert_eq!(routes.get("bot").expect("the route").sealed_credential, None);
    }

    #[test]
    fn an_unknown_protocol_or_path_or_an_empty_list_stays_in_the_answer_and_permits_no_call() {
        let changes: [fn(&mut pb::AgentRoute); 5] = [
            |r| r.protocol = 99,
            |r| r.protocol = 0,
            |r| r.entry_paths = vec![],
            |r| r.entry_paths = vec![0, 99],
            |r| r.entry_paths = vec![pb::AgentEntryPath::Inbox as i32],
        ];
        for (i, change) in changes.into_iter().enumerate() {
            let mut r = row();
            change(&mut r);
            let routes = read(vec![r]).expect("the answer is good");
            assert!(!routes.get("bot").expect("the route").permits(EntryPath::Interactive), "case {i}");
        }
    }

    #[test]
    fn a_wrong_row_makes_the_answer_wrong_and_the_error_shows_no_value() {
        let changes: [fn(&mut pb::AgentRoute); 6] = [
            |r| r.agent_prn = "canary".to_owned(),
            |r| r.agent_prn = format!("prn:pgs:agents::{AGENT}:agent/{AGENT}"),
            |r| r.agent_prn = format!("prn:pgs:agents::{ORG}:inbox/{AGENT}"),
            |r| r.agent_prn = format!("prn:pgs:iam::{ORG}:agent/{AGENT}"),
            |r| r.label = String::new(),
            |r| r.url = String::new(),
        ];
        for (i, change) in changes.into_iter().enumerate() {
            let mut r = row();
            change(&mut r);
            let err = read(vec![r]).expect_err("a wrong row");
            assert!(matches!(err, AgentSourceError::Decode(_)), "case {i}");
            assert!(!err.to_string().contains("canary"), "{err}");
        }
        let mut second = row();
        second.label = "BOT".to_owned();
        assert_eq!(read(vec![row(), second]), Err(AgentSourceError::Decode("a label occurs twice")));
    }
}
