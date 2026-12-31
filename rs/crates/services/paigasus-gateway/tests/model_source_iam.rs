// SPDX-License-Identifier: Apache-2.0
//! SMA-986: the IAM model route source against the shared fake `ModelService` on a loopback port.

mod support;

use std::sync::Arc;
use std::time::Duration;

use paigasus_gateway::adapters::model_source::iam::{IamModelRouteSource, MODEL_ROUTES_DECODE_LIMIT};
use paigasus_gateway::application::model_routes::{ModelRouteCache, ModelRouteSettings, NoopObserver};
use paigasus_gateway::domain::limits::SystemClock;
use paigasus_gateway::domain::model_routes::{CredentialSource, ModelRouteSource, ScopeKey, SourceError};
use paigasus_iam_core::model_registry::{ApiSupport, CallerScope, ModelProvider, OwnerScope, Prices, RecordState, ScopeNames, parse_price};
use paigasus_logging::test_support::capture_logs;
use paigasus_proto::paigasus::iam::v1 as pb;
use support::model_iam::{FakeModelIam, RoutesBuilder, org_prn, project_prn, team_prn};
use tonic::Status;
use uuid::Uuid;

const ORG: u128 = 0x0190a100_0000_7000_8000_0000000000a1;

fn id(n: u128) -> Uuid {
    Uuid::from_u128(ORG + n)
}

fn org() -> Uuid {
    Uuid::from_u128(ORG)
}

fn key(caller: CallerScope) -> ScopeKey {
    ScopeKey { org: org(), caller }
}

fn org_key() -> ScopeKey {
    key(CallerScope::Org)
}

fn credential_file(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("gateway-iam-key");
    std::fs::write(&path, content).expect("write");
    (dir, path)
}

/// The org has `fast` on an `openai_compatible` credential, granted to the project. The team of the
/// project has a disabled `slow` on a disabled credential.
fn records() -> RoutesBuilder {
    let (team, project) = (id(50), id(60));
    let mut r = RoutesBuilder::new(org());
    r.credential_raw(id(1), OwnerScope::Org, ModelProvider::OpenAiCompatible, Some("https://llm.example.test"), 3, Some(vec![1, 2, 3]));
    r.credential_raw(id(2), OwnerScope::Team(team), ModelProvider::OpenAiCompatible, Some("https://llm.example.test"), 3, Some(vec![4]));
    let fast = r.model(OwnerScope::Org, "fast", "vendor-fast", id(1));
    let slow = r.model(OwnerScope::Team(team), "slow", "vendor-slow", id(2));
    r.grant(fast, project_prn(org(), project));
    r.grant(slow, project_prn(org(), project));
    r.parent(project, team);
    r.set.credentials[1].state = RecordState::Disabled;
    r.set.models[0].prices = Prices {
        input: Some(parse_price("3.50").expect("a price")),
        output: Some(parse_price("15").expect("a price")),
        cache_read: None,
        cache_write: Some(parse_price("3.75").expect("a price")),
    };
    for m in &mut r.set.models {
        if m.name == "slow" {
            m.state = RecordState::Disabled;
        }
    }
    r
}

