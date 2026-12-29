// SPDX-License-Identifier: Apache-2.0
//
// The user-facing words for every error (spec § 6.5, D16; SMA-636 § 5.1). CLIENT-SAFE: no
// `server-only`, and the only import is @paigasus/sdk's guard-free ./errors/types entry
// (ts/packages/paigasus-sdk/src/errors/types.ts), so form-error.tsx (a client component) can use it.
//
// Every error this zone shows comes from a call to IAM, so the tables are IAM-worded throughout,
// same as iam-console's. `iam-console` keeps its OWN copy rather than sharing one (plan D16): the
// two zones are separate products whose wording may legitimately differ, and
// @paigasus/console-core's boundary rule bans a React component from its `src/`.
//
// Two tables. PRESENTATION_COPY is total over Presentation, so an eleventh presentation fails the
// type-check. FORM_REASON_COPY covers the reasons the service-account forms can get (SMA-636), the
// tool grants (SMA-917) and the models (SMA-1019); a test asserts every key is a real ErrorReason. A reason with no entry — including one this build
// does not know, which the SDK reports as reason null — falls back to the presentation's copy (the
// version-skew rule). No copy ever repeats IAM's message.
import { ErrorReason, type PaigasusError, type Presentation } from '@paigasus/sdk/errors/types';

export const PRESENTATION_COPY: Record<Presentation, { title: string; body: string }> = {
  relogin: { title: 'Your session has ended', body: 'Sign in again to continue.' },
  forbidden: { title: 'You do not have access', body: 'IAM refused this request for your account.' },
  'not-found': { title: 'Not found', body: 'This item does not exist, or it was removed.' },
  degraded: { title: 'IAM is not available', body: 'IAM did not answer in time. Try again in a moment.' },
  'rate-limited': { title: 'Too many requests', body: 'Wait a moment, then try again.' },
  'quota-exhausted': { title: 'Usage limit reached', body: 'Your organization used its token budget for this period. Ask an administrator, or wait until the budget resets.' },
  'invalid-input': { title: 'The request was not valid', body: 'Check the values and try again.' },
  conflict: { title: 'The request conflicts with the current state', body: 'Reload the page and try again.' },
  disabled: { title: 'This feature is not enabled on this IAM', body: 'An operator can enable it in the IAM configuration.' },
  generic: { title: 'Something went wrong', body: 'The request failed. Try again, and give the reference below to support if it fails again.' },
};

export const FORM_REASON_COPY: Partial<Record<ErrorReason, string>> = {
  // SMA-636 § 5.2.
  [ErrorReason.SERVICE_ACCOUNT_NAME_CONFLICT]: 'A service account with this name already exists here.',
  [ErrorReason.INVALID_NAME]: 'Enter a name.',
  [ErrorReason.NOT_FOUND]: 'The item was not found. It may have been removed.',
  [ErrorReason.MISSING_REQUIRED_FIELD]: 'Fill in every required field.',
  [ErrorReason.FORBIDDEN]: 'You do not have permission to do this.',
  [ErrorReason.PARENT_ARCHIVED]: 'The parent of this item is archived.',
  [ErrorReason.NODE_ARCHIVED]: 'This item is archived.',
  // IAM answers UNIMPLEMENTED with this reason when a capability is off (spec § 3.3).
  [ErrorReason.CAPABILITY_DISABLED]: 'This feature is not enabled on this IAM.',
  [ErrorReason.PRINCIPAL_INACTIVE]: 'Your account is not active in IAM.',
  // SMA-917: a page refresh follows each tool grant answer, so the sentence says the page is current.
  [ErrorReason.TOOL_POLICY_VERSION_CONFLICT]: 'Someone changed these tools after you opened the page. The page now shows the current tools. Make your change again.',
  [ErrorReason.TOOL_GRANT_EXCEEDS_PARENT]: 'The level above no longer allows some of the tools you added. The page now shows the current tools. Try again.',
  [ErrorReason.TOOL_GRANT_UNKNOWN_TOOL]: 'Some of the tools you added are no longer in the tool catalog. The page now shows the current tools. Try again.',
  [ErrorReason.TOOL_GRANT_SUBJECT_INVALID]: 'This item does not exist any more, or the API key is revoked.',
  [ErrorReason.TOOL_GRANT_SUBJECT_ARCHIVED]: 'This item is archived. Restore it before you change its tools.',
  [ErrorReason.TOOL_GRANT_SET_TOO_LARGE]: 'This grant is too large, or all grants of this organization together are too large. Select fewer tools, or ask an operator to raise the limit.',
  // SMA-1019 § 5.4: the 13 model-* codes of IAM.
  [ErrorReason.MODEL_NAME_INVALID]:
    'This name is not permitted. Use letters, digits, "-" and "_". A model name can also have ".", ":", "/" and "@". It must start with a letter or a digit, and it cannot be "scripted".',
  [ErrorReason.MODEL_LIMIT_EXCEEDED]: 'This level already has the maximum number of models.',
  [ErrorReason.MODEL_CREDENTIAL_LIMIT_EXCEEDED]: 'This level already has the maximum number of keys.',
  [ErrorReason.MODEL_DUPLICATE_NAME]: 'This name already exists here.',
  [ErrorReason.MODEL_CREDENTIAL_IN_USE]: 'Models still use this key. Change or delete them first.',
  [ErrorReason.MODEL_CREDENTIAL_NOT_FOUND]: 'This key does not exist any more.',
  [ErrorReason.MODEL_BASE_URL_INVALID]: 'This address is not valid. Enter it without "/v1" at the end, without a query and without a user name.',
  [ErrorReason.MODEL_CREDENTIAL_SOURCE_UNSUPPORTED]: 'This kind of key is not supported.',
  [ErrorReason.MODEL_SECRET_TOO_LARGE]: 'This key is too long.',
  [ErrorReason.MODEL_GRANT_INVALID]: 'This model cannot be granted to that team or project.',
  [ErrorReason.MODEL_GRANT_LIMIT_EXCEEDED]: 'This organization already has the maximum number of grants.',
  [ErrorReason.MODEL_CREDENTIAL_SCOPE_MISMATCH]: 'This key belongs to another level. Select a key of this level.',
  [ErrorReason.MODEL_FIELD_INVALID]: 'This value is not valid.',
  [ErrorReason.MODEL_CREDENTIAL_CHANGED]: 'This key changed at the same time. Load the page again.',
};

/** The one sentence a form shows for an error. */
export function formMessage(error: PaigasusError): string {
  const byReason = error.reason === null ? undefined : FORM_REASON_COPY[error.reason];
  return byReason ?? PRESENTATION_COPY[error.presentation].body;
}
