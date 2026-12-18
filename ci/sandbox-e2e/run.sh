#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# SMA-925 spec 5.11: the "done when" test of the Bash tool (`paigasus-agent-host-rs:sandbox-e2e`).
#
# 1. On a host that is not Linux, print SKIP and exit 0.
# 2. Build into a target dir of its own (rs/target/sandbox-e2e), so that no other task can write
#    the agent-host binary or the sidecar binary while the test runs.
# 3. Build the sidecar with the feature `test-harness` (a debug build: a release build with the
#    feature does not compile).
# 4. Build the test root file system (the agent-sandbox image with the hostile helper) and export
#    it into a temporary directory. `build-sandbox-rootfs` retries a failed image build.
# 5. Run the test with the nextest profile `sandbox-e2e` (no retry). Its JUnit report lands at
#    rs/target/sandbox-e2e/nextest/sandbox-e2e/junit.xml.
set -euo pipefail

if [ "$(uname -s)" != Linux ]; then
  echo "SKIP: the sandbox e2e test runs on Linux only"
  exit 0
fi

ROOT=$(git rev-parse --show-toplevel)
export CARGO_TARGET_DIR="$ROOT/rs/target/sandbox-e2e"
cd "$ROOT/rs"

cargo build --locked -p paigasus-egress-proxy --features test-harness
cargo nextest run --locked --no-run -p paigasus-agent-host --features sandbox-e2e --test sandbox_done_when_pg

ROOTFS=$(mktemp -d)
# The export is owned by the runner user. A test command can leave a directory with no write bit,
# so the cleanup first gives the owner every bit back.
cleanup() {
  chmod -R u+rwx "$ROOTFS" 2>/dev/null || true
  rm -rf "$ROOTFS"
}
trap cleanup EXIT

"$ROOT/ci/images/run.sh" build-sandbox-rootfs --target test
"$ROOT/ci/images/run.sh" export-sandbox-rootfs paigasus-agent-sandbox:test "$ROOTFS"

PAIGASUS_SANDBOX_E2E_SIDECAR="$CARGO_TARGET_DIR/debug/paigasus-egress-proxy" \
PAIGASUS_SANDBOX_E2E_ROOTFS="$ROOTFS" \
  cargo nextest run --locked --no-tests=fail -p paigasus-agent-host --features sandbox-e2e --test sandbox_done_when_pg --profile sandbox-e2e
