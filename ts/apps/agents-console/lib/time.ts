// SPDX-License-Identifier: Apache-2.0
//
// A protobuf Timestamp as text for a page.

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

function zonedText(ms: number, timeZone: string): string {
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
  return `${part('year')}-${part('month')}-${part('day')} ${part('hour')}:${part('minute')} ${timeZone}`;
}

/**
 * A protobuf Timestamp as text in a zone. `tz` null: UTC. A zone that Intl refuses (RangeError) gives the
 * UTC text and `utc-fallback`, never a throw. The `iso` is always UTC.
 */
export function zonedTimeOf(value: { readonly seconds: bigint } | undefined, tz: string | null): ZonedTime | null {
  const iso = timeOf(value);
  if (iso === null || value === undefined) return null;
  const utc = { iso, text: `${iso.slice(0, 10)} ${iso.slice(11, 16)} UTC` };
  if (tz === null) return { ...utc, zone: 'utc' };
  try {
    return { iso: utc.iso, text: zonedText(Number(value.seconds) * 1000, tz), zone: 'own' };
  } catch {
    return { ...utc, zone: 'utc-fallback' };
  }
}
