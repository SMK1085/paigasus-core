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
import { CorrelationReference, SignInAgain } from '../../../_components/error-reference';
import { agentsGrpcUrl, approvalClientForToken, approvalPath, isApprovalTokenShape } from '../../../../lib/agents';
import { authRuntime } from '../../../../lib/auth';
import { optionalSession } from '../../../../lib/console';
import { decideApprovalAction } from './actions';
import { ApprovalDetails } from './approval-details';
import { DecisionForm } from './decision-form';
import { loadApproval } from './load';
import { COPY, failureCopy, type ApprovalView, type FailureKind } from './state';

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

// A decision whose time cannot be read has no time to show, so it shows a neutral text.
function decidedText(approval: ApprovalView): string {
  if (approval.decision === 'approve') return approval.decidedAt === null ? COPY.approvedNoTime : COPY.approvedAt(approval.decidedAt);
  return approval.decidedAt === null ? COPY.deniedNoTime : COPY.deniedAt(approval.decidedAt);
}

export default async function ApprovalPage({ params }: { params: Promise<{ token: string }> }): Promise<ReactElement> {
  await connection();
  const { token } = await params;
  if (agentsGrpcUrl() === null) return <Notice testId="approval-failure">{COPY.notConfigured}</Notice>;
  if (!isApprovalTokenShape(token)) return <Notice testId="approval-failure">{COPY.invalidLink}</Notice>;
  const session = (await optionalSession()) ?? (await requireSession(await authRuntime(), { returnTo: approvalPath(token) }));
  const state = await loadApproval({ client: approvalClientForToken(session.accessToken), now: Date.now }, token);
  if (state.kind === 'failure') return <Failure failure={state.failure} correlationId={state.correlationId} token={token} />;
  const { approval, phase } = state;
  return (
    <>
      <ApprovalDetails approval={approval} />
      {phase === 'open' ? <DecisionForm token={token} returnTo={approvalPath(token)} action={decideApprovalAction} /> : null}
      {phase === 'decided' ? <Notice testId="approval-outcome">{decidedText(approval)}</Notice> : null}
      {phase === 'expired' ? <Notice testId="approval-outcome">{COPY.expired}</Notice> : null}
      {phase === 'closed' ? <Notice testId="approval-outcome">{COPY.closed}</Notice> : null}
    </>
  );
}
