// SPDX-License-Identifier: Apache-2.0

//! The registry of external agents on a real Postgres (SMA-1039 spec 5.2, 5.3 and 5.6).

mod support;

use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_agent_host::adapters::persistence::agent_registry::PgAgentRegistry;
use paigasus_agent_host::adapters::persistence::external_agents::PgExternalAgentRegistry;
use paigasus_agent_host_core::context::{ContextPolicy, ContextPolicyPatch};
use paigasus_agent_host_core::external_agent::{ChangeAction, ChangeAuthor, ChangeCredential, EntryPath, ExternalAgentPatch, Reachability};
use paigasus_agent_host_core::ids::AgentId;
use paigasus_agent_host_core::ports::{AgentRegistry, ExternalAgentRegistry};
use paigasus_agent_host_core::registry::{AgentFields, AgentWrite, PageRequest, RegistryError};
use sea_orm::ConnectionTrait;
use support::external::{URL, external_fields, key_author, register};
use support::inbox::{insert_agent, migrated_postgres};
use uuid::Uuid;

/// The SHA-256 digest of [`URL`] and of `https://agent.example.com/other`.
const URL_SHA256: &str = "98083eac439578040195a268fb22bc8afed53e7fe8d8c66b9611424a2bddd637";
const OTHER_SHA256: &str = "ad24828c3abcba651cfa584ecfac02565f31609d8888f0d8adc66fc23f66f3cc";

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn org() -> Uuid {
    u(0x500)
}

fn agent(n: u128) -> AgentId {
    AgentId::new(org(), u(n))
}

fn page(size: u32, after: Option<Uuid>) -> PageRequest {
    PageRequest { size, after }
}

fn patch(change: impl FnOnce(&mut ExternalAgentPatch)) -> ExternalAgentPatch {
    let mut patch = ExternalAgentPatch::default();
    change(&mut patch);
    patch
}

#[tokio::test]
async fn a_registration_stores_each_value_and_one_change() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db);
    let mut fields = external_fields();
    fields.entry_paths = vec![EntryPath::Interactive];
    fields.allow_system_messages = true;
    fields.health_path = Some("/healthz".to_owned());
    fields.enabled = false;
    let made = registry.register(&agent(1), "Support", &fields, 50, &key_author()).await.expect("register");
    assert_eq!((made.id.clone(), made.label.as_str(), made.fields.clone()), (agent(1), "Support", fields));
    assert_eq!((made.version, made.route_generation, made.archived_at), (1, 1, None));
    assert_eq!((made.observation.reachability, made.observation.reason.as_str()), (Reachability::NotChecked, ""));
    assert_eq!(registry.get(u(1)).await, Ok(Some(made)));

    let changes = registry.changes(&agent(1), page(10, None)).await.expect("changes").items;
    assert_eq!(changes.len(), 1);
    let change = &changes[0];
    assert_eq!((change.action, change.version, change.author.clone()), (ChangeAction::Register, 1, key_author()));
    assert!(change.changed_fields.is_empty());
    let url = change.url.as_ref().expect("the mark of the URL");
    assert_eq!((url.old.as_ref(), url.new.origin.as_str(), url.new.sha256.as_str()), (None, "https://agent.example.com", URL_SHA256));
}

/// Criterion 3: the label of a second active external agent differs only in case.
#[tokio::test]
async fn a_label_is_unique_with_no_regard_to_case_and_an_archive_frees_it() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    register(&db, &agent(1), "Support").await;
    let registry = PgExternalAgentRegistry::new(db.clone());
    let again = async |id: &AgentId, label: &str| registry.register(id, label, &external_fields(), 50, &key_author()).await.map(|a| a.label);
    assert_eq!(again(&agent(2), "sUPPORT").await, Err(RegistryError::NameTaken));
    assert_eq!(again(&agent(2), "Support").await, Err(RegistryError::NameTaken));
    assert!(again(&AgentId::new(u(0x600), u(3)), "support").await.is_ok(), "another org");
    registry.archive(&agent(1), &key_author()).await.expect("archive");
    assert_eq!(again(&agent(2), "support").await.as_deref(), Ok("support"));
}

