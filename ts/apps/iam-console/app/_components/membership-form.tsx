// SPDX-License-Identifier: Apache-2.0
'use client';

import { useActionState, useId, useState, type ReactElement } from 'react';
import { Field, PRIMARY_BUTTON_CLASS } from '@paigasus/ui';
import type { ActionState } from '@paigasus/console-core';
import { FormError } from './form-error';
import { UserPicker, type UserPickerProps } from './user-picker';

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
}: {
  readonly nodePrn: string;
  readonly action: MembershipAction;
  readonly canSearchAll: boolean;
  readonly search: UserPickerProps['search'];
  readonly lookup: UserPickerProps['lookup'];
}): ReactElement {
  const [state, formAction, pending] = useActionState(action, null);
  const id = useId();
  // False while the picker has no chosen user: the hidden field is empty, and `required` does not check it.
  const [ready, setReady] = useState(false);
  return (
    <form action={formAction} aria-label="Add member" data-testid="attach-membership" className="flex max-w-md flex-col gap-3">
      <input type="hidden" name="nodePrn" value={nodePrn} />
      <Field label="User" htmlFor={`${id}-principal`} description="Search by name or email, or enter a PRN for a service account.">
        <UserPicker nodePrn={nodePrn} canSearchAll={canSearchAll} search={search} lookup={lookup} inputId={`${id}-principal`} onReadyChange={setReady} />
      </Field>
      <button type="submit" disabled={pending || !ready} className={PRIMARY_BUTTON_CLASS}>
        Add member
      </button>
      {state?.ok === true ? (
        <p role="status" className="text-sm">
          Added.
        </p>
      ) : null}
      <div data-testid="attach-membership-error">
        <FormError error={state?.ok === false ? state.error : null} />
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
