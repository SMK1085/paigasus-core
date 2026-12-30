// SPDX-License-Identifier: Apache-2.0
//
// The memory panel and the memory editor (SMA-799 PR 3, Task 8), as static markup. This app has no
// jsdom, so a click, a focus and a timer have browser tests (Task 10). Here: what each state renders.
import { renderToStaticMarkup } from 'react-dom/server';
import type { ReactElement, ReactNode } from 'react';
import { ZoneProvider } from '@paigasus/app-shell';
import { describe, expect, it, vi } from 'vitest';
import type { MemoryListView } from '../../lib/operator-view';

// The panel gets its Server Actions as a prop (SMA-976). A static render calls none of them.
const ACTIONS = { list: vi.fn(), get: vi.fn(), put: vi.fn(), delete: vi.fn() };
// next/link needs the App Router's context, which a static render does not have.
vi.mock('next/link', () => ({
  default: ({ href, children, ...rest }: { href: string; children?: ReactNode }) => (
    <a href={href} {...rest}>
      {children}
    </a>
  ),
}));

const { ToastProvider } = await import('@paigasus/ui');
const { MemoryPanel } = await import('../../app/_components/memory-panel');
const { MemoryEditor } = await import('../../app/_components/memory-editor');
const { MemoryRegions } = await import('../../app/_components/memory-conflict');
const { MemoryDeleteText } = await import('../../app/_components/memory-delete');
const { problemText, MEMORY_COPY: MEMORY_COPY_TEXT } = await import('../../app/_components/memory-copy');
const { canLoad, deleteRequest } = await import('../../app/_components/memory-model');
const { CLOSED_EDITOR, memoryReducer } = await import('../../app/_components/memory-model');
type EditorState = import('../../app/_components/memory-model').EditorState;

const LIST: MemoryListView = { files: [{ path: '/notes/<b>x</b>.md', sizeBytes: 5 }], canEdit: true, runActive: false, maxFileBytes: 65_536 };

const panel = (over: { archived?: boolean; list?: MemoryListView | null; error?: ReactElement } = {}): string =>
  renderToStaticMarkup(
    <ToastProvider>
      <MemoryPanel
        actions={ACTIONS}
        inboxPrn="prn:pgs:agents::o:inbox/i"
        initial={over.list === undefined ? LIST : over.list}
        error={over.error ?? null}
        archived={over.archived ?? false}
        returnTo="/agents/orgs/o/inboxes/i?tab=memory"
      />
    </ToastProvider>,
  );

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

const editor = (
  state: EditorState,
  over: { canLoad?: boolean; canDelete?: boolean; hydrated?: boolean; canSave?: boolean; runActive?: boolean; maxFileBytes?: number; lock?: 'archived' | 'owner-only' | null } = {},
): string =>
  renderToStaticMarkup(
    <MemoryEditor
      state={state}
      hydrated={over.hydrated ?? true}
      canSave={over.canSave ?? false}
      maxFileBytes={over.maxFileBytes ?? 65_536}
      runActive={over.runActive ?? false}
      lock={over.lock ?? null}
      onType={() => undefined}
      onPathType={() => undefined}
      onSave={() => undefined}
      onClose={() => undefined}
      canLoad={over.canLoad ?? false}
      returnTo="/agents/orgs/o/inboxes/i?tab=memory"
      onLoad={() => undefined}
      onKeep={() => undefined}
      onUse={() => undefined}
      canDelete={over.canDelete ?? true}
      onDelete={() => undefined}
    />,
  );

