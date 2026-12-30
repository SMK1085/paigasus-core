// SPDX-License-Identifier: Apache-2.0
//
// The limit line of the memory list (SMA-799 PR 3). The list shows the limit that the editor applies:
// the smaller value of the host limit and the editor limit.
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import type { MemoryListView } from '../../lib/operator-view';
import { MemoryFiles } from '../../app/_components/memory-files';
import { EDITOR_MAX_BYTES } from '../../app/_components/memory-model';

const list = (maxFileBytes: number): MemoryListView => ({ files: [], canEdit: true, runActive: false, maxFileBytes });

describe('the limit line of the memory list', () => {
  it('shows the host limit when it is below the editor limit', () => {
    const html = renderToStaticMarkup(<MemoryFiles list={list(65_536)} />);
    expect(html).toContain('A file has at most 65536 bytes.');
  });

  it('shows the editor limit when the host limit is above it', () => {
    const html = renderToStaticMarkup(<MemoryFiles list={list(262_144)} />);
    expect(html).toContain(`A file has at most ${String(EDITOR_MAX_BYTES)} bytes.`);
    expect(html).not.toContain('262144');
  });

  it('shows the limit when the two values are equal', () => {
    expect(renderToStaticMarkup(<MemoryFiles list={list(EDITOR_MAX_BYTES)} />)).toContain('A file has at most 131072 bytes.');
  });
});

describe('the sort and the filter of the memory list', () => {
  const files = (count: number): MemoryListView => ({ ...list(1024), files: Array.from({ length: count }, (_, index) => ({ path: `/f${String(index)}.md`, sizeBytes: 1 })) });

  it('has a sort button on the path column only', () => {
    const html = renderToStaticMarkup(<MemoryFiles list={files(2)} />);
    expect(html).toMatch(/<th[^>]*><button[^>]*>Path<\/button><\/th>/);
    expect(html).toMatch(/<th[^>]*>Size<\/th>/);
  });

  it('shows the filter only for a list with more than 10 files', () => {
    expect(renderToStaticMarkup(<MemoryFiles list={files(10)} />)).not.toContain('Filter files');
    const html = renderToStaticMarkup(<MemoryFiles list={files(11)} />);
    expect(html).toContain('Filter files');
    expect(html).toContain('type="search"');
  });
});
