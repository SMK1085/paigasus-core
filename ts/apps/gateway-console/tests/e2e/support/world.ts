// SPDX-License-Identifier: Apache-2.0
//
// The IAM and gateway state the e2e tier scripts (SMA-512 spec § 10.4; SMA-636 spec § 7.2).
// `setHandlers()` REPLACES the whole map, so worldHandlers() always returns the FULL set.
//
// STATEFUL since SMA-636. One worldHandlers() call is one world: it records the service accounts,
// the keys and the grants that the create, issue, revoke, archive and grant calls make, and every
// later answer of the SAME world reads them. harness.useWorld() starts a new world, so a test never
// sees another test's accounts. IsAuthorized about a SERVICE ACCOUNT answers from the recorded
// gateway_user grants, so the main row cannot show "Can call models: Yes" without a grant.
// IsAuthorized about the signed-in USER answers from an allow list, as in iam-console's world.
// A second grant of the same role at the same scope returns the existing grant (SMA-676 D9). With
// orgCreator, IsAuthorized(InvokeModel) about the user reads the grants too (SMA-676 § 7.3).
//
// The two-zone tier serves the iam-console app from this same world, so the handlers that app's
// organization page needs (listTeams, listMemberships) are here too.
//
// The vendor keys, models and grants are the stateful ModelService of
// @paigasus/console-core/testing (SMA-1019). With `gatewayPublicKey`, the world also answers the
// gateway's model route reads from that same state (model-routes.ts).
//
// PRNs are literal strings: @paigasus/console-core's prn-tenancy.ts imports server-only, which
// throws under Playwright. NodeStatus and ApiKeyStatus come from @paigasus/sdk's guard-free
// ./iam/types entry.
import { randomUUID } from 'node:crypto';
import { Code, ConnectError } from '@connectrpc/connect';
import { denial, modelWorldHandlers, type FakeIamHandlers, type FakeUsageHandlers } from '@paigasus/console-core/testing';
import { ApiKeyStatus, ModelProvider, NodeStatus, PrincipalKind, ToolGrantEnforcement, ToolGrantLevel, ToolGrantNameState } from '@paigasus/sdk/iam/types';
import { E2E_CREDENTIAL_ID, E2E_CREDENTIAL_NAME, E2E_MODEL, E2E_MODEL_ID, GATEWAY_OPENAI_KEY, modelRouteHandlers, type RouteNodes } from './model-routes';

export const PRINCIPAL_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0';
export const ORG_ID = '0190a100-0000-7000-8000-0000000000e1';
export const ORG_PRN = `prn:pgs:iam:::organization/${ORG_ID}`;
export const ORG_NAME = 'Acme Research';
export const TEAM_ID = '0190a1b2-0000-7000-8000-0000000000e2';
export const TEAM_PRN = `prn:pgs:iam::${ORG_ID}:team/${TEAM_ID}`;
export const TEAM_NAME = 'Platform Team';
export const PROJECT_ID = '0190a1c3-0000-7000-8000-0000000000e3';
export const PROJECT_PRN = `prn:pgs:iam::${ORG_ID}:project/${PROJECT_ID}`;
export const PROJECT_NAME = 'Inference Gateway';

/** The account `seedServiceAccount` puts into a world: owned by the organization, active, no key, no grant. */
export const SEEDED_SA_ID = '0190a1e5-0000-7000-8000-0000000000a1';
export const SEEDED_SA_PRN = `prn:pgs:iam:::principal/${SEEDED_SA_ID}`;
export const SEEDED_SA_NAME = 'seeded-bot';

/** The key `seedApiKey` puts on the seeded account (SMA-917): active, scoped to the organization. */
export const SEEDED_KEY_ID = '0190a1e5-0000-7000-8000-0000000000b1';
export const SEEDED_KEY_PREFIX = 'pgs_seeded_k';

/** The second person of `seedTableRows`. It has a grant and no membership. */
const SECOND_USER_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e4';

/** The role grants of `seedTableRows`: two people hold model access at the organization. */
const TABLE_ROW_GRANTS: readonly Grant[] = [
  { id: '0190a1d4-0000-7000-8000-0000000000f8', principalPrn: PRINCIPAL_PRN, roleKey: 'gateway_user', scopePrn: ORG_PRN },
  { id: '0190a1d4-0000-7000-8000-0000000000f9', principalPrn: SECOND_USER_PRN, roleKey: 'gateway_user', scopePrn: ORG_PRN },
];