#[tokio::test]
async fn routes_maps_the_resolved_models_and_their_credentials() {
    let iam = FakeModelIam::start().await;
    iam.set_routes(org(), records());
    let (_dir, path) = credential_file("SERVICE-KEY\n");
    let source = IamModelRouteSource::new(iam.channel(), &path);

    let project = id(60);
    let routes = source.routes(key(CallerScope::Project(project))).await.expect("routes");
    assert_eq!(routes.models.keys().collect::<Vec<_>>(), ["fast", "slow"]);

    let fast = &routes.models["fast"];
    assert_eq!(fast.model.owner, OwnerScope::Org);
    assert_eq!(fast.model.vendor_model, "vendor-fast");
    assert_eq!(fast.model.state, RecordState::Active);
    assert_eq!(fast.model.max_output_tokens, 4096);
    assert_eq!(fast.model.context_window_tokens, 200_000);
    assert_eq!(fast.model.created_at.timestamp(), 1_700_000_000);
    let prices = &fast.model.prices;
    assert_eq!(prices.input.as_ref().map(|p| p.as_str()), Some("3.5"));
    assert_eq!(prices.output.as_ref().map(|p| p.as_str()), Some("15"));
    assert!(prices.cache_read.is_none());
    assert_eq!(prices.cache_write.as_ref().map(|p| p.as_str()), Some("3.75"));
    assert_eq!(fast.credential.id, id(1));
    assert_eq!(fast.credential.owner, OwnerScope::Org);
    assert_eq!(fast.credential.provider, ModelProvider::OpenAiCompatible);
    assert_eq!(fast.credential.base_url.as_deref(), Some("https://llm.example.test"));
    assert_eq!(fast.credential.generation, 3);

    let slow = &routes.models["slow"];
    assert_eq!(slow.model.owner, OwnerScope::Team(id(50)));
    assert_eq!(slow.model.state, RecordState::Disabled);
    assert_eq!(slow.credential.state, RecordState::Disabled);

    // Only an active credential carries a blob.
    assert_eq!(routes.sealed.len(), 1);
    assert_eq!(routes.sealed[&id(1)].as_bytes(), [1, 2, 3]);
    assert!(!format!("{routes:?}").contains("[1, 2, 3]"), "the Debug output shows no bytes");
}

/// SMA-1124: the route carries `ask_stream_usage` of the model. The pipeline acts on it (SMA-1155).
#[tokio::test]
async fn routes_maps_ask_stream_usage_of_each_model() {
    let iam = FakeModelIam::start().await;
    let mut r = RoutesBuilder::new(org());
    r.credential_raw(id(1), OwnerScope::Org, ModelProvider::OpenAi, None, 1, Some(vec![1]));
    let asks = r.model(OwnerScope::Org, "asks", "vendor-asks", id(1));
    r.model(OwnerScope::Org, "plain", "vendor-plain", id(1));
    r.ask_stream_usage(asks);
    iam.set_routes(org(), r);
    let (source, _dir) = source_over(&iam).await;

    let routes = source.routes(org_key()).await.expect("routes");

    assert!(routes.models["asks"].model.ask_stream_usage);
    assert!(!routes.models["plain"].model.ask_stream_usage);
}

/// SMA-1122: the team and the names of the scope. An older IAM sends none, and a `team_id` that is
/// no uuid does not fail the routes.
#[tokio::test]
async fn the_team_and_the_names_of_the_scope_are_read() {
    let (logs, _guard) = capture_logs();
    let project = id(60);
    let scope = key(CallerScope::Project(project));
    let named = |team_id: &str, team_name: &str, project_name: &str| {
        let mut answer = records().answer(CallerScope::Project(project));
        answer.team_id = team_id.to_owned();
        answer.team_name = team_name.to_owned();
        answer.project_name = project_name.to_owned();
        answer
    };
    let iam = FakeModelIam::start().await;
    let (source, _dir) = source_over(&iam).await;

    iam.set_answer(project_prn(org(), project), named(&id(50).to_string(), "Search", "Indexer"));
    let routes = source.routes(scope).await.expect("routes");
    assert_eq!(
        routes.names,
        ScopeNames {
            team_id: Some(id(50)),
            team_name: Some("Search".to_owned()),
            project_name: Some("Indexer".to_owned()),
        }
    );

    iam.set_answer(project_prn(org(), project), named("", "", ""));
    assert_eq!(source.routes(scope).await.expect("an older IAM").names, ScopeNames::default());

    iam.set_answer(project_prn(org(), project), named("not-a-uuid", "Search", ""));
    let routes = source.routes(scope).await.expect("a bad team id does not fail the routes");
    assert_eq!((routes.names.team_id, routes.names.team_name.as_deref()), (None, Some("Search")));
    assert!(!routes.models.is_empty());
    assert_eq!(logs.text().matches("team_id is not a UUID").count(), 1, "{}", logs.text());
    assert!(!logs.text().contains("not-a-uuid") && !logs.text().contains("Search"));
}

