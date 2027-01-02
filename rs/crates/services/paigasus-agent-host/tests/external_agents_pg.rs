// SPDX-License-Identifier: Apache-2.0

//! The registry of external agents on a real Postgres (SMA-1039 spec 5.2, 5.3 and 5.6).

mod support;

use std::time::{Duration, Instant};

use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_agent_host::adapters::persistence::agent_registry::PgAgentRegistry;
use paigasus_agent_host::adapters::persistence::external_agents::PgExternalAgentRegistry;
use paigasus_agent_host_core::context::{ContextPolicy, ContextPolicyPatch};
use paigasus_agent_host_core::external_agent::{
    ChangeAction, ChangeAuthor, ChangeCredential, CredentialChange, CredentialReport, EntryPath, ExternalAgentPatch, ExternalAgentRecord, HealthReport, HealthResult, NewCredential, OrgRouteChange,
    ProbeKind, ProbeTiming, Reachability, ResealWrite, RouteChanges, RouteCursor, RouteStamp, StoredCredentialReport, WrittenAgent,
};
use paigasus_agent_host_core::framework::{DetectedFramework, FrameworkConfidence, FrameworkDetection, FrameworkEvidence, FrameworkReport, FrameworkSignal, HISTORY_MAX, UNKNOWN};
use paigasus_agent_host_core::ids::AgentId;
use paigasus_agent_host_core::ports::{AgentRegistry, ExternalAgentRegistry};
use paigasus_agent_host_core::registry::{AgentFields, AgentWrite, PageRequest, RegistryError};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use support::external::{URL, blob, external_fields, key_author, observation_state, register, wait_for_lock_waits};
use support::inbox::{insert_agent, migrated_postgres, own_migrated_postgres};
use uuid::Uuid;

/// The SHA-256 digest of [`URL`] and of `https://agent.example.com/other`.
const URL_SHA256: &str = "98083eac439578040195a268fb22bc8afed53e7fe8d8c66b9611424a2bddd637";
const OTHER_SHA256: &str = "ad24828c3abcba651cfa584ecfac02565f31609d8888f0d8adc66fc23f66f3cc";

/// The period of the detection probe. A report with no claim does not use it.
const DAY: Duration = Duration::from_secs(86_400);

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
    let made = registry.register(&agent(1), "Support", &fields, None, 50, &key_author()).await.expect("register").record;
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
    let again = async |id: &AgentId, label: &str| registry.register(id, label, &external_fields(), None, 50, &key_author()).await.map(|a| a.record.label);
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
    let taken = external.register(&agent(2), "one", &external_fields(), None, 50, &key_author()).await;
    assert_eq!(taken.map(drop), Err(RegistryError::NameTaken));
    external.register(&agent(2), "ONE", &external_fields(), None, 50, &key_author()).await.expect("another case");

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
        let after = registry.update(&agent(1), Some(version), &change, &CredentialChange::Keep, &key_author()).await.expect("update").record;
        assert_eq!((after.version, after.route_generation), (version + 1, generation), "{fields:?}");
        let last = registry.changes(&agent(1), page(1, None)).await.expect("changes").items.remove(0);
        assert_eq!(
            (last.version, last.action, last.changed_fields),
            (version + 1, ChangeAction::Update, fields.into_iter().map(str::to_owned).collect())
        );
        // The same change again changes no value, so it writes nothing.
        let same = registry
            .update(&agent(1), Some(version + 1), &change, &CredentialChange::Keep, &key_author())
            .await
            .expect("a second time")
            .record;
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
    assert_eq!(
        registry.update(&agent(1), Some(2), &off, &CredentialChange::Keep, &key_author()).await,
        Err(RegistryError::VersionMismatch { current: 1 })
    );
    // With no version there is no check.
    assert_eq!(registry.update(&agent(1), None, &off, &CredentialChange::Keep, &key_author()).await.map(|a| a.record.version), Ok(2));

    let first = registry.archive(&agent(1), &key_author()).await.expect("archive").record;
    assert!(first.archived_at.is_some());
    assert_eq!((first.version, first.route_generation), (2, 2), "an archive does not count");
    assert_eq!(registry.archive(&agent(1), &key_author()).await, Ok(unchanged(first)), "a second archive changes nothing");
    assert_eq!(registry.update(&agent(1), None, &off, &CredentialChange::Keep, &key_author()).await, Err(RegistryError::Archived));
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
        .update(&agent(1), Some(1), &patch(|p| p.description = Some("x".to_owned())), &CredentialChange::Keep, &key_author())
        .await
        .expect("update")
        .record;
    assert_eq!((kept.observation.reachability, kept.observation.reason.as_str()), (Reachability::NotReachable, "timeout"));

    let oidc = ChangeAuthor {
        principal: paigasus_agent_host_core::ids::PrincipalId::from_uuid(u(0x99)),
        credential: ChangeCredential::Oidc,
    };
    let moved = registry
        .update(
            &agent(1),
            Some(2),
            &patch(|p| p.url = Some("https://agent.example.com/other".to_owned())),
            &CredentialChange::Keep,
            &oidc,
        )
        .await
        .expect("update")
        .record;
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
        .update(&agent(1), Some(1), &patch(|p| p.health_path = Some(Some("/new".to_owned()))), &CredentialChange::Keep, &key_author())
        .await
        .expect("update")
        .record;
    assert_eq!((changed.version, changed.route_generation), (2, made.route_generation));
    assert_eq!(changed.observation, made.observation, "as after the registration");
}

