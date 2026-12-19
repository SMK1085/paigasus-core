// SPDX-License-Identifier: Apache-2.0
//
// The sample agents of the dev stack: one active, one archived and one with an inbox. The dev stack
// has no automated run, so this test holds the data that its agents console shows.
import { Code, ConnectError } from '@connectrpc/connect';
import { describe, expect, it } from 'vitest';
import { DEV_AGENTS_DESCRIPTOR, devAgentsWorld } from '../../testing/index';

const ORG_PRN = 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000d002';
const request = { orgPrn: ORG_PRN, includeArchived: false, pageSize: 50, pageToken: '' };

describe('devAgentsWorld', () => {
  it('lists the two active agents, and all three with includeArchived', () => {
    const handlers = devAgentsWorld();
    const active = handlers.listAgents?.(request as never) as { agents: { name: string }[] };
    const all = handlers.listAgents?.({ ...request, includeArchived: true } as never) as { agents: { name: string }[] };
    expect(active.agents.map((agent) => agent.name)).toEqual(['sample-active', 'sample-inbox']);
    expect(all.agents.map((agent) => agent.name)).toEqual(['sample-active', 'sample-archived', 'sample-inbox']);
  });

  it('lists nothing for another organization', () => {
    const none = devAgentsWorld().listAgents?.({ ...request, orgPrn: 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000ffff' } as never) as { agents: unknown[] };
    expect(none.agents).toEqual([]);
  });

  it('gives exactly one inbox, to the agent that has one', () => {
    const handlers = devAgentsWorld();
    const all = handlers.listAgents?.({ ...request, includeArchived: true } as never) as { agents: { agentPrn: string }[] };
    const counts = all.agents.map((agent) => (handlers.listInboxes?.({ agentPrn: agent.agentPrn } as never) as { inboxes: unknown[] }).inboxes.length);
    expect(counts).toEqual([0, 0, 1]);
  });

  it('answers an unknown agent as the real host does: PermissionDenied with the reason `forbidden`', () => {
    let thrown: unknown;
    try {
      devAgentsWorld().getAgent?.({ agentPrn: 'prn:pgs:agents::0190a100-0000-7000-8000-00000000d002:agent/0190a1f0-0000-7000-8000-00000000ffff' } as never);
    } catch (error) {
      thrown = error;
    }
    expect(ConnectError.from(thrown).code).toBe(Code.PermissionDenied);
    expect(ConnectError.from(thrown).details).toMatchObject([{ value: { reason: 'forbidden', domain: 'agents.paigasus.io' } }]);
  });

  it('answers ListInboxes for an unknown agent as PermissionDenied with the reason `forbidden`, not an empty list', () => {
    let thrown: unknown;
    try {
      devAgentsWorld().listInboxes?.({ agentPrn: 'prn:pgs:agents::0190a100-0000-7000-8000-00000000d002:agent/0190a1f0-0000-7000-8000-00000000ffff' } as never);
    } catch (error) {
      thrown = error;
    }
    expect(ConnectError.from(thrown).code).toBe(Code.PermissionDenied);
    expect(ConnectError.from(thrown).details).toMatchObject([{ value: { reason: 'forbidden', domain: 'agents.paigasus.io' } }]);
  });

  it('reports the registry capability', () => {
    expect(DEV_AGENTS_DESCRIPTOR).toEqual({ service: 'agents', version: '0.0.0-dev', capabilities: ['agents.registry'] });
  });
});
