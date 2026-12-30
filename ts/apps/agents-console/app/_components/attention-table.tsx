// SPDX-License-Identifier: Apache-2.0
//
// The inboxes of one organization that need attention: each has a dead event or an open approval.
// The counts link to the tab that shows them. This server component builds one view row for each inbox.
// Only the view rows go to the browser. The definition of the table is in `attention-table-definition.tsx`.
import type { ReactElement } from 'react';
import type { PagerProps } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import { inboxPath } from '../../lib/nav';
import type { AttentionRow } from '../../lib/operator-view';
import { attentionTable, type AttentionTableRow } from './attention-table-definition';

function rowOf(orgId: string, row: AttentionRow, labels: ReadonlyMap<string, string>): AttentionTableRow {
  const href = inboxPath(orgId, row.inboxId);
  return {
    inboxId: row.inboxId,
    agentName: row.agentName,
    agentArchived: row.agentArchived,
    principalLabel: labels.get(row.principalPrn) ?? row.principalPrn,
    access: row.access,
    deadEvents: row.deadEvents,
    openApprovals: row.openApprovals,
    href,
    deadEventsHref: `${href}?tab=events&status=dead`,
    openApprovalsHref: `${href}?tab=approvals`,
  };
}

export function AttentionTable({
  orgId,
  rows,
  labels,
  label,
  emptyTitle,
  pager = null,
}: {
  readonly orgId: string;
  readonly rows: readonly AttentionRow[];
  readonly labels: ReadonlyMap<string, string>;
  /** The accessible name of the table. */
  readonly label: string;
  readonly emptyTitle: string;
  readonly pager?: PagerProps | null;
}): ReactElement {
  return (
    <DataTable
      table={attentionTable}
      rows={rows.map((row) => rowOf(orgId, row, labels))}
      label={label}
      mode={{ kind: 'server', pager }}
      empty={{ title: emptyTitle, headingLevel: 3 }}
      data-testid="attention-table"
    />
  );
}
