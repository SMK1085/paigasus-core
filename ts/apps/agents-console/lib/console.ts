// SPDX-License-Identifier: Apache-2.0
//
// The ONE call of this app to createConsoleRuntime, at module scope. One call per module graph is a
// correctness rule: each accessor is a React cache() wrapper, and a second call makes a second
// memoization identity, so each IAM read runs twice. Outside a server render cache() is a
// pass-through, so no unit or integration test can see a second call.
//
// It exports only the accessors that this app uses. Add another accessor here when a page needs it.
//
// currentPrincipal() redirects when there is no session. A Server Action calls it only after a session
// read, and it turns that redirect into a result (bind-commands.ts).
import 'server-only';
import { createConsoleRuntime, logger } from '@paigasus/console-core';
import { authRuntime } from './auth';
import { getRuntimeConfig } from './config';

// `authRuntime: () => authRuntime()` is a fresh arrow, not the imported binding. This module and
// ./auth import from each other, and both entry orders occur in production (see ./auth). The arrow
// reads the binding at CALL time, so it is safe in both orders.
export const { currentSession, optionalSession, iamClientsForToken, iamClientsForAction, currentPrincipal, myScopes, discovery, mayI } = createConsoleRuntime({
  config: () => getRuntimeConfig(),
  authRuntime: () => authRuntime(),
  logger,
});
