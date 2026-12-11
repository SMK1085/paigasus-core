// SPDX-License-Identifier: Apache-2.0
//
// Create team (spec § 5.3) and the two membership commands every node page shares. The node PRN
// and the membership id arrive as form fields; IAM checks them, so no command pre-judges.
import { ErrorReason } from '@paigasus/sdk/errors/types';
import { Code } from '@connectrpc/connect';
import { disposeTransports } from '@paigasus/sdk/iam';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { createTeam, createTeamForm } from '../../app/(console)/orgs/[org]/commands';
import {
  attachMembership,
  attachMembershipForm,
  detachMembership,
  detachMembershipForm,
  lookupUserForNode,
  lookupUserInput,
  searchUsersForNode,
  searchUsersInput,
} from '../../app/(console)/orgs/commands';
import { organizationPrn, teamPrn } from '@paigasus/console-core';
import { denial, startFakeIam, type FakeIam } from '@paigasus/console-core/testing';
import { MAX_SEARCH_TEXT } from '../../lib/paging';
import { IDS, callsSince, clientsFor } from './support';

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

const ORG_A = organizationPrn(IDS.orgA);
const TEAM_A1 = teamPrn(IDS.orgA, IDS.teamA1);

describe('createTeam', () => {
  it('creates a team under the organization from the hidden field', async () => {
    iam.setHandlers({ 'tenancy.createTeam': (req: { orgPrn: string; slug: string; name: string }) => ({ team: { prn: TEAM_A1, orgPrn: req.orgPrn, slug: req.slug, name: req.name } }) });
    const calls = callsSince(iam);

    expect(await createTeam({ tenancy: clientsFor(iam).tenancy }, { orgPrn: ORG_A, slug: 'platform', name: 'Platform' })).toEqual({ ok: true });
    expect(calls('tenancy.createTeam').map((call) => call.request)).toEqual([expect.objectContaining({ orgPrn: ORG_A, slug: 'platform', name: 'Platform' })]);
  });

  it("returns IAM's 403 with the correlation id", async () => {
    iam.setHandlers({
      'tenancy.createTeam': () => {
        throw denial({ correlationId: 'corr-create-team' });
      },
    });

    const result = await createTeam({ tenancy: clientsFor(iam).tenancy }, { orgPrn: ORG_A, slug: 'platform', name: 'Platform' });

    if (result.ok) throw new Error('expected a denial');
    expect(result.error.correlationId).toBe('corr-create-team');
  });

  it('refuses a form without the parent PRN', () => {
    expect(createTeamForm.safeParse({ orgPrn: null, slug: 'a', name: 'A' }).success).toBe(false);
  });

  // Minor 11 of the final whole-branch review: orgPrn lacked the .trim() every other PRN field has,
  // so a padded hidden field reached IAM as a malformed PRN, and a whitespace-only one passed min(1).
  it('trims the parent PRN, and refuses one that is only whitespace', () => {
    expect(createTeamForm.safeParse({ orgPrn: `  ${ORG_A}\n`, slug: 'a', name: 'A' }).data?.orgPrn).toBe(ORG_A);
    expect(createTeamForm.safeParse({ orgPrn: '   ', slug: 'a', name: 'A' }).success).toBe(false);
  });
});

describe('attachMembership', () => {
  it('sends the typed principal PRN and the node PRN', async () => {
    iam.setHandlers({ 'tenancy.attachMembership': (req: { principalPrn: string; nodePrn: string }) => ({ membership: { id: IDS.membership, principalPrn: req.principalPrn, nodePrn: req.nodePrn } }) });
    const calls = callsSince(iam);

    expect(await attachMembership({ tenancy: clientsFor(iam).tenancy }, { principalPrn: IDS.principalPrn, nodePrn: ORG_A })).toEqual({ ok: true });
    expect(calls('tenancy.attachMembership').map((call) => call.request)).toEqual([expect.objectContaining({ principalPrn: IDS.principalPrn, nodePrn: ORG_A })]);
  });

  it('returns a duplicate membership as a conflict with its reason', async () => {
    iam.setHandlers({
      'tenancy.attachMembership': () => {
        throw denial({ code: Code.AlreadyExists, reason: 'duplicate-membership', correlationId: 'corr-dup' });
      },
    });

    const result = await attachMembership({ tenancy: clientsFor(iam).tenancy }, { principalPrn: IDS.principalPrn, nodePrn: ORG_A });

    if (result.ok) throw new Error('expected a conflict');
    expect(result.error.presentation).toBe('conflict');
    expect(result.error.reason).toBe(ErrorReason.DUPLICATE_MEMBERSHIP);
  });

  it('trims the principal PRN and refuses an empty one', () => {
    expect(attachMembershipForm.safeParse({ principalPrn: `  ${IDS.principalPrn} `, nodePrn: ORG_A }).data).toEqual({ principalPrn: IDS.principalPrn, nodePrn: ORG_A });
    expect(attachMembershipForm.safeParse({ principalPrn: ' ', nodePrn: ORG_A }).success).toBe(false);
  });
});

