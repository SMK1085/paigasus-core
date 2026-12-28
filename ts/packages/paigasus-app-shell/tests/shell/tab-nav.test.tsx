// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { TabNav, type TabNavItem } from '../../src/shell/tab-nav';
import { expectNoAxeViolations } from '../axe';
import { inZone } from '../support/providers';

vi.mock('next/link', () => import('../support/next-link-double'));

const ITEMS: readonly TabNavItem[] = [
  { id: 'overview', label: 'Overview', href: '/iam/orgs/x' },
  { id: 'members', label: 'Members', href: '/iam/orgs/x/members', 'data-testid': 'tab-members' },
  { id: 'roles', label: 'Roles', href: '/gateway/orgs/x/roles' },
];

describe('TabNav (SMA-1094)', () => {
  it('renders a named nav of links and marks only the current one', () => {
    render(inZone(<TabNav label="Sections" items={ITEMS} current="members" />));
    const nav = screen.getByRole('navigation', { name: 'Sections' });
    expect(nav).toHaveClass('border-input', 'flex', 'flex-wrap', 'gap-4', 'border-b', 'text-sm');
    const members = screen.getByRole('link', { name: 'Members' });
    expect(members).toHaveAttribute('aria-current', 'page');
    expect(members).toHaveClass('border-foreground', 'border-b-2', 'pb-2', 'font-medium');
    const overview = screen.getByRole('link', { name: 'Overview' });
    expect(overview).not.toHaveAttribute('aria-current');
    expect(overview).toHaveClass('text-muted-foreground', 'pb-2', 'hover:underline');
    expect(screen.getByRole('link', { name: 'Roles' })).not.toHaveAttribute('aria-current');
  });

  it('each link has its href, and a same-zone link does not prefetch', () => {
    render(inZone(<TabNav label="Sections" items={ITEMS} current="members" />));
    // The next/link double shows a same-zone path without the zone base path.
    expect(screen.getByRole('link', { name: 'Overview' })).toHaveAttribute('href', '/orgs/x');
    expect(screen.getByRole('link', { name: 'Members' })).toHaveAttribute('href', '/orgs/x/members');
    expect(screen.getByRole('link', { name: 'Members' })).toHaveAttribute('data-prefetch', 'false');
    expect(screen.getByRole('link', { name: 'Roles' })).toHaveAttribute('href', '/gateway/orgs/x/roles');
  });

  it('renders an href with a query unchanged', () => {
    const href = '/agents/orgs/x/inboxes/y?tab=runs';
    render(inZone(<TabNav label="Sections" items={[{ id: 'runs', label: 'Runs', href }]} current="runs" />, { zones: { iam: '/iam', agents: '/agents' } }));
    expect(screen.getByRole('link', { name: 'Runs' })).toHaveAttribute('href', href);
  });

  it('marks no link when current matches no item', () => {
    render(inZone(<TabNav label="Sections" items={ITEMS} current="missing" />));
    const links = screen.getAllByRole('link');
    expect(links).toHaveLength(3);
    for (const link of links) expect(link).not.toHaveAttribute('aria-current');
  });

  it('renders nothing without items', () => {
    const { container } = render(inZone(<TabNav label="Sections" items={[]} current="members" />));
    expect(container).toBeEmptyDOMElement();
  });

  it('renders nothing when no item has a configured zone', () => {
    const items: readonly TabNavItem[] = [
      { id: 'a', label: 'A', href: '/nowhere/a' },
      { id: 'b', label: 'B', href: '/elsewhere/b' },
    ];
    const { container } = render(inZone(<TabNav label="Sections" items={items} current="a" data-testid="tabs" />));
    expect(container).toBeEmptyDOMElement();
  });

  it('keeps aria-current and the test id on a cross-zone tab, which is a plain link', () => {
    const items: readonly TabNavItem[] = [{ id: 'roles', label: 'Roles', href: '/gateway/orgs/x/roles', 'data-testid': 'tab-roles' }];
    render(inZone(<TabNav label="Sections" items={items} current="roles" />));
    const link = screen.getByRole('link', { name: 'Roles' });
    // The next/link double sets data-prefetch, so its absence shows a plain <a>.
    expect(link).not.toHaveAttribute('data-prefetch');
    expect(link).toHaveAttribute('aria-current', 'page');
    expect(link).toHaveAttribute('data-testid', 'tab-roles');
  });

  it('puts an item test id on its link and the component test id on the nav', () => {
    render(inZone(<TabNav label="Sections" items={ITEMS} current="members" data-testid="tabs" />));
    expect(screen.getByTestId('tab-members')).toBe(screen.getByRole('link', { name: 'Members' }));
    expect(screen.getByTestId('tabs')).toBe(screen.getByRole('navigation', { name: 'Sections' }));
  });

  it('has no axe violations', async () => {
    render(inZone(<TabNav label="Sections" items={ITEMS} current="members" />));
    await expectNoAxeViolations();
  });
});
