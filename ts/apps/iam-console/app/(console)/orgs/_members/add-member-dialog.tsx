// SPDX-License-Identifier: Apache-2.0
'use client';

import { useState, type ReactElement } from 'react';
import { Button, Dialog, DialogContent, DialogHeader, DialogTitle, DialogTrigger } from '@paigasus/ui';
import type { FormAction } from '@paigasus/console-core';
import { AttachMembershipForm } from '../../../_components/membership-form';
import type { UserPickerProps } from '../../../_components/user-picker';
import type { NodeLevel } from './roles';

/**
 * The "Add a member" button and its dialog (SMA-931 spec § 7.4). The dialog is controlled and closes when the
 * action succeeds. `MembersView` renders it at a fixed place, so its result stays mounted through a revalidation.
 *
 * The user cannot close the dialog while the add is pending. A close unmounts the form, and a refusal would then
 * be lost.
 */
export function AddMemberDialog({
  nodePrn,
  level,
  withRole,
  canSearchAll,
  action,
  search,
  lookup,
}: {
  readonly nodePrn: string;
  readonly level: NodeLevel;
  readonly withRole: boolean;
  readonly canSearchAll: boolean;
  readonly action: FormAction;
  readonly search: UserPickerProps['search'];
  readonly lookup: UserPickerProps['lookup'];
}): ReactElement {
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
      <DialogTrigger asChild>
        <Button variant="primary">Add a member</Button>
      </DialogTrigger>
      <DialogContent
        closeDisabled={pending}
        onOpenAutoFocus={(event) => {
          // Radix would focus the user search, whose list opens on focus and covers "Enter a PRN". Focus the dialog itself.
          event.preventDefault();
          if (event.target instanceof HTMLElement) event.target.focus();
        }}
      >
        <DialogHeader>
          <DialogTitle>Add a member</DialogTitle>
        </DialogHeader>
        <AttachMembershipForm
          nodePrn={nodePrn}
          action={action}
          canSearchAll={canSearchAll}
          search={search}
          lookup={lookup}
          roleChoice={withRole ? { level } : null}
          onAdded={() => setOpen(false)}
          onPendingChange={setPending}
        />
      </DialogContent>
    </Dialog>
  );
}
