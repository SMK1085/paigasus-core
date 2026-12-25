// SPDX-License-Identifier: Apache-2.0
//
// The poller of the replay progress (SMA-799 Task 11), with fake timers and no DOM. The rules: one ask
// every 3 seconds, at most 40 asks, one request at a time, a stop on a final answer, on a failure that
// stays after the retries (a thrown ask, or a returned failure that is marked `retry`) and on stop(), no ask while the document is hidden, and no callback after stop().
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { startPoller, type PollerEnv } from '../../app/_components/progress-poller';
import type { EventProgress } from '../../app/(console)/orgs/[org]/inboxes/[inbox]/state';

const PENDING: EventProgress = { kind: 'pending', waitingOnApproval: false, runStatus: null, openApprovals: 0 };
const DONE: EventProgress = { kind: 'done', waitingOnApproval: false, runStatus: 'deferred', openApprovals: 1 };
const DEAD: EventProgress = { kind: 'dead', waitingOnApproval: false, runStatus: null, openApprovals: 0 };
const FAILURE: EventProgress = { kind: 'failure', relogin: false };
const RETRY_FAILURE: EventProgress = { kind: 'failure', relogin: false, retry: true };

type Hub = { hidden: boolean; listeners: Set<() => void>; show(): void };
function hubOf(): Hub {
  const hub: Hub = {
    hidden: false,
    listeners: new Set(),
    show() {
      hub.hidden = false;
      for (const listener of [...hub.listeners]) listener();
    },
  };
  return hub;
}
const envOf = (hub: Hub): PollerEnv => ({
  setTimeout: (fn, ms) => setTimeout(fn, ms),
  clearTimeout: (handle) => {
    clearTimeout(handle as ReturnType<typeof setTimeout>);
  },
  hidden: () => hub.hidden,
  onVisible: (callback) => {
    hub.listeners.add(callback);
    return () => hub.listeners.delete(callback);
  },
});

