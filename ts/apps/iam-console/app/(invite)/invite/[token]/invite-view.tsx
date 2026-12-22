// SPDX-License-Identifier: Apache-2.0
//
// The element tree of the accept page (SMA-974 spec § 9.3). A plain function, not a component, so that the page
// returns the whole tree and a test can read every element of it. SERVER: the Accept form is the one client
// component, and its props are the action and the org name, never the token.
import type { ReactElement, ReactNode } from 'react';
import { Card, ErrorState, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import { IAM_BASE_PATH } from '../../../../lib/nav';
import { inviteDateText } from '../../../(console)/orgs/_members/invites';
import { PRESENTATION_COPY } from '../../../_components/error-copy';
import { CorrelationReference } from '../../../_components/error-reference';
import { AcceptForm } from './accept-form';
import type { AcceptState } from './actions';
import { expirySentence, failureText, INVITE_COPY, inviteSentence, mismatchText } from './copy';
import type { InvitePageState } from './load';

type Action = (previous: AcceptState, form: FormData) => Promise<AcceptState>;

function frame(heading: string, body: ReactNode): ReactElement {
  return (
    <main className="mx-auto flex w-full max-w-xl flex-col gap-4 p-8">
      <Card>
        <h1 id="invite-heading" className="text-2xl font-semibold">
          {heading}
        </h1>
        {body}
      </Card>
    </main>
  );
}

export function inviteView(state: InvitePageState, action: Action): ReactElement {
  if (state.kind === 'unavailable') return frame('Invite', <p className="text-sm">{INVITE_COPY.unavailable}</p>);
  if (state.kind === 'failure') return frame('Invite', <p className="text-sm">{failureText(state.reason, { orgName: null })}</p>);
  if (state.kind === 'error') {
    const copy = PRESENTATION_COPY[state.error.presentation];
    return frame(
      'Invite',
      <section data-testid="page-error" data-presentation={state.error.presentation}>
        <ErrorState title={copy.title} description={copy.body} />
        <CorrelationReference id={state.error.correlationId} />
      </section>,
    );
  }
  const { preview, signedInAs } = state;
  const orgName = preview.level === 'organization' ? preview.nodeName : preview.orgName;
  return frame(
    `Join ${preview.nodeName}`,
    <>
      <p className="text-sm">{inviteSentence(preview)}</p>
      <p className="text-muted-foreground text-sm">{expirySentence(preview.email, inviteDateText(preview.expiresAt))}</p>
      {preview.emailMatches ? (
        <AcceptForm action={action} orgName={orgName} />
      ) : (
        <>
          <p role="alert" className="text-sm font-medium">
            {mismatchText(preview.email, signedInAs)}
          </p>
          <form method="post" action={`${IAM_BASE_PATH}/auth/logout`} className="flex justify-end">
            <button type="submit" className={SECONDARY_BUTTON_CLASS}>
              {INVITE_COPY.logOut}
            </button>
          </form>
        </>
      )}
    </>,
  );
}
