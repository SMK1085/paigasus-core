// SPDX-License-Identifier: Apache-2.0
//
// The read of one inbox for the inbox page and the event page, and the checks that belong to it.
//
// The PRN that the page asks for comes from the URL: the org and the inbox id. The answer must name the
// same org and the same inbox, and its agent must be an agent of the same org. Any other answer is
// `not-found`, and the page shows no text of it. The caller does these checks BEFORE it reads events,
// runs or approvals, so a wrong org costs one call.
//
// `callerCanApprove` comes from the host: the caller owns the inbox and the token comes from an approver
// client. Only the host knows the client of the token. A host older than the field does not set it. The
// console then shows the link to the approvals, as before, and the approvals page explains a refusal.
import 'server-only';
import { parseAgentPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors';
import type { OperatedInbox } from '@paigasus/sdk/agents';
import { callAgents, operatorClient } from './agents';
import { inboxPrn, parseInboxPrn } from './inbox-prn';

export type OperatedInboxResult =
  | { readonly kind: 'ok'; readonly inbox: OperatedInbox; readonly prn: string; readonly callerCanApprove: boolean }
  | { readonly kind: 'not-found' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

export async function loadOperatedInbox(orgId: string, inboxId: string): Promise<OperatedInboxResult> {
  const prn = inboxPrn(orgId, inboxId);
  const client = await operatorClient();
  const result = await callAgents('GetOperatedInbox', () => client.getOperatedInbox({ inboxPrn: prn }));
  if (!result.ok) return { kind: 'error', error: result.error };
  const inbox = result.value.inbox;
  if (inbox === undefined) return { kind: 'not-found' };
  const ref = parseInboxPrn(inbox.inboxPrn);
  if (ref === null || ref.orgId.toLowerCase() !== orgId || ref.inboxId.toLowerCase() !== inboxId) return { kind: 'not-found' };
  const agent = parseAgentPrn(inbox.agentPrn);
  if (agent === null || agent.orgId.toLowerCase() !== orgId) return { kind: 'not-found' };
  return { kind: 'ok', inbox, prn, callerCanApprove: result.value.callerCanApprove ?? true };
}
