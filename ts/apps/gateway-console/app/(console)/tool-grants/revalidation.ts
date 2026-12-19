// SPDX-License-Identifier: Apache-2.0
//
// The refresh rule of the Tools panel (SMA-917). The panel depends on a page refresh after every
// IAM answer, also after a rejection and after a version conflict: the refreshed page shows the
// current data, so the panel needs no reload step.
//
// Refresh after a success and after every IAM answer except `relogin`. Do not refresh after the
// console's own refusals: the form check of the action (`invalidFormInput`) and the missing session.
// They make no IAM call, so the page has nothing new. Their error has `transport.kind === 'http'`,
// and an answer that went through `callIam` never has it: `callIam` maps a ConnectError with
// transport kind `grpc`. The `rawReason` cannot tell them apart, because an IAM InvalidArgument
// without an error detail also has a null `rawReason`.
//
// A plain module, not part of actions.ts: a 'use server' file may export only async functions.
import type { ActionResult } from '@paigasus/console-core';

export function refreshesAfterToolGrant(result: ActionResult): boolean {
  if (result.ok) return true;
  return result.error.presentation !== 'relogin' && result.error.transport.kind !== 'http';
}
