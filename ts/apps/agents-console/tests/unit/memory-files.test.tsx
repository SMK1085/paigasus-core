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

  it('has a sort button on the path column and on the size column', () => {
    const html = renderToStaticMarkup(<MemoryFiles list={files(2)} />);
    expect(html).toMatch(/<th[^>]*><button[^>]*>Path<\/button><\/th>/);
    expect(html).toMatch(/<th[^>]*><button[^>]*>Size<\/button><\/th>/);
  });

  it('shows the filter only for a list with more than 10 files', () => {
    expect(renderToStaticMarkup(<MemoryFiles list={files(10)} />)).not.toContain('Filter files');
    const html = renderToStaticMarkup(<MemoryFiles list={files(11)} />);
    expect(html).toContain('Filter files');
    expect(html).toContain('type="search"');
  });
});

describe('the table of the memory list', () => {
  const two: MemoryListView = {
    ...list(1024),
    files: [
      { path: '/a.md', sizeBytes: 1 },
      { path: '/b.md', sizeBytes: 9 },
    ],
  };
  const open = { onOpen: () => undefined, enabled: true, current: '/b.md' };
  const rows = (html: string): string[] => html.match(/<tr[^>]*data-testid="memory-file"[^>]*>[\s\S]*?<\/tr>/g) ?? [];

  it('has an accessible name, and no visible caption', () => {
    const html = renderToStaticMarkup(<MemoryFiles list={two} />);
    expect(html).toMatch(/<table[^>]*aria-label="Memory files of the inbox"/);
    expect(html).toMatch(/<table[^>]*data-testid="memory-files"/);
    expect(html).not.toContain('<caption');
  });

  it('shows each file as a row, in the order of the list, with a path that can break', () => {
    const [first, second] = rows(renderToStaticMarkup(<MemoryFiles list={two} />));
    expect(first).toMatch(/<td[^>]*class="[^"]*break-all[^"]*"[^>]*><bdi>\/a\.md<\/bdi><\/td><td[^>]*>1 byte<\/td>/);
    expect(second).toMatch(/<bdi>\/b\.md<\/bdi><\/td><td[^>]*>9 bytes<\/td>/);
    expect(first).not.toContain('<button');
  });

  it('gives each file a button for the editor, and marks the open file only', () => {
    const [first, second] = rows(renderToStaticMarkup(<MemoryFiles list={two} open={open} />));
    expect(first).toMatch(/<button[^>]*data-testid="memory-open"/);
    expect(first).not.toContain('aria-current');
    expect(first).not.toContain('disabled=""');
    expect(second).toMatch(/<button[^>]*aria-current="true"/);
  });

  it('disables each file button while the editor cannot open a file', () => {
    const html = renderToStaticMarkup(<MemoryFiles list={two} open={{ ...open, enabled: false }} />);
    const all = rows(html);
    // Without this count, a table with no rows passes the loop with no assertion.
    expect(all).toHaveLength(2);
    for (const row of all) expect(row).toMatch(/<button[^>]*disabled=""/);
  });

  it('shows the empty state, and no table, for a list with no files', () => {
    const html = renderToStaticMarkup(<MemoryFiles list={list(1024)} />);
    expect(html).toContain('This agent has no memory files.');
    expect(html).not.toContain('<table');
  });
});
