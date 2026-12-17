// SPDX-License-Identifier: Apache-2.0
'use client';

// The Approve and Deny buttons (SMA-795). It imports only ./state (types and text) and the shared
// error pieces, never lib/ (server-only). Any result replaces the form, so a second decision
// cannot be sent from this page. Both buttons are disabled while a submit runs.
import { useActionState, type ReactElement } from 'react';
import { CorrelationReference, SignInAgain } from '../../../_components/error-reference';
import { COPY, failureCopy, storedDecisionText, type DecideState } from './state';

export function DecisionForm({
  token,
  returnTo,
  action,
}: {
  readonly token: string;
  readonly returnTo: string;
  readonly action: (previous: DecideState, form: FormData) => Promise<DecideState>;
}): ReactElement {
  const [state, submit, pending] = useActionState(action, null);

  if (state === null) {
    return (
      <form action={submit} data-testid="approval-decision" className="mt-6 flex gap-3">
        <input type="hidden" name="token" value={token} />
        <button type="submit" name="decision" value="approve" disabled={pending} className="rounded border px-4 py-2 text-sm font-medium">
          Approve
        </button>
        <button type="submit" name="decision" value="deny" disabled={pending} className="rounded border px-4 py-2 text-sm font-medium">
          Deny
        </button>
      </form>
    );
  }
  if (state.kind === 'recorded') {
    return (
      <p role="status" data-testid="approval-outcome">
        {state.approval.decision === 'approve' ? COPY.recordedApprove : COPY.recordedDeny}
      </p>
    );
  }
  if (state.kind === 'closed') {
    return (
      <p role="status" data-testid="approval-outcome">
        {state.approval === null ? COPY.closedNoRecord : storedDecisionText(state.approval)}
      </p>
    );
  }
  return (
    <section data-testid="approval-failure" data-failure={state.failure}>
      <p>{failureCopy(state.failure)}</p>
      {state.failure === 'relogin' ? <SignInAgain returnTo={returnTo} /> : null}
      {state.failure === 'unavailable' ? <CorrelationReference id={state.correlationId} /> : null}
    </section>
  );
}
