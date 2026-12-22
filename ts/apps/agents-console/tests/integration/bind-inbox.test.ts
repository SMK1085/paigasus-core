// SPDX-License-Identifier: Apache-2.0
//
// Bind inbox (SMA-1001): the two Server Actions with the REAL session and clients, a fake agent host
// and a fake IAM.
import { Code, ConnectError } from '@connectrpc/connect';
import { redirect } from 'next/navigation';
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { organizationPrn, principalPrn } from '@paigasus/console-core';
import { agentsError, denial } from '@paigasus/console-core/testing';
import { agentPrn } from '../../lib/agent-prn';
import { setRequestCookies } from '../support/next-headers';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

const { bindInboxAction, checkPrincipalPrnAction, listBindableServiceAccountsAction } = await import('../../app/(console)/orgs/[org]/agents/actions');
const { bindInbox } = await import('../../app/(console)/orgs/[org]/agents/bind-commands');

const ORG = '0190a100-0000-7000-8000-000000000001';
const AGENT = '0190a100-0000-7000-8000-0000000000a1';
const INBOX = '0190a1e0-0000-7000-8000-000000000001';
const ACCOUNT = '0190a1e5-0000-7000-8000-0000000000c1';
const ME = { agentPrn: agentPrn(ORG, AGENT), target: { kind: 'me' } } as const;

type Sent = { agentPrn: string; principalPrn: string };
type ListRequest = { ownerPrn: string; limit: number; offset: bigint };

let env: IntegrationEnv;
let token: string;

beforeAll(async () => {
  env = await startIntegrationEnv();
});
afterAll(async () => {
  await stopIntegrationEnv(env);
});
beforeEach(async () => {
  token = await installSession();
  env.agents.registryCalls.length = 0;
  env.iam.calls.length = 0;
  env.iam.setHandlers({});
  env.agents.setHandlers({
    createInbox: (req) => ({ inbox: { inboxPrn: `prn:pgs:agents::${ORG}:inbox/${INBOX}`, agentPrn: req.agentPrn, principalPrn: req.principalPrn } }),
  });
});

const binds = (): Sent[] => env.agents.registryCalls.filter((call) => call.method === 'CreateInbox').map((call) => call.request as Sent);

