// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ReactElement } from 'react';

export type PaginationProps = {
  /** The name of the navigation: a text, or the id of the element that has it. */
  readonly name: { readonly 'aria-label': string } | { readonly 'aria-labelledby': string };
  /** The index of the page that shows. The first page is 0. */
  readonly pageIndex: number;
  readonly pageCount: number;
  readonly onPageChange: (pageIndex: number) => void;
};

/**
 * The page controls in the browser, with the look of `Pager`. At the first and at the last page, one
 * button does nothing. It gets `aria-disabled` and not `disabled`, so it keeps the focus.
 */
export function Pagination({ name, pageIndex, pageCount, onPageChange }: PaginationProps): ReactElement {
  const button = (text: string, target: number): ReactElement => {
    const exists = target >= 0 && target < pageCount;
    return (
      <button
        type="button"
        aria-disabled={exists ? undefined : true}
        className={exists ? 'hover:underline' : 'text-muted-foreground cursor-default'}
        onClick={() => {
          if (exists) onPageChange(target);
        }}
      >
        {text}
      </button>
    );
  };
  return (
    <nav {...name} className="flex gap-4 text-sm">
      {button('Previous', pageIndex - 1)}
      {button('Next', pageIndex + 1)}
      <p aria-live="polite" className="text-muted-foreground">
        {`Page ${String(pageIndex + 1)} of ${String(pageCount)}`}
      </p>
    </nav>
  );
}
