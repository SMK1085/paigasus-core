// SPDX-License-Identifier: Apache-2.0
//
// The status rule of an external agent (SMA-1047 spec 8): the first line that applies gives the status.
import { describe, expect, it } from 'vitest';
import { externalStatusOf } from '../../lib/external-status';

describe('externalStatusOf', () => {
  it.each([
    // Line 1: no HTTP answer came.
    ['not-reachable', 'timeout', 'refused', 'not-reachable'],
    ['not-reachable', 'address-refused', 'refused', 'not-reachable'],
    ['not-reachable', 'dns-failed', 'refused', 'not-reachable'],
    ['not-reachable', 'connect-failed', 'refused', 'not-reachable'],
    ['not-reachable', 'tls-failed', 'refused', 'not-reachable'],
    // Line 2: the agent refused the credential.
    ['not-reachable', 'http-401', 'refused', 'not-authorized'],
    ['reachable', '', 'refused', 'not-authorized'],
    ['not-checked', '', 'refused', 'not-authorized'],
    ['not-reachable', 'redirect', 'refused', 'not-authorized'],
    // Line 3: an HTTP answer came.
    ['not-reachable', 'http-503', 'accepted', 'not-reachable'],
    ['not-reachable', 'redirect', 'not-known', 'not-reachable'],
    // Line 4 and line 5.
    ['reachable', '', 'accepted', 'reachable'],
    ['not-checked', '', 'not-known', 'not-checked'],
    ['not-checked', '', 'accepted', 'not-checked'],
  ] as const)('%s, %s and %s show %s', (reachability, reason, credential, status) => {
    expect(externalStatusOf(reachability, reason, credential)).toBe(status);
  });
});
