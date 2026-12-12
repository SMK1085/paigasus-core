// SPDX-License-Identifier: Apache-2.0
//
// The settings pager (SMA-636 D15, § 4.1): full-path links through ZoneLink, the other list's
// parameters kept, and NO prefetch. The next/link double writes `prefetch` as `data-prefetch`.
// The pager is the shared one of @paigasus/ui; offsetPagerHrefs builds its hrefs.
import type { ReactElement, ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { ZoneLink, ZoneProvider } from '@paigasus/app-shell';
import { LinkProvider, Pager } from '@paigasus/ui';
import { offsetPagerHrefs } from '../../lib/paging';

vi.mock('next/link', () => ({
  default: ({ href, prefetch, children }: { href: string; prefetch?: boolean; children?: ReactNode }) => (
    <a href={href} data-prefetch={String(prefetch)}>
      {children}
    </a>
  ),
}));

function render(element: ReactElement): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      <LinkProvider link={ZoneLink}>{element}</LinkProvider>
    </ZoneProvider>,
  );
}

describe('Pager', () => {
  it('renders nothing on a single page', () => {
    expect(render(<Pager label="Pages" prefetch={false} {...offsetPagerHrefs('/gateway/orgs/o', 'saOffset', 0, null)} />)).toBe('');
  });

  it('links both ways, keeps the other parameters, and never prefetches', () => {
    const hrefs = offsetPagerHrefs('/gateway/orgs/o', 'saOffset', 50, 100, { sa: 'id-1', keyOffset: 0 });
    const html = render(<Pager label="Pages" prefetch={false} {...hrefs} />);
    // ZoneLink hands next/link the zone-relative remainder (Next adds the base path back).
    expect(html).toContain('href="/orgs/o?sa=id-1"');
    expect(html).toContain('href="/orgs/o?sa=id-1&amp;saOffset=100"');
    expect(html.match(/data-prefetch="false"/g)).toHaveLength(2);
  });
});
