// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/logs against a fake IAM, a fake gateway discovery and a fake UsageService
// (SMA-1162). The page is awaited, then its element is rendered with renderToStaticMarkup.
import type { ReactElement, ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { Code } from '@connectrpc/connect';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, resetDiscoveryForTest } from '@paigasus/console-core';
import { denial, startFakeUsage, usageError, type FakeIamHandlers, type FakeUsage } from '@paigasus/console-core/testing';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { disposeTransports } from '@paigasus/sdk/usage';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { UsageVisibility } from '@paigasus/sdk/usage/types';
import { PageError } from '../../app/_components/page-error';
import { usageAnswers } from '../support/usage-handlers';
import { recordsAnswer, usageRecord } from '../support/usage-answers';
import { IDS, installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

const { notFoundMock, forbiddenMock } = vi.hoisted(() => ({
  notFoundMock: vi.fn(() => {
    throw new Error('called notFound()');
  }),
  forbiddenMock: vi.fn(() => {
    throw new Error('called forbidden()');
  }),
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), notFound: notFoundMock, forbidden: forbiddenMock, usePathname: () => '/orgs' }));
vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a>,
}));

import LogsPage from '../../app/(console)/orgs/[org]/logs/page';

let env: IntegrationEnv;
let usage: FakeUsage;

beforeAll(async () => {
  env = await startIntegrationEnv();
  usage = await startFakeUsage();
  // Before the first read of the config, which memoizes its parse.
  vi.stubEnv('PAIGASUS_GATEWAY_GRPC_URL', usage.grpcUrl);
});

afterAll(async () => {
  disposeTransports();
  await usage.close();
  await stopIntegrationEnv(env);
});

const ORG_A = organizationPrn(IDS.orgA);
const ACTIVE = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };
const PERSON = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e5';
const PATH = `/gateway/orgs/${IDS.orgA}/logs`;
/** A ZoneLink of this zone gives next/link the path without the base path. The Pager does not. */
const ZONE_PATH = `/orgs/${IDS.orgA}/logs`;

function world(overrides: FakeIamHandlers = {}): FakeIamHandlers {
  return {
    'tenancy.getOrganization': () => ({ organization: { prn: ORG_A, slug: 'acme', name: 'Acme Corp', ...ACTIVE } }),
    'users.batchGetUsers': () => ({ users: [{ prn: PERSON, email: 'ada@example.test' }] }),
    ...overrides,
  };
}

const RECORDS = [usageRecord(), usageRecord({ id: 'r2', principalPrn: PERSON, principalName: '', apiKeyId: '', keyPrefix: '', modelName: 'llama' })];
const answers = (partial: Parameters<typeof recordsAnswer>[1] = {}, records = RECORDS) => usageAnswers({ listUsageRecords: () => recordsAnswer(records, partial) });

beforeEach(async () => {
  await installSession();
  notFoundMock.mockClear();
  forbiddenMock.mockClear();
  env.gateway.setReachable(true);
  env.gateway.setServiceInfo({ service: 'gateway', version: '1', capabilities: ['gateway.usage'] });
  env.iam.setHandlers(world());
  usage.calls.length = 0;
  usage.setHandlers(answers());
  vi.spyOn(process.stdout, 'write').mockImplementation(() => true);
});

afterEach(() => {
  vi.restoreAllMocks();
  resetDiscoveryForTest();
});

function page(query: Record<string, string> = {}, org: string = IDS.orgA): Promise<ReactElement> {
  return LogsPage({ params: Promise.resolve({ org }), searchParams: Promise.resolve(query) });
}

function render(element: ReactElement): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      {element}
    </ZoneProvider>,
  );
}

const hrefs = (html: string): string[] => [...html.matchAll(/href="([^"]*)"/g)].map((match) => (match[1] ?? '').replaceAll('&amp;', '&'));
const linkOf = (html: string, text: string): string | undefined => new RegExp(`<a[^>]*href="([^"]*)"[^>]*>${text}</a>`).exec(html)?.[1]?.replaceAll('&amp;', '&');
const iamCalls = (from: number): string[] =>
  env.iam.calls
    .slice(from)
    .filter((call) => !call.method.startsWith('http.'))
    .map((call) => call.method);

