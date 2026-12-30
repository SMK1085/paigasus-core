// SPDX-License-Identifier: Apache-2.0
//
// The loader of the accept page (SMA-974 spec § 8.3, § 9.3). It takes its IAM client and the IAM service state
// as ports. A token of the wrong shape (a pasted link with a character too many or too few, Review Focus 1)
// reaches IAM not at all. Without `iam.invitation.links` the page says that invites are not available, and no
// call runs (plan D10). The token goes only into the body of PreviewInvitation.
import 'server-only';
import type { ServiceState } from '@paigasus/discovery/types';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { callIam, neverReachedIam, parseTenancyPrn, type IamClients } from '@paigasus/console-core';
import { isInviteTokenShape } from '../../../../lib/invite';
import { timestampIso } from '../../../../lib/time';
import type { NodeLevel } from '../../../(console)/orgs/_members/roles';
import { inviteFailureOf } from './commands';
import type { InviteFailureReason } from './copy';

export type InvitePreviewView = {
  readonly level: NodeLevel;
  readonly nodePrn: string;
  readonly nodeName: string;
  /** The parent organization of a team or project. null for an organization invite. */
  readonly orgName: string | null;
  readonly roleKey: string;
  /** null when IAM does not know the inviter. */
  readonly inviterName: string | null;
  readonly email: string;
  /** ISO 8601, UTC, or '' when IAM sent no usable date. */
  readonly expiresAt: string;
  readonly emailMatches: boolean;
};

export type InvitePageState =
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'degraded' }
  | { readonly kind: 'failure'; readonly reason: InviteFailureReason }
  | { readonly kind: 'error'; readonly error: PaigasusError }
  | { readonly kind: 'preview'; readonly preview: InvitePreviewView; readonly signedInAs: string | null };

/** IAM is available and reports `iam.invitation.links`. */
function linksCapabilityOf(iam: ServiceState): boolean {
  return iam.state === 'available' && iam.capabilities.includes('iam.invitation.links');
}

function levelOf(nodePrn: string): NodeLevel | null {
  const node = parseTenancyPrn(nodePrn);
  if (node === null) return null;
  return node.kind === 'organization' || node.kind === 'team' || node.kind === 'project' ? node.kind : null;
}

const nonEmpty = (value: string): string | null => (value === '' ? null : value);

export async function loadInvitePage(
  deps: { readonly invitations: Pick<IamClients['invitations'], 'previewInvitation'>; readonly iam: ServiceState; readonly signedInAs: string | null },
  token: string,
): Promise<InvitePageState> {
  if (!isInviteTokenShape(token)) return { kind: 'failure', reason: 'invitation-invalid' };
  // A degraded IAM may still have the feature: the page says that IAM does not answer, not that invites are off.
  if (deps.iam.state === 'degraded') return { kind: 'degraded' };
  if (!linksCapabilityOf(deps.iam)) return { kind: 'unavailable' };
  const previewed = await callIam(() => deps.invitations.previewInvitation({ linkToken: token }));
  if (!previewed.ok) {
    const reason = inviteFailureOf(previewed.error);
    return reason === null ? { kind: 'error', error: previewed.error } : { kind: 'failure', reason };
  }
  const answer = previewed.value;
  const level = levelOf(answer.nodePrn);
  if (level === null) {
    return { kind: 'error', error: neverReachedIam({ presentation: 'generic', message: 'IAM sent a node that the console cannot show.', transport: { kind: 'http', status: 502 } }) };
  }
  return {
    kind: 'preview',
    signedInAs: deps.signedInAs,
    preview: {
      level,
      nodePrn: answer.nodePrn,
      nodeName: answer.nodeName,
      orgName: level === 'organization' ? null : nonEmpty(answer.orgName),
      roleKey: answer.roleKey,
      // A display name can be only spaces (lib/person-name.ts). The text then names no person.
      inviterName: nonEmpty(answer.inviterName.trim()),
      email: answer.email,
      expiresAt: timestampIso(answer.expiresAt) ?? '',
      emailMatches: answer.emailMatches,
    },
  };
}
