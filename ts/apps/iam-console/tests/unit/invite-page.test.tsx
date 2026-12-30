// SPDX-License-Identifier: Apache-2.0
//
// The accept page /iam/invite/<token> (SMA-974 spec § 9.3). The page's accessors are mocked at the lib/console
// and lib/auth boundary, and the test renders the element tree that the page returns. It proves: a token of the
// wrong shape makes no IAM call (Review Focus 1), each failure text of the spec table word for word, the org and
// the team sentence, the mismatch view with "Log out" and no Accept, the page without the capability, the login
// with the token path as returnTo, and that the rendered HTML and the props of the client form hold no token.
import { isValidElement, type ReactElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { Code } from '@connectrpc/connect';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ServiceState } from '@paigasus/discovery/types';
import { denial } from '@paigasus/console-core/testing';

const mocks = vi.hoisted(() => ({
  preview: vi.fn(),
  optionalSession: vi.fn(),
  requireSession: vi.fn(),
  getServiceState: vi.fn(),
}));

vi.mock('../../lib/console', () => ({
  optionalSession: mocks.optionalSession,
  iamClients: () => Promise.resolve({ invitations: { previewInvitation: mocks.preview } }),
  discovery: () => ({ getServiceState: mocks.getServiceState }),
  iamClientsForAction: vi.fn(),
}));
// connection() throws outside a Next request scope.
vi.mock('next/server', async (original) => ({ ...(await original<typeof import('next/server')>()), connection: () => Promise.resolve() }));
vi.mock('../../lib/auth', () => ({ authRuntime: () => Promise.resolve({ basePath: '/iam' }) }));
vi.mock('@paigasus/auth/server', async (original) => ({ ...(await original<typeof import('@paigasus/auth/server')>()), requireSession: mocks.requireSession }));

const { default: InvitePage, metadata } = await import('../../app/(invite)/invite/[token]/page');
const { AcceptForm } = await import('../../app/(invite)/invite/[token]/accept-form');
const { failureText, roleText } = await import('../../app/(invite)/invite/[token]/copy');

const TOKEN = 'Tk_-'.repeat(10) + 'abc';
const ORG_ID = '0190a100-0000-7000-8000-00000000000a';
const TEAM_ID = '0190a1b2-0000-7000-8000-0000000000a1';
const PROJECT_ID = '0190a1c3-0000-7000-8000-0000000000a1';
const ORG_PRN = `prn:pgs:iam:::organization/${ORG_ID}`;
const TEAM_PRN = `prn:pgs:iam::${ORG_ID}:team/${TEAM_ID}`;
const PROJECT_PRN = `prn:pgs:iam::${ORG_ID}:project/${PROJECT_ID}`;

const descriptor = (capabilities: string[]) => ({ service: 'iam', version: '0.8.0', capabilities });
const WITH_LINKS: ServiceState = { state: 'available', service: 'iam', descriptor: descriptor(['iam.invitations', 'iam.invitation.links']), capabilities: ['iam.invitations', 'iam.invitation.links'] };
const WITHOUT_LINKS: ServiceState = { state: 'available', service: 'iam', descriptor: descriptor(['iam.invitations']), capabilities: ['iam.invitations'] };

