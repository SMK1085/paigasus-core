// SPDX-License-Identifier: Apache-2.0
//
// Text from another person (SMA-1119): text children only, left to right and isolated. A character
// that hides text is not in the document. Its code shows in its place. No directive: the table and
// the server page use it.
import type { ReactElement } from 'react';
import { markHidden } from './model';

export function MarkedText({ text }: { readonly text: string }): ReactElement {
  return (
    <bdi dir="ltr">
      {markHidden(text).map((part, index) =>
        part.mark === null ? (
          part.text
        ) : (
          // The parts of one string do not move, so the index is a stable key.
          // eslint-disable-next-line @eslint-react/no-array-index-key
          <mark key={index} className="rounded border px-1 font-mono text-xs">
            {part.mark}
          </mark>
        ),
      )}
    </bdi>
  );
}
