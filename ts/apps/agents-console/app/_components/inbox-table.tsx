// SPDX-License-Identifier: Apache-2.0
//
// The inboxes of one agent as a table: the principal of each inbox and its creation time. A row links to the page of its inbox when the host has operations.
import type { ReactElement } from 'react';
import { Link, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import type { Inbox } from '@paigasus/sdk/agents';
import { parseInboxPrn } from '../../lib/inbox-prn';
import { inboxPath } from '../../lib/nav';
import { timeOf } from '../../lib/time';

/**
 * `linkOrgId` is set when the host has `agents.operations`. `openable` says which inboxes the caller may open: all of them,
 * or the listed PRNs. The principal of a row links to the page of its inbox only when the inbox is in
 * `openable` and in that organization: a caller with ReadAgents may list an inbox that is not theirs.
 */
export function InboxTable({
  inboxes,
  linkOrgId,
  openable = { all: false, prns: [] },
}: {
  readonly inboxes: readonly Inbox[];
  readonly linkOrgId?: string;
  readonly openable?: { readonly all: boolean; readonly prns: readonly string[] };
}): ReactElement {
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
                {linkOrgId === undefined || ref === null || ref.orgId.toLowerCase() !== linkOrgId || (!openable.all && !openable.prns.includes(inbox.inboxPrn)) ? (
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
