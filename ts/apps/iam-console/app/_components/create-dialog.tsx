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
 * The user cannot close the dialog while the action is pending. A close unmounts the form, and a refusal
 * would then be lost.
 */
export function CreateDialog({ label, testId, formTitle, action, hidden }: CreateDialogProps): ReactElement {
  const [open, setOpen] = useState(false);
  const [pending, setPending] = useState(false);
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        // Escape and a click outside also come here.
        if (next || !pending) setOpen(next);
      }}
    >
      <DialogTrigger className={PRIMARY_BUTTON_CLASS}>{label}</DialogTrigger>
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
          onCreated={() => setOpen(false)}
          onPendingChange={setPending}
        />
      </DialogContent>
    </Dialog>
  );
}
