// SPDX-License-Identifier: Apache-2.0
'use server';

// The Server Actions of the inbox (SMA-799 Task 11): replay a dead event, ask for its progress, and
// decide a pending approval.
//
// The order in each action: agentClientsForAction() first. It never redirects: a redirect from an
// action carries no base path and leaves the zone. A missing session is a `relogin` result. Then the
// zod check of the input, then the host calls through callAgents (in commands.ts): one for a replay,
// one or two for the progress, one or two for a decision. The host decides on access. No value that the
// browser sends counts as a permission.
//
// There is NO revalidatePath and no navigation. A revalidation re-renders the page, and the form
// state is lost (an action result can be lost on a remount). The page shows the result in place.
// The inbox PRN, the event id and the approval id are never logged here.
//
// DEADLINE. Each progress read has a short deadline (PROGRESS_TIMEOUT_MS in commands.ts), so a host
// that hangs ends the request and the poller shows a failure.
import { agentClientsForAction } from '../../../../../../lib/agents';
import { decideApproval, eventProgress, replayEvent } from './commands';
import type { DecideState } from '@paigasus/ui';
import type { EventProgress, ReplayState } from './state';

export async function replayEventAction(_previous: ReplayState, form: FormData): Promise<ReplayState> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'failure', failure: 'relogin', correlationId: null };
  return replayEvent({ operator: access.operator }, form);
}

export async function eventProgressAction(inboxPrn: string, eventId: string): Promise<EventProgress> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'failure', relogin: true };
  return eventProgress({ operator: access.operator }, inboxPrn, eventId);
}

export async function decidePendingApprovalAction(_previous: DecideState, form: FormData): Promise<DecideState> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'failure', failure: 'relogin', correlationId: null };
  return decideApproval({ operator: access.operator, approval: access.approval }, form);
}
