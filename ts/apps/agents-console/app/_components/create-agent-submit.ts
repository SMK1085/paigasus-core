// SPDX-License-Identifier: Apache-2.0
//
// The rules of one submit of the create form (SMA-1001), with no React, so a test runs them with stubs.
// CLIENT-SAFE.
//
// One call at a time: a ref locks the form at once, because the disabled button shows only after the
// next render. After a success the lock stays, because the next page takes a moment to load.
import type { AgentField, CreateAgentInput, CreateAgentResult } from '../(console)/orgs/[org]/agents/setup-state';

export const FIELD_IDS: Readonly<Record<AgentField, string>> = {
  name: 'create-agent-name',
  model: 'create-agent-model',
  instructions: 'create-agent-instructions',
  // The first checkbox, so that the focus can go to it.
  tools: 'create-agent-tool-0',
  egressDomains: 'create-agent-egress',
};
export const MESSAGE_ID = 'create-agent-message';

export type CreateDeps = {
  readonly action: (input: CreateAgentInput) => Promise<CreateAgentResult>;
  /** The router of Next. It adds the base path itself, so the path has none. */
  readonly push: (path: string) => void;
  readonly run: (work: () => Promise<void>) => void;
  readonly show: (result: CreateAgentResult | null) => void;
};

export function submitCreate(lock: { current: boolean }, input: CreateAgentInput, deps: CreateDeps): void {
  if (lock.current) return;
  lock.current = true;
  deps.show(null);
  deps.run(async () => {
    let result: CreateAgentResult;
    try {
      result = await deps.action(input);
    } catch {
      // The browser lost the answer of the action. The host may have created the agent.
      result = { kind: 'failure', failure: 'unknown', presentation: 'degraded', correlationId: null };
    }
    if (result.kind === 'created') deps.push(`/orgs/${input.orgId}/agents/${result.agentId}`);
    else lock.current = false;
    deps.show(result);
  });
}

/** A taken name or a refused model is no longer the answer when the user changes that field. */
export function outcomeAfterChange(outcome: CreateAgentResult | null, change: Partial<CreateAgentInput>): CreateAgentResult | null {
  if (outcome?.kind !== 'failure') return outcome;
  const nameChanged = outcome.failure === 'name-taken' && change.name !== undefined;
  const modelChanged = outcome.failure === 'model-api-unsupported' && change.model !== undefined;
  return nameChanged || modelChanged ? null : outcome;
}

/** The element that gets the focus after a result: the wrong field, else the message. */
export function focusTarget(result: CreateAgentResult | null): string | null {
  if (result === null || result.kind === 'created') return null;
  if (result.kind === 'invalid' && result.field !== null) return FIELD_IDS[result.field];
  if (result.kind === 'failure' && result.failure === 'name-taken') return FIELD_IDS.name;
  if (result.kind === 'failure' && result.failure === 'model-api-unsupported') return FIELD_IDS.model;
  return MESSAGE_ID;
}
