// SPDX-License-Identifier: Apache-2.0
//
// The pure parts of the policies pages (SMA-1119).
import { describe, expect, it } from 'vitest';
import type { PolicyDoc } from '../../app/(console)/_access/load';
import { kindLabel, markHidden, policyHref, splitPolicies, visibleId } from '../../app/(console)/policies/model';

/** Code points that the pages mark: controls, line separators, and code points that do not show. */
const HIDDEN = [
  0x0, 0x8, 0xb, 0xc, 0xe, 0x1f, 0x7f, 0x9f, 0xad, 0x34f, 0x61c, 0x115f, 0x1160, 0x17b4, 0x17b5, 0x180b, 0x180e, 0x180f, 0x200b, 0x200f, 0x2028, 0x2029, 0x202a, 0x202e, 0x2060, 0x2069, 0x206a, 0x206f,
  0x3164, 0xfe00, 0xfe0f, 0xfeff, 0xffa0, 0xfff0, 0xfff9, 0xfffb, 0x1bca0, 0x1d173, 0x1d17a, 0xe0000, 0xe0001, 0xe007f, 0xe0080, 0xe0100, 0xe01ef,
];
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
  });

  it('keeps the characters next to the tag block and other characters outside the BMP', () => {
    const text = String.fromCodePoint(0x1f600, 0xdffff, 0xe1000, 0x20000, 0x00ac, 0x00ae);
    expect(markHidden(text)).toEqual([{ text, mark: null }]);
  });

  it('keeps a tab, a line feed, a space and letters that are not ASCII', () => {
    const text = '  \t\n ä é 漢 \u00a0 \u2027 \u202f \u2800 \ufffc  ';
    expect(markHidden(text)).toEqual([{ text, mark: null }]);
  });

  it('gives each hidden character its own part', () => {
    expect(markHidden('\u202E\u202E').map((part) => part.mark)).toEqual(['U+202E', 'U+202E']);
  });
});

describe('markHidden of an id', () => {
  const marks = (id: string): string =>
    markHidden(id, { asId: true })
      .map((part) => part.mark ?? part.text)
      .join('');

  it('marks a tab, a line feed and a carriage return, also before a line feed', () => {
    expect(marks('a\tb\nc\r\nd')).toBe('aU+0009bU+000AcU+000DU+000Ad');
  });

  it('marks each leading and trailing space, and each space of an id of only spaces', () => {
    expect(marks('  a b  c ')).toBe('U+0020U+0020a b  cU+0020');
    expect(marks(' ')).toBe('U+0020');
    expect(marks('   ')).toBe('U+0020U+0020U+0020');
  });

  it.each([
    [0x2800, 'U+2800'],
    [0x1d159, 'U+1D159'],
    [0x16fe4, 'U+16FE4'],
  ])('marks the blank code point %d in an id, and not in a text', (point, code) => {
    const blank = String.fromCodePoint(point);
    expect(marks(`org_admin${blank}`)).toBe(`org_admin${code}`);
    expect(markHidden(`a${blank}`)).toEqual([{ text: `a${blank}`, mark: null }]);
  });

  it('marks each white space that is not the plain space', () => {
    expect(marks('a\u00a0b\u2003c\u3000d\u202fe')).toBe('aU+00A0bU+2003cU+3000dU+202Fe');
  });
});

describe('visibleId', () => {
  it('gives a text for each id, with each mark in brackets', () => {
    expect(visibleId('org_admin')).toBe('org_admin');
    expect(visibleId('org_admin\uFE00')).toBe('org_admin[U+FE00]');
    expect(visibleId('mallory\u034F')).toBe('mallory[U+034F]');
    expect(visibleId(`a${String.fromCodePoint(0xe0041)}`)).toBe('a[U+E0041]');
    expect(visibleId(' ')).toBe('[U+0020]');
    expect(visibleId('')).toBe('[empty id]');
  });

  it.each([
    ['a\u202Eb', 'aU+202Eb'],
    ['a\u202Eb', 'a[U+202E]b'],
    ['', '(empty id)'],
    ['', '[empty id]'],
    [' ', 'U+0020'],
    [' ', '[U+0020]'],
    ['[', '\\['],
  ])('gives the ids %j and %j different texts', (marked, typed) => {
    expect(visibleId(marked)).not.toBe(visibleId(typed));
  });

  it('puts a backslash before each typed bracket and backslash', () => {
    expect(visibleId('a[U+202E]b')).toBe('a\\[U+202E]b');
    expect(visibleId('a\\b')).toBe('a\\\\b');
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
