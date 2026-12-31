// SPDX-License-Identifier: Apache-2.0
//
// The pure parts of the policies pages (SMA-1119). Client-safe: no `server-only`, and the import of the
// loader is a type only. A policy id, a text and a description come from other people.
import type { PolicyDoc } from '../_access/load';
import { isKnownRole } from '../roles/role-catalog';

/** The fields of one table row. Each field goes to the browser, so it holds no policy text. */
export type PolicyRow = { readonly id: string; readonly kind: string; readonly description: string; readonly known: boolean };

/** The one system policy that is not a role. */
const ARCHIVE_GUARD = 'forbid-archived-writes';

export function kindLabel(kind: string): string {
  if (kind === 'static') return 'Static';
  return kind === 'template' ? 'Template' : kind;
}

/** False for a system policy that this console does not know. A newer IAM can have one. */
export function isKnownPolicy(policy: Pick<PolicyDoc, 'id' | 'system'>): boolean {
  return !policy.system || isKnownRole(policy.id) || policy.id === ARCHIVE_GUARD;
}

function toRow(policy: PolicyDoc): PolicyRow {
  return { id: policy.id, kind: kindLabel(policy.kind), description: policy.description, known: isKnownPolicy(policy) };
}

/** Custom and system policies, each by id. `known` is true for a custom policy. */
export function splitPolicies(policies: readonly PolicyDoc[]): { readonly custom: readonly PolicyRow[]; readonly system: readonly PolicyRow[] } {
  const sorted = [...policies].sort((a, b) => a.id.localeCompare(b.id, 'en'));
  return {
    custom: sorted.filter((policy) => !policy.system).map(toRow),
    system: sorted.filter((policy) => policy.system).map(toRow),
  };
}

/** The id is in the query, because IAM puts no limit on its characters. */
export function policyHref(id: string): string {
  return `/iam/policies/detail?id=${encodeURIComponent(id)}`;
}

export type TextPart = { readonly text: string; readonly mark: string | null };

/**
 * A code point that does not show, or that changes the text direction: a control character, a line or
 * paragraph separator, an interlinear annotation character, and each Default_Ignorable_Code_Point of
 * Unicode (soft hyphen, bidi controls, zero-width characters, fillers, variation selectors, tag
 * characters and more). The property comes from the Unicode tables of the JavaScript engine.
 */
const HIDDEN = /[\p{Cc}\p{Default_Ignorable_Code_Point}\u2028\u2029\uFFF9-\uFFFB]/u;

const WHITE_SPACE = /\p{White_Space}/u;

/**
 * Code points that show as blank space, and that no property above has: the blank braille pattern, the
 * musical null notehead and the Khitan small script filler. Only an id marks them: a text can use
 * braille. This list does not cover letters that look alike.
 */
// An alternation, because one of the code points is a combining mark.
const BLANK_IN_ID = /\u2800|\u{1D159}|\u{16FE4}/u;

/** The index after the leading spaces, and the index of the first trailing space. */
function innerRange(text: string): readonly [number, number] {
  let start = 0;
  while (text[start] === ' ') start += 1;
  let end = text.length;
  while (end > start && text[end - 1] === ' ') end -= 1;
  return [start, end];
}

export type MarkOptions = {
  /**
   * The text is a policy id. Two ids must not look the same, so each white space is marked, except a
   * plain space between other characters. A text and a description keep their white space.
   */
  readonly asId?: boolean;
};

/** Each hidden character is its own part, with a mark such as "U+202E". */
export function markHidden(text: string, { asId = false }: MarkOptions = {}): readonly TextPart[] {
  const [innerStart, innerEnd] = innerRange(text);
  const isMarked = (character: string, index: number): boolean => {
    if (asId) {
      if (character === ' ') return index < innerStart || index >= innerEnd;
      return WHITE_SPACE.test(character) || HIDDEN.test(character) || BLANK_IN_ID.test(character);
    }
    if (character === '\t' || character === '\n') return false;
    // A CR before an LF is a line end. A CR alone can hide the start of a line.
    if (character === '\r') return text[index + 1] !== '\n';
    return HIDDEN.test(character);
  };

  const parts: TextPart[] = [];
  let start = 0;
  let index = 0;
  // The iterator of a string gives code points. `index` counts UTF-16 code units.
  for (const character of text) {
    const end = index + character.length;
    if (isMarked(character, index)) {
      if (index > start) parts.push({ text: text.slice(start, index), mark: null });
      parts.push({ text: character, mark: `U+${(character.codePointAt(0) ?? 0).toString(16).toUpperCase().padStart(4, '0')}` });
      start = end;
    }
    index = end;
  }
  if (start < text.length) parts.push({ text: text.slice(start), mark: null });
  return parts;
}

/** IAM accepts an empty policy id. A table link shows this text, as a mark, in its place. */
export const EMPTY_ID = '(empty id)';

/**
 * A policy id for a place that takes a string only: the page title and the breadcrumb. A string has no
 * style, so a mark is in brackets, and a `[` or a `\` that is in the id has a `\` before it. Thus each
 * `[` with no `\` starts a mark, and two different ids never give the same string.
 */
export function visibleId(id: string): string {
  if (id === '') return '[empty id]';
  return markHidden(id, { asId: true })
    .map((part) => (part.mark === null ? part.text.replace(/[\\[]/g, '\\$&') : `[${part.mark}]`))
    .join('');
}
