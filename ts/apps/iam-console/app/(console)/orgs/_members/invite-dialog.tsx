// SPDX-License-Identifier: Apache-2.0
'use client';

// The "Invite" button and its dialog (SMA-974 spec § 9.1). The dialog is controlled, and it holds either the
// invite form, the picker of the members of the parent org (team and project, `orgPicker` set), or the link view.
// The link is a secret that IAM shows once. It is NOT in the action state: React passes the state of an action to
// its next call, and that would send the old link back to the server. The action state holds only the error. The
// link is in its own state, and Done clears it. Only Done closes the link view: a click outside or Escape would lose the link.
import { useActionState, useId, useLayoutEffect, useRef, useState, type ReactElement } from 'react';
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogTrigger, Field, PRIMARY_BUTTON_CLASS } from '@paigasus/ui';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { FormError } from '../../../_components/form-error';
import { AttachMembershipForm, type MembershipAction } from '../../../_components/membership-form';
import type { UserPickerProps } from '../../../_components/user-picker';
import type { InviteLinkState } from './commands';
import { LinkView } from './link-dialog';
import { consoleRuleMessage, type LevelRole, type NodeLevel } from './roles';

type Made = Extract<InviteLinkState, { ok: true }>;
/** The result of an invite, without the link. A new object for every run. */
type InviteResult = { readonly error: PaigasusError | null } | null;
type Mode = 'invite' | 'org';

const FIELD_CLASS = 'border-input bg-background text-foreground h-9 w-full border px-3 text-sm rounded-pgs';

export function InviteDialog({
  nodePrn,
  level,
  invite,
  orgPicker,
}: {
  readonly nodePrn: string;
  readonly level: NodeLevel;
  readonly invite: (previous: InviteLinkState, form: FormData) => Promise<InviteLinkState>;
  /** Set at a team or project, for a caller who may list the parent org: the second choice, "Someone in this organization". */
  readonly orgPicker: { readonly add: MembershipAction; readonly search: UserPickerProps['search']; readonly lookup: UserPickerProps['lookup'] } | null;
}): ReactElement {
  const id = useId();
  const [open, setOpen] = useState(false);
  const [mode, setMode] = useState<Mode>('invite');
  const [made, setMade] = useState<Made | null>(null);
  // Controlled: React 19 resets a form before every action, so a refused invite must not clear the fields.
  const [email, setEmail] = useState('');
  const [role, setRole] = useState<LevelRole>('member');
  const roleRef = useRef<HTMLSelectElement>(null);
  // The wrapper ignores `previous`, so no earlier result, and no link, goes back to the server.
  const [state, formAction, pending] = useActionState(async (_previous: InviteResult, form: FormData): Promise<InviteResult> => {
    const result = await invite(null, form);
    setMade(result?.ok === true ? result : null);
    return { error: result?.ok === false ? result.error : null };
  }, null);
  // React 19 resets the form in the commit that shows the result. It does not restore a controlled select, so do it
  // here: a layout effect runs in that same commit.
  useLayoutEffect(() => {
    if (roleRef.current !== null) roleRef.current.value = role;
  }, [state, role, open, mode]);
  const error = made === null ? (state?.error ?? null) : null;

  function done(): void {
    setMade(null);
    setOpen(false);
    setMode('invite');
    setEmail('');
    setRole('member');
  }

  return (
    // A run in flight or a link on screen keeps the dialog open: closing then would lose the link that IAM shows once.
    <Dialog open={open} onOpenChange={(next) => (next || (!pending && made === null) ? setOpen(next) : undefined)}>
      <DialogTrigger className={PRIMARY_BUTTON_CLASS}>Invite</DialogTrigger>
      <DialogContent closeDisabled={made !== null || pending}>
        {made === null ? (
          <>
            <DialogHeader>
              <DialogTitle>Invite a person</DialogTitle>
            </DialogHeader>
            {orgPicker === null ? null : (
              <div role="radiogroup" aria-label="Who to invite" className="flex flex-col gap-1 text-sm">
                <label className="flex items-center gap-2">
                  <input type="radio" name={`${id}-mode`} checked={mode === 'invite'} disabled={pending} onChange={() => setMode('invite')} />
                  Invite by email
                </label>
                <label className="flex items-center gap-2">
                  <input type="radio" name={`${id}-mode`} checked={mode === 'org'} disabled={pending} onChange={() => setMode('org')} />
                  Someone in this organization
                </label>
              </div>
            )}
            {mode === 'org' && orgPicker !== null ? (
              <AttachMembershipForm
                nodePrn={nodePrn}
                action={orgPicker.add}
                canSearchAll={false}
                search={orgPicker.search}
                lookup={orgPicker.lookup}
                inviteAvailable
                roleChoice={{ level }}
                onAdded={done}
              />
            ) : (
              <form action={formAction} aria-label="Invite a person" className="flex max-w-md flex-col gap-3">
                <input type="hidden" name="nodePrn" value={nodePrn} />
                <Field label="Email" htmlFor={`${id}-email`}>
                  <input id={`${id}-email`} type="email" name="inviteEmail" required autoComplete="off" value={email} onChange={(event) => setEmail(event.target.value)} className={FIELD_CLASS} />
                </Field>
                <Field label="Role" htmlFor={`${id}-role`}>
                  <select ref={roleRef} id={`${id}-role`} name="role" value={role} onChange={(event) => setRole(event.target.value === 'admin' ? 'admin' : 'member')} className={FIELD_CLASS}>
                    <option value="member">Member</option>
                    <option value="admin">Admin</option>
                  </select>
                </Field>
                <p className="text-muted-foreground text-sm">Paigasus sends no email. You get a link to send to the person.</p>
                <button type="submit" disabled={pending} className={PRIMARY_BUTTON_CLASS}>
                  Make invite
                </button>
                <FormError error={error} message={error === null ? undefined : consoleRuleMessage(error)} />
              </form>
            )}
          </>
        ) : (
          <LinkView link={made.link} email={made.email} expiresAt={made.expiresAt} onDone={done} />
        )}
      </DialogContent>
    </Dialog>
  );
}