#[tokio::test]
async fn the_limit_counts_active_agents_of_one_org() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db);
    let add = async |id: AgentId, label: &str| registry.register(&id, label, &external_fields(), None, 2, &key_author()).await.map(drop);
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
            tokio::spawn(async move { registry.register(&agent(n + 1), &format!("a{n}"), &external_fields(), None, 3, &key_author()).await.map(drop) })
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
    let ids = |items: &[ExternalAgentRecord]| items.iter().map(|a| a.id.uuid()).collect::<Vec<_>>();
    let active = registry.list(org(), false, page(10, None)).await.expect("list");
    assert_eq!((ids(&active.items), active.next_after), (vec![u(1), u(3)], None));
    let first = registry.list(org(), true, page(2, None)).await.expect("page 1");
    assert_eq!((ids(&first.items), first.next_after), (vec![u(1), u(2)], Some(u(2))));
    let second = registry.list(org(), true, page(2, first.next_after)).await.expect("page 2");
    assert_eq!((ids(&second.items), second.next_after), (vec![u(3)], None));

    for on in [false, true, false] {
        registry
            .update(&agent(1), None, &patch(|p| p.enabled = Some(on)), &CredentialChange::Keep, &key_author())
            .await
            .expect("update");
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
    registry
        .update(&agent(3), None, &patch(|p| p.enabled = Some(false)), &CredentialChange::Keep, &key_author())
        .await
        .expect("disable");
    registry.archive(&agent(4), &key_author()).await.expect("archive");
    let labels: Vec<_> = registry.routes(org()).await.expect("routes").routes.into_iter().map(|a| a.label).collect();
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
    let labels: Vec<_> = registry.routes(org()).await.expect("routes").routes.into_iter().map(|a| a.label).collect();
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
    assert!(registry.routes(org()).await.expect("routes").routes.is_empty());
}

// SMA-1045: the sealed credential.

/// The version, the route generation, the credential generation, and if a blob is stored.
fn numbers(r: &ExternalAgentRecord) -> (u64, u64, i64, bool) {
    (r.version, r.route_generation, r.credential_generation, r.credential_blob.is_some())
}

fn new_credential(n: u8, expected_generation: i64) -> NewCredential {
    NewCredential { blob: blob(n), expected_generation }
}

/// Register an agent with the blob `blob(1)`.
async fn register_sealed(registry: &PgExternalAgentRegistry, id: &AgentId, label: &str) -> ExternalAgentRecord {
    registry.register(id, label, &external_fields(), Some(&blob(1)), 500, &key_author()).await.expect("register").record
}

/// The answer of a write that changed nothing: the stored agent and no stamp.
fn unchanged(record: ExternalAgentRecord) -> WrittenAgent {
    WrittenAgent { record, stamp: None }
}

/// The number of rows in the change record of an agent.
async fn change_count(registry: &PgExternalAgentRegistry, id: &AgentId) -> usize {
    registry.changes(id, page(100, None)).await.expect("changes").items.len()
}

#[tokio::test]
async fn a_credential_write_changes_the_numbers_of_the_spec() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db);
    let (id, by) = (agent(1), key_author());
    let made = register_sealed(&registry, &id, "a").await;
    assert_eq!((numbers(&made), made.credential_blob.as_ref()), ((1, 1, 1, true), Some(&blob(1))));
    let set = registry.set_credential(&id, 1, &new_credential(2, 1), &by).await.expect("set").record;
    assert_eq!((numbers(&set), set.credential_blob.as_ref()), ((2, 2, 2, true), Some(&blob(2))));
    assert_eq!(registry.get(u(1)).await, Ok(Some(set)), "the answer is the stored agent");
    let clear = registry.clear_credential(&id, 2, &by).await.expect("clear").record;
    assert_eq!(numbers(&clear), (3, 3, 2, false));
    let again = registry.set_credential(&id, 3, &new_credential(3, 2), &by).await.expect("set again").record;
    assert_eq!((numbers(&again), again.credential_blob.as_ref()), ((4, 4, 3, true), Some(&blob(3))));
    let archived = registry.archive(&id, &by).await.expect("archive").record;
    assert_eq!(numbers(&archived), (4, 4, 3, false));
    assert_eq!(registry.get(u(1)).await, Ok(Some(archived)));

    let plain = registry.register(&agent(2), "b", &external_fields(), None, 500, &by).await.expect("register").record;
    assert_eq!(numbers(&plain), (1, 1, 0, false));
}

/// A write for one agent does not change the credential of another agent of the org.
#[tokio::test]
async fn a_credential_write_changes_one_agent_only() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db);
    let other = register_sealed(&registry, &agent(1), "a").await;
    register_sealed(&registry, &agent(2), "b").await;
    registry.set_credential(&agent(2), 1, &new_credential(2, 1), &key_author()).await.expect("set");
    registry.clear_credential(&agent(2), 2, &key_author()).await.expect("clear");
    registry.archive(&agent(2), &key_author()).await.expect("archive");
    assert_eq!(registry.get(u(1)).await, Ok(Some(other)));
}

#[tokio::test]
async fn a_clear_with_no_credential_changes_nothing() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let made = register(&db, &agent(1), "a").await;
    let registry = PgExternalAgentRegistry::new(db);
    assert_eq!(registry.clear_credential(&agent(1), 1, &key_author()).await, Ok(unchanged(made.clone())));
    assert_eq!(registry.get(u(1)).await, Ok(Some(made)));
    assert_eq!(change_count(&registry, &agent(1)).await, 1);
}

/// The table of spec 5.3. A change of only the path is a change of the URL.
#[tokio::test]
async fn a_url_change_needs_a_decision_when_a_credential_is_stored() {
    use CredentialChange::{Keep, Remove};
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db);
    let set = |generation| CredentialChange::Set(new_credential(2, generation));
    let path = "https://agent.example.com/other";
    let host = "https://b.example.com/run";
    let refused = Err(RegistryError::AgentCredentialDecisionRequired);
    // (a credential is stored, the URL of the patch, the change of the credential, the result)
    let rows = [
        (true, host, Keep, refused.clone()),
        (true, path, Keep, refused),
        (true, host, set(1), Ok((2, 2, 2, true))),
        (true, path, set(1), Ok((2, 2, 2, true))),
        (true, host, Remove, Ok((2, 2, 1, false))),
        (true, path, Remove, Ok((2, 2, 1, false))),
        (false, host, Keep, Ok((2, 2, 0, false))),
        (false, host, Remove, Ok((2, 2, 0, false))),
        (false, host, set(0), Ok((2, 2, 1, true))),
        // The stored URL again.
        (true, URL, Keep, Ok((1, 1, 1, true))),
        (true, URL, set(1), Ok((2, 2, 2, true))),
        (true, URL, Remove, Ok((2, 2, 1, false))),
        (false, URL, set(0), Ok((2, 2, 1, true))),
        (false, URL, Remove, Ok((1, 1, 0, false))),
        // The generation is not the stored one.
        (true, host, set(0), Err(RegistryError::AgentCredentialChanged)),
        (false, host, set(1), Err(RegistryError::AgentCredentialChanged)),
    ];
    for (n, (stored, url, change, want)) in rows.into_iter().enumerate() {
        let id = agent(n as u128 + 1);
        let before = if stored {
            register_sealed(&registry, &id, &format!("a{n}")).await
        } else {
            registry.register(&id, &format!("a{n}"), &external_fields(), None, 500, &key_author()).await.expect("register").record
        };
        let case = format!("stored {stored}, {url}, {change:?}");
        let answer = registry.update(&id, Some(1), &patch(|p| p.url = Some(url.to_owned())), &change, &key_author()).await.map(|a| a.record);
        assert_eq!(answer.as_ref().map(numbers).map_err(Clone::clone), want, "{case}");
        let after = registry.get(id.uuid()).await.expect("get").expect("the agent");
        match answer {
            Ok(answer) => {
                assert_eq!(after, answer, "{case}");
                assert_eq!(after.fields.url, url, "{case}");
                let blob_after = match &change {
                    CredentialChange::Keep => before.credential_blob,
                    CredentialChange::Set(new) => Some(new.blob.clone()),
                    CredentialChange::Remove => None,
                };
                assert_eq!(after.credential_blob, blob_after, "{case}");
                assert_eq!(change_count(&registry, &id).await as u64, after.version, "{case}");
            }
            Err(_) => {
                assert_eq!(after, before, "{case}");
                assert_eq!(change_count(&registry, &id).await, 1, "{case}");
            }
        }
    }
}