const SECOND_CREDENTIAL_ID = '0190a1f1-0000-7000-8000-0000000000c2';
const SECOND_MODEL_ID = '0190a1f2-0000-7000-8000-0000000000d2';
const SECOND_MODEL = 'claude-e2e';

/** The vendor key and the model of `seedModels`. `seedTableRows` has them as its first row. */
const FIRST_CREDENTIAL = { id: E2E_CREDENTIAL_ID, scopePrn: ORG_PRN, name: E2E_CREDENTIAL_NAME, provider: ModelProvider.OPENAI, secret: GATEWAY_OPENAI_KEY };
const FIRST_MODEL = { id: E2E_MODEL_ID, scopePrn: ORG_PRN, name: E2E_MODEL, credentialId: E2E_CREDENTIAL_ID, vendorModel: E2E_MODEL, maxOutputTokens: 4096, contextWindowTokens: 128_000 };

/** The model registry of `seedTableRows`: two vendor keys, one model for each, and both models granted to TEAM. */
const TABLE_ROW_MODELS = {
  credentials: [FIRST_CREDENTIAL, { id: SECOND_CREDENTIAL_ID, scopePrn: ORG_PRN, name: 'e2e-anthropic', provider: ModelProvider.ANTHROPIC, secret: 'sk-e2e-anthropic-key' }],
  models: [
    FIRST_MODEL,
    { id: SECOND_MODEL_ID, scopePrn: ORG_PRN, name: SECOND_MODEL, credentialId: SECOND_CREDENTIAL_ID, vendorModel: SECOND_MODEL, maxOutputTokens: 4096, contextWindowTokens: 200_000 },
  ],
  grants: [
    { modelId: E2E_MODEL_ID, granteePrn: TEAM_PRN },
    { modelId: SECOND_MODEL_ID, granteePrn: TEAM_PRN },
  ],
};

/** Every token this world issues is this prefix and then 32 hex digits. */
export const TOKEN_PREFIX = 'pgs_e2e_';

export type Descriptor = { service: string; version: string; capabilities: string[] } | { status: number };
export const DEFAULT_IAM_DESCRIPTOR: Descriptor = { service: 'iam', version: '0.0.0-e2e', capabilities: ['iam.authz.cedar', 'iam.apikeys', 'iam.tool.policies', 'iam.models'] };
export const DEFAULT_GATEWAY_DESCRIPTOR: Descriptor = { service: 'gateway', version: '0.0.0-e2e', capabilities: ['gateway.chat.stream'] };

/** The default gateway with the usage capability (SMA-1149). */
export const USAGE_GATEWAY_DESCRIPTOR: Descriptor = { service: 'gateway', version: '0.0.0-e2e', capabilities: ['gateway.chat.stream', 'gateway.usage'] };

export type WorldOptions = {
  /** false: a first-time identity with no membership and no grant. Default: true. */
  readonly memberships?: boolean;
  /** What the fake IAM's `GET /v1/service-info` answers. Default: DEFAULT_IAM_DESCRIPTOR. */
  readonly iamDescriptor?: Descriptor;
  /** What the fake gateway's `GET /v1/service-info` answers. Default: DEFAULT_GATEWAY_DESCRIPTOR. */
  readonly gatewayDescriptor?: Descriptor;
  /** Replace single handlers, for example with one that throws denial(). */
  readonly overrides?: FakeIamHandlers;
  /** The actions IsAuthorized allows the SIGNED-IN USER. Default: every action. */
  readonly allow?: readonly string[];
  /** true: the FIRST GrantRole fails with an internal error; later ones succeed (§ 7.2 row 2). */
  readonly failFirstGrant?: boolean;
  /** true: the world starts with SEEDED_SA_*, owned by the organization. */
  readonly seedServiceAccount?: boolean;
  /**
   * SMA-917: with seedServiceAccount, the seeded account also has one active key (SEEDED_KEY_*)
   * scoped to ORG_PRN. Off by default: a key in every seed would add a ReadToolGrants question to
   * R16, R20 and the service account rows. Only R31 sets it.
   */
  readonly seedApiKey?: boolean;
  /** true: the user is project_admin of PROJECT only — no membership, and no organization access (§ 7.2 row 5). */
  readonly projectAdmin?: boolean;
  /**
   * SMA-676 § 7.3: the user CREATED the organization. It holds org_admin at ORG_PRN and is not an
   * org member (§ 1.1 fact 6), and IsAuthorized(InvokeModel) about the user answers from the
   * recorded gateway_user grants, as the service-account branch does. Off by default, so R24 and
   * R25 keep a user whose InvokeModel is allowed with no grant.
   */
  readonly orgCreator?: boolean;
  /**
   * true: the organization starts with one OpenAI vendor key (E2E_CREDENTIAL_NAME, no base URL) and
   * one model E2E_MODEL that uses it. The playground project always sets it.
   */
  readonly seedModels?: boolean;
  /**
   * true: each complete table of the console has two rows (R46). The people, vendor key, model and
   * team grant rows.
   */
  readonly seedTableRows?: boolean;
  /** The public key of the gateway: with it, the world answers the model route reads. */
  readonly gatewayPublicKey?: Buffer;
  /** SMA-1149: the answers of the fake UsageService. Default: none, so each call is denied. */
  readonly usage?: FakeUsageHandlers;
  /** true: the default gateway descriptor also has `gateway.usage`. Off by default, so no other row changes. */
  readonly usageCapability?: boolean;
};

