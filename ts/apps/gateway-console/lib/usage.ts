// SPDX-License-Identifier: Apache-2.0
//
// The usage composition (SMA-1149): the gateway's UsageService client and the one wrapper around a
// usage call. It imports lib/console.ts, so lib/nav.ts must not import this module.
import 'server-only';
import { ConnectError, type CallOptions } from '@connectrpc/connect';
import { navStateOf, type NavEntryState } from '@paigasus/app-shell';
import { CORRELATION_HEADER, logger, requestCorrelationId } from '@paigasus/console-core';
import type { CapabilityKey, ServiceState } from '@paigasus/discovery/types';
import { mapError, type PaigasusError } from '@paigasus/sdk/errors';
import { createUsageClient, type UsageClient } from '@paigasus/sdk/usage';
import { currentSession } from './console';
import { getRuntimeConfig } from './config';

export const USAGE_CAPABILITY: CapabilityKey = 'gateway.usage';

export type UsageMethod = 'GetUsageReport' | 'ListUsageFacets' | 'ListUsageRecords' | 'GetUsageRecord';

export type UsageResult<T> = { readonly ok: true; readonly value: T } | { readonly ok: false; readonly error: PaigasusError };

/** The gateway's gRPC address, or null when the deployment has none. */
export function usageGrpcUrl(): string | null {
  return getRuntimeConfig().PAIGASUS_GATEWAY_GRPC_URL ?? null;
}

/** FOR A PAGE RENDER ONLY. null: no address. The bearer is the access token of the session. */
export async function usageClient(): Promise<UsageClient | null> {
  const baseUrl = usageGrpcUrl();
  if (baseUrl === null) return null;
  const ca = getRuntimeConfig().PAIGASUS_GATEWAY_GRPC_CA_PATH;
  const { accessToken } = await currentSession();
  return createUsageClient({ baseUrl, ...(ca === undefined ? {} : { caCertPem: ca.pem }) }, { bearer: accessToken });
}

/**
 * The time limit of one usage call. The worst case of the gateway is 14 s (4 s for IAM, 2 s for a
 * place at the store, 8 s for the read), so the console waits longer than that (SMA-1159).
 */
export const USAGE_TIMEOUT_MS = 15_000;

/** The time limit and the header with the correlation id of this request, for each call. */
export async function usageCallOptions(): Promise<CallOptions> {
  const id = await requestCorrelationId();
  return { timeoutMs: USAGE_TIMEOUT_MS, ...(id === null ? {} : { headers: { [CORRELATION_HEADER]: id } }) };
}

/**
 * Runs one usage call. A ConnectError becomes a PaigasusError as data and ONE log line with no
 * message text. Any other throw is thrown again, so Next's redirect() and a real bug are not
 * swallowed.
 */
export async function callUsage<T>(method: UsageMethod, fn: () => Promise<T>): Promise<UsageResult<T>> {
  try {
    return { ok: true, value: await fn() };
  } catch (err) {
    if (!(err instanceof ConnectError)) throw err;
    const error = mapError({ kind: 'grpc', error: err });
    logger.appEvent('usage.call_failed', {
      method,
      presentation: error.presentation,
      reason: error.rawReason,
      code: error.transport.kind === 'grpc' ? error.transport.codeName : null,
      correlation_id: error.correlationId,
      request_correlation_id: await requestCorrelationId(),
    });
    return { ok: false, error };
  }
}

/** 'absent' when there is no address, else the state of `gateway.usage`. */
export function usageState(gateway: ServiceState): NavEntryState['state'] {
  return usageGrpcUrl() === null ? 'absent' : navStateOf(gateway, USAGE_CAPABILITY).state;
}
