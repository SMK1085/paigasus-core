// SPDX-License-Identifier: Apache-2.0
//
// Runs ONE time, in the Playwright runner process, before a worker starts. It starts no server: a test
// scripts the fakes and reads their calls, so they run in the worker (support/harness.ts).
//
// It only CHECKS the build tree and never writes into it (SMA-655). The `build` task stages the
// standalone tree (moon.yml). tests/unit/e2e-read-only.test.ts fails on any fs write under tests/e2e/.
import { existsSync } from 'node:fs';
import path from 'node:path';
import { APP_DIR, STANDALONE_APP_DIR } from './support/paths';
import { assertStagedBuild } from './support/staged-build';

const BUILD_TASK = 'agents-console-ts:build';

export default function globalSetup(): void {
  const serverJs = path.join(STANDALONE_APP_DIR, 'server.js');
  if (!existsSync(serverJs)) throw new Error(`the standalone server is missing at ${serverJs}. Run \`moon run ${BUILD_TASK}\` first.`);
  assertStagedBuild(APP_DIR, STANDALONE_APP_DIR, BUILD_TASK);
}
