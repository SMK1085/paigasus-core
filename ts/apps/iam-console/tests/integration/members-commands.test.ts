// SPDX-License-Identifier: Apache-2.0
//
// The three member commands (SMA-931 spec § 7.4-7.6a): add, change role, remove. The fake IAM scripts
// the grants. `iam.calls` gives the order of the IAM writes, so a test can prove "grant first, then
// revoke" and "revoke every grant, then detach".
import { Code } from '@connectrpc/connect';
import { ErrorReason } from '@paigasus/sdk/errors/types';
import { callIam, organizationPrn, projectPrn, teamPrn } from '@paigasus/console-core';
import { denial, startFakeIam, type FakeIam, type FakeIamHandlers } from '@paigasus/console-core/testing';
import { disposeTransports } from '@paigasus/sdk/iam';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import {
  addMember,
  addMemberForm,
  cancelInvite,
  cancelInviteForm,
  changeRole,
  changeRoleForm,
  inviteMember,
  inviteMemberForm,
  renewLink,
  renewLinkForm,
  lastAdminError,
  removeMember,
  removeMemberForm,
} from '../../app/(console)/orgs/_members/commands';
import { MEMBERS_COPY, consoleRuleOf } from '../../app/(console)/orgs/_members/roles';
import { IDS, callsSince, clientsFor } from './support';

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

const ORG = organizationPrn(IDS.orgA);
const TEAM = teamPrn(IDS.orgA, IDS.teamA1);
const PROJECT = projectPrn(IDS.orgA, IDS.projectA1);
const TARGET = IDS.principalPrn;
const OTHER = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e1';
const SERVICE_ACCOUNT = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-9000-0000000000e2';

type Grant = { readonly id: string; readonly principalPrn: string; readonly scopePrn: string; readonly roleKey: string };

const grant = (principalPrn: string, roleKey: string, scopePrn: string = TEAM): Grant => ({ id: `g-${principalPrn.slice(-3)}-${roleKey}`, principalPrn, scopePrn, roleKey });

type Overrides = {
  readonly grants?: readonly Grant[];
  readonly handlers?: FakeIamHandlers;
  /** An old IAM ignores the filters of ListRoleGrants and answers every grant. */
  readonly ignoreFilters?: boolean;
};

/** A fake IAM that answers ListRoleGrants by its filters (principal, scope, role), as IAM does. */
function world({ grants = [], handlers = {}, ignoreFilters = false }: Overrides = {}): void {
  iam.setHandlers({
    'tenancy.attachMembership': (req: { principalPrn: string; nodePrn: string }) => ({ membership: { id: IDS.membership, principalPrn: req.principalPrn, nodePrn: req.nodePrn } }),
    'tenancy.detachMembership': () => ({}),
    'authz.grantRole': (req: { principalPrn: string; roleKey: string; scopePrn: string }) => ({ grant: { id: 'new-grant', ...req } }),
    'authz.revokeRole': () => ({}),
    'authz.listRoleGrants': (req: { principalPrn?: string; scopePrn?: string; roleKey?: string }) => ({
      grants: grants.filter(
        (g) =>
          ignoreFilters ||
          ((req.principalPrn === undefined || req.principalPrn === '' || g.principalPrn === req.principalPrn) &&
            (req.scopePrn === undefined || req.scopePrn === '' || g.scopePrn === req.scopePrn) &&
            (req.roleKey === undefined || req.roleKey === '' || g.roleKey === req.roleKey)),
      ),
    }),
    ...handlers,
  });
}

function deps() {
  const clients = clientsFor(iam);
  // A removal needs a known caller; OTHER is neither the target nor an admin of it.
  return { tenancy: clients.tenancy, authz: clients.authz, invitations: clients.invitations, callerPrn: OTHER as string | null };
}

/** The methods the fake saw from now on, in order, writes only. */
function writesSince(): () => string[] {
  const start = iam.calls.length;
  return () =>
    iam.calls
      .slice(start)
      .map((call) => call.method)
      .filter((method) => /grantRole|revokeRole|attachMembership|detachMembership/.test(method));
}

const bodies = (calls: ReturnType<ReturnType<typeof callsSince>>): unknown[] => calls.map((call) => call.request);

