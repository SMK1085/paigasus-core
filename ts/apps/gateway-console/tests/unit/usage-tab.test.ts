// SPDX-License-Identifier: Apache-2.0
//
// Which caller gets the tab "Usage" of a team and of a project (SMA-1159). IAM gives ReadUsage to
// platform_admin, org_admin, team_admin and project_admin. The gateway still decides each read.
import { describe, expect, it } from 'vitest';
import { organizationPrn, projectPrn, teamPrn, type IamResult, type MyScopes } from '@paigasus/console-core';
import { sessionExpired } from '@paigasus/console-core';
import { mayReadNodeUsage } from '../../lib/usage-tab';

const ORG = '0190a1e5-0000-7000-8000-00000000000a';
const OTHER_ORG = '0190a1e5-0000-7000-8000-00000000000b';
const TEAM = '0190a1b2-0000-7000-8000-00000000000c';
const OTHER_TEAM = '0190a1b2-0000-7000-8000-00000000000d';
const PROJECT = '0190a1c3-0000-7000-8000-00000000000e';
const ROOT = 'prn:pgs:iam:::root/platform';

const TEAM_NODE = { kind: 'team', orgId: ORG, teamId: TEAM } as const;
const PROJECT_NODE = { kind: 'project', orgId: ORG, projectId: PROJECT } as const;

const scopes = (grants: readonly (readonly [string, string])[], grantsListed = true, grantsComplete = grantsListed): IamResult<MyScopes> => ({
  ok: true,
  value: { entries: [], hiddenCount: 0, grantsListed, grantsComplete, grants: grants.map(([roleKey, scopePrn]) => ({ roleKey, scopePrn })) },
});

describe('mayReadNodeUsage', () => {
  it.each([
    ['platform_admin', ROOT],
    ['org_admin', organizationPrn(ORG)],
    ['team_admin', teamPrn(ORG, TEAM)],
  ])('%s has the tab of the team', (role, prn) => {
    expect(mayReadNodeUsage(scopes([[role, prn]]), TEAM_NODE, null)).toBe(true);
  });

  it.each([
    ['org_admin', organizationPrn(ORG)],
    ['team_admin', teamPrn(ORG, TEAM)],
    ['project_admin', projectPrn(ORG, PROJECT)],
  ])('%s has the tab of the project of its team', (role, prn) => {
    expect(mayReadNodeUsage(scopes([[role, prn]]), PROJECT_NODE, TEAM)).toBe(true);
  });

  it.each([
    ['org_member', organizationPrn(ORG)],
    ['team_member', teamPrn(ORG, TEAM)],
    ['gateway_user', organizationPrn(ORG)],
    ['org_admin', organizationPrn(OTHER_ORG)],
    ['team_admin', teamPrn(ORG, OTHER_TEAM)],
    ['project_admin', projectPrn(ORG, PROJECT)],
  ])('%s on %s has no tab of the team', (role, prn) => {
    expect(mayReadNodeUsage(scopes([[role, prn]]), TEAM_NODE, null)).toBe(false);
  });

  it('a project with no known team does not count a team grant', () => {
    expect(mayReadNodeUsage(scopes([['team_admin', teamPrn(ORG, TEAM)]]), PROJECT_NODE, null)).toBe(false);
  });

  it('a person with no grant has no tab', () => {
    expect(mayReadNodeUsage(scopes([]), TEAM_NODE, null)).toBe(false);
  });

  it('shows the tab when the list of grants is cut: the administrator grant can be in the part that is not there', () => {
    expect(mayReadNodeUsage(scopes([['org_member', organizationPrn(ORG)]], true, false), TEAM_NODE, null)).toBe(true);
    expect(mayReadNodeUsage(scopes([], true, false), PROJECT_NODE, TEAM)).toBe(true);
  });

  it('shows the tab when the console cannot know the grants: the gateway then decides', () => {
    expect(mayReadNodeUsage(scopes([], false), TEAM_NODE, null)).toBe(true);
    expect(mayReadNodeUsage({ ok: false, error: sessionExpired() }, TEAM_NODE, null)).toBe(true);
  });
});
