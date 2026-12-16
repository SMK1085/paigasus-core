// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The status badge of a "Your organizations" card (SMA-941). An archived node stays listed and
// linked, because the link is the way to its Restore control.
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { ScopeEntry, ScopeLifecycle } from '@paigasus/console-core';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { groupByOrganization, OrganizationCard } from '../../app/(console)/orgs/organization-card';

const ORG = '0190a100-0000-7000-8000-00000000000a';
const TEAM = '0190a1b2-0000-7000-8000-0000000000a1';
const ACTIVE: ScopeLifecycle = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };
const ARCHIVED: ScopeLifecycle = { status: NodeStatus.ARCHIVED, effectiveStatus: NodeStatus.ARCHIVED };
const ARCHIVED_PARENT: ScopeLifecycle = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ARCHIVED };

function organization(lifecycle: ScopeLifecycle | null): ScopeEntry {
  return { kind: 'organization', prn: `prn:pgs:iam:::organization/${ORG}`, orgId: ORG, label: 'Acme', lifecycle, denied: false };
}

function team(lifecycle: ScopeLifecycle | null): ScopeEntry {
  return { kind: 'team', prn: `prn:pgs:iam::${ORG}:team/${TEAM}`, orgId: ORG, teamId: TEAM, label: 'Platform', lifecycle, denied: false };
}

function render(...entries: ScopeEntry[]): HTMLElement {
  const [group] = groupByOrganization(entries);
  if (group === undefined) throw new Error('no group');
  const host = document.createElement('div');
  host.innerHTML = renderToStaticMarkup(
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      <OrganizationCard group={group} />
    </ZoneProvider>,
  );
  return host;
}

const badges = (host: HTMLElement): (string | null)[] => [...host.querySelectorAll('[data-testid="node-status"]')].map((badge) => badge.textContent);

describe('OrganizationCard', () => {
  it('shows no badge for an active organization', () => {
    expect(badges(render(organization(ACTIVE)))).toEqual([]);
  });

  it('marks an archived organization, and keeps its link', () => {
    const host = render(organization(ARCHIVED));
    expect(badges(host)).toEqual(['Archived']);
    expect(host.querySelector('a')?.textContent).toBe('Acme');
  });

  it('marks a team under an archived organization', () => {
    expect(badges(render(organization(ARCHIVED), team(ARCHIVED_PARENT)))).toEqual(['Archived', 'Archived (parent)']);
  });

  it('shows no badge when the organization could not be read', () => {
    expect(badges(render(organization(null)))).toEqual([]);
  });
});
