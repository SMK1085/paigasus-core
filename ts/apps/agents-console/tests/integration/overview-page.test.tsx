// SPDX-License-Identifier: Apache-2.0
//
// /agents/overview with the REAL discovery() and myScopes(), a fake agent host and a fake IAM.
//
// The state `absent` of the agent host has no case: lib/config.ts refuses a service map with no
// `agents` entry.
import type { ReactNode } from 'react';
import { Code, ConnectError } from '@connectrpc/connect';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, resetDiscoveryForTest } from '@paigasus/console-core';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

vi.mock('next/link', () => ({
  default: ({ href, prefetch, children }: { href: string; prefetch?: boolean; children?: ReactNode }) => (
    <a href={href} data-prefetch={String(prefetch)}>
      {children}
    </a>
  ),
}));

const { default: OverviewPage } = await import('../../app/(console)/overview/page');

const ORG_A = '0190a100-0000-7000-8000-00000000000a';
const ORG_B = '0190a100-0000-7000-8000-00000000000b';
const PRINCIPAL = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0';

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
  env.agentsHttp.setServiceInfo({ service: 'agents', version: '1.2.3', capabilities: ['agents.registry'] });
  env.iam.setHandlers({});
});
afterEach(() => {
  resetDiscoveryForTest();
});

async function renderPage(): Promise<string> {
  return renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      {await OverviewPage()}
    </ZoneProvider>,
  );
}

describe('OverviewPage', () => {
  it('says that the agent host is available', async () => {
    const html = await renderPage();
    expect(html).toContain('data-state="available"');
    expect(html).toContain('The agent host is available.');
    expect(html).not.toContain('data-testid="agents-reason"');
  });

  it('has the crumb Home, one h1, and two cards', async () => {
    const html = await renderPage();
    expect(html).toContain('<span aria-current="page"><span class="[unicode-bidi:isolate]">Home</span></span>');
    expect(html.match(/<h1[ >]/g)).toHaveLength(1);
    expect(html).toMatch(/<h1[^>]*>Agents<\/h1>/);
    expect(html.match(/role="region"/g)).toHaveLength(2);
  });

  it.each([
    ['answers an error status', () => env.agentsHttp.setServiceInfo({ status: 503 })],
    ['does not answer', () => env.agentsHttp.setReachable(false)],
  ])('says that the agent host is not available, with a reason, when it %s', async (_label, arrange) => {
    arrange();
    const html = await renderPage();
    expect(html).toContain('data-state="degraded"');
    expect(html).toMatch(/data-testid="agents-reason">Reason: <code>[a-z-]+<\/code>/);
  });

  it('links each organization to its agents, with no prefetch', async () => {
    env.iam.setHandlers({
      'authn.whoAmI': () => ({
        memberships: [
          { id: '0190a1d4-0000-7000-8000-0000000000c1', principalPrn: PRINCIPAL, nodePrn: organizationPrn(ORG_A) },
          { id: '0190a1d4-0000-7000-8000-0000000000c2', principalPrn: PRINCIPAL, nodePrn: organizationPrn(ORG_B) },
        ],
      }),
      'tenancy.getOrganization': (req) => ({ organization: { prn: req.prn, slug: 'org', name: req.prn === organizationPrn(ORG_A) ? 'Acme' : 'Globex' } }),
    });

    const html = await renderPage();

    // ZoneLink removes the base path of its own zone, because next/link adds it again.
    expect(html).toContain(`<a href="/orgs/${ORG_A}" data-prefetch="false">Acme</a>`);
    expect(html).toContain(`<a href="/orgs/${ORG_B}" data-prefetch="false">Globex</a>`);
  });

  it('says so when there is no organization to show', async () => {
    env.iam.setHandlers({ 'authn.whoAmI': () => ({ memberships: [] }) });
    expect(await renderPage()).toMatch(/<h3[^>]*>No organization to show\.<\/h3>/);
  });

  it('shows the section error, and still the state of the agent host, when the scopes cannot be read', async () => {
    env.iam.setHandlers({
      'authn.whoAmI': () => {
        throw new ConnectError('internal text', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="section-error"');
    expect(html).toContain('data-state="available"');
    expect(html).not.toContain('No organization to show.');
    expect(html).not.toContain('internal text');
  });
});
