// SPDX-License-Identifier: Apache-2.0
//
// The seven tables of the console on the DataTable layer (SMA-1136, SMA-1073): the view rows, the columns, the
// accessible names and the test ids. Each table has one `describe`.
import type { ReactElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import type { Agent, Inbox } from '@paigasus/sdk/agents';
import { DataTable } from '@paigasus/ui/data-table';
import type { AccessRow } from '../../app/(console)/orgs/[org]/agents/external/access/access-state';
import { accessTable } from '../../app/_components/agent-access-table';
import { AgentTable } from '../../app/_components/agent-table';
import { AttentionTable } from '../../app/_components/attention-table';
import { EventTable } from '../../app/_components/event-table';
import { replayCell, type EventTableContext, type EventTableRow } from '../../app/_components/event-table-definition';
import { ExternalAgentTable } from '../../app/_components/external-agent-table';
import { InboxTable } from '../../app/_components/inbox-table';
import { RunTable } from '../../app/_components/run-table';
import type { InboxTableRow } from '../../app/_components/inbox-table-definition';
import { agentPrn } from '../../lib/agent-prn';
import type { ExternalAgentRow } from '../../lib/external-view';
import { inboxPrn } from '../../lib/inbox-prn';
import type { AttentionRow, EventSummaryView, RunView } from '../../lib/operator-view';
import { dataTableProps } from '../support/elements';

const ORG = '0190a100-0000-7000-8000-00000000000a';
const T = { seconds: 1_700_000_000n, nanos: 0 };
const ISO = '2023-11-14T22:13:20Z';
const RTL = 'safe\u202Egnp';

/** The text of each `<th>` of the markup. */
function headers(html: string): string[] {
  return [...html.matchAll(/<th(?: [^>]*)?>(.*?)<\/th>/g)].map((match) => (match[1] ?? '').replace(/<[^>]*>/g, ''));
}

describe('AgentTable', () => {
  const AGENT = '0190a100-0000-7000-8000-0000000000a1';
  const linked = {
    agentPrn: agentPrn(ORG, AGENT),
    name: 'support',
    model: 'claude-sonnet-5-5',
    version: 4n,
    updateTime: T,
    instructions: 'instructions',
    tools: ['tool'],
    egressDomains: ['egress.example'],
  } as unknown as Agent;
  const plain = { agentPrn: 'prn:pgs:agents::o:agent/a', name: 'billing', model: 'claude-sonnet-5-5', version: 0n, archiveTime: T } as unknown as Agent;

  it('sends exactly the fields of the view row', () => {
    expect(dataTableProps(AgentTable({ orgId: ORG, agents: [linked, plain], pager: null })).rows).toStrictEqual([
      { prn: agentPrn(ORG, AGENT), href: `/agents/orgs/${ORG}/agents/${AGENT}`, name: 'support', model: 'claude-sonnet-5-5', version: '4', archived: false, updated: ISO },
      { prn: 'prn:pgs:agents::o:agent/a', href: null, name: 'billing', model: 'claude-sonnet-5-5', version: '0', archived: true, updated: null },
    ]);
  });

  it('has its name, its test id, its columns and its cells', () => {
    const html = renderToStaticMarkup(<AgentTable orgId={ORG} agents={[linked, plain]} pager={null} />);
    expect(html).toMatch(/<table [^>]*data-testid="agent-table"[^>]*aria-label="Agents"/);
    expect(headers(html)).toEqual(['Name', 'Model', 'Version', 'Updated']);
    expect(html).toContain(`<a href="/agents/orgs/${ORG}/agents/${AGENT}"><bdi>support</bdi></a>`);
    expect(html.match(/<a /g)).toHaveLength(1);
    expect(html.match(/Archived/g)).toHaveLength(1);
    expect(html).not.toContain('—');
  });
});

describe('ExternalAgentTable', () => {
  const EXTERNAL: ExternalAgentRow = {
    id: '0190a100-0000-7000-8000-0000000000b1',
    label: RTL,
    origin: 'https://agent.example.com:8443',
    protocol: 'AG-UI',
    enabled: true,
    archived: false,
    status: 'not-checked',
    checked: null,
    framework: null,
  };
  const wide = { ...EXTERNAL, address: { url: 'https://agent.example.com:8443/private-name/run', healthPath: '/ping' } };
  const unknown = { ...EXTERNAL, id: '0190a100-0000-7000-8000-0000000000b2', label: 'old', origin: null, enabled: false, archived: true };

  it('sends exactly the fields of the view row, also when the input has more fields', () => {
    expect(dataTableProps(ExternalAgentTable({ orgId: ORG, agents: [wide, unknown], pager: null })).rows).toStrictEqual([
      { ...EXTERNAL, href: `/agents/orgs/${ORG}/agents/external/${EXTERNAL.id}` },
      { ...unknown, href: `/agents/orgs/${ORG}/agents/external/${unknown.id}` },
    ]);
  });

  it('has its name, its test id, its columns and its cells', () => {
    const html = renderToStaticMarkup(<ExternalAgentTable orgId={ORG} agents={[EXTERNAL, unknown]} pager={null} />);
    expect(html).toMatch(/<table [^>]*data-testid="external-agent-table"[^>]*aria-label="External agents"/);
    expect(headers(html)).toEqual(['Label', 'URL', 'Protocol', 'State', 'Framework', 'Status', 'Last check']);
    expect(html).toContain(`<bdi>${RTL}</bdi></a>`);
    expect(html).toContain('>Unknown</td>');
    expect(html).toContain('Enabled');
    expect(html).toContain('Archived');
    expect(html).not.toContain('Disabled');
    expect(html.match(/>unknown</g)).toHaveLength(2);
    expect(html).not.toContain('href="http');
  });

  it('shows the time of the last check, and a dash before the first check', () => {
    const checked = renderToStaticMarkup(<ExternalAgentTable orgId={ORG} agents={[{ ...EXTERNAL, checked: '2026-12-31T08:00:00Z' }]} pager={null} />);
    expect(checked).toContain('<time dateTime="2026-12-31T08:00:00Z"');
    expect(checked).not.toContain('>—<');
    const never = renderToStaticMarkup(<ExternalAgentTable orgId={ORG} agents={[EXTERNAL]} pager={null} />);
    expect(never).toContain('>—<');
    expect(never).not.toContain('<time');
  });

  it('shows "Not authorized" as a warning, and sends no reason code and no credential result', () => {
    const agent = { ...EXTERNAL, status: 'not-authorized' as const, reason: 'http-401', credentialResult: 'refused' };
    const html = renderToStaticMarkup(<ExternalAgentTable orgId={ORG} agents={[agent]} pager={null} />);
    expect(html).toMatch(/data-tone="warning"[^>]*>Not authorized</);
    const rows = dataTableProps(ExternalAgentTable({ orgId: ORG, agents: [agent], pager: null })).rows;
    expect(rows).toStrictEqual([{ ...EXTERNAL, status: 'not-authorized', href: `/agents/orgs/${ORG}/agents/external/${EXTERNAL.id}` }]);
  });
});

describe('accessTable', () => {
  const row = (over: Partial<AccessRow>): AccessRow => ({ principalPrn: 'prn:a', name: 'ann@example.test', principal: 'person', atAgent: true, grantId: 'g', atOrganization: false, ...over });
  const markup = (canRevoke: boolean, rows: AccessRow[]): string =>
    renderToStaticMarkup(<DataTable table={accessTable} rows={rows} context={{ canRevoke, enabled: true, onRemove: () => undefined }} label="Access" mode={{ kind: 'complete', truncated: false }} />);

  // The name of a row is a <th> too, so only the head counts.
  const columns = (html: string): string[] => headers(html.slice(0, html.indexOf('</thead>')));

  it('has its columns and its cells, and a PRN only one time', () => {
    const html = markup(true, [
      row({ name: RTL }),
      row({ principalPrn: 'prn:b', name: 'prn:b', principal: 'service-account', atOrganization: null }),
      row({ principalPrn: 'prn:c', atAgent: false, grantId: null, atOrganization: true }),
    ]);
    expect(columns(html)).toEqual(['Name', 'Type', 'Role at', 'Change']);
    expect(html).toContain(`<bdi>${RTL}</bdi>`);
    expect(html.match(/>prn:b</g)).toHaveLength(1);
    expect(html.match(/data-testid="access-remove"/g)).toHaveLength(2);
    expect(html).toContain('aria-label="Remove prn:b"');
  });

  it('has no column for the change when the caller cannot revoke', () => {
    expect(columns(markup(false, [row({})]))).toEqual(['Name', 'Type', 'Role at']);
  });
});

describe('InboxTable', () => {
  const [OWN, FOREIGN] = ['0190a1e0-0000-7000-8000-000000000001', '0190a1e0-0000-7000-8000-000000000002'];
  const inbox = (prn: string, principalPrn: string, createTime?: typeof T): Inbox => ({ inboxPrn: prn, principalPrn, agentPrn: 'prn:agent', createTime }) as unknown as Inbox;
  const own = inbox(inboxPrn(ORG, OWN), 'prn:own', T);
  const foreign = inbox(inboxPrn(ORG, FOREIGN), 'prn:foreign');
  const otherOrg = inbox(inboxPrn('0190a100-0000-7000-8000-00000000000b', OWN), 'prn:other', T);

  it('sends exactly the fields of the view row, and links only an inbox that the caller may open', () => {
    const openable = { all: false, prns: [own.inboxPrn] };
    expect(dataTableProps(InboxTable({ inboxes: [own, foreign], linkOrgId: ORG, openable, pager: null })).rows).toStrictEqual([
      { inboxPrn: own.inboxPrn, principalPrn: 'prn:own', href: `/agents/orgs/${ORG}/inboxes/${OWN}`, created: ISO },
      { inboxPrn: foreign.inboxPrn, principalPrn: 'prn:foreign', href: null, created: null },
    ]);
  });

  it('links no inbox of a different organization, no text that is not a PRN, and nothing on a host with no operations', () => {
    const all = { all: true, prns: [] };
    const hrefs = (node: ReactElement): unknown[] => dataTableProps(node).rows.map((row) => (row as InboxTableRow).href);
    expect(hrefs(InboxTable({ inboxes: [otherOrg, inbox('junk', 'p')], linkOrgId: ORG, openable: all, pager: null }))).toEqual([null, null]);
    expect(hrefs(InboxTable({ inboxes: [own], openable: all, pager: null }))).toEqual([null]);
  });

  it('has its name, its test id, its columns and its cells', () => {
    const html = renderToStaticMarkup(<InboxTable inboxes={[own, foreign]} linkOrgId={ORG} openable={{ all: true, prns: [] }} pager={null} />);
    expect(html).toMatch(/<table [^>]*data-testid="inbox-table"[^>]*aria-label="Inboxes"/);
    expect(headers(html)).toEqual(['Principal', 'Created']);
    expect(html).toContain(`<a href="/agents/orgs/${ORG}/inboxes/${OWN}">prn:own</a>`);
    expect(html.match(/<time /g)).toHaveLength(1);
    expect(html).not.toContain('—');
  });
});

describe('AttentionTable', () => {
  const ROW: AttentionRow = {
    inboxId: '0190a1e0-0000-7000-8000-0000000000b1',
    agentName: RTL,
    agentArchived: true,
    principalPrn: 'prn:p1',
    access: 'Owner',
    deadEvents: '2',
    openApprovals: '0',
  };
  const LIVE: AttentionRow = { ...ROW, inboxId: '0190a1e0-0000-7000-8000-0000000000b2', agentName: 'billing', agentArchived: false };
  const path = `/agents/orgs/${ORG}/inboxes/${ROW.inboxId}`;
  const livePath = `/agents/orgs/${ORG}/inboxes/${LIVE.inboxId}`;
  const NAMES = { label: 'Inboxes that need attention', emptyTitle: 'No inbox needs attention.', pager: null };

  it('sends exactly the fields of the view row, with the label of the principal and no PRN', () => {
    const rowsWith = (labels: ReadonlyMap<string, string>): readonly unknown[] => dataTableProps(AttentionTable({ orgId: ORG, rows: [ROW, LIVE], labels, ...NAMES })).rows;
    const counts = { access: 'Owner', deadEvents: '2', openApprovals: '0' };
    expect(rowsWith(new Map([['prn:p1', 'owner@example.test']]))).toStrictEqual([
      {
        inboxId: ROW.inboxId,
        agentName: RTL,
        agentArchived: true,
        principalLabel: 'owner@example.test',
        ...counts,
        href: path,
        deadEventsHref: `${path}?tab=events&status=dead`,
        openApprovalsHref: `${path}?tab=approvals`,
      },
      {
        inboxId: LIVE.inboxId,
        agentName: 'billing',
        agentArchived: false,
        principalLabel: 'owner@example.test',
        ...counts,
        href: livePath,
        deadEventsHref: `${livePath}?tab=events&status=dead`,
        openApprovalsHref: `${livePath}?tab=approvals`,
      },
    ]);
    // With no label, the text is the PRN.
    expect(rowsWith(new Map())).toMatchObject([{ principalLabel: 'prn:p1' }, { principalLabel: 'prn:p1' }]);
  });

  it('has its name, its test id, its columns and its links', () => {
    const html = renderToStaticMarkup(<AttentionTable orgId={ORG} rows={[ROW]} labels={new Map()} {...NAMES} />);
    expect(html).toMatch(/<table [^>]*data-testid="attention-table"[^>]*aria-label="Inboxes that need attention"/);
    expect(headers(html)).toEqual(['Agent', 'Principal', 'Your access', 'Dead events', 'Open approvals']);
    expect(html).toContain(`<a href="${path}"><bdi>${RTL}</bdi></a>`);
    expect(html).toContain(`<a href="${path}?tab=events&amp;status=dead">2</a>`);
    expect(html).toContain(`<a href="${path}?tab=approvals">0</a>`);
    expect(html).toContain('Archived');
    expect(renderToStaticMarkup(<AttentionTable orgId={ORG} rows={[LIVE]} labels={new Map()} {...NAMES} />)).not.toContain('Archived');
  });
});

describe('RunTable', () => {
  const RUN: RunView = {
    runId: 'r1',
    status: 'failed',
    report: 'line 1\nline 2',
    errorClass: 'deterministic',
    startedAt: ISO,
    finishedAt: null,
    inputTokens: '120',
    outputTokens: null,
    privateState: 'visible',
    finalOutput: '<img src=x>',
    error: null,
    outputCut: true,
    errorCut: false,
  };

  it('has its name, its test id, its columns and its cells', () => {
    const html = renderToStaticMarkup(<RunTable runs={[RUN]} pager={null} />);
    expect(html).toMatch(/<table [^>]*data-testid="run-table"[^>]*aria-label="Runs of the inbox"/);
    expect(headers(html)).toEqual(['Started', 'Finished', 'Status', 'Error class', 'Tokens', 'Report', 'Output and error']);
    expect(html).toMatch(/<td [^>]*id="run-started-r1"[^>]*><time /);
    expect(html).toContain('data-testid="run-report">line 1\nline 2</td>');
    expect(html).toMatch(/<details><summary aria-describedby="run-started-r1"/);
    expect(html).toContain('120 in, ? out');
    expect(html).toContain('data-testid="run-output-cut">The output is cut.<');
    expect(html).toContain('&lt;img src=x&gt;');
    expect(html.match(/<time /g)).toHaveLength(1);
    expect(html).not.toContain('—');
  });

  it('keeps the time cell empty when the host gives no start time', () => {
    const html = renderToStaticMarkup(<RunTable runs={[{ ...RUN, startedAt: null }]} pager={null} />);
    expect(html).toMatch(/<td [^>]*id="run-started-r1"[^>]*><\/td>/);
    expect(html).not.toContain('<time ');
    expect(html).not.toContain('—');
  });
});

describe('EventTable', () => {
  const EVENT_A: EventSummaryView = {
    eventId: '0190A1E1-0000-7000-8000-0000000000C1',
    type: RTL,
    source: RTL,
    receivedAt: null,
    status: 'dead',
    attempts: 0,
    deadReason: 'unknown',
    screened: true,
    waitingOnApproval: true,
    replayCount: 1,
    replayedAt: ISO,
    replayedBy: 'prn:p1',
  };
  const EVENT_B: EventSummaryView = { ...EVENT_A, eventId: '0190a1e1-0000-7000-8000-0000000000c2', screened: false, replayCount: 0, replayedAt: null };
  const PROPS = {
    orgId: ORG,
    inboxId: 'i1',
    labels: new Map([['prn:p1', 'owner@example.test']]),
    reloadHref: '/reload',
    replay: { inboxPrn: 'prn:inbox', owner: true, archived: false, canApprove: true },
    pager: null,
  };
  const path = `/agents/orgs/${ORG}/inboxes/i1`;
  const rows = (events: readonly EventSummaryView[]): EventTableRow[] => dataTableProps(EventTable({ ...PROPS, events })).rows as EventTableRow[];
  const context = (): EventTableContext => dataTableProps(EventTable({ ...PROPS, events: [EVENT_A] })).context as unknown as EventTableContext;
  const button = (row: EventTableRow) => replayCell({ row: { id: row.eventId, original: row }, getValue: () => undefined, context: context() });

  it('sends exactly the fields of the view row', () => {
    const { replayedBy, ...shown } = EVENT_A;
    expect(replayedBy).toBe('prn:p1');
    expect(rows([EVENT_A])).toStrictEqual([
      { ...shown, href: `${path}/events/${EVENT_A.eventId.toLowerCase()}`, openEventHref: `${path}/events/${EVENT_A.eventId}`, replayedByLabel: 'owner@example.test' },
    ]);
  });

  it('gives no name when there was no replay or the host gives no person, and the PRN when there is no label', () => {
    const labels = (events: readonly EventSummaryView[]): unknown[] => rows(events).map((row) => row.replayedByLabel);
    expect(labels([EVENT_B, { ...EVENT_A, replayedBy: '' }, { ...EVENT_A, replayedBy: 'prn:p2' }])).toEqual([null, null, 'prn:p2']);
  });

  it('gives the replay its context, with no organization id and no inbox id', () => {
    expect(Object.keys(context()).sort()).toEqual(['approvalsHref', 'archived', 'inboxPrn', 'owner', 'progressAction', 'reloadHref', 'replayAction']);
    expect(context()).toMatchObject({ inboxPrn: 'prn:inbox', owner: true, archived: false, approvalsHref: `${path}?tab=approvals`, reloadHref: '/reload' });
  });

  it('keys the Replay button by the event id, the replay count and the status', () => {
    const [row] = rows([EVENT_A]) as [EventTableRow];
    expect(button(row)?.key).toBe(`${EVENT_A.eventId}:1:dead`);
    expect(button({ ...row, replayCount: 2 })?.key).toBe(`${EVENT_A.eventId}:2:dead`);
    expect(button({ ...row, status: 'pending' })).toBeNull();
  });

  it('gives each of two dead events the values of its own row', () => {
    const [a, b] = rows([EVENT_A, EVENT_B]).map((row) => button(row)?.props);
    // The cell passes each value of the context to the button.
    expect(a).toMatchObject(context());
    expect(a).toMatchObject({
      eventId: EVENT_A.eventId.toLowerCase(),
      screened: true,
      eventType: RTL,
      receivedAt: null,
      openEventHref: `${path}/events/${EVENT_A.eventId}`,
      describedBy: `event-type-${EVENT_A.eventId} event-received-${EVENT_A.eventId}`,
    });
    expect(b).toMatchObject({ eventId: EVENT_B.eventId, screened: false, describedBy: `event-type-${EVENT_B.eventId} event-received-${EVENT_B.eventId}` });
  });

  it('has its name, its test id, its columns and its cells', () => {
    const html = renderToStaticMarkup(<EventTable {...PROPS} events={[EVENT_A]} />);
    expect(html).toMatch(/<table [^>]*data-testid="event-table"[^>]*aria-label="Events of the inbox"/);
    expect(headers(html)).toEqual(['Received', 'Type', 'Source', 'Status', 'Attempts', 'Replays', 'Action']);
    // The host gave no time, so the link has the text "Event".
    expect(html).toContain(`<a href="${path}/events/${EVENT_A.eventId.toLowerCase()}">Event</a>`);
    for (const id of [`event-received-${EVENT_A.eventId}`, `event-type-${EVENT_A.eventId}`]) expect(html).toContain(`id="${id}"`);
    expect(html.match(new RegExp(`<bdi>${RTL}</bdi>`, 'g'))?.length).toBeGreaterThanOrEqual(2);
    expect(html).toContain('Dead<span data-testid="dead-reason"> (unknown)</span>');
    expect(html).toContain('Waits for an approval');
    expect(html).toContain('>0</td>');
    expect(html).toMatch(/data-testid="replays">1 \(last <time [^>]*>[^<]*<\/time> by owner@example\.test\)<\/td>/);
  });
});
