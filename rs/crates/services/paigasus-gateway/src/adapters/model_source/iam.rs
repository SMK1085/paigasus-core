// SPDX-License-Identifier: Apache-2.0

//! The IAM model route source (SMA-986): the models and credentials of one caller scope, fetched
//! from `ModelService.GetScopeModelRoutes` with the gateway service credential. IAM applies the
//! grant and shadowing rules. This adapter refuses an answer that holds more than the scope can see.
//!
//! The vendor key test (SMA-995) reads one stored credential with [`CredentialSource`].
//!
//! The credential file is read on every fetch, so a rotation needs no restart. The service key and
//! the sealed blobs are never logged and never put in an error message (A1).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use paigasus_iam_core::model_registry::{CallerScope, ModelProvider, OwnerScope, Prices, RecordState, RouteCredential, RouteModel, ScopeNames, WireApiSupport, api_support_from_wire, parse_price};
use paigasus_kernel::Prn;
use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::model_service_client::ModelServiceClient;
use tonic::Request;
use tonic::metadata::{Ascii, MetadataValue};
use tonic::transport::Channel;
use uuid::Uuid;

use crate::adapters::iam::client::with_correlation;
use crate::adapters::policy_source::iam::read_service_bearer;
use crate::domain::model_routes::{CredentialSource, ModelRouteSource, ResolvedRoute, ScopeKey, ScopeRoutes, SealedSecret, SourceError, StoredCredential};

/// The largest `GetScopeModelRoutes` answer that the gateway decodes: 64 MiB.
///
/// One answer holds the routes of one caller scope: at most three owner scopes (the org, one team
/// and one project), and a credential carries its sealed blob. At the `[models]` ceilings of IAM,
/// the largest answer encodes to 41 142 000 bytes (IAM test
/// `the_routes_of_one_project_caller_fit_the_gateway_decode_limit`). The tonic default of 4 MiB is
/// too small for that. IAM's test holds a copy of this value: change both together.
pub const MODEL_ROUTES_DECODE_LIMIT: usize = 64 * 1024 * 1024;

/// Fetches the model routes from IAM.
#[derive(Debug, Clone)]
pub struct IamModelRouteSource {
    client: ModelServiceClient<Channel>,
    credential_file: PathBuf,
    unknown_api_support: Arc<UnknownApiSupport>,
}

/// The models that got the warning for an unknown `api_support` value. All scopes share it, because
/// the answers of many scopes hold the same model. An entry goes only when an answer decodes that
/// model again.
#[derive(Debug, Default)]
pub(crate) struct UnknownApiSupport(Mutex<HashSet<Uuid>>);

impl UnknownApiSupport {
    /// Records the model `id`. `true` when it has no entry yet.
    fn record(&self, id: Uuid) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(id)
    }

    fn forget(&self, id: Uuid) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
    }
}

impl IamModelRouteSource {
    /// A source over `channel`. `credential_file` holds the service credential.
    pub fn new(channel: Channel, credential_file: impl Into<PathBuf>) -> Self {
        Self {
            client: ModelServiceClient::new(channel).max_decoding_message_size(MODEL_ROUTES_DECODE_LIMIT),
            credential_file: credential_file.into(),
            unknown_api_support: Arc::default(),
        }
    }
}

impl IamModelRouteSource {
    /// The service credential, read from its file at each call.
    async fn bearer(&self) -> Result<MetadataValue<Ascii>, SourceError> {
        read_service_bearer(&self.credential_file)
            .await
            .map_err(|detail| SourceError::Unavailable(format!("service credential file: {detail}")))
    }
}

/// `message` as a request with the correlation id and the service credential.
fn service_request<T>(message: T, bearer: MetadataValue<Ascii>) -> Request<T> {
    let mut req = with_correlation(Request::new(message));
    req.metadata_mut().insert("authorization", bearer);
    req
}

fn status_error(status: &tonic::Status) -> SourceError {
    match status.code() {
        tonic::Code::Unimplemented => SourceError::Unsupported,
        code => SourceError::Unavailable(format!("iam {code:?}")),
    }
}

#[async_trait]
impl ModelRouteSource for IamModelRouteSource {
    async fn routes(&self, key: ScopeKey) -> Result<ScopeRoutes, SourceError> {
        let req = service_request(pb::GetScopeModelRoutesRequest { scope_prn: key.prn() }, self.bearer().await?);
        let resp = self.client.clone().get_scope_model_routes(req).await.map_err(|status| status_error(&status))?;
        routes_from_response(key, resp.into_inner(), &self.unknown_api_support)
    }
}

