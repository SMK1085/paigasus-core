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
import { randomUUID } from 'node:crypto';
import { Code } from '@connectrpc/connect';
import { InvitationFailure, InvitationState, NodeStatus, PrincipalKind } from '@paigasus/sdk/iam/types';
import { agentsError, type FakeAgentsHandlers } from './fake-agents';
import type { GatewayDescriptorBody } from './fake-gateway';
import { denial, type FakeIamHandlers, type ServiceDescriptorBody } from './fake-iam';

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

type OrganizationNode = typeof ORGANIZATION;
type TeamNode = typeof TEAM;
type ProjectNode = typeof PROJECT;

/**
 * iam.authz.cedar gates myScopes() (src/scopes.ts:116-118); iam.audit gates the audit page;
 * iam.deadletters gates the dead-letters page (SMA-629 D2); iam.authn.grants means WhoAmI
 * populates role_grants (SMA-633 D9); iam.invitations means IAM takes invites (SMA-930). A current IAM always
 * reports the last three.
 */
export const DEV_IAM_DESCRIPTOR: ServiceDescriptorBody = {
  service: 'iam',
  version: '0.0.0-dev',
  capabilities: ['iam.authz.cedar', 'iam.audit', 'iam.deadletters', 'iam.authn.grants', 'iam.invitations'],
};

export const DEV_GATEWAY_DESCRIPTOR: GatewayDescriptorBody = { service: 'gateway', version: '0.0.0-dev', capabilities: ['gateway.chat.stream'] };

/**
 * What the dev stack's agent host reports at `/v1/service-info`. `agents.registry` turns on the agent
 * list and the agent page of the agents console.
 */
export const DEV_AGENTS_DESCRIPTOR: GatewayDescriptorBody = { service: 'agents', version: '0.0.0-dev', capabilities: ['agents.registry'] };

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
  };
  const invitations = new Map<string, DevInvitation>();
  const grants: DevGrant[] = [{ id: '0190a1d4-0000-7000-8000-00000000d103', principalPrn: PRINCIPAL_PRN, roleKey: 'project_viewer', scopePrn: PROJECT_PRN }];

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

  return {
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
      };
      invitations.set(invitation.id, invitation);
      return { invitation };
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
    'tenancy.listTeams': () => ({ teams: [...teams.values()] }),
    'tenancy.listProjects': () => ({ projects: [...projects.values()] }),
    'tenancy.listMemberships': (req) => ({
      memberships:
        req.principalKind === PrincipalKind.SERVICE_ACCOUNT
          ? []
          : [{ id: '0190a1d4-0000-7000-8000-00000000d104', principalPrn: PRINCIPAL_PRN, nodePrn: req.filter.case === 'nodePrn' ? req.filter.value : '' }],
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

/**
 * The agent host the DEV STACK talks to: the registry reads for the three sample agents. A call
 * for another organization gets an empty list. An unknown agent gets PermissionDenied (GetAgent and ListInboxes) with the reason
 * `forbidden`, as the real host answers it, so a caller cannot probe for ids.
 */
export function devAgentsWorld(): FakeAgentsHandlers {
  const find = (agentPrn: string): Record<string, unknown> | undefined => SAMPLE_AGENTS.find((agent) => agent['agentPrn'] === agentPrn);
  return {
    listAgents: (req) => ({ agents: req.orgPrn === ORG_PRN ? SAMPLE_AGENTS.filter((agent) => req.includeArchived || agent['archiveTime'] === undefined) : [] }),
    getAgent: (req) => {
      const agent = find(req.agentPrn);
      if (agent === undefined) throw agentsError(Code.PermissionDenied, 'forbidden');
      return { agent };
    },
    listInboxes: (req) => {
      if (find(req.agentPrn) === undefined) throw agentsError(Code.PermissionDenied, 'forbidden');
      return { inboxes: SAMPLE_INBOXES.filter((inbox) => inbox['agentPrn'] === req.agentPrn) };
    },
  };
}
