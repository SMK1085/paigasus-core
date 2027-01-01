// SPDX-License-Identifier: Apache-2.0
//
// One record of GetUsageRecord as the cards of the record page (SMA-1163). Each field of the message is
// in one card. The cost is the exact text of the gateway, and the console adds up nothing.
import { CostStatus, UsageKind, UsageOutcome, UsageSource } from '@paigasus/sdk/usage/types';
import type { GetUsageRecordResponse, UsageRecord } from '@paigasus/sdk/usage';
import { logsPath, recordPath } from '../../../lib/node-tabs';
import { formatCount } from '../usage/format';
import type { UsageScope } from '../usage/lists';
import { visibilityOf } from '../usage/view';
import { LOGS_COPY, RECORD_NOTES, RESULT_TEXT } from './copy';
import { isRequestId, logsHref } from './query';
import { formatDuration, isoTime, RESULTS } from './view';

export type Fact = {
  readonly label: string;
  readonly value: string;
  /** `name`: a text of a tenant or of a server, with hidden characters made visible. */
  readonly kind: 'text' | 'name' | 'time' | 'id';
  readonly estimated?: boolean;
  readonly href?: string;
};

export type RecordView = {
  readonly visibility: 'scope' | 'own';
  readonly request: readonly Fact[];
  readonly model: readonly Fact[];
  readonly caller: readonly Fact[];
  /** Whose key, team and project the caller facts name. null for a user call. */
  readonly callerNote: string | null;
  readonly cost: readonly Fact[];
  readonly references: readonly Fact[];
  /** Why the link to the parent call can show no request. null with no such link. */
  readonly referenceNote: string | null;
  /** One line for each part of the cost. */
  readonly parts: readonly string[];
  readonly notes: readonly string[];
};

const NONE = '–';
const DAY = 86_400_000;

const STATUS: ReadonlyMap<CostStatus, string> = new Map([
  [CostStatus.PRICED, 'Priced'],
  [CostStatus.NO_PRICE, 'No price'],
  [CostStatus.NO_TOKENS, 'No tokens'],
]);
const SOURCE: ReadonlyMap<UsageSource, string> = new Map([
  [UsageSource.REPORTED, 'Reported by the server'],
  [UsageSource.ESTIMATED, 'Estimated by the gateway'],
  [UsageSource.NONE, NONE],
]);

const fact = (label: string, value: string, kind: Fact['kind'] = 'text'): Fact => ({ label, value: value === '' ? NONE : value, kind: value === '' ? 'text' : kind });
const count = (value: bigint | undefined): string => (value === undefined ? NONE : formatCount(Number(value)));
const price = (value: string | undefined): string => (value === undefined ? NONE : `$${value}`);
const yesNo = (value: boolean): string => (value ? 'Yes' : 'No');

/** The short form, with the exact milliseconds when the short form cuts them. */
function duration(ms: bigint | undefined): string {
  if (ms === undefined) return NONE;
  const short = formatDuration(Number(ms));
  return ms < 1_000n ? short : `${short} (${formatCount(Number(ms))} ms)`;
}

/** The cost as the gateway gives it. A missing price is never $0. */
function cost(record: UsageRecord): string {
  if (record.costStatus === CostStatus.NO_PRICE) return 'No price';
  return record.costStatus === CostStatus.PRICED && record.costUsd !== undefined ? `$${record.costUsd}` : NONE;
}

/** A kind with no tokens has no line. A system call has no price by design, so it has no lines. */
function partsOf(record: UsageRecord): readonly string[] {
  if (record.kind === UsageKind.JUDGE) return [];
  const kinds = [
    ['input', record.inputTokens, record.priceInput],
    ['cache read', record.cacheReadTokens, record.priceCacheRead],
    ['cache write', record.cacheWriteTokens, record.priceCacheWrite],
    ['output', record.outputTokens, record.priceOutput],
  ] as const;
  return kinds.flatMap(([word, tokens, each]) => {
    if (tokens === undefined || tokens === 0n) return [];
    const what = `${formatCount(Number(tokens))} ${word} tokens`;
    return [each === undefined ? `${what}: no price` : `${what} × $${each} per 1 million`];
  });
}

/** The caller of the record. In the own view it is always the reader, so no name is necessary. */
function callerOf(record: UsageRecord, own: boolean, emails: ReadonlyMap<string, string>): string {
  if (record.kind === UsageKind.JUDGE) return LOGS_COPY.judge;
  if (own) return LOGS_COPY.you;
  return record.principalName !== '' ? record.principalName : (emails.get(record.principalPrn) ?? record.principalPrn);
}

/**
 * The list of the judge calls of a user call (SMA-1174): the system calls with its request ID, on the
 * UTC day of the record and the next day. The page makes no read to count them. A member sees no
 * system call, so the own view has no link.
 */