#[tokio::test]
async fn set_and_clear_check_archived_then_version_then_generation() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db);
    let (id, by) = (agent(1), key_author());
    let made = register_sealed(&registry, &id, "a").await;
    let mismatch = Err(RegistryError::VersionMismatch { current: 1 });
    assert_eq!(registry.set_credential(&id, 9, &new_credential(2, 9), &by).await, mismatch);
    assert_eq!(registry.clear_credential(&id, 9, &by).await, mismatch);
    assert_eq!(registry.set_credential(&id, 1, &new_credential(2, 9), &by).await, Err(RegistryError::AgentCredentialChanged));
    assert_eq!(registry.get(u(1)).await, Ok(Some(made)));
    assert_eq!(change_count(&registry, &id).await, 1);

    let archived = registry.archive(&id, &by).await.expect("archive").record;
    for version in [1, 9] {
        assert_eq!(registry.set_credential(&id, version, &new_credential(2, 9), &by).await, Err(RegistryError::Archived));
        assert_eq!(registry.clear_credential(&id, version, &by).await, Err(RegistryError::Archived));
    }
    assert_eq!(registry.get(u(1)).await, Ok(Some(archived)));
    assert_eq!(change_count(&registry, &id).await, 2, "the registration and the archive");
}

/// An update with a credential change has the same order: archived, then version, then the rules of
/// the credential. A new URL with `Keep` and a wrong generation each get the earlier refusal.
#[tokio::test]
async fn an_update_with_a_credential_change_checks_archived_then_version() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db);
    let (id, by) = (agent(1), key_author());
    let made = register_sealed(&registry, &id, "a").await;
    let new_url = patch(|p| p.url = Some("https://b.example.com/run".to_owned()));
    let rows = [
        (new_url.clone(), CredentialChange::Keep),
        (ExternalAgentPatch::default(), CredentialChange::Set(new_credential(2, 9))),
        (new_url, CredentialChange::Set(new_credential(2, 9))),
    ];
    for (change, credential) in &rows {
        let answer = registry.update(&id, Some(9), change, credential, &by).await;
        assert_eq!(answer, Err(RegistryError::VersionMismatch { current: 1 }), "{change:?}, {credential:?}");
    }
    assert_eq!(registry.get(u(1)).await, Ok(Some(made)));
    assert_eq!(change_count(&registry, &id).await, 1);

    let archived = registry.archive(&id, &by).await.expect("archive").record;
    for (change, credential) in &rows {
        for version in [1, 9] {
            let answer = registry.update(&id, Some(version), change, credential, &by).await;
            assert_eq!(answer, Err(RegistryError::Archived), "{version}, {change:?}, {credential:?}");
        }
    }
    assert_eq!(registry.get(u(1)).await, Ok(Some(archived)));
    assert_eq!(change_count(&registry, &id).await, 2, "the registration and the archive");
}

/// Eight writes with the same version and the same generation: exactly one passes. The row lock
/// makes each write read the agent after the write before it.
#[tokio::test]
async fn parallel_credential_writes_pass_one_time() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db.clone());
    register_sealed(&registry, &agent(1), "a").await;
    let tasks: Vec<_> = (2..10_u8)
        .map(|n| {
            let registry = PgExternalAgentRegistry::new(db.clone());
            tokio::spawn(async move { registry.set_credential(&agent(1), 1, &new_credential(n, 1), &key_author()).await.map(drop) })
        })
        .collect();
    let mut passed = 0;
    for task in tasks {
        match task.await.expect("the task") {
            Ok(()) => passed += 1,
            Err(e) => assert_eq!(e, RegistryError::VersionMismatch { current: 2 }),
        }
    }
    assert_eq!(passed, 1);
    let after = registry.get(u(1)).await.expect("get").expect("the agent");
    assert_eq!(numbers(&after), (2, 2, 2, true));
    assert_eq!(change_count(&registry, &agent(1)).await, 2, "the registration and one write");
}

/// Resealed blobs and new credentials at the same time, all with the same view: exactly one passes. So
/// a reseal never replaces a newer credential. The row lock makes each write read the agent after the
/// write before it.
#[tokio::test]
async fn parallel_reseals_and_sets_pass_one_time() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db.clone());
    // A blob of the version 1 with the key id 01..01.
    registry.register(&agent(1), "a", &external_fields(), Some(&blob(1)), 500, &key_author()).await.expect("register");
    let tasks: Vec<_> = (2..10_u8)
        .map(|n| {
            let registry = PgExternalAgentRegistry::new(db.clone());
            tokio::spawn(async move {
                if n % 2 == 0 {
                    return registry.set_credential(&agent(1), 1, &new_credential(n, 1), &key_author()).await.map(drop);
                }
                // The version byte is 1, so a second reseal fails only because of the generation.
                let write = ResealWrite {
                    agent: agent(1),
                    expected_generation: 1,
                    expected_key_id: [1; 8],
                    blob: blob(1),
                };
                registry.reseal_credential(&write, &key_author()).await.map(drop)
            })
        })
        .collect();
    let mut passed = 0;
    for task in tasks {
        match task.await.expect("the task") {
            Ok(()) => passed += 1,
            Err(e) => assert!(matches!(e, RegistryError::AgentCredentialChanged | RegistryError::VersionMismatch { current: 2 }), "{e:?}"),
        }
    }
    assert_eq!(passed, 1);
    let after = registry.get(u(1)).await.expect("get").expect("the agent");
    assert_eq!(after.credential_generation, 2);
    assert_eq!(change_count(&registry, &agent(1)).await, 2, "the registration and one write");
}

