// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The stat cards of a node overview (SMA-1097). A server component, rendered here as a plain function.
import type { ReactNode } from 'react';
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import type { NodeLevel } from '../../app/(console)/orgs/_members/roles';
import { NodeStats } from '../../app/(console)/orgs/node-stats';
import { NO_ACCESS, countStat, failedStat, type NodeStatsData } from '../../app/(console)/orgs/stat';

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

const BASE = '/iam/orgs/o1';
const BOTH: NodeStatsData = { members: countStat('12'), childList: countStat('50+') };

function view(stats: NodeStatsData, level: NodeLevel = 'organization'): void {
  render(
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      <NodeStats level={level} base={BASE} stats={stats} />
    </ZoneProvider>,
  );
}

const hrefs = () => screen.getAllByRole('link').map((link) => link.getAttribute('href'));

describe('NodeStats', () => {
  it('renders one link card for the members and one for the teams', () => {
    view(BOTH);
    expect(hrefs()).toEqual([`${BASE}/members`, `${BASE}/teams`]);
    expect(screen.getByRole('link', { name: /Members.*12/ }).getAttribute('href')).toBe(`${BASE}/members`);
    expect(screen.getByRole('link', { name: /Teams.*50\+/ }).getAttribute('href')).toBe(`${BASE}/teams`);
  });

  it('says No access on the team card, with no number', () => {
    view({ members: countStat('12'), childList: NO_ACCESS });
    expect(screen.getByTestId('stat-teams').textContent).toContain('No access');
    expect(screen.getByTestId('stat-teams').textContent).not.toMatch(/\d/);
  });

  it('shows the note of a failed count', () => {
    view({ members: { value: null, note: 'Not available' }, childList: null });
    expect(screen.getByTestId('stat-members').textContent).toContain('Not available');
  });

  it('renders no card for a tab that is not shown', () => {
    view({ members: null, childList: countStat('1') });
    expect(screen.queryByTestId('stat-members')).toBeNull();
    expect(screen.getByTestId('stat-teams')).toBeTruthy();
  });

  it('links a team to its projects', () => {
    view(BOTH, 'team');
    expect(hrefs()).toEqual([`${BASE}/members`, `${BASE}/projects`]);
    expect(screen.getByTestId('stat-projects').textContent).toContain('Projects');
  });

  it('renders only the Members card for a project', () => {
    view({ members: countStat('2'), childList: null }, 'project');
    expect(hrefs()).toEqual([`${BASE}/members`]);
    expect(screen.queryByTestId('stat-teams')).toBeNull();
    expect(screen.queryByTestId('stat-projects')).toBeNull();
  });

  it('says that there is nothing to show when there is no card', () => {
    view({ members: null, childList: null });
    expect(screen.getByText('Nothing to show here')).toBeTruthy();
    expect(screen.getByText('You have no access to the lists of this item.')).toBeTruthy();
    expect(screen.queryByRole('link')).toBeNull();
  });
});

describe('failedStat', () => {
  it.each<[PaigasusError['presentation'], string]>([
    ['forbidden', 'No access'],
    ['degraded', 'Not available'],
    ['generic', 'Not available'],
  ])('notes a %s error as %s', (presentation, note) => {
    expect(failedStat({ presentation } as PaigasusError)).toEqual({ value: null, note });
  });
});
