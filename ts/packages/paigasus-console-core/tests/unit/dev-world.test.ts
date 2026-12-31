// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it, vi } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import { InvitationState, NodeStatus } from '@paigasus/sdk/iam/types';
import { DEV_GATEWAY_DESCRIPTOR, DEV_IAM_DESCRIPTOR, devWorld } from '../../testing/index';

/**
 * Every method the two consoles reach. The fake answers `Unimplemented` for anything absent, so a
 * missing key is a broken page rather than a failing assertion somewhere else.
 */
const REQUIRED = [
  'authn.introspect',
  'authz.isAuthorized',
  'authz.listRoleGrants',
  'authz.grantRole',
  'authz.revokeRole',
  'authz.listPolicies',
  'tenancy.getOrganization',
  'tenancy.getTeam',
  'tenancy.getProject',
  'tenancy.listOrganizations',
  'tenancy.listTeams',
  'tenancy.listProjects',
  'tenancy.listMemberships',
  'tenancy.createOrganization',
  'tenancy.createTeam',
  'tenancy.createProject',
  'tenancy.renameOrganization',
  'tenancy.renameTeam',
  'tenancy.renameProject',
  'tenancy.archiveOrganization',
  'tenancy.archiveTeam',
  'tenancy.archiveProject',
  'tenancy.restoreOrganization',
  'tenancy.restoreTeam',
  'tenancy.restoreProject',
  'tenancy.attachMembership',
  'tenancy.detachMembership',
  'audit.listAuditEntries',
  'users.findUserByEmail',
  'outbox.listDeadLetters',
  'outbox.replayDeadLetter',
  'outbox.discardDeadLetter',
  'models.putModelCredential',
  'models.replaceModelCredentialSecret',
  'models.deleteModelCredential',
  'models.listModelCredentials',
  'models.putModel',
  'models.deleteModel',
  'models.listModels',
  'models.putModelGrant',
  'models.deleteModelGrant',
  'models.listModelGrants',
  'models.listAvailableModels',
] as const;

const DEV_PRINCIPAL_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d001';