/** The opening tag of the button with a test id. The order of its attributes does not matter. */
const buttonTag = (html: string, testId: string): string => new RegExp(`<button[^>]*data-testid="${testId}"[^>]*>`).exec(html)?.[0] ?? '';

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
    expect(buttonTag(html, 'memory-new')).toContain('disabled=""');
    expect(buttonTag(html, 'memory-open')).toContain('disabled=""');
  });

  it('mounts both live regions with no text, and no editor', () => {
    const html = panel();
    expect(html).toMatch(/role="status"[^>]*aria-live="polite"[^>]*data-testid="memory-status"><\/div>/);
    expect(html).toMatch(/aria-live="assertive"[^>]*data-testid="memory-failure-region"><\/div>/);
    expect(html).not.toContain('data-testid="memory-editor"');
  });

  it('lets the owner open the files of an archived agent, with the text, no New file and no Save', () => {
    const html = panel({ archived: true });
    expect(html).toContain('This agent is archived. You cannot change its memory.');
    expect(html).toContain('data-testid="memory-open"');
    expect(html).not.toContain('data-testid="memory-new"');
    expect(html).not.toContain('data-testid="memory-save"');
    expect(html).toContain('data-testid="memory-files"');
  });

  it('shows the section error in place of the list, with no New file and no file text', () => {
    const html = panel({ list: null, error: <p data-testid="section-error">The list failed.</p> });
    expect(html).toContain('data-testid="section-error"');
    expect(html).not.toContain('data-testid="memory-files"');
    expect(html).not.toContain('data-testid="memory-new"');
  });

  it('shows no section error when the list is there', () => {
    expect(panel()).not.toContain('data-testid="section-error"');
  });

  it('gives a caller who cannot edit no New file and no file button', () => {
    const html = panel({ list: { ...LIST, canEdit: false } });
    expect(html).not.toContain('data-testid="memory-new"');
    expect(html).not.toContain('data-testid="memory-open"');
    expect(html).toContain('data-testid="memory-owner-only"');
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
    expect(buttonTag(editor(fileState('a'), { hydrated: false, canSave: true }), 'memory-save')).toContain('disabled=""');
    expect(buttonTag(editor(fileState('a'), { canSave: false }), 'memory-save')).toContain('aria-disabled="true"');
    expect(buttonTag(editor(fileState('a'), { canSave: true }), 'memory-save')).not.toContain('disabled=""');
  });

  it('tells the user that another tab of the page loses an unsaved text', () => {
    expect(editor(fileState('a'))).toContain('If you open another tab of this page, a text that is not saved is lost.');
  });

  it('has no link and no href', () => {
    const html = editor(fileState('a'));
    expect(html).not.toContain('href=');
  });
});

describe('the editor: states that the review found', () => {
  const failedRead = (): EditorState => {
    const loading = memoryReducer(CLOSED_EDITOR, { type: 'opened', target: { kind: 'file', path: '/notes/a.md' } });
    return memoryReducer(loading, { type: 'answered', openNumber: loading.openNumber, answer: { kind: 'read', result: { kind: 'unavailable', correlationId: null } } });
  };

  it('says nothing false when a read failed: no size text, no view-only text, no textarea, no Save', () => {
    const html = editor(failedRead());
    expect(html).not.toContain('data-testid="memory-view-only"');
    expect(html).not.toContain('larger than');
    expect(html).not.toContain('CR line ends');
    expect(html).not.toContain('<textarea');
    expect(html).not.toContain('data-testid="memory-save"');
  });

  it('shows only the loading text while a file loads', () => {
    const loading = memoryReducer(CLOSED_EDITOR, { type: 'opened', target: { kind: 'file', path: '/notes/a.md' } });
    const html = editor(loading);
    expect(html).toContain('data-testid="memory-loading"');
    expect(html).not.toContain('data-testid="memory-view-only"');
    expect(html).not.toContain('<textarea');
  });

  it('does not make the textarea read only while a save runs, so no keystroke is dropped', () => {
    const base = fileState('a');
    const edited = memoryReducer(base, { type: 'typed', text: 'ab' });
    const saving = memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, writeNumber: 1, content: 'ab' });
    const html = editor(saving);
    expect(saving.phase).toBe('saving');
    expect(html).toContain('<textarea');
    expect(html).not.toMatch(/<textarea[^>]*readonly/i);
  });

  it('shows a draft as plain text when the agent is archived: no textarea, no Save, the archive text', () => {
    const draft = memoryReducer(fileState('a'), { type: 'typed', text: 'my <i>draft</i>' });
    const html = editor(draft, { lock: 'archived' });
    expect(html).not.toContain('<textarea');
    expect(html).not.toContain('data-testid="memory-save"');
    expect(html).toContain('This agent is archived. You cannot change its memory.');
    expect(html).toContain('my &lt;i&gt;draft&lt;/i&gt;');
    expect(html).not.toContain('<i>draft</i>');
    expect(html).toContain('data-testid="memory-close"');
  });

  it('shows a loaded file of an archived agent as plain text', () => {
    const html = editor(fileState('<script>x</script>'), { lock: 'archived' });
    expect(html).toContain('data-testid="memory-pre"');
    expect(html).toContain('&lt;script&gt;x&lt;/script&gt;');
    expect(html).not.toContain('<script>');
  });

  it('uses aria-disabled after hydration, so a focused Save button keeps the focus', () => {
    const html = editor(fileState('a'), { canSave: false });
    expect(buttonTag(html, 'memory-save')).toContain('aria-disabled="true"');
    expect(html).not.toMatch(/<button[^>]*\sdisabled=""[^>]*data-testid="memory-save"/);
    expect(editor(fileState('a'), { canSave: true })).not.toContain('aria-disabled="true"');
  });

  it('shows the note about unsaved text only for an editable file', () => {
    expect(editor(fileState('a'))).toContain('data-testid="memory-leave-note"');
    expect(editor(fileState('a\r\nb'))).not.toContain('data-testid="memory-leave-note"');
    expect(editor(failedRead())).not.toContain('data-testid="memory-leave-note"');
  });
});

