// SPDX-License-Identifier: Apache-2.0
//
// The pager of a list, in the two forms: the pager of a DataTable, and the footer of a SectionCard (SMA-1136).
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { listPager, tablePager } from '../../app/_components/list-pager';

describe('tablePager', () => {
  it('gives the pager of a table: the first page, the next page, and no prefetch', () => {
    expect(tablePager({ label: 'Agents pages', firstHref: '/a', nextHref: '/b' })).toStrictEqual({
      label: 'Agents pages',
      previousHref: '/a',
      previousLabel: 'First page',
      nextHref: '/b',
      prefetch: false,
    });
  });
  it('gives null when there is nothing to link', () => {
    expect(tablePager({ label: 'x', firstHref: null, nextHref: null })).toBeNull();
    expect(listPager({ label: 'x', firstHref: null, nextHref: null })).toBeUndefined();
  });
  it('listPager renders the same links', () => {
    const html = renderToStaticMarkup(listPager({ label: 'Approvals pages', firstHref: '/a', nextHref: null }));
    expect(html).toContain('aria-label="Approvals pages"');
    expect(html).toContain('href="/a"');
    expect(html).toContain('First page');
    expect(html).not.toContain('Next');
  });
});
