// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ReactElement } from 'react';
import { EmptyState } from '../components/empty-state';
import type { DataTableEmpty, DataTableMode } from './types';

export type NoRowsProps = {
  readonly mode: DataTableMode;
  readonly empty: DataTableEmpty | undefined;
};

/** The content in the place of the table when the text filter matches no row. */
export function NoMatch({ empty }: Pick<NoRowsProps, 'empty'>): ReactElement {
  return <EmptyState headingLevel={empty?.headingLevel ?? 3} title="Nothing matches this filter." />;
}

/** The content in the place of the table when `rows` is empty. */
export function NoRows({ mode, empty }: NoRowsProps): ReactElement | null {
  // A page with a previous page and no rows is after the end of the list. The list itself is not empty.
  if (mode.kind === 'server' && mode.pager !== null && mode.pager.previousHref !== null) {
    return <p className="text-muted-foreground text-sm">No more rows.</p>;
  }
  if (empty === undefined) return null;
  return <EmptyState headingLevel={3} {...empty} />;
}
