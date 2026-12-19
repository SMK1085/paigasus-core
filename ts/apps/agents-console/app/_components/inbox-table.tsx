// SPDX-License-Identifier: Apache-2.0
//
// The inboxes of one agent as a table: the principal of each inbox and its creation time. A row links to the page of its inbox when the host has operations.
import type { ReactElement } from 'react';
import { Link, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import type { Inbox } from '@paigasus/sdk/agents';
import { parseInboxPrn } from '../../lib/inbox-prn';
import { inboxPath } from '../../lib/nav';
import { timeOf } from '../../lib/time';

/** `linkOrgId`: set when the host has `agents.operations`. The principal of a row then links to the page of its inbox in that organization. */
export function InboxTable({ inboxes, linkOrgId }: { readonly inboxes: readonly Inbox[]; readonly linkOrgId?: string }): ReactElement {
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
          const ref = linkOrgId === undefined ? null : parseInboxPrn(inbox.inboxPrn);
          return (
            <TableRow key={inbox.inboxPrn}>
              <TableCell className="break-all">
                {linkOrgId === undefined || ref === null || ref.orgId.toLowerCase() !== linkOrgId ? (
                  inbox.principalPrn
                ) : (
                  <Link prefetch={false} href={inboxPath(linkOrgId, ref.inboxId.toLowerCase())}>
                    {inbox.principalPrn}
                  </Link>
                )}
              </TableCell>
              <TableCell>{created === null ? '' : <time dateTime={created.iso}>{created.text}</time>}</TableCell>
            </TableRow>
          );
        })}
      </TableBody>
    </Table>
  );
}
