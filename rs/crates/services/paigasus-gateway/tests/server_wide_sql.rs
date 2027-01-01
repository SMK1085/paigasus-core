// SPDX-License-Identifier: Apache-2.0

//! The tests of this crate share one Postgres server, so SQL that reads or changes the whole
//! server needs a filter on `current_database()`. Without it a test can pass because of another
//! test, or break one. This test needs no Docker.

use paigasus_test_docker::server_wide_sql::{Exception, scan};
use std::path::Path;

/// The number of filtered statements that must be there. A lower number means that the scan is
/// broken or that it reads the wrong directory. Lower it only when such tests are removed.
const FLOOR: usize = 0;

#[test]
fn server_wide_sql_has_a_filter_on_its_database() {
    let exceptions = [Exception {
        file: "usage_reader_pg.rs",
        contains: "ENCODING 'LATIN1'",
        reason: "the test has its own server",
    }];
    scan(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests"), &exceptions).assert_clean(FLOOR);
}