describe('addMember', () => {
  it('add_member_attaches_then_grants_the_member_key_of_the_level', async () => {
    world();
    const writes = writesSince();
    const calls = callsSince(iam);

    expect(await addMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, role: 'member' })).toEqual({ ok: true });

    expect(writes()).toEqual(['tenancy.attachMembership', 'authz.grantRole']);
    expect(bodies(calls('tenancy.attachMembership'))).toEqual([expect.objectContaining({ principalPrn: TARGET, nodePrn: TEAM })]);
    expect(bodies(calls('authz.grantRole'))).toEqual([expect.objectContaining({ principalPrn: TARGET, roleKey: 'team_member', scopePrn: TEAM })]);
  });

  it('add_member_with_admin_grants_the_admin_key', async () => {
    world();
    const calls = callsSince(iam);

    expect(await addMember(deps(), { principalPrn: TARGET, nodePrn: PROJECT, role: 'admin' })).toEqual({ ok: true });

    expect(bodies(calls('authz.grantRole'))).toEqual([expect.objectContaining({ roleKey: 'project_admin', scopePrn: PROJECT })]);
  });

  it('add_member_with_no_role_only_attaches', async () => {
    world();
    const writes = writesSince();

    expect(await addMember(deps(), { principalPrn: TARGET, nodePrn: ORG, role: null })).toEqual({ ok: true });

    expect(writes()).toEqual(['tenancy.attachMembership']);
  });

  it('add_member_goes_on_when_the_membership_exists', async () => {
    world({
      handlers: {
        'tenancy.attachMembership': () => {
          throw denial({ code: Code.AlreadyExists, reason: 'duplicate-membership' });
        },
      },
    });
    const calls = callsSince(iam);

    expect(await addMember(deps(), { principalPrn: TARGET, nodePrn: ORG, role: 'admin' })).toEqual({ ok: true });

    expect(bodies(calls('authz.grantRole'))).toEqual([expect.objectContaining({ roleKey: 'org_admin', scopePrn: ORG })]);
  });

  it('add_member_reports_role_not_given_with_the_correlation_id', async () => {
    world({
      handlers: {
        'authz.grantRole': () => {
          throw denial({ correlationId: 'corr-grant' });
        },
      },
    });

    const result = await addMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, role: 'member' });

    if (result.ok) throw new Error('expected a failure');
    expect(consoleRuleOf(result.error)).toBe('role-not-given');
    expect(result.error.correlationId).toBe('corr-grant');
    expect(result.error.presentation).toBe('forbidden');
  });

  it('add_member_marks_a_failed_grant_after_an_existing_membership_with_its_own_rule', async () => {
    world({
      handlers: {
        'tenancy.attachMembership': () => {
          throw denial({ code: Code.AlreadyExists, reason: 'duplicate-membership' });
        },
        'authz.grantRole': () => {
          throw denial({ correlationId: 'corr-grant' });
        },
      },
    });

    const result = await addMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, role: 'member' });

    if (result.ok) throw new Error('expected a failure');
    expect(consoleRuleOf(result.error)).toBe('member-exists-role-not-given');
    expect(result.error.correlationId).toBe('corr-grant');
  });

  it('add_member_stops_at_missing_org_membership', async () => {
    world({
      handlers: {
        'tenancy.attachMembership': () => {
          throw denial({ code: Code.FailedPrecondition, reason: 'missing-org-membership' });
        },
      },
    });
    const calls = callsSince(iam);

    const result = await addMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, role: 'member' });

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.rawReason).toBe('missing-org-membership');
    expect(consoleRuleOf(result.error)).toBeNull();
    expect(calls('authz.grantRole')).toHaveLength(0);
  });

  it('add_member_form_refuses_a_raw_role_key', () => {
    const base = { principalPrn: TARGET, nodePrn: TEAM };
    expect(addMemberForm.safeParse({ ...base, role: 'agent_host' }).success).toBe(false);
    expect(addMemberForm.safeParse({ ...base, role: 'team_admin' }).success).toBe(false);
    expect(addMemberForm.safeParse({ ...base, role: 'admin' }).success).toBe(true);
    expect(addMemberForm.safeParse({ ...base, role: null }).success).toBe(true);
  });
});

