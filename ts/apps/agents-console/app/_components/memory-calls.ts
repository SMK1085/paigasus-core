// SPDX-License-Identifier: Apache-2.0
//
// The calls of the memory panel (SMA-799 PR 3, Task 9). ONE wrapper makes every call safe: a call that
// throws (the network was lost, or the server failed) never reaches the panel as an exception. For a
// write the host may have stored the change before the answer got lost, so the result is
// `unknown-result`. For a read nothing changed, so the result is `unavailable`. This is the rule of the
// replay button.
//
// The panel gets the Server Actions as a prop from the server page. This module only imports their
// types: a client module that imports an action puts its id into a static chunk, and each build then
// gets other chunk names (SMA-976).
import type { deleteMemoryFileAction, getMemoryFileAction, listMemoryFilesAction, putMemoryFileAction } from '../(console)/orgs/[org]/inboxes/[inbox]/actions';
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

/** The four Server Actions of the memory panel. */
export type MemoryActions = {
  readonly list: typeof listMemoryFilesAction;
  readonly get: typeof getMemoryFileAction;
  readonly put: typeof putMemoryFileAction;
  readonly delete: typeof deleteMemoryFileAction;
};

export type MemoryCalls = {
  readonly putCall: (input: MemoryWrite) => Promise<MemoryPutResult>;
  readonly deleteCall: (input: { readonly inboxPrn: string; readonly path: string; readonly version: string }) => Promise<MemoryDeleteResult>;
  readonly getCall: (inboxPrn: string, path: string) => Promise<MemoryFileResult>;
  readonly listCall: (inboxPrn: string) => Promise<MemoryListResult>;
};

/** The safe calls over the given actions. */
export function memoryCalls(actions: MemoryActions): MemoryCalls {
  return {
    putCall: (input) => settle(() => actions.put(input), LOST_WRITE),
    deleteCall: (input) => settle(() => actions.delete(input), LOST_WRITE),
    getCall: (inboxPrn, path) => settle(() => actions.get(inboxPrn, path), LOST_READ),
    listCall: (inboxPrn) => settle(() => actions.list(inboxPrn), LOST_READ),
  };
}
