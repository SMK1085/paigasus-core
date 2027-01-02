// SPDX-License-Identifier: Apache-2.0
//
// The reason -> presentation OVERRIDE table (spec § 9.4). Internal: reached through ./errors.
//
// Two mechanisms guard it and BOTH are required. This total `Record` makes a missing reason a
// COMPILE error — MEASURED on tsc 6.0.3, omitting a member yields "TS2741: Property
// '[ErrorReason.INTERNAL]' is missing". `tests/presentation.test.ts` iterates
// ErrorReasonSchema.values and makes it a TEST failure. The type alone can be switched off by a
// refactor to `Partial<Record<…>>`, which the test notices; the test alone runs later.
//
// The `Exclude` is load-bearing: UNSPECIFIED is the zero sentinel, the test skips it, and
// demanding an entry for it would make the table 165 keys rather than 164.
import { ErrorReason } from '@paigasus/proto';

import type { Presentation } from './types';

/** `'from-transport'` means "take the transport status table's answer", not "no opinion". */
export type PresentationEntry = Presentation | 'from-transport';

export const PRESENTATION: Record<Exclude<ErrorReason, ErrorReason.UNSPECIFIED>, PresentationEntry> = {
  [ErrorReason.SLUG_CONFLICT]: 'from-transport',
  [ErrorReason.DUPLICATE_MEMBERSHIP]: 'from-transport',
  [ErrorReason.EMAIL_CONFLICT]: 'from-transport',
  [ErrorReason.SERVICE_ACCOUNT_NAME_CONFLICT]: 'from-transport',
  [ErrorReason.INVALID_EMAIL]: 'from-transport',
  [ErrorReason.INVALID_SLUG]: 'from-transport',
  [ErrorReason.INVALID_NAME]: 'from-transport',
  [ErrorReason.INVALID_PRN]: 'from-transport',
  [ErrorReason.PRN_MISMATCH]: 'from-transport',
  [ErrorReason.INVALID_PAGINATION]: 'from-transport',
  [ErrorReason.NOTHING_TO_RENAME]: 'from-transport',
  [ErrorReason.NOT_FOUND]: 'from-transport',
  [ErrorReason.PARENT_ARCHIVED]: 'from-transport',
  [ErrorReason.NODE_ARCHIVED]: 'from-transport',
  [ErrorReason.MISSING_ORG_MEMBERSHIP]: 'from-transport',
  [ErrorReason.FORBIDDEN]: 'from-transport',
  [ErrorReason.UNKNOWN_ROLE]: 'from-transport',
  [ErrorReason.INVALID_SCOPE]: 'from-transport',
  [ErrorReason.SYSTEM_IMMUTABLE]: 'from-transport',
  [ErrorReason.POLICY_INVALID]: 'from-transport',
  [ErrorReason.POLICY_CONFLICT]: 'from-transport',
  [ErrorReason.INVALID_ACTION]: 'from-transport',
  [ErrorReason.INVALID_BULK_REPLAY]: 'from-transport',
  [ErrorReason.NOT_SYSTEM_OWNED]: 'from-transport',
  [ErrorReason.FLEET_NOT_CONVERGED]: 'from-transport',
  [ErrorReason.INVALID_TOKEN]: 'from-transport',
  [ErrorReason.IDENTITY_NOT_PROVISIONED]: 'from-transport',
  [ErrorReason.PROVISIONING_FAILED]: 'from-transport',
  [ErrorReason.PRINCIPAL_INACTIVE]: 'disabled',
  [ErrorReason.AUTHN_UNAVAILABLE]: 'from-transport',
  [ErrorReason.GRANTS_SURVIVE]: 'from-transport',
  [ErrorReason.DECISION_CHANGE_UNACKNOWLEDGED]: 'from-transport',
  [ErrorReason.INVALID_TIMESTAMP]: 'from-transport',
  [ErrorReason.INVALID_UUID]: 'from-transport',
  [ErrorReason.INVALID_CURSOR]: 'from-transport',
  [ErrorReason.INVALID_SORT]: 'from-transport',
  [ErrorReason.INVALID_AUDIT_OUTCOME]: 'from-transport',
  [ErrorReason.INVALID_PRINCIPAL_KIND]: 'from-transport',
  [ErrorReason.MISSING_REQUIRED_FIELD]: 'from-transport',
  [ErrorReason.MUTUALLY_EXCLUSIVE_FIELDS]: 'from-transport',
  [ErrorReason.SERVICE_MIGRATING]: 'from-transport',
  // SMA-712. The operator identity-link calls. The transport status table already presents
  // 400 as invalid input and 409 as a conflict.
  [ErrorReason.INVALID_REASON]: 'from-transport',
  [ErrorReason.UNKNOWN_ISSUER]: 'from-transport',
  [ErrorReason.INVALID_SUBJECT]: 'from-transport',
  [ErrorReason.CANNOT_UNLINK_OWN_IDENTITY]: 'from-transport',
  [ErrorReason.EXTERNAL_IDENTITY_EXISTS]: 'from-transport',
  // SMA-700. IAM's own DPoP quota refusal (gRPC RESOURCE_EXHAUSTED with RetryInfo). The transport
  // table already presents it as rate-limited ("try again soon").
  [ErrorReason.DPOP_QUOTA_EXCEEDED]: 'from-transport',
  [ErrorReason.MISSING_AUTHORIZATION]: 'from-transport',
  [ErrorReason.INVALID_API_KEY]: 'from-transport',
  [ErrorReason.INSUFFICIENT_PERMISSIONS]: 'from-transport',
  [ErrorReason.MISSING_SCOPE]: 'from-transport',
  [ErrorReason.IAM_UNAVAILABLE]: 'from-transport',
  // ---- overrides (spec § 9.4) ----
  [ErrorReason.UPSTREAM_UNAVAILABLE]: 'degraded',
  [ErrorReason.UPSTREAM_RESPONSE_TOO_LARGE]: 'from-transport',
  [ErrorReason.UPSTREAM_TIMEOUT]: 'degraded',
  [ErrorReason.UPSTREAM_ERROR]: 'degraded',
  [ErrorReason.STREAMING_DISABLED]: 'from-transport',
  // SMA-635. Both answer 400, which the transport table already presents as invalid input, as it
  // does for the other gateway 400 codes.
  [ErrorReason.INVALID_ORG_HEADER]: 'from-transport',
  [ErrorReason.ORG_REQUIRED]: 'from-transport',
  // SMA-677. The gateway's own 429s. A rate refusal keeps the transport table's `rate-limited`
  // answer ("try again soon"). A used-up budget cannot succeed for hours, so it gets its own
  // presentation, whose copy says to ask an administrator instead of to try again.
  [ErrorReason.RATE_LIMITED]: 'from-transport',
  [ErrorReason.BUDGET_EXHAUSTED]: 'quota-exhausted',
  // SMA-749. The gateway could not check a non-stream answer for tool calls, so it refused to
  // forward it. A 502 like an upstream failure: the transport table's `degraded` copy fits.
  [ErrorReason.TOOL_INTERCEPTION_MALFORMED_RESPONSE]: 'from-transport',
  // SMA-769.
  [ErrorReason.RESPONSES_STATEFUL_NOT_SUPPORTED]: 'from-transport',
  [ErrorReason.INTERNAL]: 'from-transport',
  [ErrorReason.INVALID_REQUEST_BODY]: 'from-transport',
  [ErrorReason.REQUEST_TOO_LARGE]: 'from-transport',
  [ErrorReason.MISSING_AUTH_CONTEXT]: 'from-transport',
  [ErrorReason.CAPABILITY_DISABLED]: 'disabled',
  [ErrorReason.UNSUPPORTED_CONTENT_TYPE]: 'from-transport',
  [ErrorReason.INVALID_REQUEST_SCHEMA]: 'invalid-input',
  [ErrorReason.INVALID_QUERY_PARAMETER]: 'from-transport',
  [ErrorReason.INVALID_PATH_SEGMENT]: 'from-transport',
  // SMA-700. A 401 from both services; the transport table already presents it as relogin.
  [ErrorReason.INVALID_DPOP_PROOF]: 'from-transport',
  // SMA-787. A 503 from the agent host. The transport status table already presents it.
  [ErrorReason.STORE_UNAVAILABLE]: 'from-transport',
  // SMA-852. The agent registry reasons. The transport status table already presents each status.
  [ErrorReason.AGENT_NAME_TAKEN]: 'from-transport',
  [ErrorReason.INBOX_EXISTS]: 'from-transport',
  [ErrorReason.AGENT_VERSION_MISMATCH]: 'from-transport',
  [ErrorReason.AGENT_ARCHIVED]: 'from-transport',
  [ErrorReason.UNKNOWN_MODEL]: 'from-transport',
  [ErrorReason.UNKNOWN_TOOL]: 'from-transport',
  [ErrorReason.INVALID_AGENT_FIELD]: 'from-transport',
  // SMA-851. A 409 from the agent host. The transport status table already presents a conflict.
  [ErrorReason.GATEWAY_ORG_TAKEN]: 'from-transport',
  // SMA-792. The agent host answers 412 over REST and FAILED_PRECONDITION over gRPC. The HTTP table
  // has no 412 row, so `from-transport` would show `generic` on REST and `conflict` on gRPC. The
  // pin makes both transports show `conflict`.
  [ErrorReason.DELIVERY_PRECONDITION_FAILED]: 'conflict',
  // A 400 over REST and INVALID_ARGUMENT over gRPC: both tables already give `invalid-input`.
  [ErrorReason.TARGET_NOT_ALLOWED]: 'from-transport',
  // SMA-919. The credential vault: 409, 409, 400, 409 and 503 over REST. The transport status
  // table already presents each of them.
  [ErrorReason.CREDENTIAL_CONFLICT]: 'from-transport',
  [ErrorReason.CREDENTIAL_LIMIT_REACHED]: 'from-transport',
  [ErrorReason.INVALID_CREDENTIAL_FIELD]: 'from-transport',
  [ErrorReason.CREDENTIAL_CHANGED]: 'from-transport',
  [ErrorReason.VAULT_UNAVAILABLE]: 'from-transport',
  // The approval reply endpoint of the agent host. A 404, a 403 and a 409 are in the transport
  // status table already. A 410 has no row there, so the pin gives `conflict` on both transports.
  [ErrorReason.APPROVAL_NOT_FOUND]: 'from-transport',
  [ErrorReason.APPROVAL_FORBIDDEN]: 'from-transport',
  [ErrorReason.APPROVAL_EXPIRED]: 'conflict',
  [ErrorReason.APPROVAL_CLOSED]: 'from-transport',
  // SMA-774. The IAM tool catalog and tool policy set calls. The transport status table already
  // presents each of their statuses (invalid input, conflict, not found, unavailable).
  [ErrorReason.TOOL_POLICY_INVALID]: 'from-transport',
  [ErrorReason.TOOL_POLICY_SHAPE_UNSUPPORTED]: 'from-transport',
  [ErrorReason.TOOL_POLICY_LOWERING_FAILED]: 'from-transport',
  [ErrorReason.TOOL_POLICY_FLOOR_PERMIT]: 'from-transport',
  [ErrorReason.TOOL_POLICY_ID_INVALID]: 'from-transport',
  [ErrorReason.TOOL_POLICY_WINDOW_TOO_LONG]: 'from-transport',
  [ErrorReason.TOOL_CATALOG_BREAKS_POLICY]: 'from-transport',
  [ErrorReason.TOOL_CATALOG_INVALID]: 'from-transport',
  [ErrorReason.TOOL_CATALOG_CONFLICT]: 'from-transport',
  [ErrorReason.TOOL_POLICY_VERSION_CONFLICT]: 'from-transport',
  [ErrorReason.TOOL_POLICY_RECOMPILE_PENDING]: 'from-transport',
  [ErrorReason.TOOL_POLICY_COMPILER_UNAVAILABLE]: 'from-transport',
  [ErrorReason.TOOL_POLICY_COMPILER_BUSY]: 'from-transport',
  [ErrorReason.TOOL_POLICY_VERSION_NOT_FOUND]: 'from-transport',
  [ErrorReason.TOOL_POLICY_MODE_TRANSITION_INVALID]: 'from-transport',
  [ErrorReason.TOOL_POLICY_HISTORY_UNSUPPORTED]: 'from-transport',
  [ErrorReason.TOOL_POLICY_HELD_NOT_ACCEPTABLE]: 'from-transport',
  [ErrorReason.INVALID_WEBHOOK_OPT_IN]: 'from-transport',
  [ErrorReason.INVALID_AUDIT_DETAIL]: 'from-transport',
  [ErrorReason.MCP_SERVER_LABEL_INVALID]: 'from-transport',
  [ErrorReason.MCP_SERVER_URL_INVALID]: 'from-transport',
  [ErrorReason.MCP_SERVER_LIMIT_EXCEEDED]: 'from-transport',
  [ErrorReason.MCP_SERVER_DUPLICATE_LABEL]: 'from-transport',
  [ErrorReason.LAST_ADMIN]: 'from-transport',
  // SMA-1120. A policy change that locks out its caller. A 409, so the transport table's answer applies.
  [ErrorReason.POLICY_SELF_LOCKOUT]: 'from-transport',
  // SMA-917. The tool grant rejections. The transport status table already presents each status.
  [ErrorReason.TOOL_GRANT_UNKNOWN_TOOL]: 'from-transport',
  [ErrorReason.TOOL_GRANT_EXCEEDS_PARENT]: 'from-transport',
  [ErrorReason.TOOL_GRANT_SUBJECT_INVALID]: 'from-transport',
  [ErrorReason.TOOL_GRANT_SUBJECT_ARCHIVED]: 'from-transport',
  [ErrorReason.TOOL_GRANT_SET_TOO_LARGE]: 'from-transport',
  // SMA-930. A 409, a 409 and a 409 as a failed precondition: the transport table's answer applies.
  [ErrorReason.USER_ALREADY_EXISTS]: 'from-transport',
  [ErrorReason.INVITATION_ALREADY_EXISTS]: 'from-transport',
  [ErrorReason.INVITATIONS_UNAVAILABLE]: 'from-transport',
  // SMA-974. The invite link rejections: a 404, a 410, four 403 and a 409. The transport table's
  // answer applies to each, except the 410. A 410 has no row there, so an expired invite would show
  // `generic` over REST and `conflict` over gRPC. The pin gives `conflict` on both transports.
  [ErrorReason.INVITATION_INVALID]: 'from-transport',
  [ErrorReason.INVITATION_EXPIRED]: 'conflict',
  [ErrorReason.INVITATION_EMAIL_MISMATCH]: 'from-transport',
  [ErrorReason.INVITATION_EMAIL_NOT_VERIFIED]: 'from-transport',
  [ErrorReason.INVITATION_NODE_ARCHIVED]: 'from-transport',
  [ErrorReason.INVITATION_INVITER_NOT_PERMITTED]: 'from-transport',
  [ErrorReason.INVITATION_ORG_MEMBERSHIP_REQUIRED]: 'from-transport',
  // SMA-986. The IAM model registry reasons (400, 404, 409). The transport answer applies.
  [ErrorReason.MODEL_NAME_INVALID]: 'from-transport',
  [ErrorReason.MODEL_LIMIT_EXCEEDED]: 'from-transport',
  [ErrorReason.MODEL_CREDENTIAL_LIMIT_EXCEEDED]: 'from-transport',
  [ErrorReason.MODEL_DUPLICATE_NAME]: 'from-transport',
  [ErrorReason.MODEL_CREDENTIAL_IN_USE]: 'from-transport',
  [ErrorReason.MODEL_CREDENTIAL_NOT_FOUND]: 'from-transport',
  [ErrorReason.MODEL_BASE_URL_INVALID]: 'from-transport',
  [ErrorReason.MODEL_CREDENTIAL_SOURCE_UNSUPPORTED]: 'from-transport',
  [ErrorReason.MODEL_SECRET_TOO_LARGE]: 'from-transport',
  [ErrorReason.MODEL_GRANT_INVALID]: 'from-transport',
  [ErrorReason.MODEL_GRANT_LIMIT_EXCEEDED]: 'from-transport',
  [ErrorReason.MODEL_CREDENTIAL_SCOPE_MISMATCH]: 'from-transport',
  [ErrorReason.MODEL_FIELD_INVALID]: 'from-transport',
  [ErrorReason.MODEL_CREDENTIAL_CHANGED]: 'from-transport',
  [ErrorReason.AGENT_GRANTS_DISABLED]: 'from-transport',
  // SMA-1179. The usage export refusals of IAM (400, 409 and 404). The transport answer applies.
  [ErrorReason.USAGE_EXPORT_ENDPOINT_INVALID]: 'from-transport',
  [ErrorReason.USAGE_EXPORT_FIELD_INVALID]: 'from-transport',
  [ErrorReason.USAGE_EXPORT_SECRET_REQUIRED]: 'from-transport',
  [ErrorReason.USAGE_EXPORT_TARGET_CHANGED]: 'from-transport',
  [ErrorReason.USAGE_EXPORT_TARGET_NOT_FOUND]: 'from-transport',
  // SMA-925. A Bash agent needs a sandbox that the host does not offer. A 409, so the transport
  // table's answer applies.
  [ErrorReason.SANDBOX_NOT_CONFIGURED]: 'from-transport',
  [ErrorReason.EVENT_NOT_DEAD]: 'from-transport',
  [ErrorReason.REPLAY_ENDS_APPROVAL]: 'from-transport',
  // SMA-799. A 409, a 400 and a 409 as a failed precondition: the transport table's answer applies.
  [ErrorReason.MEMORY_CONFLICT]: 'from-transport',
  [ErrorReason.INVALID_MEMORY_FILE]: 'from-transport',
  [ErrorReason.MEMORY_LIMIT_REACHED]: 'from-transport',
  // A 409 as a failed precondition: the transport table's answer applies.
  [ErrorReason.TIMER_NOT_ACTIVE]: 'from-transport',
  // SMA-986. The shared model reasons of the gateway and the agent host (503, 400).
  [ErrorReason.MODEL_REGISTRY_UNAVAILABLE]: 'from-transport',
  [ErrorReason.MODEL_PROVIDER_UNSUPPORTED]: 'from-transport',
  // The shared reason for a model that does not support the OpenAI API of the call (400).
  [ErrorReason.MODEL_API_UNSUPPORTED]: 'from-transport',
  // SMA-1039. A 409 as a failed precondition: the transport table's answer applies.
  [ErrorReason.EXTERNAL_AGENT_LIMIT_REACHED]: 'from-transport',
  // SMA-752. The tool-policy reasons appear in decision reports and notices, never as an HTTP
  // error (D11), so the transport table's answer applies if one ever reaches a console.
  [ErrorReason.TOOL_CALL_DENIED]: 'from-transport',
  [ErrorReason.TOOL_RESULT_BLOCKED]: 'from-transport',
  [ErrorReason.TOOL_POLICY_UNAVAILABLE]: 'from-transport',
  // SMA-776. The only tool-decision reason that is an HTTP error: the gateway refuses a request
  // with a blocked computer_call_output. A 400, so the transport table's answer applies.
  [ErrorReason.TOOL_RESULT_UNREPLACEABLE]: 'from-transport',
  [ErrorReason.DECISION_RANGE_INVALID]: 'from-transport',
  [ErrorReason.DECISION_EXPORT_DPOP_UNSUPPORTED]: 'from-transport',
  [ErrorReason.DECISION_EXPORT_KEY_SCOPE]: 'from-transport',
  [ErrorReason.DECISION_EXPORT_TOO_LARGE]: 'from-transport',
  [ErrorReason.DECISION_EXPORT_UNAVAILABLE]: 'from-transport',
  // SMA-756. The MCP proxy reasons. Each status (404, 503, 502, 400) already has a row in the
  // transport status table, so the transport answer applies. The 502 reasons name an upstream
  // MCP server, but the transport 502 copy fits, so no override.
  [ErrorReason.MCP_SERVER_NOT_FOUND]: 'from-transport',
  [ErrorReason.MCP_REGISTRY_UNAVAILABLE]: 'from-transport',
  [ErrorReason.MCP_UPSTREAM_UNAVAILABLE]: 'from-transport',
  [ErrorReason.MCP_UPSTREAM_UNAUTHORIZED]: 'from-transport',
  [ErrorReason.MCP_PROTOCOL_UNSUPPORTED]: 'from-transport',
  // SMA-934. The reason arrives inside a JSON-RPC error of an MCP client, not in an HTTP
  // envelope. No console copy of its own.
  [ErrorReason.MCP_CAPABILITY_REMOVED]: 'from-transport',
  // SMA-986. The gateway model route reasons (403, 404, 400, 503). Each status has a row in the
  // transport status table, so the transport answer applies.
  [ErrorReason.MODEL_SCOPE_INVALID]: 'from-transport',
  [ErrorReason.MODEL_NOT_CONFIGURED]: 'from-transport',
  [ErrorReason.MODEL_PROTOCOL_MISMATCH]: 'from-transport',
  [ErrorReason.MODEL_CREDENTIAL_DISABLED]: 'from-transport',
  [ErrorReason.MODEL_CREDENTIAL_UNAVAILABLE]: 'from-transport',
  [ErrorReason.MODEL_CREDENTIAL_TEST_NOT_FOUND]: 'from-transport',
  [ErrorReason.MODEL_CREDENTIAL_TEST_CALLER_UNSUPPORTED]: 'from-transport',
  // SMA-1040. The reasons of the agent route (404, 503, 400, 502). Each status has a row in the
  // transport status table. The last two occur only as the code of a `RUN_ERROR` event.
  [ErrorReason.AGENT_NOT_FOUND]: 'from-transport',
  [ErrorReason.AGENT_REGISTRY_UNAVAILABLE]: 'from-transport',
  [ErrorReason.AGENT_INPUT_REFUSED]: 'from-transport',
  [ErrorReason.AGENT_CREDENTIAL_REFUSED]: 'from-transport',
  [ErrorReason.AGENT_UNAVAILABLE]: 'from-transport',
  [ErrorReason.AGENT_STREAM_LIMIT]: 'from-transport',
  [ErrorReason.AGENT_EVENT_REFUSED]: 'from-transport',
  [ErrorReason.AGENT_ROUTE_CHANGED]: 'from-transport',
  // Agents: the credential of an external agent (SMA-1045).
  [ErrorReason.AGENT_CREDENTIAL_DECISION_REQUIRED]: 'from-transport',
  [ErrorReason.AGENT_CREDENTIAL_NOT_CONFIGURED]: 'from-transport',
  [ErrorReason.AGENT_CREDENTIAL_SEALING_FAILED]: 'from-transport',
  [ErrorReason.AGENT_CREDENTIAL_CHANGED]: 'from-transport',
  [ErrorReason.AGENT_CREDENTIAL_UNAVAILABLE]: 'from-transport',
  // SMA-1157. The reasons of the usage reads. Each gRPC status has a row in the transport status
  // table, so the transport answer applies.
  [ErrorReason.USAGE_REQUEST_INVALID]: 'from-transport',
  [ErrorReason.USAGE_RECORD_NOT_FOUND]: 'from-transport',
  [ErrorReason.USAGE_DPOP_UNSUPPORTED]: 'from-transport',
};

/**
 * The presentation this reason overrides the transport status with, or `null` to defer.
 *
 * Returns `null` for an unmapped reason and for the zero sentinel, so a caller can always fall
 * back to the transport table without a special case.
 */
export function presentationOverride(reason: ErrorReason | null): Presentation | null {
  if (reason === null || reason === ErrorReason.UNSPECIFIED) return null;
  const entry = PRESENTATION[reason] as PresentationEntry | undefined;
  if (entry === undefined || entry === 'from-transport') return null;
  return entry;
}
