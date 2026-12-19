// SPDX-License-Identifier: Apache-2.0
//
// The inboxes of one organization that need attention: each has a dead event or an open approval.
// The counts link to the tab that shows them. The text of an agent (its name) is a React text child.
import type { ReactElement } from 'react';
import { Badge, Link, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import { inboxPath } from '../../lib/nav';
import type { AttentionRow } from '../../lib/operator-view';
import { Untrusted } from './untrusted';

export function AttentionTable({
  orgId,
  rows,
  labels,
  caption = 'Inboxes that need attention',
}: {
  readonly orgId: string;
  readonly rows: readonly AttentionRow[];
  readonly labels: ReadonlyMap<string, string>;
  readonly caption?: string;
}): ReactElement {
  return (
    <Table data-testid="attention-table">
      <caption className="sr-only">{caption}</caption>
      <TableHeader>
        <TableRow>
          <TableHead>Agent</TableHead>
          <TableHead>Principal</TableHead>
          <TableHead>Your access</TableHead>
          <TableHead>Dead events</TableHead>
          <TableHead>Open approvals</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {rows.map((row) => {
          const path = inboxPath(orgId, row.inboxId);
          return (
            <TableRow key={row.inboxId}>
              <TableCell className="min-w-40 wrap-anywhere">
                {/* No prefetch: a prefetch of each row calls the agent host once for each inbox. */}
                <Link prefetch={false} href={path}>
                  <Untrusted>{row.agentName}</Untrusted>
                </Link>
                {row.agentArchived ? (
                  <>
                    {' '}
                    <Badge tone="muted">Archived</Badge>
                  </>
                ) : null}
              </TableCell>
              <TableCell className="break-all">{labels.get(row.principalPrn) ?? row.principalPrn}</TableCell>
              <TableCell>{row.access}</TableCell>
              <TableCell>
                <Link prefetch={false} href={`${path}?tab=events&status=dead`}>
                  {row.deadEvents}
                </Link>
              </TableCell>
              <TableCell>
                <Link prefetch={false} href={`${path}?tab=approvals`}>
                  {row.openApprovals}
                </Link>
              </TableCell>
            </TableRow>
          );
        })}
      </TableBody>
    </Table>
  );
}
