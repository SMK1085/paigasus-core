// SPDX-License-Identifier: Apache-2.0
'use client';

import { useActionState, useEffect, useId, useRef, useState, type ReactElement } from 'react';
import { Field, PRIMARY_BUTTON_CLASS } from '@paigasus/ui';
import type { ActionState } from '@paigasus/console-core';
import { FormError } from './form-error';
import { UserPicker, type UserPickerProps } from './user-picker';
import { MEMBERS_COPY, consoleRuleOf, type LevelRole, type NodeLevel } from '../(console)/orgs/_members/roles';

export type MembershipAction = (previous: ActionState, form: FormData) => Promise<ActionState>;

/**
 * Attach a principal chosen in the user picker (SMA-928), or typed as a PRN for a service account.
 * The form posts `principalPrn` either way. The page renders this only when
 * mayI('AttachMembership', node) said yes. The action still asks IAM.
 */
export function AttachMembershipForm({
  nodePrn,
  action,
  canSearchAll,
  search,
  lookup,
  roleChoice = null,
  onAdded,
}: {
  readonly nodePrn: string;
  readonly action: MembershipAction;
  readonly canSearchAll: boolean;
  readonly search: UserPickerProps['search'];
  readonly lookup: UserPickerProps['lookup'];
  /** Set: the form shows the role menu. Null or absent: no role menu (spec 7.4). */
  readonly roleChoice?: { readonly level: NodeLevel } | null;
  /** Called once per `{ ok: true }` result. */
  readonly onAdded?: () => void;
}): ReactElement {
  const [state, formAction, pending] = useActionState(action, null);
  const id = useId();
  // Controlled: React 19 resets a form before every action, so a refused action must not reset the role.
  const [role, setRole] = useState<LevelRole>('member');
  const handledRef = useRef<unknown>(null);
  const roleRef = useRef<HTMLSelectElement>(null);
  const onAddedRef = useRef(onAdded);
  useEffect(() => {
    onAddedRef.current = onAdded;
  });
  useEffect(() => {
    if (state?.ok === true && handledRef.current !== state) {
      handledRef.current = state;
      onAddedRef.current?.();
    }
  }, [state]);
  // React 19 resets the form before every action. It does not restore a controlled select, so do it here.
  useEffect(() => {
    if (roleRef.current !== null) roleRef.current.value = role;
  }, [state, role]);
  const rule = state?.ok === false ? consoleRuleOf(state.error) : null;
  const errorMessage = rule === 'role-not-given' ? MEMBERS_COPY.roleNotGiven : rule === 'last-admin' && state?.ok === false ? state.error.message : undefined;
  // False while the picker has no chosen user: the hidden field is empty, and `required` does not check it.
  const [ready, setReady] = useState(false);
  return (
    <form action={formAction} aria-label="Add member" data-testid="attach-membership" className="flex max-w-md flex-col gap-3">
      <input type="hidden" name="nodePrn" value={nodePrn} />
      <Field label="User" htmlFor={`${id}-principal`} description="Search by name or email, or enter a PRN for a service account.">
        <UserPicker nodePrn={nodePrn} canSearchAll={canSearchAll} search={search} lookup={lookup} inputId={`${id}-principal`} onReadyChange={setReady} />
      </Field>
      {roleChoice === null ? null : (
        <Field label="Role" htmlFor={`${id}-role`}>
          <select
            ref={roleRef}
            name="role"
            value={role}
            onChange={(event) => setRole(event.target.value === 'admin' ? 'admin' : 'member')}
            className="border-input bg-background text-foreground h-9 w-full border px-3 text-sm rounded-pgs"
          >
            <option value="member">Member</option>
            <option value="admin">Admin</option>
          </select>
        </Field>
      )}
      <button type="submit" disabled={pending || !ready} className={PRIMARY_BUTTON_CLASS}>
        Add member
      </button>
      {state?.ok === true ? (
        <p role="status" className="text-sm">
          Added.
        </p>
      ) : null}
      <div data-testid="attach-membership-error">
        <FormError error={state?.ok === false ? state.error : null} message={errorMessage} />
      </div>
    </form>
  );
}

export function DetachMembershipButton({ membershipId, principalPrn, action }: { readonly membershipId: string; readonly principalPrn: string; readonly action: MembershipAction }): ReactElement {
  const [state, formAction, pending] = useActionState(action, null);
  return (
    <form action={formAction} aria-label={`Remove ${principalPrn}`} className="flex flex-col gap-1">
      <input type="hidden" name="id" value={membershipId} />
      <button type="submit" disabled={pending} className="text-destructive self-start text-sm underline disabled:opacity-50">
        Remove
      </button>
      <FormError error={state?.ok === false ? state.error : null} />
    </form>
  );
}
