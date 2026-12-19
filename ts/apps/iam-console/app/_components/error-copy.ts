// SPDX-License-Identifier: Apache-2.0
//
// The user-facing words for every error (spec § 6.5). CLIENT-SAFE: no `server-only`, and the only
// import is @paigasus/sdk's guard-free ./errors/types entry (ts/packages/paigasus-sdk/src/errors/types.ts),
// so form-error.tsx (a client component) can use it.
//
// Two tables. PRESENTATION_COPY is total over Presentation, so an eleventh presentation fails the
// type-check. FORM_REASON_COPY covers the reasons that the create, membership, role-revoke, rename,
// archive and restore forms can get. SMA-630 added the last three. A test asserts every key is a
// real ErrorReason. A reason with no entry — including one this build does not know, which
// the SDK reports as reason null — falls back to the presentation's copy (the version-skew rule).
// No copy ever repeats IAM's message.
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
  [ErrorReason.SLUG_CONFLICT]: 'This slug is already in use. Choose another slug.',
  [ErrorReason.INVALID_SLUG]: 'Use lowercase letters, digits and single hyphens for the slug.',
  [ErrorReason.INVALID_NAME]: 'Enter a name.',
  [ErrorReason.INVALID_PRN]: 'Enter a valid principal PRN, for example prn:pgs:iam:::principal/<uuid>.',
  [ErrorReason.INVALID_UUID]: 'The identifier is not a valid UUID.',
  [ErrorReason.DUPLICATE_MEMBERSHIP]: 'This principal is already a member here.',
  [ErrorReason.MISSING_ORG_MEMBERSHIP]: 'Add this principal to the organization first.',
  [ErrorReason.PARENT_ARCHIVED]: 'The parent of this item is archived.',
  [ErrorReason.NODE_ARCHIVED]: 'This item is archived.',
  // SMA-630 spec § 7: a rename with no changed field reaches IAM with neither field (D6).
  [ErrorReason.NOTHING_TO_RENAME]: 'Change the slug or the name first.',
  [ErrorReason.NOT_FOUND]: 'The item was not found. It may have been removed.',
  [ErrorReason.MISSING_REQUIRED_FIELD]: 'Fill in every required field.',
  [ErrorReason.FORBIDDEN]: 'You do not have permission to do this.',
  // The SDK maps TWO reasons to the `disabled` presentation (presentation.ts: PRINCIPAL_INACTIVE and CAPABILITY_DISABLED).
  // Spec § 6.1 gives a Server Action the same "not enabled" copy as a page, so a disabled capability
  // shows it. An inactive principal is not a disabled feature, so it gets its own sentence.
  [ErrorReason.CAPABILITY_DISABLED]: 'This feature is not enabled on this IAM.',
  [ErrorReason.PRINCIPAL_INACTIVE]: 'Your account is not active in IAM.',
  [ErrorReason.LAST_ADMIN]: 'This is the only admin here. Give the admin role to someone else first.',
  // SMA-930 spec § 9.1: the three reasons of an invite.
  [ErrorReason.USER_ALREADY_EXISTS]: 'A user now has this email. Search for the email again. If you do not find the user, ask a platform admin.',
  [ErrorReason.INVITATION_ALREADY_EXISTS]: 'This email already has an invite here. To change the role, cancel the invite and invite again.',
  [ErrorReason.INVITATIONS_UNAVAILABLE]: 'Invites are turned off in the IAM settings.',
  // SMA-917: a page refresh follows each of these answers, so each sentence says the page is current.
  [ErrorReason.TOOL_POLICY_VERSION_CONFLICT]: 'Someone changed these tools after you opened the page. The page now shows the current tools. Make your change again.',
  [ErrorReason.TOOL_GRANT_EXCEEDS_PARENT]: 'The level above no longer allows some of the tools you added. The page now shows the current tools. Try again.',
  [ErrorReason.TOOL_GRANT_UNKNOWN_TOOL]: 'Some of the tools you added are no longer in the tool catalog. The page now shows the current tools. Try again.',
  [ErrorReason.TOOL_GRANT_SUBJECT_INVALID]: 'This item does not exist any more, or the API key is revoked.',
  [ErrorReason.TOOL_GRANT_SUBJECT_ARCHIVED]: 'This item is archived. Restore it before you change its tools.',
  [ErrorReason.TOOL_GRANT_SET_TOO_LARGE]: 'This grant is too large, or all grants of this organization together are too large. Select fewer tools, or ask an operator to raise the limit.',
};

/** The one sentence a form shows for an error. */
export function formMessage(error: PaigasusError): string {
  const byReason = error.reason === null ? undefined : FORM_REASON_COPY[error.reason];
  return byReason ?? PRESENTATION_COPY[error.presentation].body;
}

/**
 * A replay or discard answered `not-found` (SMA-629 spec § 6.5). The frame of /iam/dead-letters passes
 * it as FormError's `message` for that one answer; FORM_REASON_COPY[ErrorReason.NOT_FOUND] does not
 * change. The words follow RUNBOOK-observability.md's 404 note: a retry of a replay whose answer was
 * lost also lands here, so the copy does not blame another operator.
 */
export const DEAD_LETTER_GONE = 'This entry is no longer in the dead-letter queue. It was already replayed or discarded, maybe by an earlier attempt of this request.';
