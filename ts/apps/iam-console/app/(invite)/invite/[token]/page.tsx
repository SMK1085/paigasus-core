// SPDX-License-Identifier: Apache-2.0
//
// The accept page /iam/invite/<token> (SMA-974 spec § 9.3). The token is a secret in the URL path:
// - a token of the wrong shape shows the "does not work" text and makes no IAM call (Review Focus 1);
// - no session: requireSession() sends the person to the login, and the login keeps `returnTo` in its own
//   session store, not at the identity provider (plan, "Finding");
// - a degraded IAM: the degraded text, not "not available", because the feature may exist;
// - no `iam.invitation.links`: "Invites are not available." (plan D10);
// - else PreviewInvitation, with the token in the body only.
// proxy.ts sets Referrer-Policy and Cache-Control for the path, and writes the request path without the token.
// The token reaches no client component prop: the action reads it from a request header (plan D7).
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { connection } from 'next/server';
import { requireSession, toSessionView } from '@paigasus/auth/server';
import { authRuntime } from '../../../../lib/auth';
import { discovery, iamClients, optionalSession } from '../../../../lib/console';
import { INVITE_PATH, isInviteTokenShape } from '../../../../lib/invite';
import { IAM_BASE_PATH } from '../../../../lib/nav';
import { acceptInviteAction } from './actions';
import { inviteView } from './invite-view';
import { loadInvitePage } from './load';

export const metadata: Metadata = { title: 'Invite', referrer: 'no-referrer', robots: { index: false, follow: false } };

export default async function InvitePage({ params }: { params: Promise<{ token: string }> }): Promise<ReactElement> {
  await connection();
  const { token } = await params;
  if (!isInviteTokenShape(token)) return inviteView({ kind: 'failure', reason: 'invitation-invalid' }, acceptInviteAction);
  const session = (await optionalSession()) ?? (await requireSession(await authRuntime(), { returnTo: `${IAM_BASE_PATH}${INVITE_PATH}/${token}`, returnToInCookie: true }));
  const [iam, clients] = await Promise.all([discovery().getServiceState('iam', session.accessToken), iamClients()]);
  const state = await loadInvitePage({ invitations: clients.invitations, iam, signedInAs: toSessionView(session).email }, token);
  return inviteView(state, acceptInviteAction);
}
