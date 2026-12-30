// SPDX-License-Identifier: Apache-2.0
//
// The name that the console shows for a person (SMA-1118). IAM stores a display name without a trim,
// so a name of only spaces would give a link and a heading with no visible text.
import { describe, expect, it } from 'vitest';
import { personName } from '../../lib/person-name';

const ID = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000f1';

describe('personName', () => {
  it.each([
    ['empty', ''],
    ['only spaces', '   '],
    ['only a tab', '\t'],
    ['only a no-break space', '\u00a0'],
  ])('uses the email for a display name that is %s', (_case, displayName) => {
    expect(personName({ displayName, email: 'ada@example.com' }, ID)).toBe('ada@example.com');
  });

  it('removes the outer spaces of a name', () => {
    expect(personName({ displayName: ' \tAda Lovelace\u00a0 ', email: 'ada@example.com' }, ID)).toBe('Ada Lovelace');
  });

  it('uses the id when there is no name and no email', () => {
    expect(personName({ displayName: '  ', email: '' }, ID)).toBe(ID);
  });
});
