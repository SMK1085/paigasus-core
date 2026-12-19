// SPDX-License-Identifier: Apache-2.0
//
// In CI the e2e tier writes the name and the outcome of each test to a JSON file that ci.yml
// uploads. The file must be outside this app directory: the directory is Tailwind's scan root and
// the Moon inputs hash it. Outside CI, the tier keeps the `list` reporter only.
import { existsSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, describe, expect, it, vi } from 'vitest';

const APP_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');

async function reporterOf(env: Record<string, string>): Promise<unknown> {
  vi.resetModules();
  for (const [key, value] of Object.entries(env)) vi.stubEnv(key, value);
  return (await import('../../playwright.config')).default.reporter;
}

afterEach(() => {
  vi.unstubAllEnvs();
});

describe('the CI outcome reporter of playwright.config.ts', () => {
  it('is not used outside CI', async () => {
    expect(await reporterOf({ CI: '' })).toBe('list');
  });

  it('is used in CI, and writes outside the app directory', async () => {
    const reporter = (await reporterOf({ CI: '1', PLAYWRIGHT_OUTCOME_DIR: path.join(os.tmpdir(), 'outcome-pin') })) as [string, { outputFile?: string }?][];
    const entry = reporter.find(([name]) => name.endsWith('playwright-outcome-reporter.mjs'));
    expect(entry, 'CI has no outcome reporter').toBeDefined();
    expect(existsSync(path.resolve(APP_DIR, entry?.[0] ?? ''))).toBe(true);
    const outputFile = entry?.[1]?.outputFile ?? '';
    expect(path.isAbsolute(outputFile)).toBe(true);
    expect(path.relative(APP_DIR, outputFile).startsWith('..')).toBe(true);
    expect(path.basename(outputFile)).toBe('gateway-console.json');
    expect(reporter.some(([name]) => name === 'list')).toBe(true);
  });

  it('writes outside the app directory without PLAYWRIGHT_OUTCOME_DIR too', async () => {
    const reporter = (await reporterOf({ CI: '1', PLAYWRIGHT_OUTCOME_DIR: '' })) as [string, { outputFile?: string }?][];
    const outputFile = reporter.find(([name]) => name.endsWith('playwright-outcome-reporter.mjs'))?.[1]?.outputFile ?? '';
    expect(path.relative(os.tmpdir(), outputFile).startsWith('..')).toBe(false);
  });
});
