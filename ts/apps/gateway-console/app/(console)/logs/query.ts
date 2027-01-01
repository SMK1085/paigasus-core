// SPDX-License-Identifier: Apache-2.0
//
// The URL of the logs page (SMA-1162). It holds the values of the usage filter, the filters of the
// single requests, and the page: `pageToken` and `at`. The token of the gateway has the exact range in
// its digest, and a preset moves each hour or each day. So an "Older" link of a preset holds `at`, the
// end of its range in epoch seconds, and the page calculates the same range again. A plain module with
// no `server-only` and no `@connectrpc` import.
import { parseUsageQuery, usageHref, VALUE_MESSAGE, type RawQuery, type UsageQuery, type UsageRange } from '../usage/query';
import { LOGS_COPY } from './copy';

export type ResultChoice = 'succeeded' | 'upstream-error' | 'gateway-error' | 'cancelled' | 'refused';

export type LogsFilter = { readonly result: ResultChoice | null; readonly noPrice: boolean; readonly estimated: boolean; readonly request: string | null };

export type LogsQuery = { readonly usage: UsageQuery; readonly filter: LogsFilter; readonly at: number | null; readonly pageToken: string | null };

export type ParsedLogsQuery = { readonly ok: true; readonly query: LogsQuery; readonly range: UsageRange } | { readonly ok: false; readonly query: LogsQuery; readonly message: string };

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const PAGE_TOKEN = /^[A-Za-z0-9_-]{1,256}$/;
const SECONDS = /^\d{1,11}$/;
const BUCKET_MS = { hour: 3_600_000, day: 86_400_000 } as const;
/** A UUID is 36 characters. The field shows a refused text no longer than this. */
const MAX_REQUEST = 64;

/** Whether the request ID filter accepts `text`. Upper case is accepted. */
export function isRequestId(text: string): boolean {
  return UUID.test(text);
}

const RESULTS: readonly ResultChoice[] = ['succeeded', 'upstream-error', 'gateway-error', 'cancelled', 'refused'];
const isResult = (value: string): value is ResultChoice => (RESULTS as readonly string[]).includes(value);

/**
 * The range that ends at `at`, or null. `latest` is the end of the same preset now. `at` can be one
 * bucket after `latest`: another replica, whose clock is a little ahead, can make the link just after
 * an hour or a day starts. A clock difference is much shorter than a bucket. A later `at` is refused.
 */
function anchored(raw: RawQuery, at: string, latest: Date, options: { readonly node?: boolean }): UsageRange | null {
  if (!SECONDS.test(at)) return null;
  const end = Number(at) * 1000;
  // One millisecond before the end is in the last bucket of the range, so the preset ends at `at`.
  const then = parseUsageQuery(raw, new Date(end - 1), options);
  return then.ok && then.range.until.getTime() === end && end <= latest.getTime() + BUCKET_MS[then.range.bucket] ? then.range : null;
}

/** `node: true` for the page of a team or a project: `team` and `project` are not read. */
export function parseLogsQuery(raw: RawQuery, now: Date, options: { readonly node?: boolean } = {}): ParsedLogsQuery {
  const parsed = parseUsageQuery(raw, now, options);
  let refused = false;
  let badPage = false;
  /** The one value of `name`, '' for no value. A repeated name is refused. */
  const text = (name: string): string => {
    const value = raw[name];
    if (value === undefined) return '';
    if (typeof value === 'string') return value;
    refused = true;
    return '';
  };
  const value = (name: string, accepts: (value: string) => boolean): string | null => {
    const found = text(name);
    if (found === '') return null;
    if (accepts(found)) return found;
    refused = true;
    return null;
  };
  const flag = (name: string): boolean => value(name, (found) => found === '1') !== null;

  const result = value('result', isResult) as ResultChoice | null;
  // A pasted ID can have spaces around it. A text that is not an ID stays in the query, so the field
  // can show it. Such a query is refused, so no call gets it.
  const typed = text('request').trim();
  const badRequest = typed !== '' && !isRequestId(typed);
  const filter: LogsFilter = { result, noPrice: flag('noprice'), estimated: flag('estimated'), request: typed === '' ? null : typed.slice(0, MAX_REQUEST) };

  const token = text('pageToken');
  const pageToken = PAGE_TOKEN.test(token) ? token : null;
  if (token !== '' && pageToken === null) badPage = true;

  let range = parsed.ok ? parsed.range : null;
  let at: number | null = null;
  const anchor = text('at');
  // A custom range has fixed dates, so it does not read the anchor.
  if (anchor !== '' && parsed.ok && parsed.query.range !== 'custom') {
    const found = anchored(raw, anchor, parsed.range.until, options);
    if (found === null) badPage = true;
    else [range, at] = [found, Number(anchor)];
  }

  const query: LogsQuery = { usage: parsed.query, filter, at, pageToken };
  if (!parsed.ok) return { ok: false, query, message: parsed.message };
  if (badRequest) return { ok: false, query, message: LOGS_COPY.requestId };
  if (refused) return { ok: false, query, message: VALUE_MESSAGE };
  if (badPage || range === null) return { ok: false, query, message: LOGS_COPY.badPage };
  return { ok: true, query, range };
}

function withParams(href: string, params: ReadonlyArray<readonly [string, string | null]>): string {
  const [path = href, search = ''] = href.split('?');
  const all = new URLSearchParams(search);
  for (const [name, value] of params) if (value !== null) all.set(name, value);
  const text = all.toString();
  return text === '' ? path : `${path}?${text}`;
}

/** The URL of the first page of a view. It never has `at` or `pageToken`. */
export function logsHref(path: string, usage: UsageQuery, filter: Partial<LogsFilter> = {}): string {
  return withParams(usageHref(path, usage), [
    ['result', filter.result ?? null],
    ['noprice', filter.noPrice === true ? '1' : null],
    ['estimated', filter.estimated === true ? '1' : null],
    ['request', filter.request ?? null],
  ]);
}

/**
 * The URL of the list for exactly `range`. A preset gets `at`, so the list calculates the same range
 * also after its next hour or day starts. A custom range has fixed dates and needs no `at`.
 */
export function rangeHref(path: string, usage: UsageQuery, range: UsageRange, filter: Partial<LogsFilter> = {}): string {
  return withParams(logsHref(path, usage, filter), [['at', usage.range === 'custom' ? null : String(range.until.getTime() / 1000)]]);
}

/** The URL of the page after this one. */
export function olderHref(path: string, query: LogsQuery, range: UsageRange, nextToken: string): string {
  return withParams(rangeHref(path, query.usage, range, query.filter), [['pageToken', nextToken]]);
}
