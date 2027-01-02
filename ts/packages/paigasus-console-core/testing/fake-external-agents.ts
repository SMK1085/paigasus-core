// SPDX-License-Identifier: Apache-2.0
//
// The external agents of ONE organization, with the rules of the real registry (SMA-1039 spec 5.2, 5.3
// and 6.1). The integration tests, the dev world and the e2e world share it, so the three cannot drift
// apart.
//
// WHAT IT KNOWS. The field rules, the label that is unique among the active agents, the limit of active
// agents, the version check, the archive, the pages of a list, the two rights of a caller, and the
// rules of the credential (SMA-1045 spec 5.3) and of the declared framework (SMA-1050). A test seeds the
// detected framework: nothing here detects one. With `frameworks: false` it is an older host, with no
// framework field and no SetDeclaredFramework.
// OF A CREDENTIAL it keeps only if one is set. It does not store the value, and it does not know the
// seal.
// WHAT IT DOES NOT KNOW. The change record. An error names the field and never holds the value, as the
// host does.
//
// It imports NO `server-only` module, for the reason fake-agents.ts gives.
import { randomUUID } from 'node:crypto';
import type { MessageInitShape } from '@bufbuild/protobuf';
import { Code } from '@connectrpc/connect';
import {
  AgentCredentialResult,
  AgentEntryPath,
  type AgentFrameworkConfidence,
  type AgentFrameworkSignal,
  AgentFrameworkSource,
  AgentReachability,
  type ExternalAgentSchema,
  ExternalAgentProtocol,
} from '@paigasus/proto/agents';
import { agentsError, type FakeAgentsHandlers } from './fake-agents';

const RESERVED_LABELS: readonly string[] = ['mcp', 'inbox-run', 'approvals'];
const DESCRIPTION_MAX_CHARS = 512;
const URL_MAX_BYTES = 2048;
const HEALTH_PATH_MAX_BYTES = 256;
const DEFAULT_LIMIT = 50;
const PAGE_SIZE_DEFAULT = 50;
const PAGE_SIZE_MAX = 100;
// 1 to 4096 bytes, each one from 0x21 to 0x7E. So a space, a line end and `Bearer ` are refused.
const CREDENTIAL = /^[\x21-\x7e]{1,4096}$/;
const FRAMEWORK_MAX_CHARS = 64;
const UNKNOWN_FRAMEWORK = 'unknown';

const UUID = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;

type Timestamp = { readonly seconds: bigint; readonly nanos: number };
type ExternalAgentInit = MessageInitShape<typeof ExternalAgentSchema>;

/** What the gateway observed: the result of the last probe, and the result of the last call. */
type Probe = {
  readonly reachability: AgentReachability;
  readonly reachabilityReason: string;
  readonly lastCheckTime?: Timestamp;
  readonly lastSuccessTime?: Timestamp;
};
type Credential = {
  readonly credentialResult: AgentCredentialResult;
  readonly credentialCheckTime?: Timestamp;
};
type Observation = Probe & Credential;

// The first values (SMA-1047 spec 5.5). A reset goes back to them.
const NO_PROBE: Probe = { reachability: AgentReachability.NOT_CHECKED, reachabilityReason: '' };
const NO_CREDENTIAL: Credential = { credentialResult: AgentCredentialResult.NOT_KNOWN };

const withNoProbe = ({ credentialResult, credentialCheckTime }: Observation): Observation => ({ ...NO_PROBE, credentialResult, ...(credentialCheckTime === undefined ? {} : { credentialCheckTime }) });
const withNoCredential = ({ reachability, reachabilityReason, lastCheckTime, lastSuccessTime }: Observation): Observation => ({
  ...NO_CREDENTIAL,
  reachability,
  reachabilityReason,
  ...(lastCheckTime === undefined ? {} : { lastCheckTime }),
  ...(lastSuccessTime === undefined ? {} : { lastSuccessTime }),
});

