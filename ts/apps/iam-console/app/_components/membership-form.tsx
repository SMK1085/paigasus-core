// SPDX-License-Identifier: Apache-2.0
'use client';

import { useActionState, useEffect, useId, useLayoutEffect, useRef, useState, type ReactElement } from 'react';
import { Field, PRIMARY_BUTTON_CLASS } from '@paigasus/ui';
import type { ActionState, FormAction } from '@paigasus/console-core';
import { FormError } from './form-error';
import { UserPicker, type UserPickerProps } from './user-picker';
import { consoleRuleMessage, type LevelRole, type NodeLevel } from '../(console)/orgs/_members/roles';

const INVITE_HINT = 'The person gets access at the first login. Paigasus sends no email, so tell them to log in. The invite expires in 14 days.';

export type MembershipAction = (previous: ActionState, form: FormData) => Promise<ActionState>;

/**
 * Attach a principal chosen in the user picker (SMA-928), or typed as a PRN for a service account.
 * The form posts `principalPrn` either way. The page renders this only when
 * mayI('AttachMembership', node) said yes. The action still asks IAM.
 */
export function AttachMembershipForm({
  nodePrn,
  action,
  invite = null,
  canSearchAll,
  search,
  lookup,
  roleChoice = null,
  onAdded,
}: {
  readonly nodePrn: string;
  readonly action: MembershipAction;
  /** Set: after a lookup miss the form offers an invite, which posts `inviteEmail` to this action. Null or absent: no invite. */
  readonly invite?: FormAction | null;
  readonly canSearchAll: boolean;
  readonly search: UserPickerProps['search'];
  readonly lookup: UserPickerProps['lookup'];
  /** Set: the form shows the role menu. Null or absent: no role menu (spec 7.4). */
  readonly roleChoice?: { readonly level: NodeLevel } | null;
  /** Called once per `{ ok: true }` result. */
  readonly onAdded?: () => void;
}): ReactElement {
  // The one action of the form. A form that holds `inviteEmail` is an invite, any other form is an attach.
  // What the last submit posted, and what the picker holds now. An error belongs to the submitted selection only.
  const [submitted, setSubmitted] = useState<string | null>(null);
  const [selection, setSelection] = useState('');
  const [state, formAction, pending] = useActionState<ActionState, FormData>((previous, data) => {
    const posted = data.get('inviteEmail') ?? data.get('principalPrn');
    setSubmitted(typeof posted === 'string' ? posted : '');
    return invite !== null && data.has('inviteEmail') ? invite(previous, data) : action(previous, data);
  }, null);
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
  // The email that the form posts as an invite, or null. The invite needs the role menu: IAM's invite has a role.
  const [inviteEmail, setInviteEmail] = useState<string | null>(null);
  const canInvite = invite !== null && roleChoice !== null;
  return (
    <form action={formAction} aria-label="Add member" data-testid="attach-membership" className="flex max-w-md flex-col gap-3">
      <input type="hidden" name="nodePrn" value={nodePrn} />
      <Field label="User" htmlFor={`${id}-principal`} description="Search by name or email, or enter a PRN for a service account.">
        <UserPicker
          nodePrn={nodePrn}
          canSearchAll={canSearchAll}
          search={search}
          lookup={lookup}
          inputId={`${id}-principal`}
          onReadyChange={setReady}
          canInvite={canInvite}
          onInviteChange={setInviteEmail}
          onSelectionChange={setSelection}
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
      {inviteEmail === null ? null : <p className="text-muted-foreground text-sm">{INVITE_HINT}</p>}
      <button type="submit" disabled={pending || !ready} className={PRIMARY_BUTTON_CLASS}>
        {inviteEmail === null ? 'Add member' : 'Invite'}
      </button>
      {state?.ok === true ? (
        <p role="status" className="text-sm">
          {inviteEmail === null ? 'Added.' : 'Invited.'}
        </p>
      ) : null}
      <div data-testid="attach-membership-error">
        <FormError error={shownError} message={errorMessage} />
      </div>
    </form>
  );
}
