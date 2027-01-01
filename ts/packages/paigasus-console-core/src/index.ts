// SPDX-License-Identifier: Apache-2.0
//
// The package's main entry. It loads the wasm of the kernel. `lib/config.ts` of a zone must not load
// it, so `iamGrpcCaShape` has its own entry, `./iam-ca`. Server-only: every module it re-exports imports 'server-only', so a
// client component that reaches this package fails the build loudly rather than shipping a
// token-bearing module into a browser bundle.
import 'server-only';

export { principalPrnOf } from './principal-prn';
export { agentPrn, inboxPrn, parseAgentPrn, parseInboxPrn, type AgentRef, type InboxRef } from './agent-prn';
export { ROOT_PRN, isUuid, organizationPrn, parsePrincipalPrn, parseTenancyPrn, principalPrn, projectPrn, teamPrn, type PrincipalRef, type TenancyKind, type TenancyRef } from './prn-tenancy';
export { CORRELATION_HEADER, REQUEST_PATH_HEADER } from './correlation-header';
export { createJsonLogger, logger, type AppEventFields, type AppEventName, type ConsoleLogger } from './logger';
export { callIam, neverReachedIam, sessionExpired, type ActionState, type IamResult } from './errors';
export { resultUnknown } from './result-unknown';
export { MAX_BULK_REPLAY_ROWS, NAME_MAX_CODE_POINTS, formFields, formValues, invalidFormInput, nameField, prnField, toActionResult, type ActionResult, type FormAction } from './form';
export { FORBIDDEN_VIEW_CORRELATION, requestCorrelationId, requestPath } from './correlation';
export { createIamClients, type IamClients } from './iam-clients';
export { createPrincipalResolver } from './principal-resolver';
export { createConsoleRuntime, type ConsoleRuntime } from './runtime';

export { whoAmI, type Principal } from './principal';
export { IAM_ACTIONS, createMayI, type AnsweringMayI, type IamAction, type MayI } from './authorize';
export { SCOPE_CAP, cedarCapabilityOf, loadMyScopes, switcherOrgs, type MyScopes, type OwnGrant, type ScopeEntry, type ScopeLifecycle } from './scopes';
export { createAppDiscovery, descriptorCacheFor, resetDiscoveryForTest } from './discovery';
export {
  TOOL_POLICIES_CAPABILITY,
  enforcementOf,
  grantViewOf,
  MAX_GRANT_NAMES,
  deleteToolGrant,
  deleteToolGrantForm,
  putToolGrant,
  putToolGrantForm,
  toolGrantFormInput,
  toolGrantRejection,
  toolGrantSubjectForm,
  levelOf,
  loadToolGrant,
  SET_BY_CALLER_LABEL,
  subjectToPb,
  toolPoliciesCapabilityOf,
  type EnforcementView,
  type DeleteToolGrantInput,
  type GetToolGrantResponseShape,
  type PutToolGrantInput,
  type ParentNameView,
  type StoredNameView,
  type ToolGrantDeps,
  type ToolGrantLevelView,
  type ToolGrantOk,
  type ToolGrantParams,
  type ToolGrantSubjectRef,
  type ToolGrantView,
} from './tool-grants';
export { refreshesAfterToolGrant } from './tool-grant-refresh';
export { approvalFailureOf, toApprovalView, type ApprovalFailure, type ApprovalViewData } from './approval-view';