const seconds = (value: bigint): Timestamp => ({ seconds: value, nanos: 0 });

/** An earlier detected value. The times are in seconds. */
export type FakePastFramework = {
  readonly framework: string;
  readonly version?: string;
  /** Absent for `unknown`. */
  readonly confidence?: AgentFrameworkConfidence;
  readonly firstTime?: bigint;
  readonly lastTime?: bigint;
};

/** The last detection result of a seed. */
export type FakeDetectedFramework = FakePastFramework & {
  readonly evidence?: readonly { readonly signal: AgentFrameworkSignal; readonly ruleId: string; readonly value: string; readonly observeTime?: bigint }[];
};

const optionalTime = <K extends string>(name: K, value: bigint | undefined): { readonly [P in K]?: Timestamp } => (value === undefined ? {} : ({ [name]: seconds(value) } as { [P in K]: Timestamp }));

const pastMessage = (past: FakePastFramework) => ({
  framework: past.framework,
  version: past.version ?? '',
  ...(past.confidence === undefined ? {} : { confidence: past.confidence }),
  ...optionalTime('firstTime', past.firstTime),
  ...optionalTime('lastTime', past.lastTime),
});

const detectionMessage = (detection: FakeDetectedFramework) => ({
  ...pastMessage(detection),
  evidence: (detection.evidence ?? []).map((item) => ({ signal: item.signal, ruleId: item.ruleId, value: item.value, ...optionalTime('observeTime', item.observeTime) })),
});

/** The declared value, else the detected value, else `unknown`, as the host. */
function effectiveFramework(declared: string, detection: FakeDetectedFramework | undefined) {
  if (declared !== '') return { framework: declared, source: AgentFrameworkSource.DECLARED, unknownReason: '' };
  if (detection === undefined) return { framework: UNKNOWN_FRAMEWORK, source: AgentFrameworkSource.NONE, unknownReason: 'no-observation' };
  return { framework: detection.framework, source: AgentFrameworkSource.DETECTED, unknownReason: detection.framework === UNKNOWN_FRAMEWORK ? 'not-identified' : '' };
}

function seededObservation(seed: FakeExternalAgentSeed): Observation {
  return {
    reachability: seed.reachability ?? AgentReachability.NOT_CHECKED,
    reachabilityReason: seed.reachabilityReason ?? '',
    ...(seed.lastCheckTime === undefined ? {} : { lastCheckTime: seconds(seed.lastCheckTime) }),
    ...(seed.lastSuccessTime === undefined ? {} : { lastSuccessTime: seconds(seed.lastSuccessTime) }),
    credentialResult: seed.credentialResult ?? AgentCredentialResult.NOT_KNOWN,
    ...(seed.credentialCheckTime === undefined ? {} : { credentialCheckTime: seconds(seed.credentialCheckTime) }),
  };
}

type Stored = {
  readonly id: string;
  readonly label: string;
  description: string;
  url: string;
  enabled: boolean;
  entryPaths: AgentEntryPath[];
  allowSystemMessages: boolean;
  healthPath: string;
  observation: Observation;
  detection: FakeDetectedFramework | undefined;
  history: readonly FakePastFramework[];
  /** Empty when no admin declared a value. */
  declaredFramework: string;
  credentialSet: boolean;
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
  /** The result of the last probe. The default is "not checked". */
  readonly reachability?: AgentReachability;
  /** The reason code of the last probe. The default is an empty text. */
  readonly reachabilityReason?: string;
  /** The time of the last probe, in seconds. Absent: no check. */
  readonly lastCheckTime?: bigint;
  /** The time of the last probe that reached the agent, in seconds. */
  readonly lastSuccessTime?: bigint;
  /** What the agent said about the credential at the last call. The default is "not known". */
  readonly credentialResult?: AgentCredentialResult;
  /** The time of that call, in seconds. */
  readonly credentialCheckTime?: bigint;
  readonly archived?: boolean;
  /** A credential is stored. The default is false. */
  readonly credentialSet?: boolean;
  /** The default is 1. */
  readonly version?: bigint;
  /** The last detection result. The default is none. */
  readonly detection?: FakeDetectedFramework | undefined;
  /** The earlier detected values, newest first. */
  readonly history?: readonly FakePastFramework[];
  /** The value that an admin declared. The default is none. */
  readonly declaredFramework?: string;
};

