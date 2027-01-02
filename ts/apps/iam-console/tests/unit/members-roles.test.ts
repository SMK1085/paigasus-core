// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { LEVEL_ROLE_KEYS, MEMBERS_COPY, consoleRuleMessage, consoleRuleOf, roleLabel, userStatusLabel } from '../../app/(console)/orgs/_members/roles';

function errorWith(metadata: Record<string, string>): PaigasusError {
  return {
    presentation: 'invalid-input',
    domain: null,
    reason: null,
    rawReason: null,
    rawDomain: null,
    message: 'x',
    correlationId: null,
    requestId: null,
    retryable: false,
    metadata,
    transport: { kind: 'http', status: 400 },
  };
}

describe('roles', () => {
  it('labels every starter role and returns an unknown key as it is', () => {
    const table: Record<string, string> = {
      platform_admin: 'Platform admin',
      org_admin: 'Org admin',
      org_member: 'Org member',
      team_admin: 'Team admin',
      team_member: 'Team member',
      project_admin: 'Project admin',
      project_member: 'Project member',
      gateway_user: 'Gateway user',
      agent_admin: 'Agent admin',
      agent_host: 'Agent host',
      mcp_user: 'MCP user',
      model_credential_resealer: 'Model credential resealer',
      agent_credential_resealer: 'Agent credential resealer',
      usage_export_resealer: 'Usage export resealer',
      tool_policy_reader: 'Tool policy reader',
      agent_event_writer: 'Agent event writer',
    };
    for (const [key, label] of Object.entries(table)) expect(roleLabel(key)).toBe(label);
    expect(roleLabel('custom_role')).toBe('custom_role');
    expect(roleLabel('constructor')).toBe('constructor');
  });

  it('labels the user status', () => {
    expect(userStatusLabel('active')).toBeNull();
    expect(userStatusLabel('disabled')).toBe('Disabled');
    expect(userStatusLabel('locked')).toBe('locked');
  });

  it('the level keys are the six admin and member keys', () => {
    expect(LEVEL_ROLE_KEYS).toEqual({
      organization: { admin: 'org_admin', member: 'org_member' },
      team: { admin: 'team_admin', member: 'team_member' },
      project: { admin: 'project_admin', member: 'project_member' },
    });
  });

  it('consoleRuleMessage gives the copy of each console rule and nothing else', () => {
    expect(consoleRuleMessage(errorWith({ consoleRule: 'role-not-given' }))).toBe(MEMBERS_COPY.roleNotGiven);
    expect(consoleRuleMessage(errorWith({ consoleRule: 'member-exists-role-not-given' }))).toBe(MEMBERS_COPY.alreadyMemberRoleNotGiven);
    expect(consoleRuleMessage(errorWith({ consoleRule: 'too-many-grants' }))).toBe(MEMBERS_COPY.tooManyGrants);
    expect(consoleRuleMessage(errorWith({ consoleRule: 'caller-unknown' }))).toBe(MEMBERS_COPY.callerUnknown);
    expect(consoleRuleMessage({ ...errorWith({ consoleRule: 'last-admin' }), message: 'Only admin.' })).toBe('Only admin.');
    expect(consoleRuleMessage(errorWith({ consoleRule: 'invite-forbidden' }))).toBeUndefined();
    expect(consoleRuleMessage(errorWith({}))).toBeUndefined();
  });

  it('consoleRuleOf reads metadata.consoleRule and ignores other values', () => {
    expect(consoleRuleOf(errorWith({ consoleRule: 'last-admin' }))).toBe('last-admin');
    expect(consoleRuleOf(errorWith({ consoleRule: 'role-not-given' }))).toBe('role-not-given');
    expect(consoleRuleOf(errorWith({ consoleRule: 'too-many-grants' }))).toBe('too-many-grants');
    expect(consoleRuleOf(errorWith({ consoleRule: 'member-exists-role-not-given' }))).toBe('member-exists-role-not-given');
    expect(consoleRuleOf(errorWith({ consoleRule: 'other' }))).toBeNull();
    expect(consoleRuleOf(errorWith({}))).toBeNull();
  });

  it('the copy is exact', () => {
    expect(MEMBERS_COPY.lastAdmin('team')).toBe('This is the only admin of this team. Make another member admin first.');
    expect(MEMBERS_COPY.ownRow('project')).toBe('You will lose your access to this project.');
    expect(MEMBERS_COPY.removeConfirm('Ann', 'Acme', 'organization')).toBe(
      'Remove Ann from Acme? This removes the membership and the roles at this organization. Roles on teams or projects below stay.',
    );
    expect(MEMBERS_COPY.noRole).toBe('No role');
    expect(MEMBERS_COPY.truncated).toBe('This list shows the first 1000 members.');
    expect(MEMBERS_COPY.namesUnavailable).toBe('Names are not available. The list shows principal PRNs.');
  });
});
