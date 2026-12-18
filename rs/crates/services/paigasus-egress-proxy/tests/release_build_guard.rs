// SPDX-License-Identifier: Apache-2.0

//! SMA-925 decision D4: the `test-harness` feature must not reach a release image. Two controls
//! hold this. `src/lib.rs` has a `compile_error!` for a release build with the feature. This test
//! checks that the build files of the image do not name the feature, and that the feature is not a
//! default feature.

use std::path::PathBuf;

fn repo_file(relative: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../..").join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn the_image_build_files_never_enable_the_test_harness() {
    for file in ["rs/Dockerfile", "ci/images/run.sh", ".github/workflows/images.yml"] {
        let text = repo_file(file);
        assert!(!text.contains("test-harness"), "{file} must not name the test-harness feature");
    }
}

#[test]
fn the_release_image_builds_the_binary_without_features() {
    let dockerfile = repo_file("rs/Dockerfile");
    // Join the `\` continuation lines, so a flag on a later line is seen.
    let joined = dockerfile.replace("\\\n", " ");
    let build = joined.lines().find(|l| l.contains("cargo auditable build --release --locked -p")).expect("the image build command");
    for flag in ["--features", "--all-features", "-F "] {
        assert!(!build.contains(flag), "the image build command must pass no {flag}: {build}");
    }
    assert!(!dockerfile.contains("--all-features"), "the Dockerfile must not build with all features");
    for file in ["ci/images/run.sh", ".github/workflows/images.yml"] {
        assert!(!repo_file(file).contains("--all-features"), "{file} must not build with all features");
    }
}

#[test]
fn the_test_harness_is_not_a_default_feature() {
    let manifest = std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).expect("Cargo.toml");
    assert!(manifest.contains("test-harness = []"), "the feature must have no dependency");
    assert!(!manifest.contains("default ="), "the crate must not define default features");
}

/// With the feature off, the relaxations do not exist: uid 0 and the worker uid are refused.
#[test]
#[cfg(not(feature = "test-harness"))]
fn without_the_feature_uid_0_and_the_worker_uid_are_refused() {
    use paigasus_egress_proxy::hardening::{StartupError, check_identity};
    assert_eq!(check_identity(0, 65532, Some("pod")), Err(StartupError::RunsAsRoot));
    assert_eq!(check_identity(65532, 65532, Some("pod")), Err(StartupError::RunsAsWorker));
}

/// With the feature off, the system resolver never skips the address policy, so loopback is denied.
#[test]
#[cfg(not(feature = "test-harness"))]
fn without_the_feature_the_address_policy_applies() {
    use paigasus_egress_proxy::net::{AddressPolicy, IanaAddressPolicy, Resolver, SystemResolver};
    assert!(!SystemResolver.skips_address_policy("localhost"));
    assert!(IanaAddressPolicy::default().check("127.0.0.1".parse().unwrap(), &[]).is_err());
}