describe('LogsPage', () => {
  it('shows an administrator the rows, with exactly the calls of the list', async () => {
    const start = env.iam.calls.length;
    const html = render(await page());
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toMatch(/<h1[^>]*>Logs<\/h1>/);
    expect(html).toContain('Single requests, newest first.');
    expect(html).toContain('Acme Corp');
    expect(html.match(/data-testid="log-row"/g)).toHaveLength(2);
    expect(html).toContain('ada@example.test');
    expect(html).toContain(`action="${PATH}"`);
    for (const name of ['calls', 'team', 'project', 'key', 'model', 'result', 'request', 'noprice', 'estimated']) expect(html).toContain(`name="${name}"`);
    expect(iamCalls(start)).toEqual(['tenancy.getOrganization', 'users.batchGetUsers']);
    expect(usage.calls.map((call) => call.method).sort()).toEqual(['ListUsageFacets', 'ListUsageRecords']);
    expect(usage.calls.every((call) => call.authorization === 'Bearer tok-integration')).toBe(true);
    expect(html).not.toContain('You see your own calls.');
  });

  it('names what the list includes, with a link to the system calls', async () => {
    const html = render(await page({ result: 'refused' }));
    expect(html).toContain('User calls.');
    expect(linkOf(html, 'System calls are not included.')).toBe(`${ZONE_PATH}?calls=system&result=refused`);
    expect(render(await page({ calls: 'system' }))).toContain('Calls of the tool policy judge. No user asked for them.');
    expect(render(await page({ calls: 'all' }))).toContain('User calls and system calls.');
  });

  it('shows a member the member line, no scope filter and no caller', async () => {
    usage.setHandlers({
      ...answers({ visibility: UsageVisibility.OWN }),
      listUsageFacets: () => ({ visibility: UsageVisibility.OWN, models: [{ id: 'm1', name: 'gpt' }] }),
    });
    const start = env.iam.calls.length;
    const html = render(await page());
    expect(html).toContain('You see your own calls. Calls of API keys are not included.');
    for (const name of ['calls', 'team', 'project', 'key']) expect(html).not.toContain(`name="${name}"`);
    for (const name of ['model', 'result', 'request', 'noprice', 'estimated']) expect(html).toContain(`name="${name}"`);
    expect(html).not.toContain('Caller');
    expect(html).not.toContain('System calls are not included.');
    expect(iamCalls(start)).toEqual(['tenancy.getOrganization']);
  });

  it('gives "Older" the token and the end of the range, and the first page no "Newest"', async () => {
    usage.setHandlers(answers({ nextPageToken: 'next_1' }));
    const html = render(await page({ model: 'gpt' }));
    expect(linkOf(html, 'Older')).toMatch(new RegExp(`^${PATH}\\?model=gpt&at=\\d+&pageToken=next_1$`));
    expect(linkOf(html, 'Newest')).toBeUndefined();
  });

  it('gives a later page "Newest", and the last page no "Older"', async () => {
    const html = render(await page({ pageToken: 'next_1', model: 'gpt' }));
    expect(linkOf(html, 'Newest')).toBe(`${PATH}?model=gpt`);
    expect(linkOf(html, 'Older')).toBeUndefined();
  });

  it('says that the period has no request, and offers to remove a filter', async () => {
    usage.setHandlers(answers({}, []));
    const plain = render(await page());
    expect(plain).toContain('No requests in this period.');
    expect(plain).not.toContain('Remove all filters');
    expect(plain).not.toContain('data-testid="log-row"');
    const filtered = render(await page({ result: 'cancelled' }));
    expect(linkOf(filtered, 'Remove all filters')).toBe(ZONE_PATH);
  });

  it('keeps "Newest" on a later page with no row', async () => {
    usage.setHandlers(answers({}, []));
    expect(linkOf(render(await page({ pageToken: 'next_1' })), 'Newest')).toBe(PATH);
  });

  it('shows the message and "Newest" for a bad page link, and no table', async () => {
    usage.setHandlers(
      usageAnswers({
        listUsageRecords: () => {
          throw usageError(Code.InvalidArgument, 'usage-request-invalid', undefined, false, { field: 'page_token' });
        },
      }),
    );
    const html = render(await page({ pageToken: 'old', model: 'gpt' }));
    expect(html).toContain('This page link is not valid any more.');
    expect(linkOf(html, 'Newest')).toBe(`${ZONE_PATH}?model=gpt`);
    expect(html).not.toContain('<table');
  });

  it('marks a request ID that is not valid, keeps the typed text, and asks for no record', async () => {
    const message = 'Enter a request ID in the form 00000000-0000-0000-0000-000000000000.';
    const html = render(await page({ request: ' not-an-id ' }));
    const input = /<input[^>]*name="request"[^>]*>/.exec(html)?.[0] ?? '';
    expect(input).toContain('value="not-an-id"');
    expect(input).toContain('aria-invalid="true"');
    const describedBy = /aria-describedby="([^"]*)"/.exec(input)?.[1] ?? '';
    expect(describedBy).not.toBe('');
    expect(new RegExp(`id="${describedBy}"[^>]*>${message}<`).test(html)).toBe(true);
    expect(html.split(message)).toHaveLength(2);
    expect(html).not.toContain('Select a value from the list.');
    expect(usage.calls.map((call) => call.method)).toEqual(['ListUsageFacets']);
  });

  it('marks the request ID also when another field has its message first', async () => {
    const html = render(await page({ range: 'custom', request: 'abc' }));
    expect(html).toContain('Enter a start date and an end date.');
    expect(html).toContain('Enter a request ID in the form');
  });

  it('says for an old range that older requests can be missing', async () => {
    const line = 'The gateway keeps single requests for a limited time. Older ones can be missing here.';
    expect(render(await page({ range: '90d' }))).toContain(line);
    expect(render(await page({ range: '7d' }))).not.toContain(line);
  });

  it('shows the losses in a status line', async () => {
    usage.setHandlers(answers({ losses: { someMissing: true } as never }));
    expect(render(await page())).toMatch(/<p role="status"[^>]*>Some requests can be missing\.<\/p>/);
  });

  it.each([
    ['a store that does not answer', Code.Unavailable, 'store-unavailable', true, 'The gateway or its usage store did not answer. Try again in a moment.'],
    ['a rate limit', Code.ResourceExhausted, 'rate-limited', true, 'Too many usage requests at the same time. Try again in a moment.'],
    ['an IAM outage', Code.Unavailable, 'iam-unavailable', true, 'The permission check did not answer. Try again in a moment.'],
    ['a slow query', Code.Unavailable, 'store-unavailable', false, 'The usage query took too long. Use a shorter time range.'],
  ])('keeps the head and the filter bar for %s', async (_name, code, reason, retryable, text) => {
    usage.setHandlers(
      usageAnswers({
        listUsageRecords: () => {
          throw usageError(code, reason, 'SECRET-TEXT', retryable);
        },
      }),
    );
    const html = render(await page());
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toContain('aria-label="Filter usage"');
    expect(html).toContain('Logs are not available');
    expect(html).toContain(text);
    expect(html).not.toContain('SECRET-TEXT');
  });

  it('puts no PRN into a link', async () => {
    usage.setHandlers(answers({ nextPageToken: 'n' }));
    env.iam.setHandlers(world({ 'users.batchGetUsers': () => ({ users: [] }) }));
    const links = hrefs(render(await page()));
    expect(links.length).toBeGreaterThan(0);
    expect(links.filter((href) => /prn:|prn%3A/i.test(href))).toEqual([]);
  });

  it('gives 404 for a bad organization id, and 403 for a denied head, with no usage call', async () => {
    await expect(page({}, 'acme')).rejects.toThrow('called notFound()');
    env.iam.setHandlers(
      world({
        'tenancy.getOrganization': () => {
          throw denial();
        },
      }),
    );
    expect((await page()).type).toBe(PageError);
    expect(usage.calls).toEqual([]);
  });

  it('gives 403 for a denial of the gateway', async () => {
    usage.setHandlers({});
    const element = await page({ team: IDS.teamA1 });
    expect(element.type).toBe(PageError);
    await expect(PageError(element.props as { error: PaigasusError })).rejects.toThrow('called forbidden()');
  });

  it('says that usage is not available for a gateway without the capability', async () => {
    env.gateway.setServiceInfo({ service: 'gateway', version: '1', capabilities: ['gateway.chat.stream'] });
    const html = render(await page());
    expect(html).toContain('Usage is not available on this deployment.');
    expect(usage.calls).toEqual([]);
  });
});
