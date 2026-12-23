// SPDX-License-Identifier: Apache-2.0
//
// The node tabs (SMA-1019 spec § 5.1): one function gives the tabs of a level, the tabs are links
// in a `nav` named "Sections", and the current tab has aria-current="page".
import type { ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { NodeTabs } from '../../app/_components/node-tabs';
import { nodePath, nodeTabs, type NodeRef } from '../../lib/node-tabs';

vi.mock('next/link', () => ({
  default: ({ href, prefetch, children, ...rest }: { href: string; prefetch?: boolean; children?: ReactNode }) => (
    <a {...rest} href={href} data-prefetch={String(prefetch)}>
      {children}
    </a>
  ),
}));

const ORG = '0190a100-0000-7000-8000-00000000000a';
const TEAM = '0190a1b2-0000-7000-8000-0000000000a1';
const PROJECT = '0190a1c3-0000-7000-8000-0000000000a1';

const NODES: readonly (readonly [NodeRef, string])[] = [
  [{ kind: 'organization', orgId: ORG }, `/gateway/orgs/${ORG}`],
  [{ kind: 'team', orgId: ORG, teamId: TEAM }, `/gateway/orgs/${ORG}/teams/${TEAM}`],
  [{ kind: 'project', orgId: ORG, projectId: PROJECT }, `/gateway/orgs/${ORG}/projects/${PROJECT}`],
];

describe('nodeTabs', () => {
  it.each(NODES)('gives the path, and the Overview and Models tabs, of %o', (node, path) => {
    expect(nodePath(node)).toBe(path);
    expect(nodeTabs(node)).toEqual([
      { id: 'overview', label: 'Overview', href: path },
      { id: 'models', label: 'Models', href: `${path}/models` },
    ]);
  });
});

describe('NodeTabs', () => {
  it.each([
    ['overview', 'Overview', 'Models'],
    ['models', 'Models', 'Overview'],
  ] as const)('is a nav named "Sections" with aria-current on the %s tab only', (current, on, off) => {
    const node: NodeRef = { kind: 'organization', orgId: ORG };
    const html = renderToStaticMarkup(
      <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
        <NodeTabs node={node} current={current} />
      </ZoneProvider>,
    );
    expect(html).toContain('<nav aria-label="Sections"');
    const links = [...html.matchAll(/<a ([^>]*)>([^<]*)<\/a>/g)].map((match) => ({ attributes: match[1] ?? '', text: match[2] }));
    expect(links.map((link) => link.text)).toEqual(['Overview', 'Models']);
    expect(links.find((link) => link.text === on)?.attributes).toContain('aria-current="page"');
    expect(links.find((link) => link.text === off)?.attributes).not.toContain('aria-current');
    expect(links.every((link) => link.attributes.includes('data-prefetch="false"'))).toBe(true);
    expect(html).toContain(`href="/orgs/${ORG}/models"`);
  });
});
