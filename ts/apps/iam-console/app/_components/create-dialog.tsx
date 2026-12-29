// SPDX-License-Identifier: Apache-2.0
'use client';

import { useState, type ReactElement } from 'react';
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogTrigger, PRIMARY_BUTTON_CLASS } from '@paigasus/ui';
import type { FormAction } from '@paigasus/console-core';
import { CreateForm } from './create-form';

export type CreateDialogProps = {
  /** The text of the button and the title of the dialog. */
  readonly label: string;
  readonly testId: string;
  /** The accessible name of the form. */
  readonly formTitle: string;
  readonly action: FormAction;
  readonly hidden?: Readonly<Record<string, string>>;
};

/**
 * A create button and its dialog. The dialog is controlled and closes when the action succeeds. A page
 * renders it at a fixed place, so its result stays mounted through the revalidation.
 *
 * After a success the status element beside the button shows "Created.". The new row is not always visible:
 * the user can lack the list permission, or the row is on a later page. The element exists before the success,
 * so assistive technology announces the text.
 *
 * The user cannot close the dialog while the action is pending. A close unmounts the form, and a refusal
 * would then be lost.
 */
export function CreateDialog({ label, testId, formTitle, action, hidden }: CreateDialogProps): ReactElement {
  const [open, setOpen] = useState(false);
  const [pending, setPending] = useState(false);
  const [created, setCreated] = useState(false);
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (next) setCreated(false);
        // Escape and a click outside also come here.
        if (next || !pending) setOpen(next);
      }}
    >
      <div className="flex items-center">
        {/* `aria-live` also keeps the element out of the `aria-hidden` that an open dialog sets. */}
        <p role="status" aria-live="polite" className="text-sm">
          {created ? <span className="mr-2">Created.</span> : null}
        </p>
        <DialogTrigger className={PRIMARY_BUTTON_CLASS}>{label}</DialogTrigger>
      </div>
      <DialogContent closeDisabled={pending}>
        <DialogHeader>
          <DialogTitle>{label}</DialogTitle>
        </DialogHeader>
        <CreateForm
          testId={testId}
          title={formTitle}
          submitLabel="Create"
          action={action}
          {...(hidden === undefined ? {} : { hidden })}
          onCreated={() => {
            setOpen(false);
            setCreated(true);
          }}
          onPendingChange={setPending}
        />
      </DialogContent>
    </Dialog>
  );
}
