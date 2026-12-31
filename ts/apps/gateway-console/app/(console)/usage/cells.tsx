// SPDX-License-Identifier: Apache-2.0
//
// The cells that the usage tables share (SMA-1149). No 'use client': a client table and a server
// component both render them.
import type { ReactElement } from 'react';
import { USAGE_COPY } from './copy';
import { visibleName } from './names';

/** A name of a tenant: isolated for bidi text, hidden characters visible, and it wraps. */
export function Name({ text, mark = null }: { readonly text: string; readonly mark?: string | null }): ReactElement {
  return (
    <>
      <bdi className="wrap-anywhere">{visibleName(text)}</bdi>
      {mark === null ? null : <span className="text-muted-foreground ml-2 text-xs">{mark}</span>}
    </>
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
