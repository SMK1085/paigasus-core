// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import type { Presentation } from '@paigasus/sdk/errors/types';
import { PRESENTATION_COPY } from '../../app/_components/error-copy';

const PRESENTATIONS: readonly Presentation[] = ['relogin', 'forbidden', 'not-found', 'degraded', 'rate-limited', 'quota-exhausted', 'invalid-input', 'conflict', 'disabled', 'generic'];

describe('the error copy', () => {
  it('has a title and a body for exactly the known presentations', () => {
    expect(Object.keys(PRESENTATION_COPY).sort()).toEqual([...PRESENTATIONS].sort());
    for (const { title, body } of Object.values(PRESENTATION_COPY)) {
      expect(title).not.toBe('');
      expect(body).not.toBe('');
    }
  });

  // An error of this zone comes from IAM or from the agent host.
  it('names no service', () => {
    expect(JSON.stringify(PRESENTATION_COPY)).not.toMatch(/\bIAM\b|gateway|agent host/i);
  });

  it('does not tell the user to try again when the usage limit is reached', () => {
    expect(PRESENTATION_COPY['quota-exhausted'].body).not.toMatch(/try again/i);
  });
});
