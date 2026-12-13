// SPDX-License-Identifier: Apache-2.0
'use client';

import { useState, type ReactElement } from 'react';
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogTrigger, PRIMARY_BUTTON_CLASS } from '@paigasus/ui';
import type { FormAction } from '@paigasus/console-core';
import { CreateForm } from '../../_components/create-form';

/**
 * The "Add organization" button and its dialog. The dialog is controlled and closes when the action succeeds.
 * The page renders it at a fixed place, so its result stays mounted through the revalidation.
 */
export function CreateOrganizationDialog({ action }: { readonly action: FormAction }): ReactElement {
  const [open, setOpen] = useState(false);
  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogTrigger className={PRIMARY_BUTTON_CLASS}>Add organization</DialogTrigger>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Add organization</DialogTitle>
        </DialogHeader>
        <CreateForm testId="create-organization" title="Create organization" submitLabel="Create" action={action} hideTitle onCreated={() => setOpen(false)} />
      </DialogContent>
    </Dialog>
  );
}