describe('bindInboxAction', () => {
  it('binds the PRN of whoAmI for the target `me`', async () => {
    expect(await bindInboxAction(ME)).toEqual({ kind: 'bound', inboxId: INBOX });
    expect(binds()).toEqual([expect.objectContaining({ agentPrn: agentPrn(ORG, AGENT), principalPrn: env.iam.principalPrnFor(token) })]);
  });

  it('ignores a PRN that the browser adds to the target `me`', async () => {
    await bindInboxAction({ ...ME, target: { kind: 'me', prn: principalPrn(ACCOUNT) } } as never);
    expect(binds()[0]?.principalPrn).toBe(env.iam.principalPrnFor(token));
  });

  it('gives `other`, and no CreateInbox, when whoAmI fails', async () => {
    env.iam.setHandlers({
      'authn.whoAmI': () => {
        throw new ConnectError('down', Code.Unavailable);
      },
    });
    expect(await bindInboxAction(ME)).toMatchObject({ kind: 'failure', failure: 'other' });
    expect(binds()).toEqual([]);
  });

  it('gives `other`, and no CreateInbox, when whoAmI names no principal', async () => {
    env.iam.setHandlers({ 'authn.whoAmI': () => ({ principalPrn: '' }) });
    expect(await bindInboxAction(ME)).toMatchObject({ kind: 'failure', failure: 'other' });
    expect(binds()).toEqual([]);
  });

  it('gives relogin, with no call to IAM or to the host, with no session', async () => {
    setRequestCookies({});
    expect(await bindInboxAction(ME)).toEqual({ kind: 'relogin' });
    expect(env.iam.calls).toEqual([]);
    expect(env.agents.registryCalls).toEqual([]);
  });

  // A session that ends between the two reads: currentPrincipal() then calls redirect().
  it('gives relogin, and no redirect, when the caller read redirects', async () => {
    const createInbox = vi.fn();
    const result = await bindInbox({ agent: { createInbox }, currentPrincipal: () => Promise.resolve().then(() => redirect('/auth/login')) }, ME);
    expect(result).toEqual({ kind: 'relogin' });
    expect(createInbox).not.toHaveBeenCalled();
  });

  it('throws any other error of the caller read again', async () => {
    const boom = new Error('defect');
    await expect(bindInbox({ agent: { createInbox: vi.fn() }, currentPrincipal: () => Promise.reject(boom) }, ME)).rejects.toBe(boom);
  });

  it('sends the canonical PRN of a service account, with no whoAmI', async () => {
    expect((await bindInboxAction({ ...ME, target: { kind: 'service-account', prn: `  ${principalPrn(ACCOUNT)} \n` } })).kind).toBe('bound');
    expect(binds()[0]?.principalPrn).toBe(principalPrn(ACCOUNT));
    expect(env.iam.calls).toEqual([]);
  });

  it.each([
    ['text that is no PRN', { ...ME, target: { kind: 'service-account', prn: 'build-bot' } }],
    ['the PRN of an organization', { ...ME, target: { kind: 'service-account', prn: organizationPrn(ORG) } }],
    ['an unknown kind', { ...ME, target: { kind: 'user' } }],
    ['no target', { agentPrn: ME.agentPrn }],
    ['an agent PRN that is not one', { ...ME, agentPrn: organizationPrn(ORG) }],
    ['null', null],
  ])('refuses input with %s, with no call', async (_label, input) => {
    expect(await bindInboxAction(input as never)).toEqual({ kind: 'invalid' });
    expect(env.iam.calls).toEqual([]);
    expect(env.agents.registryCalls).toEqual([]);
  });

  it.each([
    ['inbox-exists', Code.AlreadyExists, { kind: 'failure', failure: 'inbox-exists' }],
    ['agent-archived', Code.FailedPrecondition, { kind: 'failure', failure: 'agent-archived' }],
    ['forbidden', Code.PermissionDenied, { kind: 'failure', failure: 'forbidden' }],
    ['store-unavailable', Code.Unavailable, { kind: 'failure', failure: 'unknown' }],
    ['iam-unavailable', Code.Unavailable, { kind: 'failure', failure: 'other' }],
    ['invalid-token', Code.Unauthenticated, { kind: 'relogin' }],
  ] as const)('maps %s', async (reason, code, expected) => {
    env.agents.setHandlers({
      createInbox: () => {
        throw agentsError(code, reason, 'HOST-MESSAGE-4711');
      },
    });
    const result = await bindInboxAction(ME);
    expect(result).toMatchObject(expected);
    expect(JSON.stringify(result)).not.toContain('HOST-MESSAGE');
  });

  it('gives `unknown` for a lost answer', async () => {
    env.agents.setHandlers({
      createInbox: () => {
        throw new ConnectError('lost', Code.Unavailable);
      },
    });
    expect(await bindInboxAction(ME)).toMatchObject({ kind: 'failure', failure: 'unknown' });
  });

  it('gives `unknown` for an answer with no inbox', async () => {
    env.agents.setHandlers({ createInbox: () => ({}) });
    expect(await bindInboxAction(ME)).toMatchObject({ kind: 'failure', failure: 'unknown' });
  });
});

type Account = { prn: string; name: string; status: string };

const account = (index: number, status = 'active'): Account => ({ prn: principalPrn(`0190a1e5-0000-7000-8000-${index.toString(16).padStart(12, '0')}`), name: `bot-${String(index)}`, status });

/** IAM's offset paging over a fixed set of accounts. */
function serveAccounts(accounts: Account[]): void {
  env.iam.setHandlers({
    'serviceAccounts.listServiceAccounts': (req) => ({ serviceAccounts: accounts.slice(Number(req.offset), Number(req.offset) + req.limit) }),
  });
}

