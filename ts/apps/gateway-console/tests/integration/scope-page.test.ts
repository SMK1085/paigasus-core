// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org] — the organization settings page (SMA-636 spec § 4.1, § 4.2). SMA-636
// § 7.4 re-baselines this file: SMA-512's scope route rendered the zone overview here. A denied
// GetOrganization is still why forbidden.tsx is reachable in this zone: PageError calls forbidden()
// for a `forbidden` presentation. next/navigation's forbidden() and notFound() are MOCKED, so a
// case asserts the SPECIFIC call was made (with no argument), not merely that something threw.
//
// This file is `.ts`, not `.tsx`, so the next/link double below uses createElement rather than JSX.
import { createElement, type ReactElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { Code } from '@connectrpc/connect';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, projectPrn, resetDiscoveryForTest, teamPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { denial, type FakeIamHandlers } from '@paigasus/console-core/testing';
import { PageError } from '../../app/_components/page-error';
import { IDS, installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

const { forbiddenMock, notFoundMock, redirectMock } = vi.hoisted(() => ({
  forbiddenMock: vi.fn(() => {
    throw new Error('called forbidden()');
  }),
  notFoundMock: vi.fn(() => {
    throw new Error('called notFound()');
  }),
  redirectMock: vi.fn((path: string) => {
    throw new Error(`called redirect(${path})`);
  }),
}));
// The single-zone map of this tier. One case adds an IAM zone. `beforeEach` sets it.
const zones = vi.hoisted((): { current: Record<string, string> } => ({ current: {} }));
vi.mock('next/navigation', async (importOriginal) => ({
  ...(await importOriginal<typeof import('next/navigation')>()),
  forbidden: forbiddenMock,
  notFound: notFoundMock,
  redirect: redirectMock,
  usePathname: () => '/orgs',
}));
// ZoneLink renders next/link, which needs the App Router's context that a static render does not have.
vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => createElement('a', { href }, children),
}));

// A second zone in PAIGASUS_ZONES needs a Redis session store, so only the public config is replaced.
vi.mock('../../lib/config', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../lib/config')>()),
  getPublicConfig: () => ({ zones: zones.current }),
}));

import OrganizationSettingsPage from '../../app/(console)/orgs/[org]/page';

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
  redirectMock.mockClear();
  zones.current = { gateway: '/gateway' };
});

afterEach(() => {
  resetDiscoveryForTest();
  env.iam.setServiceInfo(IAM_INFO);
});

function render(element: ReactElement): string {
  return renderToStaticMarkup(createElement(ZoneProvider, { zone: 'gateway', zones: zones.current, children: element }));
}

/** The text of the header's `data-testid="node-status"` span, or null when the span is absent. */
function nodeStatusText(html: string): string | null {
  return /<span data-testid="node-status"[^>]*>([^<]*)</.exec(html)?.[1] ?? null;
}

const ORG_A = organizationPrn(IDS.orgA);
const TEAM_A1 = teamPrn(IDS.orgA, IDS.teamA1);
const PROJECT_A1 = projectPrn(IDS.orgA, IDS.projectA1);
const ACTIVE = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };

function world(overrides: FakeIamHandlers = {}): FakeIamHandlers {
  return {
    'tenancy.getOrganization': (req) => ({ organization: { prn: req.prn, slug: 'acme', name: 'Acme Corp', ...ACTIVE } }),
    'tenancy.listTeams': () => ({ teams: [{ prn: TEAM_A1, orgPrn: ORG_A, slug: 'platform', name: 'Platform Team', ...ACTIVE }] }),
    'tenancy.listProjects': () => ({ projects: [{ prn: PROJECT_A1, teamPrn: TEAM_A1, orgPrn: ORG_A, slug: 'gw', name: 'Inference Gateway', ...ACTIVE }] }),
    'serviceAccounts.listServiceAccounts': () => ({ serviceAccounts: [{}] }),
    'models.listModels': () => ({ models: [{}, {}] }),
    'models.listModelCredentials': () => ({ credentials: [{}] }),
    ...overrides,
  };
}

/** The fake's own default descriptor. A case that adds a capability sets it back in afterEach. */
const IAM_INFO = { service: 'iam', version: '0.0.0-fake', capabilities: ['iam.authz.cedar', 'iam.audit'] };

