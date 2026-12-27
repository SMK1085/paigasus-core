// SPDX-License-Identifier: Apache-2.0
//
// The request-scoped IAM clients, with NO session lookup (spec § 4.3). `runtime.ts`'s
// `createConsoleRuntime()` adds the session and the app's IAM gRPC address through its
// `iamClientsForToken` field; the login callback (the app's `lib/auth.ts`) reads that same field,
// where no session exists yet.
//
// No client and no token lives past the request (ts/packages/paigasus-sdk/src/iam.ts:23-28). The
// SDK's transport outlives the request, but it is cached per module COPY, not per process
// (@paigasus/sdk/src/transport.ts:215): Next gives a route handler and a page separate module
// graphs, so each graph opens its own HTTP/2 session pool to IAM, and disposeTransports() reaches
// only the copy that calls it (SMA-662).
import 'server-only';
import type { DescService } from '@bufbuild/protobuf';
import type { CallOptions, Client } from '@connectrpc/connect';
import {
  AuditService,
  AuthnService,
  AuthorizationService,
  createIamClient,
  InvitationService,
  ModelService,
  OutboxService,
  ServiceAccountService,
  TenancyService,
  ToolPolicyService,
  UserService,
} from '@paigasus/sdk/iam';
import { CORRELATION_HEADER } from './correlation-header';

export type IamClients = {
  tenancy: Client<typeof TenancyService>;
  authn: Client<typeof AuthnService>;
  authz: Client<typeof AuthorizationService>;
  audit: Client<typeof AuditService>;
  /** Service accounts and their API keys (SMA-636): the gateway zone's settings. */
  serviceAccounts: Client<typeof ServiceAccountService>;
  /** The Root-only dead-letter queue (SMA-629): the IAM zone's /iam/dead-letters page. */
  outbox: Client<typeof OutboxService>;
  /** The Root-only user directory (SMA-928): the IAM zone's /iam/users page. */
  users: Client<typeof UserService>;
  /** Invites by email (SMA-930): the Invited section of the Members page. */
  invitations: Client<typeof InvitationService>;
  /** Tool grants for teams, projects and API keys (SMA-917): the Tools tab and the key Tools panel. */
  toolPolicies: Client<typeof ToolPolicyService>;
  /** Vendor keys, models and model grants (SMA-1019): the gateway zone's Models page. */
  models: Client<typeof ModelService>;
};

/**
 * Adds `paigasus-correlation-id` to every call a client makes. A Proxy over the SDK's own Proxy:
 * it touches only `headers`, never `contextValues`, which the SDK refuses from a caller. A header
 * the caller set itself wins.
 */
function withCorrelation<S extends DescService>(client: Client<S>, correlationId: string | null): Client<S> {
  if (correlationId === null) return client;
  return new Proxy(client, {
    get(target, property, receiver) {
      const value: unknown = Reflect.get(target, property, receiver);
      if (typeof value !== 'function') return value;
      return (request: unknown, options?: CallOptions) => {
        const headers = new Headers(options?.headers);
        if (!headers.has(CORRELATION_HEADER)) headers.set(CORRELATION_HEADER, correlationId);
        return (value as (r: unknown, o: CallOptions) => unknown)(request, { ...options, headers });
      };
    },
  });
}

/**
 * The ten clients for one bearer token, over one base URL. `caCertPem` is the CA to trust for an
 * `https:` base URL, in place of the default roots. Pure: tests call it with a fake IAM.
 */
export function createIamClients(opts: { baseUrl: string; token: string; correlationId?: string | null; caCertPem?: string }): IamClients {
  const transport = opts.caCertPem === undefined ? { baseUrl: opts.baseUrl } : { baseUrl: opts.baseUrl, caCertPem: opts.caCertPem };
  const auth = { bearer: opts.token };
  const id = opts.correlationId ?? null;
  return {
    tenancy: withCorrelation(createIamClient(TenancyService, transport, auth), id),
    authn: withCorrelation(createIamClient(AuthnService, transport, auth), id),
    authz: withCorrelation(createIamClient(AuthorizationService, transport, auth), id),
    audit: withCorrelation(createIamClient(AuditService, transport, auth), id),
    serviceAccounts: withCorrelation(createIamClient(ServiceAccountService, transport, auth), id),
    outbox: withCorrelation(createIamClient(OutboxService, transport, auth), id),
    users: withCorrelation(createIamClient(UserService, transport, auth), id),
    invitations: withCorrelation(createIamClient(InvitationService, transport, auth), id),
    toolPolicies: withCorrelation(createIamClient(ToolPolicyService, transport, auth), id),
    models: withCorrelation(createIamClient(ModelService, transport, auth), id),
  };
}
