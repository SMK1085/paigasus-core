// SPDX-License-Identifier: Apache-2.0
//
// The poller of the replay progress (SMA-799 Task 11). It has no React and no DOM, so a test drives it
// with fake timers. The rules:
//   - The first ask comes after the interval, then one ask after each answer. The next timer starts only
//     when the answer is in, so two requests never overlap.
//   - At most `maxAsks` asks. A tick of a hidden document is no ask: the poller waits for the document
//     to be visible again. After the last answer that is not final, `onLimit` runs.
//   - A final answer and stop() end it. After stop() no callback runs, also for an answer that is still
//     on its way.
//   - A thrown ask (a network error), and an answer that `isRetry` accepts (a read that the host could not
//     finish), is tried again after a growing wait: the interval, then twice the
//     interval, then four times. It counts as an ask. After `maxRetries` tries in a row, `onFailure`
//     runs and the poller ends. Any answer resets the count.

export type PollerEnv = {
  readonly setTimeout: (callback: () => void, ms: number) => unknown;
  readonly clearTimeout: (handle: unknown) => void;
  readonly hidden: () => boolean;
  /** Calls `callback` when the document becomes visible. Returns the function that removes it. */
  readonly onVisible: (callback: () => void) => () => void;
};

export const POLL_INTERVAL_MS = 3_000;
export const POLL_MAX_ASKS = 40;
export const POLL_MAX_RETRIES = 3;

export type PollerOptions<T> = {
  readonly ask: () => Promise<T>;
  /** True for an answer after which the poller stops: done, dead and failure. */
  readonly isFinal: (result: T) => boolean;
  /** True for an answer that is a failure that may pass. The poller tries again, as for a thrown ask. */
  readonly isRetry?: (result: T) => boolean;
  readonly onResult: (result: T) => void;
  /** The ask threw (a network error) more often in a row than `maxRetries` allows. */
  readonly onFailure: () => void;
  readonly onLimit: () => void;
  readonly env: PollerEnv;
  readonly intervalMs?: number;
  readonly maxAsks?: number;
  readonly maxRetries?: number;
};

export function startPoller<T>(options: PollerOptions<T>): { readonly stop: () => void } {
  const { ask, isFinal, onResult, onFailure, onLimit, env } = options;
  const intervalMs = options.intervalMs ?? POLL_INTERVAL_MS;
  const maxAsks = options.maxAsks ?? POLL_MAX_ASKS;
  const maxRetries = options.maxRetries ?? POLL_MAX_RETRIES;
  const isRetry = options.isRetry ?? ((): boolean => false);
  let retries = 0;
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

  const schedule = (delayMs: number = intervalMs): void => {
    if (stopped || inFlight || timer !== null) return;
    timer = env.setTimeout(tick, delayMs);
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
        if (isRetry(result) && retries < maxRetries && asks < maxAsks) {
          // A failure that may pass: wait, then ask again. The page shows nothing of it yet.
          schedule(intervalMs * 2 ** retries);
          retries += 1;
          return;
        }
        retries = 0;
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
        // The last ask that throws is a failure too, as before: the page then says that the read failed.
        if (retries >= maxRetries || asks >= maxAsks) {
          stop();
          onFailure();
        } else {
          schedule(intervalMs * 2 ** retries);
          retries += 1;
        }
      },
    );
  }

  schedule();
  return { stop };
}