/// The gateway removes its old key when the reseal list is empty. So a row that cannot be read is an
/// error, and the list never leaves it out. The test makes `url` of one of two rows unreadable.
#[tokio::test]
async fn the_reseal_list_never_leaves_out_a_row() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db.clone());
    register_sealed(&registry, &agent(1), "a").await;
    register_sealed(&registry, &agent(2), "b").await;
    assert_eq!(registry.reseal_candidates(None, None, 100).await.expect("the candidates").len(), 2);
    db.execute_unprepared("ALTER TABLE agent_external ALTER COLUMN url DROP NOT NULL").await.expect("alter");
    db.execute_unprepared(&format!("UPDATE agent_external SET url = NULL WHERE agent_id = '{}'", u(2)))
        .await
        .expect("update");
    let found = registry.reseal_candidates(None, None, 100).await;
    assert!(matches!(found, Err(RegistryError::Store(_))), "the list must not be short: {:?}", found.map(|rows| rows.len()));
}

/// An update that does not change the URL keeps the blob too.
#[tokio::test]
async fn a_disable_keeps_the_blob() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db);
    let made = register_sealed(&registry, &agent(1), "a").await;
    for change in [patch(|p| p.enabled = Some(false)), patch(|p| p.description = Some("new".to_owned()))] {
        let after = registry.update(&agent(1), None, &change, &CredentialChange::Keep, &key_author()).await.expect("update").record;
        assert_eq!((&after.credential_blob, after.credential_generation), (&made.credential_blob, made.credential_generation));
    }
}

#[tokio::test]
async fn a_credential_change_keeps_the_last_health_result() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db.clone());
    register_sealed(&registry, &agent(1), "a").await;
    db.execute_unprepared("UPDATE agent_observation SET reachability = 'not_reachable', reachability_reason = 'timeout', last_check_at = now(), last_success_at = now()")
        .await
        .expect("a probe");
    let before = registry.get(u(1)).await.expect("get").expect("the agent").observation;
    assert_eq!(before.reachability, Reachability::NotReachable);
    let set = registry.set_credential(&agent(1), 1, &new_credential(2, 1), &key_author()).await.expect("set").record;
    assert_eq!(set.observation, before);
    let clear = registry.clear_credential(&agent(1), 2, &key_author()).await.expect("clear").record;
    assert_eq!(clear.observation, before);
}

/// The state after a probe and a refused call, with an open claim.
const SEED: &str = "UPDATE agent_observation SET reachability = 'reachable', reachability_reason = '', last_check_at = now(), last_success_at = now(), \
    credential_result = 'refused', credential_checked_at = now(), health_due_at = now() + interval '1 hour', \
    health_claim_expires_at = now() + interval '1 hour', health_claim_seq = 7";

/// An admin write of [`each_admin_write_resets_what_the_spec_names`].
#[derive(Debug)]
enum AdminWrite {
    Update(ExternalAgentPatch, CredentialChange),
    SetCredential,
    ClearCredential,
    Archive,
}

/// Each admin write resets its part of the observation, and no other part.
#[tokio::test]
async fn each_admin_write_resets_what_the_spec_names() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db.clone());
    let by = key_author();
    let new_url = || patch(|p| p.url = Some("https://b.example.com/run".to_owned()));
    let same_url = || patch(|p| p.url = Some(URL.to_owned()));
    // The write, if the agent has a stored credential, and the state after the write.
    let rows = [
        (AdminWrite::Update(new_url(), CredentialChange::Keep), false, "not_checked not_known false true false false 8"),
        (
            AdminWrite::Update(new_url(), CredentialChange::Set(new_credential(2, 1))),
            true,
            "not_checked not_known false true false false 8",
        ),
        (
            AdminWrite::Update(patch(|p| p.health_path = Some(Some("/new".to_owned()))), CredentialChange::Keep),
            false,
            "not_checked refused true true false false 8",
        ),
        (AdminWrite::SetCredential, false, "reachable not_known false false false true 7"),
        (AdminWrite::ClearCredential, true, "reachable not_known false false false true 7"),
        (
            AdminWrite::Update(same_url(), CredentialChange::Set(new_credential(2, 1))),
            true,
            "reachable not_known false false false true 7",
        ),
        (AdminWrite::Update(same_url(), CredentialChange::Remove), true, "reachable not_known false false false true 7"),
        (
            AdminWrite::Update(
                patch(|p| {
                    p.description = Some("new".to_owned());
                    p.enabled = Some(false);
                }),
                CredentialChange::Keep,
            ),
            false,
            "reachable refused true false false true 7",
        ),
        (AdminWrite::Archive, true, "reachable refused true false true false 7"),
    ];
    for (n, (write, sealed, want)) in (1_u128..).zip(rows) {
        let id = agent(n);
        let label = format!("a{n}");
        if sealed {
            register_sealed(&registry, &id, &label).await;
        } else {
            register(&db, &id, &label).await;
        }
        db.execute_unprepared(&format!("{SEED} WHERE agent_id = '{}'", id.uuid())).await.expect("the seed");
        let case = format!("row {n}: {write:?}");
        match &write {
            AdminWrite::Update(change, credential) => registry.update(&id, Some(1), change, credential, &by).await,
            AdminWrite::SetCredential => registry.set_credential(&id, 1, &new_credential(2, 0), &by).await,
            AdminWrite::ClearCredential => registry.clear_credential(&id, 1, &by).await,
            AdminWrite::Archive => registry.archive(&id, &by).await,
        }
        .expect(&case);
        assert_eq!(observation_state(&db, &id).await, want, "{case}");
    }
}

