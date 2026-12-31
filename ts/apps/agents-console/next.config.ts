// SPDX-License-Identifier: Apache-2.0
import { fileURLToPath } from 'node:url';
import { createNextConfig } from '@paigasus/next-config';

// The agents zone. `zone` and `basePath` describe the IMAGE, not the deployment: Next 16 has no
// runtime basePath, so the prefix is compiled in. The server reads every value that differs between
// deployments at request time.
//
// @paigasus/next-config/runtime compares these two values with PAIGASUS_ZONE and PAIGASUS_ZONES at
// the first request, and fails closed if they disagree.
export default createNextConfig({
  zone: 'agents',
  basePath: '/agents',
  // ts/, the pnpm workspace root. The value decides where the standalone entry point lands. So it is
  // stated here, and a moved lockfile cannot change it.
  outputFileTracingRoot: fileURLToPath(new URL('../..', import.meta.url)),
  // forbidden() and (console)/forbidden.tsx give the 403 view a real HTTP 403. The flag is
  // EXPERIMENTAL in Next 16. Without it forbidden() throws, and the page answers 500.
  //
  // logging.serverFunctions is true by default in Next 16.5. Then `next dev` prints the arguments of each
  // Server Action to stdout. The memory actions have a path and a file content as arguments. The actions that
  // register an external agent, change it and set its credential have the clear credential as an argument
  // (SMA-1045). So it would print them. It is off here.
  extend: { experimental: { authInterrupts: true }, logging: { serverFunctions: false } },
});