/// The index `agent_org_name_active` covers the two kinds. A hosted name that differs in case is no
/// conflict, because hosted names have regard to case.
#[tokio::test]
async fn the_name_of_a_hosted_agent_is_taken_for_a_label_and_the_reverse() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let hosted = PgAgentRegistry::new(db.clone());
    let fields = |name: &str| AgentFields {
        name: name.to_owned(),
        model_id: "m".to_owned(),
        instructions: String::new(),
        tool_names: Vec::new(),
        context: ContextPolicy::default(),
        egress_domains: Vec::new(),
    };
    hosted.create(&agent(1), &fields("one"), None).await.expect("create");
    let external = PgExternalAgentRegistry::new(db);
    let taken = external.register(&agent(2), "one", &external_fields(), 50, &key_author()).await;
    assert_eq!(taken.map(drop), Err(RegistryError::NameTaken));
    external.register(&agent(2), "ONE", &external_fields(), 50, &key_author()).await.expect("another case");

    assert_eq!(hosted.create(&agent(3), &fields("ONE"), None).await.map(drop), Err(RegistryError::NameTakenByExternal));
    let rename = AgentWrite {
        name: "ONE".to_owned(),
        model_id: "m".to_owned(),
        instructions: String::new(),
        tool_names: Vec::new(),
        context: ContextPolicyPatch::default(),
        egress_domains: None,
    };
    assert_eq!(hosted.update(&agent(1), 1, &rename, None, &|_| Ok(())).await.map(drop), Err(RegistryError::NameTakenByExternal));
}

#[tokio::test]
async fn an_update_counts_the_version_and_only_a_route_field_counts_the_generation() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    register(&db, &agent(1), "a").await;
    let registry = PgExternalAgentRegistry::new(db);
    // (the change, the changed fields, the generation after it)
    let steps = [
        (patch(|p| p.description = Some("new".to_owned())), vec!["description"], 1),
        (patch(|p| p.health_path = Some(Some("/up".to_owned()))), vec!["health_path"], 1),
        (patch(|p| p.entry_paths = Some(vec![EntryPath::Interactive])), vec!["entry_paths"], 2),
        (patch(|p| p.allow_system_messages = Some(true)), vec!["allow_system_messages"], 3),
        (patch(|p| p.url = Some("https://b.example.com/".to_owned())), vec!["url"], 4),
        (
            patch(|p| {
                p.enabled = Some(false);
                p.health_path = Some(None);
            }),
            vec!["enabled", "health_path"],
            5,
        ),
    ];
    for (n, (change, fields, generation)) in steps.into_iter().enumerate() {
        let version = n as u64 + 1;
        let after = registry.update(&agent(1), Some(version), &change, &key_author()).await.expect("update");
        assert_eq!((after.version, after.route_generation), (version + 1, generation), "{fields:?}");
        let last = registry.changes(&agent(1), page(1, None)).await.expect("changes").items.remove(0);
        assert_eq!(
            (last.version, last.action, last.changed_fields),
            (version + 1, ChangeAction::Update, fields.into_iter().map(str::to_owned).collect())
        );
        // The same change again changes no value, so it writes nothing.
        let same = registry.update(&agent(1), Some(version + 1), &change, &key_author()).await.expect("a second time");
        assert_eq!(same, after);
        assert_eq!(registry.changes(&agent(1), page(100, None)).await.expect("changes").items.len(), n + 2);
    }
}

#[tokio::test]
async fn a_wrong_version_and_an_archived_agent_refuse_a_write() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    register(&db, &agent(1), "a").await;
    let registry = PgExternalAgentRegistry::new(db);
    let off = patch(|p| p.enabled = Some(false));
    assert_eq!(registry.update(&agent(1), Some(2), &off, &key_author()).await, Err(RegistryError::VersionMismatch { current: 1 }));
    // With no version there is no check.
    assert_eq!(registry.update(&agent(1), None, &off, &key_author()).await.map(|a| a.version), Ok(2));

    let first = registry.archive(&agent(1), &key_author()).await.expect("archive");
    assert!(first.archived_at.is_some());
    assert_eq!((first.version, first.route_generation), (2, 2), "an archive does not count");
    assert_eq!(registry.archive(&agent(1), &key_author()).await, Ok(first), "a second archive changes nothing");
    assert_eq!(registry.update(&agent(1), None, &off, &key_author()).await, Err(RegistryError::Archived));
    let changes = registry.changes(&agent(1), page(10, None)).await.expect("changes").items;
    let actions: Vec<_> = changes.iter().map(|c| c.action).collect();
    assert_eq!(actions, [ChangeAction::Archive, ChangeAction::Disable, ChangeAction::Register]);
    assert_eq!(registry.archive(&agent(9), &key_author()).await, Err(RegistryError::NotFound));
}

