// SPDX-License-Identifier: Apache-2.0
//
// lib/text.ts: the cut of a long run text. The border is exact, and a surrogate pair is never split.
import { describe, expect, it } from 'vitest';
import { RUN_TEXT_LIST_MAX, cutText } from '../../lib/text';

describe('cutText', () => {
  it('has the limit 20 000', () => {
    expect(RUN_TEXT_LIST_MAX).toBe(20_000);
  });

  it('keeps a text of exactly the limit, and cuts a text of one more', () => {
    expect(cutText('a'.repeat(10), 10)).toEqual({ text: 'a'.repeat(10), cut: false });
    expect(cutText('a'.repeat(11), 10)).toEqual({ text: 'a'.repeat(10), cut: true });
  });

  it('moves the cut back when it would split a surrogate pair', () => {
    const text = `${'a'.repeat(9)}\u{1F600}b`;
    expect(cutText(text, 10)).toEqual({ text: 'a'.repeat(9), cut: true });
  });

  it('keeps a pair that ends at the border', () => {
    const text = `${'a'.repeat(8)}\u{1F600}b`;
    expect(cutText(text, 10)).toEqual({ text: `${'a'.repeat(8)}\u{1F600}`, cut: true });
  });

  it('keeps a lone high surrogate that is not at the border', () => {
    expect(cutText('\ud800bcdef', 3)).toEqual({ text: '\ud800bc', cut: true });
  });

  it('gives an empty text for a limit of 1 that meets a pair', () => {
    expect(cutText('\u{1F600}', 1)).toEqual({ text: '', cut: true });
  });
});
