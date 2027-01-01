// SPDX-License-Identifier: Apache-2.0
//
// The form that adds a model, or edits one (SMA-1019 spec § 5.3). CLIENT component. It holds no
// result: the panel (./model-panel.tsx) runs the action and gives the failure back.
//
// NO DEFAULT VALUES for a new model: a guessed token limit or price can be wrong. An edit starts
// with the stored values. The name of a stored model is read only, and the form has no state field.
//
// TEXT INPUTS for the numbers. A number input changes or drops a value with a comma. A price stays
// the decimal text of the person. Before a submit, the form refuses a price with a comma and a token
// limit that is not a whole number. IAM checks all other rules.
//
// The "Supported API" select is in the form only for an OpenAI-family key (SMA-1030). IAM refuses a
// set value for any other key. For such a key, an edit of a model that has a value sends
// `unspecified` in a hidden input, and IAM clears the stored value. Without this, the value stays
// hidden in IAM and comes back if the provider of the key changes. A model with no value sends no
// field.
//
// A value that this build does not know (a newer IAM) has the choice "Keep the stored value". With it,
// the form sends no field for any key, so IAM keeps the stored value (SMA-996).
//
// The "Ask for usage in chat streams" checkbox is also in the form only for an OpenAI-family key
// (SMA-1155). An unchecked checkbox sends no field, and no field keeps the stored value in IAM. So
// the checkbox has no name, and a hidden input sends `true` or `false`. For another key, an edit of
// a model with the setting on sends `false`, as the select sends `unspecified`.
//
// The text fields are uncontrolled, and the submit handler stops the default submit, so React does
// not reset the form after an error. The selects and the checkbox are controlled.
//
// DURING A SAVE the text fields are read only, and the selects and the checkbox are disabled, because
// a later edit would be lost. The submit handler reads FormData before they are disabled.
'use client';

import { useId, useState, type ReactElement } from 'react';
import { Button, Field, Input, SubmitButton } from '@paigasus/ui';
import { ErrorReason } from '@paigasus/sdk/errors/types';
import { MODELS_COPY } from '../(console)/models/copy';
import { API_SUPPORT_LABEL, PROVIDER_LABEL, type ApiSupportName, type KeyRow, type ModelRowView, type WriteFailure } from '../(console)/models/view';
import { formMessage } from './error-copy';
import { FormError } from './form-error';
import { fieldOf, messageOf } from './panel-action';

type InputName =
  'name' | 'credentialId' | 'vendorModel' | 'maxOutputTokens' | 'contextWindowTokens' | 'priceInput' | 'priceOutput' | 'priceCacheRead' | 'priceCacheWrite' | 'apiSupport' | 'askStreamUsage';

/** `metadata.field` of IAM, and the input of the form that it names. */
const FIELDS: Readonly<Record<string, InputName>> = {
  name: 'name',
  credential_id: 'credentialId',
  vendor_model: 'vendorModel',
  max_output_tokens: 'maxOutputTokens',
  context_window_tokens: 'contextWindowTokens',
  'prices.input': 'priceInput',
  'prices.output': 'priceOutput',
  'prices.cache_read': 'priceCacheRead',
  'prices.cache_write': 'priceCacheWrite',
  api_support: 'apiSupport',
  ask_stream_usage: 'askStreamUsage',
};

/** The options of the "Supported API" select, in this order. */
const API_SUPPORTS: readonly ApiSupportName[] = ['chat_completions', 'responses', 'both'];

const TOKENS = ['maxOutputTokens', 'contextWindowTokens'] as const;

const PRICES = [
  { input: 'priceInput', key: 'input', label: MODELS_COPY.priceInputLabel },
  { input: 'priceOutput', key: 'output', label: MODELS_COPY.priceOutputLabel },
  { input: 'priceCacheRead', key: 'cacheRead', label: MODELS_COPY.priceCacheReadLabel },
  { input: 'priceCacheWrite', key: 'cacheWrite', label: MODELS_COPY.priceCacheWriteLabel },
] as const;

/** The texts of IAM's "this value is not valid" that say what the field accepts. */
const INVALID_VALUE: Partial<Record<InputName, string>> = {
  maxOutputTokens: MODELS_COPY.maxOutputRange,
  contextWindowTokens: MODELS_COPY.contextWindowRange,
  priceInput: MODELS_COPY.priceFormat,
  priceOutput: MODELS_COPY.priceFormat,
  priceCacheRead: MODELS_COPY.priceFormat,
  priceCacheWrite: MODELS_COPY.priceFormat,
};

type FieldErrors = Partial<Record<InputName, string>>;

