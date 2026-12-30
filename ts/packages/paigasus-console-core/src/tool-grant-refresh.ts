// SPDX-License-Identifier: Apache-2.0
//
// The refresh rule of the Tools panel (SMA-917, SMA-1111), for all consoles. The panel depends on a page refresh after every
// IAM answer, also after a rejection and after a version conflict: the refreshed page shows the
// current data, so the panel needs no reload step.
//
// Refresh after a success and after every IAM answer except `relogin`. This function gets only the
// result of an IAM call (`putToolGrant` or `deleteToolGrant`). The action returns its own refusals,
// the form check (`invalidFormInput`) and the missing session, before it calls this function. So
// these refusals never refresh the page: they make no IAM call, and the page has nothing new.
//
// An app calls it from actions.ts. A 'use server' file may export only async functions, so the
// function is not there.
import type { ActionResult } from './form';

export function refreshesAfterToolGrant(result: ActionResult): boolean {
  return result.ok || result.error.presentation !== 'relogin';
}