// ---- Task 9 ----

const zone = (element: ReactElement): string =>
  renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      {element}
    </ZoneProvider>,
  );
const regions = (state: EditorState): string => zone(<MemoryRegions state={state} listFailed={false} />);
type WriteResult = Extract<Extract<import('../../app/_components/memory-model').EditorEvent, { type: 'answered' }>['answer'], { kind: 'write' }>['result'];

/** An edited file, after one save that got `result`. */
function afterSave(result: WriteResult): EditorState {
  const edited = memoryReducer(fileState('old'), { type: 'typed', text: 'my text' });
  const sent = memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, writeNumber: 1, content: 'my text' });
  return memoryReducer(sent, { type: 'answered', openNumber: sent.openNumber, answer: { kind: 'write', writeNumber: 1, result } });
}
const comparing = (newer: string | null): EditorState => {
  const lost = memoryReducer(afterSave({ kind: 'conflict' }), { type: 'load-started', openNumber: 1 });
  return memoryReducer(lost, {
    type: 'answered',
    openNumber: 1,
    answer: { kind: 'compare', result: newer === null ? { kind: 'not-found' } : { kind: 'ok', file: { path: '/notes/a.md', content: newer, version: 'v2', runActive: false, maxFileBytes: 65_536 } } },
  });
};

