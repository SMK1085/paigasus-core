// SPDX-License-Identifier: Apache-2.0
//
// POST /gateway/api/model-credential-test (SMA-1019 spec § 5.3). Public in proxy.ts: it answers its
// OWN 401 JSON, never a login redirect. The logic is lib/credential-test-route.ts; this file only
// connects the real dependencies.
import { requestCorrelationId } from '@paigasus/console-core';
import { authRuntime } from '../../../lib/auth';
import { getRuntimeConfig } from '../../../lib/config';
import { optionalSession } from '../../../lib/console';
import { testCredential } from '../../../lib/credential-test-client';
import { createCredentialTestRoute } from '../../../lib/credential-test-route';

export const dynamic = 'force-dynamic';

const handle = createCredentialTestRoute({
  publicOrigin: async () => (await authRuntime()).publicOrigin,
  session: () => optionalSession(),
  gatewayBaseUrl: () => getRuntimeConfig().PAIGASUS_SERVICES['gateway'] ?? null,
  correlationId: () => requestCorrelationId(),
  test: testCredential,
});

export async function POST(request: Request): Promise<Response> {
  return handle(request);
}
