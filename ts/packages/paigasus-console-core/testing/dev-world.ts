// SPDX-License-Identifier: Apache-2.0
//
// The IAM the DEV STACK talks to (SMA-641): one organization, one team, one project, one audit
// entry, three dead letters (SMA-629), every action allowed. It models a CURRENT IAM, which always
// reports `iam.deadletters`. `startFakeIam()` with no handlers cannot serve the console — its
// defaults answer three methods and throw `Unimplemented` for every tenancy and audit call
// (fake-iam.ts:245-258) — and `setHandlers()` replaces the whole map (:126-129), so the map below
// is complete rather than partial.
//
// This is deliberately NOT the e2e world. Each app's tests/e2e/support/world.ts serves assertions
// and carries the options those assertions need; this one serves a person clicking through the
// app. Sharing one would mean an e2e assertion change altered the dev experience, and the reverse.
//
// Organizations, teams and projects live in per-devWorld()-call state, keyed by PRN, seeded with
// the three fixtures below. A developer who creates, renames, archives or restores a node sees
// that change reflected in every later get/list — the whole point of a fixture a person clicks
// through rather than a database.
import { randomBytes, randomUUID } from 'node:crypto';
import { Code } from '@connectrpc/connect';
import { InvitationFailure, InvitationState, ModelProvider, NodeStatus, PrincipalKind } from '@paigasus/sdk/iam/types';
import { ApprovalDecisionKind, ApprovalState, EventDeadReason, InboxAccess, InboxEventStatus, PendingApprovalHidden, TimerListFilter } from '@paigasus/proto/agents';
import { agentsError, type FakeAgentsHandlers } from './fake-agents';
import type { GatewayDescriptorBody } from './fake-gateway';
import { createFakeExternalAgents } from './fake-external-agents';
import { createFakeMemory } from './fake-memory';
import { createFakeTimers, timerFor, type FakeTimers } from './fake-timers';
import { denial, type FakeIamHandlers, type ServiceDescriptorBody } from './fake-iam';
import { modelWorldHandlers } from './model-world';

const PRINCIPAL_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d001';
const ORG_ID = '0190a100-0000-7000-8000-00000000d002';
const TEAM_ID = '0190a1b2-0000-7000-8000-00000000d003';
const PROJECT_ID = '0190a1c3-0000-7000-8000-00000000d004';

const ORG_PRN = `prn:pgs:iam:::organization/${ORG_ID}`;
const TEAM_PRN = `prn:pgs:iam::${ORG_ID}:team/${TEAM_ID}`;
const PROJECT_PRN = `prn:pgs:iam::${ORG_ID}:project/${PROJECT_ID}`;

/** Without a status a node reads as UNSPECIFIED, and every row and header shows "Status unknown". */
const ACTIVE = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };

const ORGANIZATION = { prn: ORG_PRN, slug: 'dev', name: 'Dev Organization', ...ACTIVE };
const TEAM = { prn: TEAM_PRN, orgPrn: ORG_PRN, slug: 'platform', name: 'Platform Team', ...ACTIVE };
const PROJECT = { prn: PROJECT_PRN, teamPrn: TEAM_PRN, orgPrn: ORG_PRN, slug: 'gateway', name: 'Inference Gateway', ...ACTIVE };

// SMA-1019: one vendor key, one model and one grant of the model to the project. The key is not a
// vendor key: it only has the form that IAM accepts.
const DEV_CREDENTIAL_ID = '0190a1e7-0000-7000-8000-00000000d401';
const DEV_MODEL_ID = '0190a1e8-0000-7000-8000-00000000d402';

/** The policies of the dev stack (SMA-1117): the form of the policies of IAM, with short action lists. */
const DEV_POLICIES = [
  {
    policyId: 'platform_admin',
    kind: 'template',
    source: 'permit(principal == ?principal, action, resource in ?resource);',
    description: 'Full platform authority: every action, anywhere in the hierarchy.',
    system: true,
  },
  {
    policyId: 'org_admin',
    kind: 'template',
    source: 'permit(principal == ?principal, action in [Pgs::Iam::Action::"GetOrganization", Pgs::Iam::Action::"RenameOrganization"], resource in ?resource);',
    description: 'Manage an organization and everything under it, including role grants within it.',
    system: true,
  },
  {
    policyId: 'forbid-archived-writes',
    kind: 'static',
    source: 'forbid(principal, action, resource) when { resource has effective_status && resource.effective_status == "archived" };',
    description: 'Forbid every write action on an archived resource.',
    system: true,
  },
  {
    policyId: 'disable-identity-link-writes',
    kind: 'static',
    source: 'forbid(principal, action == Pgs::Iam::Action::"LinkExternalIdentity", resource);',
    description: 'Stop the link writes.',
    system: false,
  },
];

type OrganizationNode = typeof ORGANIZATION;
type TeamNode = typeof TEAM;
type ProjectNode = typeof PROJECT;

/**
 * iam.authz.cedar gates myScopes() (src/scopes.ts:116-118); iam.audit gates the audit page;
 * iam.deadletters gates the dead-letters page (SMA-629 D2); iam.authn.grants means WhoAmI
 * populates role_grants (SMA-633 D9); iam.invitations means IAM takes invites (SMA-930); iam.invitation.links means
 * an invite has a link and an accept page (SMA-974). A current IAM always reports the last four.
 * iam.models means that IAM holds vendor keys, models and model grants (SMA-986, SMA-1019).
 */
export const DEV_IAM_DESCRIPTOR: ServiceDescriptorBody = {
  service: 'iam',
  version: '0.0.0-dev',
  capabilities: ['iam.authz.cedar', 'iam.audit', 'iam.deadletters', 'iam.authn.grants', 'iam.invitations', 'iam.invitation.links', 'iam.models'],
};

/**
 * `gateway.credential.test` shows "Test" on a vendor key. The fake gateway has no test route, so a
 * test in the dev stack answers "The test did not run.". `gateway.usage` turns on the pages Usage and
 * Spend; dev-usage.ts answers them.
 */
export const DEV_GATEWAY_DESCRIPTOR: GatewayDescriptorBody = { service: 'gateway', version: '0.0.0-dev', capabilities: ['gateway.chat.stream', 'gateway.credential.test', 'gateway.usage'] };

/**
 * What the dev stack's agent host reports at `/v1/service-info`. `agents.registry` turns on the agent
 * list and the agent page of the agents console. `agents.operations` turns on the inbox, event and run
 * pages. `agents.approvals` turns on the approval list. `agents.memory` turns on the Memory tab. `agents.timers` turns on the Timers tab.
 * `agents.authoring` turns on the Create agent page. `agents.external` turns on the external agents.
 * `agents.external.credential` turns on the credential of an external agent.
 */
export const DEV_AGENTS_DESCRIPTOR: GatewayDescriptorBody = {
  service: 'agents',
  version: '0.0.0-dev',
  capabilities: ['agents.registry', 'agents.operations', 'agents.approvals', 'agents.memory', 'agents.timers', 'agents.authoring', 'agents.external', 'agents.external.credential'],
};

