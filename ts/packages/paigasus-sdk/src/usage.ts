// SPDX-License-Identifier: Apache-2.0
import './server-guard';

import { createClient } from '@connectrpc/connect';
import type { Client } from '@connectrpc/connect';
import { UsageService } from '@paigasus/proto/usage';

import { bindAuth } from './iam';
import { getTransport } from './transport';
import type { Auth, TransportOptions } from './transport';

export { CostStatus, UsageBreakdownOrder, UsageBucket, UsageCalls, UsageDimension, UsageKind, UsageOutcome, UsageService, UsageSource, UsageVisibility } from '@paigasus/proto/usage';
export type {
  GetUsageRecordResponse,
  GetUsageReportResponse,
  ListUsageFacetsResponse,
  ListUsageRecordsResponse,
  UsageBreakdown,
  UsageFacet,
  UsageLosses,
  UsagePoint,
  UsageRecord,
  UsageTotals,
} from '@paigasus/proto/usage';
export { disposeTransports } from './transport';
export type { Auth, TransportOptions } from './transport';

export type UsageClient = Client<typeof UsageService>;

/**
 * Build a request-scoped client for the gateway `UsageService` (SMA-1149).
 *
 * The same rules as `createIamClient` hold. `auth` is required, so a forgotten token is a compile
 * error. The transport is cached and shared. The client holds a bearer, so its lifetime is one
 * request: never keep it in module scope.
 */
export function createUsageClient(options: TransportOptions, auth: Auth): UsageClient {
  return bindAuth(createClient(UsageService, getTransport(options)), auth);
}
