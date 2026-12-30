// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]: the stat cards and the inboxes that need attention of one organization, with the REAL discovery(), myScopes() and
// agentClient(), a fake agent host and a fake IAM. next/navigation's forbidden() and notFound() are
// MOCKED, so a case asserts the SPECIFIC call.
import type { ReactNode } from 'react';
import { Code, ConnectError } from '@connectrpc/connect';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, resetDiscoveryForTest } from '@paigasus/console-core';
import { agentsError } from '@paigasus/console-core/testing';
import { agentPrn } from '../../lib/agent-prn';
import { operatorHost } from './host-fake';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';
import { ALL_CAPABILITIES, INBOX, OTHER_ORG, PRINCIPAL as OWNER_PRINCIPAL, flightOf, operatedInbox, operatorMethods, inboxPrnOf, resetHost, SECRETS } from './operator-support';

const { forbiddenMock, notFoundMock } = vi.hoisted(() => ({
  forbiddenMock: vi.fn(() => {
    throw new Error('called forbidden()');
  }),
  notFoundMock: vi.fn(() => {
    throw new Error('called notFound()');
  }),
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), forbidden: forbiddenMock, notFound: notFoundMock, usePathname: () => '/orgs' }));
vi.mock('next/link', () => ({
  // The anchor keeps every other prop, so a case can read `aria-current`. `prefetch` is not an attribute.
  default: ({ href, children, ...rest }: { href: string; children?: ReactNode; prefetch?: boolean }) => (
    <a href={href} {...Object.fromEntries(Object.entries(rest).filter(([key]) => key !== 'prefetch'))}>
      {children}
    </a>
  ),
}));

const { default: OrgPage } = await import('../../app/(console)/orgs/[org]/page');

const ORG = '0190a100-0000-7000-8000-00000000000a';
const AGENT_1 = '0190a100-0000-7000-8000-0000000000a1';
const PRINCIPAL = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0';
// 2023-11-14T22:13:20Z
const UPDATED = { seconds: 1_700_000_000n, nanos: 0 };

let env: IntegrationEnv;

beforeAll(async () => {
  env = await startIntegrationEnv();
});
afterAll(async () => {
  await stopIntegrationEnv(env);
});
beforeEach(async () => {
  await installSession();
  forbiddenMock.mockClear();
  notFoundMock.mockClear();
  env.agentsHttp.setReachable(true);
  env.agentsHttp.setServiceInfo({ service: 'agents', version: '1.2.3', capabilities: ['agents.registry'] });
  env.agents.setHandlers({});
  env.agents.registryCalls.length = 0;
  env.agents.operatorCalls.length = 0;
  env.iam.setHandlers({});
});
afterEach(() => {
  resetDiscoveryForTest();
});

function markup(element: ReactNode): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      {element}
    </ZoneProvider>,
  );
}

async function renderPage(org: string = ORG): Promise<string> {
  return markup(await OrgPage({ params: Promise.resolve({ org }) }));
}

/** The text of one stat card: from its test id to the next test id, with no tags. */
function cardText(html: string, id: string): string {
  const start = html.indexOf(`data-testid="${id}"`);
  expect(start, `no ${id}`).toBeGreaterThan(-1);
  const inside = html.slice(html.indexOf('>', start) + 1);
  const next = inside.indexOf('data-testid=');
  return inside
    .slice(0, next === -1 ? undefined : next)
    .replace(/<[^>]*>?/g, '')
    .trim();
}

function agent(id: string, over: Record<string, unknown> = {}): Record<string, unknown> {
  return { agentPrn: agentPrn(ORG, id), orgPrn: organizationPrn(ORG), name: 'support', model: 'claude-sonnet-5-5', version: 3n, updateTime: UPDATED, ...over };
}

