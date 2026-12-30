// SPDX-License-Identifier: Apache-2.0
'use client';

import { useActionState, useState, useTransition, type ReactElement } from 'react';
import { Button, ConfirmDialog, SubmitButton } from '@paigasus/ui';
import type { FormAction } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { FormError } from './form-error';
import { unknownResultMessage, unreachedError } from './unreached';

/**
 * The lifecycle controls of the Manage section (SMA-630 spec § 6.2). The section renders ONE of the
 * two, with `key` set to the lifecycle view, so no result and no open dialog passes from one to the
 * other. The page renders the section only for a node where mayI() allowed the transition; the Server
 * Action still asks IAM (spec § 6.3). The section shows the success (a toast), so these controls show
 * only their own error.
 */
export type LifecycleButtonProps = {
  readonly testId: string;
  readonly prn: string;
  readonly action: FormAction;
};

const ARCHIVE_EFFECT = 'Until you restore it, IAM refuses changes to it and to everything under it, and the AI Gateway refuses model calls for everything under it.';

/** The exact confirmation text (spec § 6.2). It names the AI Gateway effect (spec F10). */
export function archiveConfirmation(name: string): string {
  return `Archive ${name}? ${ARCHIVE_EFFECT}`;
}

/** One form, no confirmation: a restore starts traffic again, which is its purpose (spec § 10). */
export function RestoreButton({ testId, prn, action }: LifecycleButtonProps): ReactElement {
  const [state, formAction, pending] = useActionState(action, null);
  return (
    <form action={formAction} aria-label="Restore this item" data-testid={testId} className="flex flex-col gap-2">
      <input type="hidden" name="prn" value={prn} />
      <SubmitButton disabled={pending}>Restore</SubmitButton>
      <div data-testid={`${testId}-error`}>
        <FormError error={state?.ok === false ? state.error : null} />
      </div>
    </form>
  );
}

/**
 * A button and a confirm dialog. The dialog stays open until the answer arrives: a success closes it,
 * a refusal or an unknown result shows in it. After a successful archive the page renders again, and
 * the section replaces this component with RestoreButton. A refusal that changes the lifecycle view
 * also unmounts this component; the section's result region then shows the error.
 */
export function ArchiveButton({ testId, prn, name, action }: LifecycleButtonProps & { readonly name: string }): ReactElement {
  const [open, setOpen] = useState(false);
  const [error, setError] = useState<PaigasusError | null>(null);
  const [pending, startWork] = useTransition();

  function archive(): void {
    setError(null);
    const form = new FormData();
    form.set('prn', prn);
    // A state update after an `await` is not part of the transition. The second `startWork` makes the
    // refusal show in the commit that ends the pending state, so the dialog controls are enabled then.
    startWork(async () => {
      try {
        const state = await action(null, form);
        if (state?.ok === true) setOpen(false);
        else if (state !== null) startWork(() => setError(state.error));
      } catch {
        startWork(() => setError(unreachedError()));
      }
    });
  }

  return (
    <div data-testid={testId} className="flex flex-col gap-2">
      <ConfirmDialog
        open={open}
        onOpenChange={(next) => {
          if (next) setError(null);
          setOpen(next);
        }}
        trigger={<Button>Archive</Button>}
        title={`Archive ${name}?`}
        description={ARCHIVE_EFFECT}
        confirmLabel="Archive"
        pending={pending}
        error={
          <div data-testid={`${testId}-error`} className="empty:hidden">
            <FormError error={error} message={unknownResultMessage(error)} />
          </div>
        }
        onConfirm={archive}
      />
    </div>
  );
}