const ACTIVE = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };
const CREATED = { createdAt: { seconds: 1_788_000_000n, nanos: 0 } };

const ORGANIZATION = { prn: ORG_PRN, slug: 'acme', name: ORG_NAME, ...ACTIVE };
const TEAM = { prn: TEAM_PRN, orgPrn: ORG_PRN, slug: 'platform', name: TEAM_NAME, ...ACTIVE };
const PROJECT = { prn: PROJECT_PRN, teamPrn: TEAM_PRN, orgPrn: ORG_PRN, slug: 'gateway', name: PROJECT_NAME, ...ACTIVE };

type Account = { readonly prn: string; readonly ownerPrn: string; readonly name: string; status: string };
type Key = {
  readonly id: string;
  readonly serviceAccountPrn: string;
  readonly scopePrn: string;
  readonly prefix: string;
  status: ApiKeyStatus;
  readonly expiresAt: { readonly seconds: bigint; readonly nanos: number } | undefined;
};
type Grant = { readonly id: string; readonly principalPrn: string; readonly roleKey: string; readonly scopePrn: string };

/** The tools the level above allows, in the catalog's order (SMA-917). */
const PARENT_TOOLS = ['github.create_issue', 'github.list_issues', 'web.search'] as const;

type Instant = { readonly seconds: bigint; readonly nanos: number };
type ToolGrantRecord = { names: string[]; revision: bigint; setBy: string; setAtLevel: ToolGrantLevel; updatedAt: Instant };

/**
 * The tool grants of one world (SMA-917), keyed by the API key id. ONE counter for the whole
 * world: a revision is never used again after a delete. Every read says the enforcement is OFF,
 * so the "off" notice shows. A stale expectedRevision is a gRPC Aborted with the reason
 * `tool-policy-version-conflict`, as IAM answers it.
 */
function toolGrantHandlers(): FakeIamHandlers {
  let nextRevision = 0n;
  const stored = new Map<string, ToolGrantRecord>();
  const keyOf = (subject: { readonly subject: { readonly value?: string | undefined } } | undefined): string => subject?.subject.value ?? '';
  const checkRevision = (key: string, expected: bigint): void => {
    if (expected !== (stored.get(key)?.revision ?? 0n)) throw denial({ code: Code.Aborted, reason: 'tool-policy-version-conflict' });
  };
  return {
    'toolPolicies.getToolGrant': (req) => {
      const grant = stored.get(keyOf(req.subject));
      return {
        restricted: grant !== undefined,
        names: (grant?.names ?? []).map((name) => ({ name, state: ToolGrantNameState.EFFECTIVE, blockedAt: ToolGrantLevel.UNSPECIFIED })),
        revision: grant?.revision ?? 0n,
        setBy: grant?.setBy ?? '',
        setAtLevel: grant?.setAtLevel ?? ToolGrantLevel.UNSPECIFIED,
        ...(grant === undefined ? {} : { updatedAt: grant.updatedAt }),
        parentEffective: PARENT_TOOLS.map((name) => ({ name, newNotSelected: false })),
        enforcement: ToolGrantEnforcement.OFF,
      };
    },
    'toolPolicies.putToolGrant': (req) => {
      const key = keyOf(req.subject);
      checkRevision(key, req.expectedRevision);
      nextRevision += 1n;
      stored.set(key, { names: [...req.names], revision: nextRevision, setBy: PRINCIPAL_PRN, setAtLevel: ToolGrantLevel.ORG, updatedAt: { seconds: 1_797_501_600n, nanos: 0 } });
      return { result: { case: 'accepted', value: { revision: nextRevision } } };
    },
    'toolPolicies.deleteToolGrant': (req) => {
      const key = keyOf(req.subject);
      checkRevision(key, req.expectedRevision);
      stored.delete(key);
      return { result: { case: 'accepted', value: { revision: 0n } } };
    },
  };
}