type Deferred = { promise: Promise<EventProgress>; resolve(value: EventProgress): void; reject(error: unknown): void };
function deferred(): Deferred {
  let resolve!: (value: EventProgress) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<EventProgress>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

type Harness = { results: EventProgress[]; limits: number; failures: number; asks: number; hub: Hub; stop(): void };
function start(answer: (call: number) => Promise<EventProgress>): Harness {
  const hub = hubOf();
  const h: Harness = { results: [], limits: 0, failures: 0, asks: 0, hub, stop: () => undefined };
  const poller = startPoller<EventProgress>({
    ask: () => {
      h.asks += 1;
      return answer(h.asks);
    },
    isFinal: (result) => result.kind !== 'pending',
    isRetry: (result) => result.kind === 'failure' && result.retry === true,
    onResult: (result) => h.results.push(result),
    onFailure: () => {
      h.failures += 1;
    },
    onLimit: () => {
      h.limits += 1;
    },
    env: envOf(hub),
  });
  h.stop = poller.stop;
  return h;
}

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

describe('startPoller', () => {
  it('makes no ask before 3 seconds, then one ask every 3 seconds', async () => {
    const h = start(() => Promise.resolve(PENDING));
    await vi.advanceTimersByTimeAsync(2_999);
    expect(h.asks).toBe(0);
    await vi.advanceTimersByTimeAsync(1);
    expect(h.asks).toBe(1);
    await vi.advanceTimersByTimeAsync(3_000);
    expect(h.asks).toBe(2);
    await vi.advanceTimersByTimeAsync(6_000);
    expect(h.asks).toBe(4);
    h.stop();
  });

  it('asks at most 40 times, then calls onLimit once and asks no more', async () => {
    const h = start(() => Promise.resolve(PENDING));
    await vi.advanceTimersByTimeAsync(3_000 * 100);
    expect(h.asks).toBe(40);
    expect(h.limits).toBe(1);
    expect(h.results).toHaveLength(40);
  });

  it('stops on done and reports it', async () => {
    const h = start((call) => Promise.resolve(call < 3 ? PENDING : DONE));
    await vi.advanceTimersByTimeAsync(3_000 * 20);
    expect(h.asks).toBe(3);
    expect(h.results.at(-1)).toEqual(DONE);
    expect(h.limits).toBe(0);
  });

  it('stops on dead', async () => {
    const h = start((call) => Promise.resolve(call < 2 ? PENDING : DEAD));
    await vi.advanceTimersByTimeAsync(3_000 * 20);
    expect(h.asks).toBe(2);
  });

  it('stops on a failure answer', async () => {
    const h = start(() => Promise.resolve(FAILURE));
    await vi.advanceTimersByTimeAsync(3_000 * 20);
    expect(h.asks).toBe(1);
    expect(h.results).toEqual([FAILURE]);
  });

  it('tries a thrown ask again with a growing wait, and fails after the third retry', async () => {
    const h = start(() => Promise.reject(new Error('network')));
    await vi.advanceTimersByTimeAsync(3_000);
    expect(h.asks).toBe(1);
    await vi.advanceTimersByTimeAsync(2_999);
    expect(h.asks).toBe(1);
    await vi.advanceTimersByTimeAsync(1); // retry 1 after 3 s
    expect(h.asks).toBe(2);
    await vi.advanceTimersByTimeAsync(6_000); // retry 2 after 6 s
    expect(h.asks).toBe(3);
    expect(h.failures).toBe(0);
    await vi.advanceTimersByTimeAsync(12_000); // retry 3 after 12 s
    expect(h.asks).toBe(4);
    expect(h.failures).toBe(1);
    await vi.advanceTimersByTimeAsync(3_000 * 20);
    expect(h.asks).toBe(4);
    expect(h.results).toEqual([]);
  });

  it('tries a returned failure with retry again, and shows it only after the third retry', async () => {
    const h = start(() => Promise.resolve(RETRY_FAILURE));
    await vi.advanceTimersByTimeAsync(3_000);
    expect(h.asks).toBe(1);
    expect(h.results).toEqual([]);
    await vi.advanceTimersByTimeAsync(3_000); // retry 1 after 3 s
    expect(h.asks).toBe(2);
    await vi.advanceTimersByTimeAsync(6_000); // retry 2 after 6 s
    expect(h.asks).toBe(3);
    expect(h.results).toEqual([]);
    await vi.advanceTimersByTimeAsync(12_000); // retry 3 after 12 s
    expect(h.asks).toBe(4);
    expect(h.results).toEqual([RETRY_FAILURE]);
    await vi.advanceTimersByTimeAsync(3_000 * 20);
    expect(h.asks).toBe(4);
  });

  it('goes on after a returned failure with retry when the next ask answers', async () => {
    const h = start((call) => Promise.resolve(call === 1 ? RETRY_FAILURE : call < 4 ? PENDING : DONE));
    await vi.advanceTimersByTimeAsync(3_000 * 30);
    expect(h.results).toEqual([PENDING, PENDING, DONE]);
    expect(h.failures).toBe(0);
  });

  it('stops a returned failure without retry at once', async () => {
    const h = start(() => Promise.resolve(FAILURE));
    await vi.advanceTimersByTimeAsync(3_000 * 20);
    expect(h.asks).toBe(1);
  });

  it('makes no ask after stop() during a backoff wait, and calls no callback', async () => {
    const h = start(() => Promise.reject(new Error('network')));
    await vi.advanceTimersByTimeAsync(3_000);
    expect(h.asks).toBe(1);
    await vi.advanceTimersByTimeAsync(1_000); // inside the 3 s wait of retry 1
    h.stop();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(h.asks).toBe(1);
    expect(h.failures).toBe(0);
    expect(h.results).toEqual([]);
  });

  it('calls onFailure, not onLimit, when the last ask throws', async () => {
    const hub = hubOf();
    let asks = 0;
    let failures = 0;
    let limits = 0;
    startPoller<EventProgress>({
      ask: () => {
        asks += 1;
        return asks < 3 ? Promise.resolve(PENDING) : Promise.reject(new Error('network'));
      },
      isFinal: () => false,
      onResult: () => undefined,
      onFailure: () => {
        failures += 1;
      },
      onLimit: () => {
        limits += 1;
      },
      env: envOf(hub),
      maxAsks: 3,
    });
    await vi.advanceTimersByTimeAsync(3_000 * 10);
    expect({ asks, failures, limits }).toEqual({ asks: 3, failures: 1, limits: 0 });
  });

  it('goes on after a thrown ask when the next ask answers, and resets the retry count', async () => {
    const h = start((call) => (call === 1 || call === 3 || call === 5 || call === 7 ? Promise.reject(new Error('network')) : Promise.resolve(PENDING)));
    await vi.advanceTimersByTimeAsync(3_000 * 30);
    expect(h.failures).toBe(0);
    expect(h.results.length).toBeGreaterThan(0);
    h.stop();
  });

  it('makes no second request while one is open', async () => {
    const gate = deferred();
    const h = start((call) => (call === 1 ? gate.promise : Promise.resolve(PENDING)));
    await vi.advanceTimersByTimeAsync(3_000);
    expect(h.asks).toBe(1);
    await vi.advanceTimersByTimeAsync(3_000 * 10);
    expect(h.asks).toBe(1);
    gate.resolve(PENDING);
    await vi.advanceTimersByTimeAsync(3_000);
    expect(h.asks).toBe(2);
    h.stop();
  });

  it('stops at unmount: no ask after stop()', async () => {
    const h = start(() => Promise.resolve(PENDING));
    await vi.advanceTimersByTimeAsync(3_000);
    h.stop();
    await vi.advanceTimersByTimeAsync(3_000 * 10);
    expect(h.asks).toBe(1);
  });

  it('calls no callback for an answer that comes after stop()', async () => {
    const gate = deferred();
    const h = start(() => gate.promise);
    await vi.advanceTimersByTimeAsync(3_000);
    h.stop();
    gate.resolve(DONE);
    await vi.advanceTimersByTimeAsync(10_000);
    expect(h.results).toEqual([]);
    expect(h.limits).toBe(0);
  });

  it('calls no failure callback for a throw that comes after stop()', async () => {
    const gate = deferred();
    const h = start(() => gate.promise);
    await vi.advanceTimersByTimeAsync(3_000);
    h.stop();
    gate.reject(new Error('late'));
    await vi.advanceTimersByTimeAsync(10_000);
    expect(h.failures).toBe(0);
  });

  it('asks nothing while the document is hidden, and goes on when it is visible again', async () => {
    const h = start(() => Promise.resolve(PENDING));
    h.hub.hidden = true;
    await vi.advanceTimersByTimeAsync(3_000 * 10);
    expect(h.asks).toBe(0);
    h.hub.show();
    await vi.advanceTimersByTimeAsync(3_000);
    expect(h.asks).toBe(1);
    await vi.advanceTimersByTimeAsync(3_000);
    expect(h.asks).toBe(2);
    h.stop();
  });

  it('does not count a hidden tick as an ask', async () => {
    const h = start(() => Promise.resolve(PENDING));
    h.hub.hidden = true;
    await vi.advanceTimersByTimeAsync(3_000 * 100);
    h.hub.show();
    await vi.advanceTimersByTimeAsync(3_000 * 100);
    expect(h.asks).toBe(40);
    expect(h.limits).toBe(1);
  });

  it('makes no ask after stop() when the document turns visible again', async () => {
    const h = start(() => Promise.resolve(PENDING));
    h.hub.hidden = true;
    await vi.advanceTimersByTimeAsync(3_000);
    h.stop();
    h.hub.show();
    await vi.advanceTimersByTimeAsync(3_000 * 5);
    expect(h.asks).toBe(0);
    expect(h.hub.listeners.size).toBe(0);
  });

  it('starts no second chain when the document turns visible while a request is open', async () => {
    const gate = deferred();
    const h = start((call) => (call === 1 ? gate.promise : Promise.resolve(PENDING)));
    await vi.advanceTimersByTimeAsync(3_000);
    h.hub.hidden = true;
    h.hub.show();
    await vi.advanceTimersByTimeAsync(3_000 * 5);
    expect(h.asks).toBe(1);
    gate.resolve(PENDING);
    await vi.advanceTimersByTimeAsync(3_000);
    expect(h.asks).toBe(2);
    h.stop();
  });
});
