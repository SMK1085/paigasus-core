// SPDX-License-Identifier: Apache-2.0
//
// The call page of an external agent (SMA-1069) with a `gateway` entry: the REAL session, discovery and
// clients, and a fake agent host. external-agents.test.tsx has the page with no `gateway` entry: the
// configuration of a process keeps its first parse.
import { createElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { ToastProvider } from '@paigasus/ui';
import { resetDiscoveryForTest } from '@paigasus/console-core';
import { createFakeExternalAgents } from '@paigasus/console-core/testing';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

vi.mock('next/navigation', async (importOriginal) => ({
  ...(await importOriginal<typeof import('next/navigation')>()),
  notFound: () => {
    throw new Error('called notFound()');
  },
  forbidden: () => {
    throw new Error('called forbidden()');
  },
  usePathname: () => '/orgs',
  useRouter: () => ({ push: vi.fn(), refresh: vi.fn() }),
}));
vi.mock('next/link', () => ({ default: ({ href, children }: { href: string; children?: ReactNode }) => createElement('a', { href }, children) }));

const { default: CallPage } = await import('../../app/(console)/orgs/[org]/agents/external/[agent]/call/page');
const { default: DetailPage } = await import('../../app/(console)/orgs/[org]/agents/external/[agent]/page');

const ORG = '0190a100-0000-7000-8000-000000000001';
const id = (last: string): string => `0190a100-0000-7000-8000-0000000000${last}`;
const AGENT = id('b1');
const DISABLED = id('b2');
const ARCHIVED = id('b3');
const NO_PATH = id('b4');
const GATEWAY = 'http://gateway.internal:8088';

let env: IntegrationEnv;
beforeAll(async () => {
  env = await startIntegrationEnv({ gatewayUrl: GATEWAY });
});
afterAll(async () => {
  await stopIntegrationEnv(env);
});
function world(mayManage: boolean, mayRead = true): void {
  env.agents.setHandlers(
    createFakeExternalAgents({
      orgId: ORG,
      mayManage,
      mayRead,
      seeds: [
        { id: AGENT, label: 'planner', url: 'https://agent.example.com:8443/private-name/run' },
        { id: DISABLED, label: 'disabled-one', url: 'https://a.example.com/', enabled: false },
        { id: ARCHIVED, label: 'archived-one', url: 'https://a.example.com/', archived: true },
        { id: NO_PATH, label: 'closed-one', url: 'https://a.example.com/', entryPaths: [] },
      ],
    }),
  );
}
beforeEach(async () => {
  await installSession();
  env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: ['agents.registry', 'agents.external'] });
  env.iam.setHandlers({ 'authz.isAuthorized': () => ({ allowed: true }) });
  world(true);
});
afterEach(() => {
  resetDiscoveryForTest();
});

const markup = (node: ReactNode): string =>
  renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      <ToastProvider>{node}</ToastProvider>
    </ZoneProvider>,
  );
const props = (agent: string, org = ORG) => ({ params: Promise.resolve({ org, agent }) });
const call = async (agent = AGENT, org = ORG): Promise<string> => markup(await CallPage(props(agent, org)));
const detail = async (agent: string): Promise<string> => markup(await DetailPage(props(agent)));

describe('the call page', () => {
  it('has the field, and neither the address of the agent nor the one of the gateway', async () => {
    const html = await call();
    expect(html).toContain('Call planner');
    expect(html).toContain('<textarea');
    for (const secret of ['agent.example.com', 'private-name', 'gateway.internal', 'tok-integration']) expect(html).not.toContain(secret);
  });

  it('opens for a caller with only ReadAgents: the gateway decides on the call', async () => {
    world(false);
    expect(await call()).toContain('<textarea');
  });

  it.each([
    [DISABLED, 'This agent is disabled'],
    [ARCHIVED, 'This agent is archived'],
    [NO_PATH, 'This agent has no interactive entry path'],
  ])('explains why nobody can call the agent %s, with no field', async (agent, title) => {
    const html = await call(agent);
    expect(html).toContain(title);
    expect(html).not.toContain('<textarea');
  });

  it('opens for a caller with only ManageExternalAgents, and gives the 403 page with neither right', async () => {
    world(true, false);
    expect(await call()).toContain('<textarea');
    world(false, false);
    await expect(call()).rejects.toThrow('called forbidden()');
  });

  it('is not available on a host with no agents.external', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: ['agents.registry'] });
    const html = await call();
    expect(html).toContain('Agents are not available');
    expect(html).not.toContain('<textarea');
  });

  it('gives the 404 page for a bad segment and the 403 page for an unknown agent', async () => {
    await expect(call('nope')).rejects.toThrow('called notFound()');
    await expect(call(id('ff'))).rejects.toThrow('called forbidden()');
  });
});

describe('the link on the agent page', () => {
  const href = (agent: string): string => `href="/agents/orgs/${ORG}/agents/external/${agent}/call"`;

  it('shows for an enabled agent only, also to a caller with only ReadAgents', async () => {
    expect(await detail(AGENT)).toContain(href(AGENT));
    expect(await detail(DISABLED)).not.toContain('/call"');
    expect(await detail(ARCHIVED)).not.toContain('/call"');
    world(false);
    const html = await detail(AGENT);
    expect(html).toContain(href(AGENT));
    expect(html).not.toContain('/edit"');
  });
});
