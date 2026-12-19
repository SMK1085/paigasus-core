// SPDX-License-Identifier: Apache-2.0
//
// Runs before every test file (vitest.config.ts `setupFiles`). It resets the next/headers double, so
// no test sees the request headers or cookies of another test.
import { assertInstalledWasmMatchesCommitted } from '@paigasus/console-core/testing';
import { beforeEach } from 'vitest';
import { resetNextHeaders } from './next-headers';

// SMA-634 check 4. At module scope on purpose: a stale installed @paigasus/wasm makes every test in
// this file run against the kernel of another commit. So the file must fail at once with the repair
// command, and not report a confusing assertion.
assertInstalledWasmMatchesCommitted();

beforeEach(() => {
  resetNextHeaders();
});
