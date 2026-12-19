// SPDX-License-Identifier: Apache-2.0
//
// The inboxes of one agent as a table: the principal of each inbox and its creation time.
import type { ReactElement } from 'react';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import type { Inbox } from '@paigasus/sdk/agents';
import { timeOf } from '../../lib/time';

export function InboxTable({ inboxes }: { readonly inboxes: readonly Inbox[] }): ReactElement {
  return (
    <Table data-testid="inbox-table">
      <TableHeader>
        <TableRow>
          <TableHead>Principal</TableHead>
          <TableHead>Created</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {inboxes.map((inbox) => {
          const created = timeOf(inbox.createTime);
          return (
            <TableRow key={inbox.inboxPrn}>
              <TableCell className="break-all">{inbox.principalPrn}</TableCell>
              <TableCell>{created === null ? '' : <time dateTime={created.iso}>{created.text}</time>}</TableCell>
            </TableRow>
          );
        })}
      </TableBody>
    </Table>
  );
}
