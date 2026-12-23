// SPDX-License-Identifier: Apache-2.0

//! The IAM model route source (SMA-986): the models, credentials and grants of one organization,
//! fetched from `ModelService.GetModelRoutes` with the gateway service credential.
//!
//! The credential file is read on every fetch, so a rotation needs no restart. The service key and
//! the sealed blobs are never logged and never put in an error message (A1).

use std::collections::HashMap;
use std::path::PathBuf;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use paigasus_iam_core::model_registry::{Grantee, ModelProvider, OwnerScope, Prices, RecordState, RouteCredential, RouteGrant, RouteModel, RouteSet, parse_price};
use paigasus_kernel::Prn;
use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::model_service_client::ModelServiceClient;
use tonic::Request;
use tonic::transport::Channel;
use uuid::Uuid;

use crate::adapters::iam::client::with_correlation;
use crate::adapters::policy_source::iam::read_service_bearer;
use crate::domain::model_routes::{ModelRouteSource, OrgRoutes, SealedSecret, SourceError};

/// The largest `GetModelRoutes` answer that the gateway decodes: 64 MiB.
///
/// IAM sends every credential, model and grant of an org in one message, and a credential carries
/// its sealed blob. At the `[models]` ceilings of IAM, the route set of ONE owner scope encodes to
/// about 35 MB (IAM test `the_route_set_of_one_scope_fits_the_gateway_decode_limit`). The tonic
/// default of 4 MiB is too small for that. The ceilings count per owner scope, so an org with many
/// scopes can still send more than this limit. SMA-1014 tracks an org-wide bound or pagination.
/// IAM's test holds a copy of this value: change both together.
pub const MODEL_ROUTES_DECODE_LIMIT: usize = 64 * 1024 * 1024;

/// Fetches the model routes from IAM.
#[derive(Debug, Clone)]
pub struct IamModelRouteSource {
    client: ModelServiceClient<Channel>,
    credential_file: PathBuf,
}

impl IamModelRouteSource {
    /// A source over `channel`. `credential_file` holds the service credential.
    pub fn new(channel: Channel, credential_file: impl Into<PathBuf>) -> Self {
        Self {
            client: ModelServiceClient::new(channel).max_decoding_message_size(MODEL_ROUTES_DECODE_LIMIT),
            credential_file: credential_file.into(),
        }
    }
}

#[async_trait]
impl ModelRouteSource for IamModelRouteSource {
    async fn routes(&self, org: Uuid) -> Result<OrgRoutes, SourceError> {
        let bearer = read_service_bearer(&self.credential_file)
            .await
            .map_err(|detail| SourceError::Unavailable(format!("service credential file: {detail}")))?;
        let org_prn = format!("prn:pgs:iam:::organization/{}", org.hyphenated());
        let mut req = with_correlation(Request::new(pb::GetModelRoutesRequest { org_prn }));
        req.metadata_mut().insert("authorization", bearer);
        let resp = self
            .client
            .clone()
            .get_model_routes(req)
            .await
            .map_err(|status| SourceError::Unavailable(format!("iam {:?}", status.code())))?;
        routes_from_response(org, resp.into_inner())
    }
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

fn grantee_of(org: Uuid, text: &str) -> Result<Grantee, SourceError> {
    match tenancy_prn(org, text, "grantee_prn")? {
        (t, id) if t == "team" => Ok(Grantee::Team(id)),
        (t, id) if t == "project" => Ok(Grantee::Project(id)),
        _ => Err(decode("grantee_prn is not a team or a project")),
    }
}

fn provider_of(raw: i32) -> Result<ModelProvider, SourceError> {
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

/// The routes of `GetModelRoutes`. A wrong shape is a [`SourceError::Decode`]; the text names the
/// field, never a value.
pub(crate) fn routes_from_response(org: Uuid, r: pb::GetModelRoutesResponse) -> Result<OrgRoutes, SourceError> {
    let mut credentials = Vec::with_capacity(r.credentials.len());
    let mut sealed = HashMap::new();
    for c in r.credentials {
        let id = uuid(&c.id, "a credential id")?;
        credentials.push(RouteCredential {
            id,
            owner: owner_of(org, &c.scope_prn)?,
            provider: provider_of(c.provider)?,
            base_url: c.base_url,
            state: state_of(c.state)?,
            generation: c.generation,
        });
        if let Some(pb::route_credential::Source::Sealed(s)) = c.source {
            sealed.insert(id, SealedSecret::new(s.blob.to_vec()));
        }
    }
    let mut models = Vec::with_capacity(r.models.len());
    for m in r.models {
        models.push(RouteModel {
            id: uuid(&m.id, "a model id")?,
            owner: owner_of(org, &m.scope_prn)?,
            name: m.name,
            vendor_model: m.vendor_model,
            credential_id: uuid(&m.credential_id, "a model credential id")?,
            state: state_of(m.state)?,
            max_output_tokens: m.max_output_tokens,
            context_window_tokens: m.context_window_tokens,
            prices: prices_of(m.prices.as_ref())?,
            created_at: time_of(m.created_at.as_ref())?,
        });
    }
    let mut grants = Vec::with_capacity(r.grants.len());
    for g in r.grants {
        grants.push(RouteGrant {
            model_id: uuid(&g.model_id, "a grant model id")?,
            grantee: grantee_of(org, &g.grantee_prn)?,
        });
    }
    let mut project_teams = HashMap::with_capacity(r.project_parents.len());
    for p in r.project_parents {
        project_teams.insert(uuid(&p.project_id, "a project id")?, uuid(&p.team_id, "a team id")?);
    }
    Ok(OrgRoutes {
        set: RouteSet {
            org,
            credentials,
            models,
            grants,
            project_teams,
        },
        sealed,
    })
}
