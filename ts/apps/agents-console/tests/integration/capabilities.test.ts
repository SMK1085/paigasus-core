// SPDX-License-Identifier: Apache-2.0
//
// lib/capabilities.ts, with the REAL discovery() and a fake agent host. `reachable: false` is a state of
// its own, and it is not the same as an absent capability.
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { resetDiscoveryForTest } from '@paigasus/console-core';
import { agentsCapabilities } from '../../lib/capabilities';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

let env: IntegrationEnv;

beforeAll(async () => {
  env = await startIntegrationEnv();
});
afterAll(async () => {
  await stopIntegrationEnv(env);
});
beforeEach(async () => {
  await installSession();
  env.agentsHttp.setReachable(true);
});
afterEach(() => {
  resetDiscoveryForTest();
});

describe('agentsCapabilities', () => {
  it.each([
    [['agents.registry'], { registry: true, operations: false, approvals: false, memory: false, timers: false, authoring: false, external: false, externalCredential: false, reachable: true }],
    [
      ['agents.registry', 'agents.operations', 'agents.approvals'],
      { registry: true, operations: true, approvals: true, memory: false, timers: false, authoring: false, external: false, externalCredential: false, reachable: true },
    ],
    [
      ['agents.registry', 'agents.operations', 'agents.memory'],
      { registry: true, operations: true, approvals: false, memory: true, timers: false, authoring: false, external: false, externalCredential: false, reachable: true },
    ],
    [
      ['agents.registry', 'agents.timers'],
      { registry: true, operations: false, approvals: false, memory: false, timers: true, authoring: false, external: false, externalCredential: false, reachable: true },
    ],
    [['agents.operations'], { registry: false, operations: true, approvals: false, memory: false, timers: false, authoring: false, external: false, externalCredential: false, reachable: true }],
    [['agents.approvals'], { registry: false, operations: false, approvals: true, memory: false, timers: false, authoring: false, external: false, externalCredential: false, reachable: true }],
    [
      ['agents.registry', 'agents.authoring'],
      { registry: true, operations: false, approvals: false, memory: false, timers: false, authoring: true, external: false, externalCredential: false, reachable: true },
    ],
    [
      ['agents.registry', 'agents.external'],
      { registry: true, operations: false, approvals: false, memory: false, timers: false, authoring: false, external: true, externalCredential: false, reachable: true },
    ],
    [
      ['agents.registry', 'agents.external', 'agents.external.credential'],
      { registry: true, operations: false, approvals: false, memory: false, timers: false, authoring: false, external: true, externalCredential: true, reachable: true },
    ],
    [[], { registry: false, operations: false, approvals: false, memory: false, timers: false, authoring: false, external: false, externalCredential: false, reachable: true }],
  ])('reads %j', async (capabilities, expected) => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities });
    expect(await agentsCapabilities()).toEqual(expected);
  });

  it('is not reachable, with no capability, when the host does not answer', async () => {
    env.agentsHttp.setReachable(false);
    expect(await agentsCapabilities()).toEqual({
      registry: false,
      operations: false,
      approvals: false,
      memory: false,
      timers: false,
      authoring: false,
      external: false,
      externalCredential: false,
      reachable: false,
    });
  });

  it('is not reachable when the host answers an error status', async () => {
    env.agentsHttp.setServiceInfo({ status: 503 });
    expect((await agentsCapabilities()).reachable).toBe(false);
  });
});