describe('changeRole', () => {
  it('change_role_grants_first_then_revokes_the_other_level_key_only', async () => {
    const held = [grant(TARGET, 'team_admin'), grant(TARGET, 'agent_admin'), grant(OTHER, 'team_admin')];
    world({ grants: held });
    const writes = writesSince();
    const calls = callsSince(iam);

    expect(await changeRole(deps(), { principalPrn: TARGET, nodePrn: TEAM, role: 'member' })).toEqual({ ok: true });

    expect(writes()).toEqual(['authz.grantRole', 'authz.revokeRole']);
    expect(bodies(calls('authz.grantRole'))).toEqual([expect.objectContaining({ principalPrn: TARGET, roleKey: 'team_member', scopePrn: TEAM })]);
    expect(bodies(calls('authz.revokeRole'))).toEqual([expect.objectContaining({ id: held[0]?.id })]);
  });

  it('change_role_to_admin_revokes_the_member_key', async () => {
    const held = [grant(TARGET, 'team_member')];
    world({ grants: held });
    const calls = callsSince(iam);

    expect(await changeRole(deps(), { principalPrn: TARGET, nodePrn: TEAM, role: 'admin' })).toEqual({ ok: true });

    expect(bodies(calls('authz.grantRole'))).toEqual([expect.objectContaining({ roleKey: 'team_admin' })]);
    expect(bodies(calls('authz.revokeRole'))).toEqual([expect.objectContaining({ id: held[0]?.id })]);
  });

  it('change_role_to_member_is_refused_for_the_only_admin', async () => {
    world({ grants: [grant(TARGET, 'team_admin'), grant(OTHER, 'team_member')] });
    const writes = writesSince();

    const result = await changeRole(deps(), { principalPrn: TARGET, nodePrn: TEAM, role: 'member' });

    if (result.ok) throw new Error('expected a refusal');
    expect(consoleRuleOf(result.error)).toBe('last-admin');
    expect(result.error.presentation).toBe('conflict');
    expect(writes()).toEqual([]);
  });

  it('change_role_to_member_is_allowed_when_another_admin_exists', async () => {
    world({ grants: [grant(TARGET, 'team_admin'), grant(OTHER, 'team_admin')] });

    expect(await changeRole(deps(), { principalPrn: TARGET, nodePrn: TEAM, role: 'member' })).toEqual({ ok: true });
  });

  it('change_role_reports_a_failed_revoke_after_the_grant', async () => {
    world({
      grants: [grant(TARGET, 'team_member'), grant(OTHER, 'team_admin')],
      handlers: {
        'authz.revokeRole': () => {
          throw denial({ correlationId: 'corr-revoke' });
        },
      },
    });
    const writes = writesSince();

    const result = await changeRole(deps(), { principalPrn: TARGET, nodePrn: TEAM, role: 'admin' });

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.correlationId).toBe('corr-revoke');
    expect(writes()).toEqual(['authz.grantRole', 'authz.revokeRole']);
  });

  it('change_role_counts_a_not_found_revoke_as_success', async () => {
    world({
      grants: [grant(TARGET, 'team_member')],
      handlers: {
        'authz.revokeRole': () => {
          throw denial({ code: Code.NotFound, reason: 'grant-not-found' });
        },
      },
    });

    expect(await changeRole(deps(), { principalPrn: TARGET, nodePrn: TEAM, role: 'admin' })).toEqual({ ok: true });
  });

  it('change_role_form_takes_only_admin_or_member', () => {
    const base = { principalPrn: TARGET, nodePrn: TEAM };
    expect(changeRoleForm.safeParse({ ...base, role: 'member' }).success).toBe(true);
    expect(changeRoleForm.safeParse({ ...base, role: null }).success).toBe(false);
    expect(changeRoleForm.safeParse({ ...base, role: 'team_member' }).success).toBe(false);
  });
});

