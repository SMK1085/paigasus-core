// SPDX-License-Identifier: Apache-2.0
//
// The fields and the messages of the register form and of the edit form of an external agent (SMA-1041).
// No state and no effect: external-agent-form.tsx owns them, so a test renders this with
// renderToStaticMarkup. The rules of create-agent-view.tsx hold: no `action`, no `name`, `aria-required`,
// and a field error that the live region says too.
import type { ReactElement } from 'react';
import { Button, Field, Input, Link, SECONDARY_BUTTON_CLASS, SubmitButton } from '@paigasus/ui';
import type { ExternalAgentFields, ExternalFailure, ExternalField } from '../(console)/orgs/[org]/agents/external/external-state';
import { PRESENTATION_COPY } from './error-copy';
import { CorrelationReference, SignInAgain } from './error-reference';
import { EXTERNAL_FIELD_IDS, EXTERNAL_MESSAGE_ID, isPlainHttp, type CredentialChoice, type ExternalFormResult } from './external-agent-submit';
import { EXTERNAL_CREDENTIAL_COPY, EXTERNAL_FAILURE_COPY, EXTERNAL_FORM_COPY, externalFailureText, externalInvalidText } from './external-copy';
import { ExternalCredentialField } from './external-credential-field';

export type ExternalFormValues = ExternalAgentFields & { readonly label: string };

/** What the form says and asks about the credential (SMA-1045). It never holds the credential. */
export type CredentialPart =
  /** The edit form, and no choice is necessary. */
  | { readonly kind: 'none' }
  /** The register form, and the host cannot store a credential. */
  | { readonly kind: 'not-configured' }
  /** The register form. */
  | { readonly kind: 'field' }
  /** The edit form with a new URL. `choice` is null until the admin decides. */
  | { readonly kind: 'choice'; readonly choice: CredentialChoice | null; readonly canSet: boolean };

export type ExternalAgentFormViewProps = {
  readonly mode: 'register' | 'edit';
  /** Cancel, and the link after a lost answer: the list, or the page of the agent. */
  readonly backHref: string;
  /** This page, for the sign-in link. */
  readonly returnTo: string;
  readonly values: ExternalFormValues;
  readonly outcome: ExternalFormResult | null;
  /** The last call had no answer. It shows when `outcome` is null or an owed credential. */
  readonly lost: ExternalFailure | null;
  readonly busy: boolean;
  readonly hydrated: boolean;
  /** The edit form, and the typed URL is not the URL of the agent. */
  readonly urlChange: boolean;
  readonly credential: CredentialPart;
  /** The last submit took the credential, and a second try can work. */
  readonly enterAgain: boolean;
  readonly onChange: (change: Partial<ExternalFormValues>) => void;
  readonly onChoice: (choice: CredentialChoice) => void;
  /** The user typed in the credential field. */
  readonly onCredentialInput: () => void;
  /** The admin selected to register with no credential. */
  readonly onRegisterWithout: () => void;
  readonly onSubmit: () => void;
};

const ENTRY_ERROR_ID = 'external-agent-entry-error';
const ENTRY_HINT_ID = 'external-agent-entry-hint';
const CHOICE_LEGEND_ID = `${EXTERNAL_FIELD_IDS.credentialChoice}-legend`;
const CHOICE_HINT_ID = `${EXTERNAL_FIELD_IDS.credentialChoice}-hint`;
const CHOICE_SETUP_ID = `${EXTERNAL_FIELD_IDS.credentialChoice}-setup`;
const CHOICE_REMOVE_ID = `${EXTERNAL_FIELD_IDS.credentialChoice}-remove-hint`;
const CHOICE_ERROR_ID = `${EXTERNAL_FIELD_IDS.credentialChoice}-error`;

