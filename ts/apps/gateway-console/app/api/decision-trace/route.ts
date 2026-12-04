// SPDX-License-Identifier: Apache-2.0
//
// POST /gateway/api/decision-trace (SMA-802 spec § 5.9). Public in proxy.ts: it answers its OWN
// 401 JSON, never a login redirect. The logic is lib/decision-trace-route.ts; this file only
// connects the real dependencies.
import { requestCorrelationId } from '@paigasus/console-core';
import { authRuntime } from '../../../lib/auth';
import { getRuntimeConfig } from '../../../lib/config';
import { optionalSession } from '../../../lib/console';
import { fetchDecisionTrace } from '../../../lib/decision-trace-client';
import { createDecisionTraceRoute } from '../../../lib/decision-trace-route';

export const dynamic = 'force-dynamic';

const handle = createDecisionTraceRoute({
  publicOrigin: async () => (await authRuntime()).publicOrigin,
  session: () => optionalSession(),
  gatewayBaseUrl: () => getRuntimeConfig().PAIGASUS_SERVICES['gateway'] ?? null,
  correlationId: () => requestCorrelationId(),
  fetchTrace: fetchDecisionTrace,
});

export async function POST(request: Request): Promise<Response> {
  return handle(request);
}
