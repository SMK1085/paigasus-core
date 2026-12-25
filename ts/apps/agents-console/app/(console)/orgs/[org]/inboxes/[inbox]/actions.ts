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
import { deleteMemoryFile, getMemoryFile, listMemoryFiles, putMemoryFile } from './memory-commands';
import type { DecideState } from '@paigasus/ui';
import { changeTimer, listTimers } from './timer-commands';
import type { TimerChangeInput, TimerChangeResult, TimerListInput, TimerListResult } from './timer-state';
import type { MemoryDeleteResult, MemoryFileResult, MemoryListResult, MemoryPutResult, MemoryWrite } from './memory-state';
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

// The memory actions (SMA-799 PR 3, Task 7). The content goes as a string in a plain argument, never as a
// form field (a form field changes LF to CRLF). The shape of each argument is checked in memory-commands.ts,
// because the browser can send any value. No path and no content is logged.
export async function listMemoryFilesAction(inboxPrn: string): Promise<MemoryListResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return listMemoryFiles({ operator: access.operator }, inboxPrn);
}

export async function getMemoryFileAction(inboxPrn: string, path: string): Promise<MemoryFileResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return getMemoryFile({ operator: access.operator }, inboxPrn, path);
}

export async function putMemoryFileAction(input: MemoryWrite): Promise<MemoryPutResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return putMemoryFile({ operator: access.operator }, input);
}

export async function deleteMemoryFileAction(input: { readonly inboxPrn: string; readonly path: string; readonly version: string }): Promise<MemoryDeleteResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return deleteMemoryFile({ operator: access.operator }, input);
}

// The timer actions (SMA-963 PR 2, Task 4). One list action and one change action: the change word picks
// the host call. The shape of the input is checked in timer-commands.ts, because the browser can send any
// value. No timer id, note or failure text is logged.
export async function listTimersAction(input: TimerListInput): Promise<TimerListResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return listTimers({ operator: access.operator }, input);
}

export async function changeTimerAction(input: TimerChangeInput): Promise<TimerChangeResult> {
  const access = await agentClientsForAction();
  if (access.kind === 'relogin') return { kind: 'relogin' };
  return changeTimer({ operator: access.operator }, input);
}
