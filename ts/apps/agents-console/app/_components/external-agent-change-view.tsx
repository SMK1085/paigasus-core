// SPDX-License-Identifier: Apache-2.0
//
// The refusal that the dialog of one change of an external agent shows (SMA-1041). No state: a test renders it
// with renderToStaticMarkup.
import type { ReactElement } from 'react';
import type { ChangeExternalResult } from '../(console)/orgs/[org]/agents/external/external-state';
import { PRESENTATION_COPY } from './error-copy';
import { CorrelationReference, SignInAgain } from './error-reference';
import { EXTERNAL_CHANGE_UNKNOWN, EXTERNAL_FIELD_COPY, externalFailureText } from './external-copy';

export function ExternalChangeOutcome({ outcome, returnTo }: { readonly outcome: ChangeExternalResult | null; readonly returnTo: string }): ReactElement | null {
  if (outcome === null || outcome.kind === 'done') return null;
  if (outcome.kind === 'invalid') return <p>{outcome.field === null ? PRESENTATION_COPY['invalid-input'].title : EXTERNAL_FIELD_COPY[outcome.field]}</p>;
  if (outcome.kind === 'relogin') {
    return (
      <>
        <p>
          {PRESENTATION_COPY.relogin.title}. {PRESENTATION_COPY.relogin.body}
        </p>
        <SignInAgain returnTo={returnTo} />
      </>
    );
  }
  return (
    <>
      <p>{externalFailureText(outcome, EXTERNAL_CHANGE_UNKNOWN)}</p>
      <CorrelationReference id={outcome.correlationId} />
    </>
  );
}