#[tokio::test]
async fn the_request_carries_the_scope_prn_of_each_level() {
    let iam = FakeModelIam::start().await;
    let (_dir, path) = credential_file("SERVICE-KEY\n");
    let source = IamModelRouteSource::new(iam.channel(), &path);
    for caller in [CallerScope::Org, CallerScope::Team(id(50)), CallerScope::Project(id(60))] {
        source.routes(key(caller)).await.expect("routes");
    }
    let calls = iam.calls();
    let prns: Vec<_> = calls.iter().map(|c| c.scope_prn.clone()).collect();
    assert_eq!(prns, [org_prn(org()), team_prn(org(), id(50)), project_prn(org(), id(60))]);
    assert_eq!(calls[0].authorization.as_deref(), Some("Bearer SERVICE-KEY"));
}

#[tokio::test]
async fn the_credential_file_is_read_on_every_fetch() {
    let iam = FakeModelIam::start().await;
    let (_dir, path) = credential_file("FIRST");
    let source = IamModelRouteSource::new(iam.channel(), &path);
    source.routes(org_key()).await.expect("first");
    std::fs::write(&path, "SECOND").expect("write");
    source.routes(org_key()).await.expect("second");
    let bearers: Vec<_> = iam.calls().into_iter().map(|c| c.authorization).collect();
    assert_eq!(bearers, [Some("Bearer FIRST".to_owned()), Some("Bearer SECOND".to_owned())]);
}

/// An answer of the fake with one field changed: the change reaches the decoder over gRPC.
#[tokio::test]
async fn a_malformed_answer_is_a_decode_error() {
    let iam = FakeModelIam::start().await;
    let (_dir, path) = credential_file("K");
    let source = IamModelRouteSource::new(iam.channel(), &path);
    let cases: [fn(&mut pb::GetScopeModelRoutesResponse); 8] = [
        |r| r.credentials[0].scope_prn = "not-a-prn".to_owned(),
        |r| r.models[0].scope_prn = org_prn(Uuid::from_u128(1)),
        |r| r.models[0].state = 99,
        |r| r.models[0].id = "x".to_owned(),
        |r| r.credentials[0].provider = 0,
        |r| r.models[0].prices.get_or_insert_default().input = Some("1e3".to_owned()),
        |r| r.models[0].created_at = None,
        |r| r.credentials[0].state = pb::ModelState::Unspecified as i32,
    ];
    for (i, broken) in cases.iter().enumerate() {
        let mut answer = records().answer(CallerScope::Org);
        broken(&mut answer);
        iam.set_answer(org_prn(org()), answer);
        let err = source.routes(org_key()).await.expect_err("decode");
        assert!(matches!(err, SourceError::Decode(_)), "case {i}: {err:?}");
    }
}

#[tokio::test]
async fn a_failing_iam_is_unavailable_and_the_error_holds_no_credential() {
    let iam = FakeModelIam::start().await;
    iam.fail_with(Status::unavailable("down"));
    let (_dir, path) = credential_file("TOP-SECRET-KEY");
    let err = IamModelRouteSource::new(iam.channel(), &path).routes(org_key()).await.expect_err("unavailable");
    assert!(matches!(err, SourceError::Unavailable(_)), "{err:?}");
    assert!(!format!("{err} {err:?}").contains("TOP-SECRET-KEY"), "{err:?}");
    let missing = path.with_file_name("no-such-file");
    let err = IamModelRouteSource::new(iam.channel(), &missing).routes(org_key()).await.expect_err("unavailable");
    assert!(matches!(err, SourceError::Unavailable(_)), "{err:?}");
    assert_eq!(iam.call_count(), 1, "no call without a credential");
}

