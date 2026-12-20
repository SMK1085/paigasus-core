// SPDX-License-Identifier: Apache-2.0
//
// The loader of /agents/orgs/[org]/approvals: the approvals that wait for a decision in the inboxes of
// one organization. It checks the capability `agents.approvals` first: without it there is no call.
// The server removes the approval content for an admin and for a caller with no approver client.
import 'server-only';
import { approvalFailureOf, organizationPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { approvalClient, callAgents } from '../../../../../lib/agents';
import { agentsCapabilities } from '../../../../../lib/capabilities';
import { PAGE_SIZE } from '../../../../../lib/page-token';
import { toPendingView, type PendingApprovalView } from '../../../../../lib/operator-view';

export type ApprovalsPage =
  | { readonly kind: 'ok'; readonly items: PendingApprovalView[]; readonly nextPageToken: string; readonly operations: boolean }
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'not-configured' }
  | { readonly kind: 'bad-token' }
  | { readonly kind: 'error'; readonly error: PaigasusError };

export async function loadApprovals(input: { orgId: string; pageToken: string }): Promise<ApprovalsPage> {
  const caps = await agentsCapabilities();
  if (!caps.reachable) return { kind: 'unavailable' };
  if (!caps.approvals) return { kind: 'not-configured' };
  const client = await approvalClient();
  const result = await callAgents('ListPendingApprovals', () => client.listPendingApprovals({ orgPrn: organizationPrn(input.orgId), pageSize: PAGE_SIZE, pageToken: input.pageToken }));
  if (!result.ok) {
    if (result.error.rawReason === 'invalid-cursor') return { kind: 'bad-token' };
    if (approvalFailureOf(result.error) === 'not-configured') return { kind: 'not-configured' };
    return { kind: 'error', error: result.error };
  }
  const items = result.value.approvals.flatMap((pending) => toPendingView(input.orgId, pending) ?? []);
  return { kind: 'ok', items, nextPageToken: result.value.nextPageToken, operations: caps.operations };
}
