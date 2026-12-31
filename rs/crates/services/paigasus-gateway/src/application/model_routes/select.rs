// SPDX-License-Identifier: Apache-2.0

//! The route of one call (SMA-986 spec § 5.5 steps 1-5): the caller scope, the model by name in
//! the resolved set of § 5.1a, the provider against the endpoint, the state of the credential, and
//! the OpenAI routes that the model supports (SMA-1029).
//!
//! Each lookup counts `gateway_model_route_lookups_total{outcome}`:
//! - `hit`: the route is usable;
//! - `not_configured`: the caller has no model with this name;
//! - `disabled`: the model or its credential is disabled (404 or 403);
//! - `protocol_mismatch`: the provider does not fit the endpoint;
//! - `api_unsupported`: the model does not support this OpenAI route;
//! - `registry_unavailable`: the routes of the scope could not be read.
//!
//! A key scope that can call no model (root, another service) does no lookup and counts nothing.
//! No label holds an org, a model name or a key.

use metrics::counter;
use paigasus_iam_core::model_registry::{ApiSupport, CallerScope, ModelProvider, RecordState, ScopeNames, effective_api_support};
use paigasus_observability::names;
use uuid::Uuid;

use super::{ModelRouteCache, ResolvedRoute};
use crate::adapters::http::error::{GatewayError, ModelLabel};
use crate::domain::CallerContext;
use crate::domain::model_routes::{SealedSecret, caller_scope_of};

/// The API family of an endpoint. The two OpenAI routes are separate, because a model can
/// support only one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointFamily {
    /// `/v1/messages` and `/v1/messages/count_tokens`: needs `anthropic`.
    Anthropic,
    /// `/v1/chat/completions`: needs `openai` or `openai_compatible`.
    ChatCompletions,
    /// `/v1/responses`: needs `openai` or `openai_compatible`.
    Responses,
}

impl EndpointFamily {
    fn fits(self, provider: ModelProvider) -> bool {
        match self {
            Self::Anthropic => provider == ModelProvider::Anthropic,
            Self::ChatCompletions | Self::Responses => matches!(provider, ModelProvider::OpenAi | ModelProvider::OpenAiCompatible),
        }
    }

    /// Whether a model with `supported` serves this route. The setting is for OpenAI routes only.
    fn is_supported_by(self, supported: ApiSupport) -> bool {
        match self {
            Self::Anthropic => true,
            Self::ChatCompletions => supported.allows_chat_completions(),
            Self::Responses => supported.allows_responses(),
        }
    }
}

/// The route of a call. `sealed` comes from the same routes snapshot as `route`, so a flush
/// between the two reads cannot pair a new route with an old blob.
#[derive(Debug, Clone)]
pub struct Selected {
    pub route: ResolvedRoute,
    pub org: Uuid,
    pub caller: CallerScope,
    /// The sealed blob of the route's credential, or `None` when IAM sent none.
    pub sealed: Option<SealedSecret>,
    /// The team and the names of the caller scope, from the same snapshot (SMA-1122).
    pub names: ScopeNames,
}

/// Every outcome, to prime the counter.
const OUTCOMES: [&str; 6] = ["hit", "not_configured", "disabled", "protocol_mismatch", "api_unsupported", "registry_unavailable"];

/// Sets `gateway_model_route_lookups_total` to 0 for each outcome.
pub fn prime_route_lookup_metrics() {
    for outcome in OUTCOMES {
        counter!(names::GATEWAY_MODEL_ROUTE_LOOKUPS_TOTAL, "outcome" => outcome).increment(0);
    }
}

fn count(outcome: &'static str) {
    counter!(names::GATEWAY_MODEL_ROUTE_LOOKUPS_TOTAL, "outcome" => outcome).increment(1);
}