/// An IAM that does not have `GetScopeModelRoutes` answers `UNIMPLEMENTED`. The log line says so,
/// so an old IAM does not look like a stopped IAM.
#[tokio::test]
async fn an_old_iam_logs_unsupported() {
    let iam = FakeModelIam::start().await;
    iam.fail_with(Status::unimplemented("unknown method"));
    let (_dir, path) = credential_file("K");
    let source = Arc::new(IamModelRouteSource::new(iam.channel(), &path));
    let project = id(60);
    let scope = key(CallerScope::Project(project));
    let err = source.routes(scope).await.expect_err("unsupported");
    assert!(matches!(err, SourceError::Unsupported), "{err:?}");

    let (logs, _guard) = paigasus_logging::test_support::capture_json("warn", None);
    // A long load timeout: a slow host must not change the kind to `timeout`.
    let settings = ModelRouteSettings {
        load_timeout: Duration::from_secs(60),
        ..ModelRouteSettings::default()
    };
    let cache = ModelRouteCache::new(source, settings, Arc::new(SystemClock), Arc::new(NoopObserver));
    assert!(cache.scope(scope).await.is_err());
    let text = logs.text();
    let line = text.lines().find(|l| l.contains("the model routes could not be loaded")).unwrap_or_else(|| panic!("no line: {text}"));
    let v: serde_json::Value = serde_json::from_str(line).expect("json");
    assert_eq!(v["fields"]["kind"], "unsupported", "{line}");
    assert_eq!(v["fields"]["org"], org().to_string(), "{line}");
    assert_eq!(v["fields"]["scope"], format!("project/{project}"), "{line}");
}

/// The answer of one caller scope can be larger than the tonic default of 4 MiB: the source decodes
/// up to `MODEL_ROUTES_DECODE_LIMIT`.
#[tokio::test]
async fn an_answer_larger_than_4_mib_decodes() {
    const BLOB: usize = 8 * 1024 * 1024;
    const _: () = assert!(BLOB < MODEL_ROUTES_DECODE_LIMIT);
    // The IAM size test relies on this value: it holds a copy of 64 MiB and proves that the largest
    // answer fits in it. A lower limit here fails the build of this test.
    const _: () = assert!(MODEL_ROUTES_DECODE_LIMIT >= 64 * 1024 * 1024);
    let iam = FakeModelIam::start().await;
    let blob = vec![0x5a; BLOB];
    let mut r = records();
    r.credential_raw(id(1), OwnerScope::Org, ModelProvider::OpenAiCompatible, None, 3, Some(blob.clone()));
    iam.set_routes(org(), r);
    let (_dir, path) = credential_file("K");
    let routes = IamModelRouteSource::new(iam.channel(), &path).routes(org_key()).await.expect("an answer of 8 MiB decodes");
    assert_eq!(routes.sealed[&id(1)].as_bytes().len(), blob.len());
}

/// The org, a team and a project each own credentials. No model uses `id(3)`.
fn owned_records() -> RoutesBuilder {
    let mut r = records();
    r.credential_raw(id(3), OwnerScope::Project(id(60)), ModelProvider::Anthropic, None, 7, Some(vec![9, 9]));
    r
}

async fn credential_source(records: RoutesBuilder) -> (FakeModelIam, IamModelRouteSource, tempfile::TempDir) {
    let iam = FakeModelIam::start().await;
    iam.set_routes(org(), records);
    let (dir, path) = credential_file("SERVICE-KEY");
    let source = IamModelRouteSource::new(iam.channel(), path);
    (iam, source, dir)
}

