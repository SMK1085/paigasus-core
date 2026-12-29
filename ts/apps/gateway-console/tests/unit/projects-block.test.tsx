// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The Projects section of the organization page: a team name is a link to the team page (SMA-1019
// spec § 5.1). A team with no id is a label.
import type { ReactNode } from 'react';
import { cleanup, render, screen } from '@testing-library/react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { projectsBlock } from '../../app/(console)/orgs/[org]/projects-block';

vi.mock('next/link', () => ({
  default: ({ href, prefetch, children }: { href: string; prefetch?: boolean; children?: ReactNode }) => (
    <a href={href} data-prefetch={String(prefetch)}>
      {children}
    </a>
  ),
}));

const ORG = '0190a100-0000-7000-8000-00000000000a';
const TEAM = '0190a1b2-0000-7000-8000-0000000000a1';
const PROJECT = '0190a1c3-0000-7000-8000-0000000000a1';

afterEach(() => {
  cleanup();
});

describe('projectsBlock', () => {
  it('is a card that "Projects" names', async () => {
    render(await projectsBlock({ orgId: ORG, projects: { kind: 'ok', moreTeams: false, teams: [] } }));
    const region = screen.getByRole('region', { name: 'Projects' });
    expect(region.getAttribute('data-testid')).toBe('projects');
    expect(region.getAttribute('data-slot')).toBe('card');
  });

  it('puts the empty state one level below the card title', async () => {
    render(await projectsBlock({ orgId: ORG, projects: { kind: 'ok', moreTeams: false, teams: [] } }));
    expect(screen.getByRole('heading', { level: 3, name: 'No teams yet' })).toBeDefined();
  });

  it('links a team name to the team page, and a project to the project page', async () => {
    const section = await projectsBlock({
      orgId: ORG,
      projects: {
        kind: 'ok',
        moreTeams: false,
        teams: [
          { teamId: TEAM, name: 'Platform Team', moreProjects: false, projects: [{ projectId: PROJECT, name: 'Inference Gateway', slug: 'gw' }] },
          { teamId: null, name: 'Odd Team', moreProjects: false, projects: [] },
        ],
      },
    });
    const html = renderToStaticMarkup(
      <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
        {section}
      </ZoneProvider>,
    );
    expect(html).toContain(`<a href="/orgs/${ORG}/teams/${TEAM}" data-prefetch="false">Platform Team</a>`);
    expect(html).toContain(`<a href="/orgs/${ORG}/projects/${PROJECT}" data-prefetch="false">Inference Gateway</a>`);
    expect(html).toMatch(/<h3[^>]*>Odd Team<\/h3>/);
  });
});
