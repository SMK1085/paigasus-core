// SPDX-License-Identifier: Apache-2.0
'use client';

import { useState, type ReactElement } from 'react';
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogTrigger, PRIMARY_BUTTON_CLASS } from '@paigasus/ui';
import type { FormAction } from '@paigasus/console-core';
import { AttachMembershipForm } from '../../../_components/membership-form';
import type { UserPickerProps } from '../../../_components/user-picker';
import type { NodeLevel } from './roles';

/**
 * The "Add a member" button and its dialog (SMA-931 spec § 7.4). The dialog is controlled and closes when the
 * action succeeds. `MembersView` renders it at a fixed place, so its result stays mounted through a revalidation.
 */
export function AddMemberDialog({
  nodePrn,
  level,
  withRole,
  canSearchAll,
  action,
  invite = null,
  search,
  lookup,
}: {
  readonly nodePrn: string;
  readonly level: NodeLevel;
  readonly withRole: boolean;
  readonly canSearchAll: boolean;
  readonly action: FormAction;
  /** Set: the form offers an invite after a lookup miss (SMA-930). The page sets it with `view.add.invite`. */
  readonly invite?: FormAction | null;
  readonly search: UserPickerProps['search'];
  readonly lookup: UserPickerProps['lookup'];
}): ReactElement {
  const [open, setOpen] = useState(false);
  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogTrigger className={PRIMARY_BUTTON_CLASS}>Add a member</DialogTrigger>
      <DialogContent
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
          invite={invite}
          canSearchAll={canSearchAll}
          search={search}
          lookup={lookup}
          roleChoice={withRole ? { level } : null}
          onAdded={() => setOpen(false)}
        />
      </DialogContent>
    </Dialog>
  );
}
