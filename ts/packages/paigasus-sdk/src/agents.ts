// SPDX-License-Identifier: Apache-2.0
import './server-guard';

import { createClient } from '@connectrpc/connect';
import type { Client } from '@connectrpc/connect';
import { AgentService, ApprovalService, ExternalAgentService, OperatorService } from '@paigasus/proto/agents';

import { bindAuth } from './iam';
import { getTransport } from './transport';
import type { Auth, TransportOptions } from './transport';

export {
  AgentCredentialResult,
  AgentEntryPath,
  AgentFrameworkConfidence,
  AgentFrameworkSignal,
  AgentFrameworkSource,
  AgentReachability,
  AgentService,
  ApprovalDecisionKind,
  ApprovalService,
  ApprovalState,
  Compaction,
  EventDeadReason,
  ExternalAgentProtocol,
  ExternalAgentService,
  InboxAccess,
  InboxEventStatus,
  OperatorService,
  PendingApprovalHidden,
  PromptCache,
  TimerKind,
  TimerListFilter,
  TimerStatus,
} from '@paigasus/proto/agents';
export type {
  Agent,
  AgentFrameworkDetection,
  AgentPastFramework,
  Approval,
  ContextPolicy,
  ExternalAgent,
  GetAgentOptionsResponse,
  GetMemoryFileResponse,
  Inbox,
  InboxEventContent,
  InboxEventSummary,
  ListMemoryFilesResponse,
  ListTimersResponse,
  MemoryFileSummary,
  OperatedInbox,
  OperatorRun,
  OperatorTimer,
  PendingApproval,
} from '@paigasus/proto/agents';
export { disposeTransports } from './transport';
export type { Auth, TransportOptions } from './transport';

export type ApprovalClient = Client<typeof ApprovalService>;
export type AgentServiceClient = Client<typeof AgentService>;
export type OperatorServiceClient = Client<typeof OperatorService>;
export type ExternalAgentServiceClient = Client<typeof ExternalAgentService>;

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

/**
 * Build a request-scoped client for the agent host `AgentService` (SMA-799).
 *
 * The rules of `createAgentsClient` hold. `auth` is required. The transport is cached and shared.
 * The client holds a bearer, so its lifetime is one request.
 */
export function createAgentServiceClient(options: TransportOptions, auth: Auth): AgentServiceClient {
  return bindAuth(createClient(AgentService, getTransport(options)), auth);
}

/**
 * Build a request-scoped client for the agent host `OperatorService` (SMA-799).
 *
 * The rules of `createAgentsClient` hold. `auth` is required. The transport is cached and shared.
 * The client holds a bearer, so its lifetime is one request.
 */
export function createOperatorServiceClient(options: TransportOptions, auth: Auth): OperatorServiceClient {
  return bindAuth(createClient(OperatorService, getTransport(options)), auth);
}

/**
 * Build a request-scoped client for the agent host `ExternalAgentService` (SMA-1041).
 *
 * The rules of `createAgentsClient` hold. `auth` is required. The transport is cached and shared.
 * The client holds a bearer, so its lifetime is one request.
 */
export function createExternalAgentServiceClient(options: TransportOptions, auth: Auth): ExternalAgentServiceClient {
  return bindAuth(createClient(ExternalAgentService, getTransport(options)), auth);
}
