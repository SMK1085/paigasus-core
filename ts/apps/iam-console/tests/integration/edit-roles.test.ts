// SPDX-License-Identifier: Apache-2.0
//
// The Edit roles command (SMA-1001 spec Part 2). The fake IAM scripts the grants. `writesSince` gives the
// grant and revoke calls in order, with the role of each, so a test can prove "grant first, admin last".
import { Code, ConnectError } from '@connectrpc/connect';
import { ErrorReason } from '@paigasus/sdk/errors/types';
import { organizationPrn, teamPrn } from '@paigasus/console-core';
import { denial, startFakeIam, type FakeIam, type FakeIamHandlers } from '@paigasus/console-core/testing';
import { disposeTransports } from '@paigasus/sdk/iam';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { editRoles, editRolesForm } from '../../app/(console)/orgs/_members/edit-roles';
import { consoleRuleOf, rolesMayHaveChanged, rolesPartlyChanged } from '../../app/(console)/orgs/_members/roles';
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
const TARGET = IDS.principalPrn;
const OTHER = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e1';

type Grant = { readonly id: string; readonly principalPrn: string; readonly scopePrn: string; readonly roleKey: string };

const grant = (roleKey: string, principalPrn: string = TARGET, scopePrn: string = ORG): Grant => ({ id: `g-${principalPrn.slice(-3)}-${roleKey}`, principalPrn, scopePrn, roleKey });

/** A fake IAM that answers ListRoleGrants by its filters (principal, scope, role), as IAM does. */
function world(grants: readonly Grant[] = [], handlers: FakeIamHandlers = {}): void {
  iam.setHandlers({
    'authz.grantRole': (req: { principalPrn: string; roleKey: string; scopePrn: string }) => ({ grant: { id: 'new-grant', ...req } }),
    'authz.revokeRole': () => ({}),
    'authz.listRoleGrants': (req: { principalPrn?: string; scopePrn?: string; roleKey?: string }) => ({
      grants: grants.filter(
        (g) =>
          (req.principalPrn === undefined || req.principalPrn === '' || g.principalPrn === req.principalPrn) &&
          (req.scopePrn === undefined || req.scopePrn === '' || g.scopePrn === req.scopePrn) &&
          (req.roleKey === undefined || req.roleKey === '' || g.roleKey === req.roleKey),
      ),
    }),
    ...handlers,
  });
}

const deps = () => ({ authz: clientsFor(iam).authz });

const input = (base: readonly string[], selected: readonly string[], nodePrn: string = ORG) => ({ principalPrn: TARGET, nodePrn, base, selected });

/** The grant and revoke calls from now on, in order: `grant <role>` or `revoke <grant id>`. */
function writesSince(): () => string[] {
  const calls = iam.calls;
  const start = calls.length;
  return () =>
    calls.slice(start).flatMap((call) => {
      if (call.method === 'authz.grantRole') return [`grant ${(call.request as { roleKey: string }).roleKey}`];
      if (call.method === 'authz.revokeRole') return [`revoke ${(call.request as { id: string }).id.replace(/^g-.{3}-/, '')}`];
      return [];
    });
}

const lastAdminDenial = () => denial({ code: Code.FailedPrecondition, reason: 'last-admin', correlationId: 'corr-last' });

