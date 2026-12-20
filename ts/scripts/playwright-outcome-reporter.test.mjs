// SPDX-License-Identifier: Apache-2.0
// Unit tests for playwright-outcome-reporter.mjs. Run from ts/:
//   node --test scripts/playwright-outcome-reporter.test.mjs
// `moon run ts:test` runs them.
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import process from 'node:process';
import { test } from 'node:test';
import OutcomeReporter, { summarize } from './playwright-outcome-reporter.mjs';

const SECRET = 'tok-0123456789abcdef-SECRET';

// The shape of a Playwright TestCase. The results carry text that must never reach the file.
function fakeTest(title, outcome, statuses) {
  return {
    location: { file: '/app/tests/e2e/token-leak.spec.ts' },
    titlePath: () => ['', 'chromium', 'token-leak.spec.ts', 'group', title],
    outcome: () => outcome,
    results: statuses.map((status) => ({
      status,
      error: { message: `expected Bearer ${SECRET}`, stack: SECRET },
      stdout: [SECRET],
      stderr: [SECRET],
      attachments: [{ path: `/tmp/${SECRET}.zip` }],
      retry: 0,
    })),
  };
}

const TESTS = [fakeTest('ok', 'expected', ['passed']), fakeTest('shaky', 'flaky', ['failed', 'passed']), fakeTest('red', 'unexpected', ['failed', 'failed', 'failed'])];

test('names every test with its outcome and counts flaky and unexpected', () => {
  const summary = summarize('/app', TESTS);
  assert.equal(summary.total, 3);
  assert.equal(summary.flaky, 1);
  assert.equal(summary.unexpected, 1);
  assert.deepEqual(summary.tests[1], { file: 'tests/e2e/token-leak.spec.ts', title: 'group > shaky', outcome: 'flaky', attempts: ['failed', 'passed'] });
});

test('the summary holds no text of a test run', () => {
  assert.equal(JSON.stringify(summarize('/app', TESTS)).includes(SECRET), false);
});

test('the reporter writes the file at the end, in a directory it makes', () => {
  const dir = mkdtempSync(join(tmpdir(), 'outcome-reporter-'));
  try {
    const outputFile = join(dir, 'nested', 'report.json');
    const reporter = new OutcomeReporter({ outputFile });
    reporter.onBegin({ rootDir: '/app' }, { allTests: () => TESTS });
    reporter.onEnd();
    const text = readFileSync(outputFile, 'utf8');
    assert.equal(text.includes(SECRET), false);
    assert.equal(JSON.parse(text).flaky, 1);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the reporter writes nothing without an output file', () => {
  const reporter = new OutcomeReporter({});
  reporter.onBegin({ rootDir: '/app' }, { allTests: () => TESTS });
  assert.doesNotThrow(() => reporter.onEnd());
});

test('a failed write prints one line to stderr and does not throw', () => {
  const dir = mkdtempSync(join(tmpdir(), 'outcome-reporter-'));
  const lines = [];
  const original = process.stderr.write;
  process.stderr.write = (text) => {
    lines.push(String(text));
    return true;
  };
  try {
    // A file stands where the directory must be, so mkdir fails.
    const blocker = join(dir, 'blocker');
    writeFileSync(blocker, 'x');
    const reporter = new OutcomeReporter({ outputFile: join(blocker, 'report.json') });
    reporter.onBegin({ rootDir: '/app' }, { allTests: () => TESTS });
    assert.doesNotThrow(() => reporter.onEnd({ status: 'passed' }));
  } finally {
    process.stderr.write = original;
    rmSync(dir, { recursive: true, force: true });
  }
  assert.equal(lines.length, 1);
  assert.match(lines[0], /^playwright-outcome-reporter: cannot write .*report\.json: \w+\n$/);
});

test('the status of the run is in the file, also with no test', () => {
  const dir = mkdtempSync(join(tmpdir(), 'outcome-reporter-'));
  try {
    const outputFile = join(dir, 'report.json');
    const reporter = new OutcomeReporter({ outputFile });
    reporter.onBegin({ rootDir: '/app' }, { allTests: () => [] });
    reporter.onEnd({ status: 'failed' });
    const report = JSON.parse(readFileSync(outputFile, 'utf8'));
    assert.equal(report.status, 'failed');
    assert.equal(report.total, 0);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