describe('the text of each failure', () => {
  const ALL: [string, WriteResult, string][] = [
    ['conflict', { kind: 'conflict' }, 'The file changed after you opened it. Your text is not saved.'],
    ['unknown', { kind: 'unknown-result', correlationId: null }, 'The result is not known. Load the file to see its state.'],
    ['session', { kind: 'relogin' }, 'Your session ended. Your text is still here. Sign in again in a new tab, then save.'],
    ['archived', { kind: 'archived' }, 'This agent is archived. Your text is not saved. Your text is still here.'],
    ['forbidden', { kind: 'forbidden' }, 'You may not change this file. Your text is not saved. Your text is still here.'],
    ['not-found', { kind: 'not-found' }, 'The file or the inbox was not found. Your text is not saved. Your text is still here.'],
    ['unavailable', { kind: 'unavailable', correlationId: null }, 'The agent host is not available. Your text is not saved. Your text is still here.'],
    ['path-invalid', { kind: 'invalid', rule: 'path-invalid' }, 'The path is not valid. Your text is not saved. Change the path.'],
    ['path-is-directory', { kind: 'invalid', rule: 'path-is-directory' }, 'Other files are under this path, so it cannot be a file. Your text is not saved. Choose another path.'],
    ['path-under-file', { kind: 'invalid', rule: 'path-under-file' }, 'A part of this path is a file, so no file can be under it. Your text is not saved. Choose another path.'],
    ['content-nul', { kind: 'invalid', rule: 'content-nul' }, 'The text has a NUL character. The host does not accept it. Your text is not saved. Remove the character.'],
    ['rule null', { kind: 'invalid', rule: null }, 'The host does not accept this path or this text. Your text is not saved. Your text is still here.'],
    ['file-bytes', { kind: 'limit', limit: 'file-bytes' }, 'The text is larger than the limit of the host for one file. Your text is not saved. Remove text.'],
    ['store-bytes', { kind: 'limit', limit: 'store-bytes' }, 'The memory of this agent has no space for these bytes. Your text is not saved. Make the text smaller, or delete a file.'],
    ['store-files', { kind: 'limit', limit: 'store-files' }, 'The memory of this agent holds the largest number of files. Your text is not saved. Delete a file, or save to a file that exists.'],
    ['limit null', { kind: 'limit', limit: null }, 'A limit of the host stopped the save. Your text is not saved. Your text is still here.'],
  ];

  it.each(ALL)('%s has its own fixed text in the assertive region', (_name, result, text) => {
    const html = regions(afterSave(result));
    expect(html).toMatch(/aria-live="assertive"[^>]*>.*<p [^>]*data-testid="memory-problem"/);
    expect(html).toContain(text);
  });

  it('gives each failure, rule and limit a different text', () => {
    expect(new Set(ALL.map(([, , text]) => text)).size).toBe(ALL.length);
  });

  it('holds no text of the host, no path and no content', () => {
    for (const [, result] of ALL) {
      const html = regions(afterSave(result));
      expect(html).not.toContain('my text');
      expect(html).not.toContain('/notes/a.md');
    }
  });

  it('keeps the live regions mounted when there is no failure', () => {
    const html = regions(fileState('a'));
    expect(html).toMatch(/role="status"[^>]*aria-live="polite"[^>]*data-testid="memory-status"><\/div>/);
    expect(html).toMatch(/aria-live="assertive"[^>]*data-testid="memory-failure-region"><\/div>/);
  });

  it('gives the delete conflict and the delete failures their own text', () => {
    const del = (kind: 'conflict' | 'unknown-result' | 'forbidden' | 'archived' | 'not-found' | 'relogin'): string =>
      problemText({ kind: kind === 'relogin' ? 'session-ended' : kind, op: 'delete', detail: null, correlationId: null });
    expect(del('conflict')).toBe('The file changed or does not exist any more. The file was not deleted by this action.');
    expect(del('unknown-result')).toBe('The result is not known. Load the file to see its state.');
    for (const kind of ['forbidden', 'archived', 'not-found', 'relogin'] as const) expect(del(kind)).toContain('not deleted');
  });
});

describe('the reference of a failed write', () => {
  const failedDelete = (): EditorState => {
    const sent = memoryReducer(fileState('a'), { type: 'delete-sent', openNumber: 1, writeNumber: 1 });
    return memoryReducer(sent, { type: 'answered', openNumber: 1, answer: { kind: 'delete', writeNumber: 1, result: { kind: 'unavailable', correlationId: 'ref-del-1' } } });
  };

  it.each([
    ['a save', () => afterSave({ kind: 'unavailable', correlationId: 'ref-save-1' }), 'ref-save-1'],
    ['a delete', failedDelete, 'ref-del-1'],
  ] as const)('shows the reference of %s that failed with unavailable, and no empty section or button', (_name, make, id) => {
    const state = make();
    expect(state.problem).toMatchObject({ kind: 'unavailable', correlationId: id });
    const html = editor(state);
    expect(html).toContain(`<code data-testid="correlation-id">${id}</code>`);
    expect(html).not.toContain('data-testid="memory-compare"');
    expect(html).not.toContain('memory-compare-title');
    expect(html).not.toContain('data-testid="memory-load"');
    expect(html).not.toContain('data-testid="memory-keep"');
    expect(html).not.toContain('data-testid="memory-use"');
  });

  it('shows no reference and no conflict block when the failure has none', () => {
    const html = editor(afterSave({ kind: 'unavailable', correlationId: null }));
    expect(html).not.toContain('data-testid="correlation-id"');
    expect(html).not.toContain('data-testid="memory-conflict"');
  });
});

