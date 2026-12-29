// SPDX-License-Identifier: Apache-2.0
//
// The organization switcher wrapper: it reads the `[org]` segment with useParams()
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

function renderShell(rememberedOrg: string | null = null, nav: readonly NavEntry[] = []): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      <SessionProvider value={{ principalPrn: null, displayName: 'Ada', email: null, grants: [], grantsAvailable: false }}>
        <OrgSwitcherShell brand={{ label: 'Agents', href: '/agents/overview' }} nav={nav} consoles={[]} orgs={ORGS} rememberedOrg={rememberedOrg}>
          <p>page</p>
        </OrgSwitcherShell>
      </SessionProvider>
    </ZoneProvider>,
  );
}

describe('the organization switcher', () => {
  it('builds full-path hrefs under the basePath', () => {
    expect(orgSwitcherItems(ORGS, '/agents')).toEqual([
      { id: ACME, label: 'Acme', href: `/agents/orgs/${ACME}` },
      { id: GLOBEX, label: 'Globex', href: `/agents/orgs/${GLOBEX}` },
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

describe('the organization of the side menu (SMA-1096)', () => {
  const UNLISTED = '0192f1c0-0000-7000-8000-0000000000ff';
  const NAV: readonly NavEntry[] = [{ zone: 'agents', href: '/agents/orgs', orgSuffix: '/approvals', label: 'Approvals', group: 'Organization', state: { state: 'available' } }];

  it('uses the [org] segment as written', () => {
    params.current = { org: GLOBEX.toUpperCase() };
    expect(renderShell(null, NAV)).toContain(`href="/orgs/${GLOBEX.toUpperCase()}/approvals"`);
  });

  it('uses an organization that is not in the list', () => {
    params.current = { org: UNLISTED };
    const markup = renderShell(ACME, NAV);
    expect(markup).toContain(`href="/orgs/${UNLISTED}/approvals"`);
    expect(markup).not.toContain(`href="/orgs/${ACME}/approvals"`);
  });

  it('uses the remembered organization with no segment', () => {
    params.current = {};
    expect(renderShell(ACME, NAV)).toContain(`href="/orgs/${ACME}/approvals"`);
  });

  it('shows the note for a segment that is not a UUID', () => {
    params.current = { org: 'not-a-uuid' };
    const markup = renderShell(ACME, NAV);
    expect(markup).toContain('Select an organization.');
    expect(markup).not.toContain('/approvals"');
  });
});
