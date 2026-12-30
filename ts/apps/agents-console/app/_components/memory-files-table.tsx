// SPDX-License-Identifier: Apache-2.0
//
// The table of the memory files (SMA-1133). `context` is the `open` value of the editor, or undefined for
// a plain list. A path is agent text: plain text in a <bdi>. No path goes into a link or a URL.
'use client';

import { defineDataTable } from '@paigasus/ui/data-table';
import type { MemoryListView } from '../../lib/operator-view';
import type { MemoryFilesOpen } from './memory-files';
import { Untrusted } from './untrusted';

export function bytesText(count: number): string {
  return `${String(count)} ${count === 1 ? 'byte' : 'bytes'}`;
}

export const memoryFilesTable = defineDataTable<MemoryListView['files'][number], MemoryFilesOpen | undefined>({
  rowId: (file) => file.path,
  rowProps: () => ({ 'data-testid': 'memory-file' }),
  columns: (col) => [
    col.accessor('path', {
      header: 'Path',
      sort: true,
      filter: true,
      cellProps: () => ({ className: 'break-all' }),
      cell: ({ row, context }) =>
        context === undefined ? (
          <Untrusted>{row.original.path}</Untrusted>
        ) : (
          <button
            type="button"
            className="rounded text-left underline"
            disabled={!context.enabled}
            aria-current={context.current === row.original.path ? 'true' : undefined}
            data-testid="memory-open"
            onClick={() => {
              context.onOpen(row.original.path);
            }}
          >
            <Untrusted>{row.original.path}</Untrusted>
          </button>
        ),
    }),
    col.accessor('sizeBytes', { header: 'Size', sort: true, cell: ({ getValue }) => bytesText(getValue()) }),
  ],
});
