// SPDX-License-Identifier: Apache-2.0
//
// A guard for a submit that does not end (SMA-799 Task 11). When the answer of a write takes too long,
// the page may be waiting for a lost answer, and nobody knows if the write happened. The guard calls
// `onElapsed` once after `ms`, and `stop()` clears the timer. After `stop()` there is no call.
export const PENDING_GUARD_MS = 20_000;

export type GuardEnv = {
  readonly setTimeout: (callback: () => void, ms: number) => unknown;
  readonly clearTimeout: (handle: unknown) => void;
};

export function startPendingGuard(onElapsed: () => void, env: GuardEnv, ms: number = PENDING_GUARD_MS): () => void {
  let stopped = false;
  const handle = env.setTimeout(() => {
    if (!stopped) onElapsed();
  }, ms);
  return () => {
    stopped = true;
    env.clearTimeout(handle);
  };
}