const notFound = (): Error => denial({ code: Code.NotFound, reason: 'not-found' });

/** A grant at `scopePrn` covers `resourcePrn` when it is the same node or its organization (Cedar's `resource in ?resource`). */
function covers(scopePrn: string, resourcePrn: string): boolean {
  return scopePrn === resourcePrn || (scopePrn === ORG_PRN && resourcePrn.startsWith(`prn:pgs:iam::${ORG_ID}:`));
}

/** IAM's offset paging: limit 0 is the server default of 50. */
function page<T>(items: readonly T[], request: { readonly limit: number; readonly offset: bigint }): T[] {
  const start = Number(request.offset);
  return items.slice(start, start + (request.limit === 0 ? 50 : request.limit));
}

/** The signed-in user's OWN role grants (myScopes() lists them). */
function userGrants(projectAdmin: boolean, withScopes: boolean, orgCreator: boolean): Grant[] {
  if (projectAdmin) return [{ id: '0190a1d4-0000-7000-8000-0000000000f6', principalPrn: PRINCIPAL_PRN, roleKey: 'project_admin', scopePrn: PROJECT_PRN }];
  const own: Grant[] = withScopes ? [{ id: '0190a1d4-0000-7000-8000-0000000000f3', principalPrn: PRINCIPAL_PRN, roleKey: 'project_viewer', scopePrn: PROJECT_PRN }] : [];
  if (orgCreator) own.push({ id: '0190a1d4-0000-7000-8000-0000000000f7', principalPrn: PRINCIPAL_PRN, roleKey: 'org_admin', scopePrn: ORG_PRN });
  return own;
}