describe('detachMembership', () => {
  it('sends the membership id', async () => {
    iam.setHandlers({ 'tenancy.detachMembership': () => ({}) });
    const calls = callsSince(iam);

    expect(await detachMembership({ tenancy: clientsFor(iam).tenancy }, { id: IDS.membership })).toEqual({ ok: true });
    expect(calls('tenancy.detachMembership').map((call) => call.request)).toEqual([expect.objectContaining({ id: IDS.membership })]);
  });

  it("returns IAM's 403 with the correlation id", async () => {
    iam.setHandlers({
      'tenancy.detachMembership': () => {
        throw denial({ correlationId: 'corr-detach' });
      },
    });

    const result = await detachMembership({ tenancy: clientsFor(iam).tenancy }, { id: IDS.membership });

    if (result.ok) throw new Error('expected a denial');
    expect(result.error.presentation).toBe('forbidden');
    expect(result.error.correlationId).toBe('corr-detach');
  });

  it('refuses an empty id', () => {
    expect(detachMembershipForm.safeParse({ id: '' }).success).toBe(false);
  });
});

describe('searchUsersForNode and lookupUserForNode', () => {
  const USER = { prn: IDS.principalPrn, email: 'ann@example.com', displayName: 'Ann Lee', status: 'active' };

  it('searchUsersForNode sends the org PRN of a team node as scope', async () => {
    iam.setHandlers({ 'users.searchUsers': () => ({ users: [USER], nextCursor: '' }) });
    const calls = callsSince(iam);

    const result = await searchUsersForNode({ users: clientsFor(iam).users }, { nodePrn: TEAM_A1, text: 'ann', all: false });

    expect(result).toEqual({ ok: true, value: [USER] });
    expect(calls('users.searchUsers').map((call) => call.request)).toEqual([expect.objectContaining({ query: 'ann', scopePrn: ORG_A, limit: 20 })]);
  });

  it('searchUsersForNode sends no scope when all is true', async () => {
    iam.setHandlers({ 'users.searchUsers': () => ({ users: [], nextCursor: '' }) });
    const calls = callsSince(iam);

    await searchUsersForNode({ users: clientsFor(iam).users }, { nodePrn: TEAM_A1, text: 'ann', all: true });

    expect(calls('users.searchUsers').map((call) => call.request)).toEqual([expect.objectContaining({ query: 'ann', scopePrn: '', limit: 20 })]);
  });

  it('searchUsersForNode answers invalid-input and calls IAM not at all for a node PRN that does not parse', async () => {
    const calls = callsSince(iam);

    const result = await searchUsersForNode({ users: clientsFor(iam).users }, { nodePrn: 'not-a-prn', text: 'ann', all: false });

    if (result.ok) throw new Error('expected invalid input');
    expect(result.error.presentation).toBe('invalid-input');
    expect(calls('users.searchUsers')).toEqual([]);
  });

  it('lookupUserForNode sends the node and the email', async () => {
    iam.setHandlers({ 'users.lookupUserForMembership': () => ({ user: USER }) });
    const calls = callsSince(iam);

    const result = await lookupUserForNode({ users: clientsFor(iam).users }, { nodePrn: TEAM_A1, email: 'ann@example.com' });

    expect(result).toEqual({ ok: true, value: USER });
    expect(calls('users.lookupUserForMembership').map((call) => call.request)).toEqual([expect.objectContaining({ nodePrn: TEAM_A1, email: 'ann@example.com' })]);
  });

  it('lookupUserForNode answers a generic IAM-fault error, not invalid-input, when IAM returns no user', async () => {
    iam.setHandlers({ 'users.lookupUserForMembership': () => ({}) });

    const result = await lookupUserForNode({ users: clientsFor(iam).users }, { nodePrn: TEAM_A1, email: 'ann@example.com' });

    expect(result).toMatchObject({ ok: false, error: { presentation: 'generic', message: 'IAM returned no user.' } });
  });

  it('searchUsersInput trims the text, and refuses a short, long or non-string text and a non-boolean all', () => {
    expect(searchUsersInput.safeParse({ nodePrn: TEAM_A1, text: '  an  ', all: false })).toMatchObject({ success: true, data: { text: 'an' } });
    expect(searchUsersInput.safeParse({ nodePrn: TEAM_A1, text: 'a', all: false }).success).toBe(false);
    expect(searchUsersInput.safeParse({ nodePrn: TEAM_A1, text: 'a'.repeat(MAX_SEARCH_TEXT + 1), all: false }).success).toBe(false);
    expect(searchUsersInput.safeParse({ nodePrn: TEAM_A1, text: 42, all: false }).success).toBe(false);
    expect(searchUsersInput.safeParse({ nodePrn: TEAM_A1, text: 'an', all: 'yes' }).success).toBe(false);
    expect(searchUsersInput.safeParse({ nodePrn: '', text: 'an', all: false }).success).toBe(false);
  });

  it('lookupUserInput trims the email, and refuses a short, long or non-string email', () => {
    expect(lookupUserInput.safeParse({ nodePrn: TEAM_A1, email: ' a@b ' })).toMatchObject({ success: true, data: { email: 'a@b' } });
    expect(lookupUserInput.safeParse({ nodePrn: TEAM_A1, email: 'a@' }).success).toBe(false);
    expect(lookupUserInput.safeParse({ nodePrn: TEAM_A1, email: 'a'.repeat(321) }).success).toBe(false);
    expect(lookupUserInput.safeParse({ nodePrn: TEAM_A1, email: 7 }).success).toBe(false);
  });
});
