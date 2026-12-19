// SPDX-License-Identifier: Apache-2.0
//
// The words that a user sees for an error. CLIENT-SAFE: it has no `server-only`, and its only import
// is the guard-free ./errors/types entry of @paigasus/sdk, so an error boundary can use it.
//
// An error of this zone comes from IAM or from the agent host. So the words name neither service.
// No text here repeats the message of a service.
//
// The table is total over Presentation, so a new presentation fails the type check.
import type { Presentation } from '@paigasus/sdk/errors/types';

export const PRESENTATION_COPY: Record<Presentation, { title: string; body: string }> = {
  relogin: { title: 'Your session has ended', body: 'Sign in again to continue.' },
  forbidden: { title: 'You do not have access', body: 'Your account does not have permission for this.' },
  'not-found': { title: 'Not found', body: 'This item does not exist, or it was removed.' },
  degraded: { title: 'The service is not available', body: 'It did not answer in time. Try again in a moment.' },
  'rate-limited': { title: 'Too many requests', body: 'Wait a moment, then try again.' },
  'quota-exhausted': { title: 'Usage limit reached', body: 'Your organization used its budget for this period. Ask an administrator, or wait until the budget resets.' },
  'invalid-input': { title: 'The request was not valid', body: 'Check the address of this page and try again.' },
  conflict: { title: 'The request conflicts with the current state', body: 'Reload the page and try again.' },
  disabled: { title: 'This feature is not enabled', body: 'An operator can enable it in the configuration of the service.' },
  generic: { title: 'Something went wrong', body: 'The request failed. Try again. If it fails again, give the reference below to support.' },
};
