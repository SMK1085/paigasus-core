// SPDX-License-Identifier: Apache-2.0
//
// The root barrel. It re-exports every subpath so `@paigasus/sdk` serves a consumer that wants
// everything; the subpaths exist so a caller needing one surface does not pull the rest into its
// module graph (spec § 6.1).
//
// Each name is listed EXPLICITLY. `export *` from two modules that share a name drops the
// ambiguous name SILENTLY under the ES semantics TypeScript follows — no error, no warning — the
// exact failure ts/packages/paigasus-proto/src/iam.ts:5-14 documents for `ServiceInfo`.
import './server-guard';

export {
  AuditService,
  AuthnService,
  AuthorizationService,
  InvitationService,
  ModelService,
  OutboxService,
  ServiceAccountService,
  ServiceInfoService,
  TenancyService,
  ToolPolicyService,
  UserService,
  bindAuth,
  createIamClient,
  disposeTransports,
} from './iam';
export type { Auth, TransportOptions } from './iam';

// The guard-free ./iam/types entry (SMA-630, SMA-636). tests/index-barrel.test.ts requires every
// subpath export in this barrel.
export {
  ApiKeyStatus,
  InvitationFailure,
  InvitationState,
  ModelApiSupport,
  ModelProvider,
  ModelState,
  NodeStatus,
  PrincipalKind,
  ToolGrantEnforcement,
  ToolGrantLevel,
  ToolGrantNameState,
} from './iam/types';

export { DEFAULT_HEADER_TIMEOUT_MS, ORG_HEADER, createChatClient, createTerminalFrameParser } from './chat';
export type { ChatCallOptions, ChatClient, ChatClientOptions, ChatResult } from './chat';

export { ErrorDomain, ErrorReason, grpcCodeName, mapError, presentationForGrpcCode, presentationForHttpStatus, presentationForTransportCause, presentationOverride, reasonFromWire } from './errors';
export type { ErrorInput, PaigasusError, Presentation, TransportCause, TransportInfo } from './errors';
