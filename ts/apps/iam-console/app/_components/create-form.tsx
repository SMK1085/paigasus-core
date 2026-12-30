// SPDX-License-Identifier: Apache-2.0
'use client';

import { useActionState, useEffect, useId, useLayoutEffect, useRef, useState, type ReactElement } from 'react';
import { Field, Input, SubmitButton } from '@paigasus/ui';
// A TYPE import: verbatimModuleSyntax erases it, so no server-only module reaches the client bundle.
import type { ActionState } from '@paigasus/console-core';
import { FormError } from './form-error';

/**
 * The one "create" form of the tenancy screens: a slug, a name and a submit button (spec § 5.3).
 * It sits in a dialog, which shows the title and sets the width. `title` is the accessible name of the form.
 * A page renders it only when mayI() allowed it. The Server Action it posts to never asks mayI():
 * IAM decides (spec § 6.3). `hidden` carries the parent PRN.
 *
 * THE INPUTS ARE CONTROLLED, as in rename-form.tsx: React 19 resets a form before every action, so a
 * refused create keeps the typed values. They are read-only while the action runs.
 */
export type CreateFormProps = {
  readonly testId: string;
  readonly title: string;
  readonly submitLabel: string;
  readonly action: (previous: ActionState, form: FormData) => Promise<ActionState>;
  readonly hidden?: Readonly<Record<string, string>>;
  /** Called once per `{ ok: true }` result. */
  readonly onCreated?: () => void;
  /** Called when a submit starts and when it ends. The dialog stays open while it is pending. */
  readonly onPendingChange?: (pending: boolean) => void;
};

export function CreateForm({ testId, title, submitLabel, action, hidden = {}, onCreated, onPendingChange }: CreateFormProps): ReactElement {
  const [state, formAction, pending] = useActionState(action, null);
  const id = useId();
  const [slug, setSlug] = useState('');
  const [name, setName] = useState('');
  // A layout effect runs in the commit that shows the result, so the dialog and the result change together. With
  // a passive effect, the error shows first while the dialog is still pending: it refuses Escape and Close.
  useLayoutEffect(() => {
    onPendingChange?.(pending);
  }, [pending, onPendingChange]);
  // React 19 resets a form before every action, so the result is read from the state, once per result object.
  const handledRef = useRef<unknown>(null);
  const onCreatedRef = useRef(onCreated);
  useEffect(() => {
    onCreatedRef.current = onCreated;
  });
  useEffect(() => {
    if (state?.ok === true && handledRef.current !== state) {
      handledRef.current = state;
      onCreatedRef.current?.();
    }
  }, [state]);
  return (
    <form action={formAction} aria-label={title} data-testid={testId} className="flex flex-col gap-3">
      {Object.entries(hidden).map(([name, value]) => (
        <input key={name} type="hidden" name={name} value={value} />
      ))}
      <Field label="Slug" htmlFor={`${id}-slug`}>
        <Input name="slug" required autoComplete="off" readOnly={pending} value={slug} onChange={(event) => setSlug(event.target.value)} />
      </Field>
      <Field label="Name" htmlFor={`${id}-name`}>
        <Input name="name" required autoComplete="off" readOnly={pending} value={name} onChange={(event) => setName(event.target.value)} />
      </Field>
      <SubmitButton disabled={pending}>{submitLabel}</SubmitButton>
      <div data-testid={`${testId}-error`} className="empty:hidden">
        <FormError error={state?.ok === false ? state.error : null} />
      </div>
    </form>
  );
}
