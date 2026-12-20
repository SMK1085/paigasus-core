// SPDX-License-Identifier: Apache-2.0
//
// The memory files of one inbox: a list with the path and the size of each file. SERVER component. It
// takes a view (lib/operator-view.ts), never a proto message. The list never holds a content or a
// version, so an admin of a person's inbox can read it, and the page says that only the owner can read
// or change a file. A path is agent text: plain text in a <bdi>. No path goes into a link or a URL.
import type { ReactElement } from 'react';
import { EmptyState, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import type { MemoryListView } from '../../lib/operator-view';
import { Untrusted } from './untrusted';

export const MEMORY_EMPTY = 'This agent has no memory files.';
export const MEMORY_OWNER_ONLY = 'Only the owner can read or change a file.';
export const MEMORY_RUN_ACTIVE = 'A run of this inbox is active now. It can change a file.';

export function bytesText(count: number): string {
  return `${String(count)} ${count === 1 ? 'byte' : 'bytes'}`;
}

export function MemoryFiles({ list }: { readonly list: MemoryListView }): ReactElement {
  return (
    <div className="flex flex-col gap-4" data-testid="memory-section">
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
        A file has at most {bytesText(list.maxFileBytes)}.
      </p>
      {list.files.length === 0 ? (
        <EmptyState title={MEMORY_EMPTY} />
      ) : (
        <Table data-testid="memory-files">
          <caption className="sr-only">Memory files of the inbox</caption>
          <TableHeader>
            <TableRow>
              <TableHead>Path</TableHead>
              <TableHead>Size</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {list.files.map((file) => (
              <TableRow key={file.path} data-testid="memory-file">
                <TableCell className="break-all">
                  <Untrusted>{file.path}</Untrusted>
                </TableCell>
                <TableCell>{bytesText(file.sizeBytes)}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
    </div>
  );
}
