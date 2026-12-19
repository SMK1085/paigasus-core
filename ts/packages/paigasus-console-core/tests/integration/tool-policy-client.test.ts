// SPDX-License-Identifier: Apache-2.0
//
// SMA-917. IamClients carries a tool policy client, and the fake IAM routes ToolPolicyService.
// An unrouted service also answers Unimplemented, so a rejection alone proves nothing about the
// route. The proof is the call log: the fake records a call only in its own dispatch.
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import { disposeTransports } from '@paigasus/sdk/iam';
import { createIamClients } from '../../src/iam-clients';
import { startFakeIam, type FakeIam } from '../../testing/index';

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

describe('the tool policy client', () => {
  it('an_unscripted_grant_rpc_answers_unimplemented', async () => {
    iam.setHandlers({});
    const before = iam.callsTo('toolPolicies.getToolGrant').length;
    const clients = createIamClients({ baseUrl: iam.grpcUrl, token: 'tok-tp' });

    const error = await clients.toolPolicies.getToolGrant({}).catch((e: unknown) => e);

    expect(ConnectError.from(error).code).toBe(Code.Unimplemented);
    expect(iam.callsTo('toolPolicies.getToolGrant').length).toBe(before + 1);
  });

  it('a_scripted_get_tool_grant_carries_the_correlation_id', async () => {
    iam.setHandlers({ 'toolPolicies.getToolGrant': () => ({ restricted: false }) });
    const before = iam.callsTo('toolPolicies.getToolGrant').length;
    const clients = createIamClients({ baseUrl: iam.grpcUrl, token: 'tok-tp', correlationId: 'corr-1' });

    const answer = await clients.toolPolicies.getToolGrant({});

    expect(answer.restricted).toBe(false);
    const calls = iam.callsTo('toolPolicies.getToolGrant');
    expect(calls.length).toBe(before + 1);
    expect(calls[before]?.correlationId).toBe('corr-1');
  });
});
