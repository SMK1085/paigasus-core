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

  it('reports the three capabilities', () => {
    expect(DEV_AGENTS_DESCRIPTOR).toEqual({ service: 'agents', version: '0.0.0-dev', capabilities: ['agents.registry', 'agents.operations', 'agents.approvals'] });
  });

  it('has one inbox that needs attention: one dead event and one open approval, owned by the dev user', () => {
    const handlers = devAgentsWorld();
    const { inboxes } = handlers.listOperatedInboxes?.({ orgPrn: ORG_PRN, needsAttention: true, pageSize: 50, pageToken: '' } as never) as {
      inboxes: { inboxPrn: string; deadEvents: bigint; openApprovals: bigint; access: number }[];
    };
    expect(inboxes).toHaveLength(1);
    expect(inboxes[0]).toMatchObject({ deadEvents: 1n, openApprovals: 1n, access: 1 });
    const inboxPrn = inboxes[0]?.inboxPrn ?? '';
    const events = handlers.listInboxEvents?.({ inboxPrn, status: 3, pageSize: 50, pageToken: '' } as never) as { events: { eventId: string; status: number }[] };
    expect(events.events.map((event) => event.status)).toEqual([3]);
    const detail = handlers.getInboxEvent?.({ inboxPrn, eventId: events.events[0]?.eventId } as never) as { content: { subject: string }; runs: unknown[] };
    expect(detail.content.subject).not.toBe('');
    expect(detail.runs).toHaveLength(1);
    const pending = handlers.listPendingApprovals?.({ orgPrn: ORG_PRN, pageSize: 50, pageToken: '' } as never) as { approvals: { approval?: { tool: string } }[] };
    expect(pending.approvals).toHaveLength(1);
    expect(pending.approvals[0]?.approval?.tool).toBe('calendar');
  });

  it('lists nothing for another organization, and refuses an unknown inbox', () => {
    const handlers = devAgentsWorld();
    const other = 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000ffff';
    expect((handlers.listOperatedInboxes?.({ orgPrn: other } as never) as { inboxes: unknown[] }).inboxes).toEqual([]);
    expect((handlers.listPendingApprovals?.({ orgPrn: other } as never) as { approvals: unknown[] }).approvals).toEqual([]);
    expect(() => handlers.getOperatedInbox?.({ inboxPrn: 'prn:pgs:agents::0190a100-0000-7000-8000-00000000d002:inbox/0190a1f1-0000-7000-8000-00000000ffff' } as never)).toThrow();
  });

  // SMA-799 Task 11: the browser can replay the dead event and decide the approval.
  describe('the writes', () => {
    const inboxPrn = 'prn:pgs:agents::0190a100-0000-7000-8000-00000000d002:inbox/0190a1f1-0000-7000-8000-00000000b001';
    const eventId = '0190a1f2-0000-7000-8000-00000000c001';
    const approvalId = '0190a1f3-0000-7000-8000-00000000d001';

    it('replays the dead event: pending, then done after the third read, with the approval still open', () => {
      const handlers = devAgentsWorld();
      const status = (): number => (handlers.getInboxEvent?.({ inboxPrn, eventId } as never) as { event: { status: number } }).event.status;
      expect(handlers.replayInboxEvent?.({ inboxPrn, eventId, confirmEndApproval: false } as never)).toMatchObject({ waitingOnApproval: false });
      expect([status(), status(), status()]).toEqual([1, 1, 2]);
      const inbox = handlers.getOperatedInbox?.({ inboxPrn } as never) as { inbox: { deadEvents: bigint; openApprovals: bigint } };
      expect(inbox.inbox).toMatchObject({ deadEvents: 0n, openApprovals: 1n });
    });

    it('answers a second replay with event-not-dead', () => {
      const handlers = devAgentsWorld();
      handlers.replayInboxEvent?.({ inboxPrn, eventId } as never);
      expect(() => handlers.replayInboxEvent?.({ inboxPrn, eventId } as never)).toThrow();
    });

    it('records one decision, removes the approval from the list, and closes a different second decision', () => {
      const handlers = devAgentsWorld();
      const approve = { inboxPrn, approvalId, decision: 1 } as never;
      expect(handlers.decidePendingApproval?.(approve)).toMatchObject({ approval: { decision: 1 } });
      expect(handlers.decidePendingApproval?.(approve)).toMatchObject({ approval: { decision: 1 } });
      expect(() => handlers.decidePendingApproval?.({ inboxPrn, approvalId, decision: 2 } as never)).toThrow();
      expect((handlers.listPendingApprovals?.({ orgPrn: ORG_PRN } as never) as { approvals: unknown[] }).approvals).toEqual([]);
    });

    it('keeps the state in one world, so a new world starts again', () => {
      devAgentsWorld().replayInboxEvent?.({ inboxPrn, eventId } as never);
      const fresh = devAgentsWorld().getInboxEvent?.({ inboxPrn, eventId } as never) as { event: { status: number } };
      expect(fresh.event.status).toBe(3);
    });
  });
});
