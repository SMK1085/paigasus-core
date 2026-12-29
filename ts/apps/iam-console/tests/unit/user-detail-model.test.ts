// SPDX-License-Identifier: Apache-2.0
//
// The role groups and the node names of /iam/users/[user] (SMA-1118). Every scope comes from the PRN.
import { agentPrn, ROOT_PRN } from '@paigasus/console-core';
import { describe, expect, it } from 'vitest';
import { groupRoles, nodeCells } from '../../app/(console)/users/[user]/model';
import { IDS } from '../integration/support';

const AGENT_ID = '77c10000-0000-7000-8000-0000000000a9';
const orgPrn = (id: string): string => `prn:pgs:iam:::organization/${id}`;
const teamPrn = `prn:pgs:iam::${IDS.orgA}:team/${IDS.teamA1}`;
const projectPrn = `prn:pgs:iam::${IDS.orgA}:project/${IDS.projectA1}`;

describe('groupRoles', () => {
  it('groups by organization, with Platform first and an unreadable scope last', () => {
    const groups = groupRoles(
      [
        { id: '1', roleKey: 'agent_user', scopePrn: agentPrn(IDS.orgA, AGENT_ID) },
        { id: '2', roleKey: 'project_admin', scopePrn: projectPrn },
        { id: '3', roleKey: 'team_admin', scopePrn: teamPrn },
        { id: '4', roleKey: 'org_admin', scopePrn: orgPrn(IDS.orgA) },
        { id: '5', roleKey: 'org_member', scopePrn: orgPrn(IDS.orgB) },
        { id: '6', roleKey: 'platform_admin', scopePrn: ROOT_PRN },
        { id: '7', roleKey: 'zz_new', scopePrn: 'not-a-prn' },
      ],
      new Map([[IDS.orgA, 'Acme']]),
    );
    expect(groups.map((group) => [group.title, group.lines.map((line) => [line.id, line.node, line.link?.href ?? null])])).toEqual([
      ['Platform', [['6', '', null]]],
      [
        'Acme',
        [
          ['4', 'Organization', `/iam/orgs/${IDS.orgA}/members`],
          ['3', 'Team 0190a1b2…', `/iam/orgs/${IDS.orgA}/teams/${IDS.teamA1}/members`],
          ['2', 'Project 0190a1c3…', `/iam/orgs/${IDS.orgA}`],
          ['1', `Agent ${AGENT_ID.slice(0, 8)}…`, null],
        ],
      ],
      ['Organization 0190a100…', [['5', 'Organization', `/iam/orgs/${IDS.orgB}/members`]]],
      ['Other', [['7', 'not-a-prn', null]]],
    ]);
  });

  it('gives each line the role label, the full PRN and the link label', () => {
    const [group] = groupRoles(
      [
        { id: '1', roleKey: 'project_admin', scopePrn: projectPrn },
        { id: '2', roleKey: 'team_member', scopePrn: teamPrn },
      ],
      new Map(),
    );
    expect(group?.lines.map((line) => [line.role, line.nodePrn, line.link?.label])).toEqual([
      ['Team member', teamPrn, 'Members'],
      ['Project admin', projectPrn, 'Organization'],
    ]);
  });

  it('orders the roles of one node by the label', () => {
    const [group] = groupRoles(
      [
        { id: '1', roleKey: 'org_member', scopePrn: orgPrn(IDS.orgA) },
        { id: '2', roleKey: 'gateway_user', scopePrn: orgPrn(IDS.orgA) },
      ],
      new Map(),
    );
    expect(group?.lines.map((line) => line.role)).toEqual(['Gateway user', 'Org member']);
  });

  it('orders the organizations by their titles', () => {
    const groups = groupRoles(
      [
        { id: '1', roleKey: 'org_admin', scopePrn: orgPrn(IDS.orgA) },
        { id: '2', roleKey: 'org_admin', scopePrn: orgPrn(IDS.orgB) },
      ],
      new Map([
        [IDS.orgA, 'Zeta'],
        [IDS.orgB, 'Acme'],
      ]),
    );
    expect(groups.map((group) => group.title)).toEqual(['Acme', 'Zeta']);
  });

  it('gives no group for no grant', () => {
    expect(groupRoles([], new Map())).toEqual([]);
  });
});

describe('nodeCells', () => {
  it('names the node of a membership', () => {
    expect(nodeCells(teamPrn, new Map([[IDS.orgA, 'Acme']]))).toEqual({ organization: 'Acme', node: 'Team 0190a1b2…' });
    expect(nodeCells(orgPrn(IDS.orgB), new Map())).toEqual({ organization: 'Organization 0190a100…', node: 'Organization' });
  });

  it('shows a PRN that it cannot read as it is', () => {
    expect(nodeCells('not-a-prn', new Map())).toEqual({ organization: '—', node: 'not-a-prn' });
  });
});