describe('a lost answer', () => {
  it('never says that nothing happened', () => {
    const lost = regions(afterSave({ kind: 'unknown-result', correlationId: null }));
    expect(lost).not.toMatch(/not saved|nothing|did not|was not/i);
    expect(lost).not.toMatch(/\bsaved\b/i);
    const slow = memoryReducer(memoryReducer(memoryReducer(fileState('old'), { type: 'typed', text: 'x' }), { type: 'sent', openNumber: 1, writeNumber: 4, content: 'x' }), {
      type: 'slow',
      openNumber: 1,
      writeNumber: 4,
    });
    expect(regions(slow)).toContain('The result is not known. Load the file to see its state.');
    expect(regions(slow)).not.toMatch(/not saved|nothing/i);
  });

  it('never says "saved" while the comparison shows a different text', () => {
    const state = comparing('THEIR TEXT');
    expect(regions(state)).not.toContain('Your text is saved.');
    expect(regions(state)).toContain('Your text is not saved.');
  });

  it('says "Your text is saved." when the stored text equals the draft', () => {
    const lost = memoryReducer(afterSave({ kind: 'unknown-result', correlationId: null }), { type: 'load-started', openNumber: 1 });
    const same = memoryReducer(lost, {
      type: 'answered',
      openNumber: 1,
      answer: { kind: 'compare', result: { kind: 'ok', file: { path: '/notes/a.md', content: 'my text', version: 'v2', runActive: false, maxFileBytes: 65_536 } } },
    });
    expect(regions(same)).toContain('Your text is saved.');
  });
});

