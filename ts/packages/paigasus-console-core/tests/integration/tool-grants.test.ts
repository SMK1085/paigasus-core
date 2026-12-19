// SPDX-License-Identifier: Apache-2.0
//
// SMA-917: loadToolGrant against the fake IAM over real gRPC. The call log is shared by the file,
// so every case compares lengths and never asserts an empty log.
import { Code } from '@connectrpc/connect';
import { ErrorReason } from '@paigasus/sdk/errors';
import type { ServiceState } from '@paigasus/discovery/types';
import { disposeTransports } from '@paigasus/sdk/iam';
import { ToolGrantEnforcement } from '@paigasus/sdk/iam/types';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import type { IamAction, MayI } from '../../src/authorize';
import { createIamClients } from '../../src/iam-clients';
import { organizationPrn, projectPrn, teamPrn } from '../../src/prn-tenancy';
import { deleteToolGrant, loadToolGrant, putToolGrant, SET_BY_LOOKUP_TIMEOUT_MS, TOOL_POLICIES_CAPABILITY, type ToolGrantDeps } from '../../src/tool-grants';
import { denial, startFakeIam, type FakeIam } from '@paigasus/console-core/testing';

const ORG = '0190a100-0000-7000-8000-00000000000a';
const TEAM = '0190a1b2-0000-7000-8000-0000000000a1';
const PROJECT = '0190a1c3-0000-7000-8000-0000000000a1';
const CALLER_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0';
const OTHER_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e1';
const TEAM_PRN = teamPrn(ORG, TEAM);
const PROJECT_PRN = projectPrn(ORG, PROJECT);

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

