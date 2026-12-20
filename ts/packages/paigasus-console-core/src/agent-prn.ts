// SPDX-License-Identifier: Apache-2.0
//
// The PRN of an agent of the agent host: `prn:pgs:agents::<org uuid>:agent/<agent uuid>`
// (rs/crates/libs/paigasus-agent-host-core/src/ids.rs). The grammar lives once, in paigasus-kernel.
// This module calls it through `@paigasus/kernel`, as prn-tenancy.ts does, and adds only the rule of
// the agent host: service `agents`, no region, an org field, the resource type `agent`.
import 'server-only';
import { prnBuild, prnParse } from '@paigasus/kernel';
import { isUuid } from './prn-tenancy';
import { logger } from './logger';

/** The same resource limit as prn-tenancy.ts: bound a caller input before the first kernel call. */
const MAX_LEN = 512;

export type AgentRef = { readonly orgId: string; readonly agentId: string };

function requireUuid(label: string, value: string): string {
  if (!isUuid(value)) throw new TypeError(`${label} must be a UUID`);
  return value.toLowerCase();
}

export function agentPrn(orgId: string, agentId: string): string {
  return prnBuild('agents', '', requireUuid('orgId', orgId), 'agent', requireUuid('agentId', agentId));
}

/**
 * The agent a PRN names, or null for any other resource and for an invalid PRN. Never throws. A
 * failure of the kernel call is logged by its error name only, never the PRN, and gives null.
 */
export function parseAgentPrn(prn: string): AgentRef | null {
  if (prn.length === 0 || prn.length > MAX_LEN) return null;
  try {
    const parsed = prnParse(prn);
    if (!parsed.ok) return null;
    if (parsed.service !== 'agents' || parsed.region !== '' || parsed.org === '' || parsed.resourceType !== 'agent') return null;
    // The kernel checks the ids too. This check keeps the rule of agentPrn in one place.
    if (!isUuid(parsed.org) || !isUuid(parsed.resourceId)) return null;
    return { orgId: parsed.org, agentId: parsed.resourceId };
  } catch (error) {
    logger.appEvent('prn.kernel_call_failed', { error: error instanceof Error ? error.name : 'unknown' });
    return null;
  }
}

export type InboxRef = { readonly orgId: string; readonly inboxId: string };

/** `prn:pgs:agents::<org uuid>:inbox/<inbox uuid>`. Throws a TypeError for an id that is not a UUID. */
export function inboxPrn(orgId: string, inboxId: string): string {
  return prnBuild('agents', '', requireUuid('orgId', orgId), 'inbox', requireUuid('inboxId', inboxId));
}

/** The inbox a PRN names, or null for any other resource and for an invalid PRN. Never throws. */
export function parseInboxPrn(prn: string): InboxRef | null {
  if (prn.length === 0 || prn.length > MAX_LEN) return null;
  try {
    const parsed = prnParse(prn);
    if (!parsed.ok) return null;
    if (parsed.service !== 'agents' || parsed.region !== '' || parsed.org === '' || parsed.resourceType !== 'inbox') return null;
    if (!isUuid(parsed.org) || !isUuid(parsed.resourceId)) return null;
    return { orgId: parsed.org, inboxId: parsed.resourceId };
  } catch (error) {
    logger.appEvent('prn.kernel_call_failed', { error: error instanceof Error ? error.name : 'unknown' });
    return null;
  }
}
