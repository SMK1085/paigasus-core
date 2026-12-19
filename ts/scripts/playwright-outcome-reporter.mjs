// SPDX-License-Identifier: Apache-2.0
//
// A Playwright reporter that writes only the name and the outcome of each test, as JSON. CI
// uploads the file, so a test that fails and then passes on a retry (outcome `flaky`) has a name.
// The `list` reporter shows the name, but Moon discards the output of a task that passes.
//
// The file holds no error message, no stdout, no stderr and no attachment path. A failed
// assertion can print a token, so no such text may reach an uploaded file. Do not add a field
// that holds text from a test run, only names and numbers.
//
// Use it from playwright.config.ts: `[path, { outputFile }]`.
import { mkdirSync, writeFileSync } from 'node:fs';
import { dirname, relative } from 'node:path';

/**
 * The summary of the tests. `tests` is a list of Playwright `TestCase` objects, or any object with
 * `outcome()`, `titlePath()`, `location.file` and `results[]`.
 */
export function summarize(rootDir, tests) {
  const entries = tests.map((test) => ({
    file: relative(rootDir, test.location.file),
    // titlePath() is [root, project, file, ...describes, title]. The first three are not a name.
    title: test.titlePath().slice(3).join(' > '),
    outcome: test.outcome(),
    attempts: test.results.map((result) => result.status),
  }));
  const count = (outcome) => entries.filter((entry) => entry.outcome === outcome).length;
  return {
    total: entries.length,
    unexpected: count('unexpected'),
    flaky: count('flaky'),
    skipped: count('skipped'),
    tests: entries,
  };
}

export default class OutcomeReporter {
  constructor(options = {}) {
    this.outputFile = options.outputFile;
    this.rootDir = process.cwd();
    this.suite = undefined;
  }

  onBegin(config, suite) {
    this.rootDir = config.rootDir;
    this.suite = suite;
  }

  onEnd() {
    if (this.outputFile === undefined || this.suite === undefined) return;
    mkdirSync(dirname(this.outputFile), { recursive: true });
    writeFileSync(this.outputFile, `${JSON.stringify(summarize(this.rootDir, this.suite.allTests()), null, 2)}\n`);
  }

  printsToStdio() {
    return false;
  }
}
