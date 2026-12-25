// SPDX-License-Identifier: Apache-2.0
//
// The test of a stored vendor key (SMA-1019 spec § 4.2, § 5.3): its result and its words.
// CLIENT-SAFE: the only runtime import is the guard-free @paigasus/sdk/errors/types.
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors/types';

/** The text of each outcome of the gateway, and 'unknown' for an outcome that this build does not know. */
export const KEY_TEST_COPY: Record<KeyTestOutcome | 'unknown', string> = {
  accepted: 'The vendor accepted the key.',
  answered: 'The server answered. It may not check the key for this test.',
  rejected: 'The vendor rejected the key. Check that you copied all of it.',
  restricted: 'The vendor knows the key but refused this test. The key may have too few rights.',
  rate_limited: 'The vendor has too many requests for this key now. Try again later.',
  unverified: 'The key is saved, but this server did not give a usable answer to the test. The key is not checked.',
  vendor_error: 'The vendor has a problem now. Try again later.',
  unreachable: 'No answer from the server, or the gateway does not permit its address. Check the base URL.',
  address_refused: 'The gateway does not permit this address. Use https and a public address, or ask an operator to permit it.',
  provider_off: 'This provider is not enabled in the gateway. Ask an operator.',
  key_unreadable: 'The gateway cannot open this key. Replace the key. If that does not help, ask an operator.',
  unknown: 'The test gave a result that this console does not know.',
};

export type KeyTestOutcome =
  'accepted' | 'answered' | 'rejected' | 'restricted' | 'rate_limited' | 'unverified' | 'vendor_error' | 'unreachable' | 'address_refused' | 'provider_off' | 'key_unreadable';

/** `generation` is the generation of the key that was tested, as a decimal string, or null. `ok: true` says that the test ran. `ok: false` says that it did not run: it is no statement about the key. */
export type KeyTestState = null | { readonly ok: true; readonly outcome: KeyTestOutcome | 'unknown'; readonly generation: string | null } | { readonly ok: false; readonly error: PaigasusError };

/** Own keys only: `toString` and `__proto__` are not outcomes. */
export function keyTestOutcome(wire: string): KeyTestOutcome | 'unknown' {
  return Object.hasOwn(KEY_TEST_COPY, wire) ? (wire as KeyTestOutcome | 'unknown') : 'unknown';
}

const NOT_RUN = 'The test did not run.';

const NOT_RUN_REASON: Partial<Record<ErrorReason, string>> = {
  [ErrorReason.MODEL_CREDENTIAL_TEST_NOT_FOUND]: `${NOT_RUN} The gateway does not find this key at this level. Reload the page.`,
  [ErrorReason.MODEL_CREDENTIAL_TEST_CALLER_UNSUPPORTED]: `${NOT_RUN} The gateway accepts a key test only from a person who signed in.`,
  [ErrorReason.MODEL_CREDENTIAL_DISABLED]: `${NOT_RUN} The gateway does not test a disabled key. Enable the key first.`,
  [ErrorReason.MODEL_REGISTRY_UNAVAILABLE]: `${NOT_RUN} The gateway cannot read the models now. Try again.`,
  [ErrorReason.RATE_LIMITED]: `${NOT_RUN} The gateway runs too many key tests now. Wait 10 seconds, then try again.`,
  [ErrorReason.INSUFFICIENT_PERMISSIONS]: `${NOT_RUN} The gateway says that you cannot manage the keys of this level.`,
  [ErrorReason.IAM_UNAVAILABLE]: `${NOT_RUN} The gateway cannot reach IAM now. Try again.`,
};

/** The sentence for a test that did not run. The general texts of the console name IAM, so none of them is used here. */
export function keyTestErrorMessage(error: PaigasusError): string {
  // A new try cannot work: the link to sign in is below the sentence.
  if (error.presentation === 'relogin') return 'Your session has ended.';
  const byReason = error.reason === null ? undefined : NOT_RUN_REASON[error.reason];
  return byReason ?? `${NOT_RUN} Try again.`;
}
