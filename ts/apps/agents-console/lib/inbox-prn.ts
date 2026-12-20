// SPDX-License-Identifier: Apache-2.0
//
// The PRN of an inbox, for this app. The grammar is not written here: @paigasus/console-core reads and
// builds it through the kernel (ADR-0005), as lib/agent-prn.ts does for an agent.
import 'server-only';
import { inboxPrn as buildInboxPrn, parseInboxPrn as parseInbox } from '@paigasus/console-core';

/** `prn:pgs:agents::<org uuid>:inbox/<inbox uuid>`. Throws a TypeError for an id that is not a UUID. */
export function inboxPrn(orgId: string, inboxId: string): string {
  return buildInboxPrn(orgId, inboxId);
}

/** The org and the inbox of an inbox PRN, or null for any other text. Never throws. */
export function parseInboxPrn(prn: string): { orgId: string; inboxId: string } | null {
  return parseInbox(prn);
}
