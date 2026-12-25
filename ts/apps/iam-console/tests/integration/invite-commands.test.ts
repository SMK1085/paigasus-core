// SPDX-License-Identifier: Apache-2.0
//
// The loader, the command and the action of the accept page (SMA-974 spec § 9.3, plan D7), over real gRPC to
// the fake IAM. The token travels only in the body of PreviewInvitation and AcceptInvitation. The action reads
// it from the request header that proxy.ts sets, never from the form, and no log line holds it.
import { Code } from '@connectrpc/connect';
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ServiceState } from '@paigasus/discovery/types';
import { sessionExpired } from '@paigasus/console-core';
import { denial, startFakeIam, type FakeIam } from '@paigasus/console-core/testing';
import { disposeTransports } from '@paigasus/sdk/iam';
import { setRequestHeaders } from '../support/next-headers';
import { revalidatedPaths } from '../support/next-cache';
import { IDS, callsSince, clientsFor } from './support';

const action = vi.hoisted(() => ({ clients: vi.fn() }));
vi.mock('../../lib/console', () => ({ iamClientsForAction: action.clients }));

const { loadInvitePage } = await import('../../app/(invite)/invite/[token]/load');
const { acceptInvite } = await import('../../app/(invite)/invite/[token]/commands');
const { acceptInviteAction } = await import('../../app/(invite)/invite/[token]/actions');

let iam: FakeIam;

beforeAll(async () => {
  iam = await startFakeIam();
});

afterAll(async () => {
  disposeTransports();
  await iam.close();
});

const TOKEN = 'Tk_-'.repeat(10) + 'abc';
const ORG_PRN = `prn:pgs:iam:::organization/${IDS.orgA}`;
const TEAM_PRN = `prn:pgs:iam::${IDS.orgA}:team/${IDS.teamA1}`;
const PROJECT_PRN = `prn:pgs:iam::${IDS.orgA}:project/${IDS.projectA1}`;

const descriptor = (capabilities: string[]) => ({ service: 'iam', version: '0.8.0', capabilities });
const WITH_LINKS: ServiceState = { state: 'available', service: 'iam', descriptor: descriptor(['iam.invitation.links']), capabilities: ['iam.invitation.links'] };
const WITHOUT_LINKS: ServiceState = { state: 'available', service: 'iam', descriptor: descriptor(['iam.invitations']), capabilities: ['iam.invitations'] };
const DEGRADED: ServiceState = { state: 'degraded', service: 'iam', reason: 'timeout', descriptor: descriptor(['iam.invitation.links']), capabilities: ['iam.invitation.links'] };

const EXPIRES = { seconds: 1_799_064_000n, nanos: 0 };

const REFUSALS = [
  ['invitation-invalid', Code.NotFound],
  ['invitation-expired', Code.FailedPrecondition],
  ['invitation-email-mismatch', Code.PermissionDenied],
  ['invitation-email-not-verified', Code.PermissionDenied],
  ['invitation-inviter-not-permitted', Code.PermissionDenied],
  ['invitation-org-membership-required', Code.PermissionDenied],
  ['invitation-node-archived', Code.FailedPrecondition],
] as const;

function deps(iamState: ServiceState = WITH_LINKS) {
  return { invitations: clientsFor(iam).invitations, iam: iamState, signedInAs: 'anna@example.com' };
}

beforeEach(() => {
  iam.setHandlers({});
  action.clients.mockReset();
  action.clients.mockImplementation(() => Promise.resolve({ ok: true, value: clientsFor(iam) }));
});

