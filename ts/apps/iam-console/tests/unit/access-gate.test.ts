// SPDX-License-Identifier: Apache-2.0
import type { ServiceState } from '@paigasus/discovery/types';
import { describe, expect, it } from 'vitest';
import { accessGate } from '../../app/(console)/_access/load';

const descriptor = (capabilities: string[]) => ({ service: 'iam', version: '1.0.0', capabilities });
const available = (capabilities: string[]): ServiceState => ({ state: 'available', service: 'iam', descriptor: descriptor(capabilities), capabilities });
const degraded = (capabilities: string[]): ServiceState => ({ state: 'degraded', service: 'iam', reason: 'timeout', descriptor: descriptor(capabilities), capabilities });
const absent: ServiceState = { state: 'absent', service: 'iam' };

describe('accessGate', () => {
  it.each<[string, ServiceState, ReturnType<typeof accessGate>]>([
    ['absent', absent, 'not-found'],
    ['available without the key', available(['iam.audit']), 'not-found'],
    ['available with the key', available(['iam.authz.cedar']), 'available'],
    ['degraded', degraded([]), 'degraded'],
  ])('%s', (_label, state, gate) => {
    expect(accessGate(state)).toBe(gate);
  });
});
