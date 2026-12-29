// SPDX-License-Identifier: Apache-2.0
//
// The agents composition (SMA-795): the agent host's ApprovalService client, the shape check for an
// approval token, and the one wrapper around an agent host call.
//
// WHY NOT callIam. @paigasus/console-core's callIam logs the request PATH. On the approval route
// the path holds the approval token, so this wrapper logs the event `agents.call_failed` with no
// path (plan D3, spec C50). The token also never goes into a log line, an error or a message.
import 'server-only';
import { ConnectError } from '@connectrpc/connect';
import { logger, requestCorrelationId } from '@paigasus/console-core';
import { createAgentsClient, type ApprovalClient } from '@paigasus/sdk/agents';
import { mapError, type PaigasusError } from '@paigasus/sdk/errors';
import { optionalSession } from './console';
import { getRuntimeConfig } from './config';
import { GATEWAY_BASE_PATH } from './nav';

// `v1.` and two 43-character base64url parts, no padding (spec 6.9: a 32-byte id and nonce, a
// 32-byte MAC). Anchored, so a trailing `.` or `>` from an email is refused.
const TOKEN_SHAPE = /^v1\.[A-Za-z0-9_-]{43}\.[A-Za-z0-9_-]{43}$/;

export function isApprovalTokenShape(value: unknown): value is string {
  return typeof value === 'string' && TOKEN_SHAPE.test(value);
}

/** The public path of the approval page for `token`. */
export function approvalPath(token: string): string {
  return `${GATEWAY_BASE_PATH}/approvals/${token}`;
}

/** The agent host's gRPC address, or null when the deployment has none. */
export function agentsGrpcUrl(): string | null {
  return getRuntimeConfig().PAIGASUS_AGENTS_GRPC_URL ?? null;
}

/** A client bound to `bearer`, or null when no agent host is configured. FOR A SERVER COMPONENT ONLY. */
export function approvalClientForToken(bearer: string): ApprovalClient | null {
  const baseUrl = agentsGrpcUrl();
  if (baseUrl === null) return null;
  // The CA of the agent host, when the deployment sets one (SMA-1064).
  const ca = getRuntimeConfig().PAIGASUS_AGENTS_GRPC_CA_PATH;
  return createAgentsClient({ baseUrl, ...(ca === undefined ? {} : { caCertPem: ca.pem }) }, { bearer });
}

export type ApprovalClientForAction = { readonly kind: 'ready'; readonly client: ApprovalClient } | { readonly kind: 'not-configured' } | { readonly kind: 'relogin' };

/**
 * The client for a Server Action. Never redirects: a redirect from an action carries no base path
 * and leaves the zone (plan D1). The config is read first, so a deployment with no agent host
 * answers `not-configured` whatever the session is.
 */
export async function approvalClientForAction(): Promise<ApprovalClientForAction> {
  if (agentsGrpcUrl() === null) return { kind: 'not-configured' };
  const session = await optionalSession();
  if (session === null) return { kind: 'relogin' };
  const client = approvalClientForToken(session.accessToken);
  return client === null ? { kind: 'not-configured' } : { kind: 'ready', client };
}

export type AgentsResult<T> = { readonly ok: true; readonly value: T } | { readonly ok: false; readonly error: PaigasusError };

/**
 * Runs one agent host call. A ConnectError becomes a PaigasusError as data and ONE log line. Any
 * other throw is thrown again, so Next's redirect() and a real bug are not swallowed.
 */
export async function callAgents<T>(method: 'GetApproval' | 'DecideApproval', fn: () => Promise<T>): Promise<AgentsResult<T>> {
  try {
    return { ok: true, value: await fn() };
  } catch (err) {
    if (!(err instanceof ConnectError)) throw err;
    const error = mapError({ kind: 'grpc', error: err });
    logger.appEvent('agents.call_failed', {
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
