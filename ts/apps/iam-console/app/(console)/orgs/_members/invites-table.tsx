// SPDX-License-Identifier: Apache-2.0
//
// The table of the "Invited" section (SMA-1133). The definition is at module scope, so it holds no state.
// The section gives the flags, the form action and the callbacks in `context`. It keeps the one
// ConfirmDialog of each action: a row button only calls a callback.
'use client';

import type { ReactElement } from 'react';
import { Badge, Button, SubmitButton } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';
import { inviteStatusText, linkButtonText, linkText, type InviteRow } from './invites';
import { roleLabel } from './roles';

export type InvitesContext = {
  readonly canRenew: boolean;
  readonly canCancel: boolean;
  /** True while one action of the section runs. All row buttons are then disabled. */
  readonly pending: boolean;
  /** The form action of the direct "Make link". */
  readonly linkAction: (form: FormData) => void;
  /** The submit of the direct "Make link". `submitter` is the button that gets the focus back. */
  readonly onDirectLink: (submitter: HTMLElement | null) => void;
  /** Opens the "Make new link" dialog. `opener` is the button that gets the focus back. */
  readonly onNewLink: (row: InviteRow, opener: HTMLElement) => void;
  /** Opens the cancel or remove dialog. `opener` is the button that gets the focus back. */
  readonly onCancelInvite: (row: InviteRow, opener: HTMLElement) => void;
};

function InviteActions({ row, context }: { readonly row: InviteRow; readonly context: InvitesContext }): ReactElement {
  const { canRenew, canCancel, pending, linkAction, onDirectLink, onNewLink, onCancelInvite } = context;
  return (
    <div className="flex flex-wrap gap-2">
      {canRenew ? (
        row.status === 'pending' && row.linkCreatedAt === null ? (
          // The first link needs no confirmation: nothing stops working.
          <form
            action={linkAction}
            onSubmit={(event) => {
              onDirectLink(event.nativeEvent.submitter);
            }}
          >
            <input type="hidden" name="invitationId" value={row.id} />
            <SubmitButton variant="secondary" aria-label={`${linkButtonText(row)} for ${row.email}`} disabled={pending}>
              {linkButtonText(row)}
            </SubmitButton>
          </form>
        ) : (
          <Button
            aria-label={`${linkButtonText(row)} for ${row.email}`}
            disabled={pending}
            onClick={(event) => {
              onNewLink(row, event.currentTarget);
            }}
          >
            {linkButtonText(row)}
          </Button>
        )
      ) : null}
      {canCancel ? (
        <Button
          aria-label={`${row.status === 'pending' ? 'Cancel invite' : 'Remove invite'} for ${row.email}`}
          disabled={pending}
          onClick={(event) => {
            onCancelInvite(row, event.currentTarget);
          }}
        >
          {row.status === 'pending' ? 'Cancel invite' : 'Remove'}
        </Button>
      ) : null}
    </div>
  );
}

// No column has `filter`: the "Search members" form above the table already filters the invites on the server.
export const invitesTable = defineDataTable<InviteRow, InvitesContext>({
  rowId: (row) => row.id,
  columns: (col) => [
    col.accessor('email', { header: 'Email', sort: true }),
    col.accessor('roleKey', {
      header: 'Role',
      sort: true,
      group: true,
      groupLabel: (key) => roleLabel(String(key)),
      cell: ({ row }) => <Badge>{roleLabel(row.original.roleKey)}</Badge>,
    }),
    // The value is the expiry time, so the sort is by date. '' means no date, and sorts last.
    col.accessor((row) => (row.expiresAt === '' ? null : row.expiresAt), {
      id: 'status',
      header: 'Status',
      sort: true,
      group: true,
      groupValue: (row) => row.status,
      groupLabel: (status) => (status === 'pending' ? 'Pending' : 'Expired'),
      cell: ({ row }) => <span>{inviteStatusText(row.original)}</span>,
    }),
    col.display({ id: 'link', header: 'Link', cell: ({ row }) => linkText(row.original) }),
    col.display({
      id: 'actions',
      header: 'Actions',
      headerHidden: true,
      cell: ({ row, context }) => <InviteActions row={row.original} context={context} />,
    }),
  ],
});
