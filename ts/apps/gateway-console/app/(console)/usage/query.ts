// SPDX-License-Identifier: Apache-2.0
//
// The values of the filter bar of the usage pages (SMA-1149), read from the query of the URL. A plain
// module with no `server-only` and no `@connectrpc` import. All math uses UTC: no local getter of
// Date is in this file.

export type RangePreset = '24h' | '7d' | '30d' | '90d' | 'custom';
export type CallsChoice = 'user' | 'system' | 'all';

export type UsageQuery = {
  readonly range: RangePreset;
  readonly from: string;
  readonly to: string;
  readonly calls: CallsChoice;
  readonly team: string | null;
  readonly project: string | null;
  readonly key: string | null;
  readonly model: string | null;
};

export type Bucket = 'hour' | 'day';

/** `until` is exclusive. `open` is true when the last bucket is not complete. */
export type UsageRange = { readonly since: Date; readonly until: Date; readonly bucket: Bucket; readonly open: boolean };

export type ParsedUsageQuery = { readonly ok: true; readonly query: UsageQuery; readonly range: UsageRange } | { readonly ok: false; readonly query: UsageQuery; readonly message: string };

export type RawQuery = Readonly<Record<string, string | string[] | undefined>>;

const HOUR = 3_600_000;
const DAY = 24 * HOUR;
const MAX_DAYS = 366;
const MAX_TYPED = 32;
/** The limit of the gateway. A model name of the registry is ASCII. */
export const MAX_MODEL = 128;

const PRESET_DAYS = { '7d': 7, '30d': 30, '90d': 90 } as const;
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const DATE = /^(\d{4})-(\d{2})-(\d{2})$/;

const MESSAGES = {
  missing: 'Enter a start date and an end date.',
  format: 'Enter dates such as 2026-12-31.',
  order: 'The start date must not be after the end date.',
  long: 'Select at most 366 days.',
  value: 'A value of the filter is not valid. Select a value from the list.',
} as const;

/** The message for a value that the filter bar cannot give. The Logs page uses it too. */
export const VALUE_MESSAGE: string = MESSAGES.value;

/** Whether `message` is about the two date fields. */
export function isDateMessage(message: string): boolean {
  return message === MESSAGES.missing || message === MESSAGES.format || message === MESSAGES.order || message === MESSAGES.long;
}

const isRange = (value: string): value is RangePreset => value === '24h' || value === '7d' || value === '30d' || value === '90d' || value === 'custom';
const isCalls = (value: string): value is CallsChoice => value === 'user' || value === 'system' || value === 'all';

/** The UTC midnight of a date as text, or null when it is no date. */
function dayStart(text: string): number | null {
  const match = DATE.exec(text);
  if (match === null) return null;
  const at = Date.UTC(Number(match[1]), Number(match[2]) - 1, Number(match[3]));
  // Date.UTC moves 2026-02-30 to March. The round trip refuses it.
  return new Date(at).toISOString().startsWith(text) ? at : null;
}

/** Whether a date field can show `text` as a date. */
export function isDateText(text: string): boolean {
  return dayStart(text) !== null;
}

/** The range of a preset. Each preset asks for whole buckets (D1). */
function presetRange(range: Exclude<RangePreset, 'custom'>, now: number): UsageRange {
  if (range === '24h') {
    const until = Math.floor(now / HOUR) * HOUR + HOUR;
    return { since: new Date(until - 24 * HOUR), until: new Date(until), bucket: 'hour', open: true };
  }
  const until = Math.floor(now / DAY) * DAY + DAY;
  return { since: new Date(until - PRESET_DAYS[range] * DAY), until: new Date(until), bucket: 'day', open: true };
}

function customRange(from: string, to: string, now: number): UsageRange | string {
  if (from === '' || to === '') return MESSAGES.missing;
  const since = dayStart(from);
  const last = dayStart(to);
  if (since === null || last === null) return MESSAGES.format;
  if (since > last) return MESSAGES.order;
  const until = last + DAY;
  if (until - since > MAX_DAYS * DAY) return MESSAGES.long;
  return { since: new Date(since), until: new Date(until), bucket: until - since <= 48 * HOUR ? 'hour' : 'day', open: until > now };
}

/** The range for the filter lists when the range of the query is refused. */
export function listRange(now: Date): UsageRange {
  return presetRange('90d', now.getTime());
}

/** `node: true` for the tab of a team or a project: `team` and `project` are not read. */
export function parseUsageQuery(raw: RawQuery, now: Date, options: { readonly node?: boolean } = {}): ParsedUsageQuery {
  let refused = false;
  /** The one value of `name`, '' for no value. A repeated name is refused. */
  const text = (name: string): string => {
    const value = raw[name];
    if (value === undefined) return '';
    if (typeof value === 'string') return value;
    refused = true;
    return '';
  };
  const choice = <T extends string>(name: string, is: (value: string) => value is T, fallback: T): T => {
    const value = text(name);
    if (value === '') return fallback;
    if (is(value)) return value;
    refused = true;
    return fallback;
  };
  const filter = (name: string, accepts: (value: string) => boolean): string | null => {
    const value = text(name);
    if (value === '') return null;
    if (accepts(value)) return value;
    refused = true;
    return null;
  };
  const uuid = (value: string): boolean => UUID.test(value);

  const range = choice<RangePreset>('range', isRange, '7d');
  const custom = range === 'custom';
  const query: UsageQuery = {
    range,
    from: custom ? text('from').slice(0, MAX_TYPED) : '',
    to: custom ? text('to').slice(0, MAX_TYPED) : '',
    calls: choice<CallsChoice>('calls', isCalls, 'user'),
    team: options.node === true ? null : filter('team', uuid),
    project: options.node === true ? null : filter('project', uuid),
    key: filter('key', uuid),
    model: filter('model', (value) => value.length <= MAX_MODEL),
  };
  if (refused) return { ok: false, query, message: MESSAGES.value };
  const result = range === 'custom' ? customRange(query.from, query.to, now.getTime()) : presetRange(range, now.getTime());
  return typeof result === 'string' ? { ok: false, query, message: result } : { ok: true, query, range: result };
}

/** The URL of a view. It leaves out each default, so the first page has no query. */
export function usageHref(path: string, query: UsageQuery, change: Partial<UsageQuery> = {}): string {
  const next = { ...query, ...change };
  const params = new URLSearchParams();
  if (next.range !== '7d') params.set('range', next.range);
  if (next.range === 'custom') {
    if (next.from !== '') params.set('from', next.from);
    if (next.to !== '') params.set('to', next.to);
  }
  if (next.calls !== 'user') params.set('calls', next.calls);
  for (const name of ['team', 'project', 'key', 'model'] as const) {
    const value = next[name];
    if (value !== null) params.set(name, value);
  }
  const search = params.toString();
  return search === '' ? path : `${path}?${search}`;
}
