// SPDX-License-Identifier: Apache-2.0
//
// Each module of this app that renders the `Field` of @paigasus/ui is a client module (SMA-1150).
// Field clones its child. When a server module makes the child, `next dev` can send it as a lazy
// reference, Field then throws, and the page answers 500. A render test does not see this: a unit
// render has no server to client transfer, and the production build answers 200. So this test reads
// the source.
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const APP_DIR = fileURLToPath(new URL('../../app', import.meta.url));

const users = readdirSync(APP_DIR, { recursive: true, encoding: 'utf8' })
  .filter((file) => file.endsWith('.tsx'))
  .filter((file) => /<Field[\s>]/.test(readFileSync(path.join(APP_DIR, file), 'utf8')))
  .sort();

describe('the modules that render Field', () => {
  it('include the filter bar of the usage pages', () => {
    expect(users).toContain('(console)/usage/filter-bar.tsx');
  });

  it.each(users)('%s is a client module', (file) => {
    expect(readFileSync(path.join(APP_DIR, file), 'utf8')).toMatch(/^'use client';$/m);
  });
});