#[tokio::test]
async fn the_change_rows_of_a_credential() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db.clone());
    let (id, by) = (agent(1), key_author());
    let sealed = |n: u8, generation| NewCredential {
        blob: blob(n),
        expected_generation: generation,
    };
    let to = |url: &str| patch(|p| p.url = Some(url.to_owned()));
    let other = "https://b.example.com/run";
    registry.register(&id, "a", &external_fields(), Some(&blob(0xa1)), 500, &by).await.expect("register");
    registry.set_credential(&id, 1, &sealed(0xa2, 1), &by).await.expect("set");
    registry
        .update(&id, Some(2), &to(other), &CredentialChange::Set(sealed(0xa3, 2)), &by)
        .await
        .expect("a new URL and a new credential");
    registry
        .update(&id, Some(3), &to(other), &CredentialChange::Set(sealed(0xa4, 3)), &by)
        .await
        .expect("the same URL and a new credential");
    registry.clear_credential(&id, 4, &by).await.expect("clear");
    registry
        .update(&id, Some(5), &to(URL), &CredentialChange::Remove, &by)
        .await
        .expect("a new URL with no stored credential");
    registry.set_credential(&id, 6, &sealed(0xa5, 4), &by).await.expect("set again");
    registry.archive(&id, &by).await.expect("archive");

    let mut rows = registry.changes(&id, page(100, None)).await.expect("changes").items;
    rows.reverse();
    let seen: Vec<_> = rows
        .iter()
        .map(|c| (c.action.as_str(), c.changed_fields.iter().map(String::as_str).collect::<Vec<_>>(), c.version, c.url.is_some()))
        .collect();
    let want = [
        ("register", vec!["credential"], 1, true),
        ("set_credential", vec![], 2, false),
        ("update", vec!["credential", "url"], 3, true),
        ("update", vec!["credential"], 4, false),
        ("clear_credential", vec![], 5, false),
        ("update", vec!["url"], 6, true),
        ("set_credential", vec![], 7, false),
        ("archive", vec![], 7, false),
    ];
    assert_eq!(seen, want);
    assert!(rows.iter().all(|c| c.author == by));

    let texts = db
        .query_all_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT row_to_json(c)::text AS t FROM agent_change c",
        ))
        .await
        .expect("the rows");
    assert_eq!(texts.len(), want.len());
    for row in texts {
        let text: String = row.try_get("", "t").expect("the text");
        for n in 0xa1..=0xa5_u8 {
            // The key id is the bytes 1 to 8 of a blob. The hex of a blob holds the hex of its key id.
            let key_id = format!("{n:02x}").repeat(8);
            assert!(!text.to_lowercase().contains(&key_id), "{text}");
        }
    }
}

// SMA-1175: the change numbers of the routes.

/// The epoch and the number of the head row.
async fn head(db: &DatabaseConnection) -> (Uuid, i64) {
    let row = db
        .query_one_raw(Statement::from_string(DatabaseBackend::Postgres, "SELECT epoch, seq FROM agent_route_head"))
        .await
        .expect("query")
        .expect("the head row");
    (row.try_get("", "epoch").expect("epoch"), row.try_get("", "seq").expect("seq"))
}

/// An agent of the organization `n`. Each organization has one agent.
fn agent_of(n: u128) -> AgentId {
    AgentId::new(u(n), u(n + 1))
}

async fn describe(registry: &PgExternalAgentRegistry, id: &AgentId, text: &str) -> Result<WrittenAgent, RegistryError> {
    registry
        .update(id, None, &patch(|p| p.description = Some(text.to_owned())), &CredentialChange::Keep, &key_author())
        .await
}

fn stamp(written: &WrittenAgent) -> RouteStamp {
    written.stamp.expect("the write has a stamp")
}

#[tokio::test]
async fn each_write_action_moves_the_numbers_and_a_reseal_moves_only_seq() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db.clone());
    let (id, by) = (agent(1), key_author());
    let (epoch, mut seq) = head(&db).await;
    assert_eq!(seq, 0);
    let enabled = |on| patch(move |p| p.enabled = Some(on));
    let keep = CredentialChange::Keep;
    macro_rules! moves_both {
        ($what:literal, $write:expr) => {{
            let written = $write.await.expect($what);
            seq += 1;
            let want = RouteStamp {
                org: org(),
                epoch,
                seq,
                route_seq: seq,
            };
            assert_eq!(written.stamp, Some(want), $what);
            assert_eq!(head(&db).await, (epoch, seq), $what);
            written.record
        }};
    }
    moves_both!("register", registry.register(&id, "a", &external_fields(), None, 50, &by));
    moves_both!("update", describe(&registry, &id, "new"));
    moves_both!("disable", registry.update(&id, None, &enabled(false), &keep, &by));
    let on = moves_both!("enable", registry.update(&id, None, &enabled(true), &keep, &by));
    let set = moves_both!("set the credential", registry.set_credential(&id, on.version, &new_credential(1, 0), &by));

    // A reseal moves only `seq`.
    let write = ResealWrite {
        agent: id.clone(),
        expected_generation: 1,
        expected_key_id: [1; 8],
        blob: blob(1),
    };
    let route_seq = seq;
    seq += 1;
    let want = RouteStamp { org: org(), epoch, seq, route_seq };
    assert_eq!(registry.reseal_credential(&write, &by).await, Ok((2, want)));
    assert_eq!(head(&db).await, (epoch, seq));

    // The writes of the probes are no change of a route.
    let timing = ProbeTiming {
        claim: Duration::from_secs(30),
        period: Duration::from_secs(60),
    };
    let probe = registry.claim_probes(ProbeKind::Health, 10, timing).await.expect("claim").probes.remove(0);
    let health = HealthReport {
        agent: id.clone(),
        route_generation: i64::try_from(probe.route_generation).expect("a small number"),
        claim_seq: probe.claim_seq,
        result: HealthResult::Reachable,
    };
    assert_eq!(registry.report_health(&health).await, Ok(true));
    assert_eq!(head(&db).await, (epoch, seq), "no probe moves the head");

    // A credential report that changes the stored result moves only `seq`, as a reseal does: the gateways
    // read the result with the routes, and no open stream must see it.
    let credential = |route_generation, accepted| CredentialReport {
        agent: id.clone(),
        route_generation,
        accepted,
    };
    let generation = health.route_generation;
    for accepted in [true, false] {
        seq += 1;
        let want = RouteStamp { org: org(), epoch, seq, route_seq };
        let stored = registry.report_credential(&credential(generation, accepted)).await;
        assert_eq!(stored, Ok(StoredCredentialReport { applied: true, stamp: Some(want) }), "{accepted}");
        assert_eq!(head(&db).await, (epoch, seq), "{accepted}");
    }
    // The stored result again: the report is stored, and it takes no number.
    let same = registry.report_credential(&credential(generation, false)).await;
    assert_eq!(same, Ok(StoredCredentialReport { applied: true, stamp: None }));
    // A report that the fence refuses takes no number.
    let late = registry.report_credential(&credential(generation + 1, true)).await;
    assert_eq!(late, Ok(StoredCredentialReport { applied: false, stamp: None }));
    assert_eq!(head(&db).await, (epoch, seq), "only a new result moves the head");

    moves_both!("clear the credential", registry.clear_credential(&id, set.version, &by));
    // A write that changes no value has no stamp.
    assert_eq!(describe(&registry, &id, "new").await.expect("the same value").stamp, None);
    moves_both!("archive", registry.archive(&id, &by));
    assert_eq!(registry.archive(&id, &by).await.expect("a second archive").stamp, None);
    assert_eq!(head(&db).await, (epoch, seq));
}

