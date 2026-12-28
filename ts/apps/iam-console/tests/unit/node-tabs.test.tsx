// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The tabs of a node page (SMA-1097). A server component, rendered here as a plain function.
import type { ReactNode } from 'react';
import { cleanup, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { NodeLevel } from '../../app/(console)/orgs/_members/roles';
import { NodeTabs, nodeTabItems, type NodeAccess, type NodeTabId } from '../../app/(console)/orgs/node-tabs';

vi.mock('server-only', () => ({}));
vi.mock('next/link', () => ({
  default: ({ href, children, className, 'aria-current': current }: { href: string; children?: ReactNode; className?: string; 'aria-current'?: 'page' }) => (
    <a href={href} className={className} aria-current={current}>
      {children}
    </a>
  ),
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs' }));

afterEach(() => {
  cleanup();
});

const ALL: NodeAccess = { settings: true, members: true, childList: { tab: true, list: true }, tools: true };
const NONE: NodeAccess = { settings: false, members: false, childList: { tab: false, list: false }, tools: false };
const pairs = (level: NodeLevel, access: NodeAccess) => nodeTabItems(level, '/iam/x', access).map((t) => [t.id, t.label, t.href]);

function view(level: NodeLevel, base: string, access: NodeAccess, current: NodeTabId): void {
  render(
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      <NodeTabs level={level} base={base} access={access} current={current} />
    </ZoneProvider>,
  );
}

describe('nodeTabItems', () => {
  it.each<[NodeLevel, string[][]]>([
    [
      'organization',
      [
        ['overview', 'Overview', '/iam/x'],
        ['members', 'Members', '/iam/x/members'],
        ['teams', 'Teams', '/iam/x/teams'],
        ['settings', 'Settings', '/iam/x/general'],
      ],
    ],
    [
      'team',
      [
        ['overview', 'Overview', '/iam/x'],
        ['members', 'Members', '/iam/x/members'],
        ['projects', 'Projects', '/iam/x/projects'],
        ['tools', 'Tools', '/iam/x/tools'],
        ['settings', 'Settings', '/iam/x/general'],
      ],
    ],
    [
      'project',
      [
        ['overview', 'Overview', '/iam/x'],
        ['members', 'Members', '/iam/x/members'],
        ['tools', 'Tools', '/iam/x/tools'],
        ['settings', 'Settings', '/iam/x/general'],
      ],
    ],
  ])('gives the tabs of a %s in order', (level, expected) => {
    expect(pairs(level, ALL)).toEqual(expected);
  });

  it.each<NodeLevel>(['organization', 'team', 'project'])('keeps only Overview for a %s with no permission', (level) => {
    expect(pairs(level, NONE)).toEqual([['overview', 'Overview', '/iam/x']]);
  });

  it('shows the child tab when the user can create but not list', () => {
    expect(pairs('team', { ...NONE, childList: { tab: true, list: false } }).map(([id]) => id)).toEqual(['overview', 'projects']);
  });
});

describe('NodeTabs', () => {
  it('names the nav and marks the current tab', () => {
    view('team', '/iam/orgs/o1/teams/t1', ALL, 'members');

    const nav = screen.getByRole('navigation', { name: 'Team sections' });
    const current = within(nav)
      .getAllByRole('link')
      .filter((link) => link.getAttribute('aria-current') === 'page');
    expect(current.map((link) => link.textContent)).toEqual(['Members']);
  });

  it('marks no tab when the current tab is hidden', () => {
    view('project', '/iam/orgs/o1/teams/t1/projects/p1', NONE, 'members');

    const links = within(screen.getByRole('navigation', { name: 'Project sections' })).getAllByRole('link');
    expect(links).toHaveLength(1);
    expect(links[0]?.getAttribute('aria-current')).toBeNull();
  });
});
