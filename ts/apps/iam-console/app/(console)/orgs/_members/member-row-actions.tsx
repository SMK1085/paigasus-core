// SPDX-License-Identifier: Apache-2.0
'use client';

import { useActionState, useEffect, useId, useLayoutEffect, useRef, useState, type ReactElement } from 'react';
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
  Field,
  PRIMARY_BUTTON_CLASS,
  SECONDARY_BUTTON_CLASS,
} from '@paigasus/ui';
import type { ActionState, FormAction } from '@paigasus/console-core';
import { FormError } from '../../../_components/form-error';
import type { MemberRowView } from './load';
import { LEVEL_ROLE_KEYS, MEMBERS_COPY, consoleRuleMessage, displayName, roleLabel, type LevelRole, type NodeLevel } from './roles';

type Node = { readonly prn: string; readonly name: string; readonly level: NodeLevel };

const SELECT_CLASS = 'border-input bg-background text-foreground h-9 w-full border px-3 text-sm rounded-pgs';
const DESTRUCTIVE_BUTTON_CLASS = 'bg-destructive text-destructive-foreground inline-flex h-9 items-center justify-center px-4 text-sm font-medium rounded-pgs disabled:opacity-50';

function errorMessageOf(state: ActionState): string | undefined {
  if (state?.ok !== false) return undefined;
  return consoleRuleMessage(state.error);
}

/** The role to preselect: the other one. A row that holds the level's admin role gets Member, else Admin. */
function otherRole(row: MemberRowView, level: NodeLevel): LevelRole {
  return row.grants.some((grant) => grant.roleKey === LEVEL_ROLE_KEYS[level].admin) ? 'member' : 'admin';
}

function useCloseOnSuccess(state: ActionState, close: () => void): void {
  const handledRef = useRef<unknown>(null);
  const closeRef = useRef(close);
  useEffect(() => {
    closeRef.current = close;
  });
  useEffect(() => {
    if (state?.ok === true && handledRef.current !== state) {
      handledRef.current = state;
      closeRef.current();
    }
  }, [state]);
}

function ChangeRoleDialog({ row, node, action, onClose }: { row: MemberRowView; node: Node; action: FormAction; onClose: () => void }): ReactElement {
  const [state, formAction, pending] = useActionState(action, null);
  const id = useId();
  const [role, setRole] = useState<LevelRole>(() => otherRole(row, node.level));
  const roleRef = useRef<HTMLSelectElement>(null);
  // React 19 resets the form in the commit that shows the result. It does not restore a controlled select, so do
  // it here. A layout effect runs in that same commit. A passive effect runs later: until then the menu shows the
  // role of the first render, and a submit posts that role.
  useLayoutEffect(() => {
    if (roleRef.current !== null) roleRef.current.value = role;
  }, [state, role]);
  useCloseOnSuccess(state, onClose);
  const name = displayName(row);
  return (
    <DialogContent>
      <DialogHeader>
        <DialogTitle>Change role</DialogTitle>
        <DialogDescription>{`Change the role of ${name} on ${node.name}.`}</DialogDescription>
      </DialogHeader>
      <form action={formAction} aria-label="Change role" className="flex flex-col gap-3">
        <input type="hidden" name="principalPrn" value={row.principalPrn} />
        <input type="hidden" name="nodePrn" value={node.prn} />
        <Field label="Role" htmlFor={`${id}-role`}>
          <select ref={roleRef} name="role" value={role} onChange={(event) => setRole(event.target.value === 'admin' ? 'admin' : 'member')} className={SELECT_CLASS}>
            <option value="member" disabled={row.actions.toMemberBlocked}>
              Member
            </option>
            <option value="admin">Admin</option>
          </select>
        </Field>
        {row.actions.toMemberBlocked ? <p className="text-muted-foreground text-sm">{MEMBERS_COPY.lastAdmin(node.level)}</p> : null}
        {row.actions.ownRow ? <p className="text-sm">{MEMBERS_COPY.ownRow(node.level)}</p> : null}
        <div className="flex justify-end gap-2">
          <button type="button" onClick={onClose} className={SECONDARY_BUTTON_CLASS}>
            Cancel
          </button>
          <button type="submit" disabled={pending} className={PRIMARY_BUTTON_CLASS}>
            Change role
          </button>
        </div>
        <FormError error={state?.ok === false ? state.error : null} message={errorMessageOf(state)} />
      </form>
    </DialogContent>
  );
}

function RemoveDialog({ row, node, action, onClose }: { row: MemberRowView; node: Node; action: FormAction; onClose: () => void }): ReactElement {
  const [state, formAction, pending] = useActionState(action, null);
  useCloseOnSuccess(state, onClose);
  const name = displayName(row);
  return (
    <DialogContent>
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
 * The row menu (SMA-931 spec § 7.5-7.6). The two dialogs are siblings of the menu, not inside its content,
 * so closing the menu does not unmount the open dialog. The table keys this component by `principalPrn`.
 */
export function MemberRowActions({ row, node, changeRole, remove }: { readonly row: MemberRowView; readonly node: Node; readonly changeRole: FormAction; readonly remove: FormAction }): ReactElement {
  const [open, setOpen] = useState<'change-role' | 'remove' | null>(null);
  const name = displayName(row);
  const close = (): void => setOpen(null);
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger aria-label={`Actions for ${name}`} className={SECONDARY_BUTTON_CLASS}>
          <span aria-hidden="true">...</span>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          {row.actions.changeRole ? (
            <DropdownMenuItem disabled={row.actions.toMemberBlocked} onSelect={() => setOpen('change-role')} className="flex-col items-start">
              <span>Change role</span>
              {row.actions.toMemberBlocked ? <span className="text-muted-foreground text-xs">{MEMBERS_COPY.lastAdmin(node.level)}</span> : null}
            </DropdownMenuItem>
          ) : null}
          {row.actions.remove ? (
            <DropdownMenuItem disabled={row.actions.removeBlocked} onSelect={() => setOpen('remove')} className="flex-col items-start">
              <span>Remove</span>
              {row.actions.removeBlocked ? <span className="text-muted-foreground text-xs">{MEMBERS_COPY.lastAdmin(node.level)}</span> : null}
            </DropdownMenuItem>
          ) : null}
        </DropdownMenuContent>
      </DropdownMenu>
      <Dialog open={open === 'change-role'} onOpenChange={(next) => (next ? setOpen('change-role') : close())}>
        {/* Rendered only while open: Radix Root keeps its children mounted, and each open must start fresh. */}
        {open === 'change-role' ? <ChangeRoleDialog row={row} node={node} action={changeRole} onClose={close} /> : null}
      </Dialog>
      <Dialog open={open === 'remove'} onOpenChange={(next) => (next ? setOpen('remove') : close())}>
        {open === 'remove' ? <RemoveDialog row={row} node={node} action={remove} onClose={close} /> : null}
      </Dialog>
    </>
  );
}
