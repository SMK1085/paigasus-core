// SPDX-License-Identifier: Apache-2.0
//
// The memory files of one inbox: a list with the path and the size of each file, with a sort by path and a
// filter. A client component for that state only. It takes a view (lib/operator-view.ts), never a proto message. The list never holds a content or a
// version, so an admin of a person's inbox can read it, and the page says that only the owner can read
// or change a file. A path is agent text: plain text in a <bdi>. No path goes into a link or a URL.
'use client';

import type { ReactElement } from 'react';
import { EmptyState, SortableTableHead, Table, TableBody, TableCell, TableFilter, TableHead, TableHeader, TableRow, useTableView } from '@paigasus/ui';
import type { MemoryListView } from '../../lib/operator-view';
import { MEMORY_COPY } from './memory-copy';
import { editorLimit } from './memory-model';
import { Untrusted } from './untrusted';

export const MEMORY_EMPTY = 'This agent has no memory files.';
export const MEMORY_OWNER_ONLY = 'Only the owner can read or change a file.';
export const MEMORY_RUN_ACTIVE = 'A run of this inbox is active now. It can change a file.';

export function bytesText(count: number): string {
  return `${String(count)} ${count === 1 ? 'byte' : 'bytes'}`;
}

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
  // One answer of the host holds all files, so the browser can sort and filter them.
  const table = useTableView(list.files, { columns: { path: (file) => file.path }, filterText: (file) => file.path });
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
      {list.files.length === 0 ? (
        <EmptyState title={MEMORY_EMPTY} headingLevel={3} />
      ) : (
        <>
          <TableFilter label={MEMORY_COPY.filterFiles} value={table.filter} onValueChange={table.setFilter} shown={table.rows.length} total={list.files.length} />
          {table.rows.length === 0 ? (
            <EmptyState title={MEMORY_COPY.noMatch} headingLevel={3} />
          ) : (
            <Table data-testid="memory-files">
              <caption className="sr-only">Memory files of the inbox</caption>
              <TableHeader>
                <TableRow>
                  <SortableTableHead label="Path" {...table.sortProps('path')} />
                  <TableHead>Size</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {table.rows.map((file) => (
                  <TableRow key={file.path} data-testid="memory-file">
                    <TableCell className="break-all">
                      {open === undefined ? (
                        <Untrusted>{file.path}</Untrusted>
                      ) : (
                        <button
                          type="button"
                          className="rounded text-left underline"
                          disabled={!open.enabled}
                          aria-current={open.current === file.path ? 'true' : undefined}
                          data-testid="memory-open"
                          onClick={() => {
                            open.onOpen(file.path);
                          }}
                        >
                          <Untrusted>{file.path}</Untrusted>
                        </button>
                      )}
                    </TableCell>
                    <TableCell>{bytesText(file.sizeBytes)}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </>
      )}
    </div>
  );
}
