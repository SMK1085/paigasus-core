// SPDX-License-Identifier: Apache-2.0
//
// The fixed texts of the call page (SMA-1069). CLIENT-SAFE. No text repeats a message of the gateway or
// of the agent. A failure with no text here uses the copy of the zone (error-copy.ts).
import type { CallFailure, CallFailureCode } from './agent-call-failure';
import type { RunEnd } from './agent-call-model';
import { PRESENTATION_COPY } from './error-copy';
import { isolated } from './untrusted';

const MAY_HAVE_STARTED = 'The agent may have the message. Check its effects before you send it again.';

export const CALL_FAILURE_COPY: Readonly<Record<Exclude<CallFailureCode, 'other'>, string>> = {
  'wrong-origin': 'The request did not come from this console. Reload the page.',
  'content-type': 'The console did not accept the request. Reload the page.',
  'session-ended': 'Your session has ended. Sign in again, then send the message again.',
  'too-large': 'The conversation is too large. Start a new conversation.',
  'invalid-request': 'The console did not accept the request. Start a new conversation.',
  'no-gateway': 'This console has no gateway. Ask an operator to add it.',
  'agent-not-found':
    'You cannot call this agent. The right to read or to manage an agent does not include the right to call it. You need the role agent_user on the organization or on this agent: ask an administrator. The gateway gives the same answer for an agent that is disabled or archived. A change of the agent can need 30 seconds.',
  forbidden:
    'The gateway did not permit this call. The right to read or to manage an agent does not include the right to call it. You need the role agent_user on the organization or on this agent: ask an administrator.',
  'agents-off': 'The gateway has no route for external agents. The feature is off, or the gateway is too old. Ask an operator.',
  'input-refused': 'The gateway did not accept the messages of this conversation. Start a new conversation.',
  'registry-unavailable': 'The gateway cannot read the list of the agents now. Try again in a moment.',
  'credential-refused':
    'The agent refused the authentication of the gateway. The credential is missing or wrong. A change of the credential takes effect after at most 30 seconds. If the gateway cannot load its routes, it can take 300 seconds. Ask the administrator of the agent.',
  'credential-unavailable': 'The gateway could not open the credential of this agent. The agent did not get the message. Ask an operator.',
  'agent-unavailable': `The gateway got no valid answer from the agent. ${MAY_HAVE_STARTED}`,
  'rate-limited': 'Too many requests, or too many calls to agents that are open at the same time. Stop a call that you do not need, or wait a moment. Then send the message again.',
  timeout: `The agent did not answer in time. ${MAY_HAVE_STARTED}`,
  'gateway-unreachable': `The console lost the connection to the gateway. ${MAY_HAVE_STARTED}`,
  'no-stream': `The gateway gave an answer that this page cannot read. ${MAY_HAVE_STARTED}`,
  lost: `The console did not answer. ${MAY_HAVE_STARTED}`,
};

export function callFailureText(failure: CallFailure): string {
  if (failure.code !== 'other') return CALL_FAILURE_COPY[failure.code];
  const { title, body } = PRESENTATION_COPY[failure.presentation];
  return `${title}. ${body}`;
}

/** The end of a stream does not stop a tool: it can run to its end in the agent. */
const NOT_COMPLETE = 'The answer is not complete. A tool can still run in the agent.';

/** The codes that the gateway writes into a stream that it ends (spec 8.8). */
const STREAM_FAILURE_COPY: ReadonlyMap<string, string> = new Map([
  ['agent-unavailable', `The connection to the agent ended before the end of the run. ${NOT_COMPLETE}`],
  ['agent-stream-limit', `The answer reached a time limit of the gateway: the agent sent nothing for too long, or the call was too long. ${NOT_COMPLETE}`],
  ['agent-event-refused', `The gateway ended the answer, because the agent sent data that is not permitted. ${NOT_COMPLETE}`],
  ['agent-route-changed', `The agent was disabled, archived or changed during the call. ${NOT_COMPLETE}`],
  ['agent-registry-unavailable', `The gateway cannot read the list of the agents now. ${NOT_COMPLETE}`],
]);

