// SPDX-License-Identifier: Apache-2.0
//
// The Edit roles dialog (SMA-1001 spec Part 2). The form posts the roles that the dialog showed as held
// (`base`) and the selected roles. The command saves only the difference, so a role that is in `base` and
// not in `selected` is revoked. Each held role must therefore be in both lists, also a disabled one.
'use client';

import { startTransition, useActionState, useEffect, useState, type ReactElement } from 'react';
import { Button, ChecklistPicker, DialogContent, DialogDescription, DialogHeader, DialogTitle, SubmitButton, useToastAction, type ChecklistItem } from '@paigasus/ui';
import type { ActionState, FormAction } from '@paigasus/console-core';
import { FormError } from '../../../_components/form-error';
import type { MemberRowView } from './load';
import type { RowAffordances } from './model';
import { roleSaveErrorText, useRoleSaves } from './role-save-failures';
import { GRANTABLE_ROLES, orderRoles } from './role-table';
import { AGENT_HOST_ROLE, LEVEL_ROLE_KEYS, MEMBERS_COPY, consoleRuleOf, displayName, roleLabel, rolesMayHaveChanged, rolesPartlyChanged, type NodeLevel } from './roles';
import { useCloseOnSuccess } from './use-close-on-success';

type Locks = Pick<RowAffordances, 'adminLocked' | 'hostRoleLocked'>;

/** Why the user cannot change a role, or undefined when the user can. */
function lockReason(key: string, level: NodeLevel, locks: Locks): string | undefined {
  if (key === AGENT_HOST_ROLE && locks.hostRoleLocked) return MEMBERS_COPY.platformAdminOnly;
  if (key === LEVEL_ROLE_KEYS[level].admin && locks.adminLocked) return MEMBERS_COPY.lastAdmin(level);
  if (!GRANTABLE_ROLES[level].includes(key)) return MEMBERS_COPY.unknownRole;
  return undefined;
}

/** The roles on offer, and every held role. The picker posts only an item, so a held role must be one. */
function roleItems(base: readonly string[], level: NodeLevel, locks: Locks): ChecklistItem[] {
  return orderRoles([...GRANTABLE_ROLES[level], ...base], level).map((key) => {
    const note = lockReason(key, level, locks);
    return { value: key, label: roleLabel(key), ...(note === undefined ? {} : { note, disabled: true }) };
  });
}

function heldRoles(row: MemberRowView, level: NodeLevel): readonly string[] {
  return orderRoles(
    row.grants.map((grant) => grant.roleKey),
    level,
  );
}

/**
 * `base`, `selected` and `locks` are one state, so no render can mix two pages. A lock that a later page
 * brings must not reach the checkboxes: a role that the user cleared would stay clear and disabled.
 * The command and IAM still check.
 */
type Draft = {
  readonly base: readonly string[];
  readonly selected: ReadonlySet<string>;
  readonly locks: Locks;
  /** The row of the last submit. A refresh of the page gives a new row object. */
  readonly sentRow: MemberRowView | null;
  /** The result of a stopped save that `base` and `selected` already start from. */
  readonly settled: ActionState;
};

function draftOf(row: MemberRowView, level: NodeLevel, sentRow: MemberRowView | null, settled: ActionState): Draft {
  const base = heldRoles(row, level);
  return { base, selected: new Set(base), locks: row.actions, sentRow, settled };
}

type Props = {
  /** One object for each opening of the dialog. */
  readonly opening: object;
  readonly row: MemberRowView;
  readonly node: { readonly prn: string; readonly name: string; readonly level: NodeLevel };
  readonly action: FormAction;
  readonly onClose: () => void;
  readonly onCloseAutoFocus: (event: Event) => void;
};