/** A parked outbox event, as IAM's DeadLetterEntry carries it. `''` means "none" (iam.proto:619-624). */
type DeadLetterFixture = {
  id: string;
  occurredAt: { seconds: bigint; nanos: number };
  eventType: string;
  schemaVersion: number;
  aggregatePrn: string;
  actorPrn: string;
  payload: string;
  correlationId: string;
  attempts: number;
  parkedAt: { seconds: bigint; nanos: number };
  lastError: string;
};

/** Three parked events with RFC 4122 (UUIDv7-shaped) ids, like the ids IAM mints. */
function seededDeadLetters(): Map<string, DeadLetterFixture> {
  const entries: DeadLetterFixture[] = [
    {
      id: '0190a1f0-0000-7000-8000-00000000d201',
      occurredAt: { seconds: 1_788_000_000n, nanos: 0 },
      eventType: 'iam.organization.created',
      schemaVersion: 1,
      aggregatePrn: ORG_PRN,
      actorPrn: PRINCIPAL_PRN,
      payload: '{"slug":"dev","name":"Dev Organization"}',
      correlationId: 'corr-dev-dead-letter-1',
      attempts: 5,
      parkedAt: { seconds: 1_788_000_300n, nanos: 0 },
      lastError: 'nats: no responders available for request',
    },
    {
      id: '0190a1f0-0000-7000-8000-00000000d202',
      occurredAt: { seconds: 1_788_000_600n, nanos: 0 },
      eventType: 'iam.team.created',
      schemaVersion: 1,
      aggregatePrn: TEAM_PRN,
      actorPrn: PRINCIPAL_PRN,
      payload: '{"slug":"platform","name":"Platform Team"}',
      correlationId: 'corr-dev-dead-letter-2',
      attempts: 5,
      parkedAt: { seconds: 1_788_000_900n, nanos: 0 },
      lastError: 'nats: timeout',
    },
    {
      id: '0190a1f0-0000-7000-8000-00000000d203',
      occurredAt: { seconds: 1_788_001_200n, nanos: 0 },
      eventType: 'iam.project.created',
      schemaVersion: 2,
      aggregatePrn: PROJECT_PRN,
      actorPrn: '',
      payload: '{"slug":"gateway","name":"Inference Gateway"}',
      correlationId: '',
      attempts: 5,
      parkedAt: { seconds: 1_788_001_500n, nanos: 0 },
      lastError: '',
    },
  ];
  return new Map(entries.map((entry) => [entry.id, entry]));
}

