// SPDX-License-Identifier: Apache-2.0
//
// A protobuf Timestamp as text for a page.

// Years 0000 to 9999: the range in which toISOString writes four digits.
const MIN_MS = -62_135_596_800_000;
const MAX_MS = 253_402_300_799_000;

/** A protobuf Timestamp as a UTC time of whole seconds, or null when it is unset or out of range. */
export function timeOf(value: { readonly seconds: bigint } | undefined): { iso: string; text: string } | null {
  if (value === undefined) return null;
  const ms = Number(value.seconds) * 1000;
  if (!Number.isFinite(ms) || ms < MIN_MS || ms > MAX_MS) return null;
  const iso = new Date(ms).toISOString();
  return { iso: `${iso.slice(0, 19)}Z`, text: `${iso.slice(0, 10)} ${iso.slice(11, 16)} UTC` };
}