describe('the organization page', () => {
  it('shows the organization name from the scopes, and the UUID when it is not there', async () => {
    env.agents.setHandlers({ listAgents: () => ({ agents: [] }) });
    expect(await renderPage()).toContain(`>${ORG}</h1>`);

    env.iam.setHandlers({
      'authn.whoAmI': () => ({ memberships: [{ id: '0190a1d4-0000-7000-8000-0000000000c1', principalPrn: PRINCIPAL, nodePrn: organizationPrn(ORG) }] }),
      'tenancy.getOrganization': (req) => ({ organization: { prn: req.prn, slug: 'acme', name: 'Acme' } }),
    });
    expect(await renderPage()).toContain('>Acme</h1>');
  });

  it('calls forbidden() when the host denies ReadAgents', async () => {
    // No handler: the fake answers PermissionDenied with the reason `forbidden`.
    await expect(renderPage()).rejects.toThrow('called forbidden()');
    expect(forbiddenMock).toHaveBeenCalledTimes(1);
    expect(notFoundMock).not.toHaveBeenCalled();
  });

  it('says that agents are not available, with no call, when the host has no registry', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1.2.3', capabilities: [] });
    const html = await renderPage();
    expect(html).toContain('Agents are not available');
    expect(html).toContain('The agent host does not answer, or its version is too old for this page. If this continues, ask your administrator.');
    expect(html).not.toContain('Try again');
    expect(env.agents.registryCalls).toEqual([]);
  });

  it('says that agents are not available, with no call, when the probe fails', async () => {
    env.agentsHttp.setReachable(false);
    const html = await renderPage();
    expect(html).toContain('Agents are not available');
    expect(env.agents.registryCalls).toEqual([]);
  });

  it('calls notFound(), with no call, for a path segment that is not a UUID', async () => {
    await expect(renderPage('not-a-uuid')).rejects.toThrow('called notFound()');
    expect(env.agents.registryCalls).toEqual([]);
  });
});

