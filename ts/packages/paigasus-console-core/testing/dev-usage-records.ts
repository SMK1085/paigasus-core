// SPDX-License-Identifier: Apache-2.0
//
// The single requests of the dev stack (SMA-1162). The records come from their index, with no random
// value. The times go back from the start of the stack. The two handlers do what the gateway does:
// newest first, the exact range, each filter with AND, the scope of the PRN, pages with a token that
// is valid for one view only, and the same not-found answer for each unknown id. The view is always
// that of an administrator. A record of the tool policy judge has the shape that the gateway writes
// (SMA-1172): the ids of the call that caused it, no principal, no model of the registry and no price.
import { createHash } from 'node:crypto';
import type { MessageInitShape } from '@bufbuild/protobuf';
import { Code } from '@connectrpc/connect';
import { CostStatus, UsageCalls, UsageKind, UsageOutcome, UsageSource, UsageVisibility, type GetUsageRecordRequest, type ListUsageRecordsRequest, type UsageRecordSchema } from '@paigasus/proto/usage';
import { usageError, type FakeUsageHandlers } from './fake-usage';

type Timestamp = { readonly seconds: bigint; readonly nanos: number };
type DevRecord = MessageInitShape<typeof UsageRecordSchema> & {
  readonly id: string;
  readonly occurredAt: Timestamp;
  readonly kind: UsageKind;
  readonly teamId: string;
  readonly projectId: string;
  readonly apiKeyId: string;
  readonly principalPrn: string;
  readonly modelName: string;
  readonly outcome: UsageOutcome;
  readonly usageSource: UsageSource;
  readonly costStatus: CostStatus;
  readonly requestId: string;
};

const COUNT = 120;
/** The cost in USD, exact: tokens times the micro-USD price for one million tokens, in 1e-12 USD. */
function costOf(input: number, output: number, cacheRead: number): string {
  const pico = BigInt(input) * 2_500_000n + BigInt(output) * 10_000_000n + BigInt(cacheRead) * 250_000n;
  const digits = pico.toString().padStart(13, '0');
  return `${digits.slice(0, -12)}.${digits.slice(-12)}`.replace(/\.?0+$/, '');
}

/** 120 records go back 6 days, so the default view of 7 days holds all of them. */
const STEP_SECONDS = 4_320;
const DEFAULT_PAGE = 50;
const MAX_PAGE = 200;

// The dev user of the fake IAM, so that the console can find an email address.
const PERSON = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-00000000d001';
const TEAM_ID = '0190a1b2-0000-7000-8000-00000000d003';
const PROJECT_ID = '0190a1c3-0000-7000-8000-00000000d004';
const ACCOUNTS = [
  { keyId: '0190a1e5-0000-7000-8000-0000000000b1', name: 'ci-bot', prefix: 'pgs_dev_ci01' },
  { keyId: '0190a1e5-0000-7000-8000-0000000000b2', name: 'batch-worker', prefix: 'pgs_dev_bw02' },
] as const;
const MODELS = ['gpt-5.5', 'llama-local', 'gpt-mini-batch', 'gpt-5.5'] as const;

/** USD for one million tokens, as the gateway gives it: decimal text. */
const PRICES = { input: '2.5', output: '10', cacheRead: '0.25' } as const;
const CREDENTIAL_ID = '0190a1d2-0000-7000-8000-00000000d006';

/** The one judge model. `testing/dev-usage.ts` uses it too. */
export const JUDGE_MODEL = 'judge-model';

const uuid = (group: string, index: number): string => `0190a1${group}-0000-7000-8000-${String(index).padStart(12, '0')}`;

const OUTCOMES: Readonly<Record<number, UsageOutcome>> = { 5: UsageOutcome.UPSTREAM_ERROR, 7: UsageOutcome.GATEWAY_ERROR, 8: UsageOutcome.CANCELLED, 9: UsageOutcome.REFUSED };
const HTTP_STATUS: Readonly<Partial<Record<UsageOutcome, number>>> = { [UsageOutcome.UPSTREAM_ERROR]: 502, [UsageOutcome.GATEWAY_ERROR]: 500, [UsageOutcome.REFUSED]: 429 };

