// SPDX-License-Identifier: Apache-2.0
//
// The form that adds a vendor key, or replaces one (SMA-1019 spec § 5.3). CLIENT component. It holds
// no result: the panel (./key-panel.tsx) runs the action and gives the failure back.
//
// THE KEY FIELD. It is a password field that the console never fills. The field and the submit button
// exist only after hydration: without them, the Enter key cannot send a key in a URL before
// hydration. The field is uncontrolled, and the submit handler empties it, so it is empty after an
// error. The other fields keep their values: the handler stops the default submit, so React does
// not reset the form.
//
// DURING A SAVE the text fields are read only and the select is disabled, because a later edit would
// be lost. Not `disabled` for a text field: it keeps the focus and stays in FormData. The submit
// handler reads FormData before the select is disabled.
'use client';

import { useId, useState, type ReactElement } from 'react';
import { Button, Field, Input, SubmitButton, useHydrated } from '@paigasus/ui';
import { MODELS_COPY } from '../(console)/models/copy';
import { PROVIDER_LABEL, type KeyFailure, type KeyRow, type ProviderName } from '../(console)/models/view';
import { formMessage } from './error-copy';
import { FormError } from './form-error';
import { fieldOf, messageOf } from './panel-action';

const PROVIDERS: readonly ProviderName[] = ['anthropic', 'openai', 'openai-compatible'];

/** `metadata.field` of IAM, and the input of the form that it names. */
const FIELDS: Readonly<Record<string, 'name' | 'provider' | 'baseUrl' | 'secret'>> = { name: 'name', provider: 'provider', base_url: 'baseUrl', secret: 'secret' };

export type KeyFormProps = {
  readonly scopePrn: string;
  /** The key to replace, or null for a new key. */
  readonly target: KeyRow | null;
  readonly busy: boolean;
  /** True while the save of this form runs. */
  readonly saving?: boolean;
  readonly failure: KeyFailure | null;
  readonly onSubmit: (form: FormData) => void;
  /** A try to save, also one that a field check of the browser then stops. */
  readonly onTrySave?: () => void;
  readonly onCancel: () => void;
};

export function KeyForm({ scopePrn, target, busy, saving = false, failure, onSubmit, onTrySave, onCancel }: KeyFormProps): ReactElement {
  const id = useId();
  const hydrated = useHydrated();
  const [provider, setProvider] = useState<string>(target === null ? 'anthropic' : target.provider === 'unknown' ? '' : target.provider);
  const title = target === null ? MODELS_COPY.addKey : `${MODELS_COPY.replaceKey} "${target.name}"`;

  // A field of IAM puts the text at that input. An unknown result has its own text below.
  const at = fieldOf(failure, FIELDS);
  // The name of a stored key has no input, so its text goes below the form.
  const fieldWithInput = at === 'name' && target !== null ? undefined : at;
  const errorAt = (name: string): { readonly error?: string } => (failure !== null && fieldWithInput === name ? { error: formMessage(failure.error) } : {});

  return (
    <form
      aria-label={title}
      className="border-input rounded-pgs flex max-w-md flex-col gap-3 border p-3"
      onSubmit={(event) => {
        event.preventDefault();
        const form = event.currentTarget;
        onSubmit(new FormData(form));
        const secret = form.elements.namedItem('secret');
        if (secret instanceof HTMLInputElement) secret.value = '';
      }}
    >
      <h3 className="text-sm font-medium break-all">{title}</h3>
      <input type="hidden" name="scopePrn" value={scopePrn} />
      {target === null ? (
        <Field label={MODELS_COPY.nameLabel} htmlFor={`${id}-name`} {...errorAt('name')}>
          <Input name="name" required autoComplete="off" readOnly={busy} />
        </Field>
      ) : (
        <>
          <input type="hidden" name="keyId" value={target.id} />
          <input type="hidden" name="name" value={target.name} />
        </>
      )}
      <Field label={MODELS_COPY.providerLabel} htmlFor={`${id}-provider`} {...errorAt('provider')}>
        <select
          name="provider"
          required
          disabled={busy}
          value={provider}
          onChange={(event) => {
            setProvider(event.currentTarget.value);
          }}
          className="border-input rounded-pgs border px-2 py-1 text-sm"
        >
          {provider === '' ? <option value="">{MODELS_COPY.selectProvider}</option> : null}
          {PROVIDERS.map((name) => (
            <option key={name} value={name}>
              {PROVIDER_LABEL[name]}
            </option>
          ))}
        </select>
      </Field>
      <Field
        label={MODELS_COPY.baseUrlLabel}
        htmlFor={`${id}-base-url`}
        description={target === null ? MODELS_COPY.baseUrlHelp : `${MODELS_COPY.baseUrlHelp} ${MODELS_COPY.baseUrlClearHelp}`}
        {...errorAt('baseUrl')}
      >
        <Input name="baseUrl" type="text" inputMode="url" required={provider === 'openai-compatible'} autoComplete="off" readOnly={busy} defaultValue={target?.baseUrl ?? ''} />
      </Field>
      {hydrated ? (
        <Field label={MODELS_COPY.secretLabel} htmlFor={`${id}-secret`} {...errorAt('secret')}>
          {/* A browser ignores "off" on a password field. A saved password must not go to a vendor unseen. */}
          <Input name="secret" type="password" required autoComplete="new-password" data-1p-ignore="true" data-lpignore="true" data-bwignore="true" readOnly={busy} />
        </Field>
      ) : null}
      <div className="flex flex-wrap gap-2">
        {hydrated ? (
          <SubmitButton disabled={busy} pending={saving} onClick={onTrySave}>
            {MODELS_COPY.save}
          </SubmitButton>
        ) : null}
        <Button disabled={busy} onClick={onCancel}>
          {MODELS_COPY.cancel}
        </Button>
      </div>
      {failure === null || fieldWithInput !== undefined ? null : (
        <div tabIndex={-1} data-form-message>
          <FormError error={failure.error} message={messageOf(failure)} />
        </div>
      )}
    </form>
  );
}
