// SPDX-License-Identifier: Apache-2.0

/*
 * The one date format of the consoles. The text is always UTC and has no locale: it uses a month
 * table and the getUTC... methods, so the server and the browser give the same text.
 */

/** An ISO text with a zone, an ISO date, a Date, or epoch milliseconds. */
export type DateInput = string | number | Date;

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'] as const;

// An ISO date, or an ISO date and time with `Z` or an offset. Date.parse reads a date and time
// with no zone as local time, so such a text must not reach it.
const ISO_TEXT = /^(\d{4}-\d{2}-\d{2})(T\d{2}:\d{2}(:\d{2}(\.\d+)?)?(Z|[+-]\d{2}:\d{2}))?$/;

// Date.parse moves a day that the month does not have (30 February) to the next month.
function isCalendarDay(day: string): boolean {
  const time = Date.parse(day);
  return !Number.isNaN(time) && new Date(time).toISOString().startsWith(day);
}

function parseText(text: string): Date | null {
  const day = ISO_TEXT.exec(text)?.[1];
  return day !== undefined && isCalendarDay(day) ? new Date(text) : null;
}

/** The time as a Date, or null if the value is not a time in the years 0 to 9999. */
export function toDate(value: DateInput): Date | null {
  const date = typeof value === 'string' ? parseText(value) : new Date(value);
  if (date === null) return null;
  const year = date.getUTCFullYear(); // NaN for an invalid Date, which fails both comparisons.
  return year >= 0 && year <= 9999 ? date : null;
}

function dayText(date: Date): string {
  return `${date.getUTCDate()} ${MONTHS[date.getUTCMonth()]} ${String(date.getUTCFullYear()).padStart(4, '0')}`;
}

function twoDigits(part: number): string {
  return String(part).padStart(2, '0');
}

/**
 * For example `29 Dec 2026, 15:24 UTC`, or `29 Dec 2026, 15:24:07 UTC` with `seconds`. The rest is cut.
 * `zone: false` leaves out `UTC`: use it only below a header or a label that names UTC.
 */
export function formatDateTime(value: DateInput, { seconds = false, zone = true }: { readonly seconds?: boolean; readonly zone?: boolean } = {}): string | null {
  const date = toDate(value);
  if (date === null) return null;
  const tail = seconds ? `:${twoDigits(date.getUTCSeconds())}` : '';
  return `${dayText(date)}, ${twoDigits(date.getUTCHours())}:${twoDigits(date.getUTCMinutes())}${tail}${zone ? ' UTC' : ''}`;
}

/** For example `29 Dec 2026`. The day is the day in UTC. */
export function formatDate(value: DateInput): string | null {
  const date = toDate(value);
  return date === null ? null : dayText(date);
}

/** The short text of an hour at a chart axis, for example `14:00`. The hour is the hour in UTC. */
export function formatAxisHour(value: DateInput): string | null {
  const date = toDate(value);
  return date === null ? null : `${twoDigits(date.getUTCHours())}:${twoDigits(date.getUTCMinutes())}`;
}

/** The short text of a day at a chart axis, for example `28 Dec`. The day is the day in UTC. */
export function formatAxisDay(value: DateInput): string | null {
  const date = toDate(value);
  return date === null ? null : `${date.getUTCDate()} ${MONTHS[date.getUTCMonth()]}`;
}
