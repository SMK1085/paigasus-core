// SPDX-License-Identifier: Apache-2.0
//
// The memory panel and the memory editor (SMA-799 PR 3, Task 8), as static markup. This app has no
// jsdom, so a click, a focus and a timer have browser tests (Task 10). Here: what each state renders.
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { MemoryListView } from '../../lib/operator-view';

vi.mock('../../app/(console)/orgs/[org]/inboxes/[inbox]/actions', () => ({
  listMemoryFilesAction: vi.fn(),
  getMemoryFileAction: vi.fn(),
  putMemoryFileAction: vi.fn(),
}));

const { MemoryPanel } = await import('../../app/_components/memory-panel');
const { MemoryEditor } = await import('../../app/_components/memory-editor');
const { CLOSED_EDITOR, memoryReducer } = await import('../../app/_components/memory-model');
type EditorState = import('../../app/_components/memory-model').EditorState;

const LIST: MemoryListView = { files: [{ path: '/notes/<b>x</b>.md', sizeBytes: 5 }], canEdit: true, runActive: false, maxFileBytes: 65_536 };

const panel = (over: { archived?: boolean; list?: MemoryListView } = {}): string =>
  renderToStaticMarkup(<MemoryPanel inboxPrn="prn:pgs:agents::o:inbox/i" initial={over.list ?? LIST} archived={over.archived ?? false} returnTo="/agents/orgs/o/inboxes/i?tab=memory" />);

/** A state after an open and a read answer. */
function fileState(content: string, version = 'v1'): EditorState {
  const loading = memoryReducer(CLOSED_EDITOR, { type: 'opened', target: { kind: 'file', path: '/notes/a.md' } });
  return memoryReducer(loading, {
    type: 'answered',
    openNumber: loading.openNumber,
    answer: { kind: 'read', result: { kind: 'ok', file: { path: '/notes/a.md', content, version, runActive: false, maxFileBytes: 65_536 } } },
  });
}
const newState = (): EditorState => memoryReducer(CLOSED_EDITOR, { type: 'opened', target: { kind: 'new' } });

const editor = (state: EditorState, over: { hydrated?: boolean; canSave?: boolean; runActive?: boolean; maxFileBytes?: number } = {}): string =>
  renderToStaticMarkup(
    <MemoryEditor
      state={state}
      hydrated={over.hydrated ?? true}
      canSave={over.canSave ?? false}
      maxFileBytes={over.maxFileBytes ?? 65_536}
      runActive={over.runActive ?? false}
      onType={() => undefined}
      onPathType={() => undefined}
      onSave={() => undefined}
      onClose={() => undefined}
    />,
  );

describe('the panel', () => {
  it('lists each file as a button, never a link, and shows the path as text', () => {
    const html = panel();
    expect(html).toContain('data-testid="memory-open"');
    expect(html).not.toContain('<a ');
    expect(html).not.toContain('href=');
    expect(html).toContain('&lt;b&gt;x&lt;/b&gt;.md');
    expect(html).not.toContain('<b>x</b>');
  });

  it('disables each button before hydration', () => {
    const html = panel();
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*data-testid="memory-new"/);
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*data-testid="memory-open"/);
  });

  it('mounts both live regions with no text, and no editor', () => {
    const html = panel();
    expect(html).toMatch(/role="status"[^>]*aria-live="polite"[^>]*data-testid="memory-status"><\/div>/);
    expect(html).toMatch(/aria-live="assertive"[^>]*data-testid="memory-failure-region"><\/div>/);
    expect(html).not.toContain('data-testid="memory-editor"');
  });

  it('shows an archived agent as view only, with the text and no button', () => {
    const html = panel({ archived: true });
    expect(html).toContain('This agent is archived. You cannot change its memory.');
    expect(html).not.toContain('<button');
    expect(html).not.toContain('data-testid="memory-new"');
    expect(html).toContain('data-testid="memory-files"');
  });
});

describe('the editor', () => {
  it('has no textarea for a file with a CR, and shows it in a <pre> with the reason', () => {
    const html = editor(fileState('a\r\nb'));
    expect(html).not.toContain('<textarea');
    expect(html).toContain('This file contains CR line ends. The editor would change them, so it only shows the file.');
    expect(html).toContain('<pre');
    expect(html).not.toContain('data-testid="memory-save"');
    expect(html).toContain('data-testid="memory-close"');
  });

  it('has no textarea for a file over the editor limit', () => {
    const html = editor(fileState('x'.repeat(131_073)));
    expect(html).not.toContain('<textarea');
    expect(html).toContain('data-testid="memory-view-only"');
    expect(html).toContain('larger than 131072 bytes');
  });

  it('shows text with <script> as text, in the textarea and in the <pre>', () => {
    const textarea = editor(fileState('<script>alert(1)</script>'));
    expect(textarea).not.toContain('<script>');
    expect(textarea).toContain('&lt;script&gt;alert(1)&lt;/script&gt;');
    const pre = editor(fileState('<script>alert(1)</script>\r\n'));
    expect(pre).not.toContain('<script>');
    expect(pre).toContain('&lt;script&gt;');
  });

  it('keeps a first newline: the markup holds the value, and React adds the newline that the parser drops', () => {
    const html = editor(fileState('\nabc\n\n'));
    expect(html).toMatch(/<textarea[^>]*>\n\nabc\n\n<\/textarea>/);
  });

  it('shows the run warning before the save', () => {
    const html = editor(fileState('a'), { runActive: true });
    const warning = 'A run of this agent is active. If it writes this file, it starts again and can repeat its tool calls.';
    expect(html).toContain(warning);
    expect(html.indexOf(warning)).toBeLessThan(html.indexOf('data-testid="memory-save"'));
    expect(editor(fileState('a'))).not.toContain('A run of this agent is active');
  });

  it('shows the note and the rules next to the path field of a new file, and labels each field', () => {
    const html = editor(newState());
    expect(html).toContain('An administrator can see this path. Do not put private data in it.');
    expect(html).toContain('The path starts with /. It has at most 8 parts and 256 bytes.');
    expect(html).toMatch(/<label[^>]*for="memory-path"[^>]*>Path<\/label>/);
    expect(html).toMatch(/<label[^>]*for="memory-text"[^>]*>Text of the file<\/label>/);
    expect(html).toContain('aria-describedby="memory-path-note memory-path-rules"');
  });

  it('shows "N of M bytes", with the smaller limit', () => {
    expect(editor(fileState('é'))).toContain('2 of 65536 bytes');
    expect(editor(fileState('é'), { maxFileBytes: 1_000_000 })).toContain('2 of 131072 bytes');
  });

  it('disables Save before hydration, and when the model gives no request', () => {
    expect(editor(fileState('a'), { hydrated: false, canSave: true })).toMatch(/<button[^>]*disabled=""[^>]*data-testid="memory-save"/);
    expect(editor(fileState('a'), { canSave: false })).toMatch(/<button[^>]*disabled=""[^>]*data-testid="memory-save"/);
    expect(editor(fileState('a'), { canSave: true })).not.toMatch(/<button[^>]*disabled=""[^>]*data-testid="memory-save"/);
  });

  it('tells the user that another tab of the page loses an unsaved text', () => {
    expect(editor(fileState('a'))).toContain('If you open another tab of this page, a text that is not saved is lost.');
  });

  it('has no link and no href', () => {
    const html = editor(fileState('a'));
    expect(html).not.toContain('href=');
  });
});
