// SPDX-License-Identifier: Apache-2.0
//
// The approval page (SMA-795, GET). It loads the approval with the session token and shows it, or
// a fixed failure text. It never shows a message from the agent host. The token is in the URL, so
// the page sends no referrer, is not indexed, and logs nothing (spec C50).
//
// Order matters: no agent host address -> not-available text; a token of the wrong shape -> the
// invalid-link text with NO call; no session -> redirect to sign-in with returnTo. A redirect is
// allowed here because this is a server component (plan D1).
import type { ReactElement } from 'react';
import type { Metadata } from 'next';
import { connection } from 'next/server';
import { requireSession } from '@paigasus/auth/server';
import { APPROVAL_COPY, ApprovalDetails, failureCopy, storedDecisionText, type FailureKind } from '@paigasus/ui';
import { CorrelationReference, SignInAgain } from '../../../_components/error-reference';
import { agentsGrpcUrl, approvalClientForToken, approvalPath, isApprovalTokenShape } from '../../../../lib/agents';
import { authRuntime } from '../../../../lib/auth';
import { optionalSession } from '../../../../lib/console';
import { decideApprovalAction } from './actions';
import { GatewayDecisionForm } from './decision-form';
import { loadApproval } from './load';

export const metadata: Metadata = { title: 'Approval request', referrer: 'no-referrer', robots: { index: false, follow: false } };

function Notice({ children, testId }: { children: string; testId: string }): ReactElement {
  return (
    <p role="status" data-testid={testId}>
      {children}
    </p>
  );
}

function Failure({ failure, correlationId, token }: { failure: FailureKind; correlationId: string | null; token: string }): ReactElement {
  return (
    <section data-testid="approval-failure" data-failure={failure}>
      <p>{failureCopy(failure)}</p>
      {failure === 'relogin' ? <SignInAgain returnTo={approvalPath(token)} /> : null}
      {failure === 'unavailable' ? <CorrelationReference id={correlationId} /> : null}
    </section>
  );
}

export default async function ApprovalPage({ params }: { params: Promise<{ token: string }> }): Promise<ReactElement> {
  await connection();
  const { token } = await params;
  if (agentsGrpcUrl() === null) return <Notice testId="approval-failure">{APPROVAL_COPY.notConfigured}</Notice>;
  if (!isApprovalTokenShape(token)) return <Notice testId="approval-failure">{APPROVAL_COPY.invalidLink}</Notice>;
  const session = (await optionalSession()) ?? (await requireSession(await authRuntime(), { returnTo: approvalPath(token), returnToInCookie: true }));
  const state = await loadApproval({ client: approvalClientForToken(session.accessToken), now: Date.now }, token);
  if (state.kind === 'failure') return <Failure failure={state.failure} correlationId={state.correlationId} token={token} />;
  const { approval, phase } = state;
  return (
    <>
      <ApprovalDetails approval={approval} />
      {phase === 'open' ? <GatewayDecisionForm token={token} returnTo={approvalPath(token)} action={decideApprovalAction} /> : null}
      {phase === 'decided' ? <Notice testId="approval-outcome">{storedDecisionText(approval)}</Notice> : null}
      {phase === 'expired' ? <Notice testId="approval-outcome">{APPROVAL_COPY.expired}</Notice> : null}
      {phase === 'closed' ? <Notice testId="approval-outcome">{APPROVAL_COPY.closed}</Notice> : null}
    </>
  );
}