describe('loadInvitePage', () => {
  it.each([`${TOKEN}.`, TOKEN.slice(0, 42), '', 'a/b'])('a_malformed_token_shows_the_invalid_text_and_calls_no_IAM (%j)', async (token) => {
    const calls = callsSince(iam);

    expect(await loadInvitePage(deps(), token)).toEqual({ kind: 'failure', reason: 'invitation-invalid' });
    expect(calls('invitations.previewInvitation')).toHaveLength(0);
  });

  it('answers unavailable with no links capability and makes no call', async () => {
    const calls = callsSince(iam);

    expect(await loadInvitePage(deps(WITHOUT_LINKS), TOKEN)).toEqual({ kind: 'unavailable' });
    expect(calls('invitations.previewInvitation')).toHaveLength(0);
  });

  it('answers degraded, not unavailable, with a degraded IAM and makes no call', async () => {
    const calls = callsSince(iam);

    expect(await loadInvitePage(deps(DEGRADED), TOKEN)).toEqual({ kind: 'degraded' });
    expect(calls('invitations.previewInvitation')).toHaveLength(0);
  });

  it('sends the token in the body and maps a team preview', async () => {
    iam.setHandlers({
      'invitations.previewInvitation': () => ({
        nodePrn: TEAM_PRN,
        nodeName: 'Platform',
        orgName: 'Acme',
        roleKey: 'team_member',
        inviterName: 'Sven Maschek',
        email: 'anna@example.com',
        expiresAt: EXPIRES,
        emailMatches: true,
      }),
    });
    const calls = callsSince(iam);

    const state = await loadInvitePage(deps(), TOKEN);

    expect(calls('invitations.previewInvitation').map((call) => call.request)).toEqual([expect.objectContaining({ linkToken: TOKEN })]);
    expect(state).toEqual({
      kind: 'preview',
      signedInAs: 'anna@example.com',
      preview: {
        level: 'team',
        nodePrn: TEAM_PRN,
        nodeName: 'Platform',
        orgName: 'Acme',
        roleKey: 'team_member',
        inviterName: 'Sven Maschek',
        email: 'anna@example.com',
        expiresAt: '2027-01-04T12:00:00.000Z',
        emailMatches: true,
      },
    });
  });

  it('gives null for an empty org name and an empty inviter name', async () => {
    iam.setHandlers({
      'invitations.previewInvitation': () => ({ nodePrn: ORG_PRN, nodeName: 'Acme', orgName: '', roleKey: 'org_admin', inviterName: '', email: 'a@x.io', expiresAt: EXPIRES, emailMatches: false }),
    });

    const state = await loadInvitePage(deps(), TOKEN);

    expect(state).toMatchObject({ kind: 'preview', preview: { level: 'organization', orgName: null, inviterName: null, emailMatches: false } });
  });

  it.each(REFUSALS)('maps the refusal %s to its failure', async (reason, code) => {
    iam.setHandlers({
      'invitations.previewInvitation': () => {
        throw denial({ code, reason });
      },
    });

    expect(await loadInvitePage(deps(), TOKEN)).toEqual({ kind: 'failure', reason });
  });

  it('keeps any other error as an error', async () => {
    iam.setHandlers({
      'invitations.previewInvitation': () => {
        throw denial({ code: Code.PermissionDenied, reason: 'forbidden' });
      },
    });

    expect(await loadInvitePage(deps(), TOKEN)).toMatchObject({ kind: 'error', error: { presentation: 'forbidden' } });
  });

  it('answers an error for a node PRN that names no organization, team or project', async () => {
    iam.setHandlers({
      'invitations.previewInvitation': () => ({ nodePrn: 'prn:nonsense', nodeName: 'X', orgName: '', roleKey: 'org_member', inviterName: '', email: 'a@x.io', expiresAt: EXPIRES, emailMatches: true }),
    });

    expect(await loadInvitePage(deps(), TOKEN)).toMatchObject({ kind: 'error', error: { presentation: 'generic' } });
  });
});

describe('acceptInvite', () => {
  const commandDeps = () => ({ invitations: clientsFor(iam).invitations, tenancy: clientsFor(iam).tenancy });

  it('a token of the wrong shape, or none, is invitation-invalid with no call', async () => {
    const calls = callsSince(iam);

    for (const token of [null, '', `${TOKEN}.`]) expect(await acceptInvite(commandDeps(), token)).toEqual({ ok: false, reason: 'invitation-invalid' });
    expect(calls('invitations.acceptInvitation')).toHaveLength(0);
  });

  it('success_navigates_to_the_node_page: the org, the team and the project page', async () => {
    iam.setHandlers({ 'invitations.acceptInvitation': () => ({ nodePrn: ORG_PRN }) });
    expect(await acceptInvite(commandDeps(), TOKEN)).toEqual({ ok: true, href: `/iam/orgs/${IDS.orgA}` });

    iam.setHandlers({ 'invitations.acceptInvitation': () => ({ nodePrn: TEAM_PRN }) });
    expect(await acceptInvite(commandDeps(), TOKEN)).toEqual({ ok: true, href: `/iam/orgs/${IDS.orgA}/teams/${IDS.teamA1}` });

    // A project PRN holds no team, so the command reads the team of the project.
    iam.setHandlers({
      'invitations.acceptInvitation': () => ({ nodePrn: PROJECT_PRN }),
      'tenancy.getProject': () => ({ project: { prn: PROJECT_PRN, teamPrn: TEAM_PRN, orgPrn: ORG_PRN, slug: 'web', name: 'Web' } }),
    });
    expect(await acceptInvite(commandDeps(), TOKEN)).toEqual({ ok: true, href: `/iam/orgs/${IDS.orgA}/teams/${IDS.teamA1}/projects/${IDS.projectA1}` });
  });

  it('goes to the org page when the team of a project cannot be read', async () => {
    iam.setHandlers({
      'invitations.acceptInvitation': () => ({ nodePrn: PROJECT_PRN }),
      'tenancy.getProject': () => {
        throw denial({ code: Code.PermissionDenied });
      },
    });

    expect(await acceptInvite(commandDeps(), TOKEN)).toEqual({ ok: true, href: `/iam/orgs/${IDS.orgA}` });
  });

  it.each(REFUSALS)('maps the refusal %s', async (reason, code) => {
    iam.setHandlers({
      'invitations.acceptInvitation': () => {
        throw denial({ code, reason });
      },
    });

    expect(await acceptInvite(commandDeps(), TOKEN)).toEqual({ ok: false, reason });
  });

  it('a_second_accept_shows_the_invalid_text: the first accept wins', async () => {
    let used = false;
    iam.setHandlers({
      'invitations.acceptInvitation': () => {
        if (used) throw denial({ code: Code.NotFound, reason: 'invitation-invalid' });
        used = true;
        return { nodePrn: ORG_PRN };
      },
    });

    expect(await acceptInvite(commandDeps(), TOKEN)).toEqual({ ok: true, href: `/iam/orgs/${IDS.orgA}` });
    expect(await acceptInvite(commandDeps(), TOKEN)).toEqual({ ok: false, reason: 'invitation-invalid' });
  });

  it('an IAM that says the session ended is relogin, any other error is generic', async () => {
    iam.setHandlers({
      'invitations.acceptInvitation': () => {
        throw denial({ code: Code.Unauthenticated, reason: 'unauthenticated' });
      },
    });
    expect(await acceptInvite(commandDeps(), TOKEN)).toEqual({ ok: false, reason: 'relogin' });

    iam.setHandlers({
      'invitations.acceptInvitation': () => {
        throw denial({ code: Code.PermissionDenied, reason: 'forbidden' });
      },
    });
    expect(await acceptInvite(commandDeps(), TOKEN)).toEqual({ ok: false, reason: 'generic' });
  });
});