/// The route of `model` for `caller` on an endpoint of `family`.
///
/// # Errors
///
/// - 403 [`GatewayError::ModelScopeInvalid`]: the key scope is root or another service.
/// - 503 [`GatewayError::ModelRegistryUnavailable`]: the routes of the scope cannot be read.
/// - 404 [`GatewayError::ModelNotConfigured`]: no model of this name, or the model is disabled.
/// - 400 [`GatewayError::ModelProtocolMismatch`]: the provider does not fit `family`.
/// - 403 [`GatewayError::ModelCredentialDisabled`]: the credential is disabled.
/// - 400 [`GatewayError::ModelApiUnsupported`]: the model does not support the route of `family`.
pub async fn select_route(cache: &ModelRouteCache, caller: &CallerContext, model: &str, family: EndpointFamily) -> Result<Selected, GatewayError> {
    let Some(key) = caller_scope_of(&caller.scope_prn) else {
        return Err(GatewayError::ModelScopeInvalid);
    };
    let routes = match cache.scope(key).await {
        Ok(routes) => routes,
        Err(_) => {
            count("registry_unavailable");
            return Err(GatewayError::ModelRegistryUnavailable);
        }
    };
    let not_configured = GatewayError::ModelNotConfigured { model: ModelLabel::new(model) };
    let Some(route) = routes.models.get(model) else {
        count("not_configured");
        return Err(not_configured);
    };
    // A disabled model stays in the set to shadow the lower levels (C23), and is not found.
    if route.model.state != RecordState::Active {
        count("disabled");
        return Err(not_configured);
    }
    if !family.fits(route.credential.provider) {
        count("protocol_mismatch");
        return Err(GatewayError::ModelProtocolMismatch);
    }
    if route.credential.state != RecordState::Active {
        count("disabled");
        return Err(GatewayError::ModelCredentialDisabled);
    }
    // The last check, so a disabled credential keeps its 403. The provider of the credential
    // decides whether the stored value applies.
    if let Some(supported) = effective_api_support(route.credential.provider, route.model.api_support)
        && !family.is_supported_by(supported)
    {
        count("api_unsupported");
        return Err(GatewayError::ModelApiUnsupported { supported });
    }
    count("hit");
    Ok(Selected {
        route: route.clone(),
        org: key.org,
        caller: key.caller,
        sealed: routes.sealed.get(&route.credential.id).cloned(),
        names: routes.names.clone(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use chrono::Utc;
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use paigasus_iam_core::model_registry::{ApiSupport, Grantee, OwnerScope, Prices, RouteCredential, RouteGrant, RouteModel, RouteSet, resolve};
    use paigasus_proto::paigasus::iam::v1 as pb;
    use prost::Message as _;

    use super::*;
    use crate::adapters::model_source::iam::routes_from_response;
    use crate::application::model_routes::{ModelRouteSettings, NoopObserver};
    use crate::domain::Credential;
    use crate::domain::limits::SystemClock;
    use crate::domain::model_routes::{ModelRouteSource, ResolvedRoute, ScopeKey, ScopeRoutes, SourceError};
    use crate::test_support::counter;

    const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
    const TEAM: Uuid = Uuid::from_u128(0x0190a1b2_0000_7000_8000_0000000000c3);
    const CRED_ORG: Uuid = Uuid::from_u128(1);
    const CRED_TEAM: Uuid = Uuid::from_u128(2);
    const CRED_ANTHROPIC: Uuid = Uuid::from_u128(3);
    const CRED_OFF: Uuid = Uuid::from_u128(4);

    fn cred(id: Uuid, owner: OwnerScope, provider: ModelProvider, state: RecordState) -> RouteCredential {
        RouteCredential {
            id,
            owner,
            provider,
            base_url: None,
            state,
            generation: 7,
        }
    }

    fn model(name: &str, owner: OwnerScope, credential_id: Uuid, state: RecordState) -> RouteModel {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(100);
        RouteModel {
            id: Uuid::from_u128(u128::from(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))),
            owner,
            name: name.to_owned(),
            vendor_model: format!("vendor-{name}"),
            credential_id,
            state,
            max_output_tokens: 1000,
            context_window_tokens: 10_000,
            prices: Prices::default(),
            api_support: None,
            ask_stream_usage: false,
            created_at: Utc::now(),
        }
    }

    fn with_api(mut m: RouteModel, value: ApiSupport) -> RouteModel {
        m.api_support = Some(value);
        m
    }

    /// The org has `fast` (openai), `claude` (anthropic), `off` (a disabled model), `keyless`
    /// (a disabled credential) and `shadowed` (granted to the team, which has a disabled
    /// `shadowed` of its own). The team has its own `fast`. For `api_support` the org also has
    /// `chat-only`, `responses-only`, `both` (openai, the stored value of each name),
    /// `claude-responses` (anthropic with a stored `responses`) and `keyless-responses` (a disabled
    /// credential and a stored `responses`).
    fn route_set() -> RouteSet {
        let org_fast = model("fast", OwnerScope::Org, CRED_ORG, RecordState::Active);
        let shadowed = model("shadowed", OwnerScope::Org, CRED_ORG, RecordState::Active);
        let grants = vec![RouteGrant {
            model_id: shadowed.id,
            grantee: Grantee::Team(TEAM),
        }];
        RouteSet {
            org: ORG,
            credentials: vec![
                cred(CRED_ORG, OwnerScope::Org, ModelProvider::OpenAi, RecordState::Active),
                cred(CRED_TEAM, OwnerScope::Team(TEAM), ModelProvider::OpenAiCompatible, RecordState::Active),
                cred(CRED_ANTHROPIC, OwnerScope::Org, ModelProvider::Anthropic, RecordState::Active),
                cred(CRED_OFF, OwnerScope::Org, ModelProvider::OpenAi, RecordState::Disabled),
            ],
            models: vec![
                org_fast,
                shadowed,
                model("claude", OwnerScope::Org, CRED_ANTHROPIC, RecordState::Active),
                model("off", OwnerScope::Org, CRED_ORG, RecordState::Disabled),
                model("keyless", OwnerScope::Org, CRED_OFF, RecordState::Active),
                with_api(model("chat-only", OwnerScope::Org, CRED_ORG, RecordState::Active), ApiSupport::ChatCompletions),
                with_api(model("responses-only", OwnerScope::Org, CRED_ORG, RecordState::Active), ApiSupport::Responses),
                with_api(model("both", OwnerScope::Org, CRED_ORG, RecordState::Active), ApiSupport::Both),
                with_api(model("claude-responses", OwnerScope::Org, CRED_ANTHROPIC, RecordState::Active), ApiSupport::Responses),
                with_api(model("keyless-responses", OwnerScope::Org, CRED_OFF, RecordState::Active), ApiSupport::Responses),
                model("fast", OwnerScope::Team(TEAM), CRED_TEAM, RecordState::Active),
                model("shadowed", OwnerScope::Team(TEAM), CRED_TEAM, RecordState::Disabled),
            ],
            grants,
            project_teams: HashMap::new(),
            scope_names: Default::default(),
        }
    }

    /// The answer of IAM for `caller`: the real `resolve`, and the blobs.
    fn routes(caller: CallerScope) -> ScopeRoutes {
        let set = route_set();
        let models = resolve(&set, caller)
            .into_iter()
            .map(|(name, r)| {
                let route = ResolvedRoute {
                    model: r.model.clone(),
                    credential: Arc::new(r.credential.clone()),
                };
                (name.to_owned(), route)
            })
            .collect();
        let sealed = HashMap::from([(CRED_ORG, SealedSecret::new(vec![1, 2, 3])), (CRED_TEAM, SealedSecret::new(vec![4, 5]))]);
        ScopeRoutes {
            models,
            sealed,
            names: Default::default(),
        }
    }

    struct FakeSource {
        up: bool,
    }

    #[async_trait::async_trait]
    impl ModelRouteSource for FakeSource {
        async fn routes(&self, key: ScopeKey) -> Result<ScopeRoutes, SourceError> {
            if self.up { Ok(routes(key.caller)) } else { Err(SourceError::Unavailable("down".to_owned())) }
        }
    }

    fn cache(up: bool) -> Arc<ModelRouteCache> {
        ModelRouteCache::new(Arc::new(FakeSource { up }), ModelRouteSettings::default(), Arc::new(SystemClock), Arc::new(NoopObserver))
    }

    fn key(scope: &str) -> CallerContext {
        CallerContext {
            principal_prn: "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0".to_owned(),
            scope_prn: scope.to_owned(),
            credential: Credential::ApiKey { key_id: "key-1".to_owned() },
            labels: Default::default(),
        }
    }

    fn org_key() -> CallerContext {
        key(&format!("prn:pgs:iam:::organization/{ORG}"))
    }

    fn team_key() -> CallerContext {
        key(&format!("prn:pgs:iam::{ORG}:team/{TEAM}"))
    }

    /// Run `f` with a local recorder, and return its result and the count of `outcome`.
    async fn counted<T>(outcome: &str, f: impl std::future::Future<Output = T>) -> (T, u64) {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let out = f.await;
        let n = counter(&snapshotter, names::GATEWAY_MODEL_ROUTE_LOOKUPS_TOTAL, &[("outcome", outcome)]).unwrap_or(0);
        (out, n)
    }

    #[tokio::test]
    async fn a_hit_gives_the_route_and_the_blob_of_the_same_snapshot() {
        let c = cache(true);
        let (got, n) = counted("hit", select_route(&c, &org_key(), "fast", EndpointFamily::ChatCompletions)).await;
        let got = got.expect("a hit");
        assert_eq!(n, 1);
        assert_eq!(got.org, ORG);
        assert_eq!(got.caller, CallerScope::Org);
        assert_eq!(got.route.model.vendor_model, "vendor-fast");
        assert_eq!(got.route.credential.id, CRED_ORG);
        assert_eq!(got.sealed.as_ref().map(SealedSecret::as_bytes), Some(&[1u8, 2, 3][..]));
    }

    #[tokio::test]
    async fn an_unknown_model_is_not_configured_and_names_the_model() {
        let c = cache(true);
        let (got, n) = counted("not_configured", select_route(&c, &org_key(), "nope", EndpointFamily::ChatCompletions)).await;
        let err = got.unwrap_err();
        assert_eq!(n, 1);
        assert_eq!(err, GatewayError::ModelNotConfigured { model: ModelLabel::new("nope") });
        assert!(err.message().contains("nope"), "{}", err.message());
    }

    #[tokio::test]
    async fn a_disabled_model_is_not_configured() {
        let c = cache(true);
        let (got, n) = counted("disabled", select_route(&c, &org_key(), "off", EndpointFamily::ChatCompletions)).await;
        assert_eq!(got.unwrap_err(), GatewayError::ModelNotConfigured { model: ModelLabel::new("off") });
        assert_eq!(n, 1);
    }

    #[tokio::test]
    async fn a_disabled_team_model_shadows_the_granted_org_model() {
        let c = cache(true);
        let (got, n) = counted("disabled", select_route(&c, &team_key(), "shadowed", EndpointFamily::ChatCompletions)).await;
        assert!(matches!(got.unwrap_err(), GatewayError::ModelNotConfigured { .. }));
        assert_eq!(n, 1);
    }

    #[tokio::test]
    async fn a_provider_of_the_other_family_is_a_protocol_mismatch() {
        let c = cache(true);
        let (got, n) = counted("protocol_mismatch", select_route(&c, &org_key(), "claude", EndpointFamily::ChatCompletions)).await;
        assert_eq!(got.unwrap_err(), GatewayError::ModelProtocolMismatch);
        assert_eq!(n, 1);
        let (got, n) = counted("protocol_mismatch", select_route(&c, &org_key(), "fast", EndpointFamily::Anthropic)).await;
        assert_eq!(got.unwrap_err(), GatewayError::ModelProtocolMismatch);
        assert_eq!(n, 1);
        // `openai_compatible` fits the OpenAI family.
        assert!(select_route(&c, &team_key(), "fast", EndpointFamily::ChatCompletions).await.is_ok());
        assert!(select_route(&c, &org_key(), "claude", EndpointFamily::Anthropic).await.is_ok());
    }

    #[tokio::test]
    async fn a_disabled_credential_is_refused() {
        let c = cache(true);
        let (got, n) = counted("disabled", select_route(&c, &org_key(), "keyless", EndpointFamily::ChatCompletions)).await;
        assert_eq!(got.unwrap_err(), GatewayError::ModelCredentialDisabled);
        assert_eq!(n, 1);
    }

    #[tokio::test]
    async fn each_api_support_value_on_each_openai_route() {
        let c = cache(true);
        let chat = EndpointFamily::ChatCompletions;
        let responses = EndpointFamily::Responses;
        let refused = |supported| Some(GatewayError::ModelApiUnsupported { supported });
        for (name, family, want) in [
            ("chat-only", chat, None),
            ("chat-only", responses, refused(ApiSupport::ChatCompletions)),
            ("responses-only", chat, refused(ApiSupport::Responses)),
            ("responses-only", responses, None),
            ("both", chat, None),
            ("both", responses, None),
        ] {
            let got = select_route(&c, &org_key(), name, family).await;
            assert_eq!(got.err(), want, "{name} on {family:?}");
        }
    }

    #[tokio::test]
    async fn a_null_api_support_passes_both_routes() {
        let c = cache(true);
        for family in [EndpointFamily::ChatCompletions, EndpointFamily::Responses] {
            let got = select_route(&c, &org_key(), "fast", family).await.expect("a route");
            assert_eq!(got.route.model.api_support, None);
        }
    }

    #[tokio::test]
    async fn a_disabled_credential_on_an_unsupported_route_is_403() {
        let c = cache(true);
        let (got, n) = counted("disabled", select_route(&c, &org_key(), "keyless-responses", EndpointFamily::ChatCompletions)).await;
        assert_eq!(got.unwrap_err(), GatewayError::ModelCredentialDisabled);
        assert_eq!(n, 1);
    }

    #[tokio::test]
    async fn an_anthropic_model_ignores_api_support() {
        let c = cache(true);
        let (got, n) = counted("hit", select_route(&c, &org_key(), "claude-responses", EndpointFamily::Anthropic)).await;
        assert!(got.is_ok(), "{got:?}");
        assert_eq!(n, 1);
    }

    #[tokio::test]
    async fn an_unsupported_route_counts_api_unsupported() {
        let c = cache(true);
        let (got, n) = counted("api_unsupported", select_route(&c, &org_key(), "responses-only", EndpointFamily::ChatCompletions)).await;
        assert_eq!(got.unwrap_err(), GatewayError::ModelApiUnsupported { supported: ApiSupport::Responses });
        assert_eq!(n, 1);
        let (_, hits) = counted("hit", select_route(&c, &org_key(), "responses-only", EndpointFamily::ChatCompletions)).await;
        assert_eq!(hits, 0, "a refused route is not a hit");
    }

    #[tokio::test]
    async fn an_unreadable_registry_is_unavailable() {
        let c = cache(false);
        let (got, n) = counted("registry_unavailable", select_route(&c, &org_key(), "fast", EndpointFamily::ChatCompletions)).await;
        assert_eq!(got.unwrap_err(), GatewayError::ModelRegistryUnavailable);
        assert_eq!(n, 1);
    }

    #[tokio::test]
    async fn a_root_key_gets_model_scope_invalid() {
        let c = cache(true);
        let root = key("prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000");
        let (got, n) = counted("hit", select_route(&c, &root, "fast", EndpointFamily::ChatCompletions)).await;
        assert_eq!(got.unwrap_err(), GatewayError::ModelScopeInvalid);
        assert_eq!(n, 0);
        let other = key(&format!("prn:pgs:gateway:::organization/{ORG}"));
        assert_eq!(select_route(&c, &other, "fast", EndpointFamily::ChatCompletions).await.unwrap_err(), GatewayError::ModelScopeInvalid);
    }

    #[tokio::test]
    async fn a_team_key_uses_its_own_model_over_the_org_model() {
        let c = cache(true);
        let got = select_route(&c, &team_key(), "fast", EndpointFamily::ChatCompletions).await.expect("the team model");
        assert_eq!(got.caller, CallerScope::Team(TEAM));
        assert_eq!(got.route.credential.id, CRED_TEAM);
        assert_eq!(got.sealed.as_ref().map(SealedSecret::as_bytes), Some(&[4u8, 5][..]));
    }

    #[tokio::test]
    async fn an_oidc_caller_uses_the_org_scope() {
        let c = cache(true);
        let user = CallerContext {
            principal_prn: "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0".to_owned(),
            scope_prn: format!("prn:pgs:iam:::organization/{ORG}"),
            credential: Credential::Oidc,
            labels: Default::default(),
        };
        let got = select_route(&c, &user, "fast", EndpointFamily::ChatCompletions).await.expect("the org model");
        assert_eq!(got.caller, CallerScope::Org);
        assert_eq!(got.route.credential.id, CRED_ORG);
    }

    /// The checked-in answer of IAM for a project caller. The IAM test
    /// `the_encoded_scope_routes_match_the_shared_fixture` pins its bytes.
    const FIXTURE: &str = include_str!("../../../../../libs/paigasus-iam-core/src/model_registry/testdata/scope_model_routes.hex");

    fn fixture() -> pb::GetScopeModelRoutesResponse {
        let hex: String = FIXTURE.split_whitespace().collect();
        let bytes: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex")).collect();
        pb::GetScopeModelRoutesResponse::decode(bytes.as_slice()).expect("the fixture decodes")
    }

    struct FixtureSource;

    #[async_trait::async_trait]
    impl ModelRouteSource for FixtureSource {
        async fn routes(&self, key: ScopeKey) -> Result<ScopeRoutes, SourceError> {
            routes_from_response(key, fixture(), &Default::default())
        }
    }

    #[tokio::test]
    async fn the_shared_iam_fixture_selects_as_before() {
        let org = Uuid::from_u128(0x0a);
        let team = Uuid::from_u128(0x31);
        let project = Uuid::from_u128(0x41);
        let cache = ModelRouteCache::new(Arc::new(FixtureSource), ModelRouteSettings::default(), Arc::new(SystemClock), Arc::new(NoopObserver));
        let caller = key(&format!("prn:pgs:iam::{org}:project/{project}"));

        let (got, n) = counted("hit", select_route(&cache, &caller, "hit", EndpointFamily::Anthropic)).await;
        let got = got.expect("a route");
        assert_eq!(n, 1);
        assert_eq!((got.org, got.caller), (org, CallerScope::Project(project)));
        assert_eq!(got.route.model.owner, OwnerScope::Org);
        assert_eq!(got.route.credential.id, Uuid::from_u128(0xc1));
        let prices = &got.route.model.prices;
        assert_eq!(prices.input.as_ref().map(|p| p.as_str()), Some("3"));
        assert_eq!(prices.output.as_ref().map(|p| p.as_str()), Some("15.5"));
        assert_eq!((&prices.cache_read, &prices.cache_write), (&None, &None));
        assert_eq!(got.sealed.as_ref().map(SealedSecret::as_bytes), Some(&[1u8, 2, 3, 0xc1][..]));

        let (got, n) = counted("disabled", select_route(&cache, &caller, "off", EndpointFamily::Anthropic)).await;
        assert_eq!(got.unwrap_err(), GatewayError::ModelNotConfigured { model: ModelLabel::new("off") });
        assert_eq!(n, 1);
        let routes = cache
            .scope(ScopeKey {
                org,
                caller: CallerScope::Project(project),
            })
            .await
            .expect("cached");
        assert_eq!(routes.models["off"].model.owner, OwnerScope::Team(team), "the disabled team model stays and shadows");

        let got = select_route(&cache, &caller, "cred-off", EndpointFamily::Anthropic).await;
        assert_eq!(got.unwrap_err(), GatewayError::ModelCredentialDisabled);

        let got = select_route(&cache, &caller, "shadowed", EndpointFamily::ChatCompletions).await.expect("a route");
        assert_eq!(got.route.model.owner, OwnerScope::Project(project));
        assert_eq!(got.route.model.id, Uuid::from_u128(0xa4));
        assert_eq!(got.route.credential.id, Uuid::from_u128(0xc4));
        assert_eq!(got.route.credential.generation, 2);
        assert_eq!(got.route.credential.base_url.as_deref(), Some("https://llm.example.test"));
        assert_eq!(got.sealed.as_ref().map(SealedSecret::as_bytes), Some(&[1u8, 2, 3, 0xc4][..]));
    }

    #[test]
    fn priming_sets_every_outcome_to_zero() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, prime_route_lookup_metrics);
        let snapshot = snapshotter.snapshot().into_vec();
        assert!(OUTCOMES.contains(&"api_unsupported"));
        for outcome in OUTCOMES {
            let value = snapshot
                .iter()
                .find(|(k, _, _, _)| k.key().name() == names::GATEWAY_MODEL_ROUTE_LOOKUPS_TOTAL && k.key().labels().any(|l| l.key() == "outcome" && l.value() == outcome))
                .map(|(_, _, _, v)| v);
            assert!(matches!(value, Some(DebugValue::Counter(0))), "{outcome} is not primed at 0: {value:?}");
        }
    }
}