export function worldHandlers(options: WorldOptions = {}): FakeIamHandlers {
  const projectAdmin = options.projectAdmin === true;
  const orgCreator = options.orgCreator === true;
  // F9: the org creator holds org_admin but is not a member (§ 1.1 fact 6), so whoAmI reports NO
  // org/team membership for it.
  const withScopes = (options.memberships ?? true) && !projectAdmin && !orgCreator;
  const allow = options.allow === undefined ? null : new Set(options.allow);
  const accounts: Account[] = options.seedServiceAccount === true ? [{ prn: SEEDED_SA_PRN, ownerPrn: ORG_PRN, name: SEEDED_SA_NAME, status: 'active' }] : [];
  const keys: Key[] =
    options.seedServiceAccount === true && options.seedApiKey === true
      ? [{ id: SEEDED_KEY_ID, serviceAccountPrn: SEEDED_SA_PRN, scopePrn: ORG_PRN, prefix: SEEDED_KEY_PREFIX, status: ApiKeyStatus.ACTIVE, expiresAt: undefined }]
      : [];
  const grants: Grant[] = options.seedTableRows === true ? [...TABLE_ROW_GRANTS] : [];
  let grantFailuresLeft = options.failFirstGrant === true ? 1 : 0;

  const accountView = (account: Account) => ({ prn: account.prn, ownerPrn: account.ownerPrn, name: account.name, status: account.status, audit: CREATED });
  const keyView = (key: Key) => ({
    id: key.id,
    serviceAccountPrn: key.serviceAccountPrn,
    scopePrn: key.scopePrn,
    prefix: key.prefix,
    status: key.status,
    ...(key.expiresAt === undefined ? {} : { expiresAt: { seconds: key.expiresAt.seconds, nanos: key.expiresAt.nanos } }),
    audit: CREATED,
  });
  const accountAt = (prn: string): Account => {
    const account = accounts.find((candidate) => candidate.prn === prn);
    if (account === undefined) throw notFound();
    return account;
  };
  /** A call a project_admin may not make: it reads the organization or the team (§ 7.2 row 5). */
  const organizationOnly = (): void => {
    if (projectAdmin) throw denial();
  };
  /** A principal is a service account when the world made it one; every other principal is a user. */
  const isServiceAccount = (prn: string): boolean => accounts.some((account) => account.prn === prn);
  const ofKind = (prn: string, kind: PrincipalKind): boolean => kind === PrincipalKind.UNSPECIFIED || (kind === PrincipalKind.SERVICE_ACCOUNT) === isServiceAccount(prn);
  const grantsAt = (): Grant[] => [...userGrants(projectAdmin, withScopes, orgCreator), ...grants];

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

  const routeNodes: RouteNodes = { orgPrn: ORG_PRN, teams: [{ prn: TEAM_PRN }], projects: [{ prn: PROJECT_PRN, teamPrn: TEAM_PRN }] };
  const modelWorld = modelWorldHandlers({
    nodes: { organizations: [{ prn: ORG_PRN }], teams: routeNodes.teams, projects: routeNodes.projects },
    ...(options.seedModels === true && {
      credentials: [FIRST_CREDENTIAL],
      models: [FIRST_MODEL],
    }),
    ...(options.seedTableRows === true && TABLE_ROW_MODELS),
  });
  // `secrets` is not an RPC, so it does not go into the handler map.
  const modelHandlers: FakeIamHandlers = Object.fromEntries(Object.entries(modelWorld).filter(([method]) => method !== 'secrets'));

  return {
    ...modelHandlers,
    ...(options.gatewayPublicKey !== undefined && modelRouteHandlers(modelWorld, routeNodes, options.gatewayPublicKey)),
    // Both authn reads answer the SAME principal. The console calls whoAmI (SMA-632); introspect
    // stays scripted because IAM still serves it and a test may drive it directly.
    'authn.introspect': e2ePrincipal,
    'authn.whoAmI': e2ePrincipal,
    // The bare principal request (myScopes) keeps its old answer. A request with a scope, a role or a
    // kind is IAM's query path (SMA-676 D2, D6): exact scope match, principal order, IAM's paging.
    'authz.listRoleGrants': (req) => {
      const query = req.scopePrn !== '' || req.roleKey !== '' || req.principalKind !== PrincipalKind.UNSPECIFIED;
      if (!query) return { grants: userGrants(projectAdmin, withScopes, orgCreator) };
      const hits = grantsAt()
        .filter(
          (grant) =>
            (req.principalPrn === '' || grant.principalPrn === req.principalPrn) &&
            (req.scopePrn === '' || grant.scopePrn === req.scopePrn) &&
            (req.roleKey === '' || grant.roleKey === req.roleKey) &&
            ofKind(grant.principalPrn, req.principalKind),
        )
        .sort((a, b) => (a.principalPrn < b.principalPrn ? -1 : a.principalPrn > b.principalPrn ? 1 : a.id < b.id ? -1 : 1));
      return { grants: page(hits, req) };
    },
    'authz.isAuthorized': (req) => {
      if (req.principalPrn === PRINCIPAL_PRN) {
        // SMA-676 § 7.3: the org creator's InvokeModel answers from the recorded grants.
        if (orgCreator && req.action === 'InvokeModel') {
          const allowed = grants.some((grant) => grant.principalPrn === PRINCIPAL_PRN && grant.roleKey === 'gateway_user' && covers(grant.scopePrn, req.resourcePrn));
          return { allowed, determiningPolicies: [], reason: '' };
        }
        return { allowed: allow === null || allow.has(req.action), determiningPolicies: [], reason: '' };
      }
      // About a service account: only InvokeModel, and only from a recorded gateway_user grant.
      const allowed = req.action === 'InvokeModel' && grants.some((grant) => grant.principalPrn === req.principalPrn && grant.roleKey === 'gateway_user' && covers(grant.scopePrn, req.resourcePrn));
      return { allowed, determiningPolicies: [], reason: '' };
    },
    'authz.grantRole': (req) => {
      if (grantFailuresLeft > 0) {
        grantFailuresLeft -= 1;
        throw new ConnectError('the e2e world fails this grant', Code.Internal);
      }
      // SMA-676 D9: a second grant of the same role at the same scope returns the existing grant.
      const existing = grants.find((grant) => grant.principalPrn === req.principalPrn && grant.roleKey === req.roleKey && grant.scopePrn === req.scopePrn);
      if (existing !== undefined) return { grant: existing };
      const grant: Grant = { id: randomUUID(), principalPrn: req.principalPrn, roleKey: req.roleKey, scopePrn: req.scopePrn };
      grants.push(grant);
      return { grant };
    },
    'authz.revokeRole': (req) => {
      const index = grants.findIndex((grant) => grant.id === req.id);
      if (index === -1) throw notFound();
      grants.splice(index, 1);
      return {};
    },
    'tenancy.getOrganization': (req) => {
      organizationOnly();
      if (req.prn !== ORG_PRN) throw notFound();
      return { organization: ORGANIZATION };
    },
    'tenancy.getTeam': (req) => {
      organizationOnly();
      if (req.prn !== TEAM_PRN) throw notFound();
      return { team: TEAM };
    },
    'tenancy.getProject': (req) => {
      if (req.prn !== PROJECT_PRN) throw notFound();
      return { project: PROJECT };
    },
    'tenancy.listTeams': (req) => {
      organizationOnly();
      return { teams: req.orgPrn === ORG_PRN ? [TEAM] : [] };
    },
    'tenancy.listProjects': (req) => ({ projects: req.teamPrn === TEAM_PRN ? [PROJECT] : [] }),
    // `filter` is a oneof: its type includes `{ case: undefined }`, so narrow instead of annotating.
    // SMA-676: the org creator is no member of the org; the kind filter keeps only users.
    'tenancy.listMemberships': (req) => {
      const nodePrn = req.filter.case === 'nodePrn' ? req.filter.value : '';
      if (orgCreator && nodePrn === ORG_PRN) return { memberships: [] };
      if (!ofKind(PRINCIPAL_PRN, req.principalKind)) return { memberships: [] };
      return { memberships: [{ id: '0190a1d4-0000-7000-8000-0000000000f4', principalPrn: PRINCIPAL_PRN, nodePrn }] };
    },
    'serviceAccounts.createServiceAccount': (req) => {
      const name = req.name.trim();
      if (accounts.some((account) => account.ownerPrn === req.ownerPrn && account.name === name)) throw denial({ code: Code.AlreadyExists, reason: 'service-account-name-conflict' });
      const account: Account = { prn: `prn:pgs:iam:::principal/${randomUUID()}`, ownerPrn: req.ownerPrn, name, status: 'active' };
      accounts.push(account);
      return { serviceAccount: accountView(account) };
    },
    'serviceAccounts.getServiceAccount': (req) => ({ serviceAccount: accountView(accountAt(req.prn)) }),
    'serviceAccounts.listServiceAccounts': (req) => ({
      serviceAccounts: page(
        accounts.filter((account) => account.ownerPrn === req.ownerPrn),
        req,
      ).map(accountView),
    }),
    // IAM disables the principal; its key rows stay ACTIVE (spec § 3.1). The console shows them inactive.
    'serviceAccounts.archiveServiceAccount': (req) => {
      accountAt(req.prn).status = 'disabled';
      return {};
    },
    'serviceAccounts.issueApiKey': (req) => {
      accountAt(req.serviceAccountPrn);
      const token = `${TOKEN_PREFIX}${randomUUID().replaceAll('-', '')}`;
      const key: Key = {
        id: randomUUID(),
        serviceAccountPrn: req.serviceAccountPrn,
        scopePrn: req.scopePrn,
        prefix: token.slice(0, 12),
        status: ApiKeyStatus.ACTIVE,
        expiresAt: req.expiresAt === undefined ? undefined : { seconds: req.expiresAt.seconds, nanos: req.expiresAt.nanos },
      };
      keys.push(key);
      return { apiKey: keyView(key), token };
    },
    'serviceAccounts.revokeApiKey': (req) => {
      const key = keys.find((candidate) => candidate.id === req.id);
      if (key === undefined) throw notFound();
      key.status = ApiKeyStatus.REVOKED;
      return {};
    },
    'serviceAccounts.listApiKeys': (req) => ({
      apiKeys: page(
        keys.filter((key) => key.serviceAccountPrn === req.serviceAccountPrn),
        req,
      ).map(keyView),
    }),
    ...toolGrantHandlers(),
    ...options.overrides,
  };
}