/** The text of a run that ended with a problem, or `null` for an end that is no problem. */
export function runProblemText(end: RunEnd): string | null {
  switch (end.kind) {
    case 'done':
    case 'stopped':
      return null;
    case 'interrupted':
      return `The agent waits for an approval. This page cannot answer it. ${end.incomplete === true ? 'The answer is not complete. ' : ''}Start a new conversation.`;
    case 'cut':
      return 'The answer ended before it was complete. A tool can still run in the agent.';
    case 'failed':
      return STREAM_FAILURE_COPY.get(end.code ?? '') ?? 'The agent reported an error.';
    case 'unreadable':
      return `The agent sent an event that this page cannot read. ${NOT_COMPLETE}`;
    case 'too-long':
      return `The answer is too long for this page, so the page closed the connection. ${NOT_COMPLETE}`;
    case 'refused':
      return callFailureText(end.failure);
  }
}

/** The short state for the live region. It does not repeat the text of a problem: the alert says it. */
export function runStateText(end: RunEnd | null, unassigned = false): string {
  if (end === null) return 'The agent answers.';
  if (end.kind === 'done') return unassigned ? 'The answer ended. The page does not show all of it.' : 'The answer is complete.';
  if (end.kind === 'stopped') return 'You stopped the call.';
  return '';
}

export const CALL_COPY = {
  stopHint: 'Stop closes the connection. It does not stop a tool that runs in the agent now.',
  memoryHint: 'The conversation is only in this tab. It is gone when you leave the page.',
  noText: 'The agent gave no text.',
  unassigned: 'The agent sent its answer in a form that this page cannot show. The next message does not hold that answer.',
  partMissing: 'The agent sent a message in a form that this page cannot assign. A part of the answer can be missing here. The next message does not hold that part.',
  leftOut: 'The next message does not hold this message.',
  leftOutFailed: `The next message does not hold this message. ${MAY_HAVE_STARTED}`,
  shownStart: 'The page shows only the first 20,000 characters.',
  noResult: 'No result.',
  waiting: 'The tool gave no result yet.',
  newTitle: 'Start a new conversation?',
  newBody: 'The page removes all messages of this conversation. It closes a call that is open now, but a tool can still run in the agent.',
  newConfirm: 'Remove and start new',
} as const;

/** The toast after the dialog. It names the agent, because the person can leave the page while it shows. */
export function newConversationText(label: string): string {
  return `New conversation with ${isolated(label)}.`;
}

/** Why the page has no input field. */
export type NotCallable = 'no-gateway' | 'archived' | 'disabled' | 'protocol' | 'entry-path';
export const NOT_CALLABLE_COPY: Readonly<Record<NotCallable, { readonly title: string; readonly body: string }>> = {
  'no-gateway': { title: 'The gateway is not configured', body: 'A call to an agent goes through the gateway. This console has no address of a gateway. An operator can add it.' },
  archived: { title: 'This agent is archived', body: 'You cannot call an archived agent.' },
  disabled: { title: 'This agent is disabled', body: 'Enable the agent before you call it.' },
  protocol: { title: 'This agent has a different protocol', body: 'This page can call only an agent with the protocol AG-UI.' },
  'entry-path': { title: 'This agent has no interactive entry path', body: 'The gateway permits no live call to it. Edit the agent and select the entry path Interactive.' },
};

export function notCallable(input: {
  readonly hasGateway: boolean;
  readonly archived: boolean;
  readonly enabled: boolean;
  readonly protocol: string;
  readonly entryPaths: readonly string[];
}): NotCallable | null {
  if (input.archived) return 'archived';
  if (input.protocol !== 'AG-UI') return 'protocol';
  if (!input.enabled) return 'disabled';
  if (!input.entryPaths.includes('interactive')) return 'entry-path';
  return input.hasGateway ? null : 'no-gateway';
}
