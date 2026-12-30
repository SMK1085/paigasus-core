// SPDX-License-Identifier: Apache-2.0
//
// The IAM that the e2e tier talks to: one organization with a team and a project, a grant on a
// project in a second organization, and an audit entry. `worldHandlers()` always returns the FULL
// handler set, because the fake's setHandlers() REPLACES the whole map (Task 11). Every key an
// override uses must therefore exist in the default set below.
//
// One piece of state: an organization that CreateOrganization makes is in every later
// ListOrganizations answer of the same world. Each worldHandlers() call starts with none, so a
// test cannot see the organizations of an earlier test. R6 uses it to prove that the action
// refreshes the page (P5b-16).
//
// SMA-629: the outbox handlers are in the default set too, because every override key must exist
// there. They hold two seeded dead letters with RFC 4122 ids, per worldHandlers() call; replay and
// discard remove the entry, and an unknown id answers NotFound, as IAM does. SMA-661 made them a
// factory, deadLetterHandlers(), so R20 can script a THIRD entry and a page size of one through
// `overrides` without changing the two-entry world that R17 counts. They match the parked-time
// window as IAM does (both bounds inclusive), page with a keyset cursor, and serve bulk replay.
//
// PRNs are literal strings: @paigasus/console-core's prn-tenancy.ts imports server-only, which
// throws under Playwright. NodeStatus comes from @paigasus/sdk's guard-free ./iam/types entry, and
// IamAction is a TYPE import, which the compiler erases (SMA-630).
import { randomBytes, randomUUID } from 'node:crypto';
import { Code } from '@connectrpc/connect';
import type { IamAction } from '@paigasus/console-core';
import { denial, type FakeIamHandlers } from '@paigasus/console-core/testing';
import { InvitationFailure, InvitationState, NodeStatus, PrincipalKind, ToolGrantEnforcement, ToolGrantLevel, ToolGrantNameState } from '@paigasus/sdk/iam/types';

export const PRINCIPAL_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0';
export const ORG_ID = '0190a100-0000-7000-8000-0000000000e1';
export const TEAM_ID = '0190a1b2-0000-7000-8000-0000000000e2';
export const PROJECT_ID = '0190a1c3-0000-7000-8000-0000000000e3';
export const OTHER_ORG_ID = '0190a100-0000-7000-8000-0000000000e4';
export const OTHER_TEAM_ID = '0190a1b2-0000-7000-8000-0000000000e5';
export const OTHER_PROJECT_ID = '0190a1c3-0000-7000-8000-0000000000e6';
export const NEW_ORG_ID = '0190a100-0000-7000-8000-0000000000e7';

export const ORG_PRN = `prn:pgs:iam:::organization/${ORG_ID}`;
export const TEAM_PRN = `prn:pgs:iam::${ORG_ID}:team/${TEAM_ID}`;
export const PROJECT_PRN = `prn:pgs:iam::${ORG_ID}:project/${PROJECT_ID}`;
export const OTHER_TEAM_PRN = `prn:pgs:iam::${OTHER_ORG_ID}:team/${OTHER_TEAM_ID}`;
export const OTHER_PROJECT_PRN = `prn:pgs:iam::${OTHER_ORG_ID}:project/${OTHER_PROJECT_ID}`;

export const ORG_NAME = 'Acme Research';
export const TEAM_NAME = 'Platform Team';
export const PROJECT_NAME = 'Inference Gateway';
export const OTHER_PROJECT_NAME = 'Shared Models';
export const AUDIT_ACTION = 'CreateTeam';

/**
 * The Cedar action names the app asks IsAuthorized about. `satisfies` holds each entry to
 * @paigasus/console-core's IamAction, and tests/unit/world-actions.test.ts holds the SET to
 * IAM_ACTIONS (SMA-630 spec § 5.1).
 */
