// SPDX-License-Identifier: Apache-2.0
//
// The fields and the messages of the register form and of the edit form of an external agent (SMA-1041).
// No state and no effect: external-agent-form.tsx owns them, so a test renders this with
// renderToStaticMarkup. The rules of create-agent-view.tsx hold: no `action`, no `name`, `aria-required`,
// and a field error that the live region says too.
import type { ReactElement } from 'react';
import { Field, Input, Link, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import type { ExternalAgentFields, ExternalField } from '../(console)/orgs/[org]/agents/external/external-state';
import { PRESENTATION_COPY } from './error-copy';
import { CorrelationReference, SignInAgain } from './error-reference';
import { EXTERNAL_FIELD_IDS, EXTERNAL_MESSAGE_ID, type ExternalFormResult } from './external-agent-submit';
import { EXTERNAL_FAILURE_COPY, EXTERNAL_FIELD_COPY, EXTERNAL_FORM_COPY, externalFailureText } from './external-copy';

export type ExternalFormValues = ExternalAgentFields & { readonly label: string };

export type ExternalAgentFormViewProps = {
  readonly mode: 'register' | 'edit';
  /** Cancel, and the link after a lost answer: the list, or the page of the agent. */
  readonly backHref: string;
  /** This page, for the sign-in link. */
  readonly returnTo: string;
  readonly values: ExternalFormValues;
  readonly outcome: ExternalFormResult | null;
  readonly busy: boolean;
  readonly hydrated: boolean;
  readonly onChange: (change: Partial<ExternalFormValues>) => void;
  readonly onSubmit: () => void;
};

const ENTRY_ERROR_ID = 'external-agent-entry-error';
const ENTRY_HINT_ID = 'external-agent-entry-hint';

function Message({ mode, outcome, backHref, returnTo }: Pick<ExternalAgentFormViewProps, 'mode' | 'outcome' | 'backHref' | 'returnTo'>): ReactElement | null {
  if (outcome === null || outcome.kind === 'saved') return null;
  if (outcome.kind === 'invalid') {
    if (outcome.field !== null) return <p className="sr-only">{EXTERNAL_FIELD_COPY[outcome.field]}</p>;
    return <p>{PRESENTATION_COPY['invalid-input'].title}</p>;
  }
  if (outcome.kind === 'relogin') {
    return (
      <>
        <p>
          {PRESENTATION_COPY.relogin.title}. {PRESENTATION_COPY.relogin.body}
        </p>
        {/* A new tab, so the typed values stay in this one. */}
        <SignInAgain returnTo={returnTo} newTab />
      </>
    );
  }
  const register = mode === 'register';
  return (
    <>
      {/* A taken label shows at its field, so here it is only for a screen reader. */}
      <p {...(outcome.failure === 'name-taken' ? { className: 'sr-only' } : {})}>{externalFailureText(outcome, register ? EXTERNAL_FORM_COPY.registerUnknown : EXTERNAL_FORM_COPY.editUnknown)}</p>
      {outcome.failure === 'unknown' ? (
        <Link prefetch={false} href={backHref} className="underline">
          {register ? EXTERNAL_FORM_COPY.registerCheck : EXTERNAL_FORM_COPY.editCheck}
        </Link>
      ) : null}
      <CorrelationReference id={outcome.correlationId} />
    </>
  );
}

export function ExternalAgentFormView(props: ExternalAgentFormViewProps): ReactElement {
  const { values, outcome, mode } = props;
  const errorOf = (field: ExternalField): { error?: string } => (outcome?.kind === 'invalid' && outcome.field === field ? { error: EXTERNAL_FIELD_COPY[field] } : {});
  const labelError = outcome?.kind === 'failure' && outcome.failure === 'name-taken' ? { error: EXTERNAL_FAILURE_COPY['name-taken'] } : errorOf('label');
  const entryError = errorOf('entryPaths').error;
  return (
    <form
      className="flex max-w-xl flex-col gap-4"
      data-testid="external-agent-form"
      noValidate
      onSubmit={(event) => {
        event.preventDefault();
        props.onSubmit();
      }}
    >
      {mode === 'edit' ? null : (
        <Field label="Label" htmlFor={EXTERNAL_FIELD_IDS.label} description={EXTERNAL_FORM_COPY.labelHint} {...labelError}>
          <Input
            value={values.label}
            autoComplete="off"
            autoCapitalize="off"
            spellCheck={false}
            // The answer can say that this label is taken, so the label stays as it was sent.
            readOnly={props.busy}
            aria-required="true"
            onChange={(event) => {
              props.onChange({ label: event.currentTarget.value });
            }}
          />
        </Field>
      )}
      <div className="flex flex-col gap-1.5 text-sm">
        <span className="font-medium">Protocol</span>
        {/* One value in the first version, so there is nothing to select. */}
        <span>AG-UI</span>
      </div>
      <Field label="URL" htmlFor={EXTERNAL_FIELD_IDS.url} description={EXTERNAL_FORM_COPY.urlHint} {...errorOf('url')}>
        <Input
          value={values.url}
          // Not type="url": the browser would trim and check the text in its own way.
          inputMode="url"
          autoComplete="off"
          autoCapitalize="off"
          spellCheck={false}
          readOnly={props.busy}
          aria-required="true"
          onChange={(event) => {
            props.onChange({ url: event.currentTarget.value });
          }}
        />
      </Field>
      <Field label="Description (optional)" htmlFor={EXTERNAL_FIELD_IDS.description} {...errorOf('description')}>
        <Input
          value={values.description}
          autoComplete="off"
          readOnly={props.busy}
          onChange={(event) => {
            props.onChange({ description: event.currentTarget.value });
          }}
        />
      </Field>
      <fieldset className="flex flex-col gap-1.5">
        <legend className="mb-1.5 text-sm font-medium">{EXTERNAL_FORM_COPY.entryLegend}</legend>
        <label className="flex items-center gap-2 text-sm">
          <input
            id={EXTERNAL_FIELD_IDS.entryPaths}
            type="checkbox"
            // Not `disabled`: the element must take the focus when the answer names this field.
            aria-disabled={props.busy}
            checked={values.entryPaths.includes('interactive')}
            aria-describedby={entryError === undefined ? ENTRY_HINT_ID : `${ENTRY_HINT_ID} ${ENTRY_ERROR_ID}`}
            {...(entryError === undefined ? {} : { 'aria-invalid': true })}
            onChange={(event) => {
              // Only `interactive` changes: another entry path of the agent stays.
              const others = values.entryPaths.filter((name) => name !== 'interactive');
              props.onChange({ entryPaths: event.currentTarget.checked ? ['interactive', ...others] : others });
            }}
          />
          {EXTERNAL_FORM_COPY.interactive}
        </label>
        <p id={ENTRY_HINT_ID} className="text-muted-foreground text-sm">
          {EXTERNAL_FORM_COPY.entryHint}
        </p>
        {entryError === undefined ? null : (
          <p id={ENTRY_ERROR_ID} className="text-destructive text-sm">
            {entryError}
          </p>
        )}
      </fieldset>
      <label className="flex items-center gap-2 text-sm">
        <input
          type="checkbox"
          aria-disabled={props.busy}
          checked={values.allowSystemMessages}
          onChange={(event) => {
            props.onChange({ allowSystemMessages: event.currentTarget.checked });
          }}
        />
        {EXTERNAL_FORM_COPY.systemMessages}
      </label>
      <Field label="Health path (optional)" htmlFor={EXTERNAL_FIELD_IDS.healthPath} description={EXTERNAL_FORM_COPY.healthHint} {...errorOf('healthPath')}>
        <Input
          value={values.healthPath}
          autoComplete="off"
          autoCapitalize="off"
          spellCheck={false}
          readOnly={props.busy}
          onChange={(event) => {
            props.onChange({ healthPath: event.currentTarget.value });
          }}
        />
      </Field>
      {/* Always mounted, so a screen reader announces the text that comes into it. */}
      <div id={EXTERNAL_MESSAGE_ID} tabIndex={-1} role="alert">
        <Message mode={mode} outcome={outcome} backHref={props.backHref} returnTo={props.returnTo} />
      </div>
      <div className="flex items-center gap-2">
        <Link prefetch={false} href={props.backHref} className={`${SECONDARY_BUTTON_CLASS} inline-block`}>
          Cancel
        </Link>
        <button type="submit" className={PRIMARY_BUTTON_CLASS} disabled={!props.hydrated || props.busy}>
          {mode === 'register' ? 'Register agent' : 'Save changes'}
        </button>
      </div>
    </form>
  );
}
