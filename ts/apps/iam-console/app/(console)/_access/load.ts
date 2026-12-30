// SPDX-License-Identifier: Apache-2.0
//
// The shared reads of the access pages, Roles and Policies (SMA-1117). The pages read the Cedar
// policies of IAM, so they exist only when IAM reports `iam.authz.cedar`.
import 'server-only';
import { callIam, type IamClients, type IamResult } from '@paigasus/console-core';
import { capabilityOutcome } from '@paigasus/discovery/client';
import type { ServiceState } from '@paigasus/discovery/types';
import { readBounded } from '../../../lib/bounded-read';

export type AccessGate = 'not-found' | 'degraded' | 'available';

/** As in audit/load.ts: hidden is a 404, and degraded is not, because the feature may exist. */
const GATE = { hidden: 'not-found', shown: 'available', degraded: 'degraded' } as const;

export function accessGate(state: ServiceState): AccessGate {
  return GATE[capabilityOutcome(state, 'iam.authz.cedar')];
}

export type PolicyDoc = { readonly id: string; readonly kind: string; readonly source: string; readonly description: string; readonly system: boolean };

/** `truncated` is true when IAM has more policies than the console reads (lib/bounded-read.ts). */
export type PolicyList = { readonly policies: readonly PolicyDoc[]; readonly truncated: boolean };

export async function readPolicies(deps: { readonly authz: Pick<IamClients['authz'], 'listPolicies'> }): Promise<IamResult<PolicyList>> {
  const result = await readBounded<PolicyDoc>(async (limit, offset) => {
    const page = await callIam(() => deps.authz.listPolicies({ limit, offset }));
    if (!page.ok) return page;
    return {
      ok: true,
      value: page.value.policies.map((policy): PolicyDoc => ({ id: policy.policyId, kind: policy.kind, source: policy.source, description: policy.description, system: policy.system })),
    };
  });
  if (!result.ok) return result;
  return { ok: true, value: { policies: result.value.rows, truncated: result.value.truncated } };
}
