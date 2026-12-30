// SPDX-License-Identifier: Apache-2.0
//
// The inboxes of one agent as a table: the principal of each inbox and its creation time. A row links to
// the page of its inbox when the host has operations. This server component builds one view row for each
// inbox. Only the view rows go to the browser. The definition of the table is in
// `inbox-table-definition.tsx`.
import type { ReactElement } from 'react';
import type { PagerProps } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import type { Inbox } from '@paigasus/sdk/agents';
import { parseInboxPrn } from '../../lib/inbox-prn';
import { inboxPath } from '../../lib/nav';
import { timeOf } from '../../lib/time';
import { inboxesTable, type InboxTableRow } from './inbox-table-definition';

type Openable = { readonly all: boolean; readonly prns: readonly string[] };

function rowOf(inbox: Inbox, linkOrgId: string | undefined, openable: Openable): InboxTableRow {
  const ref = linkOrgId === undefined ? null : parseInboxPrn(inbox.inboxPrn);
  return {
    inboxPrn: inbox.inboxPrn,
    principalPrn: inbox.principalPrn,
    href:
      linkOrgId === undefined || ref === null || ref.orgId.toLowerCase() !== linkOrgId || (!openable.all && !openable.prns.includes(inbox.inboxPrn))
        ? null
        : inboxPath(linkOrgId, ref.inboxId.toLowerCase()),
    created: timeOf(inbox.createTime),
  };
}

/**
 * `linkOrgId` is set when the host has `agents.operations`. `openable` says which inboxes the caller may open: all of them,
 * or the listed PRNs. The principal of a row links to the page of its inbox only when the inbox is in
 * `openable` and in that organization: a caller with ReadAgents may list an inbox that is not theirs.
 */
export function InboxTable({
  inboxes,
  linkOrgId,
  openable = { all: false, prns: [] },
  pager = null,
}: {
  readonly inboxes: readonly Inbox[];
  readonly linkOrgId?: string;
  readonly openable?: Openable;
  readonly pager?: PagerProps | null;
}): ReactElement {
  return (
    <DataTable
      table={inboxesTable}
      rows={inboxes.map((inbox) => rowOf(inbox, linkOrgId, openable))}
      label="Inboxes"
      mode={{ kind: 'server', pager }}
      empty={{ title: 'This agent has no inboxes.', headingLevel: 3 }}
      data-testid="inbox-table"
    />
  );
}