export function EditRolesDialog({ opening, row, node, action, onClose, onCloseAutoFocus }: Props): ReactElement {
  const saves = useRoleSaves();
  useEffect(() => saves?.show(opening), [saves, opening]);
  const name = displayName(row);
  const save = useToastAction(saves === null ? action : saves.keep(opening, { principalPrn: row.principalPrn, name }, action), (result) => (result?.ok === true ? 'Roles saved.' : null));
  const [state, formAction, pending] = useActionState(save, null);
  // The roles of the opening. A refresh of the page under the dialog must not change them: a newer list
  // would revoke a role that another admin gave and that the user never saw.
  const [draft, setDraft] = useState<Draft>(() => draftOf(row, node.level, null, null));
  // A stopped save wrote some roles, or it lost the answer to a write, or the command found other roles than
  // the form showed. `base` is then perhaps not true. A save from it could write nothing and report a
  // success. Start again from the refreshed page: the new held roles are `base` and the selection. Until they
  // arrive, no save is possible. They do not arrive when the page cannot read the roles.
  // Next commits the action result and the page payload of its revalidation together, so a `row` that is
  // not `sentRow` shows each CONFIRMED write of the save. It does not have to show a write with an unknown
  // result: after a client timeout, IAM can still commit after the page read. The command then refuses a
  // later save with no change, when the commit is done before that save reads the roles.
  const stale = state?.ok === false && (rolesPartlyChanged(state.error) || rolesMayHaveChanged(state.error) || consoleRuleOf(state.error) === 'roles-changed') && draft.settled !== state;
  if (stale && row !== draft.sentRow && row.actions.editRoles) setDraft(draftOf(row, node.level, draft.sentRow, state));
  const { base, selected, locks } = draft;
  const locked = pending || stale;
  // A new page arrived and it cannot give the roles. This does not end by itself, so say why Save is locked.
  const stuck = stale && row !== draft.sentRow && !row.actions.editRoles;
  useCloseOnSuccess(state, onClose);
  const adminKey = LEVEL_ROLE_KEYS[node.level].admin;
  const error = state?.ok === false ? state.error : null;
  return (
    // While a save runs, nothing closes the dialog: a new opening would start from the roles before the save.
    // `pending` ends together with the new page.
    <DialogContent
      closeDisabled={pending}
      onEscapeKeyDown={(event) => {
        if (pending) event.preventDefault();
      }}
      onInteractOutside={(event) => {
        if (pending) event.preventDefault();
      }}
      onCloseAutoFocus={onCloseAutoFocus}
    >
      <DialogHeader>
        <DialogTitle>Edit roles</DialogTitle>
        <DialogDescription>{`Edit the roles of ${name} on ${node.name}.`}</DialogDescription>
      </DialogHeader>
      {/* onSubmit, not `action`: React 19 resets a form after its action, and then each checkbox shows its state of the opening. */}
      <form
        aria-label="Edit roles"
        className="flex flex-col gap-3"
        onSubmit={(event) => {
          event.preventDefault();
          if (locked) return;
          setDraft({ ...draft, sentRow: row });
          const form = new FormData(event.currentTarget);
          startTransition(() => formAction(form));
        }}
      >
        <input type="hidden" name="principalPrn" value={row.principalPrn} />
        <input type="hidden" name="nodePrn" value={node.prn} />
        {base.map((key) => (
          <input key={key} type="hidden" name="base" value={key} />
        ))}
        <ChecklistPicker
          items={roleItems(base, node.level, locks)}
          selected={selected}
          onSelectedChange={(next) => setDraft({ ...draft, selected: next })}
          label="Roles"
          searchLabel="Search roles"
          name="selected"
          flat
          readOnly={locked}
        />
        <div aria-live="polite" className="flex flex-col gap-1 text-sm">
          {selected.size === 0 ? <p>{row.membershipId === null ? MEMBERS_COPY.rowDisappears : MEMBERS_COPY.noAccess(node.level)}</p> : null}
          {row.actions.ownRow && base.includes(adminKey) && !selected.has(adminKey) ? <p>{MEMBERS_COPY.ownAdminRemoved(node.level)}</p> : null}
          {stuck ? <p>{MEMBERS_COPY.closeDialog}</p> : null}
        </div>
        <div className="flex justify-end gap-2">
          <Button onClick={onClose} disabled={pending}>
            Cancel
          </Button>
          <SubmitButton disabled={locked} pending={pending}>
            Save roles
          </SubmitButton>
        </div>
        <FormError error={error} message={error === null ? undefined : roleSaveErrorText(error)} />
      </form>
    </DialogContent>
  );
}