function modelRecord(index: number, newest: number): DevRecord {
  const outcome = OUTCOMES[index % 10] ?? UsageOutcome.SUCCEEDED;
  // Each third call is a signed-in person. A person has no team, no project and no key.
  const person = index % 3 === 1;
  const account = ACCOUNTS[index % 2 === 0 ? 0 : 1];
  const modelName = MODELS[index % MODELS.length] ?? MODELS[0];
  const noTokens = outcome === UsageOutcome.REFUSED || outcome === UsageOutcome.GATEWAY_ERROR || outcome === UsageOutcome.UPSTREAM_ERROR;
  const costStatus = noTokens ? CostStatus.NO_TOKENS : modelName === 'llama-local' ? CostStatus.NO_PRICE : CostStatus.PRICED;
  const estimated = !noTokens && (outcome === UsageOutcome.CANCELLED || index % 11 === 3);
  // Each sixth call is small, so that its cost is below one cent.
  const small = index % 6 === 0;
  const input = small ? 12 : 8_000 + index * 70;
  const output = small ? 3 : 1_500 + index * 30;
  const cacheRead = index % 5 === 0 && !small ? 2_000 : 0;
  // A refused call has no route, so it has no model of the registry.
  const routed = outcome !== UsageOutcome.REFUSED;
  const modelIndex = (index % MODELS.length) % 3;
  // A stream that the gateway asked for usage numbers, and that the server then refused.
  const asked = outcome === UsageOutcome.UPSTREAM_ERROR;
  const status = HTTP_STATUS[outcome];
  return {
    id: uuid('e6', index),
    occurredAt: { seconds: BigInt(newest - index * STEP_SECONDS), nanos: 0 },
    kind: UsageKind.MODEL,
    parentId: '',
    principalPrn: person ? PERSON : `prn:pgs:iam:::principal/${uuid('e7', index % 2)}`,
    principalName: person ? '' : account.name,
    apiKeyId: person ? '' : account.keyId,
    keyPrefix: person ? '' : account.prefix,
    teamId: person ? '' : TEAM_ID,
    teamName: person ? '' : 'Platform Team',
    // Each fourth call of a key has a team and no project.
    projectId: person || index % 4 === 3 ? '' : PROJECT_ID,
    projectName: person || index % 4 === 3 ? '' : 'Inference Gateway',
    endpoint: 'chat_completions',
    stream: asked || index % 2 === 0,
    usageAsked: asked,
    ...(routed
      ? {
          provider: modelName === 'llama-local' ? 'local' : 'openai',
          vendorModel: `${modelName}-2026-12`,
          modelId: uuid('d1', modelIndex),
          modelCredentialId: CREDENTIAL_ID,
          credentialGeneration: 2n,
        }
      : { errorCode: 'rate-limited' }),
    ...(outcome === UsageOutcome.SUCCEEDED || outcome === UsageOutcome.CANCELLED ? { firstByteMs: BigInt(120 + (index % 7) * 40) } : {}),
    modelName,
    outcome,
    ...(status === undefined ? {} : { httpStatus: status }),
    usageSource: noTokens ? UsageSource.NONE : estimated ? UsageSource.ESTIMATED : UsageSource.REPORTED,
    ...(noTokens ? {} : { inputTokens: BigInt(input), outputTokens: BigInt(output), cacheReadTokens: BigInt(cacheRead) }),
    costStatus,
    ...(costStatus === CostStatus.PRICED ? { costUsd: costOf(input, output, cacheRead), priceInput: PRICES.input, priceOutput: PRICES.output, priceCacheRead: PRICES.cacheRead } : {}),
    durationMs: BigInt(index % 13 === 0 ? 125_000 : 300 + ((index * 911) % 14_000)),
    requestId: uuid('e8', index),
    correlationId: uuid('e9', index),
  };
}

