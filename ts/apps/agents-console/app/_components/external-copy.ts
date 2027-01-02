// SPDX-License-Identifier: Apache-2.0
//
// The fixed texts of an external agent (SMA-1041). CLIENT-SAFE. No text repeats a message of the agent
// host. An error that has no text here uses the copy of the zone (error-copy.ts).
import type { BadgeTone } from '@paigasus/ui';
import type { CredentialOutcome, ExternalStatus } from '../../lib/external-status';
import type { ChangeExternalResult, ExternalFailure, ExternalField, ExternalInvalid } from '../(console)/orgs/[org]/agents/external/external-state';
import { PRESENTATION_COPY } from './error-copy';

/** The one status of an external agent (SMA-1047). */
export const EXTERNAL_STATUS_COPY: Readonly<Record<ExternalStatus, { readonly text: string; readonly tone: BadgeTone }>> = {
  'not-checked': { text: 'Not checked', tone: 'muted' },
  reachable: { text: 'Reachable', tone: 'neutral' },
  'not-reachable': { text: 'Not reachable', tone: 'warning' },
  'not-authorized': { text: 'Not authorized', tone: 'warning' },
};

// A Map, so a code such as `constructor` finds no member of an object.
const EXTERNAL_REASON_COPY: ReadonlyMap<string, string> = new Map([
  ['address-refused', 'The gateway does not permit the address of this agent.'],
  ['dns-failed', 'The host name of the agent does not resolve.'],
  ['connect-failed', 'The connection to the agent failed.'],
  ['tls-failed', 'The TLS connection to the agent failed. Check its certificate.'],
  ['timeout', 'The agent did not answer in time.'],
  ['redirect', 'The health path answered with a redirect. The gateway does not follow it.'],
]);

/** The sentence for a reason code of the probe, or `null` for an empty code. It never shows the code. */
export function externalReasonText(code: string): string | null {
  if (code === '') return null;
  const status = /^http-([1-5]\d\d)$/.exec(code)?.[1];
  if (status !== undefined) return `The health path answered with the HTTP status ${status}.`;
  return EXTERNAL_REASON_COPY.get(code) ?? 'The health check failed. This console does not know the cause.';
}

/** What the agent said about the credential at the last call. */
export function externalCredentialResultText(result: CredentialOutcome, credentialSet: boolean): string {
  if (result === 'refused') return credentialSet ? 'The agent refused the credential of the gateway at the last call' : 'The agent asks for a credential, and none is set';
  if (result === 'accepted') return credentialSet ? 'The agent accepted the credential of the gateway at the last call' : 'The agent accepted the last call, and no credential is set';
  return 'Not known';
}

/** The text at a field that the console or the host refuses. */
export const EXTERNAL_FIELD_COPY: Readonly<Record<ExternalField, string>> = {
  label: 'Enter 1 to 64 letters, digits, underscores or hyphens. The labels mcp, inbox-run and approvals are reserved.',
  description: 'Enter at most 512 characters on one line.',
  url: 'Enter an http or https address of at most 2,048 bytes, with no user name, password, query or fragment.',
  entryPaths: 'The host does not accept this entry path.',
  healthPath: 'Enter a path that starts with one / and has at most 256 bytes. A query, a fragment, a backslash and a dot segment are not permitted.',
  credential: 'Enter 1 to 4,096 letters, digits or signs, with no space. Do not add the word Bearer.',
  credentialChoice: 'Select what happens to the stored credential.',
  framework: 'Enter a name of at most 64 characters, with no control character.',
};

export const EXTERNAL_FAILURE_COPY = {
  'name-taken': 'An active agent of this organization, hosted or external, has this name.',
  'limit-reached': 'The organization has the maximum number of active external agents. Archive an agent, or ask an operator to change the limit.',
  'version-mismatch': 'The agent changed after this page loaded. Reload the page, then make your change again.',
  archived: 'This agent is archived. It cannot change.',
  forbidden: 'You need the permission to manage external agents in this organization. Ask an administrator.',
  'credential-decision-required': 'This agent has a stored credential, and the URL changes. Reload the page, then select what happens to the credential.',
  'credential-not-configured': 'The operator did not set up credentials for external agents. No change is saved.',
  'credential-sealing-failed': 'The agent host could not encrypt the credential. No change is saved. Try again. If it fails again, ask an operator.',
  'credential-changed': 'The stored credential changed during the request. No change is saved. Try again.',
  'framework-not-supported': 'This agent host cannot store a framework. No change is saved.',
} as const;

