// SPDX-License-Identifier: Apache-2.0
//
// POST /agents/api/agent-run (SMA-1069). Public in proxy.ts: it answers its OWN 401, never a login
// redirect. The logic is lib/agent-run-route.ts; this file only connects the real dependencies.
import { requestCorrelationId } from '@paigasus/console-core';
import { startAgentRun } from '../../../lib/agent-run-client';
import { AGENT_RUN_MAX_BODY_BYTES, createAgentRunRoute } from '../../../lib/agent-run-route';
import { authRuntime } from '../../../lib/auth';
import { getRuntimeConfig } from '../../../lib/config';
import { optionalSession } from '../../../lib/console';

export const dynamic = 'force-dynamic';

const handle = createAgentRunRoute({
  publicOrigin: async () => (await authRuntime()).publicOrigin,
  session: () => optionalSession(),
  gatewayBaseUrl: () => getRuntimeConfig().PAIGASUS_SERVICES['gateway'] ?? null,
  correlationId: () => requestCorrelationId(),
  startRun: startAgentRun,
  maxBodyBytes: AGENT_RUN_MAX_BODY_BYTES,
});

export async function POST(request: Request): Promise<Response> {
  return handle(request);
}
