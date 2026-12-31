// SPDX-License-Identifier: Apache-2.0
//
// The table of the people who hold model access (SMA-1138). One role grant is one row.
'use client';

import type { ReactElement } from 'react';
import { Button, useHydrated } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';
import { PEOPLE_COPY, type HolderRowView } from '../(console)/people-model-access/view';

export type PeopleHolderContext = {
  readonly canRevoke: boolean;
  /** True while a revoke runs. */
  readonly busy: boolean;
  readonly onRevoke: (row: HolderRowView, button: HTMLButtonElement) => void;
};

/** `null` when the member list is cut, so a sort puts the row last. */
const membershipValue = (row: HolderRowView): string | null => (row.member === null ? null : row.member ? 'Member' : PEOPLE_COPY.notMember);

/** A submit control renders only after hydration. */
function RevokeCell({ row, context }: { readonly row: HolderRowView; readonly context: PeopleHolderContext }): ReactElement | null {
  const hydrated = useHydrated();
  return context.canRevoke && hydrated ? (
    <Button disabled={context.busy} aria-label={`${PEOPLE_COPY.revoke} ${row.principalPrn}`} onClick={(event) => context.onRevoke(row, event.currentTarget)}>
      {PEOPLE_COPY.revoke}
    </Button>
  ) : null;
}

export const peopleHolderTable = defineDataTable<HolderRowView, PeopleHolderContext>({
  rowId: (row) => row.grantId,
  rowProps: (row) => ({ 'data-testid': 'people-holder-row', 'data-principal': row.principalPrn }),
  columns: (col) => [
    col.accessor('principalPrn', {
      id: 'person',
      header: PEOPLE_COPY.columnPerson,
      sort: true,
      filter: true,
      rowHeader: true,
      cellProps: () => ({ className: 'font-mono text-xs font-normal wrap-anywhere' }),
    }),
    col.accessor(membershipValue, {
      id: 'membership',
      header: 'Membership',
      sort: true,
      group: true,
      // The layer writes "None" for a `null` group value. That reads as a fact, so the group has its own text.
      groupValue: (row) => membershipValue(row) ?? 'Not known',
      cell: ({ row }) =>
        row.original.member === false ? (
          <span data-testid="people-not-member" className="border-input text-muted-foreground rounded-pgs border px-2 py-0.5 text-xs font-medium">
            {PEOPLE_COPY.notMember}
          </span>
        ) : null,
    }),
    col.display({ id: 'revoke', header: PEOPLE_COPY.revoke, headerHidden: true, cell: ({ row, context }) => <RevokeCell row={row.original} context={context} /> }),
  ],
});
