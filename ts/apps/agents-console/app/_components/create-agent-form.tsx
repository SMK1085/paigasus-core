// SPDX-License-Identifier: Apache-2.0
'use client';

// The state of the create form (SMA-1001). The values stay after each error, because nothing resets them.
// The server page passes the Server Action: a client module never imports one (SMA-976).
import { useEffect, useRef, useState, useTransition, type ReactElement } from 'react';
import { useRouter } from 'next/navigation';
import { useHydrated, useToast } from '@paigasus/ui';
import type { createAgentAction } from '../(console)/orgs/[org]/agents/actions';
import type { CreateAgentResult } from '../(console)/orgs/[org]/agents/setup-state';
import { focusTarget, outcomeAfterChange, submitCreate } from './create-agent-submit';
import { CreateAgentView, type CreateAgentValues, type CreateAgentViewProps } from './create-agent-view';

export type CreateAgentFormProps = Pick<CreateAgentViewProps, 'agentsHref' | 'returnTo' | 'models' | 'tools' | 'egressAllowDomains'> & {
  readonly action: typeof createAgentAction;
  readonly orgId: string;
};

export function CreateAgentForm({ action, orgId, ...view }: CreateAgentFormProps): ReactElement {
  const router = useRouter();
  const hydrated = useHydrated();
  const toast = useToast();
  const [pending, startTransition] = useTransition();
  const [values, setValues] = useState<CreateAgentValues>({ name: '', model: view.models[0] ?? '', instructions: '', tools: [], egressText: '' });
  const [outcome, setOutcome] = useState<CreateAgentResult | null>(null);
  const lockRef = useRef(false);

  useEffect(() => {
    const id = focusTarget(outcome);
    if (id !== null) document.getElementById(id)?.focus();
  }, [outcome]);

  return (
    <CreateAgentView
      {...view}
      values={values}
      outcome={outcome}
      busy={pending || outcome?.kind === 'created'}
      hydrated={hydrated}
      onChange={(change) => {
        setValues((previous) => ({ ...previous, ...change }));
        setOutcome((previous) => outcomeAfterChange(previous, change));
      }}
      onSubmit={() => {
        submitCreate(
          lockRef,
          // The tools in the order of the host.
          { orgId, ...values, tools: view.tools.filter((tool) => values.tools.includes(tool)) },
          {
            action,
            // Called after a success only. The form goes away, so the message is a toast.
            push: (path) => {
              toast('Agent created.');
              router.push(path);
            },
            run: startTransition,
            // A refusal comes after an `await`, which is not part of the transition. The second
            // `startTransition` makes it show in the commit that ends the pending state, so the form takes
            // input then. The clear comes before the call, and it must show at once.
            show: (result) => {
              if (result === null || result.kind === 'created') setOutcome(result);
              else
                startTransition(() => {
                  setOutcome(result);
                });
            },
          },
        );
      }}
    />
  );
}
