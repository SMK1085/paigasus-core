// SPDX-License-Identifier: Apache-2.0
'use client';

// The credential of an external agent (SMA-1045): set, replace and remove, each with a confirmation. The
// server page passes the Server Actions: a client module never imports one (SMA-976).
//
// use-external-change.ts holds the state of the dialog. The credential goes from the DOM field into the
// call only, and the field is empty after each submit. The page mounts this card for an archived agent
// too, with no button, so the message of an old page stays through the refresh. A removal needs no public
// key at the host, so a missing capability does not hide it.
//
// The refresh after a change can arrive while the next dialog is open, with a URL of another admin. So the
// dialog keeps the target from the moment when it opened. The host then refuses the old version, and it
// never stores a credential for a URL that the user did not see.
import { useEffect, useState, type ReactElement } from 'react';
import { Button, ConfirmDialog, SectionCard } from '@paigasus/ui';
import type { clearExternalAgentCredentialAction, setExternalAgentCredentialAction } from '../(console)/orgs/[org]/agents/external/actions';
import type { ChangeExternalResult } from '../(console)/orgs/[org]/agents/external/external-state';
import { ExternalChangeOutcome } from './external-agent-change-view';
import { canEnterAgain, EXTERNAL_FIELD_IDS, isPlainHttp, takeCredential } from './external-agent-submit';
import { EXTERNAL_CREDENTIAL_CHANGE_COPY, EXTERNAL_CREDENTIAL_COPY, externalInvalidText, staleText, type ExternalCredentialChange } from './external-copy';
import { credentialField, ExternalCredentialField } from './external-credential-field';
import { Untrusted } from './untrusted';
import { useExternalChange } from './use-external-change';

export type ExternalAgentCredentialProps = {
  readonly setAction: typeof setExternalAgentCredentialAction;
  readonly clearAction: typeof clearExternalAgentCredentialAction;
  readonly agentPrn: string;
  readonly label: string;
  readonly url: string;
  readonly version: string;
  readonly credentialSet: boolean;
  /** The host can store a credential. */
  readonly canSet: boolean;
  readonly archived: boolean;
  /** This page, for the sign-in link. */
  readonly returnTo: string;
};

/** The error at the field, else the alert of the dialog. */
const refusalText = (): HTMLElement | null =>
  document.querySelector<HTMLElement>(`#${EXTERNAL_FIELD_IDS.credential}-error`) ?? document.querySelector<HTMLElement>('[data-testid="external-credential-confirm"] [role="alert"]');

/** The set button, or the heading of the card when the host cannot store a credential. */
function focusAfter(): void {
  const button = document.querySelector<HTMLElement>('[data-testid="external-credential-set"]');
  if (button !== null) {
    button.focus();
    return;
  }
  const heading = document.querySelector<HTMLElement>('[data-testid="external-credential"] h2');
  heading?.setAttribute('tabindex', '-1');
  heading?.focus();
}