describe('the conflict view', () => {
  it('shows "Load the newer text" after a conflict, and "Load the file" after a lost answer', () => {
    const conflict = afterSave({ kind: 'conflict' });
    expect(canLoad(conflict)).toBe(true);
    const html = editor(conflict, { canLoad: true });
    expect(html).toMatch(/<button[^>]*data-testid="memory-load"[^>]*>Load the newer text</);
    const lost = editor(afterSave({ kind: 'unknown-result', correlationId: null }), { canLoad: true });
    expect(lost).toMatch(/<button[^>]*data-testid="memory-load"[^>]*>Load the file</);
    expect(editor(fileState('a'))).not.toContain('data-testid="memory-load"');
  });

  it('shows the newer text as plain text next to the draft, with both choices', () => {
    const html = editor(comparing('<script>x</script> THEIR'));
    expect(html).toContain('data-testid="memory-compare"');
    expect(html).toContain('&lt;script&gt;x&lt;/script&gt; THEIR');
    expect(html).not.toContain('<script>');
    expect(html).toContain('<textarea');
    expect(html).toContain('my text');
    expect(html).toMatch(/data-testid="memory-keep"[^>]*>Keep my text</);
    expect(html).toMatch(/data-testid="memory-use"[^>]*>Use the newer text</);
    // The comparison replaces the load button.
    expect(html).not.toContain('data-testid="memory-load"');
    // The Save button gives no request.
    expect(buttonTag(html, 'memory-save')).toContain('aria-disabled="true"');
  });

  it('says that a deleted file does not exist, and offers only "Keep my text"', () => {
    const html = editor(comparing(null));
    expect(html).toContain('data-testid="memory-compare-none"');
    expect(html).toContain('data-testid="memory-keep"');
    expect(html).not.toContain('data-testid="memory-use"');
  });

  it('says that a newer text is view only', () => {
    expect(editor(comparing('a\r\nb'))).toContain('data-testid="memory-compare-view-only"');
    expect(editor(comparing('plain'))).not.toContain('data-testid="memory-compare-view-only"');
  });

  it('the sign-in link opens a new tab and holds no path or content', () => {
    const state = afterSave({ kind: 'relogin' });
    const html = zone(
      <MemoryEditor
        state={state}
        hydrated
        canSave
        maxFileBytes={65_536}
        runActive={false}
        lock={null}
        canLoad={false}
        returnTo="/agents/orgs/o/inboxes/i?tab=memory"
        canDelete
        onType={() => undefined}
        onPathType={() => undefined}
        onSave={() => undefined}
        onClose={() => undefined}
        onLoad={() => undefined}
        onKeep={() => undefined}
        onUse={() => undefined}
        onDelete={() => undefined}
      />,
    );
    const link = /<a [^>]*>Sign in again<\/a>/.exec(html)?.[0] ?? '';
    expect(link).toContain('target="_blank"');
    expect(link).toContain('rel="noopener"');
    expect(link).toContain('href="/agents/auth/login?returnTo=%2Fagents%2Forgs%2Fo%2Finboxes%2Fi%3Ftab%3Dmemory"');
    expect(link).not.toContain('notes');
    expect(link).not.toContain('my%20text');
    expect(html.match(/href="/g)).toHaveLength(1);
  });
});

describe('delete', () => {
  it('shows a Delete button for an open file, and none for a new file or a locked editor', () => {
    expect(editor(fileState('a'))).toContain('data-testid="memory-delete"');
    expect(editor(newState())).not.toContain('data-testid="memory-delete"');
    expect(editor(fileState('a'), { lock: 'archived' })).not.toContain('data-testid="memory-delete"');
    expect(editor(fileState('a'), { lock: 'owner-only' })).not.toContain('data-testid="memory-delete"');
    // A view-only file can be deleted.
    expect(editor(fileState('a\r\nb'))).toContain('data-testid="memory-delete"');
  });

  it('disables Delete before hydration, and marks it aria-disabled while the model gives no request', () => {
    expect(buttonTag(editor(fileState('a'), { hydrated: false }), 'memory-delete')).toContain('disabled=""');
    // After hydration the button uses aria-disabled, so a focused button keeps the focus.
    expect(buttonTag(editor(fileState('a'), { canDelete: false }), 'memory-delete')).toContain('aria-disabled="true"');
    expect(buttonTag(editor(fileState('a'), { canDelete: true }), 'memory-delete')).not.toContain('aria-disabled="true"');
    expect(deleteRequest(fileState('a'), 'prn:pgs:agents::o:inbox/i')).not.toBeNull();
  });

  it('names the file in the dialog as plain text', () => {
    const html = renderToStaticMarkup(<MemoryDeleteText path="/notes/<b>x</b>.md" runActive={false} dirty={false} />);
    expect(html).toContain('&lt;b&gt;x&lt;/b&gt;.md');
    expect(html).not.toContain('<b>x</b>');
    expect(html).not.toContain('data-testid="memory-delete-run-warning"');
    expect(html).not.toContain('data-testid="memory-delete-dirty"');
  });

  it('warns about the active run, and about text that is not saved', () => {
    const html = renderToStaticMarkup(<MemoryDeleteText path="/a.md" runActive dirty />);
    expect(html).toContain('A run of this agent is active. A delete can make it start again, and it can repeat its tool calls.');
    expect(html).toContain('Your text that is not saved is lost.');
  });
});

// ---- Task 9 review fixes ----

describe('review fix 4: a refused read says nothing about the save', () => {
  const READS = [
    { kind: 'forbidden' },
    { kind: 'not-found' },
    { kind: 'archived' },
    { kind: 'invalid', rule: null },
    { kind: 'limit', limit: null },
    { kind: 'conflict' },
    { kind: 'unavailable', correlationId: null },
  ] as const;

  it('gives each read failure its own text with no claim on the save', () => {
    for (const kind of READS) {
      const text = problemText({ kind: kind.kind, op: 'compare', detail: null, correlationId: null });
      expect(text).not.toMatch(/not saved|You may not change|not deleted|was saved/);
      expect(text).toContain('Your text is still here.');
    }
    expect(new Set(READS.map((r) => problemText({ kind: r.kind, op: 'compare', detail: null, correlationId: null }))).size).toBeGreaterThan(2);
  });

  it('after an unknown save and after a save that another writer changed, a refused read adds no second claim', () => {
    const lost = afterSave({ kind: 'unknown-result', correlationId: null });
    const changed = (() => {
      const sent = memoryReducer(memoryReducer(fileState('old'), { type: 'typed', text: 'mine' }), { type: 'sent', openNumber: 1, writeNumber: 1, content: 'mine' });
      return memoryReducer(sent, {
        type: 'answered',
        openNumber: 1,
        answer: { kind: 'write', writeNumber: 1, result: { kind: 'saved', file: { path: '/notes/a.md', content: 'THEIRS', version: 'v9', runActive: false, maxFileBytes: 65_536 } } },
      });
    })();
    for (const base of [lost, changed]) {
      for (const read of READS.filter((r) => r.kind !== 'not-found')) {
        const state = memoryReducer(memoryReducer(base, { type: 'load-started', openNumber: 1 }), { type: 'answered', openNumber: 1, answer: { kind: 'compare', result: read } });
        const html = regions(state);
        expect(html).toContain('data-testid="memory-read-problem"');
        expect(html).not.toMatch(/data-testid="memory-read-problem"[^>]*>[^<]*(not saved|You may not change)/);
      }
    }
  });
});

describe('review fixes 6 and 7: the texts', () => {
  it('names the load button, and says nothing false about a create', () => {
    expect(MEMORY_COPY_TEXT.changedAgain).toContain('Load the newer text');
    expect(MEMORY_COPY_TEXT.changedAgain).not.toContain('Open it again');
    expect(MEMORY_COPY_TEXT.savedUnread).toContain('Load the file');
    // The notice names the text that was SENT. The user may have typed the old text again since then.
    expect(MEMORY_COPY_TEXT.unchanged).toContain('the text that you sent');
    expect(MEMORY_COPY_TEXT.unchanged).not.toContain('your text');
    expect(MEMORY_COPY_TEXT.savedUnopened).toContain('list');
    const create = memoryReducer(
      memoryReducer(memoryReducer(memoryReducer(CLOSED_EDITOR, { type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/n.md' }), { type: 'typed', text: 'x' }),
      { type: 'sent', openNumber: 1, writeNumber: 1, content: 'x' },
    );
    const conflict = memoryReducer(create, { type: 'answered', openNumber: 1, answer: { kind: 'write', writeNumber: 1, result: { kind: 'conflict' } } });
    expect(regions(conflict)).not.toContain('after you opened it');
    expect(regions(conflict)).toContain('Your text is not saved.');
    expect(regions(afterSave({ kind: 'conflict' }))).toContain('after you opened it');
  });

  it('the hint does not name "Use the newer text" when that button does not exist', () => {
    const html = editor(comparing(null));
    expect(html).not.toContain('Use the newer text');
    expect(editor(comparing('x'))).toContain('Use the newer text');
  });

  it('a view-only file has no "Keep my text"', () => {
    const view = fileState('a\r\nb');
    const sent = memoryReducer(view, { type: 'delete-sent', openNumber: 1, writeNumber: 1 });
    const conflict = memoryReducer(sent, { type: 'answered', openNumber: 1, answer: { kind: 'delete', writeNumber: 1, result: { kind: 'conflict' } } });
    const loadedNewer = memoryReducer(memoryReducer(conflict, { type: 'load-started', openNumber: 1 }), {
      type: 'answered',
      openNumber: 1,
      answer: { kind: 'compare', result: { kind: 'ok', file: { path: '/notes/a.md', content: 'N', version: 'v2', runActive: false, maxFileBytes: 65_536 } } },
    });
    const html = editor(loadedNewer);
    expect(html).not.toContain('data-testid="memory-keep"');
    expect(html).toContain('data-testid="memory-use"');
    const none = memoryReducer(memoryReducer(conflict, { type: 'load-started', openNumber: 1 }), { type: 'answered', openNumber: 1, answer: { kind: 'compare', result: { kind: 'not-found' } } });
    expect(editor(none)).not.toContain('data-testid="memory-keep"');
    expect(editor(none)).toContain('data-testid="memory-close"');
  });

  it('locks the path field while the state needs the path to stay', () => {
    const fresh = memoryReducer(memoryReducer(memoryReducer(CLOSED_EDITOR, { type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/a' }), { type: 'typed', text: 'x' });
    expect(editor(fresh)).not.toMatch(/<input[^>]*disabled=""[^>]*memory-path/);
    const lost = memoryReducer(memoryReducer(fresh, { type: 'sent', openNumber: 1, writeNumber: 1, content: 'x' }), {
      type: 'answered',
      openNumber: 1,
      answer: { kind: 'write', writeNumber: 1, result: { kind: 'unknown-result', correlationId: null } },
    });
    expect(editor(lost)).toMatch(/<input[^>]*disabled=""/);
  });
});

describe('review fix 9: the wait text', () => {
  it('shows "The page waits for the first request to end." while a read waits behind a write', () => {
    const saving = memoryReducer(memoryReducer(fileState('old'), { type: 'typed', text: 'x' }), { type: 'sent', openNumber: 1, writeNumber: 3, content: 'x' });
    const slow = memoryReducer(saving, { type: 'slow', openNumber: 1, writeNumber: 3 });
    expect(regions(slow)).not.toContain('The page waits for the first request to end.');
    expect(regions(memoryReducer(slow, { type: 'load-started', openNumber: 1 }))).toContain('The page waits for the first request to end.');
  });
});

describe('second review texts', () => {
  it('says "The file does not exist." for a missing file, also after a create', () => {
    const html = editor(comparing(null));
    expect(html).toContain('The file does not exist.');
    expect(html).not.toContain('does not exist any more');
  });
});
