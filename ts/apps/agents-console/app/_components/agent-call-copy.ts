// SPDX-License-Identifier: Apache-2.0
//
// The fixed texts of the call page (SMA-1069). CLIENT-SAFE. No text repeats a message of the gateway or
// of the agent. A failure with no text here uses the copy of the zone (error-copy.ts).
import type { CallFailure, CallFailureCode } from './agent-call-failure';
import type { RunEnd } from './agent-call-model';
import { PRESENTATION_COPY } from './error-copy';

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
  'credential-refused': 'The agent refused the credential of the gateway. Ask the administrator of the agent.',
  'agent-unavailable': `The gateway got no valid answer from the agent. ${MAY_HAVE_STARTED}`,
  'rate-limited': 'Too many requests. Wait a moment, then send the message again.',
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

/** The codes that the gateway writes into a stream that it ends (spec 8.8). */
const STREAM_FAILURE_COPY: ReadonlyMap<string, string> = new Map([
  ['agent-unavailable', 'The connection to the agent ended before the end of the run. The answer is not complete.'],
  ['agent-stream-limit', 'The answer reached a limit of the gateway. The answer is not complete.'],
  ['agent-event-refused', 'The gateway stopped the answer, because the agent sent data that is not permitted. The answer is not complete.'],
  ['agent-route-changed', 'The registration of the agent changed during the call. The answer is not complete.'],
  ['agent-registry-unavailable', 'The gateway cannot read the list of the agents now. The answer is not complete.'],
]);

/** The text of a run that ended with a problem, or `null` for an end that is no problem. */
export function runProblemText(end: RunEnd): string | null {
  switch (end.kind) {
    case 'done':
    case 'stopped':
      return null;
    case 'interrupted':
      return 'The agent waits for an approval. This page cannot answer it. Start a new conversation.';
    case 'cut':
      return 'The answer ended before it was complete.';
    case 'failed':
      return STREAM_FAILURE_COPY.get(end.code ?? '') ?? 'The agent reported an error.';
    case 'unreadable':
      return 'The agent sent an event that this page cannot read. The answer is not complete.';
    case 'too-long':
      return 'The answer is too long for this page. The page stopped the call.';
    case 'refused':
      return callFailureText(end.failure);
  }
}

/** The short state for the live region. It does not repeat the text of a problem: the alert says it. */
export function runStateText(end: RunEnd | null): string {
  if (end === null) return 'The agent answers.';
  if (end.kind === 'done') return 'The answer is complete.';
  if (end.kind === 'stopped') return 'You stopped the call.';
  return '';
}

export const CALL_COPY = {
  stopHint: 'Stop closes the connection. It does not stop a tool that runs in the agent now.',
  memoryHint: 'The conversation is only in this tab. It is gone when you leave the page.',
  noText: 'The agent gave no text.',
  unassigned: 'The agent sent its answer in a form that this page cannot show. The next message does not hold that answer.',
  shownStart: 'The page shows only the first 20,000 characters.',
  noResult: 'No result.',
  waiting: 'The tool gave no result yet.',
} as const;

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