/// Criterion 10: each change records the principal and the credential. A change of only the path has
/// two equal origins and two different digests. No row holds the path.
#[tokio::test]
async fn a_change_of_the_url_has_a_mark_and_resets_the_observation() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    register(&db, &agent(1), "a").await;
    let registry = PgExternalAgentRegistry::new(db.clone());
    db.execute_unprepared("UPDATE agent_observation SET reachability = 'not_reachable', reachability_reason = 'timeout', last_check_at = now(), last_success_at = now()")
        .await
        .expect("a probe");
    let kept = registry
        .update(&agent(1), Some(1), &patch(|p| p.description = Some("x".to_owned())), &key_author())
        .await
        .expect("update");
    assert_eq!((kept.observation.reachability, kept.observation.reason.as_str()), (Reachability::NotReachable, "timeout"));

    let oidc = ChangeAuthor {
        principal: paigasus_agent_host_core::ids::PrincipalId::from_uuid(u(0x99)),
        credential: ChangeCredential::Oidc,
    };
    let moved = registry
        .update(&agent(1), Some(2), &patch(|p| p.url = Some("https://agent.example.com/other".to_owned())), &oidc)
        .await
        .expect("update");
    assert_eq!(moved.observation.reachability, Reachability::NotChecked);
    assert_eq!(
        (moved.observation.reason.as_str(), moved.observation.last_check_at, moved.observation.last_success_at),
        ("", None, None)
    );

    let change = registry.changes(&agent(1), page(1, None)).await.expect("changes").items.remove(0);
    assert_eq!((change.author, change.changed_fields), (oidc, vec!["url".to_owned()]));
    let url = change.url.expect("the mark");
    let old = url.old.expect("the old mark");
    assert_eq!((old.origin.as_str(), old.sha256.as_str()), ("https://agent.example.com", URL_SHA256));
    assert_eq!((url.new.origin.as_str(), url.new.sha256.as_str()), ("https://agent.example.com", OTHER_SHA256));
    let leak = "SELECT count(*) AS n FROM agent_change c WHERE to_jsonb(c)::text LIKE '%/run%' OR to_jsonb(c)::text LIKE '%/other%'";
    assert_eq!(support::scalar_i64(&db, leak).await, 0, "no row holds a path");
    assert_eq!(URL, "https://agent.example.com/run", "the digest above is of this URL");
}

/// A new health path is a new probe, so the result of the old path goes. The path is no route value,
/// so the generation stays (spec 5.2).
#[tokio::test]
async fn a_change_of_only_the_health_path_resets_the_observation_and_keeps_the_generation() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let made = register(&db, &agent(1), "a").await;
    db.execute_unprepared("UPDATE agent_observation SET reachability = 'not_reachable', reachability_reason = 'status-404', last_check_at = now(), last_success_at = now()")
        .await
        .expect("a probe");
    let registry = PgExternalAgentRegistry::new(db.clone());
    let changed = registry
        .update(&agent(1), Some(1), &patch(|p| p.health_path = Some(Some("/new".to_owned()))), &key_author())
        .await
        .expect("update");
    assert_eq!((changed.version, changed.route_generation), (2, made.route_generation));
    assert_eq!(changed.observation, made.observation, "as after the registration");
}

#[tokio::test]
async fn the_limit_counts_active_agents_of_one_org() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db);
    let add = async |id: AgentId, label: &str| registry.register(&id, label, &external_fields(), 2, &key_author()).await.map(drop);
    assert_eq!(add(agent(1), "a").await, Ok(()));
    assert_eq!(add(agent(2), "b").await, Ok(()));
    assert_eq!(add(agent(3), "c").await, Err(RegistryError::ExternalAgentLimit(2)));
    assert_eq!(add(AgentId::new(u(0x600), u(4)), "a").await, Ok(()), "another org");
    registry.archive(&agent(1), &key_author()).await.expect("archive");
    assert_eq!(add(agent(3), "c").await, Ok(()));
}

/// Eight registrations at the same time and a limit of three: exactly three pass.
#[tokio::test]
async fn parallel_registrations_do_not_pass_the_limit() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let tasks: Vec<_> = (0..8_u128)
        .map(|n| {
            let registry = PgExternalAgentRegistry::new(db.clone());
            tokio::spawn(async move { registry.register(&agent(n + 1), &format!("a{n}"), &external_fields(), 3, &key_author()).await.map(drop) })
        })
        .collect();
    let mut passed = 0;
    for task in tasks {
        match task.await.expect("the task") {
            Ok(()) => passed += 1,
            Err(e) => assert_eq!(e, RegistryError::ExternalAgentLimit(3)),
        }
    }
    assert_eq!(passed, 3);
}

