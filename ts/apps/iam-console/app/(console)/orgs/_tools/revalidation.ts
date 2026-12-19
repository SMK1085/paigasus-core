// SPDX-License-Identifier: Apache-2.0
//
// The refresh rule of the Tools panel (SMA-917). The panel depends on a page refresh after every
// IAM answer, also after a rejection and after a version conflict: the refreshed page shows the
// current data, so the panel needs no reload step.
//
// Refresh after a success and after every IAM answer except `relogin`. Do not refresh after the
// form check of the action itself: that check makes no IAM call, so the page has nothing new. A
// form check failure has presentation `invalid-input` and a null `rawReason`. An IAM rejection also
// has presentation `invalid-input`, but its `rawReason` is set, so it refreshes.
//
// A plain module, not part of actions.ts: a 'use server' file may export only async functions.
import type { ActionResult } from '@paigasus/console-core';

export function refreshesAfterToolGrant(result: ActionResult): boolean {
  if (result.ok) return true;
  const { presentation, rawReason } = result.error;
  return presentation !== 'relogin' && !(presentation === 'invalid-input' && rawReason === null);
}