/** One account to bind and one disabled account, which the dialog does not offer. */
const DEV_SERVICE_ACCOUNTS = [
  { prn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d301', ownerPrn: ORG_PRN, name: 'build-bot', status: 'active' },
  { prn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d302', ownerPrn: ORG_PRN, name: 'retired-bot', status: 'disabled' },
];

const DEV_USER = { prn: PRINCIPAL_PRN, email: 'dev@example.test', displayName: 'Dev User', status: 'active' };
const DEV_USER_CREATED = { seconds: 1_788_000_000n, nanos: 0 };

/** The parent PRN of a list call. */
function parentPrn(prn: string): string {
  if (prn === '') throw denial({ code: Code.InvalidArgument, reason: 'invalid-prn' });
  return prn;
}

/** Same shape as the e2e world's `notFound()` (tests/e2e/support/world.ts): a PermissionDenied-style IAM error. */
const notFound = (): Error => denial({ code: Code.NotFound, reason: 'not-found' });

/** The resource id a tenancy PRN carries after its last `/` — used to keep a generated team or project PRN inside its org. */
function idOf(prn: string): string {
  return prn.slice(prn.lastIndexOf('/') + 1);
}

function renamed<T extends { slug: string; name: string }>(node: T, patch: { newSlug?: string | undefined; newName?: string | undefined }): T {
  return { ...node, ...(patch.newSlug !== undefined && { slug: patch.newSlug }), ...(patch.newName !== undefined && { name: patch.newName }) };
}

function archived<T extends { status: NodeStatus; effectiveStatus: NodeStatus }>(node: T): T {
  return { ...node, status: NodeStatus.ARCHIVED, effectiveStatus: NodeStatus.ARCHIVED };
}

function restored<T extends { status: NodeStatus; effectiveStatus: NodeStatus }>(node: T): T {
  return { ...node, ...ACTIVE };
}

export function devWorld(): FakeIamHandlers {
  // State is per devWorld() call: a developer's creates and renames live for the life of one dev
  // stack run and never leak between test workers.
  const organizations = new Map<string, OrganizationNode>([[ORG_PRN, ORGANIZATION]]);
  const teams = new Map<string, TeamNode>([[TEAM_PRN, TEAM]]);
  const projects = new Map<string, ProjectNode>([[PROJECT_PRN, PROJECT]]);
  // SMA-629: replay and discard remove the entry, as IAM does; an unknown id answers NotFound.
  const deadLetters = seededDeadLetters();
  // SMA-676: role grants live in per-devWorld() state, so the "Model access for people" section can
  // grant and revoke. Every dev principal is a USER: the dev world makes no service account.
  type DevGrant = { id: string; principalPrn: string; roleKey: string; scopePrn: string };
  // SMA-930: invites live in per-devWorld() state. The dev world has no other user, so every exact-email lookup
  // misses and the picker offers the invite. An invite is pending and expires 14 days from now, as in IAM.
  type DevInvitation = {
    id: string;
    email: string;
    nodePrn: string;
    roleKey: string;
    invitedByPrn: string;
    createdAt: { seconds: bigint; nanos: number };
    expiresAt: { seconds: bigint; nanos: number };
    state: InvitationState;
    failure: InvitationFailure;
    hasLink: boolean;
    linkCreatedAt?: { seconds: bigint; nanos: number };
  };
  const invitations = new Map<string, DevInvitation>();
  // SMA-974: the link tokens of the invites. The dev world is one user, so every preview matches.
  const linkTokens = new Map<string, string>();
  const newLink = (invite: DevInvitation): string => {
    for (const [token, id] of linkTokens) if (id === invite.id) linkTokens.delete(token);
    const token = randomBytes(32).toString('base64url');
    linkTokens.set(token, invite.id);
    invite.hasLink = true;
    invite.linkCreatedAt = { seconds: BigInt(Math.floor(Date.now() / 1000)), nanos: 0 };
    return token;
  };
  const inviteOfToken = (token: string): DevInvitation => {
    const id = linkTokens.get(token);
    const invite = id === undefined ? undefined : invitations.get(id);
    if (invite === undefined) throw denial({ code: Code.NotFound, reason: 'invitation-invalid' });
    return invite;
  };
  const grants: DevGrant[] = [
    { id: '0190a1d4-0000-7000-8000-00000000d103', principalPrn: PRINCIPAL_PRN, roleKey: 'project_viewer', scopePrn: PROJECT_PRN },
    // SMA-1159. The tab "Usage" of a team and of a project needs an administrator grant.
    { id: '0190a1d4-0000-7000-8000-00000000d104', principalPrn: PRINCIPAL_PRN, roleKey: 'org_admin', scopePrn: ORG_PRN },
  ];

  function takeDeadLetter(id: string): DeadLetterFixture {
    const entry = deadLetters.get(id);
    if (entry === undefined) throw notFound();
    deadLetters.delete(id);
    return entry;
  }

  function organizationAt(prn: string): OrganizationNode {
    const organization = organizations.get(prn);
    if (organization === undefined) throw notFound();
    return organization;
  }
  function teamAt(prn: string): TeamNode {
    const team = teams.get(prn);
    if (team === undefined) throw notFound();
    return team;
  }
  function projectAt(prn: string): ProjectNode {
    const project = projects.get(prn);
    if (project === undefined) throw notFound();
    return project;
  }

  const devPrincipal = () => ({
    principalPrn: PRINCIPAL_PRN,
    status: 'active',
    issuer: 'fake-idp',
    subject: 'dev-user',
    memberships: [
      { id: '0190a1d4-0000-7000-8000-00000000d101', principalPrn: PRINCIPAL_PRN, nodePrn: ORG_PRN },
      { id: '0190a1d4-0000-7000-8000-00000000d102', principalPrn: PRINCIPAL_PRN, nodePrn: TEAM_PRN },
    ],
  });

  // SMA-1019: the model registry. It reads the live tenancy maps, so it also knows a node that a
  // person creates in this session.
  const archivedNode = (node: { status: NodeStatus }): boolean => node.status === NodeStatus.ARCHIVED;
  // `secrets` is not an RPC, so it does not go into the handler map.
  const { secrets, ...models } = modelWorldHandlers({
    nodes: () => ({
      organizations: [...organizations.values()].map((node) => ({ prn: node.prn, archived: archivedNode(node) })),
      teams: [...teams.values()].map((node) => ({ prn: node.prn, archived: archivedNode(node) })),
      projects: [...projects.values()].map((node) => ({ prn: node.prn, teamPrn: node.teamPrn, archived: archivedNode(node) })),
    }),
    credentials: [{ id: DEV_CREDENTIAL_ID, scopePrn: ORG_PRN, name: 'anthropic', provider: ModelProvider.ANTHROPIC, secret: 'dev-placeholder-value' }],
    models: [{ id: DEV_MODEL_ID, scopePrn: ORG_PRN, name: 'claude-sonnet-5-5', credentialId: DEV_CREDENTIAL_ID, vendorModel: 'claude-sonnet-5-5', prices: { input: '3', output: '15' } }],
    grants: [{ modelId: DEV_MODEL_ID, granteePrn: PROJECT_PRN }],
  });
  void secrets;

  return {
    ...models,
    // Both authn reads answer the SAME dev principal. The console calls whoAmI; introspect stays
    // scripted because IAM still serves it and a test may drive it directly.
    'authn.introspect': devPrincipal,
    'authn.whoAmI': devPrincipal,
    'authz.isAuthorized': () => ({ allowed: true, determiningPolicies: [], reason: '' }),
    'users.searchUsers': () => ({ users: [] }),
    'users.lookupUserForMembership': () => {
      throw notFound();
    },
    'invitations.createInvitation': (req) => {
      const email = req.email.trim();
      // As in IAM, an expired or a failed row is replaced. Only a live row gives `invitation-already-exists`.
      const nowSeconds = BigInt(Math.floor(Date.now() / 1000));
      for (const [id, invite] of invitations) {
        if (invite.nodePrn === req.nodePrn && invite.email.toLowerCase() === email.toLowerCase() && (invite.failure !== InvitationFailure.UNSPECIFIED || invite.expiresAt.seconds <= nowSeconds))
          invitations.delete(id);
      }
      if ([...invitations.values()].some((invite) => invite.nodePrn === req.nodePrn && invite.email.toLowerCase() === email.toLowerCase())) {
        throw denial({ code: Code.AlreadyExists, reason: 'invitation-already-exists' });
      }
      const now = BigInt(Math.floor(Date.now() / 1000));
      const invitation: DevInvitation = {
        id: randomUUID(),
        email,
        nodePrn: req.nodePrn,
        roleKey: req.roleKey,
        invitedByPrn: PRINCIPAL_PRN,
        createdAt: { seconds: now, nanos: 0 },
        expiresAt: { seconds: now + 14n * 24n * 60n * 60n, nanos: 0 },
        state: InvitationState.PENDING,
        failure: InvitationFailure.UNSPECIFIED,
        hasLink: false,
      };
      invitations.set(invitation.id, invitation);
      return { invitation, linkToken: newLink(invitation) };
    },
    'invitations.renewInvitationLink': (req) => {
      const invitation = invitations.get(req.id);
      if (invitation === undefined) throw notFound();
      return { invitation, linkToken: newLink(invitation) };
    },
    'invitations.previewInvitation': (req) => {
      const invite = inviteOfToken(req.linkToken);
      const org = organizations.get(invite.nodePrn);
      return {
        nodePrn: invite.nodePrn,
        nodeName: org?.name ?? 'Dev node',
        orgName: '',
        roleKey: invite.roleKey,
        inviterName: '',
        email: invite.email,
        expiresAt: invite.expiresAt,
        emailMatches: true,
      };
    },
    'invitations.acceptInvitation': (req) => {
      const invite = inviteOfToken(req.linkToken);
      linkTokens.delete(req.linkToken);
      invitations.delete(invite.id);
      return { nodePrn: invite.nodePrn };
    },
    // The state follows IAM: a stored failure, then a user with the email (the dev world has no other user), then expired, then pending.
    'invitations.listInvitations': (req) => {
      const nowSeconds = BigInt(Math.floor(Date.now() / 1000));
      return {
        invitations: [...invitations.values()]
          .filter((invite) => invite.nodePrn === req.nodePrn)
          .map((invite) => ({
            ...invite,
            state: invite.failure !== InvitationFailure.UNSPECIFIED ? InvitationState.FAILED : invite.expiresAt.seconds <= nowSeconds ? InvitationState.EXPIRED : InvitationState.PENDING,
          })),
      };
    },
    'invitations.cancelInvitation': (req) => {
      if (!invitations.delete(req.id)) throw notFound();
      return {};
    },
    // SMA-1117: two system role templates and two static policies, for the roles pages.
    'authz.listPolicies': () => ({ policies: [...DEV_POLICIES] }),
    'authz.listRoleGrants': (req) => ({
      grants: grants.filter(
        (grant) =>
          (req.principalPrn === '' || grant.principalPrn === req.principalPrn) &&
          (req.scopePrn === '' || grant.scopePrn === req.scopePrn) &&
          (req.roleKey === '' || grant.roleKey === req.roleKey) &&
          req.principalKind !== PrincipalKind.SERVICE_ACCOUNT,
      ),
    }),
    // SMA-676 D9: a second grant of the same role at the same scope returns the existing grant.
    'authz.grantRole': (req) => {
      const existing = grants.find((grant) => grant.principalPrn === req.principalPrn && grant.roleKey === req.roleKey && grant.scopePrn === req.scopePrn);
      if (existing !== undefined) return { grant: existing };
      const grant: DevGrant = { id: randomUUID(), principalPrn: req.principalPrn, roleKey: req.roleKey, scopePrn: req.scopePrn };
      grants.push(grant);
      return { grant };
    },
    'authz.revokeRole': (req) => {
      const index = grants.findIndex((grant) => grant.id === req.id);
      if (index === -1) throw notFound();
      grants.splice(index, 1);
      return {};
    },
    // `serviceInfo.getServiceInfo` is deliberately NOT scripted here. `dispatch()` in fake-iam.ts
    // always prefers a scripted handler over `defaults()`, so scripting it would freeze the gRPC
    // answer at whatever this map returned, even after a later `setServiceInfo()` call moved the
    // HTTP answer — breaking the fake's documented contract that a descriptor change updates both
    // the gRPC and the HTTP answer (fake-iam.ts:138-147). Leaving it unscripted lets `defaults()`
    // keep serving the mutable `grpcDescriptor`, matching the e2e world's own choice
    // (tests/e2e/support/world.ts), where the harness calls `setServiceInfo()` after startup.
    'tenancy.getOrganization': (req: { prn: string }) => ({ organization: organizationAt(req.prn) }),
    'tenancy.getTeam': (req: { prn: string }) => ({ team: teamAt(req.prn) }),
    'tenancy.getProject': (req: { prn: string }) => ({ project: projectAt(req.prn) }),
    'tenancy.listOrganizations': () => ({ organizations: [...organizations.values()] }),
    // As IAM, each list is that of one parent, and an empty PRN is refused (node_uuid in
    // adapters/grpc/tenancy.rs).
    'tenancy.listTeams': (req: { orgPrn: string }) => {
      const orgPrn = parentPrn(req.orgPrn);
      return { teams: [...teams.values()].filter((team) => team.orgPrn === orgPrn) };
    },
    'tenancy.listProjects': (req: { teamPrn: string }) => {
      const teamPrn = parentPrn(req.teamPrn);
      return { projects: [...projects.values()].filter((project) => project.teamPrn === teamPrn) };
    },
    'tenancy.listMemberships': (req) => ({
      memberships:
        req.principalKind === PrincipalKind.SERVICE_ACCOUNT
          ? []
          : [{ id: '0190a1d4-0000-7000-8000-00000000d104', principalPrn: PRINCIPAL_PRN, nodePrn: req.filter.case === 'nodePrn' ? req.filter.value : ORG_PRN }],
    }),
    'tenancy.createOrganization': (req: { slug: string; name: string }) => {
      const organization: OrganizationNode = { prn: `prn:pgs:iam:::organization/${randomUUID()}`, slug: req.slug, name: req.name, ...ACTIVE };
      organizations.set(organization.prn, organization);
      return { organization };
    },
    'tenancy.createTeam': (req: { orgPrn: string; slug: string; name: string }) => {
      const team: TeamNode = { prn: `prn:pgs:iam::${idOf(req.orgPrn)}:team/${randomUUID()}`, orgPrn: req.orgPrn, slug: req.slug, name: req.name, ...ACTIVE };
      teams.set(team.prn, team);
      return { team };
    },
    'tenancy.createProject': (req: { teamPrn: string; slug: string; name: string }) => {
      const orgPrn = teams.get(req.teamPrn)?.orgPrn ?? ORG_PRN;
      const project: ProjectNode = { prn: `prn:pgs:iam::${idOf(orgPrn)}:project/${randomUUID()}`, teamPrn: req.teamPrn, orgPrn, slug: req.slug, name: req.name, ...ACTIVE };
      projects.set(project.prn, project);
      return { project };
    },
    'tenancy.renameOrganization': (req: { prn: string; newSlug?: string | undefined; newName?: string | undefined }) => {
      const organization = renamed(organizationAt(req.prn), req);
      organizations.set(organization.prn, organization);
      return { organization };
    },
    'tenancy.archiveOrganization': (req: { prn: string }) => {
      const organization = archived(organizationAt(req.prn));
      organizations.set(organization.prn, organization);
      return { organization };
    },
    'tenancy.restoreOrganization': (req: { prn: string }) => {
      const organization = restored(organizationAt(req.prn));
      organizations.set(organization.prn, organization);
      return { organization };
    },
    'tenancy.renameTeam': (req: { prn: string; newSlug?: string | undefined; newName?: string | undefined }) => {
      const team = renamed(teamAt(req.prn), req);
      teams.set(team.prn, team);
      return { team };
    },
    'tenancy.archiveTeam': (req: { prn: string }) => {
      const team = archived(teamAt(req.prn));
      teams.set(team.prn, team);
      return { team };
    },
    'tenancy.restoreTeam': (req: { prn: string }) => {
      const team = restored(teamAt(req.prn));
      teams.set(team.prn, team);
      return { team };
    },
    'tenancy.renameProject': (req: { prn: string; newSlug?: string | undefined; newName?: string | undefined }) => {
      const project = renamed(projectAt(req.prn), req);
      projects.set(project.prn, project);
      return { project };
    },
    'tenancy.archiveProject': (req: { prn: string }) => {
      const project = archived(projectAt(req.prn));
      projects.set(project.prn, project);
      return { project };
    },
    'tenancy.restoreProject': (req: { prn: string }) => {
      const project = restored(projectAt(req.prn));
      projects.set(project.prn, project);
      return { project };
    },
    'tenancy.attachMembership': (req: { principalPrn: string; nodePrn: string }) => ({
      membership: { id: '0190a1d4-0000-7000-8000-00000000d105', principalPrn: req.principalPrn, nodePrn: req.nodePrn },
    }),
    'tenancy.detachMembership': () => ({}),
    'audit.listAuditEntries': () => ({
      entries: [
        {
          id: 'audit-dev-1',
          occurredAt: { seconds: 1_788_000_000n, nanos: 0 },
          actorPrn: PRINCIPAL_PRN,
          action: 'CreateTeam',
          resourcePrn: ORG_PRN,
          outcome: 'allow',
          determiningPolicies: [],
          detailJson: '{}',
          correlationId: 'corr-dev-1',
        },
      ],
      nextCursor: '',
    }),
    // IAM orders by id DESCENDING (tests/dead_letters_pg.rs:432) and matches event_type exactly.
    'outbox.listDeadLetters': (req: { eventType: string }) => ({
      entries: [...deadLetters.values()].filter((entry) => req.eventType === '' || entry.eventType === req.eventType).sort((a, b) => (a.id < b.id ? 1 : -1)),
      nextCursor: '',
    }),
    'outbox.replayDeadLetter': (req: { id: string }) => ({ entry: takeDeadLetter(req.id) }),
    'outbox.discardDeadLetter': (req: { id: string }) => ({ entry: takeDeadLetter(req.id) }),
    // The accounts that the organization node owns. The Bind inbox dialog of the agents console offers the active ones.
    'serviceAccounts.listServiceAccounts': (req) => ({
      serviceAccounts: DEV_SERVICE_ACCOUNTS.filter((account) => account.ownerPrn === req.ownerPrn).slice(Number(req.offset), Number(req.offset) + req.limit),
    }),
    // The service account page of the gateway console reads one account.
    'serviceAccounts.getServiceAccount': (req) => {
      const serviceAccount = DEV_SERVICE_ACCOUNTS.find((account) => account.prn === req.prn);
      if (serviceAccount === undefined) throw notFound();
      return { serviceAccount };
    },
    // The agents console names the principal of an inbox. Only the dev user is a user.
    'users.batchGetUsers': (req: { principalPrns: readonly string[] }) => ({
      users: req.principalPrns.includes(PRINCIPAL_PRN) ? [DEV_USER] : [],
    }),
    // SMA-1118: the user page of the IAM console reads the identities of a user by email.
    'users.findUserByEmail': (req: { email: string }) => {
      if (req.email !== DEV_USER.email) throw notFound();
      return {
        user: {
          ...DEV_USER,
          audit: { createdAt: DEV_USER_CREATED },
          externalIdentities: [{ id: '0190a1d4-0000-7000-8000-00000000d105', issuer: 'https://idp.example.test', subject: 'dev-user', audit: { createdAt: DEV_USER_CREATED } }],
        },
      };
    },
  };
}

const AGENT_IDS = {
  active: '0190a1f0-0000-7000-8000-00000000a001',
  archived: '0190a1f0-0000-7000-8000-00000000a002',
  withInbox: '0190a1f0-0000-7000-8000-00000000a003',
} as const;
const AGENT_PRN = (id: string): string => `prn:pgs:agents::${ORG_ID}:agent/${id}`;
const AGENT_CREATED = { seconds: 1_700_000_000n, nanos: 0 };
const AGENT_UPDATED = { seconds: 1_700_086_400n, nanos: 0 };
const AGENT_CONTEXT = { promptCache: 2, overheadBudgetTokens: 2000, compaction: 1, verbatimRuns: 3, summaryMaxTokens: 1500 };

const agentFixture = (id: string, name: string, over: Record<string, unknown> = {}): Record<string, unknown> => ({
  agentPrn: AGENT_PRN(id),
  orgPrn: ORG_PRN,
  name,
  model: 'claude-sonnet-5-5',
  instructions: `You are the ${name} agent. Answer in short sentences.`,
  tools: ['search'],
  version: 1n,
  createTime: AGENT_CREATED,
  updateTime: AGENT_UPDATED,
  context: AGENT_CONTEXT,
  egressDomains: [],
  ...over,
});

/** The three sample agents of the dev organization: one active, one archived, one with an inbox. */
const SAMPLE_AGENTS: readonly Record<string, unknown>[] = [
  agentFixture(AGENT_IDS.active, 'sample-active'),
  agentFixture(AGENT_IDS.archived, 'sample-archived', { version: 3n, archiveTime: AGENT_UPDATED }),
  agentFixture(AGENT_IDS.withInbox, 'sample-inbox', { tools: ['search', 'calendar'], egressDomains: ['example.com'] }),
];

const SAMPLE_INBOXES: readonly Record<string, unknown>[] = [
  {
    inboxPrn: `prn:pgs:agents::${ORG_ID}:inbox/0190a1f1-0000-7000-8000-00000000b001`,
    agentPrn: AGENT_PRN(AGENT_IDS.withInbox),
    principalPrn: PRINCIPAL_PRN,
    createTime: AGENT_CREATED,
  },
];

/** What a new agent can use on the dev host (SMA-1001). */
const DEV_AGENT_OPTIONS = {
  models: ['claude-opus-5-5', 'claude-sonnet-5-5'],
  tools: ['memory', 'send_message', 'Bash', 'schedule_follow_up', 'create_schedule', 'list_timers', 'cancel_timer'],
  egressAllowDomains: ['*.example.com'],
  gatewayOrgTaken: false,
};

const INBOX_PRN = `prn:pgs:agents::${ORG_ID}:inbox/0190a1f1-0000-7000-8000-00000000b001`;
const EVENT_ID = '0190a1f2-0000-7000-8000-00000000c001';
const DEAD_EVENT = {
  eventId: EVENT_ID,
  type: 'ticket.created',
  source: 'dev-stack',
  receivedAt: AGENT_UPDATED,
  status: InboxEventStatus.DEAD,
  attempts: 5,
  deadReason: EventDeadReason.MAX_ATTEMPTS,
  waitingOnApproval: false,
  replayCount: 0,
};
const DEV_RUN = {
  runId: '0190a1f4-0000-7000-8000-00000000e001',
  inboxPrn: INBOX_PRN,
  status: 'failed',
  report: '',
  errorClass: 'deterministic',
  startedAt: AGENT_UPDATED,
  finishedAt: { seconds: 1_700_086_460n, nanos: 0 },
  inputTokens: 120n,
  outputTokens: 30n,
  access: InboxAccess.OWNER,
  error: 'The tool search did not answer.',
};
// The expiry is far in the future, so the dev approval stays open.
const DEV_APPROVAL = {
  approvalId: '0190a1f3-0000-7000-8000-00000000d001',
  inboxPrn: INBOX_PRN,
  agentName: 'sample-inbox',
  createdAt: AGENT_UPDATED,
  expiresAt: { seconds: 4_102_444_800n, nanos: 0 },
  access: InboxAccess.OWNER,
  approval: {
    deferralId: '0190a1f3-0000-7000-8000-00000000d002',
    tool: 'calendar',
    prompt: 'Book the room for Friday?',
    displayArgs: '{"room":"A1","day":"Friday"}',
    argsHash: 'ab'.repeat(32),
    expiresAt: { seconds: 4_102_444_800n, nanos: 0 },
    state: ApprovalState.OPEN,
    agentName: 'sample-inbox',
    inboxPrn: INBOX_PRN,
  },
};
// The runs of a replay, newer than DEV_RUN. The old run stays in the list, below the new one.
/**
 * The run that a replay ends with. Each completed replay has its own run: a distinct id, start and end, so the
 * run list keeps every earlier run unchanged. The first replay keeps the ids of the first version of this world.
 */
function replayRun(replay: number, died: boolean): Record<string, unknown> {
  const hex = (n: number): string => n.toString(16).padStart(12, '0');
  const first = died ? 0xe003 : 0xe002;
  const startedAt = 1_700_090_000n + BigInt(replay - 1) * 120n;
  const common = { startedAt: { seconds: startedAt, nanos: 0 }, finishedAt: { seconds: startedAt + 60n, nanos: 0 } };
  // The first replay uses e002 or e003. Later replays use ids from e100 on, one more for each replay.
  const runId = `0190a1f4-0000-7000-8000-${hex(replay === 1 ? first : 0xe100 + replay)}`;
  return died ? { ...DEV_RUN, runId, ...common } : { ...DEV_RUN, runId, status: 'deferred', errorClass: '', error: undefined, ...common };
}
const DEV_OPERATED_INBOX = {
  inboxPrn: INBOX_PRN,
  agentPrn: AGENT_PRN(AGENT_IDS.withInbox),
  agentName: 'sample-inbox',
  principalPrn: PRINCIPAL_PRN,
  access: InboxAccess.OWNER,
  deadEvents: 1n,
  openApprovals: 1n,
  agentArchived: false,
};

/** What a browser test can ask of the dev agent host. Each option is one path that Task 12 drives. */
export type DevAgentsOptions = {
  /** The dev user is an ADMINISTRATOR of the org, not the owner of the inbox: no private field, no decision. */
  readonly admin?: boolean;
  /** The agent of the inbox is archived, so a replay gives `agent-archived`. */
  readonly archived?: boolean;
  /** The thread of the dead event has an open approval. A replay without the confirmation gives `replay-ends-approval`. */
  readonly replayEndsApproval?: boolean;
  /** A replay answers `waiting_on_approval`, and the event waits until its run is done. */
  readonly waitingOnApproval?: boolean;
  /** The replayed event dies again at the third read: the run fails and the replay count is 1. */
  readonly secondDeath?: boolean;
};

/**
 * The handlers of the dev world answer at once. `FakeAgentsHandlers` lets a handler return a promise, so a test
 * can hold a call open (SMA-799 Task 12). This type keeps the plain answer, so a caller that calls a handler
 * itself gets the message and not a promise.
 */
export type DevAgentsHandlers = {
  [K in keyof FakeAgentsHandlers]?: (req: Parameters<NonNullable<FakeAgentsHandlers[K]>>[0]) => Awaited<ReturnType<NonNullable<FakeAgentsHandlers[K]>>>;
};

/**
 * The agent host the DEV STACK talks to. One world keeps these things in memory for the life of one dev
 * session: the agents and the inboxes that a person creates (with no field checks), the external agents, the event, run and
 * approval state of the sample inbox, and the memory files of each inbox.
 *
 * The dev user owns the sample inbox, which has one dead event, one run and one open approval. A new inbox
 * opens with no event, no run, no approval and no memory file. A call for another organization gets an
 * empty list or PermissionDenied. An unknown agent gets PermissionDenied (GetAgent and ListInboxes) with
 * the reason `forbidden`, as the real host answers it, so a caller cannot probe for ids.
 */
export function devAgentsWorld(options: DevAgentsOptions = {}): DevAgentsHandlers {
  // The state of one dev session, so a browser can replay the event and decide the approval (SMA-799).
  //
  // WHICH READS MOVE THE STATE. Only GetInboxEvent: it is the read of the progress and of the event page.
  // The third read of a pending event ends the run: `done` with a deferred run, or `dead` again with
  // `secondDeath`. ListInboxEvents, GetOperatedInbox, ListRuns and ListPendingApprovals never move the
  // state, so the progress count (GetOperatedInbox) and the list agree in each state.
  const owner = options.admin !== true;
  const access = owner ? InboxAccess.OWNER : InboxAccess.ADMIN;
  const state = {
    status: InboxEventStatus.DEAD as InboxEventStatus,
    replays: 0,
    reads: 0,
    decision: undefined as ApprovalDecisionKind | undefined,
    ended: false,
    // The newest run first, as the host lists them.
    runs: [DEV_RUN] as Record<string, unknown>[],
  };
  const approvalOpen = (): boolean => state.decision === undefined && !state.ended;
  const eventNow = (): Record<string, unknown> => ({
    ...DEAD_EVENT,
    status: state.status,
    replayCount: state.replays,
    deadReason: state.status === InboxEventStatus.DEAD ? DEAD_EVENT.deadReason : EventDeadReason.UNSPECIFIED,
    waitingOnApproval: options.waitingOnApproval === true && state.status === InboxEventStatus.PENDING,
  });
  const operated = (): Record<string, unknown> => ({
    ...DEV_OPERATED_INBOX,
    access,
    agentArchived: options.archived === true,
    deadEvents: state.status === InboxEventStatus.DEAD ? 1n : 0n,
    openApprovals: approvalOpen() ? 1n : 0n,
  });
  const pendingRow = (): Record<string, unknown> => {
    if (owner) return DEV_APPROVAL;
    return { ...DEV_APPROVAL, approval: undefined, access, hidden: PendingApprovalHidden.NOT_OWNER };
  };
  // The memory of the dev inbox: two files, with versions. The order of a write is the one of the host:
  // access, archive, expectation, path, NUL character, file size, directory rules (a create), conflict, store totals.
  // The first two are here. The others are in fake-memory.ts.
  const memory = createFakeMemory([
    ['/notes/todo.md', 'Check the open tickets.\n'],
    ['/profile.md', 'The customer prefers email.\n'],
  ]);
  // Copies, so a created agent or a bound inbox lives in this world only.
  const agents = [...SAMPLE_AGENTS];
  const inboxes = [...SAMPLE_INBOXES];
  const find = (agentPrn: string): Record<string, unknown> | undefined => agents.find((agent) => agent['agentPrn'] === agentPrn);
  // An inbox that a person bound in this session. It has no event, no run and no approval.
  const isNewInbox = (inboxPrn: string): boolean => inboxPrn !== INBOX_PRN && inboxes.some((inbox) => inbox['inboxPrn'] === inboxPrn);
  // The access of the dev user to one inbox, as the host computes it. `seesPrivate` is the permission for
  // the private reads and for the memory writes. The sample inbox follows the `admin` option. Another inbox
  // follows its principal: the principal is the owner, an admin of the inbox of a service account has the
  // rights of the owner, and an admin of the inbox of a person has no private field.
  const accessOf = (inboxPrn: string): { access: InboxAccess; seesPrivate: boolean } => {
    const principalPrn = inboxes.find((inbox) => inbox['inboxPrn'] === inboxPrn)?.['principalPrn'];
    let granted: InboxAccess;
    if (inboxPrn === INBOX_PRN) granted = owner ? InboxAccess.OWNER : InboxAccess.ADMIN;
    else if (principalPrn === PRINCIPAL_PRN) granted = InboxAccess.OWNER;
    else if (DEV_SERVICE_ACCOUNTS.some((account) => account.prn === principalPrn)) granted = InboxAccess.ADMIN_SERVICE_ACCOUNT;
    else granted = InboxAccess.ADMIN;
    return { access: granted, seesPrivate: granted !== InboxAccess.ADMIN };
  };
  const newOperated = (inbox: Record<string, unknown>): Record<string, unknown> => ({
    inboxPrn: inbox['inboxPrn'],
    agentPrn: inbox['agentPrn'],
    agentName: find(inbox['agentPrn'] as string)?.['name'],
    principalPrn: inbox['principalPrn'],
    access: accessOf(inbox['inboxPrn'] as string).access,
    deadEvents: 0n,
    openApprovals: 0n,
    agentArchived: false,
  });
  // A run of the sample inbox. An administrator gets no private field of it.
  const runView = (run: Record<string, unknown>): Record<string, unknown> => {
    const view = accessOf(INBOX_PRN);
    if (view.seesPrivate) return { ...run, access: view.access };
    return { ...run, finalOutput: undefined, error: undefined, access: view.access };
  };
  const newMemories = new Map<string, ReturnType<typeof createFakeMemory>>();
  const memoryInbox = (inboxPrn: string): ReturnType<typeof createFakeMemory> => {
    if (inboxPrn === INBOX_PRN) return memory;
    if (!isNewInbox(inboxPrn)) throw agentsError(Code.PermissionDenied, 'forbidden');
    const files = newMemories.get(inboxPrn) ?? createFakeMemory([]);
    newMemories.set(inboxPrn, files);
    return files;
  };
  const memoryWrite = (inboxPrn: string): ReturnType<typeof createFakeMemory> => {
    const files = memoryInbox(inboxPrn);
    if (!accessOf(inboxPrn).seesPrivate) throw agentsError(Code.PermissionDenied, 'forbidden');
    // Only the agent of the sample inbox can be archived.
    if (options.archived === true && inboxPrn === INBOX_PRN) throw agentsError(Code.FailedPrecondition, 'agent-archived');
    return files;
  };
  const ownOrg = (orgPrn: string): void => {
    if (orgPrn !== ORG_PRN) throw agentsError(Code.PermissionDenied, 'forbidden');
  };
  // The timers of the dev inbox: a follow-up and a schedule, both active. The times are relative to the start of
  // the world, so the dev stack always shows a future time. The slots of the schedule are data: the fake has no cron.
  // The fake clock follows the real clock: each timer call sets it again.
  const nowSeconds = (): bigint => BigInt(Math.floor(Date.now() / 1000));
  const clock = nowSeconds();
  const timers = createFakeTimers(
    [
      { timerId: '0190a1f4-0000-7000-8000-00000000f001', kind: 'follow-up', createdAt: clock - 7200n, scheduledAt: clock + 3600n, note: 'Ask the customer about the printer.' },
      {
        timerId: '0190a1f4-0000-7000-8000-00000000f002',
        kind: 'schedule',
        createdAt: clock - 86_400n,
        scheduledAt: clock + 7200n,
        cron: '0 9 * * *',
        tz: 'Europe/Berlin',
        slots: [clock + 7200n, clock + 93_600n, clock + 180_000n],
        note: 'Send the daily summary.',
      },
    ],
    clock,
  );
  // Pause, resume and cancel are for the owner and the admin. Only the archive of the agent refuses them.
  // A recognized inbox is the sample inbox or one that a person bound. The timers of the sample inbox are the
  // seeds above. A bound inbox has none: a list is empty, and a timer id gives the not-found of a missing timer.
  const timerInbox = (inboxPrn: string): void => {
    if (inboxPrn !== INBOX_PRN && !isNewInbox(inboxPrn)) throw agentsError(Code.PermissionDenied, 'forbidden');
  };
  const timerWrite = (inboxPrn: string): void => {
    timerInbox(inboxPrn);
    // Only the sample agent is archived by the option, so only the sample inbox refuses a write.
    if (options.archived === true && inboxPrn === INBOX_PRN) throw agentsError(Code.FailedPrecondition, 'agent-archived');
  };
  const timersOf = (inboxPrn: string): FakeTimers => (inboxPrn === INBOX_PRN ? timers : createFakeTimers([], clock));
  // Two external agents (SMA-1041): one enabled with a credential, one disabled with none. Nothing answers
  // at these addresses.
  const external = createFakeExternalAgents({
    orgId: ORG_ID,
    mayManage: owner,
    hostedNames: () => agents.filter((agent) => agent['archiveTime'] === undefined).map((agent) => agent['name'] as string),
    seeds: [
      { id: '0190a1f0-0000-7000-8000-00000000e101', label: 'travel-planner', description: 'Plans a trip.', url: 'https://travel.example.com/agent', healthPath: '/ping', credentialSet: true },
      { id: '0190a1f0-0000-7000-8000-00000000e102', label: 'price-watch', url: 'http://prices.example.com:8080/ag-ui', enabled: false, entryPaths: [] },
    ],
  });
  return {
    ...external,
    listAgents: (req) => ({ agents: req.orgPrn === ORG_PRN ? agents.filter((agent) => req.includeArchived || agent['archiveTime'] === undefined) : [] }),
    getAgent: (req) => {
      const agent = find(req.agentPrn);
      if (agent === undefined) throw agentsError(Code.PermissionDenied, 'forbidden');
      return { agent };
    },
    listInboxes: (req) => {
      if (find(req.agentPrn) === undefined) throw agentsError(Code.PermissionDenied, 'forbidden');
      return { inboxes: inboxes.filter((inbox) => inbox['agentPrn'] === req.agentPrn) };
    },
    getAgentOptions: (req) => {
      ownOrg(req.orgPrn);
      return DEV_AGENT_OPTIONS;
    },
    createAgent: (req) => {
      ownOrg(req.orgPrn);
      // As the host: the timer tools come as a set.
      const makesTimers = req.tools.includes('schedule_follow_up') || req.tools.includes('create_schedule');
      if (makesTimers && !(req.tools.includes('list_timers') && req.tools.includes('cancel_timer'))) {
        throw agentsError(Code.InvalidArgument, 'invalid-agent-field', 'a field of the agent is not valid', { field: 'tools' });
      }
      // As the host: the name of an active agent is unique in the organization, and the case counts.
      const labels = external.listExternalAgents({ orgPrn: ORG_PRN, includeArchived: false, pageSize: 100, pageToken: '' } as never).agents ?? [];
      if (agents.some((agent) => agent['name'] === req.name && agent['archiveTime'] === undefined) || labels.some((agent) => agent.label === req.name))
        throw agentsError(Code.AlreadyExists, 'agent-name-taken');
      const now = { seconds: BigInt(Math.floor(Date.now() / 1000)), nanos: 0 };
      const agent = agentFixture(randomUUID(), req.name, {
        model: req.model,
        instructions: req.instructions,
        tools: [...req.tools],
        createTime: now,
        updateTime: now,
        // 0 means "no stored value", and an Agent then has no field.
        context: { ...AGENT_CONTEXT, ...req.context, compactAtTokens: req.context?.compactAtTokens || undefined },
        egressDomains: [...(req.egressDomains?.domains ?? [])],
      });
      agents.push(agent);
      return { agent };
    },
    createInbox: (req) => {
      const agent = find(req.agentPrn);
      if (agent === undefined) throw agentsError(Code.PermissionDenied, 'forbidden');
      // As the host: no bind to an archived agent, and one inbox for each agent and principal.
      if (agent['archiveTime'] !== undefined || (options.archived === true && req.agentPrn === DEV_OPERATED_INBOX.agentPrn)) throw agentsError(Code.FailedPrecondition, 'agent-archived');
      const existing = inboxes.find((candidate) => candidate['agentPrn'] === req.agentPrn && candidate['principalPrn'] === req.principalPrn);
      if (existing !== undefined) {
        throw agentsError(Code.AlreadyExists, 'inbox-exists', 'the agent already has an inbox for this principal', { inbox: existing['inboxPrn'] as string });
      }
      const inbox = {
        inboxPrn: `prn:pgs:agents::${ORG_ID}:inbox/${randomUUID()}`,
        agentPrn: req.agentPrn,
        principalPrn: req.principalPrn,
        createTime: { seconds: BigInt(Math.floor(Date.now() / 1000)), nanos: 0 },
      };
      inboxes.push(inbox);
      return { inbox };
    },
    // The host filters on the request: an inbox with no dead event and no open approval is not in the "needs attention" list.
    listOperatedInboxes: (req) => {
      const now = operated();
      const needsAttention = Number(now['deadEvents']) > 0 || Number(now['openApprovals']) > 0;
      const listed = req.orgPrn === ORG_PRN && (!req.needsAttention || needsAttention) && (req.agentPrn === undefined || req.agentPrn === DEV_OPERATED_INBOX.agentPrn);
      // A new inbox needs no attention.
      const added =
        req.orgPrn === ORG_PRN && !req.needsAttention
          ? inboxes.filter((inbox) => isNewInbox(inbox['inboxPrn'] as string) && (req.agentPrn === undefined || req.agentPrn === inbox['agentPrn'])).map(newOperated)
          : [];
      return { inboxes: [...(listed ? [operated()] : []), ...added] };
    },
    getOperatedInbox: (req) => {
      const added = inboxes.find((inbox) => inbox['inboxPrn'] === req.inboxPrn);
      if (added !== undefined && isNewInbox(req.inboxPrn)) return { inbox: newOperated(added) };
      if (req.inboxPrn !== INBOX_PRN) throw agentsError(Code.PermissionDenied, 'forbidden');
      return { inbox: operated() };
    },
    listInboxEvents: (req) => {
      if (isNewInbox(req.inboxPrn)) return { events: [], access: accessOf(req.inboxPrn).access };
      if (req.inboxPrn !== INBOX_PRN) throw agentsError(Code.PermissionDenied, 'forbidden');
      const wanted = req.status === InboxEventStatus.UNSPECIFIED || req.status === state.status;
      return { events: wanted ? [eventNow()] : [], access };
    },
    getInboxEvent: (req) => {
      // An unknown inbox is `forbidden`. An event id that the inbox does not hold is NotFound, as the host answers it.
      if (req.inboxPrn !== INBOX_PRN) throw agentsError(Code.PermissionDenied, 'forbidden');
      if (req.eventId !== EVENT_ID) throw agentsError(Code.NotFound, 'not-found');
      // The only read that moves the state: the run of a replayed event ends at the third read.
      if (state.status === InboxEventStatus.PENDING && (state.reads += 1) >= 3) {
        const died = options.secondDeath === true;
        state.status = died ? InboxEventStatus.DEAD : InboxEventStatus.DONE;
        state.runs = [replayRun(state.replays, died), ...state.runs];
      }
      return {
        event: eventNow(),
        access,
        content: owner ? { subject: 'Printer on fire', dataJson: '{"ticket":42}', dataTruncated: false, lastError: 'the agent timed out' } : undefined,
        runs: state.runs.map(runView),
      };
    },
    listRuns: (req) => {
      if (req.scope.case === 'inboxPrn' && isNewInbox(req.scope.value)) return { runs: [] };
      if (req.scope.case !== 'inboxPrn' || req.scope.value !== INBOX_PRN) throw agentsError(Code.PermissionDenied, 'forbidden');
      return { runs: state.runs.map(runView) };
    },
    // The host filters on `inbox_prn` when the request has one.
    listPendingApprovals: (req) => ({
      approvals: approvalOpen() && req.orgPrn === ORG_PRN && (req.inboxPrn === undefined || req.inboxPrn === INBOX_PRN) ? [pendingRow()] : [],
    }),
    listMemoryFiles: (req) => {
      const files = memoryInbox(req.inboxPrn);
      return { files: files.list(), access: accessOf(req.inboxPrn).access, runActive: false, maxFileBytes: BigInt(files.limits.maxFileBytes) };
    },
    getMemoryFile: (req) => {
      const files = memoryInbox(req.inboxPrn);
      const view = accessOf(req.inboxPrn);
      if (!view.seesPrivate) throw agentsError(Code.PermissionDenied, 'forbidden');
      return { ...files.get(req.path), access: view.access, runActive: false, maxFileBytes: BigInt(files.limits.maxFileBytes) };
    },
    putMemoryFile: (req) => {
      memoryWrite(req.inboxPrn).put(req.path, req.content, req.expected);
      return {};
    },
    deleteMemoryFile: (req) => {
      memoryWrite(req.inboxPrn).delete(req.path, req.version);
      return {};
    },
    listTimers: (req) => {
      timerInbox(req.inboxPrn);
      timers.setNow(nowSeconds());
      const seen = req.inboxPrn === INBOX_PRN ? access : accessOf(req.inboxPrn).access;
      return {
        timers: timersOf(req.inboxPrn)
          .list(req.filter === TimerListFilter.FAILED ? 'failed' : 'live')
          .map((timer) => timerFor(timer, seen)),
        nextPageToken: '',
        access: seen,
      };
    },
    pauseTimer: (req) => {
      timerWrite(req.inboxPrn);
      timers.setNow(nowSeconds());
      const seen = req.inboxPrn === INBOX_PRN ? access : accessOf(req.inboxPrn).access;
      return { timer: timerFor(timersOf(req.inboxPrn).pause(req.timerId), seen), access: seen };
    },
    resumeTimer: (req) => {
      timerWrite(req.inboxPrn);
      timers.setNow(nowSeconds());
      const seen = req.inboxPrn === INBOX_PRN ? access : accessOf(req.inboxPrn).access;
      return { timer: timerFor(timersOf(req.inboxPrn).resume(req.timerId), seen), access: seen };
    },
    cancelTimer: (req) => {
      timerWrite(req.inboxPrn);
      timers.setNow(nowSeconds());
      const seen = req.inboxPrn === INBOX_PRN ? access : accessOf(req.inboxPrn).access;
      return { timer: timerFor(timersOf(req.inboxPrn).cancel(req.timerId), seen), access: seen };
    },
    // The host sets a dead event to pending. An event that is not dead gives `event-not-dead`. An archived agent gives `agent-archived`.
    replayInboxEvent: (req) => {
      if (req.inboxPrn !== INBOX_PRN) throw agentsError(Code.PermissionDenied, 'forbidden');
      if (req.eventId !== EVENT_ID) throw agentsError(Code.NotFound, 'not-found');
      if (state.status !== InboxEventStatus.DEAD) throw agentsError(Code.FailedPrecondition, 'event-not-dead');
      if (options.archived === true) throw agentsError(Code.FailedPrecondition, 'agent-archived');
      if (options.replayEndsApproval === true && approvalOpen()) {
        // Only the owner can confirm. The flag counts for the owner only.
        if (!owner || !req.confirmEndApproval) throw agentsError(Code.FailedPrecondition, 'replay-ends-approval');
        state.ended = true;
      }
      state.status = InboxEventStatus.PENDING;
      state.replays += 1;
      state.reads = 0;
      return { event: eventNow(), waitingOnApproval: options.waitingOnApproval === true };
    },
    // The dev user owns the inbox, so the decision is recorded once. A second, different decision is `approval-closed`.
    // An administrator, and a caller of another inbox, get `approval-forbidden`, as the real host answers (step 4).
    decidePendingApproval: (req) => {
      if (req.inboxPrn !== INBOX_PRN || !owner) throw agentsError(Code.PermissionDenied, 'approval-forbidden');
      if (req.approvalId !== DEV_APPROVAL.approvalId) throw agentsError(Code.NotFound, 'approval-not-found');
      if (state.ended || (state.decision !== undefined && state.decision !== req.decision)) throw agentsError(Code.FailedPrecondition, 'approval-closed');
      state.decision = req.decision;
      return { approval: { ...DEV_APPROVAL.approval, state: ApprovalState.DECIDED, decision: req.decision, decidedAt: AGENT_UPDATED } };
    },
  };
}