/** The text of a refused value. */
export function externalInvalidText(outcome: ExternalInvalid): string {
  if (outcome.field === null) return PRESENTATION_COPY['invalid-input'].title;
  if (outcome.empty === true) return outcome.field === 'framework' ? 'Select a framework or enter a name.' : EXTERNAL_CREDENTIAL_COPY.empty;
  return EXTERNAL_FIELD_COPY[outcome.field];
}

/** The text of a failure. The caller gives the text for a lost answer, because it names what may have happened. */
export function externalFailureText(outcome: ExternalFailure, unknownText: string): string {
  if (outcome.failure === 'unknown') return unknownText;
  if (outcome.failure === 'other') return `${PRESENTATION_COPY[outcome.presentation].title}. ${PRESENTATION_COPY[outcome.presentation].body}`;
  return EXTERNAL_FAILURE_COPY[outcome.failure];
}

/**
 * The message of the page after an answer that says that the page is old. The page refreshes when the
 * dialog closes. `null` for each other answer.
 */
export function staleText(outcome: ChangeExternalResult | null): string | null {
  if (outcome?.kind !== 'failure') return null;
  if (outcome.failure === 'archived') return EXTERNAL_FAILURE_COPY.archived;
  if (outcome.failure === 'version-mismatch') return 'The agent changed after this page loaded. This page now shows its current state.';
  return null;
}

/** The end of each sentence that says when a change at an external agent takes effect. */
export const TAKES_EFFECT = 'takes effect after at most 30 seconds. If the gateway cannot load its routes, it can take 300 seconds.';

export const EXTERNAL_FORM_COPY = {
  labelHint: 'The label is a part of the path at the gateway. It cannot change later.',
  urlHint: 'The full address of the AG-UI endpoint. Do not put a secret in it.',
  urlChange: `A new URL ends the open runs of this agent. The change ${TAKES_EFFECT}`,
  healthHint: 'A path on the same host, for example /ping.',
  entryLegend: 'Entry paths',
  interactive: 'Interactive: a live call through the gateway',
  entryHint: 'With no entry path, the gateway permits no call to this agent.',
  systemMessages: 'Permit messages with the role system or developer from a caller',
  registerUnknown: 'The agent may exist. Check the list before you try again.',
  registerCheck: 'Show the agents',
  editUnknown: 'The change may be saved. Check the agent before you try again.',
  editCheck: 'Show the agent',
} as const;

export type ExternalChange = 'enable' | 'disable' | 'archive';

/** The dialogs of the three changes. A disable and an archive stop new calls only (spec section 7.3). */
export const EXTERNAL_CHANGE_COPY: Readonly<Record<ExternalChange, { readonly button: string; readonly title: string; readonly body: string; readonly done: string }>> = {
  enable: { button: 'Enable', title: 'Enable this agent?', body: 'The gateway can send new calls to this agent again.', done: 'The agent is enabled.' },
  disable: {
    button: 'Disable',
    title: 'Disable this agent?',
    body: 'The gateway stops new calls to this agent. It does not stop a tool that runs now. You can enable the agent again.',
    done: 'The agent is disabled.',
  },
  archive: {
    button: 'Archive',
    title: 'Archive this agent?',
    body: 'You cannot restore an archived agent. The gateway stops new calls to it. It does not stop a tool that runs now. A new agent can use the label.',
    done: 'The agent is archived.',
  },
};
export const EXTERNAL_CHANGE_UNKNOWN = 'The change may be complete. Reload the page to see the state of the agent.';