/** The results of the judge calls, newest first: each result that a judge call can have. */
const JUDGE_CALLS = [
  { outcome: UsageOutcome.SUCCEEDED, source: UsageSource.REPORTED },
  { outcome: UsageOutcome.GATEWAY_ERROR, source: UsageSource.REPORTED },
  { outcome: UsageOutcome.UPSTREAM_ERROR, source: UsageSource.NONE },
  { outcome: UsageOutcome.SUCCEEDED, source: UsageSource.ESTIMATED },
  { outcome: UsageOutcome.CANCELLED, source: UsageSource.ESTIMATED },
  { outcome: UsageOutcome.SUCCEEDED, source: UsageSource.REPORTED },
] as const;

/** The tokens of one judge call. An estimate has no cache number, and a dropped call has no output. */
function judgeTokens(source: UsageSource, outcome: UsageOutcome): { inputTokens?: bigint; outputTokens?: bigint; cacheReadTokens?: bigint } {
  if (source === UsageSource.NONE) return {};
  if (source === UsageSource.REPORTED) return { inputTokens: 600n, outputTokens: 50n, cacheReadTokens: 400n };
  return { inputTokens: 900n, outputTokens: outcome === UsageOutcome.CANCELLED ? 0n : 256n };
}

/**
 * The record of one judge call. `parent` is the model call that caused it. With no parent it has the
 * shape of the screen route of the agent host: the key of the host, and no team and no project.
 */
function judgeRecord(index: number, newest: number, parent: DevRecord | null): DevRecord {
  const { outcome, source } = JUDGE_CALLS[Math.floor(index / 20) % JUDGE_CALLS.length] ?? JUDGE_CALLS[0];
  const host = ACCOUNTS[0];
  const cause = parent ?? { teamId: '', teamName: '', projectId: '', projectName: '', apiKeyId: host.keyId, keyPrefix: host.prefix, requestId: uuid('e8', index), correlationId: uuid('e9', index) };
  return {
    id: uuid('e6', index),
    // The judge call is made while its parent runs. With no parent it keeps its own time.
    occurredAt: { seconds: parent === null ? BigInt(newest - index * STEP_SECONDS) : parent.occurredAt.seconds + 2n, nanos: 0 },
    kind: UsageKind.JUDGE,
    parentId: parent?.id ?? '',
    principalPrn: '',
    principalName: '',
    teamId: cause.teamId,
    teamName: cause.teamName ?? '',
    projectId: cause.projectId,
    projectName: cause.projectName ?? '',
    apiKeyId: cause.apiKeyId,
    keyPrefix: cause.keyPrefix ?? '',
    requestId: cause.requestId,
    correlationId: cause.correlationId ?? '',
    endpoint: 'chat_completions',
    stream: false,
    usageAsked: false,
    modelName: JUDGE_MODEL,
    vendorModel: JUDGE_MODEL,
    provider: 'openai_compatible',
    outcome,
    usageSource: source,
    ...judgeTokens(source, outcome),
    costStatus: source === UsageSource.NONE ? CostStatus.NO_TOKENS : CostStatus.NO_PRICE,
    durationMs: BigInt(450 + ((index * 37) % 900)),
  };
}

/** Each twentieth record is a judge call of the next record, which is older. The last one has none. */
function record(index: number, newest: number): DevRecord {
  if (index % 20 !== 19) return modelRecord(index, newest);
  return judgeRecord(index, newest, index + 1 < COUNT ? modelRecord(index + 1, newest) : null);
}

const scopeOf = (prn: string): { readonly teamId: string | null; readonly projectId: string | null } => ({
  teamId: /:team\/([^/]+)$/.exec(prn)?.[1] ?? null,
  projectId: /:project\/([^/]+)$/.exec(prn)?.[1] ?? null,
});

const organizationOf = (prn: string): string => /organization\/([^/]+)$/.exec(prn)?.[1] ?? /^prn:pgs:iam::([^:]+):/.exec(prn)?.[1] ?? '';

function inScope(prn: string, item: DevRecord): boolean {
  const { teamId, projectId } = scopeOf(prn);
  return (teamId === null || item.teamId === teamId) && (projectId === null || item.projectId === projectId);
}

const CALL_KINDS: Readonly<Record<UsageCalls, readonly UsageKind[]>> = {
  [UsageCalls.UNSPECIFIED]: [UsageKind.MODEL],
  [UsageCalls.USER]: [UsageKind.MODEL],
  [UsageCalls.SYSTEM]: [UsageKind.JUDGE],
  [UsageCalls.ALL]: [UsageKind.MODEL, UsageKind.JUDGE],
};

