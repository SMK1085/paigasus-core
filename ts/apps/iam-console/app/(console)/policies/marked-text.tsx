// SPDX-License-Identifier: Apache-2.0
//
// Text from another person (SMA-1119): text children only, left to right and isolated. A character
// that hides text is not in the document. Its code shows in its place. An id keeps its spaces, and an
// empty id has a mark, so a link with an id always has a name. No directive: the table and the server
// page use it.
import type { ReactElement } from 'react';
import { EMPTY_ID, markHidden } from './model';

const MARK_CLASS = 'rounded border px-1 font-mono text-xs';

export function MarkedText({ text, asId = false }: { readonly text: string; readonly asId?: boolean }): ReactElement {
  if (asId && text === '') return <mark className={MARK_CLASS}>{EMPTY_ID}</mark>;
  return (
    <bdi dir="ltr" {...(asId ? { className: 'whitespace-pre-wrap' } : {})}>
      {markHidden(text, { asId }).map((part, index) =>
        part.mark === null ? (
          part.text
        ) : (
          // The parts of one string do not move, so the index is a stable key.
          // eslint-disable-next-line @eslint-react/no-array-index-key
          <mark key={index} className={MARK_CLASS}>
            {part.mark}
          </mark>
        ),
      )}
    </bdi>
  );
}
