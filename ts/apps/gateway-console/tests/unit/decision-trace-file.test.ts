// SPDX-License-Identifier: Apache-2.0
//
// The pure helpers of the decision trace export file (SMA-802 spec § 5.9).
import { describe, expect, it } from 'vitest';
import { fromUtcInput, traceFileName, utcStamp } from '../../app/_components/decision-trace-file';

const ORG = '0190a100-0000-7000-8000-0000000000e1';

describe('decision-trace-file', () => {
  it('utcStamp and traceFileName', () => {
    expect(utcStamp('2026-11-01T00:00:00Z')).toBe('20261101T000000Z');
    expect(utcStamp('2026-11-01T00:00:00.123Z')).toBe('20261101T000000Z');
    expect(traceFileName(ORG, '2026-11-01T00:00:00Z', '2026-11-08T00:00:00Z')).toBe(`decision-trace-${ORG}-20261101T000000Z-20261108T000000Z.trace`);
  });

  it('fromUtcInput appends the seconds and the zone', () => {
    expect(fromUtcInput('2026-11-01T00:00')).toBe('2026-11-01T00:00:00Z');
    expect(fromUtcInput('2026-11-01T00:00:30')).toBe('2026-11-01T00:00:30Z');
  });
});
