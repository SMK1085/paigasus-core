// SPDX-License-Identifier: Apache-2.0
'use client';

// The gateway wrapper of the shared decision form (SMA-799). The page is a server component and
// cannot pass a function to a client component, so this client component builds the failure tail
// itself: the sign-in link for `relogin` and the reference for `unavailable`. It imports no lib/
// module (server-only).
import type { ReactElement } from 'react';
import { DecisionForm, type DecideState } from '@paigasus/ui';
import { CorrelationReference, SignInAgain } from '../../../_components/error-reference';

export function GatewayDecisionForm({
  token,
  returnTo,
  action,
}: {
  readonly token: string;
  readonly returnTo: string;
  readonly action: (previous: DecideState, form: FormData) => Promise<DecideState>;
}): ReactElement {
  return (
    <DecisionForm
      fields={{ token }}
      action={action}
      failureTail={(state) => (
        <>
          {state.failure === 'relogin' ? <SignInAgain returnTo={returnTo} /> : null}
          {state.failure === 'unavailable' ? <CorrelationReference id={state.correlationId} /> : null}
        </>
      )}
    />
  );
}