export type FakeExternalAgentsOptions = {
  readonly orgId: string;
  readonly seeds?: readonly FakeExternalAgentSeed[];
  /** The caller has ManageExternalAgents: each write, and each read with the full address. The default is true. */
  readonly mayManage?: boolean;
  /** The caller has ReadAgents: each read, with a redacted address if `mayManage` is false. The default is true. */
  readonly mayRead?: boolean;
  /** The host has the public key setting, so it can seal a credential. The default is true. */
  readonly credentialsConfigured?: boolean;
  /** The host has the framework fields and SetDeclaredFramework (SMA-1050). The default is true. */
  readonly frameworks?: boolean;
  /** The names of the active hosted agents: a label cannot be one of them, in the same case. */
  readonly hostedNames?: () => readonly string[];
  readonly limit?: number;
  readonly newId?: () => string;
  readonly now?: () => bigint;
};

type ExternalMethod =
  | 'registerExternalAgent'
  | 'getExternalAgent'
  | 'listExternalAgents'
  | 'updateExternalAgent'
  | 'setExternalAgentEnabled'
  | 'archiveExternalAgent'
  | 'setExternalAgentCredential'
  | 'clearExternalAgentCredential'
  | 'setDeclaredFramework';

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
  // The parser also reads a host from `http:a://b/x`, so the text must start with the scheme and `://`.
  if (!/^https?:\/\//i.test(raw)) throw invalid('url');
  const authority = (raw.split('://')[1] ?? '').split('/')[0] ?? '';
  const url = new URL(raw);
  if (authority === '' || authority.includes('@') || bytes(url.href) > URL_MAX_BYTES) throw invalid('url');
  return url.href;
}

function checkedEntryPaths(paths: readonly AgentEntryPath[]): AgentEntryPath[] {
  if (paths.some((path) => path !== AgentEntryPath.INTERACTIVE)) throw invalid('entry_paths');
  return [...new Set(paths)];
}

