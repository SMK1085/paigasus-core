// SPDX-License-Identifier: Apache-2.0
//
// A protobuf Timestamp as text for a page.
import { formatDate, formatDateTime } from '@paigasus/ui';

// Years 0001 to 9999: the range in which toISOString writes four digits.
const MIN_MS = -62_135_596_800_000;
const MAX_MS = 253_402_300_799_000;

/** A protobuf Timestamp as the ISO text of whole seconds, or null when it is unset or out of range. `<DateTime>` shows it. */
export function timeOf(value: { readonly seconds: bigint } | undefined): string | null {
  if (value === undefined) return null;
  const ms = Number(value.seconds) * 1000;
  if (!Number.isFinite(ms) || ms < MIN_MS || ms > MAX_MS) return null;
  return `${new Date(ms).toISOString().slice(0, 19)}Z`;
}

export type ZonedTime = { readonly iso: string; readonly text: string; readonly zone: 'own' | 'utc' | 'utc-fallback' };

/** The date and the time of `ms` in a zone, in the form of the consoles: `22 Dec 2026, 09:00 Europe/Berlin`. It throws for a zone that Intl refuses. */
function zonedText(ms: number, timeZone: string): string {
  // Numeric parts only: the month name comes from formatDate, because ICU versions give different names.
  const parts = new Intl.DateTimeFormat('en-GB', {
    timeZone,
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    hourCycle: 'h23',
  }).formatToParts(new Date(ms));
  const part = (type: string): string => parts.find((p) => p.type === type)?.value ?? '';
  const day = `${part('year').padStart(4, '0')}-${part('month')}-${part('day')}`;
  return `${formatDate(day) ?? day}, ${part('hour')}:${part('minute')} ${timeZone}`;
}

/**
 * A protobuf Timestamp as text. `tz` null: UTC. With a zone, the text shows UTC and then the time of the zone in
 * parentheses. A zone that Intl refuses (RangeError) gives the UTC text and `utc-fallback`, never a throw.
 * The `iso` is always UTC.
 */
export function zonedTimeOf(value: { readonly seconds: bigint } | undefined, tz: string | null): ZonedTime | null {
  const iso = timeOf(value);
  if (iso === null || value === undefined) return null;
  const utc = { iso, text: formatDateTime(iso) ?? iso };
  if (tz === null) return { ...utc, zone: 'utc' };
  try {
    return { iso, text: `${utc.text} (${zonedText(Number(value.seconds) * 1000, tz)})`, zone: 'own' };
  } catch {
    return { ...utc, zone: 'utc-fallback' };
  }
}
