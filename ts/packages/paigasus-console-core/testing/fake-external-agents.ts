// SPDX-License-Identifier: Apache-2.0
//
// The external agents of ONE organization, with the rules of the real registry (SMA-1039 spec 5.2, 5.3
// and 6.1). The integration tests, the dev world and the e2e world share it, so the three cannot drift
// apart.
//
// WHAT IT KNOWS. The field rules, the label that is unique among the active agents, the limit of active
// agents, the version check, the archive, and the redacted address for a caller with only ReadAgents.
// WHAT IT DOES NOT KNOW. Paging: a list has one page. The change record. An error names the field and
// never holds the value, as the host does.
//
// It imports NO `server-only` module, for the reason fake-agents.ts gives.
import { randomUUID } from 'node:crypto';
import type { MessageInitShape } from '@bufbuild/protobuf';
import { Code } from '@connectrpc/connect';
import { AgentEntryPath, AgentReachability, type ExternalAgentSchema, ExternalAgentProtocol } from '@paigasus/proto/agents';
import { agentsError, type FakeAgentsHandlers } from './fake-agents';

const RESERVED_LABELS: readonly string[] = ['mcp', 'inbox-run', 'approvals'];
const DESCRIPTION_MAX_CHARS = 512;
const URL_MAX_BYTES = 2048;
const HEALTH_PATH_MAX_BYTES = 256;
const DEFAULT_LIMIT = 50;

type Timestamp = { readonly seconds: bigint; readonly nanos: number };
type ExternalAgentInit = MessageInitShape<typeof ExternalAgentSchema>;

type Stored = {
  readonly id: string;
  readonly label: string;
  description: string;
  url: string;
  enabled: boolean;
  entryPaths: AgentEntryPath[];
  allowSystemMessages: boolean;
  healthPath: string;
  version: bigint;
  routeGeneration: bigint;
  readonly createTime: Timestamp;
  updateTime: Timestamp;
  archiveTime?: Timestamp;
};

/** One external agent at the start. The URL must have its parsed form. */
export type FakeExternalAgentSeed = {
  readonly id: string;
  readonly label: string;
  readonly url: string;
  readonly description?: string;
  readonly enabled?: boolean;
  readonly entryPaths?: readonly AgentEntryPath[];
  readonly allowSystemMessages?: boolean;
  readonly healthPath?: string;
  readonly archived?: boolean;
};

export type FakeExternalAgentsOptions = {
  readonly orgId: string;
  readonly seeds?: readonly FakeExternalAgentSeed[];
  /** The caller has ManageExternalAgents. The default is true. With false, the caller has only ReadAgents. */
  readonly mayManage?: boolean;
  /** The names of the active hosted agents: a label cannot be one of them. */
  readonly hostedNames?: () => readonly string[];
  readonly limit?: number;
  readonly newId?: () => string;
  readonly now?: () => bigint;
};

type ExternalMethod = 'registerExternalAgent' | 'getExternalAgent' | 'listExternalAgents' | 'updateExternalAgent' | 'setExternalAgentEnabled' | 'archiveExternalAgent';

/** The handlers answer at once, so the dev world can use them. */
export type FakeExternalAgentsHandlers = {
  [K in ExternalMethod]: (req: Parameters<NonNullable<FakeAgentsHandlers[K]>>[0]) => Awaited<ReturnType<NonNullable<FakeAgentsHandlers[K]>>>;
};

const bytes = (text: string): number => new TextEncoder().encode(text).length;
const hasControl = (text: string): boolean => /\p{Cc}/u.test(text);
const invalid = (field: string): Error => agentsError(Code.InvalidArgument, 'invalid-agent-field', 'a field of the agent is not valid', { field });
const forbidden = (): Error => agentsError(Code.PermissionDenied, 'forbidden');

function checkLabel(label: string): void {
  if (!/^[A-Za-z0-9_-]{1,64}$/.test(label) || RESERVED_LABELS.includes(label.toLowerCase())) throw invalid('label');
}

