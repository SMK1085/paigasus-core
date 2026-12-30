// SPDX-License-Identifier: Apache-2.0
//
// A text from an agent or from an event: a name, a type, a source, a status, a report. The text is a
// React text child, so it is never HTML. `<bdi>` isolates it from the text around it, so a
// bidirectional control character inside it cannot reorder the label next to it.
import type { ReactElement, ReactNode } from 'react';

export function Untrusted({ children }: { readonly children: ReactNode }): ReactElement {
  return <bdi>{children}</bdi>;
}

/** The style of a block of untrusted text (a <pre>): its own bidirectional run. */
export const ISOLATE = { unicodeBidi: 'isolate' } as const;

const BIDI_CONTROLS = /[\u202A-\u202E\u2066-\u2069]/g;

/**
 * An untrusted text inside a plain string, for example a toast. It loses its bidi controls, and U+2068 and
 * U+2069 isolate it. In markup use `<Untrusted>`.
 */
export function isolated(text: string): string {
  return `\u2068${text.replace(BIDI_CONTROLS, '')}\u2069`;
}
