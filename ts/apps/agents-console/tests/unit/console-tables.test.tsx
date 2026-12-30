// SPDX-License-Identifier: Apache-2.0
//
// The six tables of the console on the DataTable layer (SMA-1136): the view rows, the columns, the
// accessible names and the test ids. Each table has one `describe`.
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import type { PagerProps } from '@paigasus/ui';
import type { Agent } from '@paigasus/sdk/agents';
import { AgentTable } from '../../app/_components/agent-table';
import { agentPrn } from '../../lib/agent-prn';
import { dataTableProps } from '../support/elements';

const ORG = '0190a100-0000-7000-8000-00000000000a';
const T = { seconds: 1_700_000_000n, nanos: 0 };
const ISO = '2023-11-14T22:13:20Z';
const RTL = 'safe\u202Egnp';
const PAGER: PagerProps = { label: 'Pages', previousHref: '/first', previousLabel: 'First page', nextHref: '/next', prefetch: false };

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
    expect(dataTableProps(AgentTable({ orgId: ORG, agents: [linked, plain] })).rows).toStrictEqual([
      { prn: agentPrn(ORG, AGENT), href: `/agents/orgs/${ORG}/agents/${AGENT}`, name: 'support', model: 'claude-sonnet-5-5', version: '4', archived: false, updated: ISO },
      { prn: 'prn:pgs:agents::o:agent/a', href: null, name: 'billing', model: 'claude-sonnet-5-5', version: '0', archived: true, updated: null },
    ]);
  });

  it('has its name, its test id, its columns and its cells', () => {
    const html = renderToStaticMarkup(<AgentTable orgId={ORG} agents={[linked, plain]} />);
    expect(html).toMatch(/<table [^>]*data-testid="agent-table"[^>]*aria-label="Agents"/);
    expect(headers(html)).toEqual(['Name', 'Model', 'Version', 'Updated']);
    expect(html).toContain(`<a href="/agents/orgs/${ORG}/agents/${AGENT}"><bdi>support</bdi></a>`);
    expect(html.match(/<a /g)).toHaveLength(1);
    expect(html.match(/Archived/g)).toHaveLength(1);
    expect(html).not.toContain('—');
  });

  it('keeps a name with a right-to-left control character in a <bdi>', () => {
    const agent = { ...plain, name: RTL } as Agent;
    expect(renderToStaticMarkup(<AgentTable orgId={ORG} agents={[agent]} />)).toContain(`<bdi>${RTL}</bdi>`);
  });

  it('passes the pager and the empty text, and has no pager by default', () => {
    const props = dataTableProps(AgentTable({ orgId: ORG, agents: [], pager: PAGER }));
    expect(props.mode).toStrictEqual({ kind: 'server', pager: PAGER });
    expect(props.empty).toStrictEqual({ title: 'This organization has no agents.', headingLevel: 3 });
    expect(dataTableProps(AgentTable({ orgId: ORG, agents: [] })).mode).toStrictEqual({ kind: 'server', pager: null });
  });
});