#[async_trait]
impl CredentialSource for IamModelRouteSource {
    /// One `GetRouteCredential` call. `NOT_FOUND` is `None`: IAM gives it for an id that the scope
    /// does not own, and for a scope that is not live.
    async fn credential(&self, scope: ScopeKey, id: Uuid) -> Result<Option<StoredCredential>, SourceError> {
        let message = pb::GetRouteCredentialRequest {
            scope_prn: scope.prn(),
            credential_id: id.to_string(),
        };
        let req = service_request(message, self.bearer().await?);
        match self.client.clone().get_route_credential(req).await {
            Ok(resp) => stored_from_response(scope, id, resp.into_inner()).map(Some),
            Err(status) if status.code() == tonic::Code::NotFound => Ok(None),
            Err(status) => Err(status_error(&status)),
        }
    }
}

/// The credential of `GetRouteCredential`. An answer with another id or another owner than the
/// request is a [`SourceError::Decode`].
fn stored_from_response(scope: ScopeKey, id: Uuid, r: pb::GetRouteCredentialResponse) -> Result<StoredCredential, SourceError> {
    let found = r.credential.ok_or_else(|| decode("the answer has no credential"))?;
    if uuid(&found.id, "a credential id")? != id {
        return Err(decode("the answer is for another credential id"));
    }
    let owner = owner_of(scope.org, &found.scope_prn)?;
    if owner != scope.owner() {
        return Err(decode("the answer is for another owner"));
    }
    let (credential, sealed) = credential_of(id, owner, found)?;
    Ok(StoredCredential { credential, sealed })
}

/// The credential of the row `c`, whose id and owner the caller read, and its sealed blob. The blob
/// is a copy, so it does not keep the buffer of the response alive.
fn credential_of(id: Uuid, owner: OwnerScope, c: pb::RouteCredential) -> Result<(RouteCredential, Option<SealedSecret>), SourceError> {
    let credential = RouteCredential {
        id,
        owner,
        provider: provider_of(c.provider)?,
        base_url: c.base_url,
        state: state_of(c.state)?,
        generation: c.generation,
    };
    let sealed = c.source.map(|pb::route_credential::Source::Sealed(s)| SealedSecret::new(s.blob.to_vec()));
    Ok((credential, sealed))
}

fn decode(why: &str) -> SourceError {
    SourceError::Decode(why.to_owned())
}

fn uuid(text: &str, what: &str) -> Result<Uuid, SourceError> {
    Uuid::try_parse(text).map_err(|_| SourceError::Decode(format!("{what} is not a UUID")))
}

/// The tenancy PRN `text` as `(org, resource type, resource id)`. The org must be `org`.
fn tenancy_prn(org: Uuid, text: &str, what: &str) -> Result<(String, Uuid), SourceError> {
    let prn = Prn::parse(text).map_err(|_| SourceError::Decode(format!("{what} is not a PRN")))?;
    if prn.service() != "iam" {
        return Err(SourceError::Decode(format!("{what} is not an IAM PRN")));
    }
    let owner_org = match prn.resource_type() {
        "organization" => Some(prn.resource_id()),
        _ => prn.org(),
    };
    if owner_org != Some(org) {
        return Err(SourceError::Decode(format!("{what} belongs to another organization")));
    }
    Ok((prn.resource_type().to_owned(), prn.resource_id()))
}

fn owner_of(org: Uuid, text: &str) -> Result<OwnerScope, SourceError> {
    match tenancy_prn(org, text, "scope_prn")? {
        (t, _) if t == "organization" => Ok(OwnerScope::Org),
        (t, id) if t == "team" => Ok(OwnerScope::Team(id)),
        (t, id) if t == "project" => Ok(OwnerScope::Project(id)),
        _ => Err(decode("scope_prn is not an organization, team or project")),
    }
}

/// The owner scopes that one answer holds. A caller sees the org, at most one team and at most one
/// project: the team or the project of its own scope, and for a project caller the one team that
/// the first team owner names.
struct Visible {
    org: Uuid,
    caller: CallerScope,
    team: Option<Uuid>,
}

