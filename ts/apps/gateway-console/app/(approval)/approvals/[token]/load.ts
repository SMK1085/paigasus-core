// SPDX-License-Identifier: Apache-2.0
//
// Loads one approval for the page (SMA-795). It uses callAgents, which logs no path and no token
// (plan D3). A failure is a fixed kind, never a message from the agent host.
import 'server-only';
import type { ApprovalClient } from '@paigasus/sdk/agents';
import { callAgents } from '../../../../lib/agents';
import { approvalFailureOf, toApprovalView } from '@paigasus/console-core';
import { phaseOf } from '@paigasus/ui';
import type { ApprovalPageState } from './page-state';

export async function loadApproval(deps: { readonly client: ApprovalClient | null; readonly now: () => number }, token: string): Promise<ApprovalPageState> {
  if (deps.client === null) return { kind: 'failure', failure: 'not-configured', correlationId: null };
  const { client } = deps;
  const result = await callAgents('GetApproval', () => client.getApproval({ token }));
  if (!result.ok) return { kind: 'failure', failure: approvalFailureOf(result.error), correlationId: result.error.correlationId };
  const { approval } = result.value;
  if (approval === undefined) return { kind: 'failure', failure: 'unavailable', correlationId: null };
  const view = toApprovalView(approval);
  return { kind: 'approval', approval: view, phase: phaseOf(view, deps.now()) };
}
