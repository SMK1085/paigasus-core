// SPDX-License-Identifier: Apache-2.0
//
// The client of the agent host, and the one wrapper around a call to it.
//
// WHY NOT callIam. callIam of @paigasus/console-core logs the event `iam.call_failed` with the
// request path. A call to the agent host has its own event, and its log line holds no path and no
// text of an agent.
import 'server-only';
import { ConnectError } from '@connectrpc/connect';
import { logger, requestCorrelationId } from '@paigasus/console-core';
import {
  createAgentServiceClient,
  createAgentsClient,
  createExternalAgentServiceClient,
  createOperatorServiceClient,
  type AgentServiceClient,
  type ApprovalClient,
  type ExternalAgentServiceClient,
  type OperatorServiceClient,
} from '@paigasus/sdk/agents';
import { mapError, type PaigasusError } from '@paigasus/sdk/errors';
import { getRuntimeConfig } from './config';
import { currentSession, optionalSession } from './console';

/** The RPCs of AgentService, OperatorService, ApprovalService and ExternalAgentService that this app calls. The name goes into the log line. */
export type AgentsMethod =
  | 'ListAgents'
  | 'GetAgent'
  | 'ListInboxes'
  | 'GetAgentOptions'
  | 'CreateAgent'
  | 'CreateInbox'
  | 'ListOperatedInboxes'
  | 'GetOperatedInbox'
  | 'ListInboxEvents'
  | 'GetInboxEvent'
  | 'ListRuns'
  | 'ReplayInboxEvent'
  | 'ListPendingApprovals'
  | 'DecidePendingApproval'
  | 'ListMemoryFiles'
  | 'GetMemoryFile'
  | 'PutMemoryFile'
  | 'DeleteMemoryFile'
  | 'ListTimers'
  | 'PauseTimer'
  | 'ResumeTimer'
  | 'CancelTimer'
  | 'RegisterExternalAgent'
  | 'GetExternalAgent'
  | 'ListExternalAgents'
  | 'UpdateExternalAgent'
  | 'SetExternalAgentEnabled'
  | 'ArchiveExternalAgent'
  | 'SetExternalAgentCredential'
  | 'ClearExternalAgentCredential'
  | 'SetDeclaredFramework';

export type AgentsResult<T> = { readonly ok: true; readonly value: T } | { readonly ok: false; readonly error: PaigasusError };

/** The address of the agent host, and its CA when the deployment sets one (SMA-1064). */
function agentsTransport(): { baseUrl: string; caCertPem?: string } {
  const { PAIGASUS_AGENTS_GRPC_URL: baseUrl, PAIGASUS_AGENTS_GRPC_CA_PATH: ca } = getRuntimeConfig();
  return { baseUrl, ...(ca === undefined ? {} : { caCertPem: ca.pem }) };
}

/**
 * A client with the access token of this request. FOR A PAGE RENDER ONLY: currentSession() redirects
 * to login when there is no session, and a redirect from a Server Action leaves the zone.
 */
export async function agentClient(): Promise<AgentServiceClient> {
  const session = await currentSession();
  return createAgentServiceClient(agentsTransport(), { bearer: session.accessToken });
}

/** The client of OperatorService, with the access token of this request. FOR A PAGE RENDER ONLY, for the reason of agentClient. */
export async function operatorClient(): Promise<OperatorServiceClient> {
  const session = await currentSession();
  return createOperatorServiceClient(agentsTransport(), { bearer: session.accessToken });
}

/** The client of ApprovalService, with the access token of this request. FOR A PAGE RENDER ONLY, for the reason of agentClient. */
export async function approvalClient(): Promise<ApprovalClient> {
  const session = await currentSession();
  return createAgentsClient(agentsTransport(), { bearer: session.accessToken });
}

/** The client of ExternalAgentService, with the access token of this request. FOR A PAGE RENDER ONLY, for the reason of agentClient. */
export async function externalAgentClient(): Promise<ExternalAgentServiceClient> {
  const session = await currentSession();
  return createExternalAgentServiceClient(agentsTransport(), { bearer: session.accessToken });
}

export type AgentsClientsForAction =
  | {
      readonly kind: 'ready';
      readonly agent: AgentServiceClient;
      readonly operator: OperatorServiceClient;
      readonly approval: ApprovalClient;
      readonly external: ExternalAgentServiceClient;
    }
  | { readonly kind: 'relogin' };

/**
 * The clients for a Server Action. It NEVER redirects: the redirect of an action has no base path and
 * leaves the zone. No session is a `relogin` result, and then no client exists. The clients carry the
 * access token of this request, so the host decides on access for this caller.
 */
export async function agentClientsForAction(): Promise<AgentsClientsForAction> {
  const session = await optionalSession();
  if (session === null) return { kind: 'relogin' };
  const options = agentsTransport();
  const auth = { bearer: session.accessToken };
  return {
    kind: 'ready',
    agent: createAgentServiceClient(options, auth),
    operator: createOperatorServiceClient(options, auth),
    approval: createAgentsClient(options, auth),
    external: createExternalAgentServiceClient(options, auth),
  };
}

/**
 * Runs one call to the agent host. A ConnectError becomes a PaigasusError as data, and ONE log line.
 * Any other error is thrown again, so redirect() of Next and a real defect are not swallowed.
 */
export async function callAgents<T>(method: AgentsMethod, fn: () => Promise<T>): Promise<AgentsResult<T>> {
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