impl Visible {
    fn new(key: ScopeKey) -> Self {
        let team = match key.caller {
            CallerScope::Team(t) => Some(t),
            CallerScope::Org | CallerScope::Project(_) => None,
        };
        Self {
            org: key.org,
            caller: key.caller,
            team,
        }
    }

    /// The owner of the scope PRN `text`, when the caller can see it.
    fn owner(&mut self, text: &str) -> Result<OwnerScope, SourceError> {
        let owner = owner_of(self.org, text)?;
        let visible = match (owner, self.caller) {
            (OwnerScope::Org, _) => true,
            (OwnerScope::Team(t), CallerScope::Team(_) | CallerScope::Project(_)) => *self.team.get_or_insert(t) == t,
            (OwnerScope::Project(p), CallerScope::Project(own)) => p == own,
            _ => false,
        };
        if visible { Ok(owner) } else { Err(decode("an owner scope is not visible to the caller")) }
    }
}

pub(crate) fn provider_of(raw: i32) -> Result<ModelProvider, SourceError> {
    match pb::ModelProvider::try_from(raw) {
        Ok(pb::ModelProvider::Anthropic) => Ok(ModelProvider::Anthropic),
        Ok(pb::ModelProvider::Openai) => Ok(ModelProvider::OpenAi),
        Ok(pb::ModelProvider::OpenaiCompatible) => Ok(ModelProvider::OpenAiCompatible),
        _ => Err(decode("the provider is unspecified or unknown")),
    }
}

pub(crate) fn state_of(raw: i32) -> Result<RecordState, SourceError> {
    match pb::ModelState::try_from(raw) {
        Ok(pb::ModelState::Active) => Ok(RecordState::Active),
        Ok(pb::ModelState::Disabled) => Ok(RecordState::Disabled),
        _ => Err(decode("the state is unspecified or unknown")),
    }
}

fn price_of(text: Option<&String>) -> Result<Option<paigasus_iam_core::model_registry::Decimal>, SourceError> {
    text.map(|t| parse_price(t).map_err(|_| decode("a price is malformed"))).transpose()
}

fn prices_of(p: Option<&pb::ModelPrices>) -> Result<Prices, SourceError> {
    let Some(p) = p else { return Ok(Prices::default()) };
    Ok(Prices {
        input: price_of(p.input.as_ref())?,
        output: price_of(p.output.as_ref())?,
        cache_read: price_of(p.cache_read.as_ref())?,
        cache_write: price_of(p.cache_write.as_ref())?,
    })
}

fn time_of(t: Option<&prost_types::Timestamp>) -> Result<DateTime<Utc>, SourceError> {
    let t = t.ok_or_else(|| decode("a model has no created_at"))?;
    let nanos = u32::try_from(t.nanos).map_err(|_| decode("created_at is out of range"))?;
    DateTime::from_timestamp(t.seconds, nanos).ok_or_else(|| decode("created_at is out of range"))
}

/// The team and the names of the scope (SMA-1122). IAM sends an empty text for a value that does
/// not apply, and an older IAM sends none. They name the scope for the usage record only, so a
/// `team_id` that is no uuid does not fail the routes.
fn scope_names(key: ScopeKey, team_id: String, team_name: String, project_name: String) -> ScopeNames {
    let team_id = text(team_id).and_then(|id| {
        let parsed = Uuid::try_parse(&id).ok();
        if parsed.is_none() {
            tracing::warn!(org = %key.org, scope = %key.label(), "team_id is not a UUID; the team is left out");
        }
        parsed
    });
    ScopeNames {
        team_id,
        team_name: text(team_name),
        project_name: text(project_name),
    }
}

