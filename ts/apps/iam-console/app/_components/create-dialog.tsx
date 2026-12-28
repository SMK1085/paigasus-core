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
 */
export function CreateDialog({ label, testId, formTitle, action, hidden }: CreateDialogProps): ReactElement {
  const [open, setOpen] = useState(false);
  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogTrigger className={PRIMARY_BUTTON_CLASS}>{label}</DialogTrigger>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{label}</DialogTitle>
        </DialogHeader>
        <CreateForm testId={testId} title={formTitle} submitLabel="Create" action={action} {...(hidden === undefined ? {} : { hidden })} hideTitle onCreated={() => setOpen(false)} />
      </DialogContent>
    </Dialog>
  );
}