/// An agent from before m0019 has no row in `agent_route_org`. The first number of its org can come
/// from a reseal. Its `route_seq` is then 0: no route of the org changed in this epoch.
#[tokio::test]
async fn a_reseal_as_the_first_change_of_an_org_gives_the_route_number_0() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db.clone());
    register_sealed(&registry, &agent(1), "a").await;
    db.execute_unprepared("DELETE FROM agent_route_org").await.expect("as after the migration");
    let write = ResealWrite {
        agent: agent(1),
        expected_generation: 1,
        expected_key_id: [1; 8],
        blob: blob(1),
    };
    let (_, stamp) = registry.reseal_credential(&write, &key_author()).await.expect("reseal");
    assert_eq!((stamp.seq, stamp.route_seq), (2, 0));
}

/// Writer A stops in its commit: a deferred trigger waits for an advisory lock of the test. So A has
/// its number and holds the head row, and it is not committed.
#[tokio::test]
async fn the_numbers_follow_the_commit_order() {
    const STOP_A: &str = "CREATE FUNCTION stop_commit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           PERFORM set_config('lock_timeout', '0', true); PERFORM pg_advisory_xact_lock(1175); RETURN NULL; END $$; \
         CREATE CONSTRAINT TRIGGER stop_commit AFTER UPDATE ON agent_route_org DEFERRABLE INITIALLY DEFERRED \
           FOR EACH ROW WHEN (NEW.org_id = '00000000-0000-0000-0000-000000000a00') EXECUTE FUNCTION stop_commit();";
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let (a, b) = (agent_of(0xa00), agent_of(0xb00));
    register(&db, &a, "a").await;
    register(&db, &b, "b").await;
    db.execute_unprepared(STOP_A).await.expect("the trigger");
    let (epoch, before) = head(&db).await;
    let registry = PgExternalAgentRegistry::new(db.clone());
    let write = |id: AgentId| {
        let registry = registry.clone();
        tokio::spawn(async move { describe(&registry, &id, "new").await })
    };

    let holder = db.begin().await.expect("begin");
    holder.execute_unprepared("SELECT pg_advisory_xact_lock(1175)").await.expect("hold A");
    let first = write(a);
    wait_for_lock_waits(&db, 1).await;
    // No reader sees the number of A, and the reader does not wait.
    let seen = registry.route_changes(Some(RouteCursor { epoch, after_seq: before }), 10).await.expect("changes");
    assert_eq!((seen.next_seq, seen.changes, seen.complete, seen.reset), (before, Vec::new(), true, false));
    let second = write(b);
    wait_for_lock_waits(&db, 2).await;
    assert!(!second.is_finished(), "B waits for the head row");
    holder.commit().await.expect("release A");

    let first = stamp(&first.await.expect("the task").expect("A"));
    let second = stamp(&second.await.expect("the task").expect("B"));
    assert_eq!((first.seq, second.seq), (before + 1, before + 2));
    assert_eq!(head(&db).await, (epoch, before + 2));
}

#[tokio::test]
async fn a_writer_that_waits_for_the_head_row_fails_after_the_lock_timeout() {
    // The test measures time, so it has its own server.
    let Some((_node, _url, db)) = own_migrated_postgres().await else { return };
    let made = register(&db, &agent(1), "a").await;
    let (_, before) = head(&db).await;
    let registry = PgExternalAgentRegistry::new(db.clone());
    let holder = db.begin().await.expect("begin");
    holder.execute_unprepared("SELECT seq FROM agent_route_head FOR UPDATE").await.expect("hold the head row");
    let start = Instant::now();
    let failed = describe(&registry, &agent(1), "new").await;
    let waited = start.elapsed();
    assert!(matches!(&failed, Err(RegistryError::Store(e)) if e.contains("lock timeout")), "{failed:?}");
    assert!(waited >= Duration::from_secs(5) && waited < Duration::from_secs(15), "{waited:?}");
    holder.rollback().await.expect("release");

    // The failed write left nothing, and the caller can repeat it.
    let stored = registry.get(u(1)).await.expect("get").expect("the agent");
    assert_eq!((stored.version, &stored.fields), (made.version, &made.fields));
    assert_eq!(change_count(&registry, &agent(1)).await, 1);
    assert_eq!(stamp(&describe(&registry, &agent(1), "new").await.expect("again")).seq, before + 1);
}

#[tokio::test]
async fn routes_returns_the_head_of_its_snapshot() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db.clone());
    for n in 1..=2 {
        register(&db, &agent(n), &format!("a{n}")).await;
    }
    register(&db, &agent_of(0xa00), "other").await;
    let (epoch, seq) = head(&db).await;
    assert_eq!(seq, 3);
    // The second org has no row in `agent_route_org` and no agent.
    for (org, agents) in [(org(), 2), (u(0x999), 0)] {
        let snapshot = registry.routes(org).await.expect("routes");
        assert_eq!((snapshot.routes.len(), snapshot.epoch, snapshot.as_of_seq), (agents, epoch, seq), "{org}");
    }
}