describe('devWorld', () => {
  it('scripts every method the consoles reach', () => {
    const handlers = devWorld();
    for (const method of REQUIRED) expect(Object.keys(handlers)).toContain(method);
  });

  // SMA-1118. The user page of the IAM console reads the identities by email, and the memberships by principal.
  it('answers the user page: one identity for the dev user, and a membership with a node', () => {
    const handlers = devWorld();
    const { users } = handlers['users.batchGetUsers']?.({ principalPrns: [DEV_PRINCIPAL_PRN] } as never, {} as never) as { users: { prn: string; email: string }[] };
    const user = users[0]!;
    const found = handlers['users.findUserByEmail']?.({ email: user.email } as never, {} as never) as { user: { prn: string; externalIdentities: unknown[] } };
    expect(found.user.prn).toBe(user.prn);
    expect(found.user.externalIdentities).toHaveLength(1);
    expect(() => handlers['users.findUserByEmail']?.({ email: 'nobody@example.test' } as never, {} as never)).toThrowError(ConnectError);
    const { memberships } = handlers['tenancy.listMemberships']?.({ filter: { case: 'principalPrn', value: user.prn } } as never, {} as never) as { memberships: { nodePrn: string }[] };
    expect(memberships[0]?.nodePrn).toMatch(/^prn:pgs:iam:::organization\//);
  });

  // SMA-1019. One key, one model and one grant, so the Models page shows a row in each section.
  it('seeds one vendor key, one model and one grant, and reports iam.models', async () => {
    const handlers = devWorld();
    const org = (handlers['tenancy.listOrganizations']?.({} as never, {} as never) as { organizations: { prn: string }[] }).organizations[0]!.prn;
    const keys = (await handlers['models.listModelCredentials']?.({ scopePrn: org } as never, {} as never)) as { credentials: unknown[] };
    const models = (await handlers['models.listModels']?.({ scopePrn: org } as never, {} as never)) as { models: unknown[] };
    const grants = (await handlers['models.listModelGrants']?.({ subject: { case: 'ownerScopePrn', value: org } } as never, {} as never)) as { grants: unknown[] };
    expect(keys.credentials).toHaveLength(1);
    expect(models.models).toHaveLength(1);
    expect(grants.grants).toHaveLength(1);
    expect(DEV_IAM_DESCRIPTOR.capabilities).toContain('iam.models');
  });

  it('has no key that is not an RPC in the handler map', () => {
    expect(Object.keys(devWorld())).not.toContain('secrets');
  });

  it('knows the nodes that a person creates in the dev stack', async () => {
    const handlers = devWorld();
    const org = (handlers['tenancy.listOrganizations']?.({} as never, {} as never) as { organizations: { prn: string }[] }).organizations[0]!.prn;
    const made = handlers['tenancy.createTeam']?.({ orgPrn: org, slug: 'new', name: 'New' } as never, {} as never) as { team: { prn: string } };
    expect(await handlers['models.listModels']?.({ scopePrn: made.team.prn } as never, {} as never)).toEqual({ models: [] });
  });

  it('leaves serviceInfo.getServiceInfo unscripted, so the gRPC answer stays tied to setServiceInfo()', () => {
    // fake-iam.ts's dispatch() always prefers a scripted handler over defaults(), so scripting
    // this method here would freeze the gRPC answer at whatever this map returned — even after a
    // later setServiceInfo() call moved the HTTP answer, breaking the fake's documented contract
    // that a descriptor change updates both answers (fake-iam.ts:130-134). Leaving the key absent
    // lets defaults() keep serving the mutable descriptor. Do not re-add this key.
    const handlers = devWorld();
    expect(Object.keys(handlers)).not.toContain('serviceInfo.getServiceInfo');
  });

  it('scripts authn.whoAmI with the same dev principal as authn.introspect, so the console sees its scopes', () => {
    const handlers = devWorld();
    expect(Object.keys(handlers)).toContain('authn.whoAmI');
    expect(handlers['authn.whoAmI']?.({} as never, {} as never)).toEqual(handlers['authn.introspect']?.({ token: 't' } as never, {} as never));
  });

  it('allows every action, so a dev session is never denied', () => {
    const handlers = devWorld();
    const isAuthorized = handlers['authz.isAuthorized'];
    expect(isAuthorized).toBeDefined();
    expect(isAuthorized?.({ action: 'ArchiveProject' } as never, {} as never)).toMatchObject({ allowed: true });
  });

  it('marks every node ACTIVE — without a status every row reads "Status unknown"', () => {
    const handlers = devWorld();
    const listed = handlers['tenancy.listOrganizations']?.({} as never, {} as never) as { organizations: { prn: string; status: number; effectiveStatus: number }[] };
    expect(listed.organizations.length).toBeGreaterThan(0);
    for (const organization of listed.organizations) {
      expect(organization.status).toEqual(NodeStatus.ACTIVE);
      expect(organization.effectiveStatus).toEqual(NodeStatus.ACTIVE);
    }
    const listedTeams = handlers['tenancy.listTeams']?.({ orgPrn: listed.organizations[0]?.prn } as never, {} as never) as { teams: { prn: string }[] };
    const team = handlers['tenancy.getTeam']?.({ prn: listedTeams.teams[0]?.prn } as never, {} as never) as { team: { status: number; effectiveStatus: number } };
    expect(team.team.status).toEqual(NodeStatus.ACTIVE);
    expect(team.team.effectiveStatus).toEqual(NodeStatus.ACTIVE);
    const listedProjects = handlers['tenancy.listProjects']?.({ teamPrn: listedTeams.teams[0]?.prn } as never, {} as never) as { projects: { prn: string }[] };
    const project = handlers['tenancy.getProject']?.({ prn: listedProjects.projects[0]?.prn } as never, {} as never) as { project: { status: number; effectiveStatus: number } };
    expect(project.project.status).toEqual(NodeStatus.ACTIVE);
    expect(project.project.effectiveStatus).toEqual(NodeStatus.ACTIVE);
  });

  it('keeps the invites of a developer: create lists them and cancel removes them (SMA-930)', () => {
    const handlers = devWorld();
    const nodePrn = 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000d002';
    const created = handlers['invitations.createInvitation']?.({ nodePrn, email: ' New@Example.com ', roleKey: 'org_member' } as never, {} as never) as { invitation: { id: string; email: string } };
    expect(created.invitation.email).toBe('New@Example.com');
    const listed = handlers['invitations.listInvitations']?.({ nodePrn } as never, {} as never) as { invitations: { id: string }[] };
    expect(listed.invitations.map((invite) => invite.id)).toEqual([created.invitation.id]);
    expect(() => handlers['invitations.createInvitation']?.({ nodePrn, email: 'new@example.com', roleKey: 'org_member' } as never, {} as never)).toThrow();
    void handlers['invitations.cancelInvitation']?.({ id: created.invitation.id } as never, {} as never);
    expect((handlers['invitations.listInvitations']?.({ nodePrn } as never, {} as never) as { invitations: unknown[] }).invitations).toEqual([]);
    expect(() => handlers['invitations.cancelInvitation']?.({ id: created.invitation.id } as never, {} as never)).toThrow();
  });

  it('replaces an expired invite and still refuses a live one (SMA-930)', () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(new Date('2027-01-01T00:00:00Z'));
      const handlers = devWorld();
      const nodePrn = 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000d002';
      const create = () => handlers['invitations.createInvitation']?.({ nodePrn, email: 'new@example.com', roleKey: 'org_member' } as never, {} as never) as { invitation: { id: string } };
      const first = create();
      // A live row (day 13) still gives `invitation-already-exists`.
      vi.setSystemTime(new Date('2027-01-14T00:00:00Z'));
      expect(create).toThrow();
      // An expired row (day 15) is replaced.
      vi.setSystemTime(new Date('2027-01-16T00:00:00Z'));
      const second = create();
      expect(second.invitation.id).not.toBe(first.invitation.id);
      const listed = handlers['invitations.listInvitations']?.({ nodePrn } as never, {} as never) as { invitations: { id: string }[] };
      expect(listed.invitations.map((invite) => invite.id)).toEqual([second.invitation.id]);
    } finally {
      vi.useRealTimers();
    }
  });

  it('lists a pending invite as pending and an expired one as expired (SMA-930)', () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(new Date('2027-01-01T00:00:00Z'));
      const handlers = devWorld();
      const nodePrn = 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000d002';
      void handlers['invitations.createInvitation']?.({ nodePrn, email: 'new@example.com', roleKey: 'org_member' } as never, {} as never);
      const states = () => (handlers['invitations.listInvitations']?.({ nodePrn } as never, {} as never) as { invitations: { state: InvitationState }[] }).invitations.map((invite) => invite.state);
      expect(states()).toEqual([InvitationState.PENDING]);
      vi.setSystemTime(new Date('2027-01-16T00:00:00Z'));
      expect(states()).toEqual([InvitationState.EXPIRED]);
    } finally {
      vi.useRealTimers();
    }
  });

  it('makes a link with each invite, and the first accept wins (SMA-974)', () => {
    const handlers = devWorld();
    const nodePrn = 'prn:pgs:iam:::organization/0190a1d4-0000-7000-8000-00000000d001';
    const created = handlers['invitations.createInvitation']?.({ nodePrn, email: 'link@example.com', roleKey: 'org_member' } as never, {} as never) as {
      invitation: { id: string; hasLink: boolean };
      linkToken: string;
    };
    expect(created.linkToken).toMatch(/^[A-Za-z0-9_-]{43}$/);
    expect(created.invitation.hasLink).toBe(true);
    const preview = handlers['invitations.previewInvitation']?.({ linkToken: created.linkToken } as never, {} as never) as { email: string; emailMatches: boolean };
    expect(preview).toMatchObject({ email: 'link@example.com', emailMatches: true });
    const renewed = handlers['invitations.renewInvitationLink']?.({ id: created.invitation.id } as never, {} as never) as { linkToken: string };
    expect(renewed.linkToken).not.toBe(created.linkToken);
    expect(() => handlers['invitations.previewInvitation']?.({ linkToken: created.linkToken } as never, {} as never)).toThrow();
    expect(handlers['invitations.acceptInvitation']?.({ linkToken: renewed.linkToken } as never, {} as never)).toEqual({ nodePrn });
    expect(() => handlers['invitations.acceptInvitation']?.({ linkToken: renewed.linkToken } as never, {} as never)).toThrow();
  });

  it('pins the two descriptors the consoles switch on', () => {
    // myScopes() lists role grants only when discovery reports iam.authz.cedar
    // (src/scopes.ts:116-118), the audit page needs iam.audit, and the dead-letters page needs
    // iam.deadletters. The dev world is a CURRENT IAM, which always reports both iam.deadletters
    // (SMA-629) and iam.authn.grants (SMA-633).
    expect(DEV_IAM_DESCRIPTOR.capabilities).toEqual(['iam.authz.cedar', 'iam.audit', 'iam.deadletters', 'iam.authn.grants', 'iam.invitations', 'iam.invitation.links', 'iam.models']);
    expect(DEV_GATEWAY_DESCRIPTOR.capabilities).toEqual(['gateway.chat.stream', 'gateway.credential.test', 'gateway.usage']);
  });

  it('returns the submitted name from get, not the fixture, for an organization the developer creates', () => {
    const handlers = devWorld();
    const created = handlers['tenancy.createOrganization']?.({ slug: 'acme', name: 'Acme' } as never, {} as never) as { organization: { prn: string; name: string } };
    expect(created.organization.name).toBe('Acme');
    const fetched = handlers['tenancy.getOrganization']?.({ prn: created.organization.prn } as never, {} as never) as { organization: { name: string } };
    expect(fetched.organization.name).toBe('Acme');
  });

  it('renames a node and returns the new name', () => {
    const handlers = devWorld();
    const listed = handlers['tenancy.listOrganizations']?.({} as never, {} as never) as { organizations: { prn: string }[] };
    const prn = listed.organizations[0]?.prn;
    expect(prn).toBeDefined();
    const renamed = handlers['tenancy.renameOrganization']?.({ prn, newName: 'Renamed Org' } as never, {} as never) as { organization: { name: string } };
    expect(renamed.organization.name).toBe('Renamed Org');
    const fetched = handlers['tenancy.getOrganization']?.({ prn } as never, {} as never) as { organization: { name: string } };
    expect(fetched.organization.name).toBe('Renamed Org');
  });

  it('archives a node and changes its status to archived', () => {
    const handlers = devWorld();
    const organizations = handlers['tenancy.listOrganizations']?.({} as never, {} as never) as { organizations: { prn: string }[] };
    const listed = handlers['tenancy.listTeams']?.({ orgPrn: organizations.organizations[0]?.prn } as never, {} as never) as { teams: { prn: string }[] };
    const prn = listed.teams[0]?.prn;
    expect(prn).toBeDefined();
    const result = handlers['tenancy.archiveTeam']?.({ prn } as never, {} as never) as { team: { status: number; effectiveStatus: number } };
    expect(result.team.status).toEqual(NodeStatus.ARCHIVED);
    expect(result.team.effectiveStatus).toEqual(NodeStatus.ARCHIVED);
  });

  it('lists only the teams of the organization and the projects of the team', () => {
    const handlers = devWorld();
    const call = (method: 'tenancy.createOrganization' | 'tenancy.createTeam' | 'tenancy.createProject' | 'tenancy.listTeams' | 'tenancy.listProjects', request: object): unknown =>
      handlers[method]?.(request as never, {} as never);
    const names = (answer: unknown, key: 'teams' | 'projects'): string[] => (answer as Record<string, { name: string }[]>)[key]!.map((node) => node.name);
    const org = (call('tenancy.createOrganization', { slug: 'acme', name: 'Acme' }) as { organization: { prn: string } }).organization.prn;
    const team = (name: string) => (call('tenancy.createTeam', { orgPrn: org, slug: name, name }) as { team: { prn: string } }).team.prn;
    const search = team('search');
    const ads = team('ads');
    call('tenancy.createProject', { teamPrn: search, slug: 'atlas', name: 'atlas' });
    call('tenancy.createProject', { teamPrn: ads, slug: 'beta', name: 'beta' });
    expect(names(call('tenancy.listTeams', { orgPrn: org }), 'teams')).toEqual(['search', 'ads']);
    expect(names(call('tenancy.listProjects', { teamPrn: search }), 'projects')).toEqual(['atlas']);
    expect(names(call('tenancy.listProjects', { teamPrn: ads }), 'projects')).toEqual(['beta']);
  });

  // IAM parses the PRN first (adapters/grpc/tenancy.rs, node_uuid), so an empty one lists nothing.
  it.each([
    ['tenancy.listTeams', { orgPrn: '' }],
    ['tenancy.listProjects', { teamPrn: '' }],
  ] as const)('refuses %s with an empty PRN', (method, request) => {
    const handlers = devWorld();
    expect(() => handlers[method]?.(request as never, {} as never)).toThrow(expect.objectContaining({ code: Code.InvalidArgument }));
  });

  it('refuses to get an unknown PRN', () => {
    const handlers = devWorld();
    let caught: unknown;
    try {
      void handlers['tenancy.getProject']?.({ prn: 'prn:pgs:iam:::project/00000000-0000-0000-0000-000000000000' } as never, {} as never);
    } catch (error) {
      caught = error;
    }
    expect(caught).toBeInstanceOf(ConnectError);
    expect((caught as ConnectError).code).toBe(Code.NotFound);
  });

  // SMA-629 spec § 5.3: three parked entries with RFC 4122 ids, newest first, as IAM orders them.
  const RFC_4122 = /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
  type Listed = { entries: { id: string; eventType: string }[]; nextCursor: string };
  const list = (handlers: ReturnType<typeof devWorld>, eventType = ''): Listed => handlers['outbox.listDeadLetters']?.({ eventType } as never, {} as never) as Listed;

  it('lists three dead letters with RFC 4122 ids, in descending id order', () => {
    const listed = list(devWorld());
    expect(listed.entries).toHaveLength(3);
    for (const entry of listed.entries) expect(entry.id).toMatch(RFC_4122);
    const ids = listed.entries.map((entry) => entry.id);
    expect(ids).toEqual([...ids].sort().reverse());
    expect(listed.nextCursor).toBe('');
  });

  it('filters by the exact event type', () => {
    const handlers = devWorld();
    const [first] = list(handlers).entries;
    expect(first).toBeDefined();
    const filtered = list(handlers, first?.eventType);
    expect(filtered.entries.every((entry) => entry.eventType === first?.eventType)).toBe(true);
    expect(filtered.entries.length).toBeGreaterThan(0);
  });

  it.each(['outbox.replayDeadLetter', 'outbox.discardDeadLetter'] as const)('%s removes the entry, and a second call answers NotFound', (method) => {
    const handlers = devWorld();
    const id = list(handlers).entries[0]?.id;
    expect(id).toBeDefined();
    const answer = handlers[method]?.({ id } as never, {} as never) as { entry: { id: string } };
    expect(answer.entry.id).toBe(id);
    expect(list(handlers).entries.map((entry) => entry.id)).not.toContain(id);
    let caught: unknown;
    try {
      void handlers[method]?.({ id } as never, {} as never);
    } catch (error) {
      caught = error;
    }
    expect(caught).toBeInstanceOf(ConnectError);
    expect((caught as ConnectError).code).toBe(Code.NotFound);
  });

  type Grant = { id: string; principalPrn: string; roleKey: string; scopePrn: string };
  const ctx = { token: 'dev', correlationId: 'corr-dev' };

  it('grants idempotently, lists at a scope, and revokes (SMA-676 D9)', () => {
    const handlers = devWorld();
    const org = 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000d002';
    const person = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d0aa';

    const first = (handlers['authz.grantRole']?.({ principalPrn: person, roleKey: 'gateway_user', scopePrn: org } as never, ctx) as { grant: Grant }).grant;
    const second = (handlers['authz.grantRole']?.({ principalPrn: person, roleKey: 'gateway_user', scopePrn: org } as never, ctx) as { grant: Grant }).grant;
    expect(second.id).toBe(first.id);
    expect((handlers['authz.listRoleGrants']?.({ principalPrn: '', scopePrn: org, roleKey: 'gateway_user', principalKind: 1 } as never, ctx) as { grants: Grant[] }).grants).toEqual([first]);
    expect((handlers['authz.listRoleGrants']?.({ principalPrn: '', scopePrn: org, roleKey: 'gateway_user', principalKind: 2 } as never, ctx) as { grants: Grant[] }).grants).toEqual([]);

    void handlers['authz.revokeRole']?.({ id: first.id } as never, ctx);
    expect((handlers['authz.listRoleGrants']?.({ principalPrn: '', scopePrn: org, roleKey: 'gateway_user', principalKind: 0 } as never, ctx) as { grants: Grant[] }).grants).toEqual([]);
    expect(() => handlers['authz.revokeRole']?.({ id: first.id } as never, ctx)).toThrow(ConnectError);
  });

  it('answers no member for a service-account kind filter (SMA-676 D8)', () => {
    const handlers = devWorld();
    const org = 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000d002';
    expect((handlers['tenancy.listMemberships']?.({ filter: { case: 'nodePrn', value: org }, principalKind: 1 } as never, ctx) as { memberships: unknown[] }).memberships).toHaveLength(1);
    expect((handlers['tenancy.listMemberships']?.({ filter: { case: 'nodePrn', value: org }, principalKind: 2 } as never, ctx) as { memberships: unknown[] }).memberships).toHaveLength(0);
  });
});
