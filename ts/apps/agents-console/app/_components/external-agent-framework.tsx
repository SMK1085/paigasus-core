// SPDX-License-Identifier: Apache-2.0
'use client';

// Set and clear of the declared framework of an external agent (SMA-1054), each with a confirmation. The
// server page passes the Server Action: a client module never imports one (SMA-976). The page renders it
// only for a caller who can manage external agents, and only for a host that has the framework fields.
//
// use-external-change.ts holds the state of the dialog. The dialog keeps the version from the time when it
// opened, so the host refuses the change after a change of another admin.
//
// The page mounts this component for an archived agent too, with no button, so the message of an old page
// stays through the refresh.
import { useEffect, useState, type ReactElement } from 'react';
import { Button, ConfirmDialog, Field, Input } from '@paigasus/ui';
import type { setExternalAgentFrameworkAction } from '../(console)/orgs/[org]/agents/external/actions';
import type { ChangeExternalResult } from '../(console)/orgs/[org]/agents/external/external-state';
import { frameworkName, isFrameworkName, KNOWN_FRAMEWORKS } from '../../lib/external-framework';
import { ExternalChangeOutcome } from './external-agent-change-view';
import { EXTERNAL_FIELD_IDS } from './external-agent-submit';
import { EXTERNAL_FRAMEWORK_CHANGE_COPY, EXTERNAL_FRAMEWORK_COPY, externalInvalidText, staleText, type ExternalFrameworkChange } from './external-copy';
import { Untrusted } from './untrusted';
import { focusHeading, useExternalChange } from './use-external-change';

export type ExternalAgentFrameworkProps = {
  readonly setAction: typeof setExternalAgentFrameworkAction;
  readonly agentPrn: string;
  readonly label: string;
  readonly version: string;
  /** Empty when there is no declared value. */
  readonly declared: string;
  readonly archived: boolean;
  /** This page, for the sign-in link. */
  readonly returnTo: string;
};

/** The value of the option "Custom name". No framework id has a space. */
const CUSTOM = 'custom name';
const SELECT_CLASS =
  'border-input bg-background text-foreground focus-visible:ring-ring rounded-pgs h-9 w-full border px-3 py-1 text-sm focus-visible:ring-1 focus-visible:outline-hidden aria-disabled:opacity-50';
const SELECT_ID = 'external-framework-select';

const isKnown = (id: string): boolean => (KNOWN_FRAMEWORKS as readonly string[]).includes(id);

/** The button of the set, or the heading of the card. A clear removes its own button. */
function focusAfter(): void {
  const button = document.querySelector<HTMLElement>('[data-testid="external-framework-set"]');
  if (button !== null) {
    button.focus();
    return;
  }
  focusHeading('external-agent-framework');
}

