// SPDX-License-Identifier: Apache-2.0
//
// A deployment with no agents zone must not change. Its service map has no `agents` entry, so the
// layout's new getServiceState('agents', ...) call has to answer `absent` with no request, no cache
// read and no log line, and the console switcher has to keep its entries. This file proves the
// three parts: the real discovery handle, the source of the layout, and the entries.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it, vi } from 'vitest';
import { createDiscovery, createMemoryDescriptorCache, type DiscoveryLogger } from '@paigasus/discovery/server';
import { buildConsoleEntries } from '../../lib/nav';

const LAYOUT = fileURLToPath(new URL('../../app/(console)/layout.tsx', import.meta.url));
const ZONES = { iam: '/iam', gateway: '/gateway' };

describe('a deployment with no agents zone', () => {
  it('gets the state absent for `agents`, with no request and no log line', async () => {
    const fetch = vi.fn<typeof globalThis.fetch>();
    const event = vi.fn<DiscoveryLogger['event']>();
    const discovery = createDiscovery({ services: { iam: 'http://iam.test', gateway: 'http://gateway.test' }, cache: createMemoryDescriptorCache(), logger: { event }, fetch });

    await expect(discovery.getServiceState('agents', 'tok')).resolves.toEqual({ state: 'absent', service: 'agents' });

    expect(fetch).not.toHaveBeenCalled();
    expect(event).not.toHaveBeenCalled();
  });

  it('keeps the entries of the console switcher, in the same order', () => {
    const entries = buildConsoleEntries({
      iam: { state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1', capabilities: [] }, capabilities: [] },
      gateway: { state: 'absent', service: 'gateway' },
      agents: { state: 'absent', service: 'agents' },
      zones: ZONES,
    });
    expect(entries.map((entry) => entry.label)).toEqual(['IAM', 'AI Gateway']);
    expect(entries.some((entry) => entry.zone === 'agents')).toBe(false);
  });

  it('is what the layout asks for: the state of `agents`, passed to buildConsoleEntries', () => {
    const source = readFileSync(LAYOUT, 'utf8').replace(/^\s*\/\/.*$/gm, '');
    expect(source).toMatch(/Promise\.all\(\[[^\]]*getServiceState\('agents', session\.accessToken\)/);
    expect(source).toMatch(/buildConsoleEntries\(\{[^}]*\bagents\b[^}]*\}\)/);
  });
});
