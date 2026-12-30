// SPDX-License-Identifier: Apache-2.0
'use client';

// The state of the register form and of the edit form of an external agent (SMA-1041). The values stay
// after each error, because nothing resets them. The server page passes the Server Action: a client
// module never imports one (SMA-976).
import { useEffect, useRef, useState, useTransition, type ReactElement } from 'react';
import { useRouter } from 'next/navigation';
import { useHydrated, useToast } from '@paigasus/ui';
import type { registerExternalAgentAction, updateExternalAgentAction } from '../(console)/orgs/[org]/agents/external/actions';
import type { ExternalAgentFields } from '../(console)/orgs/[org]/agents/external/external-state';
import { changedFields, externalFocusTarget, outcomeAfterChange, submitOnce, type ExternalFormResult } from './external-agent-submit';
import { ExternalAgentFormView, type ExternalAgentFormViewProps, type ExternalFormValues } from './external-agent-view';

type Links = Pick<ExternalAgentFormViewProps, 'backHref' | 'returnTo'>;

function ExternalAgentForm({
  initial,
  submit,
  ...view
}: Links & Pick<ExternalAgentFormViewProps, 'mode'> & { readonly initial: ExternalFormValues; readonly submit: (values: ExternalFormValues) => Promise<ExternalFormResult> }): ReactElement {
  const router = useRouter();
  const hydrated = useHydrated();
  const [pending, startTransition] = useTransition();
  const [values, setValues] = useState(initial);
  const [outcome, setOutcome] = useState<ExternalFormResult | null>(null);
  const lockRef = useRef(false);

  useEffect(() => {
    const id = externalFocusTarget(outcome);
    if (id !== null) document.getElementById(id)?.focus();
  }, [outcome]);

  return (
    <ExternalAgentFormView
      {...view}
      values={values}
      outcome={outcome}
      busy={pending || outcome?.kind === 'saved'}
      hydrated={hydrated}
      onChange={(change) => {
        // The form shows the values that it sent. A checkbox has no `readOnly`, so the lock is here.
        if (lockRef.current) return;
        setValues((previous) => ({ ...previous, ...change }));
        setOutcome((previous) => outcomeAfterChange(previous, change));
      }}
      onSubmit={() => {
        // The old refusal goes at once. Else the same refusal changes nothing, and a screen reader says nothing.
        if (!lockRef.current) setOutcome(null);
        submitOnce<ExternalFormResult>(lockRef, () => submit(values), {
          run: startTransition,
          settle: (result) => {
            if (result.kind !== 'saved') {
              // A state update after an `await` is not part of the transition. The second `startTransition`
              // makes the refusal show in the commit that ends the pending state, so the form takes input then.
              startTransition(() => {
                setOutcome(result);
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
      }}
    />
  );
}

const EMPTY: ExternalFormValues = { label: '', url: '', description: '', entryPaths: [], allowSystemMessages: false, healthPath: '' };

export function RegisterExternalAgentForm({ action, orgId, ...links }: Links & { readonly action: typeof registerExternalAgentAction; readonly orgId: string }): ReactElement {
  const toast = useToast();
  return (
    <ExternalAgentForm
      {...links}
      mode="register"
      initial={EMPTY}
      submit={async (values) => {
        const result = await action({ orgId, ...values });
        // The form goes away after a success, so the message is a toast.
        if (result.kind === 'registered') toast('External agent registered.');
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
};

export function EditExternalAgentForm({ action, orgId, agentId, agentPrn, version, initial, ...links }: EditExternalAgentFormProps): ReactElement {
  const toast = useToast();
  const saved: ExternalFormResult = { kind: 'saved', path: `/orgs/${orgId}/agents/external/${agentId}` };
  return (
    <ExternalAgentForm
      {...links}
      mode="edit"
      initial={{ label: '', ...initial }}
      submit={async (values) => {
        const changes = changedFields(initial, values);
        // No change: no call.
        if (Object.keys(changes).length === 0) return saved;
        const result = await action({ agentPrn, version, changes });
        if (result.kind !== 'done') return result;
        toast('External agent saved.');
        return saved;
      }}
    />
  );
}