describe('removeMember', () => {
  it('remove_revokes_every_grant_at_the_node_then_detaches', async () => {
    const held = [grant(TARGET, 'team_member'), grant(TARGET, 'agent_host'), grant(TARGET, 'gateway_user'), grant(TARGET, 'team_admin', ORG), grant(OTHER, 'team_admin')];
    world({ grants: held });
    const writes = writesSince();
    const calls = callsSince(iam);

    expect(await removeMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, membershipId: IDS.membership })).toEqual({ ok: true });

    expect(writes()).toEqual(['authz.revokeRole', 'authz.revokeRole', 'authz.revokeRole', 'tenancy.detachMembership']);
    expect(bodies(calls('authz.revokeRole'))).toEqual([expect.objectContaining({ id: held[0]?.id }), expect.objectContaining({ id: held[1]?.id }), expect.objectContaining({ id: held[2]?.id })]);
    expect(bodies(calls('tenancy.detachMembership'))).toEqual([expect.objectContaining({ id: IDS.membership })]);
  });

  it('remove_of_a_grant_only_principal_revokes_and_does_not_detach', async () => {
    world({ grants: [grant(TARGET, 'team_member'), grant(OTHER, 'team_admin')] });
    const writes = writesSince();

    const input = removeMemberForm.parse({ principalPrn: TARGET, nodePrn: TEAM, membershipId: '' });
    expect(input.membershipId).toBeNull();
    expect(await removeMember(deps(), input)).toEqual({ ok: true });

    expect(writes()).toEqual(['authz.revokeRole']);
  });

  // SMA-931 CodeRabbit thread, self-removal: an admin that removes its own row detaches first.
  describe('self-removal order', () => {
    const held = () => [grant(TARGET, 'team_admin'), grant(TARGET, 'team_member'), grant(OTHER, 'team_admin')];
    const input = { principalPrn: TARGET, nodePrn: TEAM, membershipId: IDS.membership };

    it('self_removal_detaches_before_any_revoke', async () => {
      world({ grants: held() });
      const writes = writesSince();

      expect(await removeMember({ ...deps(), callerPrn: TARGET }, input)).toEqual({ ok: true });

      expect(writes()).toEqual(['tenancy.detachMembership', 'authz.revokeRole', 'authz.revokeRole']);
    });

    it('a_removal_of_another_principal_keeps_revoke_before_detach', async () => {
      world({ grants: held() });
      const writes = writesSince();

      expect(await removeMember({ ...deps(), callerPrn: OTHER }, input)).toEqual({ ok: true });

      expect(writes()).toEqual(['authz.revokeRole', 'authz.revokeRole', 'tenancy.detachMembership']);
    });

    it('an_unknown_caller_is_refused_before_any_iam_call', async () => {
      world({ grants: held() });
      const calls = callsSince(iam);

      const result = await removeMember({ ...deps(), callerPrn: null }, input);

      expect(result.ok).toBe(false);
      if (result.ok) return;
      expect(consoleRuleOf(result.error)).toBe('caller-unknown');
      expect(result.error.message).toBe(MEMBERS_COPY.callerUnknown);
      expect(calls('authz.revokeRole')).toEqual([]);
      expect(calls('tenancy.detachMembership')).toEqual([]);
      expect(calls('authz.listRoleGrants')).toEqual([]);
    });

    it('self_removal_with_a_failed_detach_makes_no_revoke_call', async () => {
      world({
        grants: held(),
        handlers: {
          'tenancy.detachMembership': () => {
            throw denial({ correlationId: 'corr-detach' });
          },
        },
      });
      const writes = writesSince();

      const result = await removeMember({ ...deps(), callerPrn: TARGET }, input);

      if (result.ok) throw new Error('expected a failure');
      expect(result.error.correlationId).toBe('corr-detach');
      expect(writes()).toEqual(['tenancy.detachMembership']);
    });

    it('self_removal_returns_the_error_when_a_revoke_fails_after_the_detach', async () => {
      world({
        grants: held(),
        handlers: {
          'authz.revokeRole': () => {
            throw denial({ correlationId: 'corr-revoke' });
          },
        },
      });

      const result = await removeMember({ ...deps(), callerPrn: TARGET }, input);

      if (result.ok) throw new Error('expected a failure');
      expect(result.error.correlationId).toBe('corr-revoke');
    });

    it('self_removal_still_refuses_the_last_admin_before_any_write', async () => {
      world({ grants: [grant(TARGET, 'team_admin')] });
      const writes = writesSince();

      const result = await removeMember({ ...deps(), callerPrn: TARGET }, input);

      if (result.ok) throw new Error('expected a refusal');
      expect(consoleRuleOf(result.error)).toBe('last-admin');
      expect(writes()).toEqual([]);
    });
  });

  it('remove_form_maps_an_empty_membership_id_to_null', () => {
    const base = { principalPrn: TARGET, nodePrn: TEAM };
    expect(removeMemberForm.parse({ ...base, membershipId: '' }).membershipId).toBeNull();
    expect(removeMemberForm.parse({ ...base, membershipId: '   ' }).membershipId).toBeNull();
    expect(removeMemberForm.parse({ ...base, membershipId: null }).membershipId).toBeNull();
    expect(removeMemberForm.parse({ ...base, membershipId: ` ${IDS.membership} ` }).membershipId).toBe(IDS.membership);
    expect(removeMemberForm.safeParse({ ...base, membershipId: 'x'.repeat(65) }).success).toBe(false);
  });

  it('remove_is_refused_for_the_only_admin_and_allowed_when_a_service_account_is_also_admin', async () => {
    world({ grants: [grant(TARGET, 'team_admin'), grant(OTHER, 'team_member')] });
    const writes = writesSince();

    const refused = await removeMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, membershipId: IDS.membership });

    if (refused.ok) throw new Error('expected a refusal');
    expect(consoleRuleOf(refused.error)).toBe('last-admin');
    expect(writes()).toEqual([]);

    world({ grants: [grant(TARGET, 'team_admin'), grant(SERVICE_ACCOUNT, 'team_admin')] });
    const allowed = writesSince();

    expect(await removeMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, membershipId: IDS.membership })).toEqual({ ok: true });
    expect(allowed()).toEqual(['authz.revokeRole', 'tenancy.detachMembership']);
  });

  it('remove_finds_the_grants_when_the_form_prn_is_upper_case', async () => {
    const held = [grant(TARGET, 'team_member')];
    world({ grants: held });
    const calls = callsSince(iam);
    const shout = (prn: string): string => prn.replace(/[0-9a-f]{8}-[0-9a-f-]{27}/g, (uuid) => uuid.toUpperCase());
    const upper = shout(TARGET);
    const upperNode = shout(TEAM);
    expect(upper).not.toBe(TARGET);

    expect(await removeMember(deps(), { principalPrn: upper, nodePrn: upperNode, membershipId: IDS.membership })).toEqual({ ok: true });

    expect(bodies(calls('authz.listRoleGrants'))).toEqual([expect.objectContaining({ principalPrn: TARGET, scopePrn: TEAM })]);
    expect(bodies(calls('authz.revokeRole'))).toEqual([expect.objectContaining({ id: held[0]?.id })]);
  });

  it('remove_with_the_grant_api_disabled_only_detaches', async () => {
    world({
      handlers: {
        'authz.listRoleGrants': () => {
          throw denial({ code: Code.Unimplemented, reason: 'capability-disabled' });
        },
      },
    });
    // The shape IAM sends per transport-status.ts:21: the command depends on this mapping.
    const probe = await callIam(() => clientsFor(iam).authz.listRoleGrants({}));
    if (probe.ok) throw new Error('expected a failure');
    expect(probe.error.presentation).toBe('disabled');
    const writes = writesSince();

    expect(await removeMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, membershipId: IDS.membership })).toEqual({ ok: true });

    expect(writes()).toEqual(['tenancy.detachMembership']);
  });

  it('remove_writes_nothing_when_the_grant_read_fails', async () => {
    world({
      handlers: {
        'authz.listRoleGrants': () => {
          throw denial({ correlationId: 'corr-list' });
        },
      },
    });
    const writes = writesSince();

    const result = await removeMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, membershipId: IDS.membership });

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.correlationId).toBe('corr-list');
    expect(writes()).toEqual([]);
  });

  it('remove_writes_nothing_when_the_last_admin_read_fails', async () => {
    let reads = 0;
    world({
      grants: [grant(TARGET, 'team_admin')],
      handlers: {
        'authz.listRoleGrants': (req: { principalPrn?: string }) => {
          reads += 1;
          if (req.principalPrn === undefined || req.principalPrn === '') throw denial({ correlationId: 'corr-admins' });
          return { grants: [grant(TARGET, 'team_admin')] };
        },
      },
    });
    const writes = writesSince();

    const result = await removeMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, membershipId: IDS.membership });

    if (result.ok) throw new Error('expected a failure');
    expect(reads).toBe(2);
    expect(result.error.correlationId).toBe('corr-admins');
    expect(writes()).toEqual([]);
  });

  it('remove_stops_at_the_first_failed_revoke_and_does_not_detach', async () => {
    let revokes = 0;
    world({
      grants: [grant(TARGET, 'team_member'), grant(TARGET, 'gateway_user'), grant(TARGET, 'agent_host')],
      handlers: {
        'authz.revokeRole': () => {
          revokes += 1;
          if (revokes === 2) throw denial({ correlationId: 'corr-second' });
          return {};
        },
      },
    });
    const writes = writesSince();

    const result = await removeMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, membershipId: IDS.membership });

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.correlationId).toBe('corr-second');
    expect(writes()).toEqual(['authz.revokeRole', 'authz.revokeRole']);
  });

  it('remove_counts_a_not_found_detach_as_success', async () => {
    world({
      handlers: {
        'tenancy.detachMembership': () => {
          throw denial({ code: Code.NotFound, reason: 'membership-not-found' });
        },
      },
    });

    expect(await removeMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, membershipId: IDS.membership })).toEqual({ ok: true });
  });
});

