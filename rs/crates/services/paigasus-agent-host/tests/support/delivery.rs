// SPDX-License-Identifier: Apache-2.0

//! The shared setup of the delivery settings transport tests: a migrated Postgres with two
//! inboxes of one org, a `DeliveryAdmin` over the real store and a real secret box, and a stub
//! IAM.

use std::sync::Arc;

use paigasus_agent_host::adapters::id::MintIds;
use paigasus_agent_host::adapters::outbox::secret_box::SecretBox;
use paigasus_agent_host::adapters::persistence::delivery_store::PgDeliveryStore;
use paigasus_agent_host::application::delivery::{DeliveryAdmin, DeliveryAdminSettings};
use paigasus_agent_host_core::ids::PrincipalId;
use paigasus_agent_host_core::timer::BundledTzResolver;
use sea_orm::DatabaseConnection;
use uuid::Uuid;

use super::inbox::{insert_inbox, migrated_postgres};
use super::stub_iam::StubIam;

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const ORG: u128 = 0x500;
/// The principal of the API key of the tests.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const CALLER: u128 = 0x10;
/// A principal that has an inbox in the org and is not the caller.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const OTHER: u128 = 0x20;
/// A principal that has no inbox in the org.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const STRANGER: u128 = 0x99;

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub struct Fixture {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    _dir: tempfile::TempDir,
    pub db: DatabaseConnection,
    pub admin: Arc<DeliveryAdmin>,
}

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// The canonical PRN of a principal.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn prn(n: u128) -> String {
    PrincipalId::from_uuid(u(n)).as_prn().canonical()
}

/// A migrated database with an inbox for `CALLER` and one for `OTHER`, and an admin over it.
/// `None` when Docker is skipped.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn fixture(iam: StubIam, email_enabled: bool) -> Option<Fixture> {
    fixture_with(Arc::new(iam), email_enabled).await
}

/// Like [`fixture`], over an IAM that the test keeps, so it can read the calls.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn fixture_with(iam: Arc<StubIam>, email_enabled: bool) -> Option<Fixture> {
    let (node, _url, db) = migrated_postgres().await?;
    insert_inbox(&db, u(ORG), u(0x1001), u(0x2001), u(CALLER)).await;
    insert_inbox(&db, u(ORG), u(0x1002), u(0x2002), u(OTHER)).await;
    let dir = tempfile::tempdir().expect("a temp dir");
    let key = dir.path().join("secret.key");
    std::fs::write(&key, [7u8; 32]).expect("write the key file");
    let secrets = SecretBox::from_key_file(&key).expect("a key file");
    let admin = Arc::new(DeliveryAdmin::new(
        Arc::new(PgDeliveryStore::new(db.clone())),
        iam,
        Some(Arc::new(secrets)),
        Arc::new(BundledTzResolver::new()),
        Arc::new(MintIds),
        DeliveryAdminSettings {
            allow_private_targets: false,
            email_enabled,
        },
    ));
    Some(Fixture { _node: node, _dir: dir, db, admin })
}

/// What the marker tests seed for `CALLER`: one webhook channel and one dead delivery on it.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub struct Seeded {
    pub delivery: Uuid,
}

/// Seed a webhook channel and a dead delivery for `CALLER` (inbox `0x1001`).
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn seed_dead_delivery(f: &Fixture) -> Seeded {
    super::lease::insert_run(&f.db, u(0x1001), u(0x3001), u(0x4001), 1).await;
    let channel = super::outbox::insert_channel(&f.db, u(ORG), u(CALLER), "webhook", true).await;
    let seq = super::outbox::insert_message(&f.db, u(ORG), u(0x1001), u(CALLER), u(0x3001), u(0x4001), u(0x5001), "subj").await;
    let delivery = super::outbox::insert_delivery(&f.db, u(0x5001), Some(channel), u(0x1001), seq, "dead", 3).await;
    Seeded { delivery }
}

/// What a delivery write would change: the row counts and the enabled count, the state and the
/// attempts of the dead delivery, and a hash over every column of the settings and channel rows.
/// The hash covers the time zone, the target, the rate limit and the sealed secret.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn snapshot(f: &Fixture, seeded: &Seeded) -> (i64, i64, i64, String, i32, i64) {
    let settings = super::scalar_i64(&f.db, "SELECT count(*) AS n FROM delivery_settings").await;
    let channels = super::scalar_i64(&f.db, "SELECT count(*) AS n FROM delivery_channel").await;
    let enabled = super::scalar_i64(&f.db, "SELECT count(*) AS n FROM delivery_channel WHERE enabled").await;
    let hash = super::scalar_i64(
        &f.db,
        "SELECT hashtextextended(\
           COALESCE((SELECT string_agg(s::text, '|' ORDER BY s::text) FROM delivery_settings s), '') || '#' || \
           COALESCE((SELECT string_agg(c::text, '|' ORDER BY c::text) FROM delivery_channel c), ''), 0) AS n",
    )
    .await;
    let row = super::outbox::delivery_state(&f.db, seeded.delivery).await;
    (settings, channels, enabled, row.state, row.attempts, hash)
}
