// SPDX-License-Identifier: Apache-2.0
'use client';

// The state of the register form and of the edit form of an external agent (SMA-1041). Each value stays
// after an error, because nothing resets it, except the credential (SMA-1045): each submit takes it from
// the DOM field, empties the field, and passes it into the call only. No state here ever holds it. The
// server page passes the Server Action: a client module never imports one (SMA-976).
import { useEffect, useRef, useState, useTransition, type ReactElement } from 'react';
import { useRouter } from 'next/navigation';
import { useHydrated, useToast } from '@paigasus/ui';
import type { registerExternalAgentAction, updateExternalAgentAction } from '../(console)/orgs/[org]/agents/external/actions';
import type { ExternalAgentFields, ExternalFailure } from '../(console)/orgs/[org]/agents/external/external-state';
import {
  canEnterAgain,
  changedFields,
  credentialIntent,
  externalFocusTarget,
  isNewUrl,
  markEmptyCredential,
  needsCredentialChoice,
  outcomeAfterChange,
  owedAfter,
  refuseOwed,
  submitOnce,
  takeCredential,
  type CredentialChoice,
  type ExternalFormResult,
} from './external-agent-submit';
import { EXTERNAL_CREDENTIAL_COPY } from './external-copy';
import { credentialField } from './external-credential-field';
import { ExternalAgentFormView, type CredentialPart, type ExternalAgentFormViewProps, type ExternalFormValues } from './external-agent-view';

type Links = Pick<ExternalAgentFormViewProps, 'backHref' | 'returnTo'>;
type FormProps = Links &
  Pick<ExternalAgentFormViewProps, 'mode'> & {
    readonly initial: ExternalFormValues;
    readonly credentialPart: (url: string, choice: CredentialChoice | null) => CredentialPart;
    /** `credential` is '' when the field is empty or absent. */
    readonly submit: (values: ExternalFormValues, choice: CredentialChoice | null, credential: string) => Promise<ExternalFormResult>;
  };

function ExternalAgentForm({ initial, credentialPart, submit, ...view }: FormProps): ReactElement {
  const router = useRouter();
  const hydrated = useHydrated();
  const [pending, startTransition] = useTransition();
  const [values, setValues] = useState(initial);
  const [choice, setChoice] = useState<CredentialChoice | null>(null);
  /** The last submit took a credential, and the user must enter it again. */
  const [enterAgain, setEnterAgain] = useState(false);
  const [outcome, setOutcome] = useState<ExternalFormResult | null>(null);
  /**
   * The last call had no answer, so the write may be done. The warning stays while a refusal with no call
   * shows, and until the next answer.
   */
  const [lost, setLost] = useState<ExternalFailure | null>(null);
  const lockRef = useRef(false);
  /**
   * The admin entered a credential, and no submit succeeded since then. A ref, not a state: the lock opens
   * before the next render, and a submit in that time must see the new value.
   */
  const owedRef = useRef(false);

  useEffect(() => {
    const id = externalFocusTarget(outcome);
    if (id !== null) document.getElementById(id)?.focus();
  }, [outcome]);

  /** `without`: the admin selected to register with no credential. */
  const send = (without: boolean): void => {
    if (lockRef.current) return;
    // Not in the call: React shows a state update of the transition only when the call ends.
    // The old refusal goes at once. Else the same refusal changes nothing, and a screen reader says nothing.
    setOutcome(null);
    setEnterAgain(false);
    let took = false;
    const call = (): Promise<ExternalFormResult> => {
      const credential = takeCredential(credentialField());
      took = credential !== '';
      // The edit form needs no such rule: its choice already refuses an empty credential.
      const refused = view.mode === 'register' ? refuseOwed(owedRef.current, credential, without) : null;
      return refused === null ? submit(values, choice, without ? '' : credential) : Promise.resolve(refused);
    };
    submitOnce<ExternalFormResult>(lockRef, call, {
      run: startTransition,
      settle: (result) => {
        owedRef.current = owedAfter(owedRef.current, took, result);
        if (result.kind !== 'saved') {
          // A state update after an `await` is not part of the transition. The second `startTransition` makes
          // the refusal show in the commit that ends the pending state, so the form controls are enabled then.
          startTransition(() => {
            setOutcome(took ? result : markEmptyCredential(result));
            if (result.kind !== 'credential-owed') setLost(result.kind === 'failure' && result.failure === 'unknown' ? result : null);
            setEnterAgain(took && result.kind !== 'credential-owed' && canEnterAgain(result));
          });
          return false;
        }
        setOutcome(result);
        // Back must not open the edit form again: it holds the old values and the old version. After a
        // registration, Back opens an empty form.
        if (view.mode === 'edit') router.replace(result.path);
        else router.push(result.path);
        // The browser keeps the pages of the history. So Back would show the list or the agent as it was.
        router.refresh();
        return true;
      },
    });
  };

  return (
    <ExternalAgentFormView
      {...view}
      values={values}
      outcome={outcome}
      lost={lost}
      busy={pending || outcome?.kind === 'saved'}
      hydrated={hydrated}
      urlChange={view.mode === 'edit' && isNewUrl(initial.url, values.url)}
      credential={credentialPart(values.url, choice)}
      enterAgain={enterAgain}
      onChange={(change) => {
        // The form shows the values that it sent. A checkbox has no `readOnly`, so the lock is here.
        if (lockRef.current) return;
        setValues((previous) => ({ ...previous, ...change }));
        setOutcome((previous) => outcomeAfterChange(previous, change));
        // The URL of the agent again: there is nothing to decide, and the next new URL needs a new decision.
        if (change.url !== undefined && credentialPart(change.url, choice).kind === 'none') {
          setChoice(null);
          setEnterAgain(false);
        }
      }}
      onChoice={(next) => {
        if (lockRef.current) return;
        setChoice(next);
        setEnterAgain(false);
        // The choice also mounts or removes the field, so an error of the field is no longer true.
        setOutcome((previous) => outcomeAfterChange(previous, { credentialChoice: next, credential: null }));
      }}
      onCredentialInput={() => {
        setEnterAgain(false);
        setOutcome((previous) => outcomeAfterChange(previous, { credential: null }));
      }}
      onSubmit={() => {
        send(false);
      }}
      onRegisterWithout={() => {
        send(true);
      }}
    />
  );
}

