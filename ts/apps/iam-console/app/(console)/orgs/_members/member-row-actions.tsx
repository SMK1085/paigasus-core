// SPDX-License-Identifier: Apache-2.0
'use client';

import { useRef, useState, type ReactElement } from 'react';
import { Button, Dialog, DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '@paigasus/ui';
import type { FormAction } from '@paigasus/console-core';
import { EditRolesDialog } from './edit-roles-dialog';
import type { MemberRowView } from './load';
import { useRemoveMember } from './remove-member';
import { useRoleSaves } from './role-save-failures';
import { MEMBERS_COPY, displayName, type NodeLevel } from './roles';

type Node = { readonly prn: string; readonly name: string; readonly level: NodeLevel };

/**
 * The row menu (SMA-931 spec § 7.5-7.6, SMA-1001 spec Part 2). The edit dialog is a sibling of the menu, not inside its content,
 * so closing the menu does not unmount it. The remove dialog is above the table (remove-member.tsx). The `rowId` of the
 * definition in members-table.tsx gives the row its key, so this component keeps its state across a refresh.
 */
export function MemberRowActions({ row, node, editRoles }: { readonly row: MemberRowView; readonly node: Node; readonly editRoles: FormAction }): ReactElement {
  const [open, setOpen] = useState<'edit-roles' | null>(null);
  const askRemove = useRemoveMember();
  const [opening, setOpening] = useState<object>(() => ({}));
  const saves = useRoleSaves();
  const name = displayName(row);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const close = (): void => setOpen(null);
  // A menu item opens each dialog, and that item is gone at the close, so the focus would go to the body. It
  // goes to the button of the row. A row that is gone has no button.
  const focusTrigger = (event: Event): void => {
    event.preventDefault();
    triggerRef.current?.focus();
  };
  // The user or a success closes the dialog. A refresh that unmounts it does not come here.
  const closeEditRoles = (): void => {
    saves?.dismiss(opening);
    close();
  };
  const openEditRoles = (): void => {
    setOpening({});
    setOpen('edit-roles');
  };
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button ref={triggerRef} aria-label={`Actions for ${name}`}>
            <span aria-hidden="true">...</span>
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          {row.actions.editRoles ? <DropdownMenuItem onSelect={openEditRoles}>Edit roles</DropdownMenuItem> : null}
          {row.actions.remove ? (
            <DropdownMenuItem disabled={row.actions.removeBlocked} onSelect={() => askRemove(row, triggerRef.current)} className="flex-col items-start">
              <span>Remove</span>
              {row.actions.removeBlocked ? <span className="text-muted-foreground text-xs">{MEMBERS_COPY.lastAdmin(node.level)}</span> : null}
            </DropdownMenuItem>
          ) : null}
        </DropdownMenuContent>
      </DropdownMenu>
      <Dialog open={open === 'edit-roles'} onOpenChange={(next) => (next ? setOpen('edit-roles') : closeEditRoles())}>
        {/* Rendered only while open: Radix Root keeps its children mounted, and each open must start fresh. */}
        {open === 'edit-roles' ? <EditRolesDialog opening={opening} row={row} node={node} action={editRoles} onClose={closeEditRoles} onCloseAutoFocus={focusTrigger} /> : null}
      </Dialog>
    </>
  );
}
