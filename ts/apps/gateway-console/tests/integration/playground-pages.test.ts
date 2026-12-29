// SPDX-License-Identifier: Apache-2.0
//
// The frame of /gateway/orgs/[org]/playground and /gateway/orgs/[org]/decision-trace (SMA-1095): one
// `h1`, from PageHeader, and "Home" as the first breadcrumb. The forms have their own tests.
import { createElement, type ReactElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { resetDiscoveryForTest } from '@paigasus/console-core';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { IDS, installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs' }));
vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => createElement('a', { href }, children),
}));

import DecisionTracePage from '../../app/(console)/orgs/[org]/decision-trace/page';
import PlaygroundPage from '../../app/(console)/orgs/[org]/playground/page';

let env: IntegrationEnv;

beforeAll(async () => {
  env = await startIntegrationEnv();
});

afterAll(async () => {
  await stopIntegrationEnv(env);
});

beforeEach(async () => {
  await installSession();
  env.iam.setHandlers({
    'tenancy.getOrganization': (req) => ({ organization: { prn: req.prn, slug: 'acme', name: 'Acme Corp', status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE } }),
  });
});

afterEach(() => {
  resetDiscoveryForTest();
});

function render(element: ReactElement): string {
  return renderToStaticMarkup(createElement(ZoneProvider, { zone: 'gateway', zones: { gateway: '/gateway' }, children: element }));
}

const params = () => ({ params: Promise.resolve({ org: IDS.orgA }) });

describe.each([
  ['Playground', () => PlaygroundPage(params())],
  ['Decision trace', () => DecisionTracePage(params())],
] as const)('the %s page', (title, page) => {
  it('has one h1, from PageHeader, and "Home" as the first breadcrumb', async () => {
    const html = render(await page());

    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toMatch(new RegExp(`<header data-slot="page-header"[^>]*>[\\s\\S]*?<h1[^>]*>${title}</h1>`));
    const crumbs = /<nav aria-label="Breadcrumb"[^>]*>([\s\S]*?)<\/nav>/.exec(html)?.[1] ?? '';
    expect(/<a [^>]*>.*?<\/a>/.exec(crumbs)?.[0]).toBe('<a href="/overview"><span class="[unicode-bidi:isolate]">Home</span></a>');
  });
});
