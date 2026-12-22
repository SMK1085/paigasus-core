// SPDX-License-Identifier: Apache-2.0
'use client';

import { useActionState, useRef, useState, type ReactElement } from 'react';
import {
  Badge,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  SECONDARY_BUTTON_CLASS,
} from '@paigasus/ui';
import type { ActionState, FormAction } from '@paigasus/console-core';
import { FormError } from '../../../_components/form-error';
import { EditRolesDialog } from './edit-roles-dialog';
import type { MemberRowView } from './load';
import { useRoleSaves } from './role-save-failures';
import { MEMBERS_COPY, consoleRuleMessage, displayName, roleLabel, type NodeLevel } from './roles';
import { useCloseOnSuccess } from './use-close-on-success';

type Node = { readonly prn: string; readonly name: string; readonly level: NodeLevel };

const DESTRUCTIVE_BUTTON_CLASS = 'bg-destructive text-destructive-foreground inline-flex h-9 items-center justify-center px-4 text-sm font-medium rounded-pgs disabled:opacity-50';

function errorMessageOf(state: ActionState): string | undefined {
  if (state?.ok !== false) return undefined;
  return consoleRuleMessage(state.error);
}

type RemoveDialogProps = { row: MemberRowView; node: Node; action: FormAction; onClose: () => void; onCloseAutoFocus: (event: Event) => void };

function RemoveDialog({ row, node, action, onClose, onCloseAutoFocus }: RemoveDialogProps): ReactElement {
  const [state, formAction, pending] = useActionState(action, null);
  useCloseOnSuccess(state, onClose);
  const name = displayName(row);
  return (
    <DialogContent onCloseAutoFocus={onCloseAutoFocus}>
      <DialogHeader>
        <DialogTitle>Remove member</DialogTitle>
        <DialogDescription>{MEMBERS_COPY.removeConfirm(name, node.name, node.level)}</DialogDescription>
      </DialogHeader>
      <form action={formAction} aria-label="Remove member" className="flex flex-col gap-3">
        <input type="hidden" name="principalPrn" value={row.principalPrn} />
        <input type="hidden" name="nodePrn" value={node.prn} />
        <input type="hidden" name="membershipId" value={row.membershipId ?? ''} />
        {row.grants.length > 0 ? (
          <ul className="flex flex-wrap gap-1" aria-label="Roles that this removes">
            {row.grants.map((grant) => (
              <li key={grant.id}>
                <Badge>{roleLabel(grant.roleKey)}</Badge>
              </li>
            ))}
          </ul>
        ) : null}
        {row.actions.ownRow ? <p className="text-sm">{MEMBERS_COPY.ownRow(node.level)}</p> : null}
        <div className="flex justify-end gap-2">
          <button type="button" onClick={onClose} className={SECONDARY_BUTTON_CLASS}>
            Cancel
          </button>
          <button type="submit" disabled={pending} className={DESTRUCTIVE_BUTTON_CLASS}>
            Remove
          </button>
        </div>
        <FormError error={state?.ok === false ? state.error : null} message={errorMessageOf(state)} />
      </form>
    </DialogContent>
  );
}

/**
 * The row menu (SMA-931 spec § 7.5-7.6, SMA-1001 spec Part 2). The two dialogs are siblings of the menu, not inside its content,
 * so closing the menu does not unmount the open dialog. The table keys this component by `principalPrn`.
 */
export function MemberRowActions({ row, node, editRoles, remove }: { readonly row: MemberRowView; readonly node: Node; readonly editRoles: FormAction; readonly remove: FormAction }): ReactElement {
  const [open, setOpen] = useState<'edit-roles' | 'remove' | null>(null);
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
        <DropdownMenuTrigger ref={triggerRef} aria-label={`Actions for ${name}`} className={SECONDARY_BUTTON_CLASS}>
          <span aria-hidden="true">...</span>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          {row.actions.editRoles ? <DropdownMenuItem onSelect={openEditRoles}>Edit roles</DropdownMenuItem> : null}
          {row.actions.remove ? (
            <DropdownMenuItem disabled={row.actions.removeBlocked} onSelect={() => setOpen('remove')} className="flex-col items-start">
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
      <Dialog open={open === 'remove'} onOpenChange={(next) => (next ? setOpen('remove') : close())}>
        {open === 'remove' ? (
          <RemoveDialog row={row} node={node} action={saves === null ? remove : saves.forgetOnSuccess(row.principalPrn, remove)} onClose={close} onCloseAutoFocus={focusTrigger} />
        ) : null}
      </Dialog>
    </>
  );
}
