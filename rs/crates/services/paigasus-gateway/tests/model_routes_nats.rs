// SPDX-License-Identifier: Apache-2.0

//! SMA-986 spec 5.5: the model route cache is flushed by the IAM events on `iam.policy.>`, with
//! `iam.policy.models.changed` among them. A real `nats:2.10.14` broker and the fake IAM model service.
//!
//! The subscriber starts with `[tool_policy] enabled = false`: the cache does not depend on it.

mod support;

use std::sync::Arc;
use std::time::Duration;

use async_nats::jetstream;
use paigasus_gateway::adapters::model_source::iam::IamModelRouteSource;
use paigasus_gateway::application::model_routes::{FanOut, ModelRouteCache, ModelRouteSettings, NoopObserver};
use paigasus_gateway::application::tool_policy::Invalidate;
use paigasus_gateway::config::GatewayConfig;
use paigasus_gateway::domain::limits::SystemClock;
use paigasus_gateway::runtime::build_policy_events;
use support::model_iam::FakeModelIam;
use testcontainers_modules::nats::{Nats, NatsServerCmd};
use testcontainers_modules::testcontainers::{ContainerAsync, ImageExt};
use tokio::sync::watch;
use uuid::Uuid;

const BUDGET: Duration = Duration::from_secs(10);
const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);

async fn start_nats() -> Option<(ContainerAsync<Nats>, String)> {
    let cmd = NatsServerCmd::default().with_jetstream();
    let node = paigasus_test_docker::start_or_skip(Nats::default().with_cmd(&cmd), "model_routes_nats").await?;
    let port = paigasus_test_docker::mapped_port(&node, 4222, "model_routes_nats").await;
    let url = format!("nats://127.0.0.1:{port}");
    let js = jetstream::new(async_nats::connect(&url).await.expect("the test client connects"));
    js.create_stream(jetstream::stream::Config {
        name: "IAM_EVENTS".to_string(),
        subjects: vec!["iam.>".to_string()],
        ..Default::default()
    })
    .await
    .expect("the stream is created");
    Some((node, url))
}

/// A gateway config with the tool policy off and `[iam_events.nats]` at `url`.
#[allow(clippy::result_large_err)]
fn config(url: &str) -> GatewayConfig {
    let toml = format!("[upstream.openai]\napi_key = \"sk-test-key\"\n[iam]\nservice_credential_file = \"/run/secrets/gateway-iam-key\"\n[iam_events.nats]\nurl = \"{url}\"\n");
    let mut out = None;
    figment::Jail::expect_with(|jail| {
        jail.create_file("gateway.toml", &toml)?;
        out = Some(GatewayConfig::figment().extract::<GatewayConfig>()?);
        Ok(())
    });
    let cfg = out.expect("a config");
    assert!(!cfg.tool_policy.enabled, "the tool policy is off");
    cfg
}

fn cache(iam: &FakeModelIam, dir: &tempfile::TempDir) -> Arc<ModelRouteCache> {
    let key = dir.path().join("gateway-iam-key");
    std::fs::write(&key, "SERVICE-KEY").expect("write");
    let source = Arc::new(IamModelRouteSource::new(iam.channel(), &key));
    ModelRouteCache::new(source, ModelRouteSettings::default(), Arc::new(SystemClock), Arc::new(NoopObserver))
}

/// Wait until the fake IAM has seen `want` calls.
async fn calls_reach(iam: &FakeModelIam, want: usize, what: &str) {
    let deadline = tokio::time::Instant::now() + BUDGET;
    loop {
        if iam.call_count() >= want {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "{what}: {} calls, want {want}", iam.call_count());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Read the org until the source was called `want` times in all. A flush reaches the cache after the
/// publish, so the lookup is repeated; each lookup that finds a fresh entry makes no call.
async fn lookups_reach(cache: &ModelRouteCache, iam: &FakeModelIam, want: usize, what: &str) {
    let deadline = tokio::time::Instant::now() + BUDGET;
    loop {
        cache.org(ORG).await.expect("the fake serves");
        if iam.call_count() >= want {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "{what}: {} calls, want {want}", iam.call_count());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn events(url: &str, cache: &Arc<ModelRouteCache>, shutdown: watch::Receiver<()>) -> async_nats::Client {
    let target: Arc<dyn Invalidate> = Arc::new(FanOut(vec![Arc::clone(cache) as Arc<dyn Invalidate>]));
    let subscriber = build_policy_events(&config(url), target).await.expect("builds").expect("the nats table is set");
    let client = subscriber.client().clone();
    tokio::spawn(subscriber.run(shutdown));
    client
}

/// The first connect flushes: wait until the cache reloads on a lookup, then continue from there.
async fn settle(cache: &ModelRouteCache, iam: &FakeModelIam, client: &async_nats::Client) -> usize {
    cache.org(ORG).await.expect("first");
    client.flush().await.expect("flush");
    // The connect flush may land before or after the first load. Two lookups bring the cache to a
    // fresh entry in either order.
    tokio::time::sleep(Duration::from_millis(100)).await;
    cache.org(ORG).await.expect("second");
    iam.call_count()
}

#[tokio::test]
async fn a_message_on_iam_policy_models_changed_flushes_the_cache() {
    let Some((_node, url)) = start_nats().await else { return };
    let iam = FakeModelIam::start().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let cache = cache(&iam, &dir);
    let (_tx, rx) = watch::channel(());
    let client = events(&url, &cache, rx).await;
    let base = settle(&cache, &iam, &client).await;
    cache.org(ORG).await.expect("a fresh entry");
    assert_eq!(iam.call_count(), base, "a lookup of a fresh entry makes no call");

    let js = jetstream::new(async_nats::connect(&url).await.expect("the publisher connects"));
    js.publish("iam.policy.models.changed", "{}".into()).await.expect("publish").await.expect("ack");

    lookups_reach(&cache, &iam, base + 1, "the event flushes the cache").await;
}

#[tokio::test]
async fn a_reconnect_flushes_the_cache() {
    let Some((_node, url)) = start_nats().await else { return };
    let iam = FakeModelIam::start().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let cache = cache(&iam, &dir);
    let (_tx, rx) = watch::channel(());
    let client = events(&url, &cache, rx).await;
    let base = settle(&cache, &iam, &client).await;

    client.force_reconnect().await.expect("the reconnect is accepted");

    lookups_reach(&cache, &iam, base + 1, "the reconnect flushes the cache").await;
}

/// `[tool_policy] enabled = false` (asserted in `config`) still gives a running subscriber.
#[tokio::test]
async fn the_subscriber_starts_with_tool_policy_disabled() {
    let Some((_node, url)) = start_nats().await else { return };
    let iam = FakeModelIam::start().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let cache = cache(&iam, &dir);
    let (_tx, rx) = watch::channel(());
    let client = events(&url, &cache, rx).await;
    let base = settle(&cache, &iam, &client).await;
    calls_reach(&iam, base, "no call is lost").await;

    let js = jetstream::new(async_nats::connect(&url).await.expect("the publisher connects"));
    js.publish("iam.policy.put", "{}".into()).await.expect("publish").await.expect("ack");

    lookups_reach(&cache, &iam, base + 1, "a policy event flushes the model cache").await;
}