export const ALL_ACTIONS = [
  'ManageToolGrants',
  'ReadToolGrants',
  'ManageAgents',
  'ManageExternalAgents',
  'ListOrganizations',
  'CreateOrganization',
  'RenameOrganization',
  'ArchiveOrganization',
  'RestoreOrganization',
  'CreateTeam',
  'RenameTeam',
  'ArchiveTeam',
  'RestoreTeam',
  'CreateProject',
  'RenameProject',
  'ArchiveProject',
  'RestoreProject',
  'AttachMembership',
  'DetachMembership',
  'ListTeams',
  'ListProjects',
  'ListMemberships',
  'ListRoleGrants',
  'ListAuditLog',
  'ListPolicies',
  // SMA-928: the Users nav entry.
  'SearchUsers',
  // SMA-629: the Dead letters nav entry.
  'ListOutboxDeadLetters',
  // SMA-661: the replay affordance of the dead-letters page. Without it the default world DENIES
  // replay, the page hides every Replay button, and R17 fails at its Replay click.
  'ReplayOutboxDeadLetter',
  // SMA-636: the gateway settings. This zone asks none of them, but the SET must equal IAM_ACTIONS.
  'CreateServiceAccount',
  'ArchiveServiceAccount',
  'IssueApiKey',
  'RevokeApiKey',
  'GrantRole',
  // SMA-676: the gateway zone's "Model access for people". This zone asks none, but the SET must equal IAM_ACTIONS.
  'RevokeRole',
  // SMA-1019: the gateway zone's Models page. This zone asks none, but the SET must equal IAM_ACTIONS.
  'ReadModels',
  'ManageModels',
  'ManageModelGrants',
] as const satisfies readonly IamAction[];

export type Descriptor = { service: string; version: string; capabilities: string[] } | { status: number };
export const DEFAULT_DESCRIPTOR: Descriptor = { service: 'iam', version: '0.0.0-e2e', capabilities: ['iam.authz.cedar', 'iam.audit', 'iam.tool.policies'] };

export const DEAD_LETTER_A_ID = '0190a1f0-0000-7000-8000-0000000000d1';
export const DEAD_LETTER_B_ID = '0190a1f0-0000-7000-8000-0000000000d2';

/**
 * An IAM that serves OutboxService (SMA-629). The FULL Descriptor shape — service, version and
 * capabilities — because the type needs all three. DEFAULT_DESCRIPTOR keeps its two keys, so a
 * test that does not ask for this one meets an older IAM (AC 2).
 */
export const DEAD_LETTERS_DESCRIPTOR: Descriptor = { service: 'iam', version: '0.0.0-e2e', capabilities: ['iam.authz.cedar', 'iam.audit', 'iam.deadletters'] };

/**
 * An IAM that takes invites and invite links (SMA-930, SMA-974). Like DEAD_LETTERS_DESCRIPTOR it is not the default:
 * a test that does not ask for it meets an IAM with no `iam.invitation.links`, and the page shows no invite controls.
 */
export const INVITATIONS_DESCRIPTOR: Descriptor = { service: 'iam', version: '0.0.0-e2e', capabilities: ['iam.authz.cedar', 'iam.audit', 'iam.invitations', 'iam.invitation.links'] };

/** R11 (SMA-917): the dead letters AND the tool policies, so the Tools pages show the panel. */
export const DEAD_LETTERS_AND_TOOLS_DESCRIPTOR: Descriptor = {
  service: 'iam',
  version: '0.0.0-e2e',
  capabilities: ['iam.authz.cedar', 'iam.audit', 'iam.deadletters', 'iam.tool.policies'],
};

export type WorldOptions = {
  /** The actions IsAuthorized allows. Default: all of them. */
  readonly allow?: readonly string[];
  /** false: a first-time identity with no membership and no grant. Default: true. */
  readonly memberships?: boolean;
  /** What GET /v1/service-info answers. Default: DEFAULT_DESCRIPTOR. */
  readonly descriptor?: Descriptor;
  /**
   * The verified email of the signed-in user, as the invite preview compares it (SMA-974). Default: absent, and
   * every invite matches. A value that is not the email of the invite makes the preview answer
   * `emailMatches: false`.
   */
  readonly signedInEmail?: string;
  /** Replace single handlers, for example with one that throws denial(). */
  readonly overrides?: FakeIamHandlers;
};

