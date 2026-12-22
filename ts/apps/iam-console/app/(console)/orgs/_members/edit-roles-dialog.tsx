// SPDX-License-Identifier: Apache-2.0
//
// The Edit roles dialog (SMA-1001 spec Part 2). The form posts the roles that the dialog showed as held
// (`base`) and the selected roles. The command saves only the difference, so a role that is in `base` and
// not in `selected` is revoked. Each held role must therefore be in both lists, also a disabled one.
'use client';

import { startTransition, useActionState, useState, type ReactElement } from 'react';
import { ChecklistPicker, DialogContent, DialogDescription, DialogHeader, DialogTitle, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS, type ChecklistItem } from '@paigasus/ui';
import type { FormAction } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { formMessage } from '../../../_components/error-copy';
import { FormError } from '../../../_components/form-error';
import type { MemberRowView } from './load';
import type { RowAffordances } from './model';
import { GRANTABLE_ROLES, orderRoles } from './role-table';
import { AGENT_HOST_ROLE, LEVEL_ROLE_KEYS, MEMBERS_COPY, consoleRuleMessage, displayName, roleLabel, rolesPartlyChanged, type NodeLevel } from './roles';
import { useCloseOnSuccess } from './use-close-on-success';

/** Why the user cannot change a role, or undefined when the user can. */
function lockReason(key: string, level: NodeLevel, actions: RowAffordances): string | undefined {
  if (key === AGENT_HOST_ROLE && actions.hostRoleLocked) return MEMBERS_COPY.platformAdminOnly;
  if (key === LEVEL_ROLE_KEYS[level].admin && actions.adminLocked) return MEMBERS_COPY.lastAdmin(level);
  if (!GRANTABLE_ROLES[level].includes(key)) return MEMBERS_COPY.unknownRole;
  return undefined;
}

/** The roles on offer, and every held role. The picker posts only an item, so a held role must be one. */
function roleItems(base: readonly string[], level: NodeLevel, actions: RowAffordances): ChecklistItem[] {
  return orderRoles([...GRANTABLE_ROLES[level], ...base], level).map((key) => {
    const note = lockReason(key, level, actions);
    return { value: key, label: roleLabel(key), ...(note === undefined ? {} : { note, disabled: true }) };
  });
}

function errorText(error: PaigasusError): string | undefined {
  const own = consoleRuleMessage(error);
  return rolesPartlyChanged(error) ? `${MEMBERS_COPY.partlyChanged} ${own ?? formMessage(error)}` : own;
}

type Props = {
  readonly row: MemberRowView;
  readonly node: { readonly prn: string; readonly name: string; readonly level: NodeLevel };
  readonly action: FormAction;
  readonly onClose: () => void;
};

export function EditRolesDialog({ row, node, action, onClose }: Props): ReactElement {
  const [state, formAction, pending] = useActionState(action, null);
  // The roles of the opening. A refresh of the page under the dialog must not change them: a newer list
  // would revoke a role that another admin gave and that the user never saw.
  const [base] = useState<readonly string[]>(() =>
    orderRoles(
      row.grants.map((grant) => grant.roleKey),
      node.level,
    ),
  );
  const [selected, setSelected] = useState<ReadonlySet<string>>(() => new Set(base));
  useCloseOnSuccess(state, onClose);
  const adminKey = LEVEL_ROLE_KEYS[node.level].admin;
  const error = state?.ok === false ? state.error : null;
  return (
    <DialogContent>
      <DialogHeader>
        <DialogTitle>Edit roles</DialogTitle>
        <DialogDescription>{`Edit the roles of ${displayName(row)} on ${node.name}.`}</DialogDescription>
      </DialogHeader>
      {/* onSubmit, not `action`: React 19 resets a form after its action, and then each checkbox shows its state of the opening. */}
      <form
        aria-label="Edit roles"
        className="flex flex-col gap-3"
        onSubmit={(event) => {
          event.preventDefault();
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
          items={roleItems(base, node.level, row.actions)}
          selected={selected}
          onSelectedChange={setSelected}
          label="Roles"
          searchLabel="Search roles"
          name="selected"
          flat
          readOnly={pending}
        />
        <div aria-live="polite" className="flex flex-col gap-1 text-sm">
          {selected.size === 0 ? <p>{row.membershipId === null ? MEMBERS_COPY.rowDisappears : MEMBERS_COPY.noAccess}</p> : null}
          {row.actions.ownRow && base.includes(adminKey) && !selected.has(adminKey) ? <p>{MEMBERS_COPY.ownAdminRemoved(node.level)}</p> : null}
        </div>
        <div className="flex justify-end gap-2">
          <button type="button" onClick={onClose} className={SECONDARY_BUTTON_CLASS}>
            Cancel
          </button>
          <button type="submit" disabled={pending} className={PRIMARY_BUTTON_CLASS}>
            Save roles
          </button>
        </div>
        <FormError error={error} message={error === null ? undefined : errorText(error)} />
      </form>
    </DialogContent>
  );
}
