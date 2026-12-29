// SPDX-License-Identifier: Apache-2.0
//
// The organization switcher wrapper (spec § 5.4): it reads the `[org]` segment with useParams()
// and marks that organization as current. Without the segment it uses the remembered organization.
import type { ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { SessionProvider } from '@paigasus/auth/client';
import { ZoneProvider, type NavEntry } from '@paigasus/app-shell';

const params: { current: Record<string, string | string[]> } = vi.hoisted(() => ({ current: {} }));
vi.mock('next/navigation', async (importOriginal) => ({
  ...(await importOriginal<typeof import('next/navigation')>()),
  useParams: () => params.current,
  usePathname: () => '/overview',
}));
vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a>,
}));

const { orgSwitcherItems, OrgSwitcherShell } = await import('../../app/_components/org-switcher');

const ACME = '0192f1c0-0000-7000-8000-00000000000a';
const GLOBEX = '0192f1c0-0000-7000-8000-00000000000b';
const ORGS = [
  { orgId: ACME, label: 'Acme' },
  { orgId: GLOBEX, label: 'Globex' },
];

/**
 * The rendered markup's text, tags removed. The switcher's "Organization: " prefix is screen-reader
 * text in its own span beside a decorative icon, so it is not contiguous with the label in markup.
 */
function textOf(markup: string): string {
  return markup.replace(/<[^>]*>/g, '');
}

const KEYS_ENTRY: NavEntry = { zone: 'gateway', href: '/gateway/orgs', label: 'API keys', group: 'Organization', orgSuffix: '/keys', state: { state: 'available' } };

function renderShell(rememberedOrg: string | null = null, nav: readonly NavEntry[] = []): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      <SessionProvider value={{ principalPrn: null, displayName: 'Ada', email: null, grants: [], grantsAvailable: false }}>
        <OrgSwitcherShell brand={{ label: 'AI Gateway', href: '/gateway/overview' }} nav={nav} consoles={[]} orgs={ORGS} rememberedOrg={rememberedOrg}>
          <p>page</p>
        </OrgSwitcherShell>
      </SessionProvider>
    </ZoneProvider>,
  );
}

describe('the organization switcher', () => {
  it('builds full-path hrefs under the basePath', () => {
    expect(orgSwitcherItems(ORGS, '/gateway')).toEqual([
      { id: ACME, label: 'Acme', href: `/gateway/orgs/${ACME}` },
      { id: GLOBEX, label: 'Globex', href: `/gateway/orgs/${GLOBEX}` },
    ]);
  });

  it('marks the organization in the URL as current', () => {
    params.current = { org: GLOBEX };
    expect(textOf(renderShell())).toContain('Organization: Globex');
  });

  it('shows the current organization as an initials badge, hidden from assistive tech, in place of the visible prefix', () => {
    params.current = { org: GLOBEX };
    const markup = renderShell();
    expect(markup).toMatch(/<span aria-hidden="true"[^>]*>G<\/span>/);
    expect(markup).toContain('<span class="sr-only">Organization:</span> <span class="max-w-48 truncate max-md:sr-only">Globex</span>');
  });

  it('falls back to the organization icon while no organization is selected', () => {
    params.current = {};
    const markup = renderShell();
    expect(markup).toMatch(/<span aria-hidden="true"[^>]*><svg /);
  });

  it('reads an upper-case [org] segment as the lower-case id of its item, and marks it as current', () => {
    params.current = { org: GLOBEX.toUpperCase() };
    expect(textOf(renderShell())).toContain('Organization: Globex');
  });

  it('shows the remembered organization on a page outside one organization (SMA-975)', () => {
    params.current = {};
    expect(textOf(renderShell(ACME))).toContain('Organization: Acme');
  });

  it('marks nothing on a page outside one organization when no organization is remembered', () => {
    params.current = {};
    expect(textOf(renderShell())).toContain('Organization: none selected');
  });
});

describe('the organization entries of the side menu (SMA-1095)', () => {
  const OUTSIDE = '0192f1c0-0000-7000-8000-00000000000c';
  // The link double receives the zone-relative remainder, so the href has no "/gateway".
  const keysHref = (markup: string): string | null => /<a href="([^"]*)">API keys<\/a>/.exec(markup)?.[1] ?? null;

  it.each([
    ['an organization of the list', ACME],
    ['an upper-case id, as written', ACME.toUpperCase()],
  ])('links to the organization of the URL: %s', (_label, org) => {
    params.current = { org };
    expect(keysHref(renderShell(null, [KEYS_ENTRY]))).toBe(`/orgs/${org}/keys`);
  });

  it('links to the organization of the URL, also when it is not in the list', () => {
    params.current = { org: OUTSIDE };
    expect(keysHref(renderShell(ACME, [KEYS_ENTRY]))).toBe(`/orgs/${OUTSIDE}/keys`);
  });

  it('has no link for an [org] segment that is not a UUID', () => {
    params.current = { org: 'not-a-uuid' };
    const markup = renderShell(ACME, [KEYS_ENTRY]);
    expect(keysHref(markup)).toBeNull();
    expect(markup).toContain('Select an organization.');
  });

  it('links to the remembered organization on a page with no [org] segment', () => {
    params.current = {};
    expect(keysHref(renderShell(GLOBEX, [KEYS_ENTRY]))).toBe(`/orgs/${GLOBEX}/keys`);
  });

  it('has no link with no [org] segment and nothing remembered', () => {
    params.current = {};
    const markup = renderShell(null, [KEYS_ENTRY]);
    expect(keysHref(markup)).toBeNull();
    expect(markup).toContain('Select an organization.');
  });
});
