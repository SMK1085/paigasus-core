// SPDX-License-Identifier: Apache-2.0
//
// The sample agents of the dev stack: one active, one archived and one with an inbox. The dev stack
// has no automated run, so this test holds the data that its agents console shows.
import { Code, ConnectError } from '@connectrpc/connect';
import { describe, expect, it } from 'vitest';
import { DEV_AGENTS_DESCRIPTOR, devAgentsWorld, devWorld } from '../../testing/index';

const ORG_PRN = 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000d002';
const request = { orgPrn: ORG_PRN, includeArchived: false, pageSize: 50, pageToken: '' };

describe('devWorld', () => {
  it('gives the organization one active service account and one disabled one', () => {
    const answer = devWorld()['serviceAccounts.listServiceAccounts']?.({ ownerPrn: ORG_PRN, limit: 200, offset: 0n } as never, {} as never) as {
      serviceAccounts: { name: string; status: string }[];
    };
    expect(answer.serviceAccounts.map((account) => [account.name, account.status])).toEqual([
      ['build-bot', 'active'],
      ['retired-bot', 'disabled'],
    ]);
  });
});

describe('devWorld, one service account', () => {
  const get = (prn: string): unknown => devWorld()['serviceAccounts.getServiceAccount']?.({ prn } as never, {} as never);

  it('gives the account of a PRN with its owner, and no account for an unknown PRN', () => {
    expect(get('prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d301')).toMatchObject({ serviceAccount: { name: 'build-bot', ownerPrn: ORG_PRN, status: 'active' } });
    expect(() => get('prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000ffff')).toThrow();
  });
});

