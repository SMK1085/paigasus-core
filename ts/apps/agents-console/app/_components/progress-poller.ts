// SPDX-License-Identifier: Apache-2.0
//
// The poller of the replay progress (SMA-799 Task 11). It has no React and no DOM, so a test drives it
// with fake timers. The rules:
//   - The first ask comes after the interval, then one ask after each answer. The next timer starts only
//     when the answer is in, so two requests never overlap.
//   - At most `maxAsks` asks. A tick of a hidden document is no ask: the poller waits for the document
//     to be visible again. After the last answer that is not final, `onLimit` runs.
//   - A final answer, a thrown ask and stop() end it. After stop() no callback runs, also for an answer
//     that is still on its way.

export type PollerEnv = {
  readonly setTimeout: (callback: () => void, ms: number) => unknown;
  readonly clearTimeout: (handle: unknown) => void;
  readonly hidden: () => boolean;
  /** Calls `callback` when the document becomes visible. Returns the function that removes it. */
  readonly onVisible: (callback: () => void) => () => void;
};

export const POLL_INTERVAL_MS = 3_000;
export const POLL_MAX_ASKS = 40;

export type PollerOptions<T> = {
  readonly ask: () => Promise<T>;
  /** True for an answer after which the poller stops: done, dead and failure. */
  readonly isFinal: (result: T) => boolean;
  readonly onResult: (result: T) => void;
  /** The ask threw (a network error): a failure, not a loop. */
  readonly onFailure: () => void;
  readonly onLimit: () => void;
  readonly env: PollerEnv;
  readonly intervalMs?: number;
  readonly maxAsks?: number;
};

export function startPoller<T>(options: PollerOptions<T>): { readonly stop: () => void } {
  const { ask, isFinal, onResult, onFailure, onLimit, env } = options;
  const intervalMs = options.intervalMs ?? POLL_INTERVAL_MS;
  const maxAsks = options.maxAsks ?? POLL_MAX_ASKS;
  let stopped = false;
  let asks = 0;
  let inFlight = false;
  let timer: unknown = null;
  let removeVisible: (() => void) | null = null;

  const stop = (): void => {
    stopped = true;
    if (timer !== null) env.clearTimeout(timer);
    timer = null;
    removeVisible?.();
    removeVisible = null;
  };

  const schedule = (): void => {
    if (stopped || inFlight || timer !== null) return;
    timer = env.setTimeout(tick, intervalMs);
  };

  function tick(): void {
    timer = null;
    if (stopped || inFlight) return;
    if (env.hidden()) {
      // No ask while the tab is hidden. One listener waits for the tab to show again.
      removeVisible ??= env.onVisible(() => {
        removeVisible?.();
        removeVisible = null;
        schedule();
      });
      return;
    }
    asks += 1;
    inFlight = true;
    ask().then(
      (result) => {
        inFlight = false;
        if (stopped) return;
        onResult(result);
        if (isFinal(result)) {
          stop();
        } else if (asks >= maxAsks) {
          stop();
          onLimit();
        } else {
          schedule();
        }
      },
      () => {
        inFlight = false;
        if (stopped) return;
        stop();
        onFailure();
      },
    );
  }

  schedule();
  return { stop };
}
