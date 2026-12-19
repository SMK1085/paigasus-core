// SPDX-License-Identifier: Apache-2.0
//
// agentClient() and callAgents() over real gRPC to a fake agent host.
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { agentClient, callAgents } from '../../lib/agents';
import { setRequestCookies } from '../support/next-headers';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

let env: IntegrationEnv;

beforeAll(async () => {
  env = await startIntegrationEnv();
});
afterAll(async () => {
  await stopIntegrationEnv(env);
});
beforeEach(() => {
  env.agents.setHandlers({});
});

describe('agentClient', () => {
  it('calls the configured agent host with the access token of the session', async () => {
    const token = await installSession('tok-agents');
    env.agents.setHandlers({ listAgents: () => ({ agents: [{ name: 'support' }] }) });
    const before = env.agents.registryCalls.length;

    const client = await agentClient();
    const result = await callAgents('ListAgents', () => client.listAgents({ orgPrn: 'prn:org:a' }));

    expect(result.ok && result.value.agents.map((agent) => agent.name)).toEqual(['support']);
    expect(env.agents.registryCalls.slice(before).map((call) => [call.method, call.authorization])).toEqual([['ListAgents', `Bearer ${token}`]]);
  });

  it('gives a refusal of the agent host as data', async () => {
    await installSession();
    const client = await agentClient();
    const result = await callAgents('GetAgent', () => client.getAgent({ agentPrn: 'prn:agent:x' }));
    expect(result.ok ? null : result.error.presentation).toBe('forbidden');
  });

  it('redirects to the login route when there is no session', async () => {
    setRequestCookies({});
    await expect(agentClient()).rejects.toMatchObject({ digest: expect.stringMatching(/^NEXT_REDIRECT;.*\/auth\/login/) as unknown });
  });
});