describe('the command filters of the grant reads', () => {
  const noise = [grant(OTHER, 'team_member'), grant(OTHER, 'agent_host'), grant(TARGET, 'team_member', ORG), grant(TARGET, 'org_admin', ORG)];

  it('remove_revokes_only_the_target_grants_at_the_node_when_iam_ignores_its_filters', async () => {
    const mine = [grant(TARGET, 'team_member'), grant(TARGET, 'gateway_user')];
    world({ grants: [...noise, ...mine, grant(OTHER, 'team_admin')], ignoreFilters: true });
    const calls = callsSince(iam);

    expect(await removeMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, membershipId: null })).toEqual({ ok: true });

    expect(bodies(calls('authz.revokeRole'))).toEqual([expect.objectContaining({ id: mine[0]?.id }), expect.objectContaining({ id: mine[1]?.id })]);
  });

  it('a_member_only_second_principal_does_not_stop_the_last_admin_refusal', async () => {
    world({ grants: [grant(TARGET, 'team_admin'), grant(OTHER, 'team_member'), grant(SERVICE_ACCOUNT, 'agent_admin')], ignoreFilters: true });
    const writes = writesSince();

    const result = await removeMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, membershipId: IDS.membership });

    if (result.ok) throw new Error('expected a refusal');
    expect(consoleRuleOf(result.error)).toBe('last-admin');
    expect(writes()).toEqual([]);
  });

  it('an_admin_of_another_scope_does_not_count_as_a_second_admin', async () => {
    world({ grants: [grant(TARGET, 'team_admin'), grant(OTHER, 'team_admin', ORG)], ignoreFilters: true });

    const result = await changeRole(deps(), { principalPrn: TARGET, nodePrn: TEAM, role: 'member' });

    if (result.ok) throw new Error('expected a refusal');
    expect(consoleRuleOf(result.error)).toBe('last-admin');
  });

  it('the_guard_fails_closed_when_the_admin_read_shows_no_holder', async () => {
    world({
      handlers: {
        'authz.listRoleGrants': (req: { principalPrn?: string }) => ({ grants: req.principalPrn === undefined || req.principalPrn === '' ? [] : [grant(TARGET, 'team_admin')] }),
      },
    });
    const writes = writesSince();

    const result = await removeMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, membershipId: IDS.membership });

    if (result.ok) throw new Error('expected a refusal');
    expect(consoleRuleOf(result.error)).toBe('last-admin');
    expect(writes()).toEqual([]);
  });

  it('a_truncated_grant_read_writes_nothing', async () => {
    // Every page is full, so the read hits the cap and the probe finds a row 1001.
    world({ handlers: { 'authz.listRoleGrants': (req: { limit?: number }) => ({ grants: Array.from({ length: req.limit ?? 200 }, () => grant(TARGET, 'team_member')) }) } });
    const writes = writesSince();

    for (const result of [
      await removeMember(deps(), { principalPrn: TARGET, nodePrn: TEAM, membershipId: IDS.membership }),
      await changeRole(deps(), { principalPrn: TARGET, nodePrn: TEAM, role: 'admin' }),
    ]) {
      if (result.ok) throw new Error('expected a failure');
      expect(result.error.presentation).toBe('generic');
      expect(consoleRuleOf(result.error)).toBe('too-many-grants');
      expect(result.error.message).toBe(MEMBERS_COPY.tooManyGrants);
      expect(result.error.transport).toEqual({ kind: 'http', status: 422 });
    }
    expect(writes()).toEqual([]);
  });
});

