// SPDX-License-Identifier: Apache-2.0
//
// The error copy tables (spec § 6.5, § 9.2, D16; SMA-636 § 5.1). The form table covers the
// reasons the service-account forms can get.
import { describe, expect, it } from 'vitest';
import { ErrorReason, type PaigasusError, type Presentation } from '@paigasus/sdk/errors/types';
import { FORM_REASON_COPY, PRESENTATION_COPY, formMessage } from '../../app/_components/error-copy';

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
    // Iterates the literal list above, not Object.keys(PRESENTATION_COPY): a table replaced by
    // `{}` widened to `any` would still pass a key-driven assertion.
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

  it('says the service-account name conflict in its own words (SMA-636 § 5.2)', () => {
    expect(formMessage(errorWith('conflict', ErrorReason.SERVICE_ACCOUNT_NAME_CONFLICT))).toBe('A service account with this name already exists here.');
  });

  it('falls back to the presentation copy for a reason the table does not have, and never shows IAM’s message', () => {
    const message = formMessage(errorWith('degraded', null));
    expect(message).toBe(PRESENTATION_COPY.degraded.body);
    expect(message).not.toContain('IAM text');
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

  // SMA-1019 § 5.4: each model-* code of IAM. The list is literal: a key-driven test would pass on an empty table.
  it.each([
    'MODEL_NAME_INVALID',
    'MODEL_LIMIT_EXCEEDED',
    'MODEL_CREDENTIAL_LIMIT_EXCEEDED',
    'MODEL_DUPLICATE_NAME',
    'MODEL_CREDENTIAL_IN_USE',
    'MODEL_CREDENTIAL_NOT_FOUND',
    'MODEL_BASE_URL_INVALID',
    'MODEL_CREDENTIAL_SOURCE_UNSUPPORTED',
    'MODEL_SECRET_TOO_LARGE',
    'MODEL_GRANT_INVALID',
    'MODEL_GRANT_LIMIT_EXCEEDED',
    'MODEL_CREDENTIAL_SCOPE_MISMATCH',
    'MODEL_FIELD_INVALID',
    'MODEL_CREDENTIAL_CHANGED',
  ] as const)('has a form text for %s', (name) => {
    expect(FORM_REASON_COPY[ErrorReason[name]]).toBeDefined();
  });

  it('gives each rule of a model name, as validate_model_name of IAM has them', () => {
    const text = formMessage(errorWith('invalid-input', ErrorReason.MODEL_NAME_INVALID));
    expect(text).toContain('It must start with a letter or a digit');
    expect(text).toContain('it cannot be "scripted"');
  });

  it('says to remove /v1 from a base URL', () => {
    expect(formMessage(errorWith('invalid-input', ErrorReason.MODEL_BASE_URL_INVALID))).toBe('This address is not valid. Enter it without "/v1" at the end, without a query and without a user name.');
  });
});
