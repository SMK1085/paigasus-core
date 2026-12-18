// SPDX-License-Identifier: Apache-2.0
//
// The browser tier (moon task `test-e2e`). tests/e2e/global-setup.ts checks the build.
// tests/e2e/support/harness.ts starts the fakes, the TLS terminator and the standalone server in the
// WORKER: a test scripts the fakes and reads their calls, and globalSetup runs in another process.
import os from 'node:os';
import path from 'node:path';
import { defineConfig, devices } from '@playwright/test';

const isCI = !!process.env.CI;

export default defineConfig({
  testDir: './tests/e2e',
  testMatch: '**/*.spec.ts',
  globalSetup: './tests/e2e/global-setup.ts',
  // A committed test.only would remove the other tests from CI with no message.
  forbidOnly: isCI,
  // One worker: every spec shares one server and one set of fakes.
  fullyParallel: false,
  workers: 1,
  // Retries and longer limits in CI ONLY. A CI runner has the load of other tasks, and a local run
  // does not. Playwright reports a test that needs a retry as FLAKY, not as passed.
  retries: isCI ? 2 : 0,
  reporter: 'list',
  timeout: isCI ? 120_000 : 60_000,
  // OUTSIDE the app directory. That directory is the scan root of Tailwind, and the Moon `test`
  // inputs hash tests/**. Neither must see the files of a test run.
  outputDir: path.join(os.tmpdir(), 'agents-console-e2e-results'),
  expect: { timeout: isCI ? 15_000 : 5_000 },
  use: {
    trace: 'retain-on-failure',
    // The test servers use a self-signed certificate.
    ignoreHTTPSErrors: true,
  },
  projects: [{ name: 'chromium', use: { ...devices['Desktop Chrome'] } }],
});
