// SPDX-License-Identifier: Apache-2.0
//
// Finds the request of a Server Action: a POST with the `next-action` header.
import type { Request } from '@playwright/test';

export const isServerAction = (request: Request): boolean => request.method() === 'POST' && request.headers()['next-action'] !== undefined;
