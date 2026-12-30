// SPDX-License-Identifier: Apache-2.0
//
// lib/time.ts: zonedTimeOf writes a time in the zone of a schedule and never throws.
import { describe, expect, it } from 'vitest';
import { timeOf, zonedTimeOf } from '../../lib/time';

describe('zonedTimeOf', () => {
  it('formats a winter time in the zone of the schedule', () => {
    expect(zonedTimeOf({ seconds: 1797926400n }, 'Europe/Berlin')).toEqual({
      iso: '2026-12-22T08:00:00Z',
      text: '22 Dec 2026, 08:00 UTC (22 Dec 2026, 09:00 Europe/Berlin)',
      zone: 'own',
    });
  });

  it('formats a summer time with the DST offset', () => {
    expect(zonedTimeOf({ seconds: 1782889200n }, 'Europe/Berlin')?.text).toBe('1 Jul 2026, 07:00 UTC (1 Jul 2026, 09:00 Europe/Berlin)');
  });

  it('gives the date of the zone when it is the next day there', () => {
    expect(zonedTimeOf({ seconds: 1797969600n }, 'Pacific/Auckland')?.text).toBe('22 Dec 2026, 20:00 UTC (23 Dec 2026, 09:00 Pacific/Auckland)');
  });

  it('uses UTC with no zone', () => {
    expect(zonedTimeOf({ seconds: 1797926400n }, null)).toEqual({ iso: '2026-12-22T08:00:00Z', text: '22 Dec 2026, 08:00 UTC', zone: 'utc' });
  });

  it('falls back to UTC for a zone that Intl does not know', () => {
    expect(zonedTimeOf({ seconds: 1797926400n }, 'Mars/Base')).toEqual({
      iso: '2026-12-22T08:00:00Z',
      text: '22 Dec 2026, 08:00 UTC',
      zone: 'utc-fallback',
    });
  });

  it('gives null for an unset or out-of-range time', () => {
    expect(zonedTimeOf(undefined, 'Europe/Berlin')).toBeNull();
    expect(zonedTimeOf({ seconds: 999_999_999_999_999n }, null)).toBeNull();
  });
});

describe('timeOf', () => {
  it('gives the ISO text of whole seconds', () => {
    expect(timeOf({ seconds: 1_700_000_000n })).toBe('2023-11-14T22:13:20Z');
  });

  it('gives null for an unset or out-of-range time', () => {
    expect(timeOf(undefined)).toBeNull();
    expect(timeOf({ seconds: 999_999_999_999_999n })).toBeNull();
  });
});
