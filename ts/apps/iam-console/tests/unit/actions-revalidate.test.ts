// SPDX-License-Identifier: Apache-2.0
//
// What each Server Action revalidates (review, defect 4).
//
// THE DEFECT THIS PINS. `tests/support/next-cache.ts` recorded only the PATH, and `revalidatedPaths`
// was asserted by no test at all — so the second argument, `'layout'`, was covered by nothing below
// the e2e tier. The scope is not decoration: `revalidatePath('/orgs', 'page')` refreshes the one
// route, while `'layout'` refreshes every page under `/orgs`, which is what makes a created team
// appear in the list its parent layout renders. A regression to `'page'`, or a dropped call, now
// reds here.
//
// These tests drive the ACTION, not the command: the command tests in tests/integration/ cover the
// IAM call, and the action shell is the only place `revalidatePath` is named.
import { describe, expect, it, vi } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import { revalidatedPaths } from '../support/next-cache';

const { tenancy, authz, users, outbox, invitations, toolPolicies, failNext } = vi.hoisted(() => {
  let failure: Code | null = null;
  const call = (): Promise<Record<string, never>> => {
    if (failure === null) return Promise.resolve({});
    const code = failure;
    failure = null;
    return Promise.reject(new ConnectError('nope', code));
  };
  return {
    failNext: (code: Code): void => {
      failure = code;
    },
    tenancy: {
      createOrganization: call,
      attachMembership: call,
      detachMembership: call,
      createTeam: call,
      createProject: call,
      renameOrganization: call,
      archiveOrganization: call,
      restoreOrganization: call,
      renameTeam: call,
      archiveTeam: call,
      restoreTeam: call,
      renameProject: call,
      archiveProject: call,
      restoreProject: call,
    },
    // SMA-931: the member actions. `failNext` does not reach these mocks (only the tenancy and outbox calls).
    // A test makes grantRole fail with `mockRejectedValueOnce`, so a second step can fail after the attach
    // succeeded. listRoleGrants answers no grants.
    authz: {
      grantRole: vi.fn<(request: unknown) => Promise<Record<string, never>>>(() => Promise.resolve({})),
      revokeRole: vi.fn<(request: unknown) => Promise<Record<string, never>>>(() => Promise.resolve({})),
      listRoleGrants: vi.fn<(request: unknown) => Promise<{ grants: never[] }>>(() => Promise.resolve({ grants: [] })),
    },
    users: {},
    // SMA-930: `cancelInvitation` is a recording mock, so a test can make it answer `not-found` and count the calls.
    invitations: {
      // SMA-974: an invite answers the invite and the token.
      createInvitation: vi.fn<(request: { nodePrn: string; email: string; roleKey: string }) => Promise<unknown>>(() =>
        Promise.resolve({ invitation: { id: 'inv-1', email: 'new@example.com', expiresAt: { seconds: 1798848000n, nanos: 0 } }, linkToken: 'T'.repeat(43) }),
      ),
      cancelInvitation: vi.fn<(request: { id: string }) => Promise<Record<string, never>>>(() => Promise.resolve({})),
      // SMA-974: a new link answers the invite and the token.
      renewInvitationLink: vi.fn<(request: { id: string }) => Promise<unknown>>(() =>
        Promise.resolve({ invitation: { id: 'inv-1', email: 'new@example.com', expiresAt: { seconds: 1798848000n, nanos: 0 } }, linkToken: 'T'.repeat(43) }),
      ),
    },
    // SMA-917: the tool grant calls answer accepted unless a test says otherwise.
    toolPolicies: {
      putToolGrant: vi.fn<(request: unknown) => Promise<unknown>>(() => Promise.resolve({ result: { case: 'accepted' } })),
      deleteToolGrant: vi.fn<(request: unknown) => Promise<unknown>>(() => Promise.resolve({ result: { case: 'accepted' } })),
    },
    // SMA-629: recording mocks, so a test can count the calls an invalid id must NOT make. SMA-661
    // added bulk replay, which answers a count.
    outbox: {
      replayDeadLetter: vi.fn<(request: { id: string }) => Promise<Record<string, never>>>(call),
      discardDeadLetter: vi.fn<(request: { id: string }) => Promise<Record<string, never>>>(call),
      bulkReplayDeadLetters: vi.fn<(request: { eventType: string; maxRows: bigint }) => Promise<{ replayed: bigint }>>(() => call().then(() => ({ replayed: 3n }))),
    },
  };
});

