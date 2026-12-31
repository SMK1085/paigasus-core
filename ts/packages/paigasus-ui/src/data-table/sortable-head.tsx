// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ComponentPropsWithoutRef, ReactElement } from 'react';
import { TableHead } from '../components/table';

export type SortDirection = 'ascending' | 'descending';

export type SortableTableHeadProps = Omit<ComponentPropsWithoutRef<'th'>, 'children' | 'aria-sort'> & {
  readonly label: string;
  /** null when another column sorts the table. */
  readonly direction: SortDirection | null;
  readonly onSort: () => void;
};

const ARROW = { ascending: '↑', descending: '↓' } as const;

/**
 * A column header that sorts its table. The button name is the label only: the arrow is hidden from
 * assistive technology, and `aria-sort` on the header tells the direction.
 */
export function SortableTableHead({ label, direction, onSort, ...props }: SortableTableHeadProps): ReactElement {
  return (
    <TableHead {...props} aria-sort={direction ?? undefined}>
      <button
        type="button"
        onClick={onSort}
        className="hover:text-foreground focus-visible:ring-ring rounded-pgs inline-flex items-center gap-1 font-medium focus-visible:ring-1 focus-visible:outline-hidden"
      >
        {label}
        {direction === null ? null : <span aria-hidden="true">{ARROW[direction]}</span>}
      </button>
    </TableHead>
  );
}
