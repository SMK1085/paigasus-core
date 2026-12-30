// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/keys — the API keys page of an organization (SMA-1095). It has the service
// accounts section that the organization page had before. GetOrganization comes first; only then
// does the section load. next/navigation's forbidden() and notFound() are MOCKED, as in
// scope-page.test.ts.
import { createElement, type ReactElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { Code } from '@connectrpc/connect';
import { ZoneProvider } from '@paigasus/app-shell';
import { ToastProvider } from '@paigasus/ui';
import { organizationPrn, resetDiscoveryForTest } from '@paigasus/console-core';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { denial, type FakeIamHandlers, type FakeIamMethod } from '@paigasus/console-core/testing';
import { PageError } from '../../app/_components/page-error';
import { keysRedirectPath } from '../../app/(console)/orgs/[org]/keys/load';
import { serviceAccountPrn } from '../../app/(console)/service-accounts/service-account-id';
import { IDS, callsSince, installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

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
  default: ({ href, children }: { href: string; children?: ReactNode }) => createElement('a', { href }, children),
}));

import OrganizationKeysPage from '../../app/(console)/orgs/[org]/keys/page';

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
});

afterEach(() => {
  resetDiscoveryForTest();
});

function render(element: ReactElement): string {
  return renderToStaticMarkup(createElement(ToastProvider, null, createElement(ZoneProvider, { zone: 'gateway', zones: { gateway: '/gateway' }, children: element })));
}

const ORG_A = organizationPrn(IDS.orgA);
const SA_A = serviceAccountPrn(IDS.saA);
const ACTIVE = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };

function world(overrides: FakeIamHandlers = {}): FakeIamHandlers {
  return {
    'tenancy.getOrganization': (req) => ({ organization: { prn: req.prn, slug: 'acme', name: 'Acme Corp', ...ACTIVE } }),
    'serviceAccounts.listServiceAccounts': () => ({ serviceAccounts: [{ prn: SA_A, ownerPrn: ORG_A, name: 'ci-bot', status: 'active' }] }),
    'serviceAccounts.getServiceAccount': () => ({ serviceAccount: { prn: SA_A, ownerPrn: ORG_A, name: 'ci-bot', status: 'active' } }),
    ...overrides,
  };
}

function page(org: string, query: Record<string, string> = {}): Promise<ReactElement> {
  return OrganizationKeysPage({ params: Promise.resolve({ org }), searchParams: Promise.resolve(query) });
}

const OTHER_LISTS: readonly FakeIamMethod[] = ['tenancy.listTeams', 'tenancy.listProjects', 'tenancy.listMemberships', 'models.listModels', 'models.listModelCredentials'];

describe('the API keys page of an organization', () => {
  it('has one h1, the breadcrumbs and the service accounts section', async () => {
    env.iam.setHandlers(world());

    const html = render(await page(IDS.orgA));

    expect(html).toContain('data-testid="keys-page"');
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toMatch(/<h1[^>]*>API keys<\/h1>/);
    expect(html).toContain('<a href="/overview"><span class="[unicode-bidi:isolate]">Home</span></a>');
    expect(html).toContain(`<a href="/orgs/${IDS.orgA}"><span class="[unicode-bidi:isolate]">Acme Corp</span></a>`);
    expect(html).toContain('data-testid="service-accounts"');
    expect(html).toContain('ci-bot');
    expect(env.iam.callsTo('serviceAccounts.listServiceAccounts').at(-1)?.request).toMatchObject({ ownerPrn: ORG_A });
  });

  it('loads the account that ?sa= selects, and keeps the Select links on this page', async () => {
    env.iam.setHandlers(world());
    const calls = callsSince(env.iam);

    const html = render(await page(IDS.orgA, { sa: IDS.saA }));

    expect(html).toContain('data-testid="sa-panel"');
    expect(html).toContain(`href="/orgs/${IDS.orgA}/keys?sa=`);
    expect(calls('serviceAccounts.getServiceAccount')).toHaveLength(1);
    expect(calls('serviceAccounts.getServiceAccount')[0]?.request).toMatchObject({ prn: SA_A });
  });

  it('shows only the section denial when ListServiceAccounts is forbidden', async () => {
    env.iam.setHandlers(
      world({
        'serviceAccounts.listServiceAccounts': () => {
          throw denial();
        },
      }),
    );

    const html = render(await page(IDS.orgA));

    expect(html).toContain('data-testid="service-accounts-denied"');
    expect(html).toContain('You cannot view service accounts here.');
    expect(forbiddenMock).not.toHaveBeenCalled();
  });

  it('calls forbidden() when GetOrganization is denied, and lists no service accounts', async () => {
    env.iam.setHandlers(
      world({
        'tenancy.getOrganization': () => {
          throw denial();
        },
      }),
    );
    const calls = callsSince(env.iam);

    const element = await page(IDS.orgA);

    expect(element.type).toBe(PageError);
    await expect(PageError(element.props as Parameters<typeof PageError>[0])).rejects.toThrow('called forbidden()');
    expect(calls('serviceAccounts.listServiceAccounts')).toHaveLength(0);
  });

  it('calls notFound() for an unknown organization', async () => {
    env.iam.setHandlers(
      world({
        'tenancy.getOrganization': () => {
          throw denial({ code: Code.NotFound, reason: 'not-found' });
        },
      }),
    );

    await expect(page(IDS.orgA)).rejects.toThrow('called notFound()');
    expect(notFoundMock).toHaveBeenCalledTimes(1);
  });

  it('calls notFound() for a segment that is not a UUID, and makes no IAM call', async () => {
    env.iam.setHandlers(world());
    const before = env.iam.calls.length;

    await expect(page('not-a-uuid')).rejects.toThrow('called notFound()');
    expect(env.iam.calls.length).toBe(before);
  });

  it('reads no teams, projects, members or models', async () => {
    env.iam.setHandlers(world());
    const calls = callsSince(env.iam);

    render(await page(IDS.orgA, { sa: IDS.saA }));

    for (const method of OTHER_LISTS) expect(calls(method), method).toHaveLength(0);
  });
});

describe('keysRedirectPath', () => {
  const ORG = IDS.orgA;

  it('keeps every query value of an old link', () => {
    expect(keysRedirectPath(ORG, { sa: ['a', 'b'], saOffset: '50', tools: 'x&y', other: undefined })).toBe(`/orgs/${ORG}/keys?sa=a&sa=b&saOffset=50&tools=x%26y`);
  });
});
