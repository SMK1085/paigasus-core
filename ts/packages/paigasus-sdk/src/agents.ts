// SPDX-License-Identifier: Apache-2.0
import './server-guard';

import { createClient } from '@connectrpc/connect';
import type { Client } from '@connectrpc/connect';
import { ApprovalService } from '@paigasus/proto/agents';

import { bindAuth } from './iam';
import { getTransport } from './transport';
import type { Auth, TransportOptions } from './transport';

export { ApprovalDecisionKind, ApprovalService, ApprovalState } from '@paigasus/proto/agents';
export type { Approval } from '@paigasus/proto/agents';
export { disposeTransports } from './transport';
export type { Auth, TransportOptions } from './transport';

export type ApprovalClient = Client<typeof ApprovalService>;

/**
 * Build a request-scoped client for the agent host `ApprovalService` (SMA-795).
 *
 * The same rules as `createIamClient` hold. `auth` is required, so a forgotten token is a compile
 * error. The transport is cached and shared. The client holds a bearer, so its lifetime is one
 * request: never keep it in module scope.
 */
export function createAgentsClient(options: TransportOptions, auth: Auth): ApprovalClient {
  return bindAuth(createClient(ApprovalService, getTransport(options)), auth);
}
