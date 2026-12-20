// SPDX-License-Identifier: Apache-2.0
'use client';

// The decision form of a pending approval (SMA-799 Task 11), the agents console wrapper of the shared
// DecisionForm. The hidden fields are the inbox PRN and the approval id. The name `decision` belongs to
// the two buttons. Both buttons are disabled until hydration. The page is a server component and cannot pass a function to a client component, so
// this wrapper builds the failure tail itself.
import type { ReactElement } from 'react';
import { DecisionForm, type DecideState } from '@paigasus/ui';
import { decidePendingApprovalAction } from '../(console)/orgs/[org]/inboxes/[inbox]/actions';
import { CorrelationReference, SignInAgain } from './error-reference';
import { useHydrated } from './use-hydrated';

/**
 * The action, with one rule added: a call that THROWS (the browser lost the answer, or the server failed)
 * is an unknown result. The host may have recorded the decision before the answer got lost, so the page
 * must not show the error page of the console, whose "Try again" asks for a second decision.
 */
async function decideOrUnknown(previous: DecideState, form: FormData): Promise<DecideState> {
  try {
    return await decidePendingApprovalAction(previous, form);
  } catch {
    return { kind: 'failure', failure: 'unknown-result', correlationId: null };
  }
}

export function ApprovalDecision({
  inboxPrn,
  approvalId,
  returnTo,
  describedBy,
}: {
  readonly inboxPrn: string;
  readonly approvalId: string;
  readonly returnTo: string;
  /** The id of the element that names the request. Each Approve and Deny button gets it as its description. */
  readonly describedBy: string;
}): ReactElement {
  const hydrated = useHydrated();
  return (
    <DecisionForm
      disabled={!hydrated}
      describedBy={describedBy}
      fields={{ inboxPrn, approvalId }}
      action={decideOrUnknown}
      failureTail={(state) => (
        <>
          {state.failure === 'relogin' ? <SignInAgain returnTo={returnTo} /> : null}
          {state.failure === 'unavailable' || state.failure === 'unknown-result' ? <CorrelationReference id={state.correlationId} /> : null}
          {state.failure === 'unknown-result' ? (
            // A plain anchor: a real document load, so no client state survives it.
            <a href={returnTo} className="mt-2 text-sm underline" data-testid="decision-reload">
              Reload
            </a>
          ) : null}
        </>
      )}
    />
  );
}
