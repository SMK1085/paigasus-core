// SPDX-License-Identifier: Apache-2.0

//! The route change event against a real NATS server and a real Postgres (SMA-1175 spec 7): one
//! write of the admin service, and one core subscriber. The grants of the subject are not tested
//! here.

mod support;

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_agent_host::adapters::agent_credential::FileSealer;
use paigasus_agent_host::adapters::iam::CallerCredential;
use paigasus_agent_host::adapters::nats::route_events::{NatsRouteEvents, ROUTE_CHANGED_SUBJECT};
use paigasus_agent_host::adapters::persistence::external_agents::PgExternalAgentRegistry;
use paigasus_agent_host::application::auth::{Caller, CallerKind};
use paigasus_agent_host::application::external_agents::ExternalAgentAdmin;
use paigasus_agent_host_core::external_agent::{ExternalAgentFields, ExternalAgentProtocol};
use paigasus_agent_host_core::ids::PrincipalId;
use paigasus_agent_host_core::ports::ExternalAgentRegistry;
use support::inbox::migrated_postgres;
use support::memory_registry::CountingIds;
use support::stub_iam::StubIam;
use testcontainers_modules::nats::Nats;
use tokio::sync::watch;
use uuid::Uuid;

#[tokio::test]
async fn a_write_publishes_one_event_that_a_core_subscriber_reads() {
    let what = "a_write_publishes_one_event_that_a_core_subscriber_reads";
    let Some(nats) = paigasus_test_docker::start_or_skip(Nats::default(), what).await else { return };
    let url = format!("nats://127.0.0.1:{}", paigasus_test_docker::mapped_port(&nats, 4222, what).await);
    let Some((_pg, _pg_url, db)) = migrated_postgres().await else { return };
    let listener = async_nats::connect(&url).await.expect("the subscriber connects");
    let mut events = listener.subscribe(ROUTE_CHANGED_SUBJECT).await.expect("a subscription");
    listener.flush().await.expect("the server has the subscription");

    // The publisher task runs on this thread, so a local recorder sees its counter.
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _recorder = metrics::set_default_local_recorder(&recorder);

    let org = Uuid::from_u128(0x500);
    let (_stop, shutdown) = watch::channel(());
    let client = async_nats::connect(&url).await.expect("the publisher connects");
    let registry = Arc::new(PgExternalAgentRegistry::new(db));
    let admin = ExternalAgentAdmin::new(
        registry.clone(),
        Arc::new(StubIam::api_key(Uuid::from_u128(0x10)).granting(org, &["ManageExternalAgents"])),
        Arc::new(CountingIds::default()),
        // The write has no credential, so the host reads no key file.
        Arc::new(FileSealer::new("unused".into())),
        50,
        NatsRouteEvents::spawn(client, shutdown),
    );
    let caller = Caller {
        principal: PrincipalId::from_uuid(Uuid::from_u128(0x10)),
        credential: CallerCredential::ApiKey("key".to_owned()),
        kind: CallerKind::Oidc {
            member_orgs: Vec::new(),
            issuer: "https://issuer.example.com".to_owned(),
            authorized_party: None,
        },
    };
    let fields = ExternalAgentFields {
        description: String::new(),
        url: "https://agent.example.com/run".to_owned(),
        protocol: ExternalAgentProtocol::AgUi,
        protocol_version: String::new(),
        enabled: true,
        entry_paths: Vec::new(),
        allow_system_messages: false,
        health_path: None,
    };
    admin.register(&caller, org, "support", fields, None).await.expect("the write");
    let stored = registry.routes(org).await.expect("the number of the write");

    let message = tokio::time::timeout(Duration::from_secs(10), events.next())
        .await
        .expect("an event in 10 s")
        .expect("the subscription is open");
    let event = paigasus_cloudevents::parse(&message.payload).expect("a CloudEvent");
    assert_eq!(event.id(), format!("{}:{}", stored.epoch, stored.as_of_seq));
    assert_eq!(event.data().and_then(|data| data.get("org_id")), Some(&serde_json::json!(org)));
    assert!(tokio::time::timeout(Duration::from_millis(500), events.next()).await.is_err(), "one write, one event");

    let published: Vec<_> = snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, ..)| key.key().name() == "agent_host_agent_route_events_total")
        .map(|(key, _, _, value)| (key.key().labels().next().expect("a result").value().to_owned(), value))
        .collect();
    assert_eq!(published, [("published".to_owned(), DebugValue::Counter(1))]);
}