#[tokio::test]
async fn the_lists_have_pages() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    for (n, label) in [(1, "c"), (2, "b"), (3, "a")] {
        register(&db, &agent(n), label).await;
    }
    let registry = PgExternalAgentRegistry::new(db);
    registry.archive(&agent(2), &key_author()).await.expect("archive");
    let ids = |items: &[paigasus_agent_host_core::external_agent::ExternalAgentRecord]| items.iter().map(|a| a.id.uuid()).collect::<Vec<_>>();
    let active = registry.list(org(), false, page(10, None)).await.expect("list");
    assert_eq!((ids(&active.items), active.next_after), (vec![u(1), u(3)], None));
    let first = registry.list(org(), true, page(2, None)).await.expect("page 1");
    assert_eq!((ids(&first.items), first.next_after), (vec![u(1), u(2)], Some(u(2))));
    let second = registry.list(org(), true, page(2, first.next_after)).await.expect("page 2");
    assert_eq!((ids(&second.items), second.next_after), (vec![u(3)], None));

    for on in [false, true, false] {
        registry.update(&agent(1), None, &patch(|p| p.enabled = Some(on)), &key_author()).await.expect("update");
    }
    let mut seen = Vec::new();
    let mut after = None;
    loop {
        let answer = registry.changes(&agent(1), page(3, after)).await.expect("changes");
        seen.extend(answer.items.iter().map(|c| c.version));
        after = answer.next_after;
        if after.is_none() {
            break;
        }
    }
    assert_eq!(seen, [4, 3, 2, 1], "newest first, each one time");
}

/// Criterion 4: the routes hold enabled and active agents only, in the order of the labels.
#[tokio::test]
async fn the_routes_hold_only_enabled_and_active_agents() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    for (n, label) in [(1, "b"), (2, "A"), (3, "off"), (4, "old")] {
        register(&db, &agent(n), label).await;
    }
    register(&db, &AgentId::new(u(0x600), u(5)), "other-org").await;
    let registry = PgExternalAgentRegistry::new(db);
    registry.update(&agent(3), None, &patch(|p| p.enabled = Some(false)), &key_author()).await.expect("disable");
    registry.archive(&agent(4), &key_author()).await.expect("archive");
    let labels: Vec<_> = registry.routes(org()).await.expect("routes").into_iter().map(|a| a.label).collect();
    assert_eq!(labels, ["A", "b"]);
}

/// A newer release can store a word that this binary does not know. The routes leave out that agent
/// and count it. The other agents of the org keep their routes. A read of the agent is still an error.
#[tokio::test]
async fn the_routes_leave_out_an_agent_with_an_unknown_word() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    register(&db, &agent(1), "new").await;
    register(&db, &agent(2), "known").await;
    db.execute_unprepared("ALTER TABLE agent_external DROP CONSTRAINT agent_external_protocol_words")
        .await
        .expect("drop the check");
    db.execute_unprepared(&format!("UPDATE agent_external SET protocol = 'future' WHERE agent_id = '{}'", u(1)))
        .await
        .expect("a word of a newer release");
    let registry = PgExternalAgentRegistry::new(db);

    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let labels: Vec<_> = registry.routes(org()).await.expect("routes").into_iter().map(|a| a.label).collect();
    assert_eq!(labels, ["known"]);
    let skipped: Vec<_> = recorder
        .snapshotter()
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, ..)| key.key().name() == paigasus_observability::names::AGENT_HOST_AGENT_ROUTES_SKIPPED_TOTAL)
        .map(|(.., value)| value)
        .collect();
    assert_eq!(skipped, [DebugValue::Counter(1)]);
    assert!(matches!(registry.get(u(1)).await, Err(RegistryError::Store(_))));
}

/// A hosted agent of the org has no effect on the external registry.
#[tokio::test]
async fn the_registry_is_empty_with_only_hosted_agents() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_agent(&db, org(), u(7), "m", "i", &[]).await;
    let registry = PgExternalAgentRegistry::new(db);
    assert!(registry.list(org(), true, page(10, None)).await.expect("list").items.is_empty());
    assert!(registry.routes(org()).await.expect("routes").is_empty());
}
