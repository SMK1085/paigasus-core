// SPDX-License-Identifier: Apache-2.0
//
// The calls of the memory panel (SMA-799 PR 3, Task 9). ONE wrapper makes every call safe: a call that
// throws (the network was lost, or the server failed) never reaches the panel as an exception. For a
// write the host may have stored the change before the answer got lost, so the result is
// `unknown-result`. For a read nothing changed, so the result is `unavailable`. This is the rule of the
// replay button.
import { deleteMemoryFileAction, getMemoryFileAction, listMemoryFilesAction, putMemoryFileAction } from '../(console)/orgs/[org]/inboxes/[inbox]/actions';
import type { MemoryDeleteResult, MemoryFailure, MemoryFileResult, MemoryListResult, MemoryPutResult, MemoryWrite } from '../(console)/orgs/[org]/inboxes/[inbox]/memory-state';

const LOST_WRITE: MemoryFailure = { kind: 'unknown-result', correlationId: null };
const LOST_READ: MemoryFailure = { kind: 'unavailable', correlationId: null };

/** Runs `call`. A throw gives `whenThrown`. The result is always a value. */
export async function settle<R>(call: () => Promise<R>, whenThrown: MemoryFailure): Promise<R | MemoryFailure> {
  try {
    return await call();
  } catch {
    return whenThrown;
  }
}

export const putCall = (input: MemoryWrite): Promise<MemoryPutResult> => settle(() => putMemoryFileAction(input), LOST_WRITE);
export const deleteCall = (input: { readonly inboxPrn: string; readonly path: string; readonly version: string }): Promise<MemoryDeleteResult> =>
  settle(() => deleteMemoryFileAction(input), LOST_WRITE);
export const getCall = (inboxPrn: string, path: string): Promise<MemoryFileResult> => settle(() => getMemoryFileAction(inboxPrn, path), LOST_READ);
export const listCall = (inboxPrn: string): Promise<MemoryListResult> => settle(() => listMemoryFilesAction(inboxPrn), LOST_READ);
