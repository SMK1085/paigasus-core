// SPDX-License-Identifier: Apache-2.0
//
// The auth composition root. getAuthRuntime() of @paigasus/auth is a PROCESS singleton that returns a
// Promise. Its first call fixes the resolver and the logger for the life of the process. Nothing here
// runs at module scope.
import 'server-only';
import { getAuthRuntime, type AuthRuntime } from '@paigasus/auth/server';
import { createPrincipalResolver, logger, requestCorrelationId } from '@paigasus/console-core';
import { getRuntimeConfig } from './config';
import { iamClientsForToken } from './console';

/**
 * The runtime is a process singleton, but `clientsForToken` runs PER REQUEST, in the route handler of
 * the login callback. So it reads the correlation id there, and the WhoAmI call of a login carries the
 * same id as every later call of that request. proxy.ts sets the header on `/auth/callback` too.
 * Outside a request scope `requestCorrelationId()` answers null and never throws.
 */
// This module and ./console import from each other. Next gives a route handler and a page SEPARATE
// module graphs (ts/CLAUDE.md, SMA-511), so both entry orders occur in production. The cycle is safe
// because ./console passes `authRuntime: () => authRuntime()`, which reads the binding at CALL time.
export function authRuntime(): Promise<AuthRuntime> {
  return getAuthRuntime(getRuntimeConfig(), {
    logger,
    resolver: createPrincipalResolver({ clientsForToken: async (token) => iamClientsForToken(token, await requestCorrelationId()), logger }),
  });
}