const notFound = (): Error => denial({ code: Code.NotFound, reason: 'not-found' });

export type DeadLetterFixture = {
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

/** The two dead letters every world starts with, plus `extra` (SMA-661: R20's third entry). */
export function seededDeadLetters(extra: readonly DeadLetterFixture[] = []): Map<string, DeadLetterFixture> {
  const entries: DeadLetterFixture[] = [
    {
      id: DEAD_LETTER_A_ID,
      occurredAt: { seconds: 1_788_000_000n, nanos: 0 },
      eventType: 'iam.team.created',
      schemaVersion: 1,
      aggregatePrn: TEAM_PRN,
      actorPrn: PRINCIPAL_PRN,
      payload: '{"slug":"platform"}',
      correlationId: 'corr-dead-letter-a',
      attempts: 5,
      parkedAt: { seconds: 1_788_000_300n, nanos: 0 },
      lastError: 'nats: no responders available for request',
    },
    {
      id: DEAD_LETTER_B_ID,
      occurredAt: { seconds: 1_788_000_600n, nanos: 0 },
      eventType: 'iam.project.created',
      schemaVersion: 1,
      aggregatePrn: PROJECT_PRN,
      actorPrn: '',
      payload: '{"slug":"gateway"}',
      correlationId: '',
      attempts: 5,
      parkedAt: { seconds: 1_788_000_900n, nanos: 0 },
      lastError: '',
    },
    ...extra,
  ];
  return new Map(entries.map((entry) => [entry.id, entry]));
}

function takeDeadLetter(deadLetters: Map<string, DeadLetterFixture>, id: string): DeadLetterFixture {
  const entry = deadLetters.get(id);
  if (entry === undefined) throw notFound();
  deadLetters.delete(id);
  return entry;
}

export const DEAD_LETTER_C_ID = '0190a1f0-0000-7000-8000-0000000000d3';

/**
 * R20's third entry (SMA-661 spec § 7.4). It is NOT in seededDeadLetters()'s default: R17 counts two
 * rows. It was parked on 2026-08-17, before R20's window starts, so the window leaves it out of the
 * list and out of the bulk replay. Its id is the highest, so it heads an unfiltered list.
 */
export const DEAD_LETTER_C: DeadLetterFixture = {
  id: DEAD_LETTER_C_ID,
  occurredAt: { seconds: 1_786_999_700n, nanos: 0 },
  eventType: 'iam.organization.created',
  schemaVersion: 1,
  aggregatePrn: ORG_PRN,
  actorPrn: PRINCIPAL_PRN,
  payload: '{"slug":"acme"}',
  correlationId: 'corr-dead-letter-c',
  attempts: 5,
  parkedAt: { seconds: 1_787_000_000n, nanos: 0 },
  lastError: 'nats: timeout',
};

export type InvitationFixture = {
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

const INVITE_LIFETIME_SECONDS = 14n * 24n * 60n * 60n;

/** The inviter that the preview names. */
export const INVITER_NAME = 'Ada Admin';

/**
 * The invitation handlers over one map (SMA-930, SMA-974). Create stores a pending invite with a link that expires
 * 14 days from now, as IAM does, and answers the link token once. A live invite for the same email (ASCII lower
 * case) at the node answers AlreadyExists `invitation-already-exists`. List answers the invites of the node,
 * oldest first, with `hasLink` and no token. Renew makes a new token and ends the old one. Preview and Accept
 * find the invite by token: an unknown, used or replaced token answers NotFound `invitation-invalid`, and the
 * first Accept wins. Accept removes the invite from the list. Cancel removes one, and an unknown id answers
 * NotFound. Each worldHandlers() call starts with its own empty map and its own tokens.
 */
export function invitationHandlers(invites: Map<string, InvitationFixture>, options: { readonly signedInEmail?: string } = {}): FakeIamHandlers {
  const tokens = new Map<string, string>();
  const invalid = (): Error => denial({ code: Code.NotFound, reason: 'invitation-invalid' });
  const byToken = (token: string): InvitationFixture => {
    const id = tokens.get(token);
    const invite = id === undefined ? undefined : invites.get(id);
    if (invite === undefined) throw invalid();
    return invite;
  };
  const newLink = (invite: InvitationFixture): string => {
    for (const [token, id] of tokens) if (id === invite.id) tokens.delete(token);
    const token = randomBytes(32).toString('base64url');
    tokens.set(token, invite.id);
    invite.hasLink = true;
    invite.linkCreatedAt = { seconds: BigInt(Math.floor(Date.now() / 1000)), nanos: 0 };
    return token;
  };
  return {
    'invitations.createInvitation': (req) => {
      const email = req.email.trim();
      const key = email.toLowerCase();
      if ([...invites.values()].some((invite) => invite.nodePrn === req.nodePrn && invite.email.toLowerCase() === key)) {
        throw denial({ code: Code.AlreadyExists, reason: 'invitation-already-exists' });
      }
      const now = BigInt(Math.floor(Date.now() / 1000));
      const invitation: InvitationFixture = {
        id: randomUUID(),
        email,
        nodePrn: req.nodePrn,
        roleKey: req.roleKey,
        invitedByPrn: PRINCIPAL_PRN,
        createdAt: { seconds: now, nanos: 0 },
        expiresAt: { seconds: now + INVITE_LIFETIME_SECONDS, nanos: 0 },
        state: InvitationState.PENDING,
        failure: InvitationFailure.UNSPECIFIED,
        hasLink: false,
      };
      invites.set(invitation.id, invitation);
      const linkToken = newLink(invitation);
      return { invitation, linkToken };
    },
    'invitations.listInvitations': (req) => ({ invitations: [...invites.values()].filter((invite) => invite.nodePrn === req.nodePrn) }),
    'invitations.cancelInvitation': (req) => {
      if (!invites.delete(req.id)) throw notFound();
      for (const [token, id] of tokens) if (id === req.id) tokens.delete(token);
      return {};
    },
    'invitations.renewInvitationLink': (req) => {
      const invitation = invites.get(req.id);
      if (invitation === undefined) throw notFound();
      const linkToken = newLink(invitation);
      return { invitation, linkToken };
    },
    'invitations.previewInvitation': (req) => {
      const invite = byToken(req.linkToken);
      return {
        nodePrn: invite.nodePrn,
        nodeName: ORG_NAME,
        orgName: '',
        roleKey: invite.roleKey,
        inviterName: INVITER_NAME,
        email: invite.email,
        expiresAt: invite.expiresAt,
        emailMatches: options.signedInEmail === undefined || options.signedInEmail.toLowerCase() === invite.email.toLowerCase(),
      };
    },
    'invitations.acceptInvitation': (req) => {
      const invite = byToken(req.linkToken);
      tokens.delete(req.linkToken);
      invites.delete(invite.id);
      return { nodePrn: invite.nodePrn };
    },
  };
}

/** A protobuf Timestamp, as a fixture and a decoded request both carry it. */
type Instant = { readonly seconds: bigint; readonly nanos: number };

const nanosOf = (instant: Instant): bigint => instant.seconds * 1_000_000_000n + BigInt(instant.nanos);

/** The list and bulk-replay filter. An absent bound is no filter (iam.proto:662-665). */
type DeadLetterScope = { readonly eventType: string; readonly parkedFrom?: Instant | undefined; readonly parkedTo?: Instant | undefined };

/** IAM's match: event_type exactly, `parked_at >= from` and `parked_at <= to` (pg_dead_letters.rs:100,104). */
function inScope(entry: DeadLetterFixture, scope: DeadLetterScope): boolean {
  if (scope.eventType !== '' && entry.eventType !== scope.eventType) return false;
  if (scope.parkedFrom !== undefined && nanosOf(entry.parkedAt) < nanosOf(scope.parkedFrom)) return false;
  return scope.parkedTo === undefined || nanosOf(entry.parkedAt) <= nanosOf(scope.parkedTo);
}

/**
 * The four outbox handlers over one map of dead letters (SMA-661 spec § 7.4). `pageSize` bounds a
 * list page below the console's limit of 50, so a test can page through a few entries; the default
 * leaves the request's limit alone. The cursor is keyset, like IAM's: the last id of the previous
 * page, and the next page holds the ids below it.
 */
export function deadLetterHandlers(deadLetters: Map<string, DeadLetterFixture>, pageSize = Number.POSITIVE_INFINITY): FakeIamHandlers {
  // The ONE shared filter, so list and bulk replay can never disagree on which rows match. Order is
  // sorted separately by each handler below, since IAM orders the two RPCs differently.
  const matching = (scope: DeadLetterScope): DeadLetterFixture[] => [...deadLetters.values()].filter((entry) => inScope(entry, scope));
  return {
    // IAM orders list by id DESCENDING.
    'outbox.listDeadLetters': (req) => {
      const rest = matching(req)
        .sort((a, b) => (a.id < b.id ? 1 : -1))
        .filter((entry) => req.cursor === '' || entry.id < req.cursor);
      const entries = rest.slice(0, Math.min(req.limit, pageSize));
      const last = entries.at(-1);
      return { entries, nextCursor: rest.length > entries.length && last !== undefined ? last.id : '' };
    },
    'outbox.replayDeadLetter': (req) => ({ entry: takeDeadLetter(deadLetters, req.id) }),
    'outbox.discardDeadLetter': (req) => ({ entry: takeDeadLetter(deadLetters, req.id) }),
    // At most max_rows of the matching entries, oldest first, as IAM's bulk_replay_sql orders by id
    // ASCENDING (pg_dead_letters.rs:68), so repeated calls walk the backlog forward. There is no
    // 10000 clamp here: the console refuses a larger budget before it calls.
    'outbox.bulkReplayDeadLetters': (req) => {
      const replayed = matching(req)
        .sort((a, b) => (a.id < b.id ? -1 : 1))
        .slice(0, Number(req.maxRows));
      for (const entry of replayed) deadLetters.delete(entry.id);
      return { replayed: BigInt(replayed.length) };
    },
  };
}

/** The tools the parent level allows, in the catalog's order (SMA-917). */
const PARENT_TOOLS = ['github.create_issue', 'github.list_issues', 'web.search'] as const;

/**
 * The tool grants of one world (SMA-917 spec § 6). ONE counter for the whole world: a revision is
 * never used again after a delete. The map is keyed by the subject PRN.
 */
export type ToolGrantWorld = {
  nextRevision: bigint;
  grants: Map<string, { names: string[]; revision: bigint; setBy: string; setAtLevel: ToolGrantLevel; updatedAt: Instant }>;
};

export function newToolGrantWorld(): ToolGrantWorld {
  return { nextRevision: 0n, grants: new Map() };
}

const subjectKeyOf = (subject: { readonly subject: { readonly case: string | undefined; readonly value?: string | undefined } } | undefined): string => subject?.subject.value ?? '';

/**
 * getToolGrant, putToolGrant and deleteToolGrant over `state`. A stale expectedRevision is a
 * gRPC Aborted with reason `tool-policy-version-conflict`, as IAM answers it, not a `rejected` result.
 */
export function toolGrantHandlers(state: ToolGrantWorld): FakeIamHandlers {
  const checkRevision = (key: string, expected: bigint): void => {
    const stored = state.grants.get(key)?.revision ?? 0n;
    if (expected !== stored) throw denial({ code: Code.Aborted, reason: 'tool-policy-version-conflict' });
  };
  return {
    'toolPolicies.getToolGrant': (req) => {
      const grant = state.grants.get(subjectKeyOf(req.subject));
      return {
        restricted: grant !== undefined,
        names: (grant?.names ?? []).map((name) => ({ name, state: ToolGrantNameState.EFFECTIVE, blockedAt: ToolGrantLevel.UNSPECIFIED })),
        revision: grant?.revision ?? 0n,
        setBy: grant?.setBy ?? '',
        setAtLevel: grant?.setAtLevel ?? ToolGrantLevel.UNSPECIFIED,
        ...(grant === undefined ? {} : { updatedAt: grant.updatedAt }),
        parentEffective: PARENT_TOOLS.map((name) => ({ name, newNotSelected: false })),
        enforcement: ToolGrantEnforcement.LOG_ONLY,
      };
    },
    'toolPolicies.putToolGrant': (req) => {
      const key = subjectKeyOf(req.subject);
      checkRevision(key, req.expectedRevision);
      state.nextRevision += 1n;
      state.grants.set(key, {
        names: [...req.names],
        revision: state.nextRevision,
        setBy: PRINCIPAL_PRN,
        setAtLevel: ToolGrantLevel.ORG,
        updatedAt: { seconds: 1_797_501_600n, nanos: 0 },
      });
      return { result: { case: 'accepted', value: { revision: state.nextRevision } } };
    },
    'toolPolicies.deleteToolGrant': (req) => {
      const key = subjectKeyOf(req.subject);
      checkRevision(key, req.expectedRevision);
      state.grants.delete(key);
      return { result: { case: 'accepted', value: { revision: 0n } } };
    },
  };
}

/**
 * Every scripted node is active. Without a status a node reads as UNSPECIFIED, and every row and
 * header would show "Status unknown" (SMA-630 spec § 8).
 */
const ACTIVE = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };

const E2E_USER = { prn: PRINCIPAL_PRN, email: 'e2e-user@paigasus.test', displayName: 'E2E User', status: 'active' };
const E2E_USER_CREATED = { seconds: 1_788_000_000n, nanos: 0 };

// Named constants, not `Map.get()` results, where a response lists them: the handlers are typed per
// method (Task 11), and a repeated field must not hold `undefined`.
const ORGANIZATION = { prn: ORG_PRN, slug: 'acme', name: ORG_NAME, ...ACTIVE };
const TEAM = { prn: TEAM_PRN, orgPrn: ORG_PRN, slug: 'platform', name: TEAM_NAME, ...ACTIVE };
const PROJECT = { prn: PROJECT_PRN, teamPrn: TEAM_PRN, orgPrn: ORG_PRN, slug: 'gateway', name: PROJECT_NAME, ...ACTIVE };

const ORGANIZATIONS = new Map([[ORG_PRN, ORGANIZATION]]);
const TEAMS = new Map([
  [TEAM_PRN, TEAM],
  [OTHER_TEAM_PRN, { prn: OTHER_TEAM_PRN, orgPrn: `prn:pgs:iam:::organization/${OTHER_ORG_ID}`, slug: 'shared', name: 'Shared Team', ...ACTIVE }],
]);
const PROJECTS = new Map([
  [PROJECT_PRN, PROJECT],
  [OTHER_PROJECT_PRN, { prn: OTHER_PROJECT_PRN, teamPrn: OTHER_TEAM_PRN, orgPrn: `prn:pgs:iam:::organization/${OTHER_ORG_ID}`, slug: 'models', name: OTHER_PROJECT_NAME, ...ACTIVE }],
]);

function organizationAt(prn: string): typeof ORGANIZATION {
  const organization = ORGANIZATIONS.get(prn);
  if (organization === undefined) throw notFound();
  return organization;
}

function teamAt(prn: string): typeof TEAM {
  const team = TEAMS.get(prn);
  if (team === undefined) throw notFound();
  return team;
}

function projectAt(prn: string): typeof PROJECT {
  const project = PROJECTS.get(prn);
  if (project === undefined) throw notFound();
  return project;
}

/**
 * The policies of the world (SMA-1117): two system role templates, the system static policy and one
 * custom static policy.
 */
export const WORLD_POLICIES = [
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

export function worldHandlers(options: WorldOptions = {}): FakeIamHandlers {
  const allow = new Set<string>(options.allow ?? ALL_ACTIONS);
  const withScopes = options.memberships ?? true;
  const created: { prn: string; slug: string; name: string; status: NodeStatus; effectiveStatus: NodeStatus }[] = [];
  const e2ePrincipal = () => ({
    principalPrn: PRINCIPAL_PRN,
    status: 'active',
    issuer: 'fake-idp',
    subject: 'e2e-user',
    memberships: withScopes
      ? [
          { id: '0190a1d4-0000-7000-8000-0000000000f1', principalPrn: PRINCIPAL_PRN, nodePrn: ORG_PRN },
          { id: '0190a1d4-0000-7000-8000-0000000000f2', principalPrn: PRINCIPAL_PRN, nodePrn: TEAM_PRN },
        ]
      : [],
  });
  return {
    // Both authn reads answer the SAME principal. The console calls whoAmI (SMA-632); introspect
    // stays scripted because IAM still serves it and a test may drive it directly.
    'authn.introspect': e2ePrincipal,
    'authn.whoAmI': e2ePrincipal,
    'authz.isAuthorized': (req: { action: string }) => ({ allowed: allow.has(req.action), determiningPolicies: [], reason: '' }),
    // SMA-931 (R1/M8): like IAM, an empty scopePrn and an unset principalKind are NO filter. `myScopes`
    // sends a principal-only request, so it still gets every grant of the e2e principal.
    'authz.listRoleGrants': (req) => {
      const grants = withScopes
        ? [
            { id: '0190a1d4-0000-7000-8000-0000000000f3', principalPrn: PRINCIPAL_PRN, roleKey: 'project_viewer', scopePrn: OTHER_PROJECT_PRN },
            { id: '0190a1d4-0000-7000-8000-0000000000f6', principalPrn: PRINCIPAL_PRN, roleKey: 'org_admin', scopePrn: ORG_PRN },
          ]
        : [];
      // The e2e principal is a user: a service-account read (kind 2) finds none of its grants.
      if (req.principalKind === PrincipalKind.SERVICE_ACCOUNT) return { grants: [] };
      return { grants: grants.filter((grant) => ((req.scopePrn ?? '') === '' || grant.scopePrn === req.scopePrn) && ((req.roleKey ?? '') === '' || grant.roleKey === req.roleKey)) };
    },
    // SMA-1117: the policies of the roles pages.
    'authz.listPolicies': () => ({ policies: [...WORLD_POLICIES] }),
    'tenancy.getOrganization': (req: { prn: string }) => ({ organization: organizationAt(req.prn) }),
    'tenancy.getTeam': (req: { prn: string }) => ({ team: teamAt(req.prn) }),
    'tenancy.getProject': (req: { prn: string }) => ({ project: projectAt(req.prn) }),
    'tenancy.listOrganizations': () => ({ organizations: [...ORGANIZATIONS.values(), ...created] }),
    'tenancy.listTeams': () => ({ teams: [TEAM] }),
    'tenancy.listProjects': () => ({ projects: [PROJECT] }),
    // `filter` is a oneof: its type includes `{ case: undefined }`, so narrow instead of annotating.
    'tenancy.listMemberships': (req) => ({
      memberships:
        req.principalKind === PrincipalKind.SERVICE_ACCOUNT
          ? []
          : [{ id: '0190a1d4-0000-7000-8000-0000000000f4', principalPrn: PRINCIPAL_PRN, nodePrn: req.filter.case === 'nodePrn' ? req.filter.value : ORG_PRN }],
    }),
    // SMA-931: the members page asks for the names of its rows.
    'users.batchGetUsers': (req) => ({
      users: [E2E_USER].filter((user) => req.principalPrns.includes(user.prn)),
    }),
    // SMA-1118: the user page reads the identities of a user by email.
    'users.findUserByEmail': (req: { email: string }) => {
      if (req.email !== E2E_USER.email) throw notFound();
      return {
        user: {
          ...E2E_USER,
          audit: { createdAt: E2E_USER_CREATED },
          externalIdentities: [{ id: '0190a1d4-0000-7000-8000-0000000000f8', issuer: 'https://idp.paigasus.test', subject: 'e2e-user', audit: { createdAt: E2E_USER_CREATED } }],
        },
      };
    },
    'authz.grantRole': (req) => ({ grant: { id: '0190a1d4-0000-7000-8000-0000000000f7', principalPrn: req.principalPrn, roleKey: req.roleKey, scopePrn: req.scopePrn } }),
    'authz.revokeRole': () => ({}),
    'tenancy.createOrganization': (req: { slug: string; name: string }) => {
      const organization = { prn: `prn:pgs:iam:::organization/${NEW_ORG_ID}`, slug: req.slug, name: req.name, ...ACTIVE };
      created.push(organization);
      return { organization };
    },
    'tenancy.createTeam': (req: { orgPrn: string; slug: string; name: string }) => ({ team: { prn: TEAM_PRN, orgPrn: req.orgPrn, slug: req.slug, name: req.name, ...ACTIVE } }),
    'tenancy.createProject': (req: { teamPrn: string; slug: string; name: string }) => ({
      project: { prn: PROJECT_PRN, teamPrn: req.teamPrn, orgPrn: ORG_PRN, slug: req.slug, name: req.name, ...ACTIVE },
    }),
    // SMA-630: the nine lifecycle RPCs. Each returns the scripted node unchanged. A test that needs
    // the node to change (R14) scripts stateful handlers through `overrides`.
    'tenancy.renameOrganization': (req: { prn: string }) => ({ organization: organizationAt(req.prn) }),
    'tenancy.archiveOrganization': (req: { prn: string }) => ({ organization: organizationAt(req.prn) }),
    'tenancy.restoreOrganization': (req: { prn: string }) => ({ organization: organizationAt(req.prn) }),
    'tenancy.renameTeam': (req: { prn: string }) => ({ team: teamAt(req.prn) }),
    'tenancy.archiveTeam': (req: { prn: string }) => ({ team: teamAt(req.prn) }),
    'tenancy.restoreTeam': (req: { prn: string }) => ({ team: teamAt(req.prn) }),
    'tenancy.renameProject': (req: { prn: string }) => ({ project: projectAt(req.prn) }),
    'tenancy.archiveProject': (req: { prn: string }) => ({ project: projectAt(req.prn) }),
    'tenancy.restoreProject': (req: { prn: string }) => ({ project: projectAt(req.prn) }),
    'tenancy.attachMembership': (req: { principalPrn: string; nodePrn: string }) => ({
      membership: { id: '0190a1d4-0000-7000-8000-0000000000f5', principalPrn: req.principalPrn, nodePrn: req.nodePrn },
    }),
    'tenancy.detachMembership': () => ({}),
    'audit.listAuditEntries': () => ({
      entries: [
        {
          id: 'audit-e2e-1',
          occurredAt: { seconds: 1_788_000_000n, nanos: 0 },
          actorPrn: PRINCIPAL_PRN,
          action: AUDIT_ACTION,
          resourcePrn: ORG_PRN,
          outcome: 'allow',
          determiningPolicies: [],
          detailJson: '{}',
          correlationId: 'corr-audit-e2e',
        },
      ],
      nextCursor: '',
    }),
    // SMA-629 and SMA-661: the four outbox handlers over this world's own two seeded entries.
    ...deadLetterHandlers(seededDeadLetters()),
    // SMA-930: no user exists in this world, so the picker's search finds nobody and the exact-email lookup
    // misses. The invitation handlers keep their invites per worldHandlers() call.
    'users.searchUsers': () => ({ users: [] }),
    'users.lookupUserForMembership': () => {
      throw notFound();
    },
    ...invitationHandlers(new Map(), options.signedInEmail === undefined ? {} : { signedInEmail: options.signedInEmail }),
    // SMA-917: the tool grants, over this world's own state.
    ...toolGrantHandlers(newToolGrantWorld()),
    ...options.overrides,
  };
}