const lists = (): ListRequest[] => env.iam.callsTo('serviceAccounts.listServiceAccounts').map((call) => call.request as ListRequest);

describe('checkPrincipalPrnAction', () => {
  it.each([
    [`  ${principalPrn(ACCOUNT)} `, true],
    ['build-bot', false],
    ['prn:pgs:iam:::principal/not-a-uuid', false],
    [organizationPrn(ORG), false],
  ])('answers for %s', async (prn, expected) => {
    expect(await checkPrincipalPrnAction(prn)).toBe(expected);
    expect(env.iam.calls).toEqual([]);
    expect(env.agents.registryCalls).toEqual([]);
  });
});

describe('listBindableServiceAccountsAction', () => {
  it('reads each page once and keeps the active accounts', async () => {
    const all = Array.from({ length: 450 }, (_, i) => account(i, i % 3 === 0 ? 'active' : 'disabled'));
    serveAccounts(all);
    const result = await listBindableServiceAccountsAction(ORG);
    expect(result).toEqual({ kind: 'ok', accounts: all.filter((a) => a.status === 'active').map(({ prn, name }) => ({ prn, name })), truncated: false });
    expect(lists().map((r) => [r.ownerPrn, r.limit, Number(r.offset)])).toEqual([0, 200, 400].map((offset) => [organizationPrn(ORG), 200, offset]));
  });

  it('gives 200 of 201 active accounts, and says that the list is cut', async () => {
    serveAccounts(Array.from({ length: 201 }, (_, i) => account(i)));
    const result = await listBindableServiceAccountsAction(ORG);
    expect(result).toMatchObject({ kind: 'ok', truncated: true });
    expect(result.kind === 'ok' ? result.accounts : []).toHaveLength(200);
  });

  it('stops at 1000 rows', async () => {
    serveAccounts(Array.from({ length: 1_300 }, (_, i) => account(i, i < 3 ? 'active' : 'disabled')));
    expect(await listBindableServiceAccountsAction(ORG)).toMatchObject({ kind: 'ok', truncated: true });
    expect(lists().map((r) => Number(r.offset))).toEqual([0, 200, 400, 600, 800]);
  });

  it('stops when IAM gives the same page again', async () => {
    const page = Array.from({ length: 200 }, (_, i) => account(i, i === 0 ? 'active' : 'disabled'));
    env.iam.setHandlers({ 'serviceAccounts.listServiceAccounts': () => ({ serviceAccounts: page }) });
    expect(await listBindableServiceAccountsAction(ORG)).toEqual({ kind: 'ok', accounts: [{ prn: page[0]?.prn, name: 'bot-0' }], truncated: true });
    expect(lists()).toHaveLength(2);
  });

  it.each([
    ['forbidden', () => denial({ code: Code.PermissionDenied, reason: 'forbidden' }), { kind: 'forbidden' }],
    ['another error', () => new ConnectError('down', Code.Unavailable), { kind: 'unavailable' }],
    ['a refused token', () => denial({ code: Code.Unauthenticated, reason: 'invalid-token' }), { kind: 'relogin' }],
  ] as const)('gives the result of %s', async (_label, error, expected) => {
    env.iam.setHandlers({
      'serviceAccounts.listServiceAccounts': () => {
        throw error();
      },
    });
    expect(await listBindableServiceAccountsAction(ORG)).toEqual(expected);
  });

  it('makes no call for an organization id that is not a UUID', async () => {
    expect(await listBindableServiceAccountsAction('x')).toEqual({ kind: 'unavailable' });
    expect(env.iam.calls).toEqual([]);
  });

  it('gives relogin, with no call, with no session', async () => {
    setRequestCookies({});
    expect(await listBindableServiceAccountsAction(ORG)).toEqual({ kind: 'relogin' });
    expect(env.iam.calls).toEqual([]);
  });
});