describe('the node and principal PRN', () => {
  it('a_node_prn_that_does_not_parse_reaches_iam_not_at_all', async () => {
    world();
    const start = iam.calls.length;
    const bad = 'prn:pgs:iam:::gateway/not-a-node';

    for (const result of [
      await addMember(deps(), { principalPrn: TARGET, nodePrn: bad, role: 'member' }),
      await changeRole(deps(), { principalPrn: TARGET, nodePrn: bad, role: 'member' }),
      await removeMember(deps(), { principalPrn: TARGET, nodePrn: bad, membershipId: null }),
      await addMember(deps(), { principalPrn: ORG, nodePrn: TEAM, role: 'member' }),
      await removeMember(deps(), { principalPrn: 'junk', nodePrn: TEAM, membershipId: null }),
    ]) {
      if (result.ok) throw new Error('expected a refusal');
      expect(result.error.presentation).toBe('invalid-input');
    }
    expect(iam.calls.slice(start)).toEqual([]);
  });

  it('the_last_admin_error_carries_the_rule_and_the_level_copy', () => {
    const error = lastAdminError('project');

    expect(consoleRuleOf(error)).toBe('last-admin');
    expect(error.presentation).toBe('conflict');
    expect(error.transport).toEqual({ kind: 'http', status: 409 });
    expect(error.message).toBe('This is the only admin of this project. Make another member admin first.');
  });
});

