// SPDX-License-Identifier: Apache-2.0

//! The tests of this crate share one Postgres server, so SQL that reads or changes the whole
//! server needs a filter on `current_database()`. Without it a test can pass because of another
//! test, or break one. This test needs no Docker.

use paigasus_test_docker::server_wide_sql::{Exception, scan};
use std::path::Path;

const ONE_PID: &str = "it looks for one pid, and a pid is unique on the server";

const EXCEPTIONS: [Exception; 7] = [
    Exception {
        file: "delivery_queue_pg.rs",
        contains: "WHERE {holder} = ANY(pg_blocking_pids(pid))",
        reason: ONE_PID,
    },
    Exception {
        file: "delivery_store_pg.rs",
        contains: "WHERE {holder_pid} = ANY(pg_blocking_pids(pid))",
        reason: ONE_PID,
    },
    Exception {
        file: "memory_pg.rs",
        contains: "$1 = ANY (pg_blocking_pids(l.pid))",
        reason: ONE_PID,
    },
    Exception {
        file: "scheduler_pg.rs",
        contains: "_backend({pid})",
        reason: "it ends one session of the test itself",
    },
    Exception {
        file: "scheduler_pg.rs",
        contains: "WHERE pid = {pid}",
        reason: ONE_PID,
    },
    Exception {
        file: "support/lease.rs",
        contains: "WHERE {holder} = ANY(pg_blocking_pids(pid))",
        reason: ONE_PID,
    },
    Exception {
        file: "worker_crash_pg.rs",
        contains: "WHERE pid = {} AND",
        reason: ONE_PID,
    },
];

/// The number of filtered statements that must be there. A lower number means that the scan is
/// broken or that it reads the wrong directory. Lower it only when such tests are removed.
const FLOOR: usize = 13;

#[test]
fn server_wide_sql_has_a_filter_on_its_database() {
    scan(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests"), &EXCEPTIONS).assert_clean(FLOOR);
}
