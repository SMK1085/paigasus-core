// SPDX-License-Identifier: Apache-2.0
//
// The dead-letter list (SMA-629 spec § 6.3). NO directive: the page, a server component, renders it
// inside DeadLettersFrame, and tests/unit/dead-letters-frame.test.tsx renders the same code in jsdom.
// It keeps IAM's order (id descending). The columns and the detail area of a record are in
// dead-letter-table-definition.tsx.
import type { ReactElement } from 'react';
import type { PagerProps } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import { deadLetterTable } from './dead-letter-table-definition';
import type { DeadLetterRow } from './load';

/**
 * `canReplay` (SMA-661 D4) reaches every row's controls; it defaults to true. The caption names the
 * NULL `parked_at` blind spot (SMA-661 § 4.6): with a time bound set, IAM never lists such a row.
 */
export function DeadLetterTable({ rows, canReplay = true, pager }: { readonly rows: readonly DeadLetterRow[]; readonly canReplay?: boolean; readonly pager: PagerProps | null }): ReactElement {
  return (
    <DataTable
      table={deadLetterTable}
      rows={rows}
      context={{ canReplay }}
      label="Parked events"
      caption="Newest events first. With a parked-time filter set, an event with no parked time is not listed."
      mode={{ kind: 'server', pager }}
      empty={{ title: 'No dead letters' }}
    />
  );
}
