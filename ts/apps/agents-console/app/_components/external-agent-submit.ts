// SPDX-License-Identifier: Apache-2.0
//
// The rules of one submit of an external agent (SMA-1041), with no React, so a test runs them with stubs.
// CLIENT-SAFE.
//
// One call at a time: a ref locks the form or the dialog at once, because the disabled button shows only
// after the next render. After a success the lock stays, because the next page takes a moment to load.
import type { CredentialChangeInput, ExternalAgentFields, ExternalFailure, ExternalField, ExternalRefusal } from '../(console)/orgs/[org]/agents/external/external-state';

export const EXTERNAL_FIELD_IDS: Readonly<Record<ExternalField, string>> = {
  label: 'external-agent-label',
  description: 'external-agent-description',
  url: 'external-agent-url',
  entryPaths: 'external-agent-interactive',
  healthPath: 'external-agent-health-path',
  credential: 'external-agent-credential',
  credentialChoice: 'external-agent-credential-choice',
  framework: 'external-framework-custom',
};
export const EXTERNAL_MESSAGE_ID = 'external-agent-message';

/** `path` has no base path: the router of Next adds it. */
export type ExternalFormResult = { readonly kind: 'saved'; readonly path: string } | CredentialOwed | ExternalRefusal;

/** The register form made no call: an earlier submit took a credential, and the field is empty now. */
export type CredentialOwed = { readonly kind: 'credential-owed' };

/** The result of a call whose answer the browser lost. The service may have done the write. */
export type LostAnswer = { readonly kind: 'failure'; readonly failure: 'unknown'; readonly presentation: 'degraded'; readonly correlationId: null };
export const LOST: LostAnswer = { kind: 'failure', failure: 'unknown', presentation: 'degraded', correlationId: null };

/** Runs `call` one time. `settle` gets the result, and it returns true when the lock must stay. */
export function submitOnce<T>(
  lock: { current: boolean },
  call: () => Promise<T>,
  deps: { readonly run: (work: () => Promise<void>) => void; readonly settle: (result: T | LostAnswer) => boolean },
): void {
  if (lock.current) return;
  lock.current = true;
  deps.run(async () => {
    let result: T | LostAnswer;
    try {
      result = await call();
    } catch {
      result = LOST;
    }
    if (!deps.settle(result)) lock.current = false;
  });
}

/** Only the fields with a new value. So the host keeps each value that the user did not touch. */
export function changedFields(initial: ExternalAgentFields, values: ExternalAgentFields): Partial<ExternalAgentFields> {
  return {
    ...(values.description.trim() === initial.description ? {} : { description: values.description }),
    ...(values.url.trim() === initial.url ? {} : { url: values.url }),
    ...(values.healthPath.trim() === initial.healthPath ? {} : { healthPath: values.healthPath }),
    ...([...values.entryPaths].sort().join() === [...initial.entryPaths].sort().join() ? {} : { entryPaths: values.entryPaths }),
    ...(values.allowSystemMessages === initial.allowSystemMessages ? {} : { allowSystemMessages: values.allowSystemMessages }),
  };
}

/**
 * The outcome after the user changes a field: an error of that field is no longer the answer. A new URL
 * also changes the question about the credential, so the errors of both credential fields go away.
 */
export function outcomeAfterChange(outcome: ExternalFormResult | null, change: Partial<Record<ExternalField | 'allowSystemMessages', unknown>>): ExternalFormResult | null {
  if (outcome?.kind === 'invalid' && outcome.field !== null) {
    if (outcome.field in change) return null;
    if ('url' in change && (outcome.field === 'credential' || outcome.field === 'credentialChoice')) return null;
  }
  if (outcome?.kind === 'credential-owed' && 'credential' in change) return null;
  if (outcome?.kind === 'failure' && outcome.failure === 'name-taken' && 'label' in change) return null;
  return outcome;
}

/** The element that gets the focus after a refusal: the wrong field, else the message. */
export function externalFocusTarget(result: ExternalFormResult | null): string | null {
  if (result === null || result.kind === 'saved') return null;
  if (result.kind === 'credential-owed') return EXTERNAL_FIELD_IDS.credential;
  if (result.kind === 'invalid' && result.field !== null) return EXTERNAL_FIELD_IDS[result.field];
  if (result.kind === 'failure' && result.failure === 'name-taken') return EXTERNAL_FIELD_IDS.label;
  return EXTERNAL_MESSAGE_ID;
}

/** Gives the trimmed value and empties the field. A missing field gives ''. */
export function takeCredential(field: { value: string } | null): string {
  if (field === null) return '';
  const value = field.value.trim();
  field.value = '';
  return value;
}

/** For a submit that took no credential: the text must ask for a value, and not for another format. */
export function markEmptyCredential(result: ExternalFormResult): ExternalFormResult {
  return result.kind === 'invalid' && result.field === 'credential' ? { ...result, empty: true } : result;
}

const NO_SECOND_TRY: readonly ExternalFailure['failure'][] = ['version-mismatch', 'archived', 'forbidden', 'credential-not-configured'];

/** true when a second try with the same page can work, so the user must enter the credential again. */
export function canEnterAgain(outcome: ExternalRefusal): boolean {
  return outcome.kind !== 'failure' || !NO_SECOND_TRY.includes(outcome.failure);
}

/**
 * The refusal of a registration that would drop a credential, or null when the call can run. `without`: the
 * admin selected to register with no credential.
 */
export function refuseOwed(owed: boolean, credential: string, without: boolean): CredentialOwed | null {
  return owed && credential === '' && !without ? { kind: 'credential-owed' } : null;
}

/** true when the admin entered a credential and no registration succeeded since then. */
export function owedAfter(owed: boolean, took: boolean, result: ExternalFormResult): boolean {
  return result.kind !== 'saved' && (owed || took);
}

/** true for an address that starts with http://, with no regard to case and to spaces around it. */
export function isPlainHttp(url: string): boolean {
  return url.trim().toLowerCase().startsWith('http://');
}

/** true when the trimmed typed URL is not the URL of the agent. */
export function isNewUrl(initialUrl: string, typedUrl: string): boolean {
  return typedUrl.trim() !== initialUrl;
}

/** true when a credential is set and the typed URL is a new one. */
export function needsCredentialChoice(credentialSet: boolean, initialUrl: string, typedUrl: string): boolean {
  return credentialSet && isNewUrl(initialUrl, typedUrl);
}

export type CredentialChoice = 'new' | 'remove';

/** The intent of the edit form, or a refusal that makes no call. */
export function credentialIntent(choice: CredentialChoice | null, value: string): CredentialChangeInput | ExternalRefusal {
  if (choice === null) return { kind: 'invalid', field: 'credentialChoice' };
  if (choice === 'remove') return { kind: 'remove' };
  return value === '' ? { kind: 'invalid', field: 'credential' } : { kind: 'set', value };
}
