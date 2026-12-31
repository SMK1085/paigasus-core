// SPDX-License-Identifier: Apache-2.0
//
// The rows of the roles list from the policies of IAM (SMA-1117).
import { describe, expect, it } from 'vitest';
import type { PolicyDoc } from '../../app/(console)/_access/load';
import { actionsText, toRoles, toRoleTableRow } from '../../app/(console)/roles/model';

const doc = (id: string, over: Partial<PolicyDoc> = {}): PolicyDoc => ({ id, kind: 'template', source: 'x', description: `About ${id}`, system: true, ...over });

describe('toRoles', () => {
  it('takes the system templates only, in the order of the catalog', () => {
    const roles = toRoles([doc('zz_new'), doc('org_member'), doc('org_admin'), doc('forbid-archived-writes', { kind: 'static' }), doc('custom-t', { system: false })]);
    expect(roles.map((role) => [role.key, role.label, role.scope])).toEqual([
      ['org_admin', 'Org admin', 'Organization'],
      ['org_member', 'Org member', 'Organization'],
      ['zz_new', 'zz_new', 'Unknown'],
    ]);
    expect(roles.map((role) => actionsText(role.actions))).toEqual(['Unknown', 'Unknown', 'Unknown']);
  });

  it('orders two unknown roles by key, after the known ones', () => {
    expect(toRoles([doc('zz_b'), doc('zz_a'), doc('agent_user')]).map((role) => role.key)).toEqual(['agent_user', 'zz_a', 'zz_b']);
  });

  it('gives the number of actions, or All', () => {
    expect(actionsText({ kind: 'all' })).toBe('All');
    expect(actionsText({ kind: 'list', actions: ['GetTeam', 'RenameTeam'] })).toBe('2');
    expect(actionsText(null)).toBe('Unknown');
  });
});

describe('toRoleTableRow', () => {
  const view = { key: 'org_admin', label: 'Org admin', scope: 'Organization', description: 'About', source: 'permit(' };
  const row = { key: 'org_admin', label: 'Org admin', scope: 'Organization', description: 'About' };

  it('gives the text and the rank of the actions, and no policy text', () => {
    expect(toRoleTableRow({ ...view, actions: null })).toEqual({ ...row, actionsText: 'Unknown', actionsRank: null });
    expect(toRoleTableRow({ ...view, actions: { kind: 'all' } })).toEqual({ ...row, actionsText: 'All', actionsRank: Number.MAX_SAFE_INTEGER });
    expect(toRoleTableRow({ ...view, actions: { kind: 'list', actions: ['GetTeam', 'RenameTeam'] } })).toEqual({ ...row, actionsText: '2', actionsRank: 2 });
  });
});
