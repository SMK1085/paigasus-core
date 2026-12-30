// SPDX-License-Identifier: Apache-2.0
'use client';

// The "Invited" section of the Members page (SMA-930 spec § 9.2, SMA-974 spec § 9.2). The results and the two confirm
// dialogs live HERE, at the root of the section, and not in a row: a cancel that gives `not-found` makes the refresh
// remove the row. A state inside the row would go with it, and the admin would read nothing. The component stays
// mounted while IAM has the capability, so the text outlives the last row.
// The new link is a secret that IAM shows once. It is NOT in the action state: React passes the state of an action to
// its next call, and that would send the old link back to the server. The action state holds only the error. The
// link is in its own state, and Done clears it. It is never in a toast.
import { useActionState, useRef, useState, useTransition, type ReactElement } from 'react';
import {
  Badge,
  Button,
  ConfirmDialog,
  Dialog,
  DialogContent,
  SortableTableHead,
  SubmitButton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  useTableView,
  useToast,
} from '@paigasus/ui';
import type { ActionState, FormAction } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { focusCardHeading } from '../../../_components/focus-card-heading';
import { FormError } from '../../../_components/form-error';
import { unknownResultMessage, unreachedError } from '../../../_components/unreached';
import type { InviteLinkState } from './commands';
import { INVITES_COPY, inviteStatusText, linkButtonText, linkText, type InviteRow } from './invites';
import { LinkView } from './link-dialog';
import type { InvitesView } from './load';
import { consoleRuleMessage, consoleRuleOf, roleLabel } from './roles';

type Made = Extract<InviteLinkState, { ok: true }>;
/** The result of a direct "Make link", without the link. */
type RenewResult = { readonly error: PaigasusError | null } | null;
type Target = { readonly open: boolean; readonly row: InviteRow | null };

const CLOSED: Target = { open: false, row: null };

const COLUMNS = {
  email: (row: InviteRow) => row.email,
  expires: (row: InviteRow) => (row.expiresAt === '' ? null : row.expiresAt),
};

/** The invite is gone: the admin reads the text above the table, after the dialog has closed. */
function isGone(error: PaigasusError | null): boolean {
  return error !== null && consoleRuleOf(error) === 'invite-gone';
}

function confirmCopy(row: InviteRow): { readonly title: string; readonly question: string; readonly button: string; readonly done: string } {
  return row.status === 'pending'
    ? { title: 'Cancel invite', question: `Cancel the invite for ${row.email}?`, button: 'Cancel invite', done: 'Invite cancelled.' }
    : { title: 'Remove invite', question: `Remove the invite for ${row.email}?`, button: 'Remove', done: 'Invite removed.' };
}

function dialogError(error: PaigasusError | null): ReactElement {
  return <FormError error={error} message={error === null ? undefined : (unknownResultMessage(error) ?? consoleRuleMessage(error))} />;
}

function invitationForm(id: string): FormData {
  const form = new FormData();
  form.set('invitationId', id);
  return form;
}

