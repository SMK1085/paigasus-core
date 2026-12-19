// SPDX-License-Identifier: Apache-2.0
//
// The PRN of an agent, for this app. The grammar is not written here: @paigasus/console-core reads and
// builds it through the kernel (ADR-0005). This file keeps the two calls that pages need.
import 'server-only';
import { agentPrn as buildAgentPrn, parseAgentPrn } from '@paigasus/console-core';

/** `prn:pgs:agents::<org uuid>:agent/<agent uuid>`. Throws a TypeError for an id that is not a UUID. */
export function agentPrn(orgId: string, agentId: string): string {
  return buildAgentPrn(orgId, agentId);
}

/** The agent UUID of an agent PRN, or null for any other text. Never throws. */
export function uuidOfPrn(prn: string): string | null {
  return parseAgentPrn(prn)?.agentId ?? null;
}