/** The HTML of one stat card, up to the next test id, or null when the page does not have it. */
function card(html: string, testId: string): string | null {
  return new RegExp(`data-testid="${testId}"([\\s\\S]*?)data-testid=`).exec(html)?.[1] ?? null;
}

const STAT_CARDS = ['stat-models', 'stat-vendor-keys', 'stat-service-accounts', 'stat-teams', 'stat-projects'] as const;

function page(org: string, query: Record<string, string> = {}): Promise<ReactElement> {
  return OrganizationSettingsPage({ params: Promise.resolve({ org }), searchParams: Promise.resolve(query) });
}

describe('the organization settings page', () => {
  it('renders the header, the gateway line and the projects — not the zone overview', async () => {
    env.iam.setHandlers(world());

    const html = render(await page(IDS.orgA));

    expect(html).toContain('data-testid="org-settings"');
    expect(html).toContain('<a href="/overview"><span class="[unicode-bidi:isolate]">Home</span></a>');
    expect(html).toContain('Acme Corp');
    // F17a: the header shows the node status for every lifecycle, "Active" included.
    expect(nodeStatusText(html)).toBe('Active');
    expect(html).toContain('data-testid="gateway-state-line"');
    // SMA-1095: the service accounts are on the API keys page (keys-page.test.ts).
    expect(html).not.toContain('data-testid="service-accounts"');
    expect(html).toContain('data-testid="projects"');
    expect(html).toContain('Platform Team');
    // ZoneLink hands next/link the zone-relative remainder.
    expect(html).toContain(`href="/orgs/${IDS.orgA}/projects/${IDS.projectA1}"`);
    expect(html).not.toContain('data-testid="zone-overview"');
    // The single-zone map of this tier has no IAM zone, so there is no "Manage in IAM" link (§ 4.4).
    expect(html).not.toContain('data-testid="manage-in-iam"');
    expect(env.iam.callsTo('tenancy.getOrganization').at(-1)?.request).toMatchObject({ prn: ORG_A });
  });

  it('has one page header: the name, the status, the slug, "Manage in IAM" and the gateway line in its meta slot', async () => {
    zones.current = { gateway: '/gateway', iam: '/iam' };
    env.iam.setHandlers(world());

    const html = render(await page(IDS.orgA));

    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toMatch(/<h1[^>]*>Acme Corp<\/h1>/);
    expect(nodeStatusText(html)).toBe('Active');
    const meta = /<div data-slot="page-header-meta"[^>]*>([\s\S]*?)<\/div>/.exec(html)?.[1] ?? '';
    expect(meta).toContain('>acme</p>');
    expect(meta).toContain('data-testid="gateway-state-line"');
    expect(html).toContain(`href="/iam/orgs/${IDS.orgA}"`);
    expect(html).toContain('data-testid="manage-in-iam"');
  });

  it('has the five stat cards, with links to the Models and API keys pages (SMA-1095)', async () => {
    env.iam.setServiceInfo({ ...IAM_INFO, capabilities: [...IAM_INFO.capabilities, 'iam.models'] });
    env.iam.setHandlers(world({ 'authz.isAuthorized': () => ({ allowed: true }) }));

    const html = render(await page(IDS.orgA));

    for (const testId of STAT_CARDS) expect(card(html, testId), testId).not.toBeNull();
    const base = `/gateway/orgs/${IDS.orgA}`;
    expect(card(html, 'stat-models')).toContain(`href="${base}/models"`);
    expect(card(html, 'stat-vendor-keys')).toContain(`href="${base}/models"`);
    expect(card(html, 'stat-service-accounts')).toContain(`href="${base}/keys"`);
    expect(card(html, 'stat-teams')).not.toContain('href=');
    // The Projects card is the last card. Its text ends before the people section.
    expect(card(html, 'stat-projects')).not.toContain('href=');
    expect(card(html, 'stat-models')).toContain('>2</span>');
  });

  it('has three stat cards for an IAM without iam.models (SMA-1095)', async () => {
    env.iam.setHandlers(world());

    const html = render(await page(IDS.orgA));

    expect(STAT_CARDS.filter((testId) => card(html, testId) !== null)).toEqual(['stat-service-accounts', 'stat-teams', 'stat-projects']);
  });

  it('shows "No access" on the service accounts card, and still renders the page (SMA-1095)', async () => {
    env.iam.setHandlers(
      world({
        'serviceAccounts.listServiceAccounts': () => {
          throw denial();
        },
      }),
    );

    const html = render(await page(IDS.orgA));

    expect(card(html, 'stat-service-accounts')).toContain('No access');
    expect(html).toContain('data-testid="projects"');
  });

  it('has no tabs and no text links to the Playground and Decision trace pages (SMA-1095)', async () => {
    env.iam.setHandlers(world());
    const html = render(await page(IDS.orgA));
    expect(html).not.toContain('aria-label="Sections"');
    expect(html).not.toContain('data-testid="playground-link"');
    expect(html).not.toContain('data-testid="decision-trace-link"');
  });

  it('sends an old ?sa= link to the API keys page, and makes no IAM call (SMA-1095)', async () => {
    env.iam.setHandlers(world());
    const before = env.iam.calls.length;
    const target = `/orgs/${IDS.orgA}/keys?sa=${IDS.saA}&tools=key-1`;

    await expect(page(IDS.orgA, { sa: IDS.saA, tools: 'key-1' })).rejects.toThrow(`called redirect(${target})`);

    expect(redirectMock).toHaveBeenCalledWith(target);
    expect(env.iam.calls.length).toBe(before);
  });

  it.each(['', 'not-an-id'])('redirects also for ?sa="%s": the API keys page checks the value', async (sa) => {
    env.iam.setHandlers(world());
    await expect(page(IDS.orgA, { sa })).rejects.toThrow(`called redirect(/orgs/${IDS.orgA}/keys?sa=${sa})`);
  });

  it('does not redirect for ?saOffset= alone', async () => {
    env.iam.setHandlers(world());

    const html = render(await page(IDS.orgA, { saOffset: '50' }));

    expect(html).toContain('data-testid="org-settings"');
    expect(redirectMock).not.toHaveBeenCalled();
  });

  it('calls notFound(), not redirect(), for a segment that is not a UUID with ?sa=', async () => {
    env.iam.setHandlers(world());
    await expect(page('not-a-uuid', { sa: 'x' })).rejects.toThrow('called notFound()');
    expect(redirectMock).not.toHaveBeenCalled();
  });

  it('calls forbidden() when GetOrganization is denied, and the correlation id survives into the error the view would render', async () => {
    const sentId = '0198f2c1-8888-7000-8000-000000000099';
    env.iam.setHandlers(
      world({
        'tenancy.getOrganization': () => {
          throw denial({ code: Code.PermissionDenied, reason: 'forbidden', correlationId: sentId });
        },
      }),
    );

    const element = await page(IDS.orgA);

    expect(element.type).toBe(PageError);
    const { error } = element.props as { error: PaigasusError };
    expect(error.presentation).toBe('forbidden');
    expect(error.correlationId).toBe(sentId);
    await expect(PageError(element.props as { error: PaigasusError })).rejects.toThrow('called forbidden()');
    expect(forbiddenMock).toHaveBeenCalledTimes(1);
    expect(forbiddenMock).toHaveBeenCalledWith();
    expect(notFoundMock).not.toHaveBeenCalled();
  });

  it('calls notFound() for a non-UUID [org] segment, and makes NO IAM call', async () => {
    env.iam.setHandlers(world());
    const before = env.iam.calls.length;

    await expect(page('not-a-uuid')).rejects.toThrow('called notFound()');

    expect(notFoundMock).toHaveBeenCalledTimes(1);
    expect(notFoundMock).toHaveBeenCalledWith();
    expect(env.iam.calls.length).toBe(before);
  });

  it('calls notFound(), not the error view, when IAM answers invalid-input (prn-mismatch)', async () => {
    env.iam.setHandlers(
      world({
        'tenancy.getOrganization': () => {
          throw denial({ code: Code.InvalidArgument, reason: 'prn-mismatch' });
        },
      }),
    );

    await expect(page(IDS.orgA)).rejects.toThrow('called notFound()');

    expect(notFoundMock).toHaveBeenCalledTimes(1);
    expect(forbiddenMock).not.toHaveBeenCalled();
  });
});
