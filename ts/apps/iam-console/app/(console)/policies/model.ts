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
 * The code points that do not show, or that change the text direction: the control characters without
 * tab, line feed and carriage return, the soft hyphen, the bidi controls, the zero-width characters,
 * the line and paragraph separators, the byte order mark and the tag characters.
 */
const HIDDEN_RANGES: readonly (readonly [number, number])[] = [
  [0x0000, 0x0008],
  [0x000b, 0x000c],
  [0x000e, 0x001f],
  [0x007f, 0x009f],
  [0x00ad, 0x00ad],
  [0x061c, 0x061c],
  [0x200b, 0x200f],
  [0x2028, 0x202e],
  [0x2060, 0x2069],
  [0xfeff, 0xfeff],
  [0xe0000, 0xe007f],
];

const CR = 0x000d;

function isHidden(point: number, next: string | undefined): boolean {
  // A CR before an LF is a line end. A CR alone can hide the start of a line.
  if (point === CR) return next !== '\n';
  return HIDDEN_RANGES.some(([first, last]) => point >= first && point <= last);
}

/** Each hidden character is its own part, with a mark such as "U+202E". */
export function markHidden(text: string): readonly TextPart[] {
  const parts: TextPart[] = [];
  let start = 0;
  // `index` counts UTF-16 code units. A tag character has two.
  for (let index = 0; index < text.length; ) {
    const point = text.codePointAt(index) ?? 0;
    const end = index + (point > 0xffff ? 2 : 1);
    if (isHidden(point, text[end])) {
      if (index > start) parts.push({ text: text.slice(start, index), mark: null });
      parts.push({ text: text.slice(index, end), mark: `U+${point.toString(16).toUpperCase().padStart(4, '0')}` });
      start = end;
    }
    index = end;
  }
  if (start < text.length) parts.push({ text: text.slice(start), mark: null });
  return parts;
}

/** `markHidden` as one string, for a place that takes text only: a page title or a breadcrumb. */
export function visibleText(text: string): string {
  return markHidden(text)
    .map((part) => part.mark ?? part.text)
    .join('');
}
