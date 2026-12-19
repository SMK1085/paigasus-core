// SPDX-License-Identifier: Apache-2.0
//
// The error copy tables (spec § 6.5, § 9.2).
import { describe, expect, it } from 'vitest';
import { ErrorReason, type PaigasusError, type Presentation } from '@paigasus/sdk/errors/types';
import { DEAD_LETTER_GONE, FORM_REASON_COPY, formMessage, PRESENTATION_COPY } from '../../app/_components/error-copy';

const PRESENTATIONS: readonly Presentation[] = ['relogin', 'forbidden', 'not-found', 'degraded', 'rate-limited', 'quota-exhausted', 'invalid-input', 'conflict', 'disabled', 'generic'];

function errorWith(presentation: Presentation, reason: ErrorReason | null): PaigasusError {
  return {
    presentation,
    domain: null,
    reason,
    rawReason: null,
    rawDomain: null,
    message: 'IAM text that must never show',
    correlationId: 'cid-1',
    requestId: null,
    retryable: null,
    metadata: {},
    transport: { kind: 'transport', cause: 'network' },
  };
}

describe('the error copy', () => {
  it('has a title and a body for every presentation', () => {
    expect(Object.keys(PRESENTATION_COPY).sort()).toEqual([...PRESENTATIONS].sort());
    for (const presentation of PRESENTATIONS) {
      expect(PRESENTATION_COPY[presentation].title.length).toBeGreaterThan(0);
      expect(PRESENTATION_COPY[presentation].body.length).toBeGreaterThan(0);
    }
  });

  it('keys the form table only by real, non-sentinel ErrorReason values', () => {
    const keys = Object.keys(FORM_REASON_COPY).map(Number);
    expect(keys.length).toBeGreaterThan(0);
    for (const key of keys) {
      expect(ErrorReason[key]).toBeDefined();
      expect(key).not.toBe(ErrorReason.UNSPECIFIED);
    }
  });

  it('prefers the reason copy, and falls back to the presentation copy for an unknown reason', () => {
    expect(formMessage(errorWith('conflict', ErrorReason.SLUG_CONFLICT))).toBe(FORM_REASON_COPY[ErrorReason.SLUG_CONFLICT]);
    expect(formMessage(errorWith('conflict', null))).toBe(PRESENTATION_COPY.conflict.body);
    expect(formMessage(errorWith('generic', ErrorReason.INTERNAL))).toBe(PRESENTATION_COPY.generic.body);
  });

  it('tells the user how to continue when IAM refuses to remove the last admin', () => {
    expect(formMessage(errorWith('conflict', ErrorReason.LAST_ADMIN))).toBe('This is the only admin here. Give the admin role to someone else first.');
  });

  it('never repeats the message IAM sent', () => {
    for (const presentation of PRESENTATIONS) {
      expect(formMessage(errorWith(presentation, null))).not.toContain('IAM text');
    }
  });

  it('gives a form the spec § 6.1 "not enabled" copy for a disabled capability, and other copy for an inactive principal', () => {
    expect(formMessage(errorWith('disabled', ErrorReason.CAPABILITY_DISABLED))).toBe('This feature is not enabled on this IAM.');
    const inactive = formMessage(errorWith('disabled', ErrorReason.PRINCIPAL_INACTIVE));
    expect(inactive).toBe('Your account is not active in IAM.');
    expect(inactive).not.toContain('not enabled');
  });

  // SMA-630 spec § 7. D6 makes this reason reachable: a rename submit with no change sends neither field.
  it('tells the user to change a field when IAM answers nothing-to-rename', () => {
    expect(formMessage(errorWith('invalid-input', ErrorReason.NOTHING_TO_RENAME))).toBe('Change the slug or the name first.');
  });

  // SMA-629 spec § 6.5. The words of RUNBOOK-observability.md's 404 note: the entry is gone, maybe by
  // an earlier attempt of the same request. The global not-found copy does not change.
  it('has a dead-letter not-found sentence and leaves the global not-found copy alone', () => {
    expect(DEAD_LETTER_GONE).toBe('This entry is no longer in the dead-letter queue. It was already replayed or discarded, maybe by an earlier attempt of this request.');
    expect(FORM_REASON_COPY[ErrorReason.NOT_FOUND]).toBe('The item was not found. It may have been removed.');
  });

  // SMA-930 spec § 9.1.
  it('has_the_copy_of_the_three_invite_reasons', () => {
    expect(formMessage(errorWith('conflict', ErrorReason.USER_ALREADY_EXISTS))).toBe('A user now has this email. Search for the email again. If you do not find the user, ask a platform admin.');
    expect(formMessage(errorWith('conflict', ErrorReason.INVITATION_ALREADY_EXISTS))).toBe('This email already has an invite here. To change the role, cancel the invite and invite again.');
    expect(formMessage(errorWith('disabled', ErrorReason.INVITATIONS_UNAVAILABLE))).toBe('Invites are turned off in the IAM settings.');
  });

  it('keeps_the_general_forbidden_text_for_a_plain_forbidden_error', () => {
    expect(formMessage(errorWith('forbidden', ErrorReason.FORBIDDEN))).toBe('You do not have permission to do this.');
  });

  // SMA-917: a page refresh follows each tool grant answer, so the sentence says the page is current.
  it('tells the user to make the change again after a tool policy version conflict', () => {
    expect(formMessage(errorWith('conflict', ErrorReason.TOOL_POLICY_VERSION_CONFLICT))).toBe(
      'Someone changed these tools after you opened the page. The page now shows the current tools. Make your change again.',
    );
    for (const reason of [
      ErrorReason.TOOL_GRANT_EXCEEDS_PARENT,
      ErrorReason.TOOL_GRANT_UNKNOWN_TOOL,
      ErrorReason.TOOL_GRANT_SUBJECT_INVALID,
      ErrorReason.TOOL_GRANT_SUBJECT_ARCHIVED,
      ErrorReason.TOOL_GRANT_SET_TOO_LARGE,
    ]) {
      expect(FORM_REASON_COPY[reason]).toBeDefined();
    }
    // IAM uses this reason for one grant with too many names, and for the grants of an organization together.
    expect(FORM_REASON_COPY[ErrorReason.TOOL_GRANT_SET_TOO_LARGE]).toBe(
      'This grant is too large, or all grants of this organization together are too large. Select fewer tools, or ask an operator to raise the limit.',
    );
  });
});
