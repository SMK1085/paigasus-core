// SPDX-License-Identifier: Apache-2.0
//
// The state of IAM and of the agent host that the e2e tier scripts. setHandlers() REPLACES the whole
// map, so each function here returns the full set.
//
// PRNs are literal strings: the PRN helpers of @paigasus/console-core import server-only, which throws
// under Playwright. NodeStatus comes from the guard-free ./iam/types entry of @paigasus/sdk.
import { Code } from '@connectrpc/connect';
import { agentsError, createFakeExternalAgents, denial, type FakeAgentsHandlers, type FakeExternalAgentSeed, type FakeIamHandlers } from '@paigasus/console-core/testing';
import { NodeStatus } from '@paigasus/sdk/iam/types';

import { createFakeAgentAccess, type FakeAgentAccessOptions } from '../../support/fake-agent-access';
import { agentId, agentPrn, INBOX_PRINCIPAL_PRN, ORG_ID, ORG_PRN, PRINCIPAL_PRN } from './ids';
import { createOps, INBOX_A_AGENT_INDEX, INBOX_A_PRN, INBOX_B_AGENT_INDEX, INBOX_B_PRN, type Ops, type OpsOptions } from './ops-world';

export { agentId, agentPrn, INBOX_PRINCIPAL_PRN, ORG_ID, ORG_PRN, PRINCIPAL_PRN };
export const ORG_NAME = 'Acme Research';

/** The page size of the app (lib/page-token.ts). One agent more than that makes a second page. */
const PAGE_SIZE = 50;
export const AGENT_COUNT = PAGE_SIZE + 1;
/** The cursor of the second page. The characters need URL encoding, so a lost encoding gives a bad cursor. */
export const PAGE_2_TOKEN = 'p2+/=&cursor';

export const agentName = (index: number): string => `agent-${String(index).padStart(2, '0')}`;
/** A name and a model id with no space, about 120 characters: a table cell cannot wrap them at a space. */
export const LONG_NAME = `long-${'n'.repeat(115)}`;
export const LONG_MODEL = `long-${'m'.repeat(115)}`;
/** The agent that has the long name and the long model id when `WorldOptions.longText` is set. */
// The long-text agent is the agent of inbox A, so its page also shows an inbox row.
export const LONG_TEXT_AGENT_INDEX = INBOX_A_AGENT_INDEX;
/** An agent id that the host does not know. */
export const UNKNOWN_AGENT_ID = '0190a1f0-0000-7000-8000-00000000ffff';

/** The external agent of the world, and the id of an external agent that a test registers (SMA-1041). */
export const EXTERNAL_AGENT_ID = agentId(2000);
export const EXTERNAL_AGENT_LABEL = 'travel-planner';
export const EXTERNAL_AGENT_URL = 'https://travel.example.com/private-name/run';
export const NEW_EXTERNAL_AGENT_ID = agentId(2001);

/**
 * The credentials that the leak scan gives to an external agent (SMA-1045). The characters `<&">` prove
 * the escaped forms of `variants()` (leak.ts). The `refused` value has spaces, so the console refuses it.
 */
export const AGENT_CREDENTIAL_CANARIES = { registered: 'canary-<&">-registered-81c2', replaced: 'canary-<&">-replaced-93d4', moved: 'canary-<&">-moved-a5e6', refused: 'canary refused 5b7e' } as const;

const CREATED = { seconds: 1_788_000_000n, nanos: 0 };

export type Descriptor = { service: string; version: string; capabilities: string[] };
export const IAM_DESCRIPTOR: Descriptor = { service: 'iam', version: '0.0.0-e2e', capabilities: ['iam.authz.cedar'] };
export const AGENTS_DESCRIPTOR: Descriptor = {
  service: 'agents',
  version: '0.0.0-e2e',
  capabilities: ['agents.registry', 'agents.operations', 'agents.approvals', 'agents.memory', 'agents.timers', 'agents.authoring', 'agents.external', 'agents.external.credential'],
};

/** What a new agent can use on the fake host (SMA-1001). */
export const AGENT_OPTIONS = {
  models: ['claude-sonnet-5-5', 'claude-opus-5-5'],
  tools: ['memory', 'send_message'],
  egressAllowDomains: ['*.example.com'],
  gatewayOrgTaken: false,
};
/** The id of the first agent that a test creates, and of the first inbox that a test binds. */
export const NEW_AGENT_ID = agentId(1000);
export const newInboxId = (index: number): string => `0190a1f1-0000-7000-8000-${String(0xc000 + index).padStart(12, '0')}`;

