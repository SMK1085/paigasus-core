// SPDX-License-Identifier: Apache-2.0
//
// The fixed texts of the agent setup (SMA-1001). CLIENT-SAFE. No text repeats a message of the agent
// host. An error that has no text here uses the copy of the zone (error-copy.ts).
import type { AgentField } from '../(console)/orgs/[org]/agents/setup-state';

/**
 * The host gives no model. There are several causes: no model gateway, no usable model, a model that is
 * too small for the default policy, or another organization. So the text names none of them.
 */
export const NO_MODEL_TEXT = 'No model is available for this organization. Ask an operator to check the models of the agent host.';

/** The refusals of Create agent. */
export const CREATE_FAILURE_COPY = {
  'name-taken': 'An active agent of this organization has this name.',
  'options-changed': 'The options of the host changed. Reload the page.',
  'model-api-unsupported':
    'The model supports only the Responses API. Agents need a model that supports Chat Completions. Choose another model, or ask an admin to change the supported API of this model.',
  'gateway-org-taken': 'Another organization already uses the models of this host.',
  forbidden: 'You need the role Agent admin on this organization.',
  unknown: 'The agent may exist. Check the list before you try again.',
} as const;

/** The link to the organization page, after a lost answer. */
export const CHECK_LIST_LINK = 'Show the agents';

/** The text at a field that the console or the host refuses. */
export const CREATE_FIELD_COPY: Readonly<Record<AgentField, string>> = {
  name: 'Enter a name of 1 to 64 characters, with no control characters.',
  model: 'The host does not accept this model.',
  instructions: 'Enter instructions. The limit is 32,768 characters. Some characters, for example accented letters and emoji, count as two or more.',
  // The only set that the form can get wrong: the console never sends a tool two times.
  tools: 'The tools are not a valid set. Also select list_timers and cancel_timer, or clear schedule_follow_up and create_schedule.',
  egressDomains: 'A domain is not valid, this host does not permit it, or there are more than 64.',
};

/** The rule of the host for the timer tools, at the Tools field. */
export const TIMER_TOOLS_RULE = 'To use schedule_follow_up or create_schedule, also select list_timers and cancel_timer.';

/** The refusals of Bind inbox. */
export const BIND_FAILURE_COPY = {
  'inbox-exists': 'This principal already has an inbox at this agent.',
  'agent-archived': 'This agent is archived.',
  forbiddenMe: 'You must be an active member of this organization and hold the role Agent admin.',
  forbiddenServiceAccount: 'The account is not in this organization, or you do not have enough rights to use it.',
  unknown: 'The inbox may exist. You can try again. The host makes no second inbox.',
  invalid: 'This is not the PRN of a service account.',
} as const;

export const BIND_WARNING = 'You cannot remove or move this inbox later. Only archiving the agent stops it.';
export const BIND_LIST_FORBIDDEN_TEXT = 'To bind a service account, you also need the role Org admin.';
export const BIND_LIST_CUT_TEXT = 'The list does not show all service accounts. For another one, enter its PRN.';
/** The console read only a part of the list, and that part has no active account. */
export const BIND_LIST_CUT_EMPTY_TEXT = 'The console did not read all service accounts, and it found no active one. Enter the PRN of the account.';
export const BIND_PRN_MISSING_TEXT = 'Enter the PRN of a service account.';
export const BOUND_TEXT = 'The inbox is bound.';
export const BOUND_LINK = 'Open the inbox';
