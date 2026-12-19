// SPDX-License-Identifier: Apache-2.0
'use client';

// The "Invited" section of the Members page (SMA-930 spec § 9.2). The cancel state lives HERE, at the root of
// the section, and not in a row or in the dialog: React 19 resets a form before every action, and a cancel that
// gives `not-found` makes the refresh remove the row. A state inside the row would go with it, and the admin
// would read nothing. The section stays mounted while IAM has the capability, so the text outlives the last row.
import { useActionState, useEffect, useRef, useState, type ReactElement } from 'react';
import { Badge, Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle, SECONDARY_BUTTON_CLASS, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import type { ActionState, FormAction } from '@paigasus/console-core';
import { FormError } from '../../../_components/form-error';
import { INVITES_COPY, inviteHint, inviteStatusText, type InviteRow } from './invites';
import type { InvitesView } from './load';
import { consoleRuleMessage, consoleRuleOf, roleLabel } from './roles';

const DESTRUCTIVE_BUTTON_CLASS = 'bg-destructive text-destructive-foreground inline-flex h-9 items-center justify-center px-4 text-sm font-medium rounded-pgs disabled:opacity-50';

/** The invite is gone: the admin reads the text above the table, after the dialog has closed. */
function isGone(state: ActionState): boolean {
  return state?.ok === false && consoleRuleOf(state.error) === 'invite-gone';
}

/** A result that closes the dialog: a success, or `not-found` (the section shows its text). */
function closesDialog(state: ActionState): boolean {
  return state?.ok === true || isGone(state);
}

function confirmCopy(row: InviteRow): { readonly title: string; readonly question: string; readonly button: string; readonly keep: string } {
  return row.status === 'pending'
    ? { title: 'Cancel invite', question: `Cancel the invite for ${row.email}?`, button: 'Cancel invite', keep: 'Keep invite' }
    : { title: 'Remove invite', question: `Remove the invite for ${row.email}?`, button: 'Remove', keep: 'Keep invite' };
}

function ConfirmDialog({
  row,
  state,
  formAction,
  pending,
  onClose,
  onCloseAutoFocus,
}: {
  row: InviteRow;
  state: ActionState;
  formAction: (form: FormData) => void;
  pending: boolean;
  onClose: () => void;
  onCloseAutoFocus: (event: Event) => void;
}): ReactElement {
  // The dialog mounts with the result of an EARLIER cancel in `state`. Only a later result may close it.
  const handledRef = useRef<unknown>(state);
  // An error of an earlier cancel (another invite) is not the error of this dialog.
  const [openedWith] = useState<unknown>(state);
  const closeRef = useRef(onClose);
  useEffect(() => {
    closeRef.current = onClose;
  });
  useEffect(() => {
    if (handledRef.current !== state && closesDialog(state)) {
      handledRef.current = state;
      closeRef.current();
    }
  }, [state]);
  const copy = confirmCopy(row);
  return (
    <DialogContent onCloseAutoFocus={onCloseAutoFocus}>
      <DialogHeader>
        <DialogTitle>{copy.title}</DialogTitle>
        <DialogDescription>{copy.question}</DialogDescription>
      </DialogHeader>
      <form action={formAction} aria-label={copy.title} className="flex flex-col gap-3">
        <input type="hidden" name="invitationId" value={row.id} />
        <div className="flex justify-end gap-2">
          <button type="button" onClick={onClose} disabled={pending} className={SECONDARY_BUTTON_CLASS}>
            {copy.keep}
          </button>
          <button type="submit" disabled={pending} className={DESTRUCTIVE_BUTTON_CLASS}>
            {copy.button}
          </button>
        </div>
        {state?.ok === false && state !== openedWith && !isGone(state) ? <FormError error={state.error} message={consoleRuleMessage(state.error)} /> : null}
      </form>
    </DialogContent>
  );
}

export function InvitedSection({ invites, cancel }: { readonly invites: InvitesView | null; readonly cancel: FormAction }): ReactElement | null {
  const [state, formAction, pending] = useActionState(cancel, null);
  const [confirming, setConfirming] = useState<InviteRow | null>(null);
  // The dialog has no DialogTrigger, so Radix cannot return the focus. The section does it: to the row button
  // that opened the dialog, or to the heading when that button is gone (the refresh removed the row).
  const openerRef = useRef<HTMLElement | null>(null);
  const headingRef = useRef<HTMLHeadingElement | null>(null);
  const returnFocus = (event: Event): void => {
    event.preventDefault();
    const opener = openerRef.current;
    (opener?.isConnected === true ? opener : headingRef.current)?.focus();
  };
  // The row of the dialog is gone from the refreshed list (a cancel, or another admin). Drop it, also when
  // the section returns null below, so that the dialog cannot open again for a removed invite later.
  if (confirming !== null && !(invites?.rows ?? []).some((row) => row.id === confirming.id)) setConfirming(null);
  if (invites === null) return null;
  const notices: string[] = [];
  if (invites.unavailable) notices.push(INVITES_COPY.unavailable);
  if (invites.truncated) notices.push(INVITES_COPY.truncated);
  const gone = state?.ok === false && isGone(state) ? state.error : null;
  if (invites.rows.length === 0 && notices.length === 0 && gone === null) return null;
  return (
    <section aria-labelledby="invited-heading" className="flex flex-col gap-2">
      <h3 id="invited-heading" ref={headingRef} tabIndex={-1} className="text-base font-semibold outline-none">
        Invited
      </h3>
      {notices.map((text) => (
        <p key={text} role="status" className="text-muted-foreground text-sm">
          {text}
        </p>
      ))}
      {gone === null ? null : <FormError error={gone} message={gone.message} />}
      {invites.rows.length === 0 ? null : (
        <Table aria-labelledby="invited-heading">
          <TableHeader>
            <TableRow>
              <TableHead>Email</TableHead>
              <TableHead>Role</TableHead>
              <TableHead>Status</TableHead>
              <TableHead>
                <span className="sr-only">Actions</span>
              </TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {invites.rows.map((row) => {
              const hint = inviteHint(row);
              return (
                <TableRow key={row.id}>
                  <TableCell>{row.email}</TableCell>
                  <TableCell>
                    <Badge>{roleLabel(row.roleKey)}</Badge>
                  </TableCell>
                  <TableCell>
                    <span>{inviteStatusText(row)}</span>
                    {hint === null ? null : <p className="text-muted-foreground text-xs">{hint}</p>}
                  </TableCell>
                  <TableCell>
                    {invites.canCancel ? (
                      <button
                        type="button"
                        aria-label={`${row.status === 'pending' ? 'Cancel invite' : 'Remove invite'} for ${row.email}`}
                        onClick={(event) => {
                          openerRef.current = event.currentTarget;
                          setConfirming(row);
                        }}
                        className={SECONDARY_BUTTON_CLASS}
                      >
                        {row.status === 'pending' ? 'Cancel invite' : 'Remove'}
                      </button>
                    ) : null}
                  </TableCell>
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
      )}
      <Dialog open={confirming !== null} onOpenChange={(next) => (next || pending ? undefined : setConfirming(null))}>
        {/* Rendered only while open: Radix Root keeps its children mounted, and each open must start fresh. */}
        {confirming === null ? null : <ConfirmDialog row={confirming} state={state} formAction={formAction} pending={pending} onClose={() => setConfirming(null)} onCloseAutoFocus={returnFocus} />}
      </Dialog>
    </section>
  );
}