const available = (capabilities: string[]): ServiceState => ({ state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1', capabilities }, capabilities });

function deps(mayI: MayI = () => Promise.resolve(true), state: ServiceState = available([TOOL_POLICIES_CAPABILITY]), callerPrn: string | null = CALLER_PRN): ToolGrantDeps {
  const clients = createIamClients({ baseUrl: iam.grpcUrl, token: 'tok-tg' });
  return { toolPolicies: clients.toolPolicies, users: clients.users, callerPrn, mayI, iam: state };
}

const params = { subject: { kind: 'node', prn: PROJECT_PRN } as const, managePrn: TEAM_PRN, writable: true };

describe('loadToolGrant: the label of the saver', () => {
  const ORG_PRN = organizationPrn(ORG);
  const grantBy = (setBy: string) => ({ 'toolPolicies.getToolGrant': () => ({ restricted: true, revision: 2n, setBy }) }) as const;
  const batchCalls = () => iam.callsTo('users.batchGetUsers');
  const ada = { prn: OTHER_PRN, email: 'ada.admin@example.test', displayName: 'Ada Admin', status: 'active' };
  /** IAM names a user only at a scope that covers them (pg_user_directory.rs): the other scopes omit it. */
  const usersCoveredAt = (covered: string[], user = ada) => ({
    'users.batchGetUsers': (req: { scopePrn: string }) => ({ users: covered.includes(req.scopePrn) ? [user] : [] }),
  });
  const mayListAt =
    (allowed: boolean): MayI =>
    (action, prn) =>
      Promise.resolve(action === 'ListMemberships' ? allowed && prn === ORG_PRN : true);

  it('the_caller_is_you_and_no_user_call_and_no_may_call_is_made', async () => {
    iam.setHandlers(grantBy(CALLER_PRN));
    const before = batchCalls().length;
    const mayI = vi.fn<MayI>(() => Promise.resolve(true));
    const view = await loadToolGrant(deps(mayI), params);
    expect(view).toMatchObject({ kind: 'ok', setBy: CALLER_PRN, setByLabel: 'You' });
    expect(batchCalls().length).toBe(before);
    expect(mayI.mock.calls.filter(([action]) => action === 'ListMemberships')).toEqual([]);
  });

  it('an_org_admin_saver_resolves_for_an_org_admin_viewer_at_the_org_scope', async () => {
    iam.setHandlers({ ...grantBy(OTHER_PRN), ...usersCoveredAt([ORG_PRN]) });
    const before = batchCalls().length;
    const view = await loadToolGrant(deps(mayListAt(true)), params);
    expect(view).toMatchObject({ kind: 'ok', setBy: OTHER_PRN, setByLabel: 'Ada Admin' });
    expect(batchCalls().length).toBe(before + 1);
    expect(batchCalls()[before]?.request).toMatchObject({ scopePrn: ORG_PRN, principalPrns: [OTHER_PRN] });
    expect(JSON.stringify(view)).not.toContain('ada.admin@example.test');
  });

  it('a_viewer_without_the_org_right_uses_the_page_scope_and_gets_the_prn', async () => {
    iam.setHandlers({ ...grantBy(OTHER_PRN), ...usersCoveredAt([ORG_PRN]) });
    const before = batchCalls().length;
    expect(await loadToolGrant(deps(mayListAt(false)), params)).toMatchObject({ kind: 'ok', setByLabel: OTHER_PRN });
    expect(batchCalls()[before]?.request).toMatchObject({ scopePrn: PROJECT_PRN });
  });

  it('a_viewer_without_the_org_right_still_gets_a_name_that_the_page_scope_covers', async () => {
    iam.setHandlers({ ...grantBy(OTHER_PRN), ...usersCoveredAt([PROJECT_PRN]) });
    expect(await loadToolGrant(deps(mayListAt(false)), params)).toMatchObject({ setByLabel: 'Ada Admin' });
  });

  it('a_key_is_resolved_at_the_org_of_the_key_scope', async () => {
    iam.setHandlers({ ...grantBy(OTHER_PRN), ...usersCoveredAt([ORG_PRN]) });
    const before = batchCalls().length;
    await loadToolGrant(deps(mayListAt(true)), { subject: { kind: 'key', id: '0190a1b2-0000-7000-8000-0000000000b1' }, managePrn: TEAM_PRN, writable: true });
    expect(batchCalls()[before]?.request).toMatchObject({ scopePrn: ORG_PRN });
  });

  it('a_scope_that_is_not_a_tenancy_prn_is_the_page_scope', async () => {
    iam.setHandlers({ ...grantBy(OTHER_PRN), ...usersCoveredAt(['x']) });
    const before = batchCalls().length;
    await loadToolGrant(deps(), { subject: { kind: 'node', prn: 'not-a-prn' }, managePrn: 'not-a-prn', writable: true });
    expect(batchCalls()[before]?.request).toMatchObject({ scopePrn: 'not-a-prn' });
  });

  it('a_user_that_iam_omits_shows_the_prn', async () => {
    iam.setHandlers({ ...grantBy(OTHER_PRN), ...usersCoveredAt([]) });
    expect(await loadToolGrant(deps(), params)).toMatchObject({ kind: 'ok', setByLabel: OTHER_PRN });
  });

  it('an_empty_display_name_shows_the_prn', async () => {
    iam.setHandlers({ ...grantBy(OTHER_PRN), ...usersCoveredAt([ORG_PRN], { ...ada, displayName: '  ' }) });
    expect(await loadToolGrant(deps(), params)).toMatchObject({ kind: 'ok', setByLabel: OTHER_PRN });
  });

  it.each(['You', 'you', ' YOU '])('a_display_name_equal_to_the_caller_label_shows_the_prn %s', async (displayName) => {
    iam.setHandlers({ ...grantBy(OTHER_PRN), ...usersCoveredAt([ORG_PRN], { ...ada, displayName }) });
    expect(await loadToolGrant(deps(), params)).toMatchObject({ setByLabel: OTHER_PRN });
  });

  it.each([
    ['a_refusal', Code.PermissionDenied, 'forbidden'],
    ['an_unavailable_iam', Code.Unavailable, 'unavailable'],
  ] as const)('%s_shows_the_prn_and_the_page_stays_whole', async (_name, code, reason) => {
    iam.setHandlers({
      ...grantBy(OTHER_PRN),
      'users.batchGetUsers': () => {
        throw denial({ code, reason });
      },
    });
    expect(await loadToolGrant(deps(), params)).toMatchObject({ kind: 'ok', setByLabel: OTHER_PRN, canManage: true });
  });

  it('a_hung_lookup_shows_the_prn_after_the_time_limit', async () => {
    iam.setHandlers({ ...grantBy(OTHER_PRN), 'users.batchGetUsers': () => new Promise(() => undefined) });
    const started = Date.now();
    expect(await loadToolGrant(deps(), params)).toMatchObject({ kind: 'ok', setByLabel: OTHER_PRN, canManage: true });
    expect(Date.now() - started).toBeLessThan(SET_BY_LOOKUP_TIMEOUT_MS + 1500);
  }, 10_000);

  it('a_caller_without_a_known_prn_resolves_the_name', async () => {
    iam.setHandlers({ ...grantBy(CALLER_PRN), ...usersCoveredAt([ORG_PRN], { ...ada, prn: CALLER_PRN, displayName: 'Caller Name' }) });
    expect(await loadToolGrant(deps(undefined, undefined, null), params)).toMatchObject({ setByLabel: 'Caller Name' });
  });

  it('no_grant_means_no_user_call_and_no_may_call', async () => {
    iam.setHandlers({ 'toolPolicies.getToolGrant': () => ({ restricted: false }) });
    const before = batchCalls().length;
    const mayI = vi.fn<MayI>(() => Promise.resolve(true));
    expect(await loadToolGrant(deps(mayI), params)).toMatchObject({ kind: 'ok', setBy: null, setByLabel: null });
    expect(batchCalls().length).toBe(before);
    expect(mayI.mock.calls.filter(([action]) => action === 'ListMemberships')).toEqual([]);
  });
});

describe('loadToolGrant', () => {
  it('makes_no_call_without_the_capability', async () => {
    iam.setHandlers({ 'toolPolicies.getToolGrant': () => ({ restricted: false }) });
    const before = iam.calls.length;
    const mayI = vi.fn<MayI>(() => Promise.resolve(true));
    const view = await loadToolGrant(deps(mayI, available(['iam.audit'])), params);
    expect(view).toEqual({ kind: 'disabled' });
    expect(mayI).not.toHaveBeenCalled();
    expect(iam.calls.length).toBe(before);
  });

  it('asks_manage_at_the_parent_and_read_nothing_at_the_page', async () => {
    iam.setHandlers({ 'toolPolicies.getToolGrant': () => ({ restricted: false }) });
    const asked: [IamAction, string][] = [];
    const before = iam.callsTo('toolPolicies.getToolGrant').length;
    const view = await loadToolGrant(
      deps((action, prn) => {
        asked.push([action, prn]);
        return Promise.resolve(true);
      }),
      params,
    );
    expect(view.kind).toBe('ok');
    expect(asked).toEqual([['ManageToolGrants', TEAM_PRN]]);
    const calls = iam.callsTo('toolPolicies.getToolGrant');
    expect(calls.length).toBe(before + 1);
    const request = calls[before]?.request as { subject: { subject: { case: string; value: string } } };
    expect(request.subject.subject.case).toBe('nodePrn');
    expect(request.subject.subject.value).toBe(PROJECT_PRN);
  });

  it('a_forbidden_get_is_denied', async () => {
    iam.setHandlers({
      'toolPolicies.getToolGrant': () => {
        throw denial({ code: Code.PermissionDenied, reason: 'forbidden' });
      },
    });
    expect(await loadToolGrant(deps(), params)).toEqual({ kind: 'denied' });
  });

  it('a_degraded_get_is_an_error', async () => {
    iam.setHandlers({
      'toolPolicies.getToolGrant': () => {
        throw denial({ code: Code.Unavailable, reason: 'unavailable' });
      },
    });
    const view = await loadToolGrant(deps(), params);
    expect(view.kind).toBe('error');
    if (view.kind === 'error') expect(view.error.presentation).toBe('degraded');
  });

  it('read_only_when_not_writable_even_if_may_manage', async () => {
    iam.setHandlers({ 'toolPolicies.getToolGrant': () => ({ restricted: false }) });
    const view = await loadToolGrant(
      deps(() => Promise.resolve(true)),
      { ...params, writable: false },
    );
    expect(view).toMatchObject({ kind: 'ok', canManage: false });
  });

  it('read_only_when_may_manage_is_false', async () => {
    iam.setHandlers({ 'toolPolicies.getToolGrant': () => ({ restricted: false }) });
    const view = await loadToolGrant(
      deps(() => Promise.resolve(false)),
      params,
    );
    expect(view).toMatchObject({ kind: 'ok', canManage: false });
  });

  it('can_manage_when_writable_and_may_manage', async () => {
    iam.setHandlers({ 'toolPolicies.getToolGrant': () => ({ restricted: false }) });
    expect(await loadToolGrant(deps(), params)).toMatchObject({ kind: 'ok', canManage: true });
  });

  it('enforcement_comes_from_the_grant_answer', async () => {
    iam.setHandlers({ 'toolPolicies.getToolGrant': () => ({ restricted: false, enforcement: ToolGrantEnforcement.NO_TENANT_SET }) });
    const view = await loadToolGrant(deps(), params);
    expect(view).toMatchObject({ kind: 'ok', enforcement: 'no-tenant-set' });
  });

  it('loads_no_other_enforcement_call', async () => {
    iam.setHandlers({ 'toolPolicies.getToolGrant': () => ({ restricted: false }) });
    const settings = iam.callsTo('toolPolicies.getToolPolicySettings').length;
    const set = iam.callsTo('toolPolicies.getToolPolicySet').length;
    await loadToolGrant(deps(), params);
    expect(iam.callsTo('toolPolicies.getToolPolicySettings').length).toBe(settings);
    expect(iam.callsTo('toolPolicies.getToolPolicySet').length).toBe(set);
  });
});

describe('the grant commands', () => {
  const KEY = '0190a1d4-0000-7000-8000-0000000000b1';
  const putDeps = () => ({ toolPolicies: createIamClients({ baseUrl: iam.grpcUrl, token: 'tok-tg' }).toolPolicies });
  const keyGrant = { subjectKind: 'key', subject: KEY } as const;

  it('put_sends_the_names_as_given', async () => {
    iam.setHandlers({ 'toolPolicies.putToolGrant': () => ({ result: { case: 'accepted', value: { revision: 4n } } }) });
    const before = iam.callsTo('toolPolicies.putToolGrant').length;
    await putToolGrant(putDeps(), { grant: keyGrant, expectedRevision: '3', names: ['b', 'a', 'gone.tool'] });
    const calls = iam.callsTo('toolPolicies.putToolGrant');
    expect(calls.length).toBe(before + 1);
    const request = calls[before]?.request as { names: string[]; expectedRevision: bigint; subject: { subject: { case: string; value: string } } };
    expect(request.names).toEqual(['b', 'a', 'gone.tool']);
    expect(request.expectedRevision).toBe(3n);
    expect(request.subject.subject.case).toBe('apiKeyId');
    expect(request.subject.subject.value).toBe(KEY);
  });

  it('an_accepted_put_is_ok', async () => {
    iam.setHandlers({ 'toolPolicies.putToolGrant': () => ({ result: { case: 'accepted', value: { revision: 1n } } }) });
    expect(await putToolGrant(putDeps(), { grant: keyGrant, expectedRevision: '0', names: [] })).toEqual({ ok: true });
  });

  it('a_rejected_answer_is_a_failed_result_with_the_reason', async () => {
    iam.setHandlers({ 'toolPolicies.putToolGrant': () => ({ result: { case: 'rejected', value: { rejections: [{ reason: 'tool-grant-exceeds-parent', message: 'raw' }] } } }) });
    const result = await putToolGrant(putDeps(), { grant: keyGrant, expectedRevision: '0', names: ['a'] });
    expect(result).toMatchObject({ ok: false, error: { presentation: 'invalid-input', rawReason: 'tool-grant-exceeds-parent' } });
  });

  it('the_version_conflict_has_the_conflict_presentation', async () => {
    iam.setHandlers({
      'toolPolicies.putToolGrant': () => {
        throw denial({ code: Code.Aborted, reason: 'tool-policy-version-conflict' });
      },
    });
    const result = await putToolGrant(putDeps(), { grant: keyGrant, expectedRevision: '2', names: ['a'] });
    expect(result).toMatchObject({ ok: false, error: { presentation: 'conflict', reason: ErrorReason.TOOL_POLICY_VERSION_CONFLICT } });
  });

  it('delete_sends_the_expected_revision', async () => {
    iam.setHandlers({ 'toolPolicies.deleteToolGrant': () => ({ result: { case: 'accepted', value: { revision: 8n } } }) });
    const before = iam.callsTo('toolPolicies.deleteToolGrant').length;
    expect(await deleteToolGrant(putDeps(), { grant: { subjectKind: 'node', subject: PROJECT_PRN }, expectedRevision: '7' })).toEqual({ ok: true });
    const calls = iam.callsTo('toolPolicies.deleteToolGrant');
    expect(calls.length).toBe(before + 1);
    const request = calls[before]?.request as { expectedRevision: bigint; subject: { subject: { case: string; value: string } } };
    expect(request.expectedRevision).toBe(7n);
    expect(request.subject.subject.case).toBe('nodePrn');
  });

  it('a_denied_put_is_forbidden', async () => {
    iam.setHandlers({
      'toolPolicies.putToolGrant': () => {
        throw denial({ code: Code.PermissionDenied, reason: 'forbidden' });
      },
    });
    const result = await putToolGrant(putDeps(), { grant: keyGrant, expectedRevision: '0', names: ['a'] });
    expect(result).toMatchObject({ ok: false, error: { presentation: 'forbidden' } });
  });

  it('an_answer_with_no_result_is_generic', async () => {
    const expected = { ok: false, error: { presentation: 'generic', transport: { kind: 'grpc', code: Code.Internal } } };
    iam.setHandlers({ 'toolPolicies.putToolGrant': () => ({}) });
    expect(await putToolGrant(putDeps(), { grant: keyGrant, expectedRevision: '0', names: ['a'] })).toMatchObject(expected);
    iam.setHandlers({ 'toolPolicies.deleteToolGrant': () => ({}) });
    expect(await deleteToolGrant(putDeps(), { grant: keyGrant, expectedRevision: '1' })).toMatchObject(expected);
  });

  it('a_rejected_delete_is_a_failed_result', async () => {
    iam.setHandlers({ 'toolPolicies.deleteToolGrant': () => ({ result: { case: 'rejected', value: { rejections: [{ reason: 'tool-grant-subject-archived', message: 'raw' }] } } }) });
    expect(await deleteToolGrant(putDeps(), { grant: keyGrant, expectedRevision: '1' })).toMatchObject({ ok: false, error: { rawReason: 'tool-grant-subject-archived' } });
  });
});