/** The texts of the credential of an external agent (SMA-1045). The console never shows a stored credential. */
export const EXTERNAL_CREDENTIAL_COPY = {
  label: 'Credential',
  hint: 'The gateway sends it to the URL of the agent as a bearer token. The console never shows it again.',
  plainHttp: 'This URL starts with http. The credential goes over the network with no encryption.',
  notConfigured: 'The operator did not set up credentials for external agents.',
  empty: 'Enter the credential.',
  enterAgain: 'The credential field is empty. Enter the credential again.',
  isSet: 'A credential is set. The gateway sends it with each call to this agent.',
  isNotSet: 'No credential is set. A call of the gateway to this agent has no credential.',
  archived: 'An archived agent has no credential.',
  /** The end of the message after a success. The card can have no button, so the text has the condition. */
  missing: 'the agent host did not store the credential. Set it on the page of the agent when the host supports credentials.',
  optionalLabel: 'Credential (optional)',
  newLabel: 'New credential',
  choiceLegend: 'The stored credential',
  choiceHint: 'The stored credential does not move to a new URL. Select what happens to it.',
  choiceNew: 'Enter a new credential',
  choiceRemove: 'Remove the credential',
  choiceRemoveHint: 'The gateway then calls this agent with no credential. To revoke the credential, revoke it at the agent.',
  owed: 'The credential field is empty. Enter the credential again, or select Register with no credential.',
  registerWithout: 'Register with no credential',
} as const;

export type ExternalCredentialChange = 'set' | 'replace' | 'remove';

/** The dialogs of the three changes of a credential. */
export const EXTERNAL_CREDENTIAL_CHANGE_COPY: Readonly<Record<ExternalCredentialChange, { readonly button: string; readonly title: string; readonly body: string; readonly done: string }>> = {
  set: {
    button: 'Set credential',
    title: 'Set the credential?',
    body: `The agent must accept the credential before you set it. The change ${TAKES_EFFECT} Until then, calls can have no credential. The change ends the open runs of this agent.`,
    done: 'The credential is set.',
  },
  replace: {
    button: 'Replace credential',
    title: 'Replace the credential?',
    body: `Before you continue, set up the agent to accept the old and the new credential. Keep both for at least 300 seconds. The change ${TAKES_EFFECT} The change ends the open runs of this agent.`,
    done: 'The credential is replaced.',
  },
  remove: {
    button: 'Remove credential',
    title: 'Remove the credential?',
    body: `The gateway then calls this agent with no credential. The change ${TAKES_EFFECT} The change ends the open runs of this agent. To revoke the credential, revoke it at the agent.`,
    done: 'The credential is removed.',
  },
};

/** The texts of the framework of an external agent (SMA-1054). */
export const EXTERNAL_FRAMEWORK_COPY = {
  note: 'The detected value is a hint from signals of the agent. It is not verified.',
  declared: 'set by an admin',
  detected: 'detected',
  unknownWhy: {
    'no-observation': 'The agent host has no detection result for this agent since its registration or its last change of the URL.',
    'not-identified': 'The last detection report did not identify a framework.',
  },
  byHand: 'A user who can manage external agents can set the value by hand.',
  noDetection: 'No detection result.',
  noEvidence: 'The last report has no evidence.',
  noHistory: 'No earlier value.',
  set: 'Set framework',
  replace: 'Change framework',
  clear: 'Clear declared value',
  select: 'Framework',
  selectNone: 'Select a framework',
  selectCustom: 'Custom name',
  customLabel: 'Custom name',
  customHint: 'At most 64 characters.',
} as const;

/** The dialog that confirms one change of the declared framework. */
export const EXTERNAL_FRAMEWORK_CHANGE_COPY = {
  set: {
    title: 'Set the framework?',
    body: 'The list and this page show your value in place of the detected value. The value is for display only.',
    button: 'Set framework',
    done: 'The framework is set.',
  },
  clear: {
    title: 'Clear the declared value?',
    body: 'The list and this page then show the detected value, or unknown when there is none.',
    button: 'Clear declared value',
    done: 'The declared value is cleared.',
  },
} as const;

export type ExternalFrameworkChange = keyof typeof EXTERNAL_FRAMEWORK_CHANGE_COPY;

export const EXTERNAL_CONFIDENCE_COPY = { low: 'Low', medium: 'Medium', high: 'High', 'not-known': 'Unknown' } as const;

export const EXTERNAL_SIGNAL_COPY = {
  probe: 'Answer of a fixed path of the agent',
  card: 'A2A agent card',
  'ag-ui-stream': 'AG-UI stream',
  'user-agent': 'User-Agent of a model call',
  'not-known': 'Unknown',
} as const;