/** The service accounts that the organization node owns. The dialog offers the active one only. */
export const BUILD_BOT_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000c1';
const SERVICE_ACCOUNTS = [
  { prn: BUILD_BOT_PRN, ownerPrn: ORG_PRN, name: 'build-bot', status: 'active' },
  { prn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000c2', ownerPrn: ORG_PRN, name: 'retired-bot', status: 'disabled' },
];

/** Two people of the organization, for the access card (SMA-1073). */
export const ANN = { prn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000d1', email: 'ann@example.test', displayName: 'Ann Lee' } as const;
export const BOB = { prn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000d2', email: 'bob@example.test', displayName: 'Bob Ray' } as const;

export type WorldOptions = {
  /** The grants of the role `agent_user`, and what IAM permits (SMA-1073). */
  readonly access?: Partial<FakeAgentAccessOptions>;
  /** The instructions of every agent. */
  readonly instructions?: string;
  /** Give the first agent a name and a model id of 120 characters with no space (LONG_NAME, LONG_MODEL). */
  readonly longText?: boolean;
  /** What the gateway detected, and what an admin declared, for the external agent (SMA-1054). */
  readonly externalFramework?: Pick<FakeExternalAgentSeed, 'detection' | 'history' | 'declaredFramework'>;
  /** `false`: an older agent host, with no framework field and no SetDeclaredFramework. */
  readonly externalFrameworks?: boolean;
  /** The caller has only ReadAgents for external agents: no path of an address and no change. */
  readonly externalReadOnly?: boolean;
  /**
   * `registrar`: only ManageExternalAgents, the role `external_agent_registrar`. `none`: neither that right nor
   * ReadAgents. Both get no hosted agent.
   */
  readonly rights?: 'registrar' | 'none';
  /** The external agent of the world is archived. */
  readonly externalArchived?: boolean;
  /** The external agent of the world has a stored credential. */
  readonly externalCredentialSet?: boolean;
  /** The host has the public key setting. The default is true. */
  readonly externalCredentialsConfigured?: boolean;
  /** The URL of the external agent, in its parsed form. The default is EXTERNAL_AGENT_URL. */
  readonly externalUrl?: string;
  /** The version of the external agent. The default is 1. */
  readonly externalVersion?: bigint;
  /** What the gateway and the calls found out about the external agent. The default is no check. */
  readonly externalObservation?: Pick<FakeExternalAgentSeed, 'reachability' | 'reachabilityReason' | 'lastCheckTime' | 'lastSuccessTime' | 'credentialResult' | 'credentialCheckTime'>;
  /** Replace single handlers of the agent host, for example with one that throws agentsError(). */
  readonly agents?: FakeAgentsHandlers;
  /** The operator side of the host: inboxes, events, runs and approvals (ops-world.ts). */
  readonly ops?: OpsOptions;
};

export function iamHandlers(options: WorldOptions = {}): FakeIamHandlers {
  return {
    ...createFakeAgentAccess({ orgPrn: ORG_PRN, people: [ANN, BOB], accounts: SERVICE_ACCOUNTS, ...options.access }).handlers,
    'authn.whoAmI': () => ({
      principalPrn: PRINCIPAL_PRN,
      status: 'active',
      issuer: 'fake-idp',
      subject: 'e2e-user',
      memberships: [{ id: '0190a1d4-0000-7000-8000-0000000000f1', principalPrn: PRINCIPAL_PRN, nodePrn: ORG_PRN }],
    }),
    'tenancy.getOrganization': (req) => {
      if (req.prn !== ORG_PRN) throw denial({ code: Code.NotFound, reason: 'not-found' });
      return { organization: { prn: ORG_PRN, slug: 'acme', name: ORG_NAME, status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE } };
    },
  };
}

export function agentsHandlers(options: WorldOptions = {}, ops: Ops = createOps(options.ops)): FakeAgentsHandlers {
  const agents = Array.from({ length: AGENT_COUNT }, (_, index) => ({
    agentPrn: agentPrn(agentId(index + 1)),
    orgPrn: ORG_PRN,
    name: options.longText === true && index + 1 === LONG_TEXT_AGENT_INDEX ? LONG_NAME : agentName(index + 1),
    model: options.longText === true && index + 1 === LONG_TEXT_AGENT_INDEX ? LONG_MODEL : 'claude-sonnet-5-5',
    instructions: options.instructions ?? 'Answer in short sentences.',
    tools: ['search'],
    version: 1n,
    createTime: CREATED,
    updateTime: CREATED,
  }));
  // The inboxes that a test binds. Each world starts with none.
  const bound: { inboxPrn: string; agentPrn: string; principalPrn: string; createTime: typeof CREATED }[] = [];
  let created = 0;
  // The host answers a refused and an unknown resource in the same way, so a caller cannot probe for ids.
  const forbidden = (): Error => agentsError(Code.PermissionDenied, 'forbidden');
  // The same map as the stateful world (ops-world.ts): inbox A belongs to agent 2, inbox B to agent 3, and
  // no other agent has an inbox until a test binds one.
  const inboxesOf = (agent: string): typeof bound => {
    const principalPrn = options.ops?.role === 'admin' ? INBOX_PRINCIPAL_PRN : PRINCIPAL_PRN;
    const fixed = [
      { prn: INBOX_A_PRN, agent: agentPrn(agentId(INBOX_A_AGENT_INDEX)) },
      { prn: INBOX_B_PRN, agent: agentPrn(agentId(INBOX_B_AGENT_INDEX)) },
    ];
    return [
      ...fixed.filter((inbox) => inbox.agent === agent).map((inbox) => ({ inboxPrn: inbox.prn, agentPrn: inbox.agent, principalPrn, createTime: CREATED })),
      ...bound.filter((inbox) => inbox.agentPrn === agent),
    ];
  };
  const external = createFakeExternalAgents({
    orgId: ORG_ID,
    mayManage: options.externalReadOnly !== true && options.rights !== 'none',
    mayRead: options.rights === undefined,
    hostedNames: () => agents.map((agent) => agent.name),
    newId: () => NEW_EXTERNAL_AGENT_ID,
    now: () => CREATED.seconds,
    credentialsConfigured: options.externalCredentialsConfigured ?? true,
    frameworks: options.externalFrameworks ?? true,
    seeds: [
      {
        id: EXTERNAL_AGENT_ID,
        label: EXTERNAL_AGENT_LABEL,
        description: 'Plans a trip.',
        url: options.externalUrl ?? EXTERNAL_AGENT_URL,
        healthPath: '/ping',
        archived: options.externalArchived === true,
        credentialSet: options.externalCredentialSet === true,
        version: options.externalVersion ?? 1n,
        ...options.externalObservation,
        ...options.externalFramework,
      },
    ],
  });
  return {
    ...external,
    listAgents: (req) => {
      if (req.orgPrn !== ORG_PRN || options.rights !== undefined) throw forbidden();
      if (req.pageToken !== '' && req.pageToken !== PAGE_2_TOKEN) throw agentsError(Code.InvalidArgument, 'invalid-cursor');
      const start = req.pageToken === '' ? 0 : PAGE_SIZE;
      const end = start + req.pageSize;
      return { agents: agents.slice(start, end), nextPageToken: end < agents.length ? PAGE_2_TOKEN : '' };
    },
    getAgent: (req) => {
      const agent = agents.find((candidate) => candidate.agentPrn === req.agentPrn);
      if (agent === undefined || options.rights !== undefined) throw forbidden();
      return { agent };
    },
    listInboxes: (req) => ({ inboxes: inboxesOf(req.agentPrn), nextPageToken: '' }),
    getAgentOptions: (req) => {
      if (req.orgPrn !== ORG_PRN) throw forbidden();
      return AGENT_OPTIONS;
    },
    createAgent: (req) => {
      if (req.orgPrn !== ORG_PRN) throw forbidden();
      // As the host: the name of an active agent is unique in the organization. No agent here is archived.
      if (agents.some((agent) => agent.name === req.name)) throw agentsError(Code.AlreadyExists, 'agent-name-taken');
      const agent = {
        agentPrn: agentPrn(agentId(1000 + created)),
        orgPrn: ORG_PRN,
        name: req.name,
        model: req.model,
        instructions: req.instructions,
        tools: [...req.tools],
        version: 1n,
        createTime: CREATED,
        updateTime: CREATED,
      };
      created += 1;
      agents.push(agent);
      return { agent };
    },
    createInbox: (req) => {
      if (!agents.some((agent) => agent.agentPrn === req.agentPrn)) throw forbidden();
      // As the host: one inbox for each agent and principal.
      const existing = inboxesOf(req.agentPrn).find((inbox) => inbox.principalPrn === req.principalPrn);
      if (existing !== undefined) throw agentsError(Code.AlreadyExists, 'inbox-exists', 'the agent already has an inbox for this principal', { inbox: existing.inboxPrn });
      const inbox = {
        inboxPrn: `prn:pgs:agents::${ORG_ID}:inbox/${newInboxId(bound.length)}`,
        agentPrn: req.agentPrn,
        principalPrn: req.principalPrn,
        createTime: CREATED,
      };
      bound.push(inbox);
      return { inbox };
    },
    // The operator RPCs of the stateful world. The handlers of a test come last and win.
    ...ops.handlers,
    ...options.agents,
  };
}