function Message({ mode, outcome, backHref, returnTo }: Pick<ExternalAgentFormViewProps, 'mode' | 'outcome' | 'backHref' | 'returnTo'>): ReactElement | null {
  if (outcome === null || outcome.kind === 'saved' || outcome.kind === 'credential-owed') return null;
  if (outcome.kind === 'invalid') {
    // The text of a field shows at the field, so here it is only for a screen reader.
    return <p {...(outcome.field === null ? {} : { className: 'sr-only' })}>{externalInvalidText(outcome)}</p>;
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

type ChoiceProps = Pick<ExternalAgentFormViewProps, 'busy' | 'onChoice'> & Omit<Extract<CredentialPart, { kind: 'choice' }>, 'kind'> & { readonly error?: string };

/**
 * What happens to the stored credential. No radio button has a `name`, as each control of this form, so the
 * browser does not make a group of them: the fieldset has the role, and each radio button is a Tab stop.
 */
function CredentialChoiceGroup({ busy, choice, canSet, error, onChoice }: ChoiceProps): ReactElement {
  const options: readonly (readonly [CredentialChoice, string])[] = [...(canSet ? ([['new', EXTERNAL_CREDENTIAL_COPY.choiceNew]] as const) : []), ['remove', EXTERNAL_CREDENTIAL_COPY.choiceRemove]];
  const describedBy = [CHOICE_HINT_ID, ...(canSet ? [] : [CHOICE_SETUP_ID]), ...(error === undefined ? [] : [CHOICE_ERROR_ID])].join(' ');
  return (
    <fieldset
      role="radiogroup"
      className="flex flex-col gap-1.5"
      aria-labelledby={CHOICE_LEGEND_ID}
      aria-describedby={describedBy}
      aria-required="true"
      {...(error === undefined ? {} : { 'aria-invalid': true })}
    >
      <legend id={CHOICE_LEGEND_ID} className="mb-1.5 text-sm font-medium">
        {EXTERNAL_CREDENTIAL_COPY.choiceLegend}
      </legend>
      <p id={CHOICE_HINT_ID} className="text-muted-foreground text-sm">
        {EXTERNAL_CREDENTIAL_COPY.choiceHint}
      </p>
      {canSet ? null : (
        <p id={CHOICE_SETUP_ID} className="text-muted-foreground text-sm">
          {EXTERNAL_CREDENTIAL_COPY.notConfigured}
        </p>
      )}
      {options.map(([name, text], index) => (
        <label key={name} className="flex items-center gap-2 text-sm">
          <input
            type="radio"
            // The first one gets the focus when the choice is missing.
            {...(index === 0 ? { id: EXTERNAL_FIELD_IDS.credentialChoice } : {})}
            // Not `disabled`, as the checkboxes below.
            aria-disabled={busy}
            checked={choice === name}
            {...(name === 'remove' && choice === 'remove' ? { 'aria-describedby': CHOICE_REMOVE_ID } : {})}
            onChange={() => {
              onChoice(name);
            }}
          />
          {text}
        </label>
      ))}
      {choice === 'remove' ? (
        <p id={CHOICE_REMOVE_ID} className="text-muted-foreground text-sm">
          {EXTERNAL_CREDENTIAL_COPY.choiceRemoveHint}
        </p>
      ) : null}
      {error === undefined ? null : (
        <p id={CHOICE_ERROR_ID} className="text-destructive text-sm">
          {error}
        </p>
      )}
    </fieldset>
  );
}

export function ExternalAgentFormView(props: ExternalAgentFormViewProps): ReactElement {
  const { values, outcome, mode, credential } = props;
  const errorOf = (field: ExternalField): { error?: string } => (outcome?.kind === 'invalid' && outcome.field === field ? { error: externalInvalidText(outcome) } : {});
  const labelError = outcome?.kind === 'failure' && outcome.failure === 'name-taken' ? { error: EXTERNAL_FAILURE_COPY['name-taken'] } : errorOf('label');
  const owed = outcome?.kind === 'credential-owed';
  const entryError = errorOf('entryPaths').error;
  const isNew = credential.kind === 'choice' && credential.canSet && credential.choice === 'new';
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
      <Field
        label="URL"
        htmlFor={EXTERNAL_FIELD_IDS.url}
        description={props.urlChange ? `${EXTERNAL_FORM_COPY.urlHint} ${EXTERNAL_FORM_COPY.urlChange}` : EXTERNAL_FORM_COPY.urlHint}
        {...errorOf('url')}
      >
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
      {credential.kind === 'not-configured' ? <p className="text-muted-foreground text-sm">{EXTERNAL_CREDENTIAL_COPY.notConfigured}</p> : null}
      {credential.kind === 'choice' ? (
        <CredentialChoiceGroup busy={props.busy} choice={credential.choice} canSet={credential.canSet} onChoice={props.onChoice} {...errorOf('credentialChoice')} />
      ) : null}
      {/* Only after hydration, so the server markup has no field that a browser can fill. */}
      {props.hydrated && (credential.kind === 'field' || isNew) ? (
        <ExternalCredentialField
          label={isNew ? EXTERNAL_CREDENTIAL_COPY.newLabel : EXTERNAL_CREDENTIAL_COPY.optionalLabel}
          required={isNew}
          busy={props.busy}
          plainHttp={isPlainHttp(values.url)}
          enterAgain={props.enterAgain}
          onInput={props.onCredentialInput}
          {...(owed ? { error: EXTERNAL_CREDENTIAL_COPY.owed } : errorOf('credential'))}
        />
      ) : null}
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
        {owed ? <p className="sr-only">{EXTERNAL_CREDENTIAL_COPY.owed}</p> : null}
        {/* Not while a call runs, so a screen reader announces an equal answer again. */}
        <Message mode={mode} outcome={outcome === null || owed ? (props.busy ? null : props.lost) : outcome} backHref={props.backHref} returnTo={props.returnTo} />
      </div>
      <div className="flex items-center gap-2">
        <Link prefetch={false} href={props.backHref} className={`${SECONDARY_BUTTON_CLASS} inline-block`}>
          Cancel
        </Link>
        <SubmitButton pending={props.busy} disabled={!props.hydrated}>
          {mode === 'register' ? 'Register agent' : 'Save changes'}
        </SubmitButton>
        {owed ? (
          // type="button" is the default, so Enter in a field never selects it.
          <Button data-testid="external-register-without-credential" disabled={props.busy} onClick={props.onRegisterWithout}>
            {EXTERNAL_CREDENTIAL_COPY.registerWithout}
          </Button>
        ) : null}
      </div>
    </form>
  );
}