const EMPTY: ExternalFormValues = { label: '', url: '', description: '', entryPaths: [], allowSystemMessages: false, healthPath: '' };

export type RegisterExternalAgentFormProps = Links & {
  readonly action: typeof registerExternalAgentAction;
  readonly orgId: string;
  /** The host can store a credential. */
  readonly canSetCredential: boolean;
};

export function RegisterExternalAgentForm({ action, orgId, canSetCredential, ...links }: RegisterExternalAgentFormProps): ReactElement {
  const toast = useToast();
  // As in the edit form: a later refresh of the page must not remove a field that holds a value.
  const [canSet] = useState(canSetCredential);
  return (
    <ExternalAgentForm
      {...links}
      mode="register"
      initial={EMPTY}
      credentialPart={() => (canSet ? { kind: 'field' } : { kind: 'not-configured' })}
      submit={async (values, _choice, credential) => {
        const result = await action({ orgId, ...values, ...(credential === '' ? {} : { credential }) });
        // The form goes away after a success, so the message is a toast.
        if (result.kind === 'registered') {
          toast(result.credentialMissing === true ? `External agent registered, but ${EXTERNAL_CREDENTIAL_COPY.missing}` : 'External agent registered.');
        }
        return result.kind === 'registered' ? { kind: 'saved', path: `/orgs/${orgId}/agents/external/${result.agentId}` } : result;
      }}
    />
  );
}

export type EditExternalAgentFormProps = Links & {
  readonly action: typeof updateExternalAgentAction;
  readonly orgId: string;
  readonly agentId: string;
  readonly agentPrn: string;
  readonly version: string;
  readonly initial: ExternalAgentFields;
  /** The host can store a credential. A removal does not need that. */
  readonly canSetCredential: boolean;
  /** The agent has a stored credential. */
  readonly credentialSet: boolean;
};

export function EditExternalAgentForm({ action, orgId, agentId, agentPrn, version, initial, canSetCredential, credentialSet, ...links }: EditExternalAgentFormProps): ReactElement {
  const toast = useToast();
  // The agent as it was when the form opened. A later refresh of the page changes the props, but the form
  // still shows the old values. With the new version, the host would accept a credential for a state that the
  // admin did not see. With the old version, the host refuses the change.
  const [agent] = useState({ version, initial, canSetCredential, credentialSet });
  const saved: ExternalFormResult = { kind: 'saved', path: `/orgs/${orgId}/agents/external/${agentId}` };
  return (
    <ExternalAgentForm
      {...links}
      mode="edit"
      initial={{ label: '', ...agent.initial }}
      credentialPart={(url, choice) => (needsCredentialChoice(agent.credentialSet, agent.initial.url, url) ? { kind: 'choice', choice, canSet: agent.canSetCredential } : { kind: 'none' })}
      submit={async (values, choice, credential) => {
        const changes = changedFields(agent.initial, values);
        const intent = needsCredentialChoice(agent.credentialSet, agent.initial.url, values.url) ? credentialIntent(choice, credential) : null;
        if (intent !== null && intent.kind !== 'set' && intent.kind !== 'remove') return intent;
        // No change: no call.
        if (Object.keys(changes).length === 0) return saved;
        // The host takes a decision about the credential only together with the URL.
        const result = await action({ agentPrn, version: agent.version, changes: intent === null ? changes : { ...changes, url: values.url, credential: intent } });
        if (result.kind !== 'done') return result;
        toast(result.credentialMissing === true ? `External agent saved, but ${EXTERNAL_CREDENTIAL_COPY.missing}` : 'External agent saved.');
        return saved;
      }}
    />
  );
}
