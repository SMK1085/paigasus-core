// SPDX-License-Identifier: Apache-2.0
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const APP_DIR = fileURLToPath(new URL('../../..', import.meta.url));
// createNextConfig pins outputFileTracingRoot to ts/, so the entry point is under the path of the app
// relative to ts/. The `build` task asserts the same path.
export const STANDALONE_APP_DIR = path.join(APP_DIR, '.next', 'standalone', 'apps', 'agents-console');
// The ts/ workspace root, for a file of a package under ts/packages/.
export const TS_ROOT = fileURLToPath(new URL('../../../../..', import.meta.url));