describe('devAgentsWorld', () => {
  it('opens a new inbox as an empty inbox, and keeps an unknown one forbidden', () => {
    const handlers = devAgentsWorld();
    const agentPrn = (handlers.listAgents?.(request as never) as { agents: { agentPrn: string }[] }).agents[0]?.agentPrn ?? '';
    const bound = handlers.createInbox?.({ agentPrn, principalPrn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d301' } as never) as { inbox: { inboxPrn: string } };
    const inboxPrn = bound.inbox.inboxPrn;
    expect(handlers.getOperatedInbox?.({ inboxPrn } as never)).toMatchObject({ inbox: { inboxPrn, agentName: 'sample-active', deadEvents: 0n, openApprovals: 0n } });
    expect(handlers.listInboxEvents?.({ inboxPrn, status: 0 } as never)).toMatchObject({ events: [] });
    expect(handlers.listRuns?.({ scope: { case: 'inboxPrn', value: inboxPrn } } as never)).toEqual({ runs: [] });
    expect(handlers.listPendingApprovals?.({ orgPrn: ORG_PRN, inboxPrn } as never)).toEqual({ approvals: [] });
    expect(handlers.listMemoryFiles?.({ inboxPrn } as never)).toMatchObject({ files: [] });
    expect(handlers.listOperatedInboxes?.({ orgPrn: ORG_PRN, needsAttention: false, agentPrn } as never)).toMatchObject({ inboxes: [{ inboxPrn }] });
    expect(() => handlers.getOperatedInbox?.({ inboxPrn: `${inboxPrn}0` } as never)).toThrow();
  });

  it('lists the two active agents, and all three with includeArchived', () => {
    const handlers = devAgentsWorld();
    const active = handlers.listAgents?.(request as never) as { agents: { name: string }[] };
    const all = handlers.listAgents?.({ ...request, includeArchived: true } as never) as { agents: { name: string }[] };
    expect(active.agents.map((agent) => agent.name)).toEqual(['sample-active', 'sample-inbox']);
    expect(all.agents.map((agent) => agent.name)).toEqual(['sample-active', 'sample-archived', 'sample-inbox']);
  });

  it('lists two external agents, and no kind of agent takes a name of the other kind', () => {
    const handlers = devAgentsWorld();
    const listed = handlers.listExternalAgents?.(request as never) as { agents: { label: string }[] };
    expect(listed.agents.map((agent) => agent.label)).toEqual(['travel-planner', 'price-watch']);
    expect(() => handlers.createAgent?.({ orgPrn: ORG_PRN, name: 'price-watch', tools: [] } as never)).toThrow();
    // As the host: between the two kinds, the case counts.
    expect(() => handlers.createAgent?.({ orgPrn: ORG_PRN, name: 'Price-Watch', tools: [] } as never)).not.toThrow();
    expect(() =>
      handlers.registerExternalAgent?.({
        orgPrn: ORG_PRN,
        label: 'sample-active',
        protocol: 1,
        protocolVersion: '',
        description: '',
        url: 'https://a.example.com',
        entryPaths: [],
        healthPath: '',
      } as never),
    ).toThrow('the fake agent host refused the call');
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

  it('seeds a credential for the first external agent only', () => {
    const request = { orgPrn: ORG_PRN, includeArchived: false, pageSize: 0, pageToken: '' };
    const listed = devAgentsWorld().listExternalAgents?.(request as never) as { agents: { label: string; credentialSet: boolean }[] };
    expect(listed.agents.map((agent) => [agent.label, agent.credentialSet])).toEqual([
      ['travel-planner', true],
      ['price-watch', false],
    ]);
  });

  it('reports the eight capabilities', () => {
    expect(DEV_AGENTS_DESCRIPTOR).toEqual({
      service: 'agents',
      version: '0.0.0-dev',
      capabilities: ['agents.registry', 'agents.operations', 'agents.approvals', 'agents.memory', 'agents.timers', 'agents.authoring', 'agents.external', 'agents.external.credential'],
    });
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

  describe('as the real host answers', () => {
    const inboxPrn = 'prn:pgs:agents::0190a100-0000-7000-8000-00000000d002:inbox/0190a1f1-0000-7000-8000-00000000b001';
    const otherInbox = 'prn:pgs:agents::0190a100-0000-7000-8000-00000000d002:inbox/0190a1f1-0000-7000-8000-00000000ffff';
    const eventId = '0190a1f2-0000-7000-8000-00000000c001';
    const approvalId = '0190a1f3-0000-7000-8000-00000000d001';
    const reasonOf = (fn: () => unknown): string | undefined => {
      try {
        fn();
      } catch (error) {
        return (ConnectError.from(error).details[0] as { value?: { reason?: string } } | undefined)?.value?.reason;
      }
      return undefined;
    };
    const countAndList = (handlers: ReturnType<typeof devAgentsWorld>): [bigint, number] => [
      (handlers.getOperatedInbox?.({ inboxPrn } as never) as { inbox: { openApprovals: bigint } }).inbox.openApprovals,
      (handlers.listPendingApprovals?.({ orgPrn: ORG_PRN, inboxPrn } as never) as { approvals: unknown[] }).approvals.length,
    ];

    it('answers a decision in another inbox with approval-forbidden', () => {
      expect(reasonOf(() => devAgentsWorld().decidePendingApproval?.({ inboxPrn: otherInbox, approvalId, decision: 1 } as never))).toBe('approval-forbidden');
    });

    it('keeps both runs after a replay, the newest first', () => {
      const handlers = devAgentsWorld();
      handlers.replayInboxEvent?.({ inboxPrn, eventId } as never);
      for (let i = 0; i < 3; i += 1) handlers.getInboxEvent?.({ inboxPrn, eventId } as never);
      const detail = handlers.getInboxEvent?.({ inboxPrn, eventId } as never) as { runs: { status: string; startedAt: { seconds: bigint } }[] };
      expect(detail.runs.map((run) => run.status)).toEqual(['deferred', 'failed']);
      expect(detail.runs[0]?.startedAt.seconds).toBeGreaterThan(detail.runs[1]?.startedAt.seconds ?? 0n);
      expect((handlers.listRuns?.({ scope: { case: 'inboxPrn', value: inboxPrn } } as never) as { runs: unknown[] }).runs).toHaveLength(2);
    });

    it('makes the open count and the open list agree in each state, and reads of the count move nothing', () => {
      const handlers = devAgentsWorld();
      expect(countAndList(handlers)).toEqual([1n, 1]);
      handlers.replayInboxEvent?.({ inboxPrn, eventId } as never);
      for (let i = 0; i < 5; i += 1) expect(countAndList(handlers)).toEqual([1n, 1]);
      expect((handlers.getInboxEvent?.({ inboxPrn, eventId } as never) as { event: { status: number } }).event.status).toBe(1);
      handlers.decidePendingApproval?.({ inboxPrn, approvalId, decision: 1 } as never);
      expect(countAndList(handlers)).toEqual([0n, 0]);
    });

    it('has an argsHash of 64 hex characters', () => {
      const row = (devAgentsWorld().listPendingApprovals?.({ orgPrn: ORG_PRN } as never) as { approvals: { approval: { argsHash: string } }[] }).approvals[0];
      expect(row?.approval.argsHash).toMatch(/^[0-9a-f]{64}$/);
    });

    it('can ask for the confirmation: replay-ends-approval, then the owner confirms', () => {
      const handlers = devAgentsWorld({ replayEndsApproval: true });
      expect(reasonOf(() => handlers.replayInboxEvent?.({ inboxPrn, eventId, confirmEndApproval: false } as never))).toBe('replay-ends-approval');
      handlers.replayInboxEvent?.({ inboxPrn, eventId, confirmEndApproval: true } as never);
      expect(countAndList(handlers)).toEqual([0n, 0]);
    });

    it('refuses an archived agent, and answers waiting_on_approval when asked', () => {
      expect(reasonOf(() => devAgentsWorld({ archived: true }).replayInboxEvent?.({ inboxPrn, eventId } as never))).toBe('agent-archived');
      expect((devAgentsWorld({ archived: true }).getOperatedInbox?.({ inboxPrn } as never) as { inbox: { agentArchived: boolean } }).inbox.agentArchived).toBe(true);
      expect(devAgentsWorld({ waitingOnApproval: true }).replayInboxEvent?.({ inboxPrn, eventId } as never)).toMatchObject({ waitingOnApproval: true, event: { waitingOnApproval: true } });
    });

    it('can let the event die again at the third read, with replay count 1', () => {
      const handlers = devAgentsWorld({ secondDeath: true });
      handlers.replayInboxEvent?.({ inboxPrn, eventId } as never);
      for (let i = 0; i < 2; i += 1) handlers.getInboxEvent?.({ inboxPrn, eventId } as never);
      expect(handlers.getInboxEvent?.({ inboxPrn, eventId } as never)).toMatchObject({ event: { status: 3, replayCount: 1 } });
    });

    it('gives each completed replay its own run: a distinct id, start and end, and the earlier runs stay as they were', () => {
      const handlers = devAgentsWorld({ secondDeath: true });
      type Run = { runId: string; startedAt: { seconds: bigint }; finishedAt: { seconds: bigint } };
      const runs = (): Run[] => (handlers.getInboxEvent?.({ inboxPrn, eventId } as never) as { runs: Run[] }).runs;
      const finish = (): void => {
        handlers.replayInboxEvent?.({ inboxPrn, eventId } as never);
        for (let i = 0; i < 3; i += 1) handlers.getInboxEvent?.({ inboxPrn, eventId } as never);
      };
      finish();
      const afterOne = runs();
      finish();
      const afterTwo = runs();
      expect(afterOne).toHaveLength(2);
      expect(afterTwo).toHaveLength(3);
      // The earlier runs are unchanged, and the new run is first and different from every earlier one.
      expect(afterTwo.slice(1)).toEqual(afterOne);
      const [fresh, ...older] = afterTwo as [Run, ...Run[]];
      for (const old of older) {
        expect(fresh.runId).not.toBe(old.runId);
        expect(fresh.startedAt.seconds).not.toBe(old.startedAt.seconds);
        expect(fresh.finishedAt.seconds).not.toBe(old.finishedAt.seconds);
      }
      expect(new Set(afterTwo.map((run) => run.runId)).size).toBe(3);
    });

    it('can make the dev user an administrator: no private field, no decision, the confirmation is refused', () => {
      const handlers = devAgentsWorld({ admin: true, replayEndsApproval: true });
      const detail = handlers.getInboxEvent?.({ inboxPrn, eventId } as never) as { access: number; content?: unknown; runs: { finalOutput?: string; error?: string }[] };
      expect(detail.access).toBe(2);
      expect(detail.content).toBeUndefined();
      expect(detail.runs[0]?.finalOutput).toBeUndefined();
      expect(detail.runs[0]?.error).toBeUndefined();
      const row = (handlers.listPendingApprovals?.({ orgPrn: ORG_PRN } as never) as { approvals: { approval?: unknown; hidden: number }[] }).approvals[0];
      expect(row?.approval).toBeUndefined();
      expect(row?.hidden).toBe(1);
      expect(reasonOf(() => handlers.decidePendingApproval?.({ inboxPrn, approvalId, decision: 1 } as never))).toBe('approval-forbidden');
      expect(reasonOf(() => handlers.replayInboxEvent?.({ inboxPrn, eventId, confirmEndApproval: true } as never))).toBe('replay-ends-approval');
    });
  });
});

describe('devAgentsWorld: memory', () => {
  const INBOX_PRN = 'prn:pgs:agents::0190a100-0000-7000-8000-00000000d002:inbox/0190a1f1-0000-7000-8000-00000000b001';
  const code = (fn: () => unknown): { code: Code; reason: string } => {
    try {
      fn();
    } catch (error) {
      const e = ConnectError.from(error);
      return { code: e.code, reason: (e.details[0] as unknown as { value: { reason: string } }).value.reason };
    }
    throw new Error('no error');
  };

  it('lists two files in byte order, with sizes and no content, and the limit', () => {
    const list = devAgentsWorld().listMemoryFiles?.({ inboxPrn: INBOX_PRN } as never) as { files: { path: string; sizeBytes: bigint }[]; maxFileBytes: bigint };
    expect(list.files).toHaveLength(2);
    expect(list.files.map((file) => file.path)).toEqual([...list.files.map((file) => file.path)].sort());
    expect(JSON.stringify(list, (_k, v: unknown) => (typeof v === 'bigint' ? v.toString() : v))).not.toContain('content');
    expect(list.maxFileBytes).toBeGreaterThan(0n);
  });

  it('refuses an unknown inbox with forbidden, and an admin read of a file with forbidden', () => {
    expect(code(() => devAgentsWorld().listMemoryFiles?.({ inboxPrn: 'prn:pgs:agents::0190a100-0000-7000-8000-00000000d002:inbox/0190a1f1-0000-7000-8000-00000000ffff' } as never))).toEqual({
      code: Code.PermissionDenied,
      reason: 'forbidden',
    });
    const admin = devAgentsWorld({ admin: true });
    const first = (admin.listMemoryFiles?.({ inboxPrn: INBOX_PRN } as never) as { files: { path: string }[] }).files[0]?.path;
    expect(code(() => admin.getMemoryFile?.({ inboxPrn: INBOX_PRN, path: first } as never))).toEqual({ code: Code.PermissionDenied, reason: 'forbidden' });
  });

  it('follows the order of the host on a put: access, archive, expectation, path, conflict, limit', () => {
    const put = (options: Parameters<typeof devAgentsWorld>[0], req: Record<string, unknown>) =>
      code(() => devAgentsWorld(options).putMemoryFile?.({ inboxPrn: INBOX_PRN, path: '/x.md', content: 'c', expected: { case: 'mustNotExist', value: true }, ...req } as never));
    // Access before archive.
    expect(put({ admin: true, archived: true }, {})).toEqual({ code: Code.PermissionDenied, reason: 'forbidden' });
    // Archive before path.
    expect(put({ archived: true }, { path: 'bad' })).toEqual({ code: Code.FailedPrecondition, reason: 'agent-archived' });
    // Expectation before path.
    expect(put({}, { path: 'bad', expected: {} })).toEqual({ code: Code.InvalidArgument, reason: 'invalid-agent-field' });
    // Path before conflict.
    expect(put({}, { path: 'bad' })).toEqual({ code: Code.InvalidArgument, reason: 'invalid-memory-file' });
    // A create of an existing file is a conflict.
    const world = devAgentsWorld();
    const existing = (world.listMemoryFiles?.({ inboxPrn: INBOX_PRN } as never) as { files: { path: string }[] }).files[0]?.path;
    expect(code(() => world.putMemoryFile?.({ inboxPrn: INBOX_PRN, path: existing, content: 'c', expected: { case: 'mustNotExist', value: true } } as never))).toEqual({
      code: Code.Aborted,
      reason: 'memory-conflict',
    });
    // The limit last.
    expect(put({}, { content: 'x'.repeat(70_000) })).toEqual({ code: Code.FailedPrecondition, reason: 'memory-limit-reached' });
  });

  it('writes, reads back with a new version, and deletes with the version', () => {
    const world = devAgentsWorld();
    world.putMemoryFile?.({ inboxPrn: INBOX_PRN, path: '/new.md', content: 'one', expected: { case: 'mustNotExist', value: true } } as never);
    const first = world.getMemoryFile?.({ inboxPrn: INBOX_PRN, path: '/new.md' } as never) as { content: string; version: string };
    expect(first.content).toBe('one');
    world.putMemoryFile?.({ inboxPrn: INBOX_PRN, path: '/new.md', content: 'two', expected: { case: 'version', value: first.version } } as never);
    const second = world.getMemoryFile?.({ inboxPrn: INBOX_PRN, path: '/new.md' } as never) as { content: string; version: string };
    expect(second.version).not.toBe(first.version);
    expect(code(() => world.deleteMemoryFile?.({ inboxPrn: INBOX_PRN, path: '/new.md', version: first.version } as never))).toEqual({ code: Code.Aborted, reason: 'memory-conflict' });
    world.deleteMemoryFile?.({ inboxPrn: INBOX_PRN, path: '/new.md', version: second.version } as never);
    expect(code(() => world.getMemoryFile?.({ inboxPrn: INBOX_PRN, path: '/new.md' } as never))).toEqual({ code: Code.NotFound, reason: 'not-found' });
  });
});

describe('devAgentsWorld: timers', () => {
  const INBOX_PRN = 'prn:pgs:agents::0190a100-0000-7000-8000-00000000d002:inbox/0190a1f1-0000-7000-8000-00000000b001';
  type Listed = { timers: { timerId: string; note?: string; failure?: string }[]; access: number };

  it('holds agents.timers and lists two timers of the dev inbox, with the note for the owner', () => {
    expect(DEV_AGENTS_DESCRIPTOR.capabilities).toContain('agents.timers');
    const listed = devAgentsWorld().listTimers?.({ inboxPrn: INBOX_PRN, filter: 1 } as never) as Listed;
    expect(listed.timers).toHaveLength(2);
    expect(listed.timers.every((timer) => typeof timer.note === 'string')).toBe(true);
  });

  it('gives an admin no note and no failure text, also in a change answer', () => {
    const admin = devAgentsWorld({ admin: true });
    const listed = admin.listTimers?.({ inboxPrn: INBOX_PRN, filter: 1 } as never) as Listed;
    expect(listed.access).toBe(2);
    expect(listed.timers).toHaveLength(2);
    for (const timer of listed.timers) expect('note' in timer || 'failure' in timer).toBe(false);
    const paused = admin.pauseTimer?.({ inboxPrn: INBOX_PRN, timerId: '0190a1f4-0000-7000-8000-00000000f001' } as never) as { timer: { status: number; note?: string } };
    expect(paused.timer.status).toBe(2);
    expect('note' in paused.timer).toBe(false);
  });

  it('uses UUID ids, so a pause of a dev timer through the handlers works', () => {
    const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
    const listed = devAgentsWorld().listTimers?.({ inboxPrn: INBOX_PRN, filter: 1 } as never) as Listed;
    for (const timer of listed.timers) expect(timer.timerId).toMatch(UUID);
    const world = devAgentsWorld();
    const paused = world.pauseTimer?.({ inboxPrn: INBOX_PRN, timerId: listed.timers[0]?.timerId } as never) as { timer: { status: number } };
    expect(paused.timer.status).toBe(2);
  });

  it('lists no timer for a new inbox, with its access, and answers not-found for a timer id on it', () => {
    const world = devAgentsWorld();
    const principalPrn = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d001';
    const { agent } = world.createAgent?.({ orgPrn: ORG_PRN, name: 'timers-new', model: 'claude-opus-5-5', instructions: 'x', tools: [], egressDomains: { domains: [] } } as never) as {
      agent: { agentPrn: string };
    };
    const { inbox } = world.createInbox?.({ agentPrn: agent.agentPrn, principalPrn } as never) as { inbox: { inboxPrn: string } };
    const listed = world.listTimers?.({ inboxPrn: inbox.inboxPrn, filter: 1 } as never) as Listed;
    expect(listed.timers).toEqual([]);
    expect(listed.access).toBe(1);
    const reason = (call: () => unknown): unknown => {
      try {
        call();
      } catch (error) {
        return ConnectError.from(error).code;
      }
      return undefined;
    };
    for (const method of ['pauseTimer', 'resumeTimer', 'cancelTimer'] as const) {
      expect(reason(() => world[method]?.({ inboxPrn: inbox.inboxPrn, timerId: '0190a1f4-0000-7000-8000-00000000f001' } as never))).toBe(Code.NotFound);
    }
    expect(() => world.listTimers?.({ inboxPrn: INBOX_PRN.replace('b001', 'ffff'), filter: 1 } as never)).toThrow();
  });

  it('gives not-found, not agent-archived, for an unknown timer on a new inbox in an archived world', () => {
    const world = devAgentsWorld({ archived: true });
    const principalPrn = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d001';
    const { agent } = world.createAgent?.({ orgPrn: ORG_PRN, name: 'timers-arch', model: 'claude-opus-5-5', instructions: 'x', tools: [], egressDomains: { domains: [] } } as never) as {
      agent: { agentPrn: string };
    };
    const { inbox } = world.createInbox?.({ agentPrn: agent.agentPrn, principalPrn } as never) as { inbox: { inboxPrn: string } };
    const reason = (call: () => unknown): unknown => {
      try {
        call();
      } catch (error) {
        return ConnectError.from(error).code;
      }
      return undefined;
    };
    for (const method of ['pauseTimer', 'resumeTimer', 'cancelTimer'] as const) {
      expect(reason(() => world[method]?.({ inboxPrn: inbox.inboxPrn, timerId: '0190a1f4-0000-7000-8000-00000000f001' } as never))).toBe(Code.NotFound);
      expect(reason(() => world[method]?.({ inboxPrn: INBOX_PRN, timerId: '0190a1f4-0000-7000-8000-00000000f001' } as never))).toBe(Code.FailedPrecondition);
    }
  });

  it('keeps the change in one world, refuses an unknown inbox and an archived agent', () => {
    const world = devAgentsWorld();
    world.cancelTimer?.({ inboxPrn: INBOX_PRN, timerId: '0190a1f4-0000-7000-8000-00000000f002' } as never);
    expect((world.listTimers?.({ inboxPrn: INBOX_PRN, filter: 1 } as never) as Listed).timers.map((timer) => timer.timerId)).toEqual(['0190a1f4-0000-7000-8000-00000000f001']);
    expect((devAgentsWorld().listTimers?.({ inboxPrn: INBOX_PRN, filter: 1 } as never) as Listed).timers).toHaveLength(2);
    expect(() => world.listTimers?.({ inboxPrn: INBOX_PRN.replace('b001', 'ffff'), filter: 1 } as never)).toThrow();
    expect(() => devAgentsWorld({ archived: true }).pauseTimer?.({ inboxPrn: INBOX_PRN, timerId: '0190a1f4-0000-7000-8000-00000000f001' } as never)).toThrow();
  });
});

// SMA-1001: the setup of an agent in the console.
describe('devAgentsWorld: agent setup', () => {
  const OTHER_ORG = 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000ffff';
  const PRINCIPAL = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d001';
  const create = { orgPrn: ORG_PRN, name: 'triage', model: 'claude-opus-5-5', instructions: 'Sort the tickets.', tools: ['memory'], egressDomains: { domains: ['a.example.com'] } };
  type Created = { agent: { agentPrn: string } };
  const names = (handlers: ReturnType<typeof devAgentsWorld>): string[] => (handlers.listAgents?.(request as never) as { agents: { name: string }[] }).agents.map((agent) => agent.name);

  it('offers two sorted models, the tools of a host with a sandbox, one egress pattern and a free gateway', () => {
    expect(devAgentsWorld().getAgentOptions?.({ orgPrn: ORG_PRN } as never)).toEqual({
      models: ['claude-opus-5-5', 'claude-sonnet-5-5'],
      tools: ['memory', 'send_message', 'Bash', 'schedule_follow_up', 'create_schedule', 'list_timers', 'cancel_timer'],
      egressAllowDomains: ['*.example.com'],
      gatewayOrgTaken: false,
    });
  });

  it('shows a created agent in the list and on its own read, in this world only', () => {
    const handlers = devAgentsWorld();
    const { agent } = handlers.createAgent?.(create as never) as Created;
    expect(agent).toMatchObject({ orgPrn: ORG_PRN, name: 'triage', model: 'claude-opus-5-5', instructions: 'Sort the tickets.', tools: ['memory'], egressDomains: ['a.example.com'], version: 1n });
    expect(names(handlers)).toEqual(['sample-active', 'sample-inbox', 'triage']);
    expect(handlers.getAgent?.({ agentPrn: agent.agentPrn } as never)).toEqual({ agent });
    expect(handlers.listInboxes?.({ agentPrn: agent.agentPrn } as never)).toEqual({ inboxes: [] });
    expect(names(devAgentsWorld())).toEqual(['sample-active', 'sample-inbox']);
  });

  it('shows a bound inbox on its agent', () => {
    const handlers = devAgentsWorld();
    const { agent } = handlers.createAgent?.(create as never) as Created;
    const { inbox } = handlers.createInbox?.({ agentPrn: agent.agentPrn, principalPrn: PRINCIPAL } as never) as { inbox: { inboxPrn: string } };
    expect(inbox).toMatchObject({ agentPrn: agent.agentPrn, principalPrn: PRINCIPAL });
    expect(inbox.inboxPrn).toMatch(/^prn:pgs:agents::0190a100-0000-7000-8000-00000000d002:inbox\/[0-9a-f-]{36}$/);
    expect(handlers.listInboxes?.({ agentPrn: agent.agentPrn } as never)).toEqual({ inboxes: [inbox] });
  });

  it('answers forbidden for another organization and for an unknown agent', () => {
    const handlers = devAgentsWorld();
    expect(() => handlers.getAgentOptions?.({ orgPrn: OTHER_ORG } as never)).toThrow(ConnectError);
    expect(() => handlers.createAgent?.({ ...create, orgPrn: OTHER_ORG } as never)).toThrow(ConnectError);
    expect(() => handlers.createInbox?.({ agentPrn: 'prn:pgs:agents::0190a100-0000-7000-8000-00000000d002:agent/0190a1f0-0000-7000-8000-00000000ffff', principalPrn: PRINCIPAL } as never)).toThrow(
      ConnectError,
    );
  });

  const refusalOf = (call: () => unknown): { code: Code; reason: string | undefined } => {
    try {
      call();
    } catch (error) {
      const refused = ConnectError.from(error);
      return { code: refused.code, reason: (refused.details[0] as { value?: { reason: string } } | undefined)?.value?.reason };
    }
    throw new Error('expected a refusal');
  };

  it('refuses a second active agent with the same name, as the host does', () => {
    const handlers = devAgentsWorld();
    handlers.createAgent?.(create as never);
    expect(refusalOf(() => handlers.createAgent?.(create as never))).toEqual({ code: Code.AlreadyExists, reason: 'agent-name-taken' });
    expect(refusalOf(() => handlers.createAgent?.({ ...create, name: 'sample-active' } as never))).toEqual({ code: Code.AlreadyExists, reason: 'agent-name-taken' });
    // The name of an archived agent is free.
    expect(() => handlers.createAgent?.({ ...create, name: 'sample-archived' } as never)).not.toThrow();
  });

  it('refuses a timer tool that creates with no list and cancel tools, as the host does', () => {
    const handlers = devAgentsWorld();
    for (const tools of [['schedule_follow_up'], ['create_schedule', 'list_timers'], ['create_schedule', 'cancel_timer']]) {
      expect(refusalOf(() => handlers.createAgent?.({ ...create, tools } as never))).toEqual({ code: Code.InvalidArgument, reason: 'invalid-agent-field' });
    }
    expect(() => handlers.createAgent?.({ ...create, tools: ['schedule_follow_up', 'list_timers', 'cancel_timer'] } as never)).not.toThrow();
  });

  it('refuses a second inbox for the same agent and principal, and allows another principal', () => {
    const handlers = devAgentsWorld();
    const { agent } = handlers.createAgent?.(create as never) as Created;
    const bind = (principalPrn: string): unknown => handlers.createInbox?.({ agentPrn: agent.agentPrn, principalPrn } as never);
    bind(PRINCIPAL);
    expect(refusalOf(() => bind(PRINCIPAL))).toEqual({ code: Code.AlreadyExists, reason: 'inbox-exists' });
    expect(() => bind('prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d302')).not.toThrow();
  });

  it('refuses a bind to an archived agent', () => {
    const handlers = devAgentsWorld();
    const all = handlers.listAgents?.({ ...request, includeArchived: true } as never) as { agents: { agentPrn: string; name: string }[] };
    const archivedPrn = all.agents.find((agent) => agent.name === 'sample-archived')?.agentPrn ?? '';
    expect(refusalOf(() => handlers.createInbox?.({ agentPrn: archivedPrn, principalPrn: PRINCIPAL } as never))).toEqual({ code: Code.FailedPrecondition, reason: 'agent-archived' });
    // With the archived option, the agent of the sample inbox is archived too.
    const archived = devAgentsWorld({ archived: true });
    const inboxAgent = all.agents.find((agent) => agent.name === 'sample-inbox')?.agentPrn ?? '';
    expect(refusalOf(() => archived.createInbox?.({ agentPrn: inboxAgent, principalPrn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d302' } as never))).toEqual({
      code: Code.FailedPrecondition,
      reason: 'agent-archived',
    });
  });
});

// Each inbox has its own access. The rules are the rules of the host.
describe('devAgentsWorld: the access of each inbox', () => {
  const ME = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d001';
  const BUILD_BOT = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d301';
  const PERSON = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d999';
  const [OWNER, ADMIN, ADMIN_SERVICE_ACCOUNT] = [1, 2, 3];

  const bind = (admin: boolean, principalPrn: string) => {
    const handlers = devAgentsWorld({ admin });
    const agents = (handlers.listAgents?.(request as never) as { agents: { agentPrn: string }[] }).agents;
    const { inbox } = handlers.createInbox?.({ agentPrn: agents[0]?.agentPrn, principalPrn } as never) as { inbox: { inboxPrn: string } };
    return { handlers, inboxPrn: inbox.inboxPrn };
  };

  it.each([
    ['the dev user', true, ME, OWNER],
    ['the dev user', false, ME, OWNER],
    ['a service account', true, BUILD_BOT, ADMIN_SERVICE_ACCOUNT],
    ['a service account', false, BUILD_BOT, ADMIN_SERVICE_ACCOUNT],
    ['another person', true, PERSON, ADMIN],
    ['another person', false, PERSON, ADMIN],
  ])('answers each read of an inbox of %s (admin: %s) with one access', (_label, admin, principalPrn, access) => {
    const { handlers, inboxPrn } = bind(admin, principalPrn);
    expect(handlers.getOperatedInbox?.({ inboxPrn } as never)).toMatchObject({ inbox: { access } });
    const listed = (handlers.listOperatedInboxes?.({ orgPrn: ORG_PRN, needsAttention: false } as never) as { inboxes: { inboxPrn: string; access: number }[] }).inboxes;
    expect(listed.find((inbox) => inbox.inboxPrn === inboxPrn)?.access).toBe(access);
    expect(handlers.listInboxEvents?.({ inboxPrn, status: 0 } as never)).toMatchObject({ access });
    expect(handlers.listMemoryFiles?.({ inboxPrn } as never)).toMatchObject({ access });
  });

  const write = (inboxPrn: string): never => ({ inboxPrn, path: '/n.md', content: 'one', expected: { case: 'mustNotExist', value: true } }) as never;

  it.each([
    ['the dev user', ME, OWNER],
    ['a service account', BUILD_BOT, ADMIN_SERVICE_ACCOUNT],
  ])('lets an admin read and write the memory of an inbox of %s', (_label, principalPrn, access) => {
    const { handlers, inboxPrn } = bind(true, principalPrn);
    handlers.putMemoryFile?.(write(inboxPrn));
    const file = handlers.getMemoryFile?.({ inboxPrn, path: '/n.md' } as never) as { content: string; version: string; access: number };
    expect(file).toMatchObject({ content: 'one', access });
    handlers.deleteMemoryFile?.({ inboxPrn, path: '/n.md', version: file.version } as never);
    expect(handlers.listMemoryFiles?.({ inboxPrn } as never)).toMatchObject({ files: [] });
  });

  it('gives an admin no private read and no write of the inbox of another person', () => {
    const { handlers, inboxPrn } = bind(true, PERSON);
    for (const call of [
      () => handlers.getMemoryFile?.({ inboxPrn, path: '/n.md' } as never),
      () => handlers.putMemoryFile?.(write(inboxPrn)),
      () => handlers.deleteMemoryFile?.({ inboxPrn, path: '/n.md', version: '1' } as never),
    ]) {
      expect(call).toThrow(expect.objectContaining({ code: Code.PermissionDenied }));
    }
  });
});
