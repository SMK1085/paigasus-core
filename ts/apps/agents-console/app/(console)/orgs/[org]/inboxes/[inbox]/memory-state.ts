// SPDX-License-Identifier: Apache-2.0
//
// The results of the memory actions of the inbox (SMA-799 PR 3, Task 7). This file holds types only, and
// no 'use client' or 'server-only' marker, so a server module and a client component can both import it.
// The view types come in with `import type`, so the client bundle gets no server module. A result is
// fixed data. It never holds a message of the agent host, a path or a content that the host sent back
// in an error.
import type { MemoryFileView, MemoryListView } from '../../../../../../lib/operator-view';

/** What a write expects: no file at the path, or the version that the editor loaded. */
export type MemoryExpected = { readonly kind: 'absent' } | { readonly kind: 'version'; readonly version: string };

export type MemoryWrite = { readonly inboxPrn: string; readonly path: string; readonly content: string; readonly expected: MemoryExpected };

/** The rules of `invalid-memory-file`. Any other value of the host becomes `null`. */
export type MemoryRule = 'path-invalid' | 'path-is-directory' | 'path-under-file' | 'content-nul';

/** The limits of `memory-limit-reached`. Any other value of the host becomes `null`. */
export type MemoryLimitName = 'file-bytes' | 'store-bytes' | 'store-files';

/**
 * `unknown-result` is for a write only: the answer was lost, or the host said `store-unavailable` or
 * `internal`, which can follow a COMMIT. A read gives `unavailable`.
 */
export type MemoryFailure =
  | { readonly kind: 'conflict' }
  | { readonly kind: 'not-found' }
  | { readonly kind: 'archived' }
  | { readonly kind: 'invalid'; readonly rule: MemoryRule | null }
  | { readonly kind: 'limit'; readonly limit: MemoryLimitName | null }
  | { readonly kind: 'forbidden' }
  | { readonly kind: 'relogin' }
  | { readonly kind: 'unavailable' | 'unknown-result'; readonly correlationId: string | null };

export type MemoryListResult = { readonly kind: 'ok'; readonly list: MemoryListView } | MemoryFailure;
export type MemoryFileResult = { readonly kind: 'ok'; readonly file: MemoryFileView } | MemoryFailure;
/**
 * `file` is null when the write succeeded and the read after it failed. Else `file` is what the read after
 * the write returned. It can hold the text and the version of ANOTHER writer, who wrote after this put.
 * The text and the version belong together: use both, or none.
 */
export type MemoryPutResult = { readonly kind: 'saved'; readonly file: MemoryFileView | null } | MemoryFailure;
export type MemoryDeleteResult = { readonly kind: 'deleted' } | MemoryFailure;