describe('cancelInvite', () => {
  const GONE = 'This invite no longer exists. It was cancelled, or the person has logged in.';

  it('sends_the_id_and_succeeds', async () => {
    iam.setHandlers({ 'invitations.cancelInvitation': () => ({}) });
    const calls = callsSince(iam);

    const result = await cancelInvite(deps(), { invitationId: 'inv-1' });

    expect(result).toEqual({ ok: true });
    expect(bodies(calls('invitations.cancelInvitation'))).toEqual([expect.objectContaining({ id: 'inv-1' })]);
  });

  it('gives_the_gone_text_on_not_found', async () => {
    iam.setHandlers({
      'invitations.cancelInvitation': () => {
        throw denial({ code: Code.NotFound, reason: 'not-found' });
      },
    });

    const result = await cancelInvite(deps(), { invitationId: 'inv-1' });

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.presentation).toBe('not-found');
    expect(result.error.message).toBe(GONE);
    expect(consoleRuleOf(result.error)).toBe('invite-gone');
  });

  it('keeps_any_other_error_as_it_is', async () => {
    iam.setHandlers({
      'invitations.cancelInvitation': () => {
        throw denial({ code: Code.PermissionDenied });
      },
    });

    const result = await cancelInvite(deps(), { invitationId: 'inv-1' });

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.presentation).toBe('forbidden');
    expect(consoleRuleOf(result.error)).toBeNull();
  });

  it('the_form_takes_one_trimmed_id', () => {
    expect(cancelInviteForm.safeParse({ invitationId: ' inv-1 ' })).toMatchObject({ success: true, data: { invitationId: 'inv-1' } });
    expect(cancelInviteForm.safeParse({ invitationId: '' }).success).toBe(false);
    expect(cancelInviteForm.safeParse({ invitationId: 'x'.repeat(65) }).success).toBe(false);
    expect(cancelInviteForm.safeParse({}).success).toBe(false);
  });
});

describe('inviteMember', () => {
  const created = { invitation: { id: 'inv-1', email: 'new@example.com', nodePrn: TEAM, roleKey: 'team_admin' } };

  it('maps_admin_at_a_team_to_team_admin_and_sends_the_email', async () => {
    iam.setHandlers({ 'invitations.createInvitation': () => created });
    const calls = callsSince(iam);

    const result = await inviteMember(deps(), { inviteEmail: 'New@Example.com', nodePrn: TEAM, role: 'admin' });

    expect(result).toEqual({ ok: true });
    expect(bodies(calls('invitations.createInvitation'))).toEqual([expect.objectContaining({ nodePrn: TEAM, email: 'New@Example.com', roleKey: 'team_admin' })]);
  });

  it.each([
    ['org_member', ORG, 'member'],
    ['org_admin', ORG, 'admin'],
    ['project_member', PROJECT, 'member'],
  ] as const)('maps_the_role_to_the_key_%s', async (roleKey, node, role) => {
    iam.setHandlers({ 'invitations.createInvitation': () => created });
    const calls = callsSince(iam);

    await inviteMember(deps(), { inviteEmail: 'new@example.com', nodePrn: node, role });

    expect(bodies(calls('invitations.createInvitation'))).toEqual([expect.objectContaining({ roleKey })]);
  });

  it('canonicalizes_the_node_prn_before_the_call', async () => {
    iam.setHandlers({ 'invitations.createInvitation': () => created });
    const calls = callsSince(iam);

    await inviteMember(deps(), { inviteEmail: 'new@example.com', nodePrn: TEAM.toUpperCase().replace('PRN:PGS:IAM', 'prn:pgs:iam').replace('TEAM', 'team'), role: 'member' });

    expect(bodies(calls('invitations.createInvitation'))).toEqual([expect.objectContaining({ nodePrn: TEAM })]);
  });

  it('refuses_a_prn_that_does_not_parse_and_calls_no_IAM', async () => {
    const calls = callsSince(iam);

    const result = await inviteMember(deps(), { inviteEmail: 'new@example.com', nodePrn: 'prn:pgs:iam:::principal/x', role: 'member' });

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.presentation).toBe('invalid-input');
    expect(calls('invitations.createInvitation')).toEqual([]);
  });

  it.each([
    ['user-already-exists', Code.AlreadyExists, ErrorReason.USER_ALREADY_EXISTS],
    ['invitation-already-exists', Code.AlreadyExists, ErrorReason.INVITATION_ALREADY_EXISTS],
    ['invitations-unavailable', Code.FailedPrecondition, ErrorReason.INVITATIONS_UNAVAILABLE],
  ] as const)('keeps_the_reason_of_%s', async (reason, code, expected) => {
    iam.setHandlers({
      'invitations.createInvitation': () => {
        throw denial({ code, reason });
      },
    });

    const result = await inviteMember(deps(), { inviteEmail: 'new@example.com', nodePrn: ORG, role: 'member' });

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.reason).toBe(expected);
    expect(consoleRuleOf(result.error)).toBeNull();
  });

  it.each([
    ['team', TEAM],
    ['project', PROJECT],
  ] as const)('marks_forbidden_at_a_%s_with_the_invite_rule', async (_level, node) => {
    iam.setHandlers({
      'invitations.createInvitation': () => {
        throw denial({ code: Code.PermissionDenied });
      },
    });

    const result = await inviteMember(deps(), { inviteEmail: 'new@example.com', nodePrn: node, role: 'member' });

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.presentation).toBe('forbidden');
    expect(consoleRuleOf(result.error)).toBe('invite-forbidden');
  });

  it('keeps_the_general_forbidden_for_an_org_invite', async () => {
    iam.setHandlers({
      'invitations.createInvitation': () => {
        throw denial({ code: Code.PermissionDenied });
      },
    });

    const result = await inviteMember(deps(), { inviteEmail: 'new@example.com', nodePrn: ORG, role: 'member' });

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.presentation).toBe('forbidden');
    expect(consoleRuleOf(result.error)).toBeNull();
  });

  it('the_form_trims_the_email_and_bounds_it_to_3_to_320', () => {
    const base = { nodePrn: TEAM, role: 'member' };
    expect(inviteMemberForm.safeParse({ ...base, inviteEmail: '  New@Example.com ' })).toMatchObject({ success: true, data: { inviteEmail: 'New@Example.com', role: 'member' } });
    expect(inviteMemberForm.safeParse({ ...base, inviteEmail: 'a@' }).success).toBe(false);
    expect(inviteMemberForm.safeParse({ ...base, inviteEmail: '   ' }).success).toBe(false);
    expect(inviteMemberForm.safeParse({ ...base, inviteEmail: `${'a'.repeat(310)}@example.com` }).success).toBe(false);
    expect(inviteMemberForm.safeParse({ ...base, inviteEmail: 'a@b' }).success).toBe(true);
    expect(inviteMemberForm.safeParse({ ...base }).success).toBe(false);
    expect(inviteMemberForm.safeParse({ ...base, inviteEmail: 'a@b.c', role: null }).success).toBe(false);
  });
});