describe('editRoles', () => {
  it('adds_and_removes_in_one_save', async () => {
    world([grant('org_member')]);
    const writes = writesSince();
    const calls = callsSince(iam);

    expect(await editRoles(deps(), input(['org_member'], ['agent_admin']))).toEqual({ ok: true });

    expect(writes()).toEqual(['grant agent_admin', 'revoke org_member']);
    expect(calls('authz.grantRole').map((c) => c.request)).toEqual([expect.objectContaining({ principalPrn: TARGET, roleKey: 'agent_admin', scopePrn: ORG })]);
  });

  it('keeps_a_concurrent_change', async () => {
    world([grant('org_member'), grant('mcp_user')]);
    const writes = writesSince();

    expect(await editRoles(deps(), input(['org_member'], ['org_member', 'agent_admin']))).toEqual({ ok: true });

    expect(writes()).toEqual(['grant agent_admin']);
  });

  it('skips_a_role_that_is_already_held', async () => {
    world([grant('mcp_user')]);
    const writes = writesSince();

    expect(await editRoles(deps(), input([], ['mcp_user']))).toEqual({ ok: true });

    expect(writes()).toEqual([]);
  });

  it.each([
    ['a role that the form does not have', ['org_member', 'agent_admin'], ['org_member']],
    ['a form role that is gone', ['org_member'], ['org_member', 'agent_admin']],
  ])('refuses_a_save_with_no_change_when_IAM_holds_%s', async (_label, stored, shown) => {
    world(stored.map((key) => grant(key)));
    const writes = writesSince();

    const result = await editRoles(deps(), input(shown, shown));

    if (result.ok) throw new Error('expected a conflict');
    expect(result.error.presentation).toBe('conflict');
    expect(consoleRuleOf(result.error)).toBe('roles-changed');
    expect(writes()).toEqual([]);
  });

  it('saves_the_undo_after_the_conflict', async () => {
    world([grant('org_member'), grant('agent_admin')]);
    const writes = writesSince();

    expect(await editRoles(deps(), input(['org_member', 'agent_admin'], ['org_member']))).toEqual({ ok: true });

    expect(writes()).toEqual(['revoke agent_admin']);
  });

  it.each([
    ['IAM holds one that the form does not show', ['mcp_user', 'future_role'], ['mcp_user']],
    ['the form shows one that IAM does not hold', ['mcp_user'], ['mcp_user', 'future_role']],
  ])('keeps_a_save_with_no_change_ok_for_an_unknown_role_when_%s', async (_label, stored, shown) => {
    world(stored.map((key) => grant(key)));

    expect(await editRoles(deps(), input(shown, shown))).toEqual({ ok: true });
  });

  it('writes_each_role_once_for_repeated_entries', async () => {
    world([grant('org_member')]);
    const writes = writesSince();

    expect(await editRoles(deps(), input(['org_member', 'org_member'], ['mcp_user', 'mcp_user']))).toEqual({ ok: true });

    expect(writes()).toEqual(['grant mcp_user', 'revoke org_member']);
  });

  it('revokes_the_admin_role_last', async () => {
    world([grant('org_admin'), grant('mcp_user'), grant('agent_admin'), grant('org_admin', OTHER)]);
    const writes = writesSince();

    expect(await editRoles(deps(), input(['org_admin', 'mcp_user', 'agent_admin'], []))).toEqual({ ok: true });

    expect(writes()).toHaveLength(3);
    expect(writes().at(-1)).toBe('revoke org_admin');
  });

  it('refuses_the_last_admin', async () => {
    world([grant('org_admin')]);
    const writes = writesSince();

    const result = await editRoles(deps(), input(['org_admin'], ['mcp_user']));

    if (result.ok) throw new Error('expected a failure');
    expect(consoleRuleOf(result.error)).toBe('last-admin');
    expect(rolesPartlyChanged(result.error)).toBe(false);
    expect(writes()).toEqual([]);
  });

  it.each([
    ['added', [], ['team_admin']],
    ['removed', ['team_admin'], []],
    ['added and unknown', [], ['future_role']],
  ])('refuses_a_role_of_another_level_(%s)_with_no_IAM_call', async (_label, base, selected) => {
    world();
    const before = iam.calls.length;

    const result = await editRoles(deps(), input(base, selected));

    expect(result).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(iam.calls.length).toBe(before);
  });

  it.each([
    ['a principal as the node', TARGET, TARGET],
    ['a node that does not parse', 'prn:pgs:iam:::gateway/not-a-node', TARGET],
    ['a node as the principal', ORG, ORG],
  ])('refuses_%s_with_no_IAM_call', async (_label, nodePrn, principalPrn) => {
    world();
    const before = iam.calls.length;

    const result = await editRoles(deps(), { ...input([], ['mcp_user'], nodePrn), principalPrn });

    expect(result).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(iam.calls.length).toBe(before);
  });

  it('does_not_block_on_an_unknown_held_role', async () => {
    world([grant('future_role')]);
    const writes = writesSince();

    expect(await editRoles(deps(), input(['future_role'], ['future_role', 'mcp_user']))).toEqual({ ok: true });

    expect(writes()).toEqual(['grant mcp_user']);
  });

  it('keeps_a_held_agent_host', async () => {
    world([grant('agent_host'), grant('mcp_user')]);
    const writes = writesSince();

    expect(await editRoles(deps(), input(['agent_host', 'mcp_user'], ['agent_host']))).toEqual({ ok: true });

    expect(writes()).toEqual(['revoke mcp_user']);
  });

  it('uses_the_table_of_the_level_of_the_node', async () => {
    world();
    const writes = writesSince();

    expect(await editRoles(deps(), input([], ['team_member'], TEAM))).toEqual({ ok: true });

    expect(writes()).toEqual(['grant team_member']);
  });

  it('reports_a_partial_save_with_the_error_that_stopped_the_run', async () => {
    world([grant('org_admin'), grant('org_admin', OTHER)], {
      'authz.revokeRole': () => {
        throw lastAdminDenial();
      },
    });
    const writes = writesSince();

    const result = await editRoles(deps(), input(['org_admin'], ['mcp_user']));

    if (result.ok) throw new Error('expected a failure');
    expect(writes()).toEqual(['grant mcp_user', 'revoke org_admin']);
    expect(result.error.reason).toBe(ErrorReason.LAST_ADMIN);
    expect(result.error.correlationId).toBe('corr-last');
    expect(rolesPartlyChanged(result.error)).toBe(true);
  });

  it('counts_a_successful_revoke_as_a_change_and_stops_at_the_first_failure', async () => {
    let revokes = 0;
    world([grant('mcp_user'), grant('agent_admin'), grant('gateway_user')], {
      'authz.revokeRole': () => {
        revokes += 1;
        if (revokes === 2) throw denial();
        return {};
      },
    });
    const writes = writesSince();

    const result = await editRoles(deps(), input(['mcp_user', 'agent_admin', 'gateway_user'], []));

    if (result.ok) throw new Error('expected a failure');
    expect(writes()).toEqual(['revoke mcp_user', 'revoke agent_admin']);
    expect(rolesPartlyChanged(result.error)).toBe(true);
  });

  it('does_not_call_a_failed_first_write_partial', async () => {
    world([grant('org_member')], {
      'authz.grantRole': () => {
        throw denial();
      },
    });
    const writes = writesSince();

    const result = await editRoles(deps(), input(['org_member'], ['mcp_user']));

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.presentation).toBe('forbidden');
    expect(rolesPartlyChanged(result.error)).toBe(false);
    expect(rolesMayHaveChanged(result.error)).toBe(false);
    expect(writes()).toEqual(['grant mcp_user']);
  });

  const lostAnswer = () => new ConnectError('the deadline is over', Code.DeadlineExceeded);

  it('marks_a_first_grant_with_a_lost_answer_as_unknown', async () => {
    const stored: Grant[] = [grant('org_member')];
    world(stored, {
      'authz.grantRole': (req: { roleKey: string }) => {
        stored.push(grant(req.roleKey));
        throw lostAnswer();
      },
    });

    const result = await editRoles(deps(), input(['org_member'], ['org_member', 'agent_admin']));

    if (result.ok) throw new Error('expected a failure');
    expect(stored.map((g) => g.roleKey)).toEqual(['org_member', 'agent_admin']);
    expect(rolesMayHaveChanged(result.error)).toBe(true);
    expect(rolesPartlyChanged(result.error)).toBe(false);
  });

  it('marks_a_first_revoke_with_a_lost_answer_as_unknown', async () => {
    const stored: Grant[] = [grant('mcp_user')];
    world(stored, {
      'authz.revokeRole': () => {
        stored.splice(0);
        throw lostAnswer();
      },
    });

    const result = await editRoles(deps(), input(['mcp_user'], []));

    if (result.ok) throw new Error('expected a failure');
    expect(stored).toEqual([]);
    expect(rolesMayHaveChanged(result.error)).toBe(true);
    expect(rolesPartlyChanged(result.error)).toBe(false);
  });

  it.each([
    ['internal', Code.Internal],
    ['store-unavailable', Code.Unavailable],
  ])('marks_a_write_that_answers_%s_as_unknown', async (reason, code) => {
    world([], {
      'authz.grantRole': () => {
        throw denial({ code, reason });
      },
    });

    const result = await editRoles(deps(), input([], ['mcp_user']));

    if (result.ok) throw new Error('expected a failure');
    expect(rolesMayHaveChanged(result.error)).toBe(true);
  });

  it('keeps_a_confirmed_change_when_a_later_answer_is_lost', async () => {
    world([grant('mcp_user')], {
      'authz.revokeRole': () => {
        throw lostAnswer();
      },
    });

    const result = await editRoles(deps(), input(['mcp_user'], ['agent_admin']));

    if (result.ok) throw new Error('expected a failure');
    expect(rolesPartlyChanged(result.error)).toBe(true);
  });

  it('does_not_call_a_lost_read_an_unknown_write', async () => {
    world([], {
      'authz.listRoleGrants': () => {
        throw lostAnswer();
      },
    });

    const result = await editRoles(deps(), input([], ['mcp_user']));

    if (result.ok) throw new Error('expected a failure');
    expect(rolesPartlyChanged(result.error)).toBe(false);
    expect(rolesMayHaveChanged(result.error)).toBe(false);
  });

  it('does_not_count_a_not_found_revoke_as_a_change', async () => {
    world([grant('mcp_user'), grant('agent_admin')], {
      'authz.revokeRole': (req: { id: string }) => {
        if (req.id === grant('mcp_user').id) throw denial({ code: Code.NotFound, reason: 'grant-not-found' });
        throw denial();
      },
    });
    const writes = writesSince();

    const result = await editRoles(deps(), input(['mcp_user', 'agent_admin'], []));

    if (result.ok) throw new Error('expected a failure');
    expect(writes()).toEqual(['revoke mcp_user', 'revoke agent_admin']);
    expect(result.error.presentation).toBe('forbidden');
    expect(rolesPartlyChanged(result.error)).toBe(false);
  });

  it('revokes_only_the_grant_of_this_principal_on_this_node_when_iam_ignores_its_filters', async () => {
    const mine = { ...grant('mcp_user'), id: 'g-mine' };
    const grants = [{ ...grant('mcp_user', OTHER), id: 'g-other-principal' }, { ...grant('mcp_user', TARGET, TEAM), id: 'g-other-node' }, mine];
    world([], { 'authz.listRoleGrants': () => ({ grants }) });
    const calls = callsSince(iam);

    expect(await editRoles(deps(), input(['mcp_user'], []))).toEqual({ ok: true });

    expect(calls('authz.revokeRole').map((c) => (c.request as { id: string }).id)).toEqual(['g-mine']);
  });

  it('an_admin_of_another_scope_does_not_count_as_a_second_admin', async () => {
    const grants = [grant('org_admin'), grant('org_admin', OTHER, TEAM)];
    world([], { 'authz.listRoleGrants': () => ({ grants }) });
    const writes = writesSince();

    const result = await editRoles(deps(), input(['org_admin'], []));

    if (result.ok) throw new Error('expected a refusal');
    expect(consoleRuleOf(result.error)).toBe('last-admin');
    expect(writes()).toEqual([]);
  });

  it('writes_nothing_when_the_grant_read_fails', async () => {
    world([], {
      'authz.listRoleGrants': () => {
        throw denial({ correlationId: 'corr-list' });
      },
    });
    const writes = writesSince();

    const result = await editRoles(deps(), input(['org_member'], ['mcp_user']));

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.correlationId).toBe('corr-list');
    expect(writes()).toEqual([]);
  });

  it('writes_nothing_when_the_admin_read_fails', async () => {
    world([], {
      'authz.listRoleGrants': (req: { principalPrn?: string }) => {
        if (req.principalPrn === undefined || req.principalPrn === '') throw denial({ correlationId: 'corr-admins' });
        return { grants: [grant('org_admin')] };
      },
    });
    const writes = writesSince();

    const result = await editRoles(deps(), input(['org_admin'], ['mcp_user']));

    if (result.ok) throw new Error('expected a failure');
    expect(result.error.correlationId).toBe('corr-admins');
    expect(writes()).toEqual([]);
  });

  it('counts_not_found_on_a_revoke_as_a_success', async () => {
    world([grant('mcp_user')], {
      'authz.revokeRole': () => {
        throw denial({ code: Code.NotFound, reason: 'not-found' });
      },
    });

    expect(await editRoles(deps(), input(['mcp_user'], []))).toEqual({ ok: true });
  });

  it('refuses_a_truncated_read', async () => {
    world([], {
      'authz.listRoleGrants': (req: { limit: number }) => ({ grants: Array.from({ length: req.limit }, (_, i) => ({ ...grant('org_member'), id: `g-${String(i)}` })) }),
    });
    const writes = writesSince();

    const result = await editRoles(deps(), input(['org_member'], ['mcp_user']));

    if (result.ok) throw new Error('expected a failure');
    expect(consoleRuleOf(result.error)).toBe('too-many-grants');
    expect(writes()).toEqual([]);
  });
});

describe('editRolesForm', () => {
  const fields = { principalPrn: TARGET, nodePrn: ORG, base: [], selected: [] };

  it('accepts_empty_lists', () => {
    expect(editRolesForm.safeParse(fields).success).toBe(true);
  });

  it.each(['base', 'selected'])('bounds_%s_to_64_entries_of_64_characters', (name) => {
    expect(editRolesForm.safeParse({ ...fields, [name]: Array.from({ length: 64 }, () => 'a'.repeat(64)) }).success).toBe(true);
    expect(editRolesForm.safeParse({ ...fields, [name]: Array.from({ length: 65 }, () => 'a') }).success).toBe(false);
    expect(editRolesForm.safeParse({ ...fields, [name]: ['a'.repeat(65)] }).success).toBe(false);
  });
});
