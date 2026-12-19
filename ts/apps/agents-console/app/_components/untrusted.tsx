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
