// SPDX-License-Identifier: Apache-2.0
//
// The pure parts of the policies pages (SMA-1119).
import { describe, expect, it } from 'vitest';
import type { PolicyDoc } from '../../app/(console)/_access/load';
import { kindLabel, markHidden, policyHref, splitPolicies, visibleText } from '../../app/(console)/policies/model';

/** Each character that the pages mark: the two ends of each range, as a code point. */
const HIDDEN = [0x0, 0x8, 0xb, 0xc, 0xe, 0x1f, 0x7f, 0x9f, 0x61c, 0x200b, 0x200f, 0x2028, 0x202e, 0x2060, 0x2069, 0xfeff, 0xad, 0xe0000, 0xe0001, 0xe007f];
const codeOf = (point: number): string => `U+${point.toString(16).toUpperCase().padStart(4, '0')}`;

describe('markHidden', () => {
  it('marks characters that hide text, and keeps the others', () => {
    expect(markHidden('a\u202Eb')).toEqual([
      { text: 'a', mark: null },
      { text: '\u202E', mark: 'U+202E' },
      { text: 'b', mark: null },
    ]);
    expect(markHidden('permit(\r\n\tprincipal);')).toEqual([{ text: 'permit(\r\n\tprincipal);', mark: null }]);
    expect(markHidden('a\rb').map((part) => part.mark)).toEqual([null, 'U+000D', null]);
    expect(markHidden('a\r').map((part) => part.mark)).toEqual([null, 'U+000D']);
    expect(markHidden('\uFEFF').map((part) => part.mark)).toEqual(['U+FEFF']);
    expect(markHidden('')).toEqual([]);
  });

  it.each(HIDDEN)('marks the code point %d', (point) => {
    expect(markHidden(String.fromCodePoint(point)).map((part) => part.mark)).toEqual([codeOf(point)]);
  });

  it('marks a tag character as one part, although it is two code units', () => {
    const tag = String.fromCodePoint(0xe0041);
    expect(markHidden(`a${tag}${tag}b`)).toEqual([
      { text: 'a', mark: null },
      { text: tag, mark: 'U+E0041' },
      { text: tag, mark: 'U+E0041' },
      { text: 'b', mark: null },
    ]);
    expect(visibleText(`a${tag}`)).toBe('aU+E0041');
    expect(visibleText('a\u00ADb')).toBe('aU+00ADb');
  });

  it('keeps the characters next to the tag block and other characters outside the BMP', () => {
    const text = String.fromCodePoint(0x1f600, 0xdffff, 0xe0080, 0x20000, 0x00ac, 0x00ae);
    expect(markHidden(text)).toEqual([{ text, mark: null }]);
  });

  it('keeps a tab, a line feed, a space and letters that are not ASCII', () => {
    const text = ' \t\n ä é 漢 \u00a0 \u2027 \u202f \u206a';
    expect(markHidden(text)).toEqual([{ text, mark: null }]);
  });

  it('gives each hidden character its own part', () => {
    expect(markHidden('\u202E\u202E').map((part) => part.mark)).toEqual(['U+202E', 'U+202E']);
  });
});

describe('visibleText', () => {
  it('puts the code in the place of each hidden character', () => {
    expect(visibleText('a\u202Eb')).toBe('aU+202Eb');
    expect(visibleText('disable-writes')).toBe('disable-writes');
  });
});

describe('policyHref', () => {
  it('makes a link that keeps each id', () => {
    for (const id of ['a/b', 'a?b=c&d', '100%', 'ä b', '#x', 'a+b', '%2F']) {
      const url = new URL(policyHref(id), 'https://console.example');
      expect(url.pathname).toBe('/iam/policies/detail');
      expect(url.searchParams.getAll('id')).toEqual([id]);
    }
  });
});

describe('kindLabel', () => {
  it('names the two kinds, and keeps another kind as it is', () => {
    expect(['static', 'template', 'other', 'toString'].map(kindLabel)).toEqual(['Static', 'Template', 'other', 'toString']);
  });
});

describe('splitPolicies', () => {
  const doc = (id: string, system: boolean): PolicyDoc => ({ id, kind: 'static', source: 'x', description: '', system });

  it('splits, sorts and marks an unknown system policy', () => {
    const { custom, system } = splitPolicies([doc('z', false), doc('org_admin', true), doc('a', false), doc('forbid-archived-writes', true), doc('gone', true)]);
    expect(custom.map((row) => [row.id, row.known])).toEqual([
      ['a', true],
      ['z', true],
    ]);
    expect(system.map((row) => [row.id, row.known])).toEqual([
      ['forbid-archived-writes', true],
      ['gone', false],
      ['org_admin', true],
    ]);
  });

  it('gives a row with no policy text', () => {
    const { custom } = splitPolicies([{ id: 'a', kind: 'static', source: 'forbid(principal, action, resource);', description: 'About a', system: false }]);
    expect(custom).toEqual([{ id: 'a', kind: 'Static', description: 'About a', known: true }]);
  });
});
