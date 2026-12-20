// SPDX-License-Identifier: Apache-2.0
//
// The fixed texts of the replay (SMA-799 Task 11). No text comes from the agent host.
import type { ReplayFailure } from '../(console)/orgs/[org]/inboxes/[inbox]/state';

export const REPLAY_COPY = {
  trigger: 'Replay',
  title: 'Replay this event?',
  // A tool call of an earlier attempt can run again.
  confirm: 'A tool call that already ran can run again.',
  // A screened event: no claim on tools. The console cannot prove that no tool ran.
  confirmScreened: 'The screen checks the event again. A tool call that already ran can run again.',
  secondTitle: 'End the approval request?',
  secondConfirm: 'This replay ends your open approval request.',
  secondButton: 'Replay and end the request',
  cancel: 'Cancel',
  archived: 'The agent is archived. A replay is not possible.',
  pending: 'The event is pending. The page updates until the run ends.',
  waitsOnApproval: 'The event waits for an approval in its thread.',
  notDead: 'The event is not dead any more. Reload to see its state.',
  reload: 'Reload',
  openEvent: 'Open the event',
  endsApprovalRefused: 'This replay ends an approval request of the owner. Only the owner can confirm it.',
  failure: {
    archived: 'The agent is archived. The event cannot be replayed.',
    'ends-approval': 'This replay ends an approval request of the owner. Only the owner can confirm it.',
    forbidden: 'You cannot replay this event.',
    'not-found': 'This inbox has no such event.',
    relogin: 'Your session ended. Sign in again to replay.',
    unavailable: 'The agent host is not available. Try again later.',
    // The answer was lost, so the replay may have happened.
    'unknown-result': 'The result is not known. Reload to see the state.',
  } satisfies Record<ReplayFailure, string>,
  progress: {
    // The short text of the poller that has stopped. While the poller runs, REPLAY_COPY.pending is shown.
    pending: 'The event is pending.',
    done: 'The run ended.',
    dead: 'The event is dead again. Reload to see the reason.',
    failure: 'The progress is not available. Reload to see the state.',
    relogin: 'Your session ended. Sign in again to see the progress.',
    limit: 'The page does not ask for the progress any more. Reload to see the state.',
    reload: 'Reload',
    approvalsLink: 'Go to the approvals',
    approvalsUnknown: 'Calls can wait for your approval.',
  },
} as const;

/** "1 call waits for the owner.", "2 calls wait for the owner." This is the text for an administrator, who does not decide. */
export function waitsForOwnerText(count: number): string {
  return count === 1 ? '1 call waits for the owner.' : `${String(count)} calls wait for the owner.`;
}

/** "1 call waits for your approval", "2 calls wait for your approval". This is the text for the owner. */
export function waitsForYouText(count: number): string {
  return count === 1 ? '1 call waits for your approval' : `${String(count)} calls wait for your approval`;
}

/**
 * The text for a page that links to the EVENT, not to itself: in the events list the filter `dead` hides an
 * event that is not dead any more, so a Reload would not show it. The tail then names the link.
 */
export function openEventText(text: string, openEvent: boolean): string {
  if (!openEvent) return text;
  return text.replace('Reload to see the state.', 'Open the event to see its state.').replace('Reload to see its state.', 'Open the event to see its state.');
}