#[tokio::test]
async fn the_credential_of_the_requested_scope_is_found() {
    let (iam, source, _dir) = credential_source(owned_records()).await;
    let found = source.credential(org_key(), id(1)).await.expect("read").expect("the org credential");
    assert_eq!(found.credential.id, id(1));
    assert_eq!(found.credential.owner, OwnerScope::Org);
    assert_eq!(found.credential.provider, ModelProvider::OpenAiCompatible);
    assert_eq!(found.credential.base_url.as_deref(), Some("https://llm.example.test"));
    assert_eq!((found.credential.state, found.credential.generation), (RecordState::Active, 3));
    assert_eq!(found.sealed.as_ref().map(|s| s.as_bytes()), Some([1u8, 2, 3].as_slice()));
    assert!(!format!("{found:?}").contains("[1, 2, 3]"), "the Debug output shows no bytes");
    // The request names the scope that owns the key.
    let found = source.credential(key(CallerScope::Project(id(60))), id(3)).await.expect("read").expect("the project credential");
    assert_eq!(found.credential.owner, OwnerScope::Project(id(60)));
    let calls = iam.credential_reads();
    assert_eq!(
        calls.iter().map(|c| (c.scope_prn.clone(), c.credential_id.clone())).collect::<Vec<_>>(),
        [(org_prn(org()), id(1).to_string()), (project_prn(org(), id(60)), id(3).to_string())]
    );
    assert_eq!(calls[0].authorization.as_deref(), Some("Bearer SERVICE-KEY"));
    assert_eq!(iam.call_count(), 0, "no scope routes are read");
}

#[tokio::test]
async fn a_credential_that_no_model_uses_is_found() {
    let records = owned_records();
    assert!(records.set.models.iter().all(|m| m.credential_id != id(3)), "no model uses it");
    let (_iam, source, _dir) = credential_source(records).await;
    let found = source.credential(key(CallerScope::Project(id(60))), id(3)).await.expect("read").expect("found");
    assert_eq!(found.credential.generation, 7);
    assert_eq!(found.sealed.map(|s| s.as_bytes().to_vec()), Some(vec![9, 9]));
}

#[tokio::test]
async fn a_credential_of_another_owner_is_none() {
    let (_iam, source, _dir) = credential_source(owned_records()).await;
    // id(1) is of the org, id(2) of the team, id(3) of the project.
    let cases = [
        (CallerScope::Team(id(50)), id(1)),
        (CallerScope::Project(id(60)), id(2)),
        (CallerScope::Org, id(2)),
        (CallerScope::Team(id(51)), id(2)),
        (CallerScope::Project(id(61)), id(3)),
    ];
    for (caller, credential) in cases {
        let got = source.credential(key(caller), credential).await.expect("read");
        assert!(got.is_none(), "{caller:?} {credential}: {got:?}");
    }
}

#[tokio::test]
async fn an_unknown_credential_id_is_none() {
    let (_iam, source, _dir) = credential_source(owned_records()).await;
    assert!(source.credential(org_key(), id(999)).await.expect("read").is_none());
}

#[tokio::test]
async fn a_disabled_credential_comes_with_no_blob() {
    let (_iam, source, _dir) = credential_source(owned_records()).await;
    let found = source.credential(key(CallerScope::Team(id(50))), id(2)).await.expect("read").expect("found");
    assert_eq!(found.credential.state, RecordState::Disabled);
    assert!(found.sealed.is_none());
}