// SMA-974: the link is built from the public origin of the auth runtime.
const authRuntimeResult = vi.hoisted(() => vi.fn<() => Promise<unknown>>(() => Promise.resolve({ publicOrigin: 'https://console.example.com' })));
vi.mock('../../lib/auth', () => ({ authRuntime: (): Promise<unknown> => authRuntimeResult() }));

// The session read is the one thing an action does before its command, and it needs a Next request
// scope. tests/unit/action-session.test.ts covers that read itself; here it always succeeds.
const currentPrincipalResult = vi.hoisted(() => vi.fn<() => Promise<unknown>>(() => Promise.resolve({ ok: true, value: { prn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0' } })));
vi.mock('../../lib/console', () => ({
  iamClientsForAction: () => Promise.resolve({ ok: true, value: { tenancy, authz, users, outbox, invitations, toolPolicies } }),
  // The server-side caller: the Remove action reads it from here, never from the form.
  currentPrincipal: (): Promise<unknown> => currentPrincipalResult(),
}));

const { addMemberAction, cancelInviteAction, createOrganizationAction, editRolesAction, inviteMemberAction, removeMemberAction, renewLinkAction } = await import('../../app/(console)/orgs/actions');
const { archiveOrganizationAction, createTeamAction, renameOrganizationAction, restoreOrganizationAction } = await import('../../app/(console)/orgs/[org]/actions');
const { archiveTeamAction, createProjectAction, renameTeamAction, restoreTeamAction } = await import('../../app/(console)/orgs/[org]/teams/[team]/actions');
const { archiveProjectAction, renameProjectAction, restoreProjectAction } = await import('../../app/(console)/orgs/[org]/teams/[team]/projects/[project]/actions');
const { inheritToolGrantAction, saveToolGrantAction } = await import('../../app/(console)/orgs/_tools/actions');
const { bulkReplayDeadLettersAction, discardDeadLetterAction, replayDeadLetterAction } = await import('../../app/(console)/dead-letters/actions');

const ORG_PRN = 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000000a';
const TEAM_PRN = 'prn:pgs:iam::0190a100-0000-7000-8000-00000000000a:team/0190a1b2-0000-7000-8000-0000000000a1';
const PROJECT_PRN = 'prn:pgs:iam::0190a100-0000-7000-8000-00000000000a:project/0190a1c3-0000-7000-8000-0000000000a1';
const PRINCIPAL_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0';

function form(fields: Record<string, string>): FormData {
  const data = new FormData();
  for (const [name, value] of Object.entries(fields)) data.append(name, value);
  return data;
}

const rename = (prn: string): Record<string, string> => ({ prn, slug: 'new-slug', name: 'New Name', currentSlug: 'old-slug', currentName: 'Old Name' });

/** Every create and membership action, with a form its zod schema accepts. The paths are basePath-RELATIVE. */
const ACTIONS = [
  ['createOrganizationAction', () => createOrganizationAction(null, form({ slug: 'acme', name: 'Acme' }))],
  ['createTeamAction', () => createTeamAction(null, form({ orgPrn: ORG_PRN, slug: 'platform', name: 'Platform' }))],
  ['createProjectAction', () => createProjectAction(null, form({ teamPrn: TEAM_PRN, slug: 'api', name: 'API' }))],
] as const;

/** The nine lifecycle actions (SMA-630), each with a form its zod schema accepts. */
const LIFECYCLE_ACTIONS = [
  ['renameOrganizationAction', () => renameOrganizationAction(null, form(rename(ORG_PRN)))],
  ['archiveOrganizationAction', () => archiveOrganizationAction(null, form({ prn: ORG_PRN }))],
  ['restoreOrganizationAction', () => restoreOrganizationAction(null, form({ prn: ORG_PRN }))],
  ['renameTeamAction', () => renameTeamAction(null, form(rename(TEAM_PRN)))],
  ['archiveTeamAction', () => archiveTeamAction(null, form({ prn: TEAM_PRN }))],
  ['restoreTeamAction', () => restoreTeamAction(null, form({ prn: TEAM_PRN }))],
  ['renameProjectAction', () => renameProjectAction(null, form(rename(PROJECT_PRN)))],
  ['archiveProjectAction', () => archiveProjectAction(null, form({ prn: PROJECT_PRN }))],
  ['restoreProjectAction', () => restoreProjectAction(null, form({ prn: PROJECT_PRN }))],
] as const;

/** The same nine, each with a form its zod schema refuses (an empty PRN). */
const LIFECYCLE_INVALID = [
  ['renameOrganizationAction', () => renameOrganizationAction(null, form(rename('')))],
  ['archiveOrganizationAction', () => archiveOrganizationAction(null, form({ prn: '' }))],
  ['restoreOrganizationAction', () => restoreOrganizationAction(null, form({ prn: '' }))],
  ['renameTeamAction', () => renameTeamAction(null, form(rename('')))],
  ['archiveTeamAction', () => archiveTeamAction(null, form({ prn: '' }))],
  ['restoreTeamAction', () => restoreTeamAction(null, form({ prn: '' }))],
  ['renameProjectAction', () => renameProjectAction(null, form(rename('')))],
  ['archiveProjectAction', () => archiveProjectAction(null, form({ prn: '' }))],
  ['restoreProjectAction', () => restoreProjectAction(null, form({ prn: '' }))],
] as const;

const LAYOUT_REFRESH = [{ path: '/orgs', type: 'layout' }];

describe('every Server Action revalidates /orgs with the layout scope', () => {
  it.each([...ACTIONS, ...LIFECYCLE_ACTIONS])('%s', async (_name, run) => {
    const result = await run();

    expect(result).toEqual({ ok: true });
    // Strict equality on BOTH arguments: 'layout' is what refreshes the list the parent layout
    // renders, and 'page' would leave a created node invisible until a manual reload.
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  // The other direction: the call is inside `if (result.ok)`, so a refused action must revalidate
  // NOTHING. Without this, an action that revalidated unconditionally would still pass above.
  it.each(ACTIONS)('%s revalidates nothing when IAM refuses', async (_name, run) => {
    failNext(Code.PermissionDenied);

    const result = await run();

    expect(result).toMatchObject({ ok: false });
    expect(revalidatedPaths).toEqual([]);
  });

  // A form zod refuses never reaches IAM, so it revalidates nothing either.
  it('revalidates nothing when the form is invalid', async () => {
    const result = await createOrganizationAction(null, form({ slug: '', name: 'Acme' }));

    expect(result).toMatchObject({ ok: false });
    expect(revalidatedPaths).toEqual([]);
  });
});

// SMA-931 plan D7. The three member actions revalidate after every run of a command, success or
// failure, because a failed second step leaves a write behind. A refused form revalidates nothing.
const MEMBER_FIELDS = { principalPrn: PRINCIPAL_PRN, nodePrn: ORG_PRN };
const MEMBERSHIP_ID = '0190a1d4-0000-7000-8000-0000000000c1';

describe('the member actions', () => {
  it('the member actions revalidate the tenancy layout on success', async () => {
    expect(await addMemberAction(null, form({ ...MEMBER_FIELDS, role: 'member' }))).toEqual({ ok: true });
    expect(await editRolesAction(null, form({ ...MEMBER_FIELDS, selected: 'mcp_user' }))).toEqual({ ok: true });
    expect(await removeMemberAction(null, form({ ...MEMBER_FIELDS, membershipId: MEMBERSHIP_ID }))).toEqual({ ok: true });
    expect(revalidatedPaths).toEqual([...LAYOUT_REFRESH, ...LAYOUT_REFRESH, ...LAYOUT_REFRESH]);
  });

  it('the member actions also revalidate after a failed second step', async () => {
    authz.grantRole.mockRejectedValueOnce(new ConnectError('nope', Code.PermissionDenied));

    const result = await addMemberAction(null, form({ ...MEMBER_FIELDS, role: 'admin' }));

    expect(result).toMatchObject({ ok: false });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  // The caller PRN is the server's: a form field of the same name cannot make a removal a self-removal.
  it('Remove passes the server-side caller PRN, not a form value', async () => {
    const detach = vi.spyOn(tenancy, 'detachMembership');
    const grants = [{ id: 'g1', roleKey: 'org_member', scopePrn: ORG_PRN, principalPrn: PRINCIPAL_PRN }] as never[];
    const otherCaller = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000ff';
    authz.revokeRole.mockClear();

    authz.listRoleGrants.mockResolvedValueOnce({ grants });
    await removeMemberAction(null, form({ ...MEMBER_FIELDS, membershipId: MEMBERSHIP_ID, callerPrn: PRINCIPAL_PRN }));
    // The server caller is the target: detach first.
    expect(detach.mock.invocationCallOrder[0]).toBeLessThan(authz.revokeRole.mock.invocationCallOrder[0] ?? 0);

    detach.mockClear();
    authz.revokeRole.mockClear();
    authz.listRoleGrants.mockResolvedValueOnce({ grants: [{ id: 'g2', roleKey: 'org_member', scopePrn: ORG_PRN, principalPrn: otherCaller }] as never[] });
    await removeMemberAction(null, form({ ...MEMBER_FIELDS, principalPrn: otherCaller, membershipId: MEMBERSHIP_ID, callerPrn: otherCaller }));
    // The form names the target as the caller, but the server caller differs: the spec order stays.
    expect(authz.revokeRole.mock.invocationCallOrder[0]).toBeLessThan(detach.mock.invocationCallOrder[0] ?? 0);
    detach.mockRestore();
  });

  it('Remove refuses and writes nothing when the caller cannot be read', async () => {
    currentPrincipalResult.mockResolvedValueOnce({ ok: false, error: { presentation: 'generic', message: 'session' } });
    const detach = vi.spyOn(tenancy, 'detachMembership');
    authz.revokeRole.mockClear();

    const result = await removeMemberAction(null, form({ ...MEMBER_FIELDS, membershipId: MEMBERSHIP_ID }));

    expect(result).toMatchObject({ ok: false });
    expect(authz.revokeRole).not.toHaveBeenCalled();
    expect(detach).not.toHaveBeenCalled();
    detach.mockRestore();
  });

  it('Remove also revalidates when the detach fails', async () => {
    failNext(Code.PermissionDenied);

    const result = await removeMemberAction(null, form({ ...MEMBER_FIELDS, membershipId: MEMBERSHIP_ID }));

    expect(result).toMatchObject({ ok: false });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('the member actions revalidate nothing after a refused form', async () => {
    const attach = vi.spyOn(tenancy, 'attachMembership');
    const detach = vi.spyOn(tenancy, 'detachMembership');
    for (const mock of [authz.grantRole, authz.revokeRole, authz.listRoleGrants]) mock.mockClear();
    const results = [
      await addMemberAction(null, form({ ...MEMBER_FIELDS, nodePrn: '', role: 'member' })),
      await editRolesAction(null, form({ ...MEMBER_FIELDS, selected: 'x'.repeat(65) })),
      await removeMemberAction(null, form({ ...MEMBER_FIELDS, principalPrn: '', membershipId: '' })),
    ];

    for (const result of results) expect(result).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(attach).not.toHaveBeenCalled();
    expect(detach).not.toHaveBeenCalled();
    expect(authz.grantRole).not.toHaveBeenCalled();
    expect(authz.revokeRole).not.toHaveBeenCalled();
    expect(authz.listRoleGrants).not.toHaveBeenCalled();
    expect(revalidatedPaths).toEqual([]);
    attach.mockRestore();
    detach.mockRestore();
  });

  // R4: a grant-only row posts an empty membershipId. The grants are revoked, and no detach is sent.
  it('Remove of a grant-only principal (membershipId empty) makes no DetachMembership call', async () => {
    const detach = vi.spyOn(tenancy, 'detachMembership');

    const result = await removeMemberAction(null, form({ ...MEMBER_FIELDS, membershipId: '' }));

    expect(result).toEqual({ ok: true });
    expect(detach).not.toHaveBeenCalled();
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
    detach.mockRestore();
  });
});

// SMA-1001. The role lists are repeated form fields, so the action must read every value of them.
describe('editRolesAction', () => {
  const roles = (base: readonly string[], selected: readonly string[], fields: Record<string, string> = MEMBER_FIELDS): FormData => {
    const data = form(fields);
    for (const role of base) data.append('base', role);
    for (const role of selected) data.append('selected', role);
    return data;
  };

  it('grants_every_selected_role_and_revalidates_the_tenancy_layout', async () => {
    authz.grantRole.mockClear();

    expect(await editRolesAction(null, roles([], ['org_member', 'mcp_user']))).toEqual({ ok: true });

    expect(authz.grantRole.mock.calls.map(([request]) => (request as { roleKey: string }).roleKey)).toEqual(['org_member', 'mcp_user']);
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('reads_every_base_value_so_a_kept_role_is_not_granted_again', async () => {
    authz.grantRole.mockClear();
    // The command refuses a save with no change when IAM holds other roles, so IAM holds these two.
    const held = ['org_member', 'mcp_user'].map((roleKey) => ({ id: `g-${roleKey}`, roleKey, scopePrn: ORG_PRN, principalPrn: PRINCIPAL_PRN }));
    authz.listRoleGrants.mockResolvedValueOnce({ grants: held as never[] });

    expect(await editRolesAction(null, roles(['org_member', 'mcp_user'], ['org_member', 'mcp_user']))).toEqual({ ok: true });

    expect(authz.grantRole).not.toHaveBeenCalled();
  });

  it('reads_every_base_value_so_a_cleared_role_is_revoked', async () => {
    authz.revokeRole.mockClear();
    const held = ['org_member', 'mcp_user'].map((roleKey) => ({ id: `g-${roleKey}`, roleKey, scopePrn: ORG_PRN, principalPrn: PRINCIPAL_PRN }));
    authz.listRoleGrants.mockResolvedValueOnce({ grants: held as never[] });

    expect(await editRolesAction(null, roles(['org_member', 'mcp_user'], ['org_member']))).toEqual({ ok: true });

    expect(authz.revokeRole.mock.calls.map(([request]) => request)).toEqual([{ id: 'g-mcp_user' }]);
  });

  it('also_revalidates_after_a_failed_write', async () => {
    authz.grantRole.mockRejectedValueOnce(new ConnectError('nope', Code.PermissionDenied));

    expect(await editRolesAction(null, roles([], ['mcp_user']))).toMatchObject({ ok: false });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('refuses_a_bad_form_and_calls_no_IAM', async () => {
    for (const mock of [authz.grantRole, authz.revokeRole, authz.listRoleGrants]) mock.mockClear();

    const result = await editRolesAction(null, roles([], ['mcp_user'], { ...MEMBER_FIELDS, principalPrn: '' }));

    expect(result).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(authz.listRoleGrants).not.toHaveBeenCalled();
    expect(authz.grantRole).not.toHaveBeenCalled();
    expect(authz.revokeRole).not.toHaveBeenCalled();
    expect(revalidatedPaths).toEqual([]);
  });
});

// SMA-930. The cancel action revalidates after EVERY run of its command, and `not-found` is the case that
// matters: the row is already gone, so the refresh is what removes it from the page.
describe('cancelInviteAction', () => {
  const INVITATION_ID = '0190a1f0-0000-7000-8000-0000000000d1';

  it('cancels_and_revalidates_the_tenancy_layout', async () => {
    invitations.cancelInvitation.mockClear();

    expect(await cancelInviteAction(null, form({ invitationId: INVITATION_ID }))).toEqual({ ok: true });

    expect(invitations.cancelInvitation).toHaveBeenCalledWith({ id: INVITATION_ID });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('still_revalidates_when_the_invite_is_gone', async () => {
    invitations.cancelInvitation.mockRejectedValueOnce(new ConnectError('nope', Code.NotFound));

    const result = await cancelInviteAction(null, form({ invitationId: INVITATION_ID }));

    expect(result).toMatchObject({ ok: false, error: { presentation: 'not-found', message: 'This invite no longer exists. It was cancelled, or the person has logged in.' } });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('still_revalidates_when_IAM_refuses', async () => {
    invitations.cancelInvitation.mockRejectedValueOnce(new ConnectError('nope', Code.PermissionDenied));

    expect(await cancelInviteAction(null, form({ invitationId: INVITATION_ID }))).toMatchObject({ ok: false });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('revalidates_nothing_after_a_refused_form', async () => {
    invitations.cancelInvitation.mockClear();

    expect(await cancelInviteAction(null, form({ invitationId: '' }))).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(invitations.cancelInvitation).not.toHaveBeenCalled();
    expect(revalidatedPaths).toEqual([]);
  });
});

// SMA-930. The invite action revalidates after EVERY run of its command: an invite that IAM refused can
// still have changed the page (a login in between), and the refresh shows it.
describe('inviteMemberAction', () => {
  const fields = { inviteEmail: ' New@Example.com ', nodePrn: TEAM_PRN, role: 'admin' };

  it('invites_with_the_trimmed_email_and_the_level_role_and_revalidates_the_tenancy_layout', async () => {
    invitations.createInvitation.mockClear();

    const result = await inviteMemberAction(null, form(fields));

    expect(result).toEqual({ ok: true, link: `https://console.example.com/iam/invite/${'T'.repeat(43)}`, email: 'new@example.com', expiresAt: '2027-01-02T00:00:00.000Z' });
    expect(invitations.createInvitation).toHaveBeenCalledWith({ nodePrn: TEAM_PRN, email: 'New@Example.com', roleKey: 'team_admin' });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('gives_the_generic_error_when_the_link_cannot_be_built_and_still_revalidates', async () => {
    authRuntimeResult.mockRejectedValueOnce(new Error('no runtime'));

    const result = await inviteMemberAction(null, form(fields));

    expect(result).toMatchObject({ ok: false, error: { presentation: 'generic' } });
    expect(JSON.stringify(result)).not.toContain('T'.repeat(43));
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('still_revalidates_when_IAM_refuses', async () => {
    invitations.createInvitation.mockRejectedValueOnce(new ConnectError('nope', Code.AlreadyExists));

    expect(await inviteMemberAction(null, form(fields))).toMatchObject({ ok: false });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('refuses_an_absent_email_and_calls_no_IAM', async () => {
    invitations.createInvitation.mockClear();

    expect(await inviteMemberAction(null, form({ nodePrn: TEAM_PRN, role: 'member' }))).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(invitations.createInvitation).not.toHaveBeenCalled();
    expect(revalidatedPaths).toEqual([]);
  });

  it('refuses_a_form_with_no_role', async () => {
    invitations.createInvitation.mockClear();

    expect(await inviteMemberAction(null, form({ inviteEmail: 'a@b.c', nodePrn: TEAM_PRN }))).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(invitations.createInvitation).not.toHaveBeenCalled();
  });
});

// SMA-630 spec § 4.4. For a lifecycle action a `forbidden` or `conflict` refusal often means that
// the page is stale, so these also refresh. `invalid-input` does not.
describe('the nine lifecycle actions also revalidate on forbidden and conflict', () => {
  it.each(LIFECYCLE_ACTIONS)('%s revalidates when IAM answers forbidden', async (_name, run) => {
    failNext(Code.PermissionDenied);

    const result = await run();

    expect(result).toMatchObject({ ok: false, error: { presentation: 'forbidden' } });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it.each(LIFECYCLE_ACTIONS)('%s revalidates when IAM answers conflict', async (_name, run) => {
    failNext(Code.AlreadyExists);

    const result = await run();

    expect(result).toMatchObject({ ok: false, error: { presentation: 'conflict' } });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it.each(LIFECYCLE_ACTIONS)('%s revalidates nothing when IAM answers invalid-input', async (_name, run) => {
    failNext(Code.InvalidArgument);

    const result = await run();

    expect(result).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(revalidatedPaths).toEqual([]);
  });

  it.each(LIFECYCLE_INVALID)('%s revalidates nothing when the form is invalid', async (_name, run) => {
    const result = await run();

    expect(result).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(revalidatedPaths).toEqual([]);
  });
});

// SMA-629 spec § 6.4. The two dead-letter actions refresh the ONE page, on ok and on not-found (the
// row is stale), and never on forbidden: the refreshed list read would call forbidden() and replace
// the inline error with the 403 view.
const DEAD_LETTER_ID = '0190a1f0-0000-7000-8000-0000000000d1';
const PAGE_REFRESH = [{ path: '/dead-letters', type: 'page' }];
const DEAD_LETTER_ACTIONS = [
  ['replayDeadLetterAction', (id: string) => replayDeadLetterAction(null, form({ id })), outbox.replayDeadLetter],
  ['discardDeadLetterAction', (id: string) => discardDeadLetterAction(null, form({ id })), outbox.discardDeadLetter],
] as const;

describe('the two dead-letter actions', () => {
  it.each(DEAD_LETTER_ACTIONS)('%s sends the trimmed id and refreshes the page on a success', async (_name, run, rpc) => {
    const result = await run(` ${DEAD_LETTER_ID} `);

    expect(result).toEqual({ ok: true });
    expect(rpc.mock.calls.at(-1)?.[0]).toEqual({ id: DEAD_LETTER_ID });
    expect(revalidatedPaths).toEqual(PAGE_REFRESH);
  });

  it.each(DEAD_LETTER_ACTIONS)('%s refreshes the page when IAM answers not-found', async (_name, run) => {
    failNext(Code.NotFound);

    const result = await run(DEAD_LETTER_ID);

    expect(result).toMatchObject({ ok: false, error: { presentation: 'not-found' } });
    expect(revalidatedPaths).toEqual(PAGE_REFRESH);
  });

  it.each(DEAD_LETTER_ACTIONS)('%s refreshes nothing when IAM answers forbidden', async (_name, run) => {
    failNext(Code.PermissionDenied);

    const result = await run(DEAD_LETTER_ID);

    expect(result).toMatchObject({ ok: false, error: { presentation: 'forbidden' } });
    expect(revalidatedPaths).toEqual([]);
  });

  it.each(DEAD_LETTER_ACTIONS)('%s refreshes nothing when IAM is degraded', async (_name, run) => {
    failNext(Code.Unavailable);

    const result = await run(DEAD_LETTER_ID);

    expect(result).toMatchObject({ ok: false, error: { presentation: 'degraded' } });
    expect(revalidatedPaths).toEqual([]);
  });

  // § 7.3: this check belongs at the action level, because the command does not validate.
  it.each(DEAD_LETTER_ACTIONS)('%s refuses an id that is not a UUID and makes ZERO IAM calls', async (_name, run, rpc) => {
    const before = rpc.mock.calls.length;

    const result = await run('not-a-uuid');

    expect(result).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(rpc.mock.calls.length).toBe(before);
    expect(revalidatedPaths).toEqual([]);
  });
});

// SMA-661 spec § 6.5, § 6.6 and AC 1. The action parses the form, so a bulk replay with no valid
// max_rows never reaches IAM. On a success it refreshes the one page; on a failure it refreshes
// nothing (bulk replay never answers not-found).
const bulkForm = (fields: Record<string, string>): FormData => form({ eventType: '', parkedFrom: '', parkedTo: '', ...fields });

describe('the bulk-replay action', () => {
  it('sends the budget as a bigint and the canonical bound, answers the count, and refreshes the page', async () => {
    const result = await bulkReplayDeadLettersAction(null, bulkForm({ maxRows: '500', parkedFrom: '2026-09-19 00:00Z' }));

    expect(result).toEqual({ ok: true, replayed: 3 });
    expect(outbox.bulkReplayDeadLetters.mock.calls.at(-1)?.[0]).toMatchObject({ eventType: '', maxRows: 500n, parkedFrom: { seconds: 1_789_776_000n, nanos: 0 } });
    expect(revalidatedPaths).toEqual(PAGE_REFRESH);
  });

  it.each<[string, Record<string, string>]>([
    ['no maxRows field at all', {}],
    ['an empty maxRows', { maxRows: '' }],
    ['zero', { maxRows: '0' }],
    ['one past the ceiling', { maxRows: '10001' }],
    ['a hexadecimal budget', { maxRows: '0x10' }],
    ['a fractional budget', { maxRows: '7.5' }],
    ['a parked bound with no zone', { maxRows: '5', parkedFrom: '2026-09-19T00:00:00' }],
  ])('refuses %s as invalid input and makes ZERO IAM calls (AC 1)', async (_label, fields) => {
    const before = outbox.bulkReplayDeadLetters.mock.calls.length;

    const result = await bulkReplayDeadLettersAction(null, bulkForm(fields));

    expect(result).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(outbox.bulkReplayDeadLetters.mock.calls.length).toBe(before);
    expect(revalidatedPaths).toEqual([]);
  });

  it('refreshes nothing when IAM answers forbidden', async () => {
    failNext(Code.PermissionDenied);

    const result = await bulkReplayDeadLettersAction(null, bulkForm({ maxRows: '5' }));

    expect(result).toMatchObject({ ok: false, error: { presentation: 'forbidden' } });
    expect(revalidatedPaths).toEqual([]);
  });
});

// SMA-917. The Tools panel depends on a page refresh after EVERY IAM answer except relogin: after a
// rejection and after a version conflict the page must show the current data. A form check failure
// refreshes nothing, because the action made no IAM call and the page has nothing new.
const TOOL_FIELDS = { subjectKind: 'node', subject: TEAM_PRN, expectedRevision: '3' };
const TOOL_ACTIONS = [
  ['saveToolGrantAction', saveToolGrantAction, toolPolicies.putToolGrant, (fields: Record<string, string>) => form({ ...TOOL_FIELDS, ...fields, names: 'files.read' })],
  ['inheritToolGrantAction', inheritToolGrantAction, toolPolicies.deleteToolGrant, (fields: Record<string, string>) => form({ ...TOOL_FIELDS, ...fields })],
] as const;

describe.each(TOOL_ACTIONS)('%s', (_name, action, rpc, build) => {
  it('revalidates after a success', async () => {
    expect(await action(null, build({}))).toEqual({ ok: true });
    expect(rpc).toHaveBeenCalledTimes(1);
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('revalidates after an iam rejection', async () => {
    rpc.mockResolvedValueOnce({ result: { case: 'rejected', value: { rejections: [{ reason: 'tool-grant-exceeds-parent', message: 'x' }] } } });
    const result = await action(null, build({}));
    expect(result).toMatchObject({ ok: false, error: { presentation: 'invalid-input', rawReason: 'tool-grant-exceeds-parent' } });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('revalidates after a version conflict', async () => {
    rpc.mockRejectedValueOnce(new ConnectError('stale', Code.Aborted));
    const result = await action(null, build({}));
    expect(result).toMatchObject({ ok: false, error: { presentation: 'conflict' } });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('does not revalidate after relogin', async () => {
    rpc.mockRejectedValueOnce(new ConnectError('no session', Code.Unauthenticated));
    const result = await action(null, build({}));
    expect(result).toMatchObject({ ok: false, error: { presentation: 'relogin' } });
    expect(revalidatedPaths).toEqual([]);
  });

  // Every IAM answer except relogin refreshes the page, whatever its presentation. A gRPC error
  // with no error detail has rawReason null, and it must refresh as well.
  it.each<[string, Code]>([
    ['PermissionDenied', Code.PermissionDenied],
    ['Unavailable', Code.Unavailable],
    ['InvalidArgument without a detail', Code.InvalidArgument],
    ['FailedPrecondition without a detail', Code.FailedPrecondition],
  ])('revalidates after a %s answer', async (_label, code) => {
    rpc.mockRejectedValueOnce(new ConnectError('refused', code));
    const result = await action(null, build({}));
    expect(result).toMatchObject({ ok: false });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('revalidates after an unusable answer (no result case)', async () => {
    rpc.mockResolvedValueOnce({ result: { case: undefined } });
    const result = await action(null, build({}));
    expect(result).toMatchObject({ ok: false });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('revalidates after a rejection with an unknown reason', async () => {
    rpc.mockResolvedValueOnce({ result: { case: 'rejected', value: { rejections: [{ reason: 'a-reason-from-the-future', message: 'x' }] } } });
    const result = await action(null, build({}));
    expect(result).toMatchObject({ ok: false });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  // The intent: a form the action itself refuses makes no IAM call and refreshes nothing.
  it('makes no IAM call and does not revalidate after a form check failure', async () => {
    const before = rpc.mock.calls.length;
    const result = await action(null, build({ expectedRevision: 'abc' }));
    expect(result).toMatchObject({ ok: false });
    expect(rpc.mock.calls.length).toBe(before);
    expect(revalidatedPaths).toEqual([]);
  });
});

// SMA-974. The renew action revalidates after EVERY run of its command: `not-found` removes the row, and a
// success changes the "Link" column.
describe('renewLinkAction', () => {
  const INVITATION_ID = '0190a1f0-0000-7000-8000-0000000000d1';

  it('gives_the_link_and_revalidates_the_tenancy_layout', async () => {
    invitations.renewInvitationLink.mockClear();

    const result = await renewLinkAction(null, form({ invitationId: INVITATION_ID }));

    expect(result).toEqual({ ok: true, link: `https://console.example.com/iam/invite/${'T'.repeat(43)}`, email: 'new@example.com', expiresAt: '2027-01-02T00:00:00.000Z' });
    expect(invitations.renewInvitationLink).toHaveBeenCalledWith({ id: INVITATION_ID });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('gives_the_generic_error_when_the_link_cannot_be_built_and_still_revalidates', async () => {
    authRuntimeResult.mockRejectedValueOnce(new Error('no runtime'));

    const result = await renewLinkAction(null, form({ invitationId: INVITATION_ID }));

    expect(result).toMatchObject({ ok: false, error: { presentation: 'generic' } });
    expect(JSON.stringify(result)).not.toContain('T'.repeat(43));
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('on_not_found_gives_the_gone_text_and_revalidates', async () => {
    invitations.renewInvitationLink.mockRejectedValueOnce(new ConnectError('nope', Code.NotFound));

    const result = await renewLinkAction(null, form({ invitationId: INVITATION_ID }));

    expect(result).toMatchObject({ ok: false, error: { presentation: 'not-found', message: 'This invite no longer exists. It was cancelled, or the person has logged in.' } });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('still_revalidates_when_IAM_refuses', async () => {
    invitations.renewInvitationLink.mockRejectedValueOnce(new ConnectError('nope', Code.PermissionDenied));

    expect(await renewLinkAction(null, form({ invitationId: INVITATION_ID }))).toMatchObject({ ok: false });
    expect(revalidatedPaths).toEqual(LAYOUT_REFRESH);
  });

  it('revalidates_nothing_after_a_refused_form', async () => {
    invitations.renewInvitationLink.mockClear();

    expect(await renewLinkAction(null, form({ invitationId: '' }))).toMatchObject({ ok: false, error: { presentation: 'invalid-input' } });
    expect(invitations.renewInvitationLink).not.toHaveBeenCalled();
    expect(revalidatedPaths).toEqual([]);
  });
});
