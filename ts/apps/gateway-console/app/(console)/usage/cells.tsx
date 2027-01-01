// SPDX-License-Identifier: Apache-2.0
//
// The cells that the usage tables share (SMA-1149). No 'use client': a client table and a server
// component both render them.
import type { ReactElement } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import { TruncatedText } from '@paigasus/ui';
import type { CellAttributes } from '@paigasus/ui/data-table';
import { USAGE_COPY } from './copy';
import { visibleName } from './names';

/** The name column takes a part of the free width, and a long name does not make the table wider. */
export const nameCell = (): CellAttributes => ({ className: 'max-w-0 w-2/5 min-w-14 sm:min-w-32' });

/**
 * A name of a tenant: isolated for bidi text, hidden characters visible, and cut to one line with the
 * whole text in the title. With `href`, the name is a link to the requests of its row. No prefetch: a
 * view of the list costs two calls.
 */
export function Name({ text, mark = null, href }: { readonly text: string; readonly mark?: string | null; readonly href?: string | undefined }): ReactElement {
  const name = <TruncatedText text={visibleName(text)} className="block max-w-full" />;
  return (
    <span className="flex items-baseline gap-2">
      {href === undefined ? (
        <span className="min-w-0">{name}</span>
      ) : (
        <ZoneLink href={href} prefetch={false} className="min-w-0 underline">
          {name}
        </ZoneLink>
      )}
      {mark === null ? null : <span className="text-muted-foreground text-xs">{mark}</span>}
    </span>
  );
}

/** The mark of a value that has estimated requests in it. */
export function Estimated(): ReactElement {
  return (
    <span className="text-muted-foreground ml-1 text-xs" title={USAGE_COPY.estimate}>
      est.
    </span>
  );
}
