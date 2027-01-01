// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/logs/[record] against a fake IAM, a fake gateway discovery and a fake
// UsageService (SMA-1163). The page is awaited, then its element is rendered with renderToStaticMarkup.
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
import { usageRecord } from '../support/usage-answers';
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

import RecordPage from '../../app/(console)/orgs/[org]/logs/[record]/page';
import RecordNotFound from '../../app/(console)/orgs/[org]/logs/[record]/not-found';

let env: IntegrationEnv;
let usage: FakeUsage;

beforeAll(async () => {
  env = await startIntegrationEnv();
  usage = await startFakeUsage();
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
const ID = '0190a1e6-0000-7000-8000-000000000001';
const person = { principalPrn: PERSON, principalName: '', apiKeyId: '', keyPrefix: '' };

function world(overrides: FakeIamHandlers = {}): FakeIamHandlers {
  return {
    'tenancy.getOrganization': () => ({ organization: { prn: ORG_A, slug: 'acme', name: 'Acme Corp', ...ACTIVE } }),
    'users.batchGetUsers': () => ({ users: [{ prn: PERSON, email: 'ada@example.test' }] }),
    ...overrides,
  };
}

const answers = (partial: Parameters<typeof usageRecord>[0] = {}, visibility = UsageVisibility.SCOPE) => usageAnswers({ getUsageRecord: () => ({ visibility, record: usageRecord(partial) }) });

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

const page = (record: string = ID, org: string = IDS.orgA): Promise<ReactElement> => RecordPage({ params: Promise.resolve({ org, record }) });

function render(element: ReactElement): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      {element}
    </ZoneProvider>,
  );
}

const iamCalls = (from: number): string[] =>
  env.iam.calls
    .slice(from)
    .filter((call) => !call.method.startsWith('http.'))
    .map((call) => call.method);

/** The status that the page gives for `element`, as PageError decides it. */
const refusal = async (element: ReactElement): Promise<string> => {
  expect(element.type).toBe(PageError);
  return PageError(element.props as { error: PaigasusError }).then(
    () => 'a view',
    (error: Error) => error.message,
  );
};

describe('the record page', () => {
  it('shows the record with one GetUsageRecord call', async () => {
    const start = env.iam.calls.length;
    const html = render(await page());
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toMatch(/<h1[^>]*>Request<\/h1>/);
    for (const title of ['Request', 'Model', 'Caller', 'Tokens and cost', 'References']) expect(html).toMatch(new RegExp(`<h2[^>]*>${title}</h2>`));
    expect(html).toContain('$1.5');
    expect(html).toContain('2026-12-31T10:00:05.000Z');
    expect(html).toContain(`href="/orgs/${IDS.orgA}/logs"`);
    expect(usage.calls.map((call) => call.method)).toEqual(['GetUsageRecord']);
    expect(usage.calls[0]?.request).toMatchObject({ scopePrn: ORG_A, id: ID });
    expect(iamCalls(start)).toEqual(['tenancy.getOrganization']);
  });

  it('names a person with one BatchGetUsers call, and makes none in the own view', async () => {
    usage.setHandlers(answers(person));
    let start = env.iam.calls.length;
    expect(render(await page())).toContain('ada@example.test');
    expect(iamCalls(start)).toEqual(['tenancy.getOrganization', 'users.batchGetUsers']);
    usage.setHandlers(answers(person, UsageVisibility.OWN));
    start = env.iam.calls.length;
    const own = render(await page());
    expect(own).toContain('>You<');
    expect(own).not.toContain('ada@example.test');
    expect(iamCalls(start)).toEqual(['tenancy.getOrganization']);
  });

  it('gives the same 404 and the same calls for each record that the gateway does not give', async () => {
    usage.setHandlers(
      usageAnswers({
        getUsageRecord: () => {
          throw usageError(Code.NotFound, 'usage-record-not-found');
        },
      }),
    );
    const start = env.iam.calls.length;
    expect(await refusal(await page())).toBe('called notFound()');
    expect(usage.calls.map((call) => call.method)).toEqual(['GetUsageRecord']);
    expect(iamCalls(start)).toEqual(['tenancy.getOrganization']);
  });

  it.each(['abc', `${ID}x`, ''])('gives 404 for the record id "%s" with no usage call', async (record) => {
    await expect(page(record)).rejects.toThrow('called notFound()');
    expect(usage.calls).toEqual([]);
  });

  it('gives 404 for a bad organization id', async () => {
    await expect(page(ID, 'acme')).rejects.toThrow('called notFound()');
  });

  it('has its own 404 text, with one h1', async () => {
    const html = render(<RecordNotFound />);
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toContain('Request not found');
    expect(html).toContain('This request does not exist, or it is not in your view. The gateway also removes single requests after a limited time. The Usage page shows totals for longer.');
  });

  it('gives 403 for a denial of the gateway, and for a denied head with no usage call', async () => {
    usage.setHandlers({});
    expect(await refusal(await page())).toBe('called forbidden()');
    usage.calls.length = 0;
    env.iam.setHandlers(
      world({
        'tenancy.getOrganization': () => {
          throw denial();
        },
      }),
    );
    expect(await refusal(await page())).toBe('called forbidden()');
    expect(usage.calls).toEqual([]);
  });

  it.each([
    ['a store that does not answer', Code.Unavailable, 'store-unavailable', true, 'The gateway or its usage store did not answer. Try again in a moment.'],
    ['a rate limit', Code.ResourceExhausted, 'rate-limited', true, 'Too many usage requests at the same time. Try again in a moment.'],
    ['a slow read', Code.Unavailable, 'store-unavailable', false, 'The usage query took too long. Try again in a moment.'],
  ])('keeps the head for %s', async (_name, code, reason, retryable, text) => {
    usage.setHandlers(
      usageAnswers({
        getUsageRecord: () => {
          throw usageError(code, reason, 'SECRET-TEXT', retryable);
        },
      }),
    );
    const html = render(await page());
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toContain('The request is not available');
    expect(html).toContain(text);
    expect(html).not.toContain('SECRET-TEXT');
  });

  it('says that usage is not available for a gateway without the capability', async () => {
    env.gateway.setServiceInfo({ service: 'gateway', version: '1', capabilities: ['gateway.chat.stream'] });
    expect(render(await page())).toContain('Usage is not available on this deployment.');
    expect(usage.calls).toEqual([]);
  });
});
