// SPDX-License-Identifier: Apache-2.0
'use client';

import { useActionState, useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type ReactElement } from 'react';
import { Field, SubmitButton, useToast } from '@paigasus/ui';
import type { ActionState } from '@paigasus/console-core';
import { FormError } from './form-error';
import { UserPicker, type UserPickerProps } from './user-picker';
import { consoleRuleMessage, type LevelRole, type NodeLevel } from '../(console)/orgs/_members/roles';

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
  inviteAvailable = false,
  roleChoice = null,
  onAdded,
  onPendingChange,
}: {
  readonly nodePrn: string;
  readonly action: MembershipAction;
  readonly canSearchAll: boolean;
  readonly search: UserPickerProps['search'];
  readonly lookup: UserPickerProps['lookup'];
  /** True when the dialog offers "Invite by email" (SMA-974). It goes to the picker for the not-found text. */
  readonly inviteAvailable?: boolean;
  /** Set: the form shows the role menu. Null or absent: no role menu (spec 7.4). */
  readonly roleChoice?: { readonly level: NodeLevel } | null;
  /** Called once per `{ ok: true }` result. */
  readonly onAdded?: () => void;
  /** Called when a submit starts and when it ends. The dialog stays open while it is pending. */
  readonly onPendingChange?: (pending: boolean) => void;
}): ReactElement {
  // What the last submit posted, and what the picker holds now. An error belongs to the submitted selection only.
  const [submitted, setSubmitted] = useState<string | null>(null);
  const [selection, setSelection] = useState('');
  // The text that names the selection. The success toast uses it.
  const nameRef = useRef('');
  const onSelectionChange = useCallback((key: string, name: string) => {
    setSelection(key);
    nameRef.current = name;
  }, []);
  const toast = useToast();
  const [state, formAction, pending] = useActionState<ActionState, FormData>(async (previous, data) => {
    const posted = data.get('principalPrn');
    setSubmitted(typeof posted === 'string' ? posted : '');
    // Read it before the await: it must be the name of THIS request.
    const name = nameRef.current;
    const result = await action(previous, data);
    // Here, not in an effect: the form is in a dialog, and the dialog closes after a success.
    if (result?.ok === true) toast(`Member added: ${name}.`);
    return result;
  }, null);
  const id = useId();
  // Controlled: React 19 resets a form before every action, so a refused action must not reset the role.
  const [role, setRole] = useState<LevelRole>('member');
  const handledRef = useRef<unknown>(null);
  const roleRef = useRef<HTMLSelectElement>(null);
  // A layout effect runs in the commit that shows the result, so the dialog and the result change together. With
  // a passive effect, the error shows first while the dialog is still pending: it refuses Escape and Close.
  useLayoutEffect(() => {
    onPendingChange?.(pending);
  }, [pending, onPendingChange]);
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
  // React 19 resets the form in the commit that shows the result. It does not restore a controlled select, so do
  // it here. A layout effect runs in that same commit. A passive effect runs later: until then the menu shows the
  // role of the first render, and a submit posts that role.
  useLayoutEffect(() => {
    if (roleRef.current !== null) roleRef.current.value = role;
  }, [state, role]);
  // The same form can keep the error of an old submit while the admin picks another person: hide it then.
  const shownError = state?.ok === false && submitted === selection ? state.error : null;
  const errorMessage = shownError === null ? undefined : consoleRuleMessage(shownError);
  // False while the picker has no chosen user: the hidden field is empty, and `required` does not check it.
  const [ready, setReady] = useState(false);
  return (
    <form action={formAction} aria-label="Add member" data-testid="attach-membership" className="flex max-w-md flex-col gap-3">
      <input type="hidden" name="nodePrn" value={nodePrn} />
      {/* No control changes while the request runs. */}
      <fieldset disabled={pending} className="m-0 flex min-w-0 flex-col gap-3 border-0 p-0">
        <Field label="User" htmlFor={`${id}-principal`} description="Search by name or email, or enter a PRN for a service account.">
          <UserPicker
            nodePrn={nodePrn}
            canSearchAll={canSearchAll}
            search={search}
            lookup={lookup}
            inviteAvailable={inviteAvailable}
            inputId={`${id}-principal`}
            onReadyChange={setReady}
            onSelectionChange={onSelectionChange}
          />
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
      </fieldset>
      <SubmitButton disabled={pending || !ready}>Add member</SubmitButton>
      <div data-testid="attach-membership-error">
        <FormError error={shownError} message={errorMessage} />
      </div>
    </form>
  );
}