/** The errors that the form finds itself. */
function localErrors(form: FormData): FieldErrors {
  const errors: FieldErrors = {};
  const text = (name: InputName): string => {
    const value = form.get(name);
    return typeof value === 'string' ? value.trim() : '';
  };
  for (const name of TOKENS) {
    const value = text(name);
    if (!/^[0-9]+$/.test(value)) errors[name] = MODELS_COPY.wholeNumber;
    // Ten digits and more do not fit the request. The number is whole, so the text is the range.
    else if (value.length > 9) errors[name] = INVALID_VALUE[name]!;
  }
  for (const { input } of PRICES) if (text(input).includes(',')) errors[input] = MODELS_COPY.usePoint;
  return errors;
}

export type ModelFormProps = {
  readonly scopePrn: string;
  /** The model to edit, or null for a new model. */
  readonly target: ModelRowView | null;
  /** The keys of this level. */
  readonly keys: readonly KeyRow[];
  readonly busy: boolean;
  /** True while the save of this form runs. */
  readonly saving?: boolean;
  readonly failure: WriteFailure | null;
  readonly onSubmit: (form: FormData) => void;
  /** A try to save, also one that a field check then stops. */
  readonly onTrySave?: () => void;
  readonly onCancel: () => void;
};

export function ModelForm({ scopePrn, target, keys, busy, saving = false, failure, onSubmit, onTrySave, onCancel }: ModelFormProps): ReactElement {
  const id = useId();
  const [local, setLocal] = useState<FieldErrors>({});
  // Controlled, so the choice survives a new key list. A key that is not in the list gives no choice.
  const [credentialId, setCredentialId] = useState(target?.keyId ?? '');
  // Controlled, because a key that is not of the OpenAI family removes the select from the form.
  // 'keep' is only for a stored value that this build does not know.
  const unknownStored = target?.apiSupportUnknown === true;
  const [apiSupport, setApiSupport] = useState<ApiSupportName | 'keep'>(unknownStored ? 'keep' : (target?.apiSupport ?? 'both'));
  // Controlled for the same reason: the checkbox is in the form only for an OpenAI-family key.
  const [askUsage, setAskUsage] = useState(target?.askStreamUsage ?? false);
  const title = target === null ? MODELS_COPY.addModel : `${MODELS_COPY.editModel} "${target.name}"`;
  const at = fieldOf(failure, FIELDS);
  const provider = keys.find((key) => key.id === credentialId)?.provider;
  const openaiFamily = provider === 'openai' || provider === 'openai-compatible';

  const errorAt = (name: InputName): { readonly error?: string } => {
    const own = local[name];
    if (own !== undefined) return { error: own };
    if (failure === null || at !== name) return {};
    const invalid = failure.error.reason === ErrorReason.MODEL_FIELD_INVALID ? INVALID_VALUE[name] : undefined;
    return { error: invalid ?? formMessage(failure.error) };
  };

  const askUsageError = errorAt('askStreamUsage').error;
  const askUsageHelpId = `${id}-ask-usage-help`;
  const askUsageErrorId = `${id}-ask-usage-error`;

  return (
    <form
      aria-label={title}
      className="border-input rounded-pgs flex max-w-md flex-col gap-3 border p-3"
      onSubmit={(event) => {
        event.preventDefault();
        const form = new FormData(event.currentTarget);
        const errors = localErrors(form);
        setLocal(errors);
        if (Object.keys(errors).length === 0) onSubmit(form);
      }}
    >
      <h3 className="text-sm font-medium break-all">{title}</h3>
      <input type="hidden" name="scopePrn" value={scopePrn} />
      {target === null ? null : <input type="hidden" name="modelId" value={target.id} />}
      <Field label={MODELS_COPY.nameLabel} htmlFor={`${id}-name`} {...errorAt('name')}>
        <Input name="name" required autoComplete="off" readOnly={target !== null || busy} defaultValue={target?.name ?? ''} />
      </Field>
      <Field label={MODELS_COPY.modelKeyLabel} htmlFor={`${id}-key`} {...errorAt('credentialId')}>
        <select
          name="credentialId"
          required
          disabled={busy}
          value={keys.some((key) => key.id === credentialId) ? credentialId : ''}
          onChange={(event) => {
            setCredentialId(event.currentTarget.value);
          }}
          className="border-input rounded-pgs border px-2 py-1 text-sm"
        >
          <option value="">{MODELS_COPY.selectKey}</option>
          {keys.map((key) => (
            <option key={key.id} value={key.id}>
              {MODELS_COPY.keyOption(key.name, PROVIDER_LABEL[key.provider], key.active)}
            </option>
          ))}
        </select>
      </Field>
      {openaiFamily ? (
        <Field label={MODELS_COPY.apiSupportLabel} htmlFor={`${id}-api-support`} description={MODELS_COPY.apiSupportHelp} {...errorAt('apiSupport')}>
          <select
            // With no name, FormData has no field, and IAM keeps the stored value.
            {...(apiSupport === 'keep' ? {} : { name: 'apiSupport' })}
            disabled={busy}
            value={apiSupport}
            onChange={(event) => {
              // The options are API_SUPPORTS and 'keep', so the value is one of them.
              setApiSupport(event.currentTarget.value as ApiSupportName | 'keep');
            }}
            className="border-input rounded-pgs border px-2 py-1 text-sm"
          >
            {unknownStored ? <option value="keep">{MODELS_COPY.apiSupportKeep}</option> : null}
            {API_SUPPORTS.map((value) => (
              <option key={value} value={value}>
                {API_SUPPORT_LABEL[value]}
              </option>
            ))}
          </select>
        </Field>
      ) : provider !== undefined && target !== null && target.apiSupport !== null ? (
        <input type="hidden" name="apiSupport" value="unspecified" />
      ) : null}
      {openaiFamily ? (
        <div className="flex flex-col gap-1.5 text-sm">
          <label className="flex items-center gap-2">
            <input
              type="checkbox"
              disabled={busy}
              checked={askUsage}
              aria-describedby={askUsageError === undefined ? askUsageHelpId : `${askUsageHelpId} ${askUsageErrorId}`}
              {...(askUsageError === undefined ? {} : { 'aria-invalid': true })}
              onChange={(event) => {
                setAskUsage(event.currentTarget.checked);
              }}
            />
            {MODELS_COPY.askUsageLabel}
          </label>
          <p id={askUsageHelpId} className="text-muted-foreground">
            {MODELS_COPY.askUsageHelp}
          </p>
          {askUsageError === undefined ? null : (
            <p id={askUsageErrorId} className="text-destructive">
              {askUsageError}
            </p>
          )}
          <input type="hidden" name="askStreamUsage" value={askUsage ? 'true' : 'false'} />
        </div>
      ) : provider !== undefined && target?.askStreamUsage === true ? (
        <input type="hidden" name="askStreamUsage" value="false" />
      ) : null}
      <Field label={MODELS_COPY.vendorModelLabel} htmlFor={`${id}-vendor-model`} description={MODELS_COPY.vendorModelHelp} {...errorAt('vendorModel')}>
        <Input name="vendorModel" required autoComplete="off" readOnly={busy} defaultValue={target?.vendorModel ?? ''} />
      </Field>
      <Field label={MODELS_COPY.maxOutputLabel} htmlFor={`${id}-max-output`} description={MODELS_COPY.maxOutputHelp} {...errorAt('maxOutputTokens')}>
        <Input name="maxOutputTokens" required inputMode="numeric" autoComplete="off" readOnly={busy} defaultValue={target === null ? '' : String(target.maxOutputTokens)} />
      </Field>
      <Field label={MODELS_COPY.contextWindowLabel} htmlFor={`${id}-context-window`} description={MODELS_COPY.contextWindowHelp} {...errorAt('contextWindowTokens')}>
        <Input name="contextWindowTokens" required inputMode="numeric" autoComplete="off" readOnly={busy} defaultValue={target === null ? '' : String(target.contextWindowTokens)} />
      </Field>
      <fieldset className="flex flex-col gap-3">
        <legend className="text-muted-foreground mb-2 text-sm">{MODELS_COPY.pricesLegend}</legend>
        {PRICES.map(({ input, key, label }) => (
          <Field key={input} label={label} htmlFor={`${id}-${input}`} {...errorAt(input)}>
            <Input name={input} inputMode="decimal" autoComplete="off" readOnly={busy} defaultValue={target?.prices[key] ?? ''} />
          </Field>
        ))}
      </fieldset>
      <div className="flex flex-wrap gap-2">
        <SubmitButton
          disabled={busy}
          pending={saving}
          onClick={() => {
            setLocal({});
            onTrySave?.();
          }}
        >
          {MODELS_COPY.save}
        </SubmitButton>
        <Button disabled={busy} onClick={onCancel}>
          {MODELS_COPY.cancel}
        </Button>
      </div>
      {failure === null || at !== undefined ? null : (
        <div tabIndex={-1} data-form-message>
          <FormError error={failure.error} message={messageOf(failure)} />
        </div>
      )}
    </form>
  );
}
