// SPDX-License-Identifier: Apache-2.0
//
// The fields and the messages of the create form (SMA-1001). No state and no effect: create-agent-form.tsx
// owns them, so a test renders this with renderToStaticMarkup.
//
// The form has no `action`, and no control has a `name`: the values go to the Server Action as one plain
// argument, and a submit before hydration can put nothing into the URL. The disabled button blocks that
// submit, also for the Enter key.
//
// `aria-required` marks the required fields. `required` would start the validation of the browser.
//
// A field error is the description of its control, and the live region says it too: the focus can
// already be on that control, and then a screen reader would not read the description again.
import type { ReactElement } from 'react';
import { Field, Input, Link, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import type { AgentField, CreateAgentResult } from '../(console)/orgs/[org]/agents/setup-state';
import { FIELD_IDS, MESSAGE_ID } from './create-agent-submit';
import { PRESENTATION_COPY } from './error-copy';
import { CorrelationReference, SignInAgain } from './error-reference';
import { CHECK_LIST_LINK, CREATE_FAILURE_COPY, CREATE_FIELD_COPY, TIMER_TOOLS_RULE } from './setup-copy';

export type CreateAgentValues = {
  readonly name: string;
  readonly model: string;
  readonly instructions: string;
  readonly tools: string[];
  readonly egressText: string;
};

export type CreateAgentViewProps = {
  /** The Agents list of the organization, as the ingress sees it. */
  readonly agentsHref: string;
  /** This page, for the sign-in link. */
  readonly returnTo: string;
  readonly models: readonly string[];
  readonly tools: readonly string[];
  readonly egressAllowDomains: readonly string[];
  readonly values: CreateAgentValues;
  /** The result of the last submit. */
  readonly outcome: CreateAgentResult | null;
  readonly busy: boolean;
  readonly hydrated: boolean;
  readonly onChange: (change: Partial<CreateAgentValues>) => void;
  readonly onSubmit: () => void;
};

const CONTROL_CLASS = 'border-input bg-background text-foreground focus-visible:ring-ring rounded-pgs w-full border px-3 py-1 text-sm focus-visible:ring-1 focus-visible:outline-hidden';
const TOOLS_ERROR_ID = 'create-agent-tools-error';
const TOOLS_HINT_ID = 'create-agent-tools-hint';

function Message({ outcome, agentsHref, returnTo }: Pick<CreateAgentViewProps, 'outcome' | 'agentsHref' | 'returnTo'>): ReactElement | null {
  if (outcome === null || outcome.kind === 'created') return null;
  if (outcome.kind === 'invalid') {
    if (outcome.field !== null) return <p className="sr-only">{CREATE_FIELD_COPY[outcome.field]}</p>;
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
  const { failure } = outcome;
  const text =
    failure === 'name-taken' || failure === 'options-changed' || failure === 'model-api-unsupported' || failure === 'gateway-org-taken' || failure === 'forbidden' || failure === 'unknown'
      ? CREATE_FAILURE_COPY[failure]
      : `${PRESENTATION_COPY[outcome.presentation].title}. ${PRESENTATION_COPY[outcome.presentation].body}`;
  return (
    <>
      {/* A taken name and a refused model show at their field, so here they are only for a screen reader. */}
      <p {...(failure === 'name-taken' || failure === 'model-api-unsupported' ? { className: 'sr-only' } : {})}>{text}</p>
      {failure === 'unknown' ? (
        <Link prefetch={false} href={agentsHref} className="underline">
          {CHECK_LIST_LINK}
        </Link>
      ) : null}
      <CorrelationReference id={outcome.correlationId} />
    </>
  );
}

export function CreateAgentView(props: CreateAgentViewProps): ReactElement {
  const { values, outcome } = props;
  const errorOf = (field: AgentField): { error?: string } => (outcome?.kind === 'invalid' && outcome.field === field ? { error: CREATE_FIELD_COPY[field] } : {});
  const nameError = outcome?.kind === 'failure' && outcome.failure === 'name-taken' ? { error: CREATE_FAILURE_COPY['name-taken'] } : errorOf('name');
  const modelError = outcome?.kind === 'failure' && outcome.failure === 'model-api-unsupported' ? { error: CREATE_FAILURE_COPY['model-api-unsupported'] } : errorOf('model');
  const toolsError = errorOf('tools').error;
  const timerRule = props.tools.includes('schedule_follow_up') || props.tools.includes('create_schedule');
  const toolsDescribedBy = [timerRule ? TOOLS_HINT_ID : null, toolsError === undefined ? null : TOOLS_ERROR_ID].filter((id) => id !== null).join(' ');
  return (
    <form
      className="flex max-w-xl flex-col gap-4"
      data-testid="create-agent-form"
      noValidate
      onSubmit={(event) => {
        event.preventDefault();
        props.onSubmit();
      }}
    >
      <Field label="Name" htmlFor={FIELD_IDS.name} {...nameError}>
        <Input
          value={values.name}
          autoComplete="off"
          // The answer can say that this name is taken, so the name stays as it was sent.
          readOnly={props.busy}
          aria-required="true"
          onChange={(event) => {
            props.onChange({ name: event.currentTarget.value });
          }}
        />
      </Field>
      <Field label="Model" htmlFor={FIELD_IDS.model} {...modelError}>
        <select
          className={`${CONTROL_CLASS} h-9 aria-disabled:opacity-50`}
          value={values.model}
          aria-required="true"
          // The answer can say that this model is refused, so the choice stays as it was sent. Not
          // `disabled`: a disabled control takes no focus, and the focus can come here with the answer.
          {...(props.busy ? { 'aria-disabled': true } : {})}
          onChange={(event) => {
            // With no change of the state, React sets the select back to the sent model.
            if (!props.busy) props.onChange({ model: event.currentTarget.value });
          }}
        >
          {props.models.map((model) => (
            <option key={model} value={model}>
              {model}
            </option>
          ))}
        </select>
      </Field>
      <Field label="Instructions" htmlFor={FIELD_IDS.instructions} {...errorOf('instructions')}>
        <textarea
          className={`${CONTROL_CLASS} min-h-32`}
          value={values.instructions}
          aria-required="true"
          onChange={(event) => {
            props.onChange({ instructions: event.currentTarget.value });
          }}
        />
      </Field>
      <fieldset className="flex flex-col gap-1.5">
        <legend className="mb-1.5 text-sm font-medium">Tools</legend>
        <div className="flex flex-wrap gap-4">
          {props.tools.map((tool, index) => (
            <label key={tool} className="flex items-center gap-2 text-sm">
              <input
                id={`create-agent-tool-${String(index)}`}
                type="checkbox"
                checked={values.tools.includes(tool)}
                {...(toolsError === undefined ? {} : { 'aria-invalid': true })}
                {...(toolsDescribedBy === '' ? {} : { 'aria-describedby': toolsDescribedBy })}
                onChange={(event) => {
                  props.onChange({ tools: event.currentTarget.checked ? [...values.tools, tool] : values.tools.filter((name) => name !== tool) });
                }}
              />
              {tool}
            </label>
          ))}
        </div>
        {timerRule ? (
          <p id={TOOLS_HINT_ID} className="text-muted-foreground text-sm">
            {TIMER_TOOLS_RULE}
          </p>
        ) : null}
        {toolsError === undefined ? null : (
          <p id={TOOLS_ERROR_ID} className="text-destructive text-sm">
            {toolsError}
          </p>
        )}
      </fieldset>
      {props.egressAllowDomains.length === 0 ? null : (
        <Field
          label="Egress domains (optional), one per line"
          htmlFor={FIELD_IDS.egressDomains}
          description={`This host permits: ${props.egressAllowDomains.join(', ')}`}
          {...errorOf('egressDomains')}
        >
          <textarea
            className={`${CONTROL_CLASS} min-h-20`}
            value={values.egressText}
            spellCheck={false}
            autoCapitalize="off"
            autoComplete="off"
            onChange={(event) => {
              props.onChange({ egressText: event.currentTarget.value });
            }}
          />
        </Field>
      )}
      {/* Always mounted, so a screen reader announces the text that comes into it. */}
      <div id={MESSAGE_ID} tabIndex={-1} role="alert">
        <Message outcome={outcome} agentsHref={props.agentsHref} returnTo={props.returnTo} />
      </div>
      <div className="flex items-center gap-2">
        <Link prefetch={false} href={props.agentsHref} className={`${SECONDARY_BUTTON_CLASS} inline-block`}>
          Cancel
        </Link>
        <button type="submit" className={PRIMARY_BUTTON_CLASS} disabled={!props.hydrated || props.busy}>
          Create agent
        </button>
      </div>
    </form>
  );
}
