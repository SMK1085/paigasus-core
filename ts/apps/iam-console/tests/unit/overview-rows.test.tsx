// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The overview rows of a node page (SMA-931 spec § 7.1). A server component, rendered here as a plain function.
import type { ReactNode } from 'react';
import { cleanup, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { OverviewData } from '../../app/(console)/orgs/[org]/load';
import { OverviewRows } from '../../app/(console)/orgs/overview-rows';
import { childCountLabel } from '../../lib/paging';

vi.mock('server-only', () => ({}));
vi.mock('next/link', () => ({
  default: ({ href, children, className }: { href: string; children?: ReactNode; className?: string }) => (
    <a href={href} className={className}>
      {children}
    </a>
  ),
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs' }));

afterEach(() => {
  cleanup();
});

const DATA: OverviewData = { general: true, members: { shown: true, count: '3 members' }, children: { shown: true, count: '2 teams' }, tools: false };
const CHILDREN = { title: 'Teams', description: 'Teams in this organization' } as const;

function view(data: OverviewData, childList: typeof CHILDREN | null = CHILDREN): void {
  render(
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      <OverviewRows label="Organization settings" base="/iam/orgs/o1" data={data} childList={childList} />
    </ZoneProvider>,
  );
}

describe('OverviewRows', () => {
  it('renders_the_three_rows_with_links_and_counts', () => {
    view(DATA);
    const list = screen.getByRole('list', { name: 'Organization settings' });
    const links = within(list).getAllByRole('link');
    expect(links.map((link) => link.getAttribute('href'))).toEqual(['/iam/orgs/o1/general', '/iam/orgs/o1/members', '/iam/orgs/o1/teams']);
    expect(list.textContent).toContain('Name, slug, archive');
    expect(list.textContent).toContain('Manage members and roles');
    expect(list.textContent).toContain('Teams in this organization');
    expect(list.textContent).toContain('3 members');
    expect(list.textContent).toContain('2 teams');
  });

  it('renders_an_icon_in_each_row', () => {
    view(DATA);
    const rows = within(screen.getByRole('list', { name: 'Organization settings' })).getAllByRole('listitem');
    expect(rows).toHaveLength(3);
    for (const row of rows) {
      const icon = within(row).getByTestId('row-icon');
      expect(icon.tagName.toLowerCase()).toBe('svg');
      expect(icon.closest('[aria-hidden="true"]')).not.toBeNull();
    }
  });

  it('omits_a_hidden_row', () => {
    view({ ...DATA, general: false, members: { shown: false, count: null } });
    const links = within(screen.getByRole('list', { name: 'Organization settings' })).getAllByRole('link');
    expect(links.map((link) => link.getAttribute('href'))).toEqual(['/iam/orgs/o1/teams']);
  });

  it('omits_a_hidden_child_row', () => {
    view({ ...DATA, children: { shown: false, count: null } });
    const links = within(screen.getByRole('list', { name: 'Organization settings' })).getAllByRole('link');
    expect(links.map((link) => link.getAttribute('href'))).toEqual(['/iam/orgs/o1/general', '/iam/orgs/o1/members']);
  });

  it('shows_no_count_when_it_is_null', () => {
    view({ ...DATA, members: { shown: true, count: null }, children: { shown: true, count: null } });
    const list = screen.getByRole('list', { name: 'Organization settings' });
    expect(list.textContent).not.toMatch(/\d/);
  });

  it('shows_the_tools_row_only_when_data_tools', () => {
    view(DATA);
    expect(within(screen.getByRole('list', { name: 'Organization settings' })).queryByText('Tools')).toBeNull();
    cleanup();
    view({ ...DATA, tools: true });
    const links = within(screen.getByRole('list', { name: 'Organization settings' })).getAllByRole('link');
    expect(links.map((link) => link.getAttribute('href'))).toContain('/iam/orgs/o1/tools');
    expect(links.at(-1)?.getAttribute('href')).toBe('/iam/orgs/o1/tools');
  });

  it('shows no child row when the node has no children', () => {
    view(DATA, null);
    expect(within(screen.getByRole('list')).getAllByRole('link')).toHaveLength(2);
  });
});

describe('childCountLabel', () => {
  it.each<[number, 'team' | 'project', string]>([
    [0, 'team', '0 teams'],
    [1, 'team', '1 team'],
    [2, 'project', '2 projects'],
    [50, 'team', '50+ teams'],
    [50, 'project', '50+ projects'],
  ])('labels %i %s', (count, noun, label) => {
    expect(childCountLabel(count, noun)).toBe(label);
  });
});