export function InvitedSection({
  invites,
  cancel,
  renew,
}: {
  readonly invites: InvitesView | null;
  readonly cancel: FormAction;
  readonly renew: (previous: InviteLinkState, form: FormData) => Promise<InviteLinkState>;
}): ReactElement | null {
  const toast = useToast();
  const [made, setMade] = useState<Made | null>(null);
  // The result of the last cancel. A `not-found` result shows above the table.
  const [cancelState, setCancelState] = useState<ActionState>(null);
  const [cancelling, setCancelling] = useState<Target>(CLOSED);
  const [cancelPending, startCancel] = useTransition();
  const [renewing, setRenewing] = useState<Target>(CLOSED);
  const [renewError, setRenewError] = useState<PaigasusError | null>(null);
  const [renewPending, startRenew] = useTransition();
  // The wrapper ignores `previous`, so no earlier result, and no link, goes back to the server.
  const [linkState, linkAction, linkPending] = useActionState(async (_previous: RenewResult, form: FormData): Promise<RenewResult> => {
    const result = await renew(null, form);
    setMade(result?.ok === true ? result : null);
    return { error: result?.ok === false ? result.error : null };
  }, null);
  // The error of a renew from the dialog that is not for the dialog: the invite is gone.
  const [renewGone, setRenewGone] = useState<PaigasusError | null>(null);
  // One action of this section at a time: the row buttons and both dialogs take this flag.
  const pending = cancelPending || renewPending || linkPending;
  // The dialogs have no trigger. The section returns the focus to the row button that opened the dialog, or to a
  // heading when that button goes away.
  const openerRef = useRef<HTMLElement | null>(null);
  const headingRef = useRef<HTMLHeadingElement | null>(null);
  const anchorRef = useRef<HTMLDivElement>(null);
  const goneRef = useRef(false);
  const madeRef = useRef(false);
  const returnFocus = (event: Event): void => {
    event.preventDefault();
    // The link view is open: the focus goes to it, not to the row.
    if (madeRef.current) return;
    const opener = openerRef.current;
    if (!goneRef.current && opener?.isConnected === true) opener.focus();
    else if (headingRef.current !== null) headingRef.current.focus();
    else focusCardHeading(anchorRef.current);
  };
  const table = useTableView(invites?.rows ?? [], { columns: COLUMNS });
  // The row of an open dialog is gone from the refreshed list (a cancel, or another admin). Close the dialog.
  const isStale = (target: Target): boolean => target.open && !(invites?.rows ?? []).some((row) => row.id === target.row?.id);
  if (isStale(cancelling)) setCancelling({ ...cancelling, open: false });
  if (isStale(renewing)) setRenewing({ ...renewing, open: false });
  if (invites === null) return null;

  function open(set: (target: Target) => void, row: InviteRow, opener: HTMLElement): void {
    openerRef.current = opener;
    goneRef.current = false;
    madeRef.current = false;
    set({ open: true, row });
  }

  function confirmCancel(row: InviteRow): void {
    setCancelState(null);
    startCancel(async () => {
      try {
        const result = await cancel(null, invitationForm(row.id));
        if (result === null) return setCancelState(result);
        const removed = result.ok || isGone(result.error);
        // A refusal shows in the dialog. A state update after an `await` is not part of the transition. The
        // second `startCancel` makes it show in the commit that ends the pending state.
        if (!removed) return startCancel(() => setCancelState(result));
        setCancelState(result);
        goneRef.current = true;
        if (result.ok) toast(confirmCopy(row).done);
        setCancelling((current) => ({ ...current, open: false }));
      } catch {
        startCancel(() => setCancelState({ ok: false, error: unreachedError() }));
      }
    });
  }

  function confirmRenew(row: InviteRow): void {
    setRenewError(null);
    setRenewGone(null);
    startRenew(async () => {
      try {
        const result = await renew(null, invitationForm(row.id));
        if (result?.ok === true) {
          madeRef.current = true;
          setMade(result);
          setRenewing((current) => ({ ...current, open: false }));
        } else if (result !== null) {
          if (isGone(result.error)) {
            goneRef.current = true;
            setRenewGone(result.error);
            setRenewing((current) => ({ ...current, open: false }));
          } else {
            // The same reason as in `confirmCancel`.
            startRenew(() => setRenewError(result.error));
          }
        }
      } catch {
        startRenew(() => setRenewError(unreachedError()));
      }
    });
  }

  const notices: string[] = [];
  if (invites.unavailable) notices.push(INVITES_COPY.unavailable);
  if (invites.truncated) notices.push(INVITES_COPY.truncated);
  const cancelError = cancelState?.ok === false ? cancelState.error : null;
  const gone = isGone(cancelError) ? cancelError : null;
  const linkError = linkState?.error ?? null;
  const renewedGone = renewGone ?? (isGone(linkError) ? linkError : null);
  // An error of the direct "Make link" shows above the table: it has no dialog to hold it.
  const directError = isGone(linkError) ? null : linkError;
  const empty = invites.rows.length === 0 && notices.length === 0 && gone === null && renewedGone === null && directError === null;
  // A list that IAM cut has no sort: the order of a part of the list is not the order of the list.
  const sortable = !invites.truncated;
  const cancelRow = cancelling.row;
  const renewRow = renewing.row;
  return (
    // `contents`: the wrapper is only an anchor for the focus, and it takes no space.
    <div ref={anchorRef} className="contents">
      {empty ? null : (
        <section aria-labelledby="invited-heading" className="flex flex-col gap-2">
          <h3 id="invited-heading" ref={headingRef} tabIndex={-1} className="text-base font-semibold outline-none">
            Invited
          </h3>
          {notices.map((text) => (
            <p key={text} role="status" className="text-muted-foreground text-sm">
              {text}
            </p>
          ))}
          {/* Always in the DOM, with an explicit `aria-live`: an answer of a dialog comes while the dialog is open. Radix
              then sets `aria-hidden` on the page, but not on such an element. `empty:-mt-2` removes the gap of the empty box. */}
          <div aria-live="polite" data-testid="invited-results" className="flex flex-col gap-2 empty:-mt-2">
            {gone === null ? null : <FormError error={gone} message={gone.message} />}
            {renewedGone === null ? null : <FormError error={renewedGone} message={renewedGone.message} />}
            {directError === null ? null : <FormError error={directError} message={consoleRuleMessage(directError)} />}
          </div>
          {invites.rows.length === 0 ? null : (
            <Table aria-labelledby="invited-heading">
              <TableHeader>
                <TableRow>
                  {sortable ? <SortableTableHead label="Email" {...table.sortProps('email')} /> : <TableHead>Email</TableHead>}
                  <TableHead>Role</TableHead>
                  {sortable ? <SortableTableHead label="Status" {...table.sortProps('expires')} /> : <TableHead>Status</TableHead>}
                  <TableHead>Link</TableHead>
                  <TableHead>
                    <span className="sr-only">Actions</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {table.rows.map((row) => (
                  <TableRow key={row.id}>
                    <TableCell>{row.email}</TableCell>
                    <TableCell>
                      <Badge>{roleLabel(row.roleKey)}</Badge>
                    </TableCell>
                    <TableCell>
                      <span>{inviteStatusText(row)}</span>
                    </TableCell>
                    <TableCell>{linkText(row)}</TableCell>
                    <TableCell>
                      <div className="flex flex-wrap gap-2">
                        {invites.canRenew ? (
                          row.status === 'pending' && row.linkCreatedAt === null ? (
                            // The first link needs no confirmation: nothing stops working.
                            <form
                              action={linkAction}
                              onSubmit={(event) => {
                                // The link view returns the focus to this button, not to the button of an earlier dialog.
                                openerRef.current = event.nativeEvent.submitter;
                                goneRef.current = false;
                              }}
                            >
                              <input type="hidden" name="invitationId" value={row.id} />
                              <SubmitButton variant="secondary" aria-label={`${linkButtonText(row)} for ${row.email}`} disabled={pending}>
                                {linkButtonText(row)}
                              </SubmitButton>
                            </form>
                          ) : (
                            <Button
                              aria-label={`${linkButtonText(row)} for ${row.email}`}
                              disabled={pending}
                              onClick={(event) => {
                                setRenewError(null);
                                open(setRenewing, row, event.currentTarget);
                              }}
                            >
                              {linkButtonText(row)}
                            </Button>
                          )
                        ) : null}
                        {invites.canCancel ? (
                          <Button
                            aria-label={`${row.status === 'pending' ? 'Cancel invite' : 'Remove invite'} for ${row.email}`}
                            disabled={pending}
                            onClick={(event) => {
                              // The error of an earlier cancel (another invite) is not the error of this dialog.
                              setCancelState((current) => (current?.ok === false && isGone(current.error) ? current : null));
                              open(setCancelling, row, event.currentTarget);
                            }}
                          >
                            {row.status === 'pending' ? 'Cancel invite' : 'Remove'}
                          </Button>
                        ) : null}
                      </div>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </section>
      )}
      {cancelRow === null ? null : (
        <ConfirmDialog
          open={cancelling.open}
          onOpenChange={(next) => (next ? undefined : setCancelling({ ...cancelling, open: false }))}
          title={confirmCopy(cancelRow).title}
          description={confirmCopy(cancelRow).question}
          confirmLabel={confirmCopy(cancelRow).button}
          cancelLabel="Keep invite"
          pending={pending}
          error={dialogError(gone === null ? cancelError : null)}
          onConfirm={() => confirmCancel(cancelRow)}
          onCloseAutoFocus={returnFocus}
        />
      )}
      {renewRow === null ? null : (
        <ConfirmDialog
          open={renewing.open}
          onOpenChange={(next) => (next ? undefined : setRenewing({ ...renewing, open: false }))}
          title="Make new link"
          description={`Make a new link for ${renewRow.email}? The old link stops working.`}
          confirmLabel="Make new link"
          tone="primary"
          pending={pending}
          error={dialogError(renewError)}
          onConfirm={() => confirmRenew(renewRow)}
          onCloseAutoFocus={returnFocus}
        />
      )}
      {/* Only Done closes the link view: the dialog has no `onOpenChange`, and the X button is off. A click outside or Escape would lose a link that IAM shows once. */}
      <Dialog open={made !== null}>
        {made === null ? null : (
          <DialogContent
            closeDisabled
            onCloseAutoFocus={(event) => {
              madeRef.current = false;
              returnFocus(event);
            }}
          >
            <LinkView link={made.link} email={made.email} expiresAt={made.expiresAt} onDone={() => setMade(null)} />
          </DialogContent>
        )}
      </Dialog>
    </div>
  );
}