const SESSION = {
  accessToken: 'access-token-1',
  idTokenClaims: { email: 'other@x.io', name: 'Other' },
  principal: { principalPrn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0', roleGrants: [] },
};

/** 2027-01-04T12:00:00Z. */
const EXPIRES = { seconds: 1_799_064_000n, nanos: 0 };

function preview(overrides: Record<string, unknown> = {}) {
  return {
    nodePrn: ORG_PRN,
    nodeName: 'Acme',
    orgName: '',
    roleKey: 'org_member',
    inviterName: 'Sven Maschek',
    email: 'anna@example.com',
    expiresAt: EXPIRES,
    emailMatches: true,
    ...overrides,
  };
}

function* walk(node: ReactNode): Generator<ReactElement> {
  if (Array.isArray(node)) {
    for (const child of node as ReactNode[]) yield* walk(child);
    return;
  }
  if (!isValidElement(node)) return;
  yield node;
  yield* walk((node.props as { children?: ReactNode }).children);
}

async function visit(token: string = TOKEN): Promise<{ tree: ReactElement; html: string }> {
  const tree = await InvitePage({ params: Promise.resolve({ token }) });
  return { tree, html: renderToStaticMarkup(tree) };
}

/** The text of the HTML without tags, with single spaces. */
const text = (html: string): string => html.replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ');

beforeEach(() => {
  mocks.preview.mockReset();
  mocks.preview.mockResolvedValue(preview());
  mocks.optionalSession.mockReset();
  mocks.optionalSession.mockResolvedValue(SESSION);
  mocks.requireSession.mockReset();
  mocks.requireSession.mockRejectedValue(new Error('NEXT_REDIRECT to the login'));
  mocks.getServiceState.mockReset();
  mocks.getServiceState.mockResolvedValue(WITH_LINKS);
});

const INVALID = 'This link does not work. It was used, cancelled or replaced, or it is wrong. Ask the person who invited you for a new link.';

describe('the accept page (SMA-974 spec § 9.3)', () => {
  it('keeps the page out of the Referer, the search index and a cache of the title', () => {
    expect(metadata).toEqual({ title: 'Invite', referrer: 'no-referrer', robots: { index: false, follow: false } });
  });

  it.each([
    ['a trailing dot', `${TOKEN}.`],
    ['a trailing parenthesis', `${TOKEN})`],
    ['a cut token', TOKEN.slice(0, 42)],
  ])('a_malformed_token_shows_the_invalid_text_and_calls_no_IAM (%s)', async (_label, token) => {
    const { html } = await visit(token);

    expect(text(html)).toContain(INVALID);
    expect(mocks.preview).not.toHaveBeenCalled();
    expect(mocks.getServiceState).not.toHaveBeenCalled();
    expect(mocks.optionalSession).not.toHaveBeenCalled();
  });

  it('sends a person with no session to the login, with the invite path in the return-target cookie', async () => {
    mocks.optionalSession.mockResolvedValue(null);

    await expect(visit()).rejects.toThrow('NEXT_REDIRECT');

    expect(mocks.requireSession).toHaveBeenCalledWith({ basePath: '/iam' }, { returnTo: `/iam/invite/${TOKEN}`, returnToInCookie: true });
    expect(mocks.preview).not.toHaveBeenCalled();
  });

  it('without_the_capability_says_invites_are_not_available', async () => {
    mocks.getServiceState.mockResolvedValue(WITHOUT_LINKS);

    const { html } = await visit();

    expect(text(html)).toContain('Invites are not available.');
    expect(mocks.preview).not.toHaveBeenCalled();
  });

  it('a_degraded_iam_shows_the_degraded_text_not_invites_are_not_available', async () => {
    mocks.getServiceState.mockResolvedValue({ state: 'degraded', service: 'iam', reason: 'unreachable', descriptor: null });

    const { html } = await visit();

    expect(text(html)).toContain('IAM is not available');
    expect(text(html)).toContain('IAM did not answer in time. Try again in a moment.');
    expect(text(html)).not.toContain('Invites are not available.');
    expect(mocks.preview).not.toHaveBeenCalled();
  });

  it('a_session_that_iam_refuses_shows_sign_in_again_and_a_log_out_form', async () => {
    mocks.preview.mockRejectedValue(denial({ code: Code.Unauthenticated, reason: 'unauthenticated' }));

    const { html } = await visit();

    expect(text(html)).toContain('Sign in again to continue.');
    expect(html).toMatch(/<form[^>]*action="\/iam\/auth\/logout"/);
    expect(text(html)).toContain('Log out');
  });

  it('renders_accept_disabled_before_hydration', async () => {
    const { html } = await visit();

    expect(html).toMatch(/<button[^>]*disabled=""[^>]*>Accept<\/button>/);
  });

  it('shows the preview of an organization invite and the Accept form', async () => {
    const { tree, html } = await visit();

    expect(mocks.preview).toHaveBeenCalledWith({ linkToken: TOKEN });
    expect(text(html)).toContain('Join Acme');
    expect(text(html)).toContain('Sven Maschek invited you to the organization Acme as Member.');
    expect(text(html)).toContain('The invite is for anna@example.com. It expires on 4 Jan 2027.');
    expect([...walk(tree)].filter((element) => element.type === AcceptForm)).toHaveLength(1);
  });

  it('shows_the_org_and_the_team_sentence', async () => {
    mocks.preview.mockResolvedValue(preview({ nodePrn: TEAM_PRN, nodeName: 'Platform', orgName: 'Acme', roleKey: 'team_member' }));
    expect(text((await visit()).html)).toContain('Sven Maschek invited you to the team Platform in the organization Acme as Team member.');

    mocks.preview.mockResolvedValue(preview({ nodePrn: PROJECT_PRN, nodeName: 'Web', orgName: 'Acme', roleKey: 'project_admin' }));
    expect(text((await visit()).html)).toContain('Sven Maschek invited you to the project Web in the organization Acme as Project admin.');

    for (const inviterName of ['', ' \t\u00a0 ']) {
      mocks.preview.mockResolvedValue(preview({ inviterName, roleKey: 'org_admin' }));
      expect(text((await visit()).html)).toContain('You are invited to the organization Acme as Admin.');
    }
  });

  it('a_mismatch_shows_log_out_and_no_accept', async () => {
    mocks.preview.mockResolvedValue(preview({ emailMatches: false }));

    const { tree, html } = await visit();

    expect(text(html)).toContain('This invite is for anna@example.com. You are logged in as other@x.io. Log out and log in with the invited email.');
    expect(html).toContain('action="/iam/auth/logout"');
    expect(html).toMatch(/<form[^>]*method="post"[^>]*action="\/iam\/auth\/logout"|<form[^>]*action="\/iam\/auth\/logout"[^>]*method="post"/);
    expect(text(html)).toContain('Log out');
    expect([...walk(tree)].filter((element) => element.type === AcceptForm)).toHaveLength(0);
    expect(html).not.toMatch(/>\s*Accept\s*</);
  });

  const TABLE: readonly (readonly [string, Code, string])[] = [
    ['invitation-invalid', Code.NotFound, INVALID],
    ['invitation-expired', Code.FailedPrecondition, 'This invite expired. Ask the person who invited you for a new link.'],
    ['invitation-email-not-verified', Code.PermissionDenied, 'Your identity provider says that your email is not verified. Verify your email, log in again, and open this link again.'],
    ['invitation-node-archived', Code.FailedPrecondition, 'This organization, team or project is archived. Ask the person who invited you.'],
    ['invitation-inviter-not-permitted', Code.PermissionDenied, 'The person who invited you can no longer give this access. Ask an admin for a new invite.'],
    [
      'invitation-org-membership-required',
      Code.PermissionDenied,
      'You are not in the organization Acme yet, and the person who invited you cannot add you to it. Ask an admin of Acme to invite you to the organization first.',
    ],
  ];

  it.each(TABLE)('shows_each_failure_text_of_the_spec_table (%s)', async (reason, code, expected) => {
    mocks.preview.mockRejectedValue(denial({ code, reason }));

    const { html } = await visit();

    // A preview does not know the org name of a refused invite, so the page uses the text without it.
    expect(text(html)).toContain(reason === 'invitation-org-membership-required' ? failureText(reason, { orgName: null }) : expected);
  });

  it('failureText holds the spec table word for word, the mismatch row included', () => {
    for (const [reason, , expected] of TABLE) expect(failureText(reason as Parameters<typeof failureText>[0], { orgName: 'Acme' })).toBe(expected);
    expect(failureText('invitation-email-mismatch', { orgName: null })).toBe('This invite is for another email. Log out and log in with the invited email.');
    expect(failureText('invitation-org-membership-required', { orgName: null })).toBe(
      'You are not in the organization yet, and the person who invited you cannot add you to it. Ask an admin of the organization to invite you to the organization first.',
    );
  });

  it('roleText gives the label of each invite role, and the key for another one', () => {
    expect(['org_admin', 'org_member', 'team_admin', 'team_member', 'project_admin', 'project_member', 'agent_host'].map(roleText)).toEqual([
      'Admin',
      'Member',
      'Team admin',
      'Team member',
      'Project admin',
      'Project member',
      'agent_host',
    ]);
  });

  it("shows IAM's error, not an invite text, for a refusal that is not about the invite", async () => {
    mocks.preview.mockRejectedValue(denial({ code: Code.PermissionDenied, reason: 'forbidden', correlationId: 'corr-preview' }));

    const { html } = await visit();

    expect(text(html)).toContain('You do not have access');
    expect(text(html)).toContain('corr-preview');
    expect(text(html)).not.toContain(INVALID);
  });

  it('the_rendered_html_holds_the_token_only_in_no_script_or_attribute', async () => {
    for (const answer of [preview(), preview({ emailMatches: false }), preview({ nodePrn: TEAM_PRN, nodeName: 'Platform', orgName: 'Acme', roleKey: 'team_admin' })]) {
      mocks.preview.mockResolvedValue(answer);

      const { tree, html } = await visit();

      expect(html).not.toContain(TOKEN);
      // The props of every element, the client form included, are what Next serializes into the RSC payload.
      for (const element of walk(tree)) {
        const props = { ...(element.props as Record<string, unknown>) };
        delete props['children'];
        expect(JSON.stringify(props, (_key, value: unknown) => (typeof value === 'bigint' ? String(value) : value))).not.toContain(TOKEN);
      }
    }
  });
});
