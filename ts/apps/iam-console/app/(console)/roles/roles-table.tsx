// SPDX-License-Identifier: Apache-2.0
'use client';

// The table of the system roles (SMA-1117). The list loads completely, so its headers sort and it
// has a filter.
import type { ReactElement } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import { SortableTableHead, Table, TableBody, TableCell, TableFilter, TableHeader, TableRow, useTableView, type SortValue } from '@paigasus/ui';
import { actionsText, type RoleView } from './model';

/** "All" is the highest number. An unreadable list is null, which sorts last. */
function actionsValue({ actions }: RoleView): SortValue {
  if (actions === null) return null;
  return actions.kind === 'all' ? Number.MAX_SAFE_INTEGER : actions.actions.length;
}

const COLUMNS = {
  role: (role: RoleView): SortValue => role.label,
  scope: (role: RoleView): SortValue => role.scope,
  actions: actionsValue,
  description: (role: RoleView): SortValue => role.description,
};

const filterText = (role: RoleView): string => `${role.label}\n${role.key}\n${role.description}`;

export function RolesTable({ roles }: { readonly roles: readonly RoleView[] }): ReactElement {
  const view = useTableView(roles, { columns: COLUMNS, filterText });
  return (
    <div className="flex flex-col gap-3">
      <TableFilter label="Filter roles" value={view.filter} onValueChange={view.setFilter} shown={view.rows.length} total={roles.length} />
      <Table>
        <TableHeader>
          <TableRow>
            <SortableTableHead label="Role" {...view.sortProps('role')} />
            <SortableTableHead label="Can be granted on" {...view.sortProps('scope')} />
            <SortableTableHead label="Actions" {...view.sortProps('actions')} />
            <SortableTableHead label="Description" {...view.sortProps('description')} />
          </TableRow>
        </TableHeader>
        <TableBody>
          {view.rows.map((role) => (
            <TableRow key={role.key}>
              <TableCell>
                <ZoneLink href={`/iam/roles/${encodeURIComponent(role.key)}`} prefetch={false} className="hover:underline">
                  {role.label}
                </ZoneLink>
              </TableCell>
              <TableCell>{role.scope}</TableCell>
              <TableCell>{actionsText(role.actions)}</TableCell>
              <TableCell>{role.description}</TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </div>
  );
}