export function ExternalAgentCredential(props: ExternalAgentCredentialProps): ReactElement {
  const { agentPrn, archived, canSet, credentialSet } = props;
  /** The agent as it was when the dialog opened. The dialog and its call use only this copy. */
  const [target, setTarget] = useState({ url: props.url, version: props.version, label: props.label });
  /** The user typed after the last submit, so a text about an empty or a wrong field is false. */
  const [typed, setTyped] = useState(false);
  /** The last submit took a value that is not empty. It never holds the value. */
  const [took, setTook] = useState(false);
  const { hydrated, pending, open, change, outcome, message, messageRef, begin, close, confirm, closed } = useExternalChange<ExternalCredentialChange, ChangeExternalResult>({
    initial: 'set',
    call: async (name) => {
      if (name === 'remove') return props.clearAction({ agentPrn, version: target.version });
      const credential = takeCredential(credentialField());
      // Here and not in `submit`: a second Enter while a call runs takes nothing, and must not change this.
      setTook(credential !== '');
      return credential === '' ? { kind: 'invalid', field: 'credential', empty: true } : props.setAction({ agentPrn, version: target.version, credential });
    },
    doneText: (name) => EXTERNAL_CREDENTIAL_CHANGE_COPY[name].done,
    staleText,
    focusAfter,
  });
  const sets = change !== 'remove';
  const refused = outcome !== null && outcome.kind !== 'done';
  const wrongValue = outcome?.kind === 'invalid' && outcome.field === 'credential';
  const fieldError = sets && wrongValue && !typed ? externalInvalidText(outcome) : null;
  const enterAgain = sets && took && !typed && outcome !== null && outcome.kind !== 'done' && canEnterAgain(outcome);
  const submit = (): void => {
    setTyped(false);
    confirm();
  };

  // The hook sets `outcome` to null before each call, so this runs for a second equal refusal too.
  useEffect(() => {
    if (!sets || !refused) return;
    credentialField()?.focus();
    // On a short screen the dialog scrolls, and the focus does not move a field that is in view. The text is below it.
    refusalText()?.scrollIntoView({ block: 'nearest' });
  }, [sets, refused, outcome]);

  const changes: readonly ExternalCredentialChange[] = archived ? [] : [...(canSet ? ([credentialSet ? 'replace' : 'set'] as const) : []), ...(credentialSet ? (['remove'] as const) : [])];
  const copy = EXTERNAL_CREDENTIAL_CHANGE_COPY[change];
  const state = archived ? 'archived' : credentialSet ? 'isSet' : 'isNotSet';
  return (
    <SectionCard title="Credential" data-testid="external-credential">
      <div className="flex flex-col items-start">
        <div className="flex flex-col items-start gap-2">
          <p className="text-sm">{EXTERNAL_CREDENTIAL_COPY[state]}</p>
          {archived || canSet ? null : <p className="text-sm">{EXTERNAL_CREDENTIAL_COPY.notConfigured}</p>}
          <div className="flex flex-wrap gap-2">
            {changes.map((name) => (
              <Button
                // One key for "Set" and "Replace", so the button keeps the focus through the refresh.
                key={name === 'remove' ? 'remove' : 'set'}
                disabled={!hydrated}
                aria-haspopup="dialog"
                data-testid={name === 'remove' ? 'external-credential-remove' : 'external-credential-set'}
                onClick={(event) => {
                  setTarget({ url: props.url, version: props.version, label: props.label });
                  setTyped(false);
                  begin(name, event.currentTarget);
                }}
              >
                {EXTERNAL_CREDENTIAL_CHANGE_COPY[name].button}
              </Button>
            ))}
          </div>
        </div>
        <ConfirmDialog
          data-testid="external-credential-confirm"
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
              <div {...(sets && wrongValue ? { className: 'sr-only' } : {})}>
                <ExternalChangeOutcome outcome={sets && wrongValue && typed ? null : outcome} returnTo={props.returnTo} />
              </div>
            </div>
          }
          onConfirm={submit}
          {...(sets ? { initialFocus: credentialField } : {})}
          onCloseAutoFocus={closed}
        >
          <div className="flex flex-col gap-1 text-sm wrap-anywhere">
            <p>
              Agent: <Untrusted>{target.label}</Untrusted>
            </p>
            {sets ? (
              <p>
                URL: <Untrusted>{target.url}</Untrusted>
              </p>
            ) : null}
          </div>
          {sets ? (
            // No `action` and no `name`: the credential never goes into a form post or a URL.
            <form
              noValidate
              onSubmit={(event) => {
                event.preventDefault();
                submit();
              }}
              // The field is the only control of the form. This keeps no value.
              onInput={() => {
                setTyped(true);
              }}
            >
              <ExternalCredentialField
                label={EXTERNAL_CREDENTIAL_COPY[change === 'replace' ? 'newLabel' : 'label']}
                required
                busy={pending}
                plainHttp={isPlainHttp(target.url)}
                enterAgain={enterAgain}
                {...(fieldError === null ? {} : { error: fieldError })}
              />
            </form>
          ) : null}
        </ConfirmDialog>
        {/* Always mounted, so a screen reader announces the text, and the focus has a place to go. It is not in
            the group with the gap, so it takes no space while it is empty. */}
        <div ref={messageRef} tabIndex={-1} role="status" {...(message === null ? {} : { className: 'mt-2' })} data-testid="external-credential-message">
          {message === null ? null : <p className="text-sm">{message}</p>}
        </div>
      </div>
    </SectionCard>
  );
}