/// `None` for the empty text of an absent proto field.
fn text(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

/// The routes of `GetScopeModelRoutes` for `key`. A wrong shape, an owner that the caller cannot
/// see, or a name or credential id that occurs twice is a [`SourceError::Decode`]; the text names
/// the field, never a value. A model with no usable credential is left out alone, so one bad row
/// does not stop the scope. IAM runs `resolve` first, so that must not occur. A model with an
/// unknown `api_support` value is also left out alone (D12), with one warning in `unknown`.
pub(crate) fn routes_from_response(key: ScopeKey, r: pb::GetScopeModelRoutesResponse, unknown: &UnknownApiSupport) -> Result<ScopeRoutes, SourceError> {
    let of_scope = scope_names(key, r.team_id, r.team_name, r.project_name);
    let mut visible = Visible::new(key);
    let mut credentials = HashMap::with_capacity(r.credentials.len());
    let mut sealed = HashMap::new();
    for c in r.credentials {
        let id = uuid(&c.id, "a credential id")?;
        let owner = visible.owner(&c.scope_prn)?;
        let (credential, blob) = credential_of(id, owner, c)?;
        if credentials.insert(id, Arc::new(credential)).is_some() {
            return Err(decode("a credential id occurs twice"));
        }
        if let Some(blob) = blob {
            sealed.insert(id, blob);
        }
    }
    let mut names = HashSet::with_capacity(r.models.len());
    let mut models = std::collections::BTreeMap::new();
    for m in r.models {
        let wire_api_support = api_support_from_wire(m.api_support);
        let mut model = RouteModel {
            id: uuid(&m.id, "a model id")?,
            owner: visible.owner(&m.scope_prn)?,
            name: m.name,
            vendor_model: m.vendor_model,
            credential_id: uuid(&m.credential_id, "a model credential id")?,
            state: state_of(m.state)?,
            max_output_tokens: m.max_output_tokens,
            context_window_tokens: m.context_window_tokens,
            prices: prices_of(m.prices.as_ref())?,
            api_support: None,
            ask_stream_usage: m.ask_stream_usage,
            created_at: time_of(m.created_at.as_ref())?,
        };
        if !names.insert(model.name.clone()) {
            return Err(decode("a model name occurs twice"));
        }
        model.api_support = match wire_api_support {
            WireApiSupport::NotStored => None,
            WireApiSupport::Value(value) => Some(value),
            WireApiSupport::Unknown(n) => {
                if unknown.record(model.id) {
                    tracing::warn!(org = %key.org, scope = %key.label(), model_id = %model.id, model = %model.name, value = n, "the model has an unknown api_support value; the gateway does not route it");
                }
                continue;
            }
        };
        unknown.forget(model.id);
        match credentials.get(&model.credential_id) {
            Some(credential) if credential.owner == model.owner => {
                let credential = Arc::clone(credential);
                models.insert(model.name.clone(), ResolvedRoute { model, credential });
            }
            _ => tracing::warn!(org = %key.org, scope = %key.label(), model_id = %model.id, "a model with no usable credential was left out"),
        }
    }
    Ok(ScopeRoutes { models, sealed, names: of_scope })
}

#[cfg(test)]
mod tests {
    use paigasus_iam_core::model_registry::CallerScope;

    use super::*;

    const ORG: Uuid = Uuid::from_u128(0x0a);
    const TEAM: Uuid = Uuid::from_u128(0x31);
    const OTHER_TEAM: Uuid = Uuid::from_u128(0x32);
    const PROJECT: Uuid = Uuid::from_u128(0x41);
    const OTHER_PROJECT: Uuid = Uuid::from_u128(0x42);

    fn key(caller: CallerScope) -> ScopeKey {
        ScopeKey { org: ORG, caller }
    }

    fn org_scope() -> String {
        key(CallerScope::Org).prn()
    }

    fn team_scope(team: Uuid) -> String {
        key(CallerScope::Team(team)).prn()
    }

    fn project_scope(project: Uuid) -> String {
        key(CallerScope::Project(project)).prn()
    }

    fn credential(n: u128, scope: String) -> pb::RouteCredential {
        pb::RouteCredential {
            id: Uuid::from_u128(n).to_string(),
            scope_prn: scope,
            provider: pb::ModelProvider::Openai as i32,
            base_url: None,
            state: pb::ModelState::Active as i32,
            generation: 1,
            source: Some(pb::route_credential::Source::Sealed(pb::SealedSource { blob: vec![1, 2, 3].into() })),
        }
    }

    fn model(n: u128, scope: String, name: &str, credential: u128) -> pb::RouteModel {
        pb::RouteModel {
            id: Uuid::from_u128(n).to_string(),
            scope_prn: scope,
            name: name.to_owned(),
            vendor_model: "vendor".to_owned(),
            credential_id: Uuid::from_u128(credential).to_string(),
            prices: None,
            created_at: Some(prost_types::Timestamp { seconds: 1_700_000_000, nanos: 0 }),
            max_output_tokens: 1,
            context_window_tokens: 1,
            state: pb::ModelState::Active as i32,
            api_support: 0,
            ..Default::default()
        }
    }

    /// One credential and one model of each scope.
    fn answer(owners: &[String]) -> pb::GetScopeModelRoutesResponse {
        let mut r = pb::GetScopeModelRoutesResponse::default();
        for (i, scope) in (0u128..).zip(owners) {
            r.credentials.push(credential(100 + i, scope.clone()));
            r.models.push(model(200 + i, scope.clone(), &format!("m{i}"), 100 + i));
        }
        r
    }

    fn assert_decode(caller: CallerScope, r: pb::GetScopeModelRoutesResponse, what: &str) {
        let got = routes_from_response(key(caller), r, &UnknownApiSupport::default());
        assert!(matches!(got, Err(SourceError::Decode(_))), "{what}: {got:?}");
    }

    #[test]
    fn each_caller_accepts_the_owners_it_can_see() {
        for (caller, owners) in [
            (CallerScope::Org, vec![org_scope()]),
            (CallerScope::Team(TEAM), vec![org_scope(), team_scope(TEAM)]),
            (CallerScope::Project(PROJECT), vec![org_scope(), team_scope(TEAM), project_scope(PROJECT)]),
        ] {
            let got = routes_from_response(key(caller), answer(&owners), &UnknownApiSupport::default()).expect("visible owners");
            assert_eq!(got.models.len(), owners.len(), "{caller:?}");
            assert_eq!(got.sealed.len(), owners.len(), "{caller:?}");
        }
    }

    #[test]
    fn an_owner_of_another_org_is_a_decode_error() {
        let other = ScopeKey {
            org: Uuid::from_u128(0x0b),
            caller: CallerScope::Org,
        }
        .prn();
        let mut r = answer(&[org_scope()]);
        r.models[0].scope_prn = other.clone();
        assert_decode(CallerScope::Org, r, "a model");
        let mut r = answer(&[org_scope()]);
        r.credentials[0].scope_prn = other;
        assert_decode(CallerScope::Org, r, "a credential");
    }

    #[test]
    fn a_team_owner_for_an_org_caller_is_a_decode_error() {
        assert_decode(CallerScope::Org, answer(&[org_scope(), team_scope(TEAM)]), "a team owner");
    }

    #[test]
    fn another_team_for_a_team_caller_is_a_decode_error() {
        assert_decode(CallerScope::Team(TEAM), answer(&[team_scope(OTHER_TEAM)]), "another team");
        assert_decode(CallerScope::Team(TEAM), answer(&[project_scope(PROJECT)]), "a project owner");
    }

    #[test]
    fn two_different_teams_for_a_project_caller_are_a_decode_error() {
        assert_decode(CallerScope::Project(PROJECT), answer(&[team_scope(TEAM), team_scope(OTHER_TEAM)]), "two teams");
        let mut r = answer(&[team_scope(TEAM)]);
        r.credentials[0].scope_prn = team_scope(OTHER_TEAM);
        assert_decode(CallerScope::Project(PROJECT), r, "a model and a credential of different teams");
    }

    #[test]
    fn another_project_is_a_decode_error() {
        assert_decode(CallerScope::Project(PROJECT), answer(&[project_scope(OTHER_PROJECT)]), "another project");
    }

    #[test]
    fn a_name_that_occurs_twice_is_a_decode_error() {
        let mut r = answer(&[org_scope(), team_scope(TEAM)]);
        r.models[1].name = r.models[0].name.clone();
        assert_decode(CallerScope::Team(TEAM), r, "a duplicate name");
    }

    #[test]
    fn a_credential_id_that_occurs_twice_is_a_decode_error() {
        let mut r = answer(&[org_scope()]);
        r.credentials.push(r.credentials[0].clone());
        assert_decode(CallerScope::Org, r, "a duplicate credential id");
    }

    #[test]
    fn a_model_with_a_missing_or_foreign_credential_is_left_out_alone() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let mut r = answer(&[org_scope(), team_scope(TEAM)]);
        // No credential 999. Credential 101 belongs to the team, not to the org.
        r.models.push(model(300, org_scope(), "missing", 999));
        r.models.push(model(301, org_scope(), "foreign", 101));
        let got = routes_from_response(key(CallerScope::Team(TEAM)), r, &UnknownApiSupport::default()).expect("the other models stay");
        assert_eq!(got.models.keys().collect::<Vec<_>>(), ["m0", "m1"]);
        let text = logs.text();
        for id in [300u128, 301] {
            assert!(text.contains(&Uuid::from_u128(id).to_string()), "{text}");
        }
        assert!(!text.contains("<sealed"), "{text}");
    }
}
