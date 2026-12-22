// SPDX-License-Identifier: Apache-2.0
//
// The rule for a write whose answer was lost. The consoles share it.
import 'server-only';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors';

/**
 * Nobody knows if the write happened. That is so when the answer was lost: the error has no reason of the
 * service, and it is no refusal that the console can read (a timeout, a transport error). It is also so
 * for `store-unavailable` and `internal` from a write: both can follow a COMMIT whose answer was lost
 * (in the agent host: approval_store.rs, operator_store.rs). `iam-unavailable`, `service-migrating`
 * and `model-registry-unavailable` come before any write, so they stay `unavailable`. `Unimplemented` is no unknown result: the service
 * said that it does not serve the call, so nothing happened.
 */
export function resultUnknown(error: PaigasusError): boolean {
  if (error.reason === ErrorReason.STORE_UNAVAILABLE || error.reason === ErrorReason.INTERNAL) return true;
  if (error.reason !== null) return false;
  if (error.presentation === 'relogin' || error.presentation === 'forbidden') return false;
  return !(error.transport.kind === 'grpc' && error.transport.codeName === 'Unimplemented');
}