const invalid = (field: string): Error => usageError(Code.InvalidArgument, 'usage-request-invalid', undefined, false, { field });

function matches(request: ListUsageRecordsRequest, item: DevRecord): boolean {
  const filter = request.filter;
  const at = item.occurredAt.seconds;
  const equal = (asked: string | undefined, value: string): boolean => asked === undefined || asked === '' || asked === value;
  return (
    at >= (request.since?.seconds ?? 0n) &&
    at < (request.until?.seconds ?? 0n) &&
    inScope(request.scopePrn, item) &&
    CALL_KINDS[filter?.calls ?? UsageCalls.USER].includes(item.kind) &&
    equal(filter?.teamId, item.teamId) &&
    equal(filter?.projectId, item.projectId) &&
    equal(filter?.apiKeyId, item.apiKeyId) &&
    equal(filter?.principalPrn, item.principalPrn) &&
    equal(filter?.modelName, item.modelName) &&
    equal(request.requestId, item.requestId) &&
    (request.outcome === UsageOutcome.UNSPECIFIED || request.outcome === item.outcome) &&
    (!request.onlyNoPrice || item.costStatus === CostStatus.NO_PRICE) &&
    (!request.onlyEstimated || item.usageSource === UsageSource.ESTIMATED)
  );
}

/** The part of the request that a page token belongs to. */
function viewKey(request: ListUsageRecordsRequest): string {
  const { filter, since, until } = request;
  const parts = [
    [request.scopePrn, request.outcome, request.onlyNoPrice, request.onlyEstimated, request.requestId],
    [filter?.calls, filter?.teamId, filter?.projectId, filter?.apiKeyId, filter?.principalPrn, filter?.modelName],
    [String(since?.seconds), String(until?.seconds)],
  ];
  return createHash('sha256').update(JSON.stringify(parts)).digest('base64url').slice(0, 22);
}

export function devUsageRecords(now: Date = new Date()): Required<Pick<FakeUsageHandlers, 'listUsageRecords' | 'getUsageRecord'>> {
  const newest = Math.floor(now.getTime() / 1000) - 60;
  const records = Array.from({ length: COUNT }, (_, index) => record(index, newest));
  return {
    listUsageRecords: (request: ListUsageRecordsRequest) => {
      if (request.pageSize < 0 || request.pageSize > MAX_PAGE) throw invalid('page_size');
      const size = request.pageSize === 0 ? DEFAULT_PAGE : request.pageSize;
      const view = viewKey(request);
      let from = 0;
      if (request.pageToken !== '') {
        // `<index>_<view>`. The digest can have a `_`, so only the first one separates.
        const cut = request.pageToken.indexOf('_');
        const of = request.pageToken.slice(cut + 1);
        from = cut > 0 ? Number(request.pageToken.slice(0, cut)) : NaN;
        if (of !== view || !Number.isInteger(from) || from <= 0) throw invalid('page_token');
      }
      const found = records.filter((item) => matches(request, item));
      const end = from + size;
      const whole = scopeOf(request.scopePrn);
      return {
        visibility: UsageVisibility.SCOPE,
        includedKinds: [...CALL_KINDS[request.filter?.calls ?? UsageCalls.USER]],
        records: found.slice(from, end).map((item) => ({ ...item, orgId: organizationOf(request.scopePrn) })),
        nextPageToken: end < found.length ? `${String(end)}_${view}` : '',
        // A lost record has no team and no project, so only an organization has its number.
        losses: { someMissing: true, ...(whole.teamId === null && whole.projectId === null ? { records: 120n } : {}) },
      };
    },
    getUsageRecord: (request: GetUsageRecordRequest) => {
      const item = records.find((entry) => entry.id === request.id && inScope(request.scopePrn, entry));
      if (item === undefined) throw usageError(Code.NotFound, 'usage-record-not-found');
      return { visibility: UsageVisibility.SCOPE, includedKinds: [UsageKind.MODEL, UsageKind.JUDGE], record: { ...item, orgId: organizationOf(request.scopePrn) } };
    },
  };
}
