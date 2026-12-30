// SPDX-License-Identifier: Apache-2.0
//
// The table of the members of a node (SMA-931 spec § 7.2). The definition is at module scope, so it holds
// no state. The view gives the node, the role flag and the Server Action in `context`.
'use client';

import { ZoneLink } from '@paigasus/app-shell';
import { Badge } from '@paigasus/ui';
import { defineDataTable } from '@paigasus/ui/data-table';
import type { FormAction } from '@paigasus/console-core';
import type { MemberRowView } from './load';
import { MemberRowActions } from './member-row-actions';
import { RoleBadges } from './role-badges';
import type { NodeLevel } from './roles';

export type MemberTableRow = {
  readonly principalPrn: string;
  readonly name: string;
  /** `null`: the name has no link to a user page. */
  readonly href: string | null;
  /** `null` for an active user and for a row that is not a found user. */
  readonly statusLabel: string | null;
  readonly email: string;
  readonly roleKeys: readonly string[];
  /** The full row for the row menu. `null`: the row has no action, so its grants and its membership id do not go to the browser. */
  readonly menu: MemberRowView | null;
};

export type MembersContext = {
  readonly node: { readonly prn: string; readonly name: string; readonly level: NodeLevel };
  readonly rolesKnown: boolean;
  readonly editRoles: FormAction;
};

export const membersTable = defineDataTable<MemberTableRow, MembersContext>({
  rowId: (row) => row.principalPrn,
  columnVisible: (id, { rolesKnown }) => id !== 'role' || rolesKnown,
  columns: (col) => [
    col.accessor('name', {
      header: 'Name',
      cell: ({ row }) => {
        const { name, href, statusLabel } = row.original;
        return (
          <span className="flex items-center gap-2">
            {href === null ? (
              <span>{name}</span>
            ) : (
              <ZoneLink href={href} prefetch={false} className="hover:underline">
                {name}
              </ZoneLink>
            )}
            {statusLabel === null ? null : <Badge tone="muted">{statusLabel}</Badge>}
          </span>
        );
      },
    }),
    col.accessor('email', { header: 'Email' }),
    col.display({ id: 'role', header: 'Role', cell: ({ row, context }) => <RoleBadges roleKeys={row.original.roleKeys} level={context.node.level} /> }),
    col.display({
      id: 'actions',
      header: 'Actions',
      headerHidden: true,
      // `menu` goes on with no copy: EditRolesDialog compares these objects to see that a refreshed page arrived.
      cell: ({ row, context }) => (row.original.menu === null ? null : <MemberRowActions row={row.original.menu} node={context.node} editRoles={context.editRoles} />),
    }),
  ],
});
