// SPDX-License-Identifier: Apache-2.0
//
// AgentDefinition and InboxTable. The Agent here is a plain object: the component reads fields only.
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { Compaction, PromptCache, type Agent, type Inbox } from '@paigasus/sdk/agents';
import { AgentDefinition } from '../../app/_components/agent-definition';
import { AgentTable } from '../../app/_components/agent-table';
import { InboxTable } from '../../app/_components/inbox-table';

// 2023-11-14T22:13:20Z
const ORG = 'o';
const T = { seconds: 1_700_000_000n, nanos: 0 };

function agent(over: Record<string, unknown> = {}): Agent {
  return {
    agentPrn: 'prn:pgs:agents::o:agent/a',
    orgPrn: 'prn:pgs:iam:::organization/o',
    name: 'support',
    model: 'claude-sonnet-5-5',
    instructions: 'Be kind.',
    tools: ['search', 'email'],
    version: 4n,
    createTime: T,
    updateTime: T,
    egressDomains: ['example.com'],
    context: { promptCache: PromptCache.FIVE_MINUTES, overheadBudgetTokens: 2000, compaction: Compaction.SUMMARIZE, compactAtTokens: 90000, verbatimRuns: 3, summaryMaxTokens: 1500 },
    ...over,
  } as unknown as Agent;
}

describe('AgentDefinition', () => {
  it('shows each field of the definition and of the context policy', () => {
    const html = renderToStaticMarkup(<AgentDefinition agent={agent()} />);
    for (const text of ['support', 'claude-sonnet-5-5', '>4<', 'search', 'email', 'example.com', 'Five minutes', '>2000<', 'Summarize', '>90000<', '>3<', '>1500<']) {
      expect(html).toContain(text);
    }
    expect(html).toContain('<time dateTime="2023-11-14T22:13:20Z" title="2023-11-14T22:13:20Z">14 Nov 2023, 22:13 UTC</time>');
    expect(html).not.toContain('Archived');
  });

  it('shows "Default" for an absent compact_at_tokens', () => {
    const html = renderToStaticMarkup(<AgentDefinition agent={agent({ context: { promptCache: PromptCache.OFF, compaction: Compaction.OFF } })} />);
    expect(html).toContain('Compact at (tokens)</dt><dd class="min-w-0 break-words">Default<');
  });

  it('shows "Default" for each field when the context policy is unset', () => {
    const html = renderToStaticMarkup(<AgentDefinition agent={agent({ context: undefined })} />);
    expect(html.match(/>Default</g)).toHaveLength(6);
  });

  it('shows an unknown enum value as "Unknown"', () => {
    const html = renderToStaticMarkup(<AgentDefinition agent={agent({ context: { promptCache: 99, compaction: 99 } })} />);
    expect(html.match(/>Unknown</g)).toHaveLength(2);
  });

  it('says "No tools" and "No domains" for empty lists', () => {
    const html = renderToStaticMarkup(<AgentDefinition agent={agent({ tools: [], egressDomains: [] })} />);
    expect(html).toContain('No tools');
    expect(html).toContain('No domains');
  });

  it('shows the archived badge and the archive time', () => {
    const html = renderToStaticMarkup(<AgentDefinition agent={agent({ archiveTime: { seconds: 1_700_086_400n, nanos: 0 } })} />);
    expect(html).toContain('Archived');
    expect(html).toContain('<time dateTime="2023-11-15T22:13:20Z" title="2023-11-15T22:13:20Z">15 Nov 2023, 22:13 UTC</time>');
  });

  it('renders agent text as text, in an element that keeps line breaks', () => {
    const html = renderToStaticMarkup(<AgentDefinition agent={agent({ instructions: '<img src=x onerror=alert(1)>\nline 2', tools: ['<b>t</b>'], egressDomains: ['<i>d</i>'] })} />);
    expect(html).not.toContain('<img');
    expect(html).not.toContain('<b>');
    expect(html).not.toContain('<i>');
    expect(html).toContain('<div class="whitespace-pre-wrap break-words">&lt;img src=x onerror=alert(1)&gt;\nline 2</div>');
  });
});

describe('InboxTable', () => {
  it('shows the principal PRN and the created time', () => {
    const inbox = { inboxPrn: 'prn:pgs:agents::o:inbox/i', agentPrn: 'x', principalPrn: 'prn:pgs:iam:::principal/p1', createTime: T } as unknown as Inbox;
    const html = renderToStaticMarkup(<InboxTable inboxes={[inbox]} pager={null} />);
    expect(html).toContain('prn:pgs:iam:::principal/p1');
    expect(html).toContain('<time dateTime="2023-11-14T22:13:20Z" title="2023-11-14T22:13:20Z">14 Nov 2023, 22:13 UTC</time>');
  });
});

describe('a name with a right-to-left override', () => {
  const NAME = 'safe\u202Egnp';

  it('is in a <bdi> in the definition and in the table', () => {
    const named = agent({ name: NAME });
    expect(renderToStaticMarkup(<AgentDefinition agent={named} />)).toContain(`<bdi>${NAME}</bdi>`);
    expect(renderToStaticMarkup(<AgentTable orgId={ORG} agents={[named]} pager={null} />)).toContain(`<bdi>${NAME}</bdi>`);
  });
});
