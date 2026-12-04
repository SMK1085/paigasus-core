// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The pure helpers of the decision trace export file (SMA-802 spec § 5.9).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { REVOKE_DELAY_MS, fromUtcInput, saveBlob, traceFileName, utcStamp } from '../../app/_components/decision-trace-file';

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

  describe('saveBlob', () => {
    afterEach(() => {
      vi.useRealTimers();
      vi.restoreAllMocks();
    });

    it('revokes the object URL once, after the click and after a delay', () => {
      vi.useFakeTimers();
      const order: string[] = [];
      Object.defineProperty(URL, 'createObjectURL', { configurable: true, writable: true, value: () => 'blob:test' });
      Object.defineProperty(URL, 'revokeObjectURL', { configurable: true, writable: true, value: () => undefined });
      const revoke = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => void order.push('revoke'));
      vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => void order.push('click'));
      saveBlob(new Blob(['x']), 'a.trace');
      expect(order).toEqual(['click']);
      expect(revoke).not.toHaveBeenCalled();
      vi.advanceTimersByTime(REVOKE_DELAY_MS);
      expect(order).toEqual(['click', 'revoke']);
      vi.advanceTimersByTime(REVOKE_DELAY_MS * 10);
      expect(revoke).toHaveBeenCalledTimes(1);
      expect(revoke).toHaveBeenCalledWith('blob:test');
    });
  });
});