#[tokio::test]
async fn route_changes_pages_and_resets() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db.clone());
    let (a, b, c) = (agent_of(0xa00), agent_of(0xb00), agent_of(0xc00));
    for (id, label) in [(&a, "a"), (&b, "b"), (&c, "c")] {
        register(&db, id, label).await;
    }
    // `a` changes a second time, so its row is the last one.
    describe(&registry, &a, "new").await.expect("update");
    let (epoch, last) = head(&db).await;
    assert_eq!(last, 4);

    let reset = RouteChanges {
        epoch,
        next_seq: last,
        changes: Vec::new(),
        complete: true,
        reset: true,
    };
    for cursor in [None, Some(RouteCursor { epoch: u(1), after_seq: 0 }), Some(RouteCursor { epoch, after_seq: last + 1 })] {
        assert_eq!(registry.route_changes(cursor, 2).await, Ok(reset.clone()), "{cursor:?}");
    }

    let from = async |after_seq, limit| registry.route_changes(Some(RouteCursor { epoch, after_seq }), limit).await.expect("changes");
    let row = |id: &AgentId, seq| OrgRouteChange { org: id.org(), seq, route_seq: seq };
    let page = |next_seq, changes, complete| RouteChanges {
        epoch,
        next_seq,
        changes,
        complete,
        reset: false,
    };
    assert_eq!(from(0, 2).await, page(3, vec![row(&b, 2), row(&c, 3)], false));
    assert_eq!(from(3, 2).await, page(last, vec![row(&a, 4)], true));
    assert_eq!(from(last, 2).await, page(last, Vec::new(), true), "the cursor is at the head");
    assert_eq!(from(0, 3).await, page(last, vec![row(&b, 2), row(&c, 3), row(&a, 4)], true), "a full last page");
    assert_eq!(from(0, 0).await, page(2, vec![row(&b, 2)], false), "a limit of 0 is a limit of 1");
}

// SMA-1050: the framework of an external agent.

/// A report of `strands` in `version` for the route generation of `record`.
fn framework_report(record: &ExternalAgentRecord, version: &str) -> FrameworkReport {
    FrameworkReport {
        agent: record.id.clone(),
        route_generation: i64::try_from(record.route_generation).expect("a small number"),
        claim_seq: None,
        detected: DetectedFramework {
            framework: "strands".to_owned(),
            version: Some(version.to_owned()),
            confidence: Some(FrameworkConfidence::Medium),
        },
        evidence: vec![
            FrameworkEvidence {
                signal: FrameworkSignal::UserAgent,
                rule_id: "strands.user-agent".to_owned(),
                value: "a \"quoted\" \\ value".to_owned(),
            },
            FrameworkEvidence {
                signal: FrameworkSignal::Probe,
                rule_id: "strands.ping".to_owned(),
                value: String::new(),
            },
        ],
    }
}

async fn read(registry: &PgExternalAgentRegistry, id: &AgentId) -> ExternalAgentRecord {
    registry.get(id.uuid()).await.expect("get").expect("the agent")
}

/// Criterion 2 at the store. A report changes the detection and nothing else of the record.
#[tokio::test]
async fn a_framework_report_is_stored_and_is_no_registry_change() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let made = register(&db, &agent(1), "a").await;
    let other = register(&db, &agent(2), "b").await;
    assert_eq!(made.observation.framework, FrameworkDetection::default());
    let registry = PgExternalAgentRegistry::new(db.clone());
    let before = (head(&db).await, registry.routes(org()).await.expect("routes"));

    let report = framework_report(&made, "1.0");
    assert_eq!(registry.report_framework(&report, DAY).await, Ok(true));
    let first = read(&registry, &made.id).await;
    let found = &first.observation.framework;
    let current = found.current.clone().expect("a value");
    assert_eq!((&current.detected, &found.evidence), (&report.detected, &report.evidence));
    assert_eq!((current.first_at, found.history.len()), (current.last_at, 0));

    // The same value: a later time. A new version: the old value goes into the history.
    assert_eq!(registry.report_framework(&report, DAY).await, Ok(true));
    let again = read(&registry, &made.id).await.observation.framework;
    let again = (again.current.expect("a value"), again.history);
    assert_eq!((again.0.first_at, again.1.len()), (current.first_at, 0));
    assert!(again.0.last_at > current.last_at);
    let mut next = framework_report(&made, "1.1");
    next.evidence.clear();
    assert_eq!(registry.report_framework(&next, DAY).await, Ok(true));
    let last = read(&registry, &made.id).await;
    assert_eq!(last.observation.framework.history, [again.0]);
    assert_eq!(last.observation.framework.evidence, [], "the evidence is of the last report");

    let mut rest = last;
    rest.observation.framework = FrameworkDetection::default();
    assert_eq!(rest, made, "the version, the generation and the times of the record stay");
    assert_eq!(read(&registry, &other.id).await, other, "only one agent changes");
    assert_eq!(change_count(&registry, &made.id).await, 1);
    assert_eq!((head(&db).await, registry.routes(org()).await.expect("routes")), before);
}

#[tokio::test]
async fn the_stored_history_has_a_limit() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let made = register(&db, &agent(1), "a").await;
    let registry = PgExternalAgentRegistry::new(db.clone());
    for n in 0..HISTORY_MAX + 3 {
        assert_eq!(registry.report_framework(&framework_report(&made, &n.to_string()), DAY).await, Ok(true));
    }
    let history = read(&registry, &made.id).await.observation.framework.history;
    let versions: Vec<_> = history.iter().map(|p| p.detected.version.clone().expect("a version")).collect();
    let want: Vec<_> = (2..HISTORY_MAX + 2).rev().map(|n| n.to_string()).collect();
    assert_eq!(versions, want, "the newest {HISTORY_MAX}, newest first");
}