describe('the organization page with a host that has operations', () => {
  const OPERATED = (): Record<string, unknown> => operatedInbox({ access: 2, principalPrn: OWNER_PRINCIPAL });

  beforeEach(() => {
    resetHost(env);
    env.agents.setHandlers({
      listAgents: () => ({ agents: [agent(AGENT_1)] }),
      listOperatedInboxes: () => ({ inboxes: [operatedInbox(), OPERATED()] }),
    });
  });

  it('shows the cards, then the inboxes that need attention, with a link to the inbox, the counts and the principal email', async () => {
    const html = await renderPage();
    expect(html.indexOf('data-testid="stat-agents"')).toBeGreaterThan(0);
    expect(html.indexOf('data-testid="stat-failed-events"')).toBeLessThan(html.indexOf('data-testid="attention-section"'));
    expect(html).toContain(`<a href="/agents/orgs/${ORG}/inboxes/${INBOX}"><bdi>support</bdi></a>`);
    expect(html).toContain(`href="/agents/orgs/${ORG}/inboxes/${INBOX}?tab=events&amp;status=dead">2</a>`);
    expect(html).toContain(`href="/agents/orgs/${ORG}/inboxes/${INBOX}?tab=approvals">1</a>`);
    expect(html).toContain('owner@example.test');
    expect(html).toContain('Administrator');
    expect(html).toMatch(new RegExp(`<a href="/agents/orgs/${ORG}/inboxes"[^>]*>All inboxes</a>`));
    expect(html).toMatch(new RegExp(`data-testid="stat-agents"[^>]*><a href="/agents/orgs/${ORG}/agents"`));
    expect(html).not.toContain('data-testid="agents-section"');
    expect(html).not.toContain('data-testid="agent-table"');
    expect(html).not.toContain('data-testid="inbox-filter"');
    expect(html).not.toContain('Pending approvals');
    expect(html.match(/<h1[ >]/g)).toHaveLength(1);
    expect(html).toMatch(/<table [^>]*aria-label="Inboxes that need attention"/);
    expect((env.agents.operatorCalls[0]?.request as { needsAttention: boolean; orgPrn: string }).needsAttention).toBe(true);
    expect((env.agents.operatorCalls[0]?.request as { orgPrn: string }).orgPrn).toBe(organizationPrn(ORG));
  });

  it('counts the agents and sums the attention rows', async () => {
    // beforeEach: one agent, two rows of operatedInbox() (2 dead events, 1 open approval each).
    const html = await renderPage();
    expect(cardText(html, 'stat-agents')).toContain('1');
    expect(cardText(html, 'stat-attention')).toContain('2');
    expect(cardText(html, 'stat-approvals')).toContain('2');
    expect(cardText(html, 'stat-failed-events')).toContain('4');
    // No list has a next page, so no count has a "+".
    for (const id of ['stat-agents', 'stat-attention', 'stat-approvals', 'stat-failed-events']) expect(cardText(html, id)).not.toContain('+');
    expect(html.match(/in the inboxes that you operate/g)).toHaveLength(3);
    expect(html.match(/\/inboxes\?inboxes=attention"/g)).toHaveLength(2);
  });

  it('adds "+" to each count whose list has a next page', async () => {
    env.agents.setHandlers({
      listAgents: () => ({ agents: [agent(AGENT_1)], nextPageToken: 'agents-2' }),
      listOperatedInboxes: () => ({ inboxes: [operatedInbox(), OPERATED()], nextPageToken: 'inboxes-2' }),
    });
    const html = await renderPage();
    expect(cardText(html, 'stat-agents')).toContain('1+');
    expect(cardText(html, 'stat-attention')).toContain('2+');
    expect(cardText(html, 'stat-approvals')).toContain('2+');
    expect(cardText(html, 'stat-failed-events')).toContain('4+');
  });

  it('sums a count above 2^53 exactly', async () => {
    env.agents.setHandlers({
      listAgents: () => ({ agents: [] }),
      listOperatedInboxes: () => ({ inboxes: [operatedInbox({ deadEvents: 9007199254740993n }), operatedInbox({ deadEvents: 9007199254740993n })] }),
    });
    expect(cardText(await renderPage(), 'stat-failed-events')).toContain('18014398509481986');
  });

  it('links no card that the user has no access to', async () => {
    env.agents.setHandlers({
      listAgents: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
      listOperatedInboxes: () => ({ inboxes: [operatedInbox()] }),
    });
    const html = await renderPage();
    expect(cardText(html, 'stat-agents')).toContain('No access');
    expect(html).not.toContain(`href="/agents/orgs/${ORG}/agents"`);
  });

  it('gives the cards of a failed inbox list no number, with their links', async () => {
    env.agents.setHandlers({
      listAgents: () => ({ agents: [agent(AGENT_1)] }),
      listOperatedInboxes: () => {
        throw new ConnectError('upstream text 4711', Code.Unavailable);
      },
    });
    const html = await renderPage();
    for (const id of ['stat-attention', 'stat-approvals', 'stat-failed-events']) expect(cardText(html, id)).toContain('Not available');
    expect(html).not.toContain('in the inboxes that you operate');
    expect(html).toContain(`href="/agents/orgs/${ORG}/approvals"`);
  });

  it('gives the cards of a forbidden inbox list no number and no link', async () => {
    env.agents.setHandlers({
      listAgents: () => ({ agents: [agent(AGENT_1)] }),
      listOperatedInboxes: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
    });
    const html = await renderPage();
    for (const id of ['stat-attention', 'stat-approvals', 'stat-failed-events']) expect(cardText(html, id)).toContain('No access');
    expect(html).not.toContain('inboxes?inboxes=attention');
    expect(html).not.toContain(`href="/agents/orgs/${ORG}/approvals"`);
  });

  it('offers the organization page for a page token that the host refuses', async () => {
    env.agents.setHandlers({
      listAgents: () => ({ agents: [agent(AGENT_1)] }),
      listOperatedInboxes: () => {
        throw agentsError(Code.InvalidArgument, 'invalid-cursor');
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="bad-token"');
    expect(html).toContain(`href="/agents/orgs/${ORG}"`);
    expect(cardText(html, 'stat-attention')).toContain('Not available');
  });

  it('makes one ListAgents call and one ListOperatedInboxes call, and asks IAM no ManageAgents question', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: [...ALL_CAPABILITIES, 'agents.authoring'] });
    const asked: unknown[] = [];
    env.iam.setHandlers({
      'authz.isAuthorized': (req) => {
        asked.push(req.action);
        return { allowed: true };
      },
    });
    await renderPage();
    expect(env.agents.registryCalls.map((call) => [call.method, call.request])).toEqual([
      ['ListAgents', expect.objectContaining({ orgPrn: organizationPrn(ORG), includeArchived: false, pageSize: 50, pageToken: '' })],
    ]);
    expect(env.agents.operatorCalls.map((call) => [call.method, call.request])).toEqual([
      ['ListOperatedInboxes', expect.objectContaining({ orgPrn: organizationPrn(ORG), needsAttention: true, pageSize: 50, pageToken: '' })],
    ]);
    expect(asked).toEqual([]);
  });

  it('sends the same two requests for an old link with a query (Review Focus 1)', async () => {
    const plain = await renderPage();
    const old = { params: Promise.resolve({ org: ORG }), searchParams: Promise.resolve({ inboxes: 'all', archived: '1', pageToken: 'a', inboxPageToken: 'b' }) };
    const withQuery = markup(await OrgPage(old));
    const requests = [...env.agents.registryCalls, ...env.agents.operatorCalls].map((call) => call.request);
    // Two renders, each with one ListAgents and one ListOperatedInboxes.
    expect(requests).toHaveLength(4);
    expect(requests[1]).toEqual(requests[0]);
    expect(requests[3]).toEqual(requests[2]);
    // React makes the id of a card title from its place in one render, so the two texts are the same.
    expect(withQuery).toBe(plain);
  });

  it('links to the approvals page when the host has agents.approvals', async () => {
    const html = await renderPage();
    expect(html).toContain('data-testid="stat-approvals"');
    expect(html).toContain(`href="/agents/orgs/${ORG}/approvals"`);
    resetDiscoveryForTest();
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: ['agents.registry', 'agents.operations'] });
    const without = await renderPage();
    expect(without).not.toContain('data-testid="stat-approvals"');
    expect(without).not.toContain('/approvals"');
  });

  it('says so when no inbox needs attention', async () => {
    env.agents.setHandlers({ listAgents: () => ({ agents: [] }), listOperatedInboxes: () => ({ inboxes: [] }) });
    expect(await renderPage()).toMatch(/<h3[^>]*>No inbox needs attention\.<\/h3>/);
  });

  it('drops an inbox of another organization', async () => {
    env.agents.setHandlers({ listAgents: () => ({ agents: [] }), listOperatedInboxes: () => ({ inboxes: [operatedInbox({ inboxPrn: inboxPrnOf(INBOX, OTHER_ORG), agentName: 'other-org-agent' })] }) });
    const html = await renderPage();
    expect(html).not.toContain('other-org-agent');
  });

  it('shows the PRN of the principal, and the page, when BatchGetUsers fails', async () => {
    env.iam.setHandlers({
      'users.batchGetUsers': () => {
        throw new ConnectError('iam down', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain(OWNER_PRINCIPAL);
    expect(html).toContain('data-testid="attention-table"');
  });

  it('shows an error state, never an empty list, when the host cannot reach IAM, and keeps the agent card', async () => {
    env.agents.setHandlers({
      listAgents: () => ({ agents: [agent(AGENT_1)] }),
      listOperatedInboxes: () => {
        throw new ConnectError('upstream text 4711', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toMatch(/data-testid="attention-section".*data-testid="section-error"/s);
    expect(html).not.toContain('No inbox needs attention.');
    expect(html).not.toContain('upstream text 4711');
    expect(cardText(html, 'stat-agents')).toContain('1');
    expect(html).not.toContain('data-testid="page-error"');
  });

  it('says "Not available" in the agent card for an agent error, and keeps the attention section', async () => {
    env.agents.setHandlers({
      listAgents: () => {
        throw new ConnectError('internal text', Code.Unavailable);
      },
      listOperatedInboxes: () => ({ inboxes: [operatedInbox()] }),
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="attention-table"');
    expect(cardText(html, 'stat-agents')).toContain('Not available');
    expect(html).not.toContain('data-testid="page-error"');
  });

  it('shows the own inboxes, and "No access" for the agents, for a user with no ReadAgents', async () => {
    env.agents.setHandlers({ listOperatedInboxes: () => ({ inboxes: [operatedInbox()] }) });
    const html = await renderPage();
    expect(html).toContain('data-testid="attention-table"');
    expect(cardText(html, 'stat-agents')).toContain('No access');
    expect(forbiddenMock).not.toHaveBeenCalled();
  });

  it('calls forbidden() when both answers are forbidden', async () => {
    env.agents.setHandlers({
      listAgents: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
      listOperatedInboxes: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
    });
    await expect(renderPage()).rejects.toThrow('called forbidden()');
  });

  it('calls forbidden() when ListAgents is forbidden and the host has no agents.operations', async () => {
    resetDiscoveryForTest();
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '0.6.0', capabilities: ['agents.registry'] });
    env.agents.setHandlers({});
    await expect(renderPage()).rejects.toThrow('called forbidden()');
    expect(env.agents.operatorCalls).toEqual([]);
  });

  it('shows the sign-in link for the whole page when an answer is unauthenticated', async () => {
    env.agents.setHandlers({
      listAgents: () => ({ agents: [agent(AGENT_1)] }),
      listOperatedInboxes: () => {
        throw new ConnectError('token', Code.Unauthenticated);
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-presentation="relogin"');
    // The link, not the sentence "Sign in again to continue." of the copy.
    expect(html.match(/>Sign in again</g)).toHaveLength(1);
  });

  it('has no private text and no whole proto message in any prop of the attention section', async () => {
    // This case has no agent.
    env.agents.setHandlers({ listAgents: () => ({ agents: [] }), listOperatedInboxes: () => ({ inboxes: [operatedInbox()] }) });
    const flight = await flightOf(await OrgPage({ params: Promise.resolve({ org: ORG }) }));
    for (const secret of SECRETS) expect(flight.text).not.toContain(secret);
    expect(flight.protoMessages).toBe(0);
  });
});

describe('the organization page with a host that has only agents.registry (the released host 0.6.0)', () => {
  it('shows the agent card alone, with no attention section and no call to OperatorService', async () => {
    resetHost(env, ['agents.registry']);
    env.agents.setHandlers({ listAgents: () => ({ agents: [agent(AGENT_1)] }), listOperatedInboxes: () => ({ inboxes: [operatedInbox()] }) });
    const html = await renderPage();
    expect(cardText(html, 'stat-agents')).toContain('1');
    expect(html.match(/data-testid="stat-/g)).toHaveLength(1);
    expect(html).not.toContain('data-testid="attention-section"');
    expect(html).not.toContain('Needs attention');
    expect(html).not.toContain('/approvals"');
    expect(env.agents.operatorCalls).toEqual([]);
    expect(operatorMethods(env)).toEqual([]);
  });

  it('shows a page error for a failed ListAgents, as before', async () => {
    resetHost(env, ['agents.registry']);
    env.agents.setHandlers({
      listAgents: () => {
        throw new ConnectError('internal text', Code.Unavailable);
      },
    });
    expect(await renderPage()).toContain('data-testid="page-error"');
  });
});

describe('the organization page when ListAgents is forbidden', () => {
  const forbiddenAgents = (): never => {
    throw agentsError(Code.PermissionDenied, 'forbidden');
  };

  beforeEach(() => {
    resetHost(env);
  });

  it('answers 200 with the text for no inboxes when the inbox list is ok and empty (the real host case)', async () => {
    env.agents.setHandlers({ ...operatorHost({ inboxes: [] }), listAgents: forbiddenAgents });
    const html = await renderPage();
    expect(html).toContain('No inbox needs attention.');
    expect(cardText(html, 'stat-agents')).toContain('No access');
    expect(html).not.toContain('data-testid="page-error"');
    expect(forbiddenMock).not.toHaveBeenCalled();
  });

  it('shows the error of the inbox section, and no 403, when the inbox list fails', async () => {
    env.agents.setHandlers({
      listAgents: forbiddenAgents,
      listOperatedInboxes: () => {
        throw new ConnectError('upstream text 4711', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toMatch(/data-testid="attention-section".*data-testid="section-error"/s);
    expect(html).not.toContain('upstream text 4711');
    expect(forbiddenMock).not.toHaveBeenCalled();
  });

  it('has the filter attention also when ListAgents is forbidden', async () => {
    env.agents.setHandlers({ ...operatorHost({ inboxes: [operatedInbox()] }), listAgents: forbiddenAgents });
    await renderPage();
    expect(env.agents.operatorCalls.map((call) => (call.request as { needsAttention: boolean }).needsAttention)).toEqual([true]);
  });
});

describe('the organization page with operations and no registry', () => {
  it('has no agent card, no call to ListAgents, and the inbox section', async () => {
    resetHost(env, ['agents.operations', 'agents.approvals']);
    env.agents.setHandlers({ ...operatorHost({ inboxes: [operatedInbox()] }), listAgents: () => ({ agents: [agent(AGENT_1)] }) });
    const html = await renderPage();
    expect(html).not.toContain('data-testid="stat-agents"');
    expect(html).toContain('data-testid="stat-attention"');
    expect(html).not.toContain('Agents are not available');
    expect(html).toContain('data-testid="attention-table"');
    expect(env.agents.registryCalls).toEqual([]);
  });

  it('says that agents are not available, with no cards, for a host that has neither capability', async () => {
    resetHost(env, []);
    const html = await renderPage();
    expect(html).not.toContain('data-testid="stat-');
    expect(html).toContain('Agents are not available');
  });
});