/// The strict rules of the scope decoder apply. An answer for another id or another owner than the
/// request is an error too.
#[tokio::test]
async fn a_malformed_credential_answer_is_a_decode_error() {
    let (iam, source, _dir) = credential_source(owned_records()).await;
    let good = || owned_records().stored(CallerScope::Org, id(1)).expect("the org credential");
    let cases: [fn(&mut pb::RouteCredential); 6] = [
        |c| c.scope_prn = "not-a-prn".to_owned(),
        |c| c.scope_prn = org_prn(Uuid::from_u128(1)),
        |c| c.scope_prn = team_prn(org(), id(50)),
        |c| c.id = id(2).to_string(),
        |c| c.provider = 0,
        |c| c.state = pb::ModelState::Unspecified as i32,
    ];
    let mut answers: Vec<pb::GetRouteCredentialResponse> = cases
        .iter()
        .map(|broken| {
            let mut answer = good();
            broken(answer.credential.as_mut().expect("a credential"));
            answer
        })
        .collect();
    answers.push(pb::GetRouteCredentialResponse { credential: None });
    for (i, answer) in answers.into_iter().enumerate() {
        iam.set_credential_answer(org_prn(org()), answer);
        let got = source.credential(org_key(), id(1)).await;
        assert!(matches!(got, Err(SourceError::Decode(_))), "case {i}: {got:?}");
    }
    iam.set_credential_answer(org_prn(org()), good());
    assert!(source.credential(org_key(), id(1)).await.expect("the control").is_some());
}

/// `NOT_FOUND` is no credential. An IAM with no `GetRouteCredential` answers `UNIMPLEMENTED`: the
/// gateway does not call `GetModelRoutes` then.
#[tokio::test]
async fn a_failing_credential_read_keeps_the_kind() {
    let (iam, source, _dir) = credential_source(owned_records()).await;
    iam.fail_with(Status::not_found("model-credential-not-found"));
    assert!(source.credential(org_key(), id(1)).await.expect("not found is no error").is_none());
    iam.fail_with(Status::unavailable("down"));
    let got = source.credential(org_key(), id(1)).await;
    assert!(matches!(got, Err(SourceError::Unavailable(_))), "{got:?}");
    iam.fail_with(Status::unimplemented("unknown method"));
    let got = source.credential(org_key(), id(1)).await;
    assert!(matches!(got, Err(SourceError::Unsupported)), "{got:?}");
}

// ---- SMA-1029: the decode of `RouteModel.api_support` (D12) ------------------------------------

/// The warning of a model with an unknown `api_support` value.
const UNKNOWN_API_SUPPORT: &str = "the model has an unknown api_support value; the gateway does not route it";

/// The org has `good` and `odd` on one `openai` credential.
fn two_models() -> RoutesBuilder {
    let mut r = RoutesBuilder::new(org());
    r.credential_raw(id(1), OwnerScope::Org, ModelProvider::OpenAi, None, 1, Some(vec![1]));
    r.model(OwnerScope::Org, "good", "vendor-good", id(1));
    r.model(OwnerScope::Org, "odd", "vendor-odd", id(1));
    r
}

/// The org answer of [`two_models`], with the wire value `raw` on the model `odd`.
fn answer_with_odd(raw: i32) -> pb::GetScopeModelRoutesResponse {
    let mut answer = two_models().answer(CallerScope::Org);
    answer.models.iter_mut().find(|m| m.name == "odd").expect("odd").api_support = raw;
    answer
}

async fn source_over(iam: &FakeModelIam) -> (IamModelRouteSource, tempfile::TempDir) {
    let (dir, path) = credential_file("K");
    (IamModelRouteSource::new(iam.channel(), &path), dir)
}

#[tokio::test]
async fn a_known_api_support_decodes_to_the_value() {
    let iam = FakeModelIam::start().await;
    let (source, _dir) = source_over(&iam).await;
    for value in [ApiSupport::ChatCompletions, ApiSupport::Responses, ApiSupport::Both] {
        let mut r = two_models();
        let good = r.set.models[0].id;
        r.api_support(good, value);
        iam.set_routes(org(), r);
        let routes = source.routes(org_key()).await.expect("routes");
        assert_eq!(routes.models["good"].model.api_support, Some(value));
    }
}

#[tokio::test]
async fn an_unspecified_api_support_decodes_as_not_stored() {
    let iam = FakeModelIam::start().await;
    iam.set_answer(org_prn(org()), answer_with_odd(pb::ModelApiSupport::Unspecified as i32));
    let (source, _dir) = source_over(&iam).await;
    let routes = source.routes(org_key()).await.expect("routes");
    assert_eq!(routes.models["odd"].model.api_support, None);
}