describe('acceptInviteAction', () => {
  it('the_action_reads_the_token_from_the_header', async () => {
    iam.setHandlers({ 'invitations.acceptInvitation': () => ({ nodePrn: ORG_PRN }) });
    setRequestHeaders({ 'x-paigasus-invite-token': TOKEN });
    const calls = callsSince(iam);

    expect(await acceptInviteAction(null, new FormData())).toEqual({ ok: true, href: `/iam/orgs/${IDS.orgA}` });
    expect(calls('invitations.acceptInvitation').map((call) => call.request)).toEqual([expect.objectContaining({ linkToken: TOKEN })]);
    // The navigation is a full load, so nothing is revalidated.
    expect(revalidatedPaths).toEqual([]);
  });

  it('no header -> reason invitation-invalid and no call, even when the form names a token', async () => {
    iam.setHandlers({ 'invitations.acceptInvitation': () => ({ nodePrn: ORG_PRN }) });
    const calls = callsSince(iam);
    const form = new FormData();
    for (const name of ['token', 'linkToken', 'link_token', 'x-paigasus-invite-token']) form.set(name, TOKEN);

    expect(await acceptInviteAction(null, form)).toEqual({ ok: false, reason: 'invitation-invalid' });
    expect(calls('invitations.acceptInvitation')).toHaveLength(0);
  });

  it('a_missing_session_reloads_the_page: the action answers relogin', async () => {
    action.clients.mockResolvedValue({ ok: false, error: sessionExpired() });
    setRequestHeaders({ 'x-paigasus-invite-token': TOKEN });
    const calls = callsSince(iam);

    expect(await acceptInviteAction(null, new FormData())).toEqual({ ok: false, reason: 'relogin' });
    expect(calls('invitations.acceptInvitation')).toHaveLength(0);
  });

  it('writes no log line that holds the token, when IAM refuses', async () => {
    iam.setHandlers({
      'invitations.acceptInvitation': () => {
        throw denial({ code: Code.NotFound, reason: 'invitation-invalid' });
      },
      'invitations.previewInvitation': () => {
        throw denial({ code: Code.FailedPrecondition, reason: 'invitation-expired' });
      },
    });
    // The headers as proxy.ts sets them for /iam/invite/<token>.
    setRequestHeaders({ 'x-paigasus-invite-token': TOKEN, 'x-paigasus-request-path': '/iam/invite', 'paigasus-correlation-id': 'corr-request' });
    const lines: string[] = [];
    const write = vi.spyOn(process.stdout, 'write').mockImplementation((chunk: string | Uint8Array) => {
      lines.push(String(chunk));
      return true;
    });
    try {
      expect(await acceptInviteAction(null, new FormData())).toEqual({ ok: false, reason: 'invitation-invalid' });
      expect(await loadInvitePage(deps(), TOKEN)).toEqual({ kind: 'failure', reason: 'invitation-expired' });
    } finally {
      write.mockRestore();
    }

    // The control: callIam did write its line, with the path that has no token.
    expect(lines.filter((line) => line.includes('iam.call_failed'))).toHaveLength(2);
    expect(lines.join('')).toContain('/iam/invite');
    expect(lines.join('')).not.toContain(TOKEN);
  });
});
