// SPDX-License-Identifier: Apache-2.0
//
// The accept command of the invite page (SMA-974 spec § 8.4, § 9.3). It takes its IAM clients as ports and no
// mayI: IAM decides. The token goes only into the body of AcceptInvitation. A token of the wrong shape reaches
// IAM not at all. On success the command answers the page of the node: the navigation is a full load, so
// nothing is revalidated.
import 'server-only';
import { z } from 'zod';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors/types';
import { callIam, parseTenancyPrn, type IamClients } from '@paigasus/console-core';
import { isInviteTokenShape } from '../../../../lib/invite';
import { IAM_BASE_PATH } from '../../../../lib/nav';
import type { InviteFailureReason } from './copy';

/**
 * The Accept form sends no field: the token comes from the request header that proxy.ts sets (plan D7). The
 * schema is still the gate of the action, as for every Server Action.
 */
export const acceptInviteForm = z.object({}).strict();

/** What the Accept form shows: the node page to go to, or the reason of a refusal. */
export type AcceptResult = { readonly ok: true; readonly href: string } | { readonly ok: false; readonly reason: InviteFailureReason | 'relogin' | 'generic' };

const FAILURES: ReadonlyMap<ErrorReason, InviteFailureReason> = new Map([
  [ErrorReason.INVITATION_INVALID, 'invitation-invalid'],
  [ErrorReason.INVITATION_EXPIRED, 'invitation-expired'],
  [ErrorReason.INVITATION_EMAIL_MISMATCH, 'invitation-email-mismatch'],
  [ErrorReason.INVITATION_EMAIL_NOT_VERIFIED, 'invitation-email-not-verified'],
  [ErrorReason.INVITATION_NODE_ARCHIVED, 'invitation-node-archived'],
  [ErrorReason.INVITATION_INVITER_NOT_PERMITTED, 'invitation-inviter-not-permitted'],
  [ErrorReason.INVITATION_ORG_MEMBERSHIP_REQUIRED, 'invitation-org-membership-required'],
]);

/** The invite reason of an IAM error, or null for an error that is not about the invite. */
export function inviteFailureOf(error: PaigasusError): InviteFailureReason | null {
  return error.reason === null ? null : (FAILURES.get(error.reason) ?? null);
}

function orgPath(orgId: string): string {
  return `${IAM_BASE_PATH}/orgs/${orgId}`;
}

/** The page of the node. A project PRN holds no team, so a project needs the team of GetProject. */
async function nodeHref(tenancy: Pick<IamClients['tenancy'], 'getProject'>, nodePrn: string): Promise<string | null> {
  const node = parseTenancyPrn(nodePrn);
  if (node === null) return null;
  if (node.kind === 'organization') return orgPath(node.orgId);
  if (node.kind === 'team') return `${orgPath(node.orgId)}/teams/${node.id}`;
  if (node.kind !== 'project') return null;
  const got = await callIam(() => tenancy.getProject({ prn: nodePrn }));
  const team = got.ok && got.value.project !== undefined ? parseTenancyPrn(got.value.project.teamPrn) : null;
  // The access is given already. Without the team the org page is the nearest page that the person can open.
  if (team === null || team.kind !== 'team' || team.orgId !== node.orgId) return orgPath(node.orgId);
  return `${orgPath(node.orgId)}/teams/${team.id}/projects/${node.id}`;
}

/** Spec § 8.4: accept the invite of the token. The first accept wins; a second one gets `invitation-invalid`. */
export async function acceptInvite(
  deps: { readonly invitations: Pick<IamClients['invitations'], 'acceptInvitation'>; readonly tenancy: Pick<IamClients['tenancy'], 'getProject'> },
  token: string | null,
): Promise<AcceptResult> {
  if (token === null || !isInviteTokenShape(token)) return { ok: false, reason: 'invitation-invalid' };
  const accepted = await callIam(() => deps.invitations.acceptInvitation({ linkToken: token }));
  if (!accepted.ok) {
    if (accepted.error.presentation === 'relogin') return { ok: false, reason: 'relogin' };
    return { ok: false, reason: inviteFailureOf(accepted.error) ?? 'generic' };
  }
  const href = await nodeHref(deps.tenancy, accepted.value.nodePrn);
  return href === null ? { ok: false, reason: 'generic' } : { ok: true, href };
}
