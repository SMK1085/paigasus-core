// SPDX-License-Identifier: Apache-2.0
'use client';

// The link view of an invite (SMA-974 spec § 9.1). It renders INSIDE a `DialogContent`: the caller owns the
// dialog and its open state. The link is a secret that IAM shows once, so the view says so, and the caller keeps
// the link only in the state of the action that made it.
import { useRef, useState, type ReactElement } from 'react';
import { DialogDescription, DialogHeader, DialogTitle, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import { inviteDateText } from './invites';

const FIELD_CLASS = 'border-input bg-background text-foreground h-9 w-full border px-3 text-sm rounded-pgs';

export function LinkView({ link, email, expiresAt, onDone }: { readonly link: string; readonly email: string; readonly expiresAt: string; readonly onDone: () => void }): ReactElement {
  const [copied, setCopied] = useState(false);
  const fieldRef = useRef<HTMLInputElement | null>(null);
  const date = inviteDateText(expiresAt);
  return (
    <>
      <DialogHeader>
        <DialogTitle>Invite made</DialogTitle>
        <DialogDescription>{`Send this link to ${email}. It works one time${date === null ? '.' : ` and expires on ${date}.`}`}</DialogDescription>
      </DialogHeader>
      <div className="flex flex-col gap-3">
        <input ref={fieldRef} type="text" readOnly aria-label="Invite link" value={link} onFocus={(event) => event.currentTarget.select()} className={FIELD_CLASS} />
        <p className="text-sm font-medium">You cannot see this link again. If you lose it, make a new link.</p>
        <div className="flex justify-end gap-2">
          <button
            type="button"
            className={SECONDARY_BUTTON_CLASS}
            onClick={() => {
              navigator.clipboard.writeText(link).then(
                () => {
                  setCopied(true);
                },
                () => {
                  // No clipboard access: select the link, so that the admin can copy it by hand.
                  setCopied(false);
                  fieldRef.current?.select();
                },
              );
            }}
          >
            {copied ? 'Copied' : 'Copy'}
          </button>
          <button type="button" className={PRIMARY_BUTTON_CLASS} onClick={onDone}>
            Done
          </button>
        </div>
      </div>
    </>
  );
}
