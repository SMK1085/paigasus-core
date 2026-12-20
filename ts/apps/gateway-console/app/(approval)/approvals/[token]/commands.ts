// SPDX-License-Identifier: Apache-2.0
//
// The decide command (SMA-795): one DecideApproval call. A repeated decision is an ordinary 200
// from the agent host (C14), so it is a `recorded` result too. On `approval-closed` the agent host
// sends no body, so one GetApproval reads the stored row (plan D4). The result is fixed data and
// never holds a message from the agent host.
import 'server-only';
import { z } from 'zod';
import { ApprovalDecisionKind, type ApprovalClient } from '@paigasus/sdk/agents';
import { ErrorReason } from '@paigasus/sdk/errors';
import { callAgents, isApprovalTokenShape } from '../../../../lib/agents';
import { approvalFailureOf, toApprovalView } from '@paigasus/console-core';
import type { DecideState } from '@paigasus/ui';

export const decideForm = z.object({
  token: z.string().refine(isApprovalTokenShape),
  decision: z.enum(['approve', 'deny']),
});

export async function decideApproval(deps: { readonly client: ApprovalClient }, input: { readonly token: string; readonly decision: 'approve' | 'deny' }): Promise<DecideState> {
  const { client } = deps;
  const { token } = input;
  const decision = input.decision === 'approve' ? ApprovalDecisionKind.APPROVE : ApprovalDecisionKind.DENY;
  const result = await callAgents('DecideApproval', () => client.decideApproval({ token, decision }));
  if (result.ok) {
    const { approval } = result.value;
    if (approval === undefined) return { kind: 'failure', failure: 'unavailable', correlationId: null };
    const view = toApprovalView(approval);
    // A 200 whose decision is not the one sent is not a record of this decision.
    if (view.decision !== input.decision) return { kind: 'failure', failure: 'unavailable', correlationId: null };
    // After `decided` and `executing` the row can be `resolved`, and then the run may be over, so the
    // page shows the stored decision and makes no claim about the run.
    if (view.state !== 'decided' && view.state !== 'executing') return { kind: 'closed', approval: view };
    return { kind: 'recorded', approval: view };
  }
  if (result.error.reason === ErrorReason.APPROVAL_CLOSED) {
    const read = await callAgents('GetApproval', () => client.getApproval({ token }));
    const row = read.ok ? read.value.approval : undefined;
    return { kind: 'closed', approval: row === undefined ? null : toApprovalView(row) };
  }
  return { kind: 'failure', failure: approvalFailureOf(result.error), correlationId: result.error.correlationId };
}
