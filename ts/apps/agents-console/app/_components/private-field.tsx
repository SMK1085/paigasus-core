// SPDX-License-Identifier: Apache-2.0
//
// The value of a private field of an inbox: an event body, a last error, a run output or a run error.
//
// The text "Only the owner can see this" shows when the ACCESS of the answer says that the caller is an
// admin. It never shows because a value is empty: an owner with an empty field sees "None". The value
// is agent text, so it is a React text child, in a <pre> or a <span>, and never a link.
import type { ReactElement } from 'react';
import type { PrivateState } from '../../lib/operator-view';
import { ISOLATE, Untrusted } from './untrusted';

export const OWNER_ONLY_TEXT = 'Only the owner can see this';
export const NOT_AVAILABLE_TEXT = 'Not available';
export const NONE_TEXT = 'None';
export const BODY_CUT_NOTE = 'The agent host cut this body. The text below is only the first part.';

export function PrivateField({ state, value, block = false }: { readonly state: PrivateState; readonly value: string | null; readonly block?: boolean }): ReactElement {
  if (state === 'owner-only') return <span data-testid="private-hidden">{OWNER_ONLY_TEXT}</span>;
  if (state === 'unknown') return <span data-testid="private-unknown">{NOT_AVAILABLE_TEXT}</span>;
  if (value === null || value === '') return <span className="text-muted-foreground">{NONE_TEXT}</span>;
  if (block) {
    return (
      <pre style={ISOLATE} className="max-h-96 overflow-auto whitespace-pre-wrap break-words rounded border p-2 text-xs">
        {value}
      </pre>
    );
  }
  return (
    <span className="whitespace-pre-wrap break-words">
      <Untrusted>{value}</Untrusted>
    </span>
  );
}