function checkedDescription(text: string): string {
  if ([...text].length > DESCRIPTION_MAX_CHARS || hasControl(text)) throw invalid('description');
  return text;
}

function checkedUrl(raw: string): string {
  if (bytes(raw) > URL_MAX_BYTES || /[?#\s]/.test(raw) || hasControl(raw) || !URL.canParse(raw)) throw invalid('url');
  const authority = (raw.split('://')[1] ?? '').split('/')[0] ?? '';
  const url = new URL(raw);
  if (!['http:', 'https:'].includes(url.protocol) || authority === '' || authority.includes('@') || bytes(url.href) > URL_MAX_BYTES) throw invalid('url');
  return url.href;
}

function checkedEntryPaths(paths: readonly AgentEntryPath[]): AgentEntryPath[] {
  if (paths.some((path) => path !== AgentEntryPath.INTERACTIVE)) throw invalid('entry_paths');
  return [...new Set(paths)];
}

/** An empty text means "no health path". */
function checkedHealthPath(path: string): string {
  if (path === '') return path;
  const dotSegment = path.split('/').some((segment) => ['.', '..'].includes(segment.toLowerCase().replaceAll('%2e', '.')));
  if (bytes(path) > HEALTH_PATH_MAX_BYTES || !path.startsWith('/') || path.startsWith('//') || /[\\?#]/.test(path) || hasControl(path) || dotSegment) throw invalid('health_path');
  return path;
}

export function createFakeExternalAgents(options: FakeExternalAgentsOptions): FakeExternalAgentsHandlers {
  const orgPrn = `prn:pgs:iam:::organization/${options.orgId}`;
  const prnOf = (id: string): string => `prn:pgs:agents::${options.orgId}:agent/${id}`;
  const mayManage = options.mayManage ?? true;
  const now = (): Timestamp => ({ seconds: options.now?.() ?? BigInt(Math.floor(Date.now() / 1000)), nanos: 0 });
  const start = now();
  const stored: Stored[] = (options.seeds ?? []).map((seed) => ({
    id: seed.id,
    label: seed.label,
    description: seed.description ?? '',
    url: seed.url,
    enabled: seed.enabled ?? true,
    entryPaths: [...(seed.entryPaths ?? [AgentEntryPath.INTERACTIVE])],
    allowSystemMessages: seed.allowSystemMessages ?? false,
    healthPath: seed.healthPath ?? '',
    version: 1n,
    routeGeneration: 1n,
    createTime: start,
    updateTime: start,
    ...(seed.archived === true ? { archiveTime: start } : {}),
  }));

  const view = (agent: Stored): ExternalAgentInit => ({
    agentPrn: prnOf(agent.id),
    orgPrn,
    label: agent.label,
    description: agent.description,
    url: mayManage ? agent.url : new URL(agent.url).origin,
    addressRedacted: !mayManage,
    protocol: ExternalAgentProtocol.AG_UI,
    protocolVersion: '',
    enabled: agent.enabled,
    entryPaths: [...agent.entryPaths],
    allowSystemMessages: agent.allowSystemMessages,
    healthPath: mayManage ? agent.healthPath : '',
    version: agent.version,
    routeGeneration: agent.routeGeneration,
    createTime: agent.createTime,
    updateTime: agent.updateTime,
    ...(agent.archiveTime === undefined ? {} : { archiveTime: agent.archiveTime }),
    observation: { reachability: AgentReachability.NOT_CHECKED, reachabilityReason: '' },
  });
  const find = (agentPrn: string): Stored => {
    const agent = stored.find((candidate) => prnOf(candidate.id) === agentPrn);
    if (agent === undefined) throw forbidden();
    return agent;
  };
  const manage = (): void => {
    if (!mayManage) throw forbidden();
  };
  const checkVersion = (agent: Stored, version: bigint | undefined): void => {
    if (agent.archiveTime !== undefined) throw agentsError(Code.FailedPrecondition, 'agent-archived');
    if (version !== undefined && version !== agent.version) throw agentsError(Code.Aborted, 'agent-version-mismatch');
  };
  // As the host: a request that changes no value does not raise the version, and only a value of the route
  // raises the route generation.
  const apply = (agent: Stored, change: Partial<Pick<Stored, 'description' | 'url' | 'enabled' | 'entryPaths' | 'allowSystemMessages' | 'healthPath'>>): void => {
    const changed = Object.entries(change).filter(([name, value]) => String(agent[name as keyof typeof change]) !== String(value));
    if (changed.length === 0) return;
    Object.assign(agent, change);
    agent.version += 1n;
    if (changed.some(([name]) => name !== 'description' && name !== 'healthPath')) agent.routeGeneration += 1n;
    agent.updateTime = now();
  };

  return {
    registerExternalAgent: (req) => {
      manage();
      if (req.orgPrn !== orgPrn) throw forbidden();
      checkLabel(req.label);
      if (req.protocol !== ExternalAgentProtocol.AG_UI) throw invalid('protocol');
      if (req.protocolVersion !== '') throw invalid('protocol_version');
      const fields = { description: checkedDescription(req.description), url: checkedUrl(req.url), entryPaths: checkedEntryPaths(req.entryPaths), healthPath: checkedHealthPath(req.healthPath) };
      const active = stored.filter((agent) => agent.archiveTime === undefined);
      // With no regard to case, over both kinds of agent.
      const taken = [...active.map((agent) => agent.label), ...(options.hostedNames?.() ?? [])].map((name) => name.toLowerCase());
      if (taken.includes(req.label.toLowerCase())) throw agentsError(Code.AlreadyExists, 'agent-name-taken');
      const limit = options.limit ?? DEFAULT_LIMIT;
      if (active.length >= limit) throw agentsError(Code.FailedPrecondition, 'external-agent-limit-reached', 'the organization has the maximum number of external agents', { limit: String(limit) });
      const time = now();
      const agent: Stored = {
        id: (options.newId ?? randomUUID)(),
        label: req.label,
        ...fields,
        enabled: req.enabled ?? true,
        allowSystemMessages: req.allowSystemMessages,
        version: 1n,
        routeGeneration: 1n,
        createTime: time,
        updateTime: time,
      };
      stored.push(agent);
      return { agent: view(agent) };
    },
    getExternalAgent: (req) => ({ agent: view(find(req.agentPrn)) }),
    listExternalAgents: (req) => {
      if (req.orgPrn !== orgPrn) throw forbidden();
      if (req.pageToken !== '') throw agentsError(Code.InvalidArgument, 'invalid-cursor');
      return { agents: stored.filter((agent) => req.includeArchived || agent.archiveTime === undefined).map(view), nextPageToken: '' };
    },
    updateExternalAgent: (req) => {
      manage();
      const agent = find(req.agentPrn);
      if (req.protocolVersion !== undefined && req.protocolVersion !== '') throw invalid('protocol_version');
      const change = {
        ...(req.description === undefined ? {} : { description: checkedDescription(req.description) }),
        ...(req.url === undefined ? {} : { url: checkedUrl(req.url) }),
        ...(req.entryPaths === undefined ? {} : { entryPaths: checkedEntryPaths(req.entryPaths.paths) }),
        ...(req.allowSystemMessages === undefined ? {} : { allowSystemMessages: req.allowSystemMessages }),
        ...(req.healthPath === undefined ? {} : { healthPath: checkedHealthPath(req.healthPath) }),
      };
      checkVersion(agent, req.version);
      apply(agent, change);
      return { agent: view(agent) };
    },
    setExternalAgentEnabled: (req) => {
      manage();
      const agent = find(req.agentPrn);
      checkVersion(agent, req.version);
      apply(agent, { enabled: req.enabled });
      return { agent: view(agent) };
    },
    archiveExternalAgent: (req) => {
      manage();
      const agent = find(req.agentPrn);
      // An archive does not raise the version.
      agent.archiveTime ??= now();
      return { agent: view(agent) };
    },
  };
}