function judgeCalls(record: UsageRecord, scope: UsageScope, own: boolean): readonly Fact[] {
  if (own || record.kind !== UsageKind.MODEL || !isRequestId(record.requestId)) return [];
  const at = isoTime(record);
  const day = (ms: number): string => new Date(ms).toISOString().slice(0, 10);
  const href = logsHref(
    logsPath(scope),
    { range: 'custom', from: day(Date.parse(at)), to: day(Date.parse(at) + DAY), calls: 'system', team: null, project: null, key: null, model: null },
    { request: record.requestId },
  );
  return [{ ...fact('Judge calls', LOGS_COPY.showJudgeCalls), href }];
}

/** null: the answer holds no record. `scope` is the scope of the page, so the parent link stays in it. */
export function recordView(answer: GetUsageRecordResponse, scope: UsageScope, emails: ReadonlyMap<string, string>): RecordView | null {
  const record = answer.record;
  if (record === undefined) return null;
  const visibility = visibilityOf(answer.visibility);
  const result = RESULTS.get(record.outcome);
  const estimated = record.usageSource === UsageSource.ESTIMATED;
  const tokens = (label: string, value: bigint | undefined): Fact => ({ ...fact(label, count(value)), ...(estimated && value !== undefined ? { estimated } : {}) });
  const notes = [
    record.costStatus !== CostStatus.NO_PRICE ? null : record.kind === UsageKind.JUDGE ? RECORD_NOTES.systemNoPrice : RECORD_NOTES.noPrice,
    estimated ? RECORD_NOTES.estimated : null,
    record.usageAsked && record.outcome === UsageOutcome.UPSTREAM_ERROR ? RECORD_NOTES.asked : null,
  ].filter((note) => note !== null);
  return {
    visibility,
    request: [
      fact('Time', isoTime(record), 'time'),
      fact('Call', record.kind === UsageKind.JUDGE ? LOGS_COPY.judge : LOGS_COPY.userCall),
      fact('Result', result === undefined ? 'Unknown' : RESULT_TEXT[result]),
      fact('HTTP status', record.httpStatus === undefined ? '' : String(record.httpStatus)),
      fact('Error code', record.errorCode, 'name'),
      fact('Endpoint', record.endpoint, 'name'),
      fact('Stream', yesNo(record.stream)),
      fact('Duration', duration(record.durationMs)),
      fact('Time to first byte', duration(record.firstByteMs)),
    ],
    model: [
      fact('Model', record.modelName, 'name'),
      fact('Provider', record.provider, 'name'),
      fact('Model at the provider', record.vendorModel, 'name'),
      fact('Model ID', record.modelId, 'id'),
      fact('Credential ID', record.modelCredentialId, 'id'),
      fact('Credential generation', record.credentialGeneration === undefined ? '' : String(record.credentialGeneration)),
    ],
    caller: [
      fact('Caller', callerOf(record, visibility === 'own', emails), 'name'),
      fact('Principal', record.principalPrn, 'id'),
      fact('Key prefix', record.keyPrefix, 'name'),
      fact('API key ID', record.apiKeyId, 'id'),
      fact('Team', record.teamName, 'name'),
      fact('Team ID', record.teamId, 'id'),
      fact('Project', record.projectName, 'name'),
      fact('Project ID', record.projectId, 'id'),
      fact('Organization ID', record.orgId, 'id'),
    ],
    callerNote: record.kind === UsageKind.JUDGE ? RECORD_NOTES.systemCaller : null,
    cost: [
      { ...fact('Cost', cost(record)), ...(estimated && record.costStatus === CostStatus.PRICED ? { estimated } : {}) },
      fact('Price status', STATUS.get(record.costStatus) ?? 'Unknown'),
      tokens('Input tokens (not cached)', record.inputTokens),
      tokens('Cache read tokens', record.cacheReadTokens),
      tokens('Cache write tokens', record.cacheWriteTokens),
      tokens('Output tokens', record.outputTokens),
      fact('Input price, for 1 million tokens', price(record.priceInput)),
      fact('Cache read price, for 1 million tokens', price(record.priceCacheRead)),
      fact('Cache write price, for 1 million tokens', price(record.priceCacheWrite)),
      fact('Output price, for 1 million tokens', price(record.priceOutput)),
      fact('Token numbers', SOURCE.get(record.usageSource) ?? 'Unknown'),
      fact('Usage numbers asked', yesNo(record.usageAsked)),
    ],
    references: [
      fact('Record ID', record.id, 'id'),
      fact('Request ID', record.requestId, 'id'),
      fact('Correlation ID', record.correlationId, 'id'),
      { ...fact('Parent call', record.parentId, 'id'), ...(record.parentId === '' ? {} : { href: recordPath(scope, record.parentId) }) },
      ...judgeCalls(record, scope, visibility === 'own'),
    ],
    referenceNote: record.parentId === '' ? null : RECORD_NOTES.parent,
    parts: partsOf(record),
    notes,
  };
}
