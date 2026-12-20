// SPDX-License-Identifier: Apache-2.0
//
// lib/inbox-prn.ts over the kernel. The canonical form: `prn:pgs:agents::<org uuid>:inbox/<inbox uuid>`.
import { describe, expect, it } from 'vitest';
import { inboxPrn, parseInboxPrn } from '../../lib/inbox-prn';

const ORG = '0190a100-0000-7000-8000-00000000000a';
const INBOX = '0190a1e0-0000-7000-8000-0000000000b1';

describe('inboxPrn', () => {
  it('builds the canonical PRN, and reads it back', () => {
    expect(inboxPrn(ORG, INBOX)).toBe(`prn:pgs:agents::${ORG}:inbox/${INBOX}`);
    expect(parseInboxPrn(inboxPrn(ORG, INBOX))).toEqual({ orgId: ORG, inboxId: INBOX });
  });

  it('refuses an id that is not a UUID', () => {
    expect(() => inboxPrn('x', INBOX)).toThrow(TypeError);
    expect(() => inboxPrn(ORG, 'x')).toThrow(TypeError);
  });
});

describe('parseInboxPrn', () => {
  it.each([
    ['an empty text', ''],
    ['text that is not a PRN', 'nope'],
    ['an agent PRN', `prn:pgs:agents::${ORG}:agent/${INBOX}`],
    ['an IAM organization PRN', `prn:pgs:iam:::organization/${ORG}`],
    ['an inbox PRN with a region', `prn:pgs:agents:eu-1:${ORG}:inbox/${INBOX}`],
    ['an inbox PRN with no org', `prn:pgs:agents:::inbox/${INBOX}`],
    ['a PRN that is too long', `prn:pgs:agents::${ORG}:inbox/${INBOX}${'a'.repeat(600)}`],
  ])('gives null for %s', (_label, prn) => {
    expect(parseInboxPrn(prn)).toBeNull();
  });
});
