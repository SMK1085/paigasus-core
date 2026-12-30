// SPDX-License-Identifier: Apache-2.0
//
// The runs of one inbox as a table. Each run view goes to the browser with all its fields: the views of
// lib/operator-view.ts hold no private value that the caller may not read. The definition of the table is in
// `run-table-definition.tsx`.
import type { ReactElement } from 'react';
import type { PagerProps } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import type { RunView } from '../../lib/operator-view';
import { runsTable } from './run-table-definition';

export function RunTable({ runs, pager = null }: { readonly runs: readonly RunView[]; readonly pager?: PagerProps | null }): ReactElement {
  return <DataTable table={runsTable} rows={runs} label="Runs of the inbox" mode={{ kind: 'server', pager }} empty={{ title: 'This inbox has no runs.', headingLevel: 3 }} data-testid="run-table" />;
}