/// The fence: a report for an old address, for an archived agent or for an unknown id is ignored. A
/// disabled agent takes a report.
#[tokio::test]
async fn a_late_framework_report_is_ignored() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let made = register(&db, &agent(1), "a").await;
    let registry = PgExternalAgentRegistry::new(db.clone());
    let report = framework_report(&made, "1.0");
    for (generation, org_id, id) in [(0, org(), 1), (2, org(), 1), (1, org(), 9), (1, u(0x600), 1)] {
        let late = FrameworkReport {
            agent: AgentId::new(org_id, u(id)),
            route_generation: generation,
            ..report.clone()
        };
        assert_eq!(registry.report_framework(&late, DAY).await, Ok(false), "{generation} {org_id} {id}");
    }
    assert_eq!(read(&registry, &made.id).await, made);

    let off = registry
        .update(&made.id, None, &patch(|p| p.enabled = Some(false)), &CredentialChange::Keep, &key_author())
        .await
        .expect("disable")
        .record;
    assert_eq!(registry.report_framework(&report, DAY).await, Ok(false), "the generation of before");
    assert_eq!(registry.report_framework(&framework_report(&off, "1.0"), DAY).await, Ok(true));
    let gone = registry.archive(&made.id, &key_author()).await.expect("archive").record;
    assert_eq!(registry.report_framework(&framework_report(&gone, "2.0"), DAY).await, Ok(false), "an archived agent");
}

/// A new URL can be a different service, so the detection and its history go. The declared value stays.
/// Another change keeps the two.
#[tokio::test]
async fn only_a_change_of_the_url_clears_the_detection() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let made = register(&db, &agent(1), "a").await;
    let registry = PgExternalAgentRegistry::new(db.clone());
    registry.set_declared_framework(&made.id, 1, Some("My own"), &key_author()).await.expect("declare");
    for version in ["1", "2"] {
        assert_eq!(registry.report_framework(&framework_report(&made, version), DAY).await, Ok(true));
    }
    let detected = read(&registry, &made.id).await.observation.framework;
    assert_eq!(detected.history.len(), 1);
    let change = async |p: ExternalAgentPatch| registry.update(&made.id, None, &p, &CredentialChange::Keep, &key_author()).await.expect("update").record;
    for other in [
        patch(|p| p.health_path = Some(Some("/up".to_owned()))),
        patch(|p| p.description = Some("new".to_owned())),
        patch(|p| p.allow_system_messages = Some(true)),
        patch(|p| p.url = Some(URL.to_owned())),
    ] {
        assert_eq!(change(other).await.observation.framework, detected);
    }
    let moved = change(patch(|p| p.url = Some("https://b.example.com/".to_owned()))).await;
    assert_eq!(moved.observation.framework, FrameworkDetection::default());
    assert_eq!(moved.declared_framework.as_deref(), Some("My own"));
}

/// The declared value counts the version and has a change row. It is no change of a route.
#[tokio::test]
async fn a_declared_framework_is_a_registry_change_and_no_route_change() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let made = register(&db, &agent(1), "a").await;
    let registry = PgExternalAgentRegistry::new(db.clone());
    let before = (head(&db).await, registry.routes(org()).await.expect("routes"));
    let by = key_author();
    let declare = async |version, value| registry.set_declared_framework(&made.id, version, value, &by).await;

    assert_eq!(declare(1, None).await, Ok(made.clone()), "no value is stored, so a clear changes nothing");
    let set = declare(1, Some("My own")).await.expect("set");
    assert_eq!((set.version, set.route_generation, set.declared_framework.as_deref()), (2, 1, Some("My own")));
    assert_eq!(declare(2, Some("My own")).await, Ok(set.clone()), "the same value");
    assert_eq!(declare(1, Some("other")).await, Err(RegistryError::VersionMismatch { current: 2 }));
    assert_eq!(declare(2, Some(UNKNOWN)).await.expect("replace").version, 3);
    let clear = declare(3, None).await.expect("clear");
    assert_eq!((clear.version, clear.declared_framework), (4, None));

    let rows = registry.changes(&made.id, page(10, None)).await.expect("changes").items;
    let seen: Vec<_> = rows.iter().map(|c| (c.action.as_str(), c.version, c.changed_fields.join(","))).collect();
    let field = || "declared_framework".to_owned();
    let want = [
        ("clear_declared_framework", 4, field()),
        ("set_declared_framework", 3, field()),
        ("set_declared_framework", 2, field()),
        ("register", 1, String::new()),
    ];
    assert_eq!(seen, want);
    assert!(rows.iter().all(|c| c.author == by));
    assert_eq!((head(&db).await, registry.routes(org()).await.expect("routes")), before, "no change number and the same routes");

    registry.archive(&made.id, &by).await.expect("archive");
    assert_eq!(declare(4, Some("x")).await, Err(RegistryError::Archived));
}

/// A report that waits for the write of a new URL reads the new generation, so it stores nothing.
#[tokio::test]
async fn a_report_that_waits_for_a_new_url_is_ignored() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let made = register(&db, &agent(1), "a").await;
    let registry = PgExternalAgentRegistry::new(db.clone());
    let writer = db.begin().await.expect("begin");
    writer
        .execute_unprepared("UPDATE agent_external SET route_generation = 2; UPDATE agent_observation SET detected_history = '[]'")
        .await
        .expect("the locks of a new URL");
    let report = framework_report(&made, "1.0");
    let waits = tokio::spawn({
        let registry = registry.clone();
        async move { registry.report_framework(&report, DAY).await }
    });
    wait_for_lock_waits(&db, 1).await;
    writer.commit().await.expect("commit");
    assert_eq!(waits.await.expect("the task"), Ok(false));
    assert_eq!(read(&registry, &made.id).await.observation.framework, FrameworkDetection::default());
}

/// A newer host can store a framework, a signal or a rule that this binary does not know. The values are
/// only for display, so the record stays readable and an admin can still write.
#[tokio::test]
async fn framework_values_of_a_newer_host_stop_no_read_and_no_write() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let made = register(&db, &agent(1), "a").await;
    db.execute_unprepared(
        "UPDATE agent_observation SET detected_framework = 'future', detected_confidence = 'low', detected_first_at = now(), detected_last_at = now(), \
         detected_evidence = '[{\"signal\":\"future\",\"rule\":\"r\",\"value\":\"v\"},{\"signal\":\"card\",\"rule\":\"r\",\"value\":\"v\",\"more\":1}]'",
    )
    .await
    .expect("a newer host");
    let registry = PgExternalAgentRegistry::new(db.clone());
    let found = read(&registry, &made.id).await.observation.framework;
    assert_eq!(found.current.map(|c| c.detected.framework).as_deref(), Some("future"));
    assert_eq!(found.evidence.len(), 1, "the item with an unknown signal is left out");
    describe(&registry, &made.id, "new").await.expect("a write");
}