export function ExternalAgentFrameworkControl(props: ExternalAgentFrameworkProps): ReactElement {
  /** The agent as it was when the dialog opened. */
  const [version, setVersion] = useState(props.version);
  const [selected, setSelected] = useState('');
  const [custom, setCustom] = useState('');
  /** The user changed a value after the last submit, so the text about the old value is false. */
  const [typed, setTyped] = useState(false);
  const name = (selected === CUSTOM ? custom : selected).trim();
  const { hydrated, pending, open, change, outcome, message, messageRef, begin, close, confirm, closed } = useExternalChange<ExternalFrameworkChange, ChangeExternalResult>({
    initial: 'set',
    call: async (kind) => {
      if (kind === 'clear') return props.setAction({ agentPrn: props.agentPrn, version, change: { kind: 'clear' } });
      if (!isFrameworkName(name)) return { kind: 'invalid', field: 'framework', ...(name === '' ? { empty: true } : {}) };
      return props.setAction({ agentPrn: props.agentPrn, version, change: { kind: 'set', name } });
    },
    doneText: (kind) => EXTERNAL_FRAMEWORK_CHANGE_COPY[kind].done,
    staleText,
    focusAfter,
  });
  const sets = change === 'set';
  const wrongValue = sets && outcome?.kind === 'invalid' && outcome.field === 'framework';
  const wrong = wrongValue && !typed ? externalInvalidText(outcome) : null;
  const submit = (): void => {
    setTyped(false);
    confirm();
  };
  const copy = EXTERNAL_FRAMEWORK_CHANGE_COPY[change];
  const isCustom = selected === CUSTOM;
  const changes: readonly ExternalFrameworkChange[] = props.archived ? [] : ['set', ...(props.declared === '' ? [] : (['clear'] as const))];

  // The hook sets `outcome` to null before each call, so this runs for a second equal refusal too.
  useEffect(() => {
    if (wrong === null) return;
    (document.getElementById(EXTERNAL_FIELD_IDS.framework) ?? document.getElementById(SELECT_ID))?.focus();
  }, [wrong, outcome]);

  return (
    <div className="flex flex-col items-start">
      <div className="flex flex-wrap gap-2">
        {changes.map((kind) => (
          <Button
            key={kind}
            disabled={!hydrated}
            aria-haspopup="dialog"
            data-testid={`external-framework-${kind}`}
            onClick={(event) => {
              setVersion(props.version);
              setSelected(props.declared === '' || isKnown(props.declared) ? props.declared : CUSTOM);
              setCustom(isKnown(props.declared) ? '' : props.declared);
              setTyped(false);
              begin(kind, event.currentTarget);
            }}
          >
            {kind === 'clear' ? EXTERNAL_FRAMEWORK_COPY.clear : props.declared === '' ? EXTERNAL_FRAMEWORK_COPY.set : EXTERNAL_FRAMEWORK_COPY.replace}
          </Button>
        ))}
      </div>
      <ConfirmDialog
        data-testid="external-framework-confirm"
        open={open}
        onOpenChange={(next) => {
          // While a change runs, the dialog does not call this.
          if (!next) close();
        }}
        title={copy.title}
        description={copy.body}
        confirmLabel={copy.button}
        tone={sets ? 'primary' : 'danger'}
        pending={pending}
        error={
          // Always mounted, so a screen reader announces the text that comes into it.
          <div role="alert" className="text-sm">
            {/* A wrong value shows at the field, so here it is only for a screen reader. */}
            <div {...(wrong === null ? {} : { className: 'sr-only' })}>
              <ExternalChangeOutcome outcome={wrongValue && typed ? null : outcome} returnTo={props.returnTo} />
            </div>
          </div>
        }
        onConfirm={submit}
        onCloseAutoFocus={closed}
      >
        <p className="text-sm wrap-anywhere">
          Agent: <Untrusted>{props.label}</Untrusted>
        </p>
        {sets ? (
          <form
            noValidate
            className="flex flex-col gap-3"
            onSubmit={(event) => {
              event.preventDefault();
              submit();
            }}
          >
            <Field label={EXTERNAL_FRAMEWORK_COPY.select} htmlFor={SELECT_ID} {...(wrong === null || isCustom ? {} : { error: wrong })}>
              <select
                className={SELECT_CLASS}
                value={selected}
                {...(pending ? { 'aria-disabled': true } : {})}
                onChange={(event) => {
                  // With no change of the state, React sets the select back to the sent value.
                  if (pending) return;
                  setSelected(event.currentTarget.value);
                  setTyped(true);
                }}
              >
                <option value="">{EXTERNAL_FRAMEWORK_COPY.selectNone}</option>
                {KNOWN_FRAMEWORKS.map((id) => (
                  <option key={id} value={id}>
                    {frameworkName(id)}
                  </option>
                ))}
                <option value={CUSTOM}>{EXTERNAL_FRAMEWORK_COPY.selectCustom}</option>
              </select>
            </Field>
            {isCustom ? (
              <Field label={EXTERNAL_FRAMEWORK_COPY.customLabel} htmlFor={EXTERNAL_FIELD_IDS.framework} description={EXTERNAL_FRAMEWORK_COPY.customHint} {...(wrong === null ? {} : { error: wrong })}>
                <Input
                  value={custom}
                  autoComplete="off"
                  spellCheck={false}
                  readOnly={pending}
                  aria-required="true"
                  onChange={(event) => {
                    setCustom(event.currentTarget.value);
                    setTyped(true);
                  }}
                />
              </Field>
            ) : null}
          </form>
        ) : null}
      </ConfirmDialog>
      {/* Always mounted, so a screen reader announces the text, and the focus has a place to go. */}
      <div ref={messageRef} tabIndex={-1} role="status" {...(message === null ? {} : { className: 'mt-2' })} data-testid="external-framework-message">
        {message === null ? null : <p className="text-sm">{message}</p>}
      </div>
    </div>
  );
}