#[tokio::test]
async fn an_old_iam_answer_with_every_value_unspecified_decodes() {
    let iam = FakeModelIam::start().await;
    let answer = records().answer(CallerScope::Project(id(60)));
    assert!(answer.models.iter().all(|m| m.api_support == 0));
    iam.set_answer(project_prn(org(), id(60)), answer);
    let (source, _dir) = source_over(&iam).await;
    let routes = source.routes(key(CallerScope::Project(id(60)))).await.expect("routes");
    assert_eq!(routes.models.keys().collect::<Vec<_>>(), ["fast", "slow"]);
    assert!(routes.models.values().all(|r| r.model.api_support.is_none()));
}

#[tokio::test]
async fn an_unknown_api_support_skips_the_model() {
    let iam = FakeModelIam::start().await;
    iam.set_answer(org_prn(org()), answer_with_odd(99));
    let (source, _dir) = source_over(&iam).await;
    let routes = source.routes(org_key()).await.expect("the other models stay");
    assert_eq!(routes.models.keys().collect::<Vec<_>>(), ["good"]);
}

#[tokio::test]
async fn an_anthropic_route_model_with_unspecified_is_valid() {
    let iam = FakeModelIam::start().await;
    let mut r = RoutesBuilder::new(org());
    r.credential_raw(id(1), OwnerScope::Org, ModelProvider::Anthropic, None, 1, Some(vec![1]));
    r.model(OwnerScope::Org, "claude", "vendor-claude", id(1));
    iam.set_routes(org(), r);
    let (source, _dir) = source_over(&iam).await;
    let routes = source.routes(org_key()).await.expect("routes");
    assert_eq!(routes.models["claude"].model.api_support, None);
}

/// The org model is in the answer of every scope of the org. It gets one warning, also when
/// another scope answers without it, until an answer decodes it.
#[tokio::test]
async fn an_unknown_api_support_warns_once_until_it_decodes_again() {
    let iam = FakeModelIam::start().await;
    let (source, _dir) = source_over(&iam).await;
    let team = key(CallerScope::Team(id(50)));
    let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::WARN);
    let warnings = || logs.text().matches(UNKNOWN_API_SUPPORT).count();

    iam.set_answer(org_prn(org()), answer_with_odd(99));
    iam.set_answer(team_prn(org(), id(50)), answer_with_odd(99));
    source.routes(org_key()).await.expect("routes");
    source.routes(org_key()).await.expect("routes");
    source.routes(team).await.expect("routes");
    assert_eq!(warnings(), 1, "{}", logs.text());
    let text = logs.text();
    let line = text.lines().find(|l| l.contains(UNKNOWN_API_SUPPORT)).expect("the warning");
    assert!(line.contains("WARN") && line.contains("model=odd") && line.contains("value=99"), "{line}");
    let model_id = answer_with_odd(99).models.into_iter().find(|m| m.name == "odd").expect("odd").id;
    for field in [format!("org={}", org()), "scope=org".to_owned(), format!("model_id={model_id}")] {
        assert!(line.contains(&field), "no {field}: {line}");
    }

    // An answer of another scope that does not hold the model keeps the memory of it.
    iam.set_answer(team_prn(org(), id(50)), pb::GetScopeModelRoutesResponse::default());
    source.routes(team).await.expect("routes");
    source.routes(org_key()).await.expect("routes");
    assert_eq!(warnings(), 1, "{}", logs.text());

    iam.set_answer(org_prn(org()), answer_with_odd(pb::ModelApiSupport::Both as i32));
    source.routes(org_key()).await.expect("routes");
    iam.set_answer(org_prn(org()), answer_with_odd(99));
    source.routes(org_key()).await.expect("routes");
    source.routes(org_key()).await.expect("routes");
    assert_eq!(warnings(), 2, "{}", logs.text());
}
