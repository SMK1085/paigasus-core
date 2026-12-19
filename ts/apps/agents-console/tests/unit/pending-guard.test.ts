// SPDX-License-Identifier: Apache-2.0
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PENDING_GUARD_MS, startPendingGuard } from '../../app/_components/pending-guard';

const env = { setTimeout: (cb: () => void, ms: number) => setTimeout(cb, ms), clearTimeout: (h: unknown) => clearTimeout(h as ReturnType<typeof setTimeout>) };

describe('startPendingGuard', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('waits 20 seconds, then calls once', () => {
    const spy = vi.fn();
    startPendingGuard(spy, env);
    vi.advanceTimersByTime(PENDING_GUARD_MS - 1);
    expect(spy).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    vi.advanceTimersByTime(60_000);
    expect(spy).toHaveBeenCalledTimes(1);
    expect(PENDING_GUARD_MS).toBe(20_000);
  });

  it('makes no call after stop, and leaves no timer', () => {
    const spy = vi.fn();
    const stop = startPendingGuard(spy, env);
    stop();
    expect(vi.getTimerCount()).toBe(0);
    vi.advanceTimersByTime(60_000);
    expect(spy).not.toHaveBeenCalled();
  });
});
