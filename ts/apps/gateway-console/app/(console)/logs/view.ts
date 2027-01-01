// SPDX-License-Identifier: Apache-2.0
//
// One record of ListUsageRecords as the plain row of the table (SMA-1162, SMA-1163). No bigint, no message object
// and no PRN field is in a row, so it can go to a client component. The one PRN that can be in a row is
// the name of a person whose email address is not known.
import { CostStatus, UsageKind, UsageOutcome, UsageSource } from '@paigasus/sdk/usage/types';
import type { UsageRecord } from '@paigasus/sdk/usage';
import { recordPath } from '../../../lib/node-tabs';
import { formatUsd } from '../usage/format';
import type { UsageScope } from '../usage/lists';
import { LOGS_COPY } from './copy';
import type { ResultChoice } from './query';

export type CostView = { readonly text: string; readonly estimated: boolean };

export type LogRowView = {
  readonly id: string;
  /** The page of the record. */
  readonly href: string;
  /** ISO time. */
  readonly at: string;
  readonly result: ResultChoice | 'unknown';
  readonly httpStatus: number | null;
  readonly model: string;
  readonly system: boolean;
  /** null in the own view. */
  readonly caller: { readonly name: string; readonly keyPrefix: string | null } | null;
  readonly place: string | null;
  readonly inputTokens: number | null;
  readonly outputTokens: number | null;
  /** true: the gateway estimated the tokens. */
  readonly estimated: boolean;
  readonly cost: CostView;
  readonly durationMs: number;
};

export const RESULTS: ReadonlyMap<UsageOutcome, ResultChoice> = new Map([
  [UsageOutcome.SUCCEEDED, 'succeeded'],
  [UsageOutcome.UPSTREAM_ERROR, 'upstream-error'],
  [UsageOutcome.GATEWAY_ERROR, 'gateway-error'],
  [UsageOutcome.CANCELLED, 'cancelled'],
  [UsageOutcome.REFUSED, 'refused'],
]);

/** A missing price is never $0. "–" says that there is no amount and no reason "No price". */
export function costView(record: UsageRecord): CostView {
  if (record.costStatus === CostStatus.NO_PRICE) return { text: 'No price', estimated: false };
  const amount = record.costStatus === CostStatus.PRICED ? formatUsd(record.costUsd ?? null) : null;
  return amount === null ? { text: '–', estimated: false } : { text: amount, estimated: record.usageSource === UsageSource.ESTIMATED };
}

/** The ISO time of a record, with milliseconds. */
export function isoTime(record: UsageRecord): string {
  const at = record.occurredAt;
  return new Date(Number(at?.seconds ?? 0n) * 1000 + Math.floor((at?.nanos ?? 0) / 1_000_000)).toISOString();
}

const sum = (values: readonly (bigint | undefined)[]): number | null => {
  const known = values.filter((value) => value !== undefined);
  return known.length === 0 ? null : Number(known.reduce((total, value) => total + value, 0n));
};

/** Input, cache read and cache write together. */
export function inputTokens(record: UsageRecord): number | null {
  return sum([record.inputTokens, record.cacheReadTokens, record.cacheWriteTokens]);
}

/** "850 ms", "12.4 s", "2 min 5 s". The rest is cut. */
export function formatDuration(ms: number): string {
  if (ms < 1_000) return `${String(ms)} ms`;
  if (ms < 60_000) return `${(Math.floor(ms / 100) / 10).toFixed(1)} s`;
  const seconds = Math.floor(ms / 1_000);
  return `${String(Math.floor(seconds / 60))} min ${String(seconds % 60)} s`;
}

/** Whether the row of `record` needs the e-mail address of its principal. */
export function isPerson(record: UsageRecord): boolean {
  return record.kind !== UsageKind.JUDGE && record.apiKeyId === '' && record.principalName === '' && record.principalPrn !== '';
}

function callerOf(record: UsageRecord, emails: ReadonlyMap<string, string>): NonNullable<LogRowView['caller']> {
  if (record.kind === UsageKind.JUDGE) return { name: LOGS_COPY.judge, keyPrefix: null };
  const name = record.principalName !== '' ? record.principalName : (emails.get(record.principalPrn) ?? record.principalPrn);
  return { name: name === '' ? '–' : name, keyPrefix: record.keyPrefix === '' ? null : record.keyPrefix };
}

function placeOf(record: UsageRecord): string | null {
  if (record.projectId !== '') return record.projectName === '' ? record.projectId : record.projectName;
  if (record.teamId !== '') return record.teamName === '' ? record.teamId : record.teamName;
  return null;
}

/** `scope` is the scope of the list, so the link of a row stays in it (a team of the filter, for example). */
export function logRow(record: UsageRecord, visibility: 'scope' | 'own', emails: ReadonlyMap<string, string>, scope: UsageScope): LogRowView {
  const result = RESULTS.get(record.outcome) ?? 'unknown';
  const failed = result === 'upstream-error' || result === 'gateway-error' || result === 'refused';
  return {
    id: record.id,
    href: recordPath(scope, record.id),
    at: isoTime(record),
    result,
    httpStatus: failed ? (record.httpStatus ?? null) : null,
    model: record.modelName === '' ? '–' : record.modelName,
    system: record.kind === UsageKind.JUDGE,
    caller: visibility === 'own' ? null : callerOf(record, emails),
    place: placeOf(record),
    inputTokens: inputTokens(record),
    outputTokens: sum([record.outputTokens]),
    estimated: record.usageSource === UsageSource.ESTIMATED,
    cost: costView(record),
    durationMs: Number(record.durationMs),
  };
}