describe('renewLink', () => {
  const GONE = 'This invite no longer exists. It was cancelled, or the person has logged in.';
  const TOKEN = 'T'.repeat(43);
  // 2027-01-02T00:00:00Z
  const renewed = { invitation: { id: 'inv-1', email: 'new@example.com', nodePrn: TEAM, roleKey: 'team_admin', expiresAt: { seconds: 1798848000n, nanos: 0 } }, linkToken: TOKEN };

  it('sends_the_id_and_returns_the_token_the_email_and_the_expiry', async () => {
    iam.setHandlers({ 'invitations.renewInvitationLink': () => renewed });
    const calls = callsSince(iam);

    const result = await renewLink(deps(), { invitationId: 'inv-1' });

    expect(result).toEqual({ ok: true, value: { token: TOKEN, email: 'new@example.com', expiresAt: '2027-01-02T00:00:00.000Z' } });
    expect(bodies(calls('invitations.renewInvitationLink'))).toEqual([expect.objectContaining({ id: 'inv-1' })]);
  });

  it('on_not_found_gives_the_gone_text', async () => {
    iam.setHandlers({
      'invitations.renewInvitationLink': () => {
        throw denial({ code: Code.NotFound, reason: 'not-found' });
      },
    });

    const result = await renewLink(deps(), { invitationId: 'inv-1' });

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.presentation).toBe('not-found');
    expect(result.error.message).toBe(GONE);
    expect(consoleRuleOf(result.error)).toBe('invite-gone');
  });

  it('keeps_any_other_error_as_it_is', async () => {
    iam.setHandlers({
      'invitations.renewInvitationLink': () => {
        throw denial({ code: Code.PermissionDenied });
      },
    });

    const result = await renewLink(deps(), { invitationId: 'inv-1' });

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.presentation).toBe('forbidden');
    expect(consoleRuleOf(result.error)).toBeNull();
  });

  it('refuses_an_answer_without_a_token_or_an_invitation', async () => {
    iam.setHandlers({ 'invitations.renewInvitationLink': () => ({ linkToken: '' }) });

    const result = await renewLink(deps(), { invitationId: 'inv-1' });

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.presentation).toBe('generic');
  });

  it('bounds_the_form', () => {
    expect(renewLinkForm.safeParse({ invitationId: ' inv-1 ' })).toMatchObject({ success: true, data: { invitationId: 'inv-1' } });
    expect(renewLinkForm.safeParse({ invitationId: '' }).success).toBe(false);
    expect(renewLinkForm.safeParse({ invitationId: 'x'.repeat(65) }).success).toBe(false);
  });
});
