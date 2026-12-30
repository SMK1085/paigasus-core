// SPDX-License-Identifier: Apache-2.0
//
// The memory files of one inbox: a list with the path and the size of each file. The table
// (memory-files-table.tsx) sorts by path or by size, and filters by path. It takes a view
// (lib/operator-view.ts), never a proto message. The list never holds a content or a version, so an admin
// of a person's inbox can read it, and the page says that only the owner can read or change a file.
'use client';

import type { ReactElement } from 'react';
import { DataTable } from '@paigasus/ui/data-table';
import type { MemoryListView } from '../../lib/operator-view';
import { MEMORY_COPY } from './memory-copy';
import { bytesText, memoryFilesTable } from './memory-files-table';
import { editorLimit } from './memory-model';

export const MEMORY_EMPTY = 'This agent has no memory files.';
export const MEMORY_OWNER_ONLY = 'Only the owner can read or change a file.';
export const MEMORY_RUN_ACTIVE = 'A run of this inbox is active now. It can change a file.';

export type MemoryFilesOpen = {
  /** Called with the path of the file. The path goes to a Server Action argument only. */
  readonly onOpen: (path: string) => void;
  /** False before hydration, and while a write runs. */
  readonly enabled: boolean;
  /** The path of the open file, or null. */
  readonly current: string | null;
};

/**
 * `open` is for the editor. A file then has a BUTTON, never a link: a path in an href would reach the
 * history, the address bar and the referrer. Without `open`, the list is plain text.
 */
export function MemoryFiles({ list, open }: { readonly list: MemoryListView; readonly open?: MemoryFilesOpen }): ReactElement {
  return (
    <div id="memory-list" tabIndex={-1} className="flex flex-col gap-4 outline-none" data-testid="memory-section">
      {list.canEdit ? null : (
        <p className="text-sm" data-testid="memory-owner-only">
          {MEMORY_OWNER_ONLY}
        </p>
      )}
      {list.runActive ? (
        <p className="text-sm" data-testid="memory-run-active">
          {MEMORY_RUN_ACTIVE}
        </p>
      ) : null}
      <p className="text-sm" data-testid="memory-limit">
        A file has at most {bytesText(editorLimit(list.maxFileBytes))}.
      </p>
      <DataTable
        table={memoryFilesTable}
        rows={list.files}
        context={open}
        label="Memory files of the inbox"
        mode={{ kind: 'complete', truncated: false, filterLabel: MEMORY_COPY.filterFiles }}
        empty={{ title: MEMORY_EMPTY }}
        data-testid="memory-files"
      />
    </div>
  );
}
