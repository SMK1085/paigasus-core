// SPDX-License-Identifier: Apache-2.0
//
// SMA-917: loadToolGrant against the fake IAM over real gRPC. The call log is shared by the file,
// so every case compares lengths and never asserts an empty log.
import { Code } from '@connectrpc/connect';
import type { ServiceState } from '@paigasus/discovery/types';
import { disposeTransports } from '@paigasus/sdk/iam';
import { ToolGrantEnforcement } from '@paigasus/sdk/iam/types';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { IamAction, MayI } from '../../src/authorize';
import { createIamClients } from '../../src/iam-clients';
import { projectPrn, teamPrn } from '../../src/prn-tenancy';
import { loadToolGrant, TOOL_POLICIES_CAPABILITY, type ToolGrantDeps } from '../../src/tool-grants';
import { denial, startFakeIam, type FakeIam } from '@paigasus/console-core/testing';

const ORG = '0190a100-0000-7000-8000-00000000000a';
const TEAM = '0190a1b2-0000-7000-8000-0000000000a1';
const PROJECT = '0190a1c3-0000-7000-8000-0000000000a1';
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

function deps(mayI: MayI = () => Promise.resolve(true), state: ServiceState = available([TOOL_POLICIES_CAPABILITY])): ToolGrantDeps {
  return { toolPolicies: createIamClients({ baseUrl: iam.grpcUrl, token: 'tok-tg' }).toolPolicies, mayI, iam: state };
}

const params = { subject: { kind: 'node', prn: PROJECT_PRN } as const, managePrn: TEAM_PRN, writable: true };

describe('loadToolGrant', () => {
  it('makes_no_call_without_the_capability', async () => {
    iam.setHandlers({ 'toolPolicies.getToolGrant': () => ({ restricted: false }) });
    const before = iam.calls.length;
    const view = await loadToolGrant(deps(undefined, available(['iam.audit'])), params);
    expect(view).toEqual({ kind: 'disabled' });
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
