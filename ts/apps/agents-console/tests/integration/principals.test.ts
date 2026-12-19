// SPDX-License-Identifier: Apache-2.0
//
// lib/principals.ts, with a fake IAM. The label is the email, else the PRN. A failure gives the PRN.
import { Code, ConnectError } from '@connectrpc/connect';
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { organizationPrn } from '@paigasus/console-core';
import { LABEL_TIMEOUT_MS, principalLabels } from '../../lib/principals';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

const ORG = '0190a100-0000-7000-8000-00000000000a';
const P1 = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e1';
const P2 = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e2';

let env: IntegrationEnv;

beforeAll(async () => {
  env = await startIntegrationEnv();
});
afterAll(async () => {
  await stopIntegrationEnv(env);
});
beforeEach(async () => {
  await installSession();
});

describe('principalLabels', () => {
  it('gives the email of a user and the PRN of anyone else, and calls IAM for the scope of the organization', async () => {
    env.iam.setHandlers({ 'users.batchGetUsers': (req) => ({ users: req.principalPrns.includes(P1) ? [{ prn: P1, email: 'a@example.test', displayName: 'A', status: 'active' }] : [] }) });
    const labels = await principalLabels([P1, P2, P1], ORG);
    expect(labels.get(P1)).toBe('a@example.test');
    expect(labels.get(P2)).toBe(P2);
    expect(labels.size).toBe(2);
    const calls = env.iam.callsTo('users.batchGetUsers');
    expect(calls.length).toBeGreaterThan(0);
    expect(calls.at(-1)?.request).toMatchObject({ scopePrn: organizationPrn(ORG), principalPrns: [P1, P2] });
  });

  it('gives the PRN, and does not throw, when IAM fails; the log line holds no PRN', async () => {
    const written: string[] = [];
    vi.spyOn(process.stdout, 'write').mockImplementation((chunk) => {
      written.push(String(chunk));
      return true;
    });
    env.iam.setHandlers({
      'users.batchGetUsers': () => {
        throw new ConnectError(`down ${P1}`, Code.Unavailable);
      },
    });
    const labels = await principalLabels([P1], ORG);
    vi.restoreAllMocks();
    expect(labels.get(P1)).toBe(P1);
    expect(written.join('')).toContain('iam.call_failed');
    expect(written.join('')).not.toContain('prn:pgs');
  });

  it('gives the PRN for a user with an empty email', async () => {
    env.iam.setHandlers({ 'users.batchGetUsers': () => ({ users: [{ prn: P1, email: '', displayName: '', status: 'active' }] }) });
    expect((await principalLabels([P1], ORG)).get(P1)).toBe(P1);
  });

  it('makes no call for an empty list', async () => {
    env.iam.setHandlers({});
    const before = env.iam.callsTo('users.batchGetUsers').length;
    expect((await principalLabels([], ORG)).size).toBe(0);
    expect(env.iam.callsTo('users.batchGetUsers')).toHaveLength(before);
  });

  it('gives the PRN when IAM is slower than the timeout, and does not wait for it', async () => {
    env.iam.setHandlers({
      'users.batchGetUsers': async () => {
        await new Promise((resolve) => setTimeout(resolve, 600));
        return { users: [{ prn: P1, email: 'a@example.test', displayName: 'A', status: 'active' }] };
      },
    });
    const started = Date.now();
    const labels = await principalLabels([P1], ORG, 50);
    expect(labels.get(P1)).toBe(P1);
    expect(Date.now() - started).toBeLessThan(500);
  });

  it('has a default deadline of 2 seconds', () => {
    expect(LABEL_TIMEOUT_MS).toBe(2000);
  });
});