function checkCredential(value: string): void {
  if (!CREDENTIAL.test(value)) throw invalid('credential');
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
  const mayRead = mayManage || (options.mayRead ?? true);
  const credentialsConfigured = options.credentialsConfigured ?? true;
  const frameworks = options.frameworks ?? true;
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
    observation: seededObservation(seed),
    detection: seed.detection,
    history: seed.history ?? [],
    declaredFramework: seed.declaredFramework ?? '',
    // An archive removes the credential.
    credentialSet: seed.archived !== true && (seed.credentialSet ?? false),
    version: seed.version ?? 1n,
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
    credentialSet: agent.credentialSet,
    version: agent.version,
    routeGeneration: agent.routeGeneration,
    createTime: agent.createTime,
    updateTime: agent.updateTime,
    ...(agent.archiveTime === undefined ? {} : { archiveTime: agent.archiveTime }),
    observation: {
      ...agent.observation,
      ...(frameworks && agent.detection !== undefined ? { framework: detectionMessage(agent.detection) } : {}),
      ...(frameworks && agent.history.length > 0 ? { frameworkHistory: agent.history.map(pastMessage) } : {}),
    },
    ...(frameworks ? { declaredFramework: agent.declaredFramework, effectiveFramework: effectiveFramework(agent.declaredFramework, agent.detection) } : {}),
  });
  const find = (agentPrn: string): Stored => {
    const agent = stored.find((candidate) => prnOf(candidate.id) === agentPrn);
    if (agent === undefined) throw forbidden();
    return agent;
  };
  const manage = (): void => {
    if (!mayManage) throw forbidden();
  };
  const read = (): void => {
    if (!mayRead) throw forbidden();
  };
  // As the host: the check of the number comes before the check of the right.
  const validVersion = (version: bigint | undefined): void => {
    if (version !== undefined && version < 0n) throw invalid('version');
  };
  const checkVersion = (agent: Stored, version: bigint | undefined): void => {
    if (agent.archiveTime !== undefined) throw agentsError(Code.FailedPrecondition, 'agent-archived');
    if (version !== undefined && version !== agent.version) throw agentsError(Code.Aborted, 'agent-version-mismatch');
  };
  // As the host: the host seals a value only when it has the public key setting.
  const canSeal = (): void => {
    if (!credentialsConfigured) throw agentsError(Code.FailedPrecondition, 'agent-credential-not-configured');
  };
  // As the host: a request that changes no value does not raise the version, and only a value of the route
  // raises the route generation. `credential` is the new state, or `undefined` for no write of the
  // credential. A write of a credential is always a change of the route.
  const apply = (agent: Stored, change: Partial<Pick<Stored, 'description' | 'url' | 'enabled' | 'entryPaths' | 'allowSystemMessages' | 'healthPath'>>, credential?: boolean): void => {
    const changed = Object.entries(change).filter(([name, value]) => String(agent[name as keyof typeof change]) !== String(value));
    if (changed.length === 0 && credential === undefined) return;
    Object.assign(agent, change);
    agent.credentialSet = credential ?? agent.credentialSet;
    agent.version += 1n;
    // One step for the whole write, also when a route field and the credential change.
    if (credential !== undefined || changed.some(([name]) => name !== 'description' && name !== 'healthPath')) agent.routeGeneration += 1n;
    // A new URL or a new health path is a new place, so the old probe says nothing about it.
    if (changed.some(([name]) => name === 'url' || name === 'healthPath')) agent.observation = withNoProbe(agent.observation);
    // The last call says nothing about a new URL, a new credential or a removed credential.
    if (credential !== undefined || changed.some(([name]) => name === 'url')) agent.observation = withNoCredential(agent.observation);
    // A new URL also removes what the gateway detected. The declared value stays.
    if (changed.some(([name]) => name === 'url')) {
      agent.detection = undefined;
      agent.history = [];
    }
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
      // As the host: the value and the seal come before the limit and the label.
      if (req.credential !== undefined) {
        checkCredential(req.credential.bearer);
        canSeal();
      }
      const active = stored.filter((agent) => agent.archiveTime === undefined);
      const limit = options.limit ?? DEFAULT_LIMIT;
      if (active.length >= limit) throw agentsError(Code.FailedPrecondition, 'external-agent-limit-reached', 'the organization has the maximum number of external agents', { limit: String(limit) });
      // With no regard to case among the external agents. Against a hosted agent, the case counts.
      const taken = active.some((agent) => agent.label.toLowerCase() === req.label.toLowerCase()) || (options.hostedNames?.() ?? []).includes(req.label);
      if (taken) throw agentsError(Code.AlreadyExists, 'agent-name-taken');
      const time = now();
      const agent: Stored = {
        id: (options.newId ?? randomUUID)(),
        label: req.label,
        ...fields,
        enabled: req.enabled ?? true,
        allowSystemMessages: req.allowSystemMessages,
        observation: { ...NO_PROBE, ...NO_CREDENTIAL },
        credentialSet: req.credential !== undefined,
        detection: undefined,
        history: [],
        declaredFramework: '',
        version: 1n,
        routeGeneration: 1n,
        createTime: time,
        updateTime: time,
      };
      stored.push(agent);
      return { agent: view(agent) };
    },
    getExternalAgent: (req) => {
      read();
      return { agent: view(find(req.agentPrn)) };
    },
    listExternalAgents: (req) => {
      read();
      if (req.orgPrn !== orgPrn) throw forbidden();
      if (req.pageSize > PAGE_SIZE_MAX) throw agentsError(Code.InvalidArgument, 'invalid-pagination');
      const size = req.pageSize === 0 ? PAGE_SIZE_DEFAULT : req.pageSize;
      // As the host: the token names the list, the organization, the filter and the last id of the page.
      const prefix = `external.v1.${options.orgId}.${req.includeArchived ? '1' : '0'}.`;
      const after = req.pageToken.startsWith(prefix) ? req.pageToken.slice(prefix.length) : '';
      if (req.pageToken !== '' && !UUID.test(after)) throw agentsError(Code.InvalidArgument, 'invalid-cursor');
      const rows = stored.filter((agent) => (req.includeArchived || agent.archiveTime === undefined) && agent.id > after).sort((a, b) => (a.id < b.id ? -1 : 1));
      const page = rows.slice(0, size);
      return { agents: page.map(view), nextPageToken: rows.length > size ? `${prefix}${page.at(-1)?.id ?? ''}` : '' };
    },
    updateExternalAgent: (req) => {
      validVersion(req.version);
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
      // `removeCredential: false` says nothing, as an absent field.
      const newValue = req.credentialChange?.case === 'newCredential' ? req.credentialChange.value.bearer : undefined;
      const removes = req.credentialChange?.case === 'removeCredential' && req.credentialChange.value;
      const decided = newValue !== undefined || removes;
      if (change.url === undefined && decided) throw invalid('credential');
      if (newValue !== undefined) checkCredential(newValue);
      checkVersion(agent, req.version);
      if (newValue !== undefined) canSeal();
      // The old credential belongs to the old URL, so an admin must decide.
      if (!decided && agent.credentialSet && change.url !== undefined && change.url !== agent.url) {
        throw agentsError(Code.InvalidArgument, 'agent-credential-decision-required');
      }
      // A removal with no stored credential writes nothing.
      apply(agent, change, newValue !== undefined ? true : removes && agent.credentialSet ? false : undefined);
      return { agent: view(agent) };
    },
    setExternalAgentEnabled: (req) => {
      validVersion(req.version);
      manage();
      const agent = find(req.agentPrn);
      checkVersion(agent, req.version);
      apply(agent, { enabled: req.enabled });
      return { agent: view(agent) };
    },
    archiveExternalAgent: (req) => {
      manage();
      const agent = find(req.agentPrn);
      // An archive does not raise the version. It removes the credential.
      agent.archiveTime ??= now();
      agent.credentialSet = false;
      return { agent: view(agent) };
    },
    setExternalAgentCredential: (req) => {
      validVersion(req.version);
      manage();
      const agent = find(req.agentPrn);
      checkCredential(req.credential?.bearer ?? '');
      checkVersion(agent, req.version);
      canSeal();
      apply(agent, {}, true);
      return { agent: view(agent) };
    },
    // A value that changes nothing raises no version.
    setDeclaredFramework: (req) => {
      if (!frameworks) throw agentsError(Code.Unimplemented, 'unimplemented');
      validVersion(req.version);
      manage();
      const agent = find(req.agentPrn);
      const value = req.framework;
      if ([...value].length > FRAMEWORK_MAX_CHARS || hasControl(value) || value.trim() !== value) throw invalid('framework');
      checkVersion(agent, req.version);
      if (agent.declaredFramework !== value) {
        agent.declaredFramework = value;
        agent.version += 1n;
        agent.updateTime = now();
      }
      return { agent: view(agent) };
    },
    // It needs no public key setting.
    clearExternalAgentCredential: (req) => {
      validVersion(req.version);
      manage();
      const agent = find(req.agentPrn);
      checkVersion(agent, req.version);
      if (agent.credentialSet) apply(agent, {}, false);
      return { agent: view(agent) };
    },
  };
}
