// SPDX-License-Identifier: Apache-2.0

//! SMA-1134: the query plans of the sorted lists. This file measures if the statement of a sort
//! can read the index that its sort expression names. It `EXPLAIN`s the exact statement of the
//! adapter, not a copy that can drift.
//!
//! Measured limit: the keyset compares `(sort value, p.prn)`, and the two columns are in two
//! tables. So the planner applies it as a filter after the join, not as an index condition. A
//! later page reads the index from its start and discards the rows before the cursor.
//!
//! The test has its own Postgres server. The binary has `retries = 0` (`.config/nextest.toml`),
//! so a plan that changes from run to run is red at once.

mod support;

use paigasus_iam::adapters::persistence::pg_user_directory::search_statement;
use paigasus_iam_core::{Sort, SortDirection, UserSearchQuery, UserSortField, UserSortKey};
use sea_orm::{ConnectionTrait, DatabaseConnection, Statement};

async fn explain(db: &DatabaseConnection, mut statement: Statement) -> String {
    statement.sql = format!("EXPLAIN {}", statement.sql);
    let rows = db.query_all_raw(statement).await.unwrap();
    rows.iter().map(|r| r.try_get::<String>("", "QUERY PLAN").unwrap()).collect::<Vec<_>>().join("\n")
}

#[tokio::test]
async fn the_email_sort_reads_its_index() {
    let Some((_pg, db)) = support::start_own_migrated_postgres().await else {
        return;
    };
    db.execute_unprepared(
        "INSERT INTO principal (id, prn, kind, status, created_at, updated_at) \
         SELECT u, 'prn:pgs:iam:::principal/' || u::text, 'user', 'active', now(), now() \
         FROM (SELECT md5(n::text)::uuid AS u FROM generate_series(1, 10000) AS n) AS s;",
    )
    .await
    .unwrap();
    db.execute_unprepared(
        r#"INSERT INTO "user" (principal_id, email, display_name, created_at, updated_at)
           SELECT md5(n::text)::uuid, 'u' || n || '@x.io', 'User ' || n, now(), now() FROM generate_series(1, 10000) AS n;"#,
    )
    .await
    .unwrap();
    db.execute_unprepared(r#"ANALYZE principal; ANALYZE "user";"#).await.unwrap();

    for direction in [SortDirection::Asc, SortDirection::Desc] {
        let second_page = UserSortKey {
            value: "u5000@x.io".to_string(),
            prn: "prn:pgs:iam:::principal/x".to_string(),
        };
        for after in [None, Some(second_page)] {
            let query = UserSearchQuery {
                text: String::new(),
                scope: None,
                after,
                limit: 50,
                sort: Sort {
                    field: UserSortField::Email,
                    direction,
                },
            };
            let plan = explain(&db, search_statement(&query)).await;
            println!("{direction:?}, after {:?}:\n{plan}", query.after);
            assert!(plan.contains("ix_user_email_lower"), "{direction:?} {:?}:\n{plan}", query.after);
        }
    }
}
