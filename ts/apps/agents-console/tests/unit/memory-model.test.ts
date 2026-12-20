// SPDX-License-Identifier: Apache-2.0
//
// The model of the memory editor (SMA-799 PR 3, Task 8): the size rules, the reducer and the only source
// of a write. This app has no jsdom, so the decisions are tested here, not in a component.
import { describe, expect, it } from 'vitest';
import { byteLength, CLOSED_EDITOR, EDITOR_MAX_BYTES, editorLimit, isDirty, memoryReducer, saveRequest, viewOnlyReason, type EditorEvent, type EditorState } from '../../app/_components/memory-model';
import type { MemoryFileView } from '../../lib/operator-view';

const PRN = 'prn:pgs:agents::o:inbox/i';
const LIMIT = 65_536;

const file = (content: string, version = 'v1', path = '/notes/a.md'): MemoryFileView => ({ path, content, version, runActive: false, maxFileBytes: LIMIT });

function run(...events: EditorEvent[]): EditorState {
  return events.reduce(memoryReducer, CLOSED_EDITOR);
}
const open = (path: string): EditorEvent => ({ type: 'opened', target: { kind: 'file', path } });
const read = (openNumber: number, view: MemoryFileView): EditorEvent => ({ type: 'answered', openNumber, answer: { kind: 'read', result: { kind: 'ok', file: view } } });
const wrote = (openNumber: number, view: MemoryFileView | null): EditorEvent => ({ type: 'answered', openNumber, answer: { kind: 'write', result: { kind: 'saved', file: view } } });

/** A file that is open, with its text loaded. */
function loaded(content: string, version = 'v1'): EditorState {
  const state = run(open('/notes/a.md'));
  return memoryReducer(state, read(state.openNumber, file(content, version)));
}
const typed = (state: EditorState, text: string): EditorState => memoryReducer(state, { type: 'typed', text });

describe('byteLength and the limits', () => {
  it('counts UTF-8 bytes of multi-byte text', () => {
    expect(byteLength('')).toBe(0);
    expect(byteLength('abc')).toBe(3);
    expect(byteLength('é')).toBe(2);
    expect(byteLength('€')).toBe(3);
    expect(byteLength('\u{1F600}')).toBe(4);
  });

  it('gives each view-only reason', () => {
    expect(viewOnlyReason('a\nb')).toBeNull();
    expect(viewOnlyReason('a\r\nb')).toBe('carriage-return');
    expect(viewOnlyReason('a\rb')).toBe('carriage-return');
    expect(viewOnlyReason('x'.repeat(EDITOR_MAX_BYTES))).toBeNull();
    expect(viewOnlyReason('x'.repeat(EDITOR_MAX_BYTES + 1))).toBe('too-large');
    expect(viewOnlyReason('\u{1F600}'.repeat(EDITOR_MAX_BYTES / 4 + 1))).toBe('too-large');
  });

  it('takes the smaller value of the host limit and the editor limit', () => {
    expect(editorLimit(65_536)).toBe(65_536);
    expect(editorLimit(1_000_000)).toBe(EDITOR_MAX_BYTES);
    expect(editorLimit(10)).toBe(10);
  });
});

describe('the reducer: open, type, save', () => {
  it('opens a file in the loading phase, then takes the answer as base and draft', () => {
    const loading = run(open('/notes/a.md'));
    expect(loading).toMatchObject({ kind: 'file', phase: 'loading', path: '/notes/a.md', openNumber: 1 });
    const state = memoryReducer(loading, read(1, file('hello', 'v7')));
    expect(state).toMatchObject({ phase: 'idle', base: 'hello', draft: 'hello', version: 'v7' });
  });

  it('opens a new file with no version and an empty draft', () => {
    const state = run({ type: 'opened', target: { kind: 'new' } });
    expect(state).toMatchObject({ kind: 'new', version: null, draft: '', path: '', phase: 'idle' });
  });

  it('drops a late answer of another open', () => {
    const first = run(open('/notes/a.md'));
    const second = memoryReducer(first, open('/notes/b.md'));
    expect(second.openNumber).toBe(2);
    expect(memoryReducer(second, read(1, file('OLD', 'v1', '/notes/a.md')))).toEqual(second);
  });

  it('drops a read answer after the editor closed, and after the file loaded', () => {
    const closed = run(open('/notes/a.md'), { type: 'closed' });
    expect(memoryReducer(closed, read(1, file('x')))).toEqual(closed);
    const state = typed(loaded('base'), 'my text');
    expect(memoryReducer(state, read(state.openNumber, file('again', 'v9')))).toEqual(state);
  });

  it('keeps the draft and shows a notice when a read fails', () => {
    const loading = run(open('/notes/a.md'));
    const state = memoryReducer(loading, { type: 'answered', openNumber: 1, answer: { kind: 'read', result: { kind: 'unavailable', correlationId: null } } });
    expect(state).toMatchObject({ phase: 'idle', notice: 'open-failed' });
  });

  it('changes the draft only when the user types', () => {
    expect(typed(loaded('a'), 'ab').draft).toBe('ab');
    expect(memoryReducer(run(open('/notes/a.md')), { type: 'typed', text: 'x' }).draft).toBe('');
  });

  it('a save without an edit sends nothing', () => {
    const state = loaded('hello');
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
    expect(saveRequest(typed(typed(state, 'hellox'), 'hello'), PRN, LIMIT)).toBeNull();
  });

  it('gives the loaded version for an edit', () => {
    const state = typed(loaded('hello', 'v3'), 'hello!');
    expect(saveRequest(state, PRN, LIMIT)).toEqual({ inboxPrn: PRN, path: '/notes/a.md', content: 'hello!', expected: { kind: 'version', version: 'v3' } });
  });

  it('gives `absent` for a create, also with an empty text, and none without a path', () => {
    const fresh = run({ type: 'opened', target: { kind: 'new' } });
    expect(saveRequest(fresh, PRN, LIMIT)).toBeNull();
    const withPath = memoryReducer(fresh, { type: 'path-typed', path: '/notes/new.md' });
    expect(saveRequest(withPath, PRN, LIMIT)).toEqual({ inboxPrn: PRN, path: '/notes/new.md', content: '', expected: { kind: 'absent' } });
    expect(saveRequest(typed(withPath, 'text'), PRN, LIMIT)?.content).toBe('text');
  });

  it('sends a file at the limit and not one byte over it', () => {
    const base = loaded('a');
    expect(saveRequest(typed(base, 'x'.repeat(LIMIT)), PRN, LIMIT)).not.toBeNull();
    expect(saveRequest(typed(base, 'x'.repeat(LIMIT + 1)), PRN, LIMIT)).toBeNull();
    // A multi-byte character counts by its bytes.
    expect(saveRequest(typed(base, 'é'.repeat(LIMIT / 2 + 1)), PRN, LIMIT)).toBeNull();
    // The editor limit holds even when the host allows more.
    expect(saveRequest(typed(base, 'x'.repeat(EDITOR_MAX_BYTES + 1)), PRN, 1_000_000)).toBeNull();
    expect(saveRequest(typed(base, 'x'.repeat(EDITOR_MAX_BYTES)), PRN, 1_000_000)).not.toBeNull();
  });

  it('gives no request for a view-only file, while a read or a write runs, or with no editor', () => {
    const cr = loaded('a\r\nb');
    expect(saveRequest(typed(cr, 'changed'), PRN, LIMIT)).toBeNull();
    expect(typed(cr, 'changed').draft).toBe('a\r\nb');
    expect(saveRequest(run(open('/notes/a.md')), PRN, LIMIT)).toBeNull();
    const edited = typed(loaded('a'), 'b');
    const saving = memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, content: 'b' });
    expect(saveRequest(saving, PRN, LIMIT)).toBeNull();
    expect(saveRequest(CLOSED_EDITOR, PRN, LIMIT)).toBeNull();
  });

  it('keeps a first newline, trailing newlines and a multi-byte text in the draft', () => {
    const text = '\n\na é\u{1F600}\n\n';
    expect(typed(loaded('x'), text).draft).toBe(text);
    expect(saveRequest(typed(loaded('x'), text), PRN, LIMIT)?.content).toBe(text);
  });

  it('ignores a second send while a write runs', () => {
    const edited = typed(loaded('a'), 'b');
    const saving = memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, content: 'b' });
    expect(memoryReducer(saving, { type: 'sent', openNumber: edited.openNumber, content: 'b' })).toEqual(saving);
  });

  it('does not open another file or close while a write runs', () => {
    const edited = typed(loaded('a'), 'b');
    const saving = memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, content: 'b' });
    expect(memoryReducer(saving, open('/other'))).toEqual(saving);
    expect(memoryReducer(saving, { type: 'closed' })).toEqual(saving);
  });

  it('tells the page when text is unsaved', () => {
    expect(isDirty(loaded('a'))).toBe(false);
    expect(isDirty(typed(loaded('a'), 'b'))).toBe(true);
    expect(isDirty(run({ type: 'opened', target: { kind: 'new' } }))).toBe(false);
    expect(isDirty(memoryReducer(run({ type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/a' }))).toBe(true);
  });
});

describe('the reducer: the answer of a write', () => {
  const sending = (draft: string, version = 'v1'): EditorState => {
    const edited = typed(loaded('old', version), draft);
    return memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, content: draft });
  };

  it('takes the returned file as the new pair when its text equals the text that was sent', () => {
    const saving = sending('new text');
    const state = memoryReducer(saving, wrote(saving.openNumber, file('new text', 'v2')));
    expect(state).toMatchObject({ base: 'new text', version: 'v2', draft: 'new text', phase: 'idle', notice: 'saved', stale: false });
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
  });

  it('keeps text that the user typed while the save ran', () => {
    const saving = sending('new text');
    const more = typed(saving, 'new text, and more');
    const state = memoryReducer(more, wrote(more.openNumber, file('new text', 'v2')));
    expect(state).toMatchObject({ base: 'new text', version: 'v2', draft: 'new text, and more', stale: false });
    expect(saveRequest(state, PRN, LIMIT)).toMatchObject({ content: 'new text, and more', expected: { kind: 'version', version: 'v2' } });
  });

  it('turns a created file into an open file', () => {
    const fresh = memoryReducer(run({ type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/n.md' });
    const edited = typed(fresh, 'hi');
    const saving = memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, content: 'hi' });
    const state = memoryReducer(saving, wrote(saving.openNumber, file('hi', 'v1', '/n.md')));
    expect(state).toMatchObject({ kind: 'file', path: '/n.md', version: 'v1', base: 'hi', draft: 'hi' });
  });

  it('keeps the draft and sends no save when the returned text differs (another writer)', () => {
    const saving = sending('my text');
    const state = memoryReducer(saving, wrote(saving.openNumber, file('THEIR TEXT', 'v9')));
    expect(state).toMatchObject({ draft: 'my text', notice: 'changed-again', stale: true, phase: 'idle' });
    expect(state.version).not.toBe('v9');
    expect(state.base).not.toBe('THEIR TEXT');
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
    expect(saveRequest(typed(state, 'more'), PRN, LIMIT)).toBeNull();
  });

  it('closes when the write worked and the read failed, and the draft is the sent text', () => {
    const saving = sending('x');
    const state = memoryReducer(saving, wrote(saving.openNumber, null));
    expect(state).toMatchObject({ kind: 'closed', notice: 'saved-unopened' });
  });

  it('keeps typed text when the read failed after a write', () => {
    const saving = sending('x');
    const more = typed(saving, 'x and more');
    const state = memoryReducer(more, wrote(more.openNumber, null));
    expect(state).toMatchObject({ kind: 'file', draft: 'x and more', stale: true, notice: 'saved-unopened' });
    expect(saveRequest(state, PRN, LIMIT)).toBeNull();
  });

  it('keeps the draft, the base and the version in a failure, and sends nothing by itself', () => {
    const saving = sending('my text', 'v4');
    for (const result of [{ kind: 'conflict' }, { kind: 'forbidden' }, { kind: 'unknown-result', correlationId: null }] as const) {
      const state = memoryReducer(saving, { type: 'answered', openNumber: saving.openNumber, answer: { kind: 'write', result } });
      expect(state).toMatchObject({ draft: 'my text', base: 'old', version: 'v4', phase: 'idle', notice: 'not-saved' });
    }
  });

  it('drops a late write answer of another open', () => {
    const saving = sending('mine');
    expect(memoryReducer(saving, wrote(saving.openNumber + 5, file('mine', 'v2')))).toEqual(saving);
  });

  it('keeps the notice of a stale state when the user types, so the disabled Save has a reason', () => {
    const saving = sending('my text');
    const stale = memoryReducer(saving, wrote(saving.openNumber, file('THEIR TEXT', 'v9')));
    const more = typed(stale, 'my text, more');
    expect(more).toMatchObject({ notice: 'changed-again', stale: true, draft: 'my text, more' });
    expect(saveRequest(more, PRN, LIMIT)).toBeNull();
  });

  it('keeps the new path after a failed create and sends the changed path with `absent`', () => {
    const fresh = memoryReducer(run({ type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/bad' });
    const edited = typed(fresh, 'text');
    const request = saveRequest(edited, PRN, LIMIT);
    expect(request).toMatchObject({ path: '/bad', expected: { kind: 'absent' } });
    const saving = memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, content: 'text' });
    const failed = memoryReducer(saving, { type: 'answered', openNumber: saving.openNumber, answer: { kind: 'write', result: { kind: 'invalid', rule: 'path-invalid' } } });
    expect(failed).toMatchObject({ kind: 'new', path: '/bad', draft: 'text', phase: 'idle', notice: 'not-saved' });
    const fixed = memoryReducer(failed, { type: 'path-typed', path: '/good.md' });
    expect(saveRequest(fixed, PRN, LIMIT)).toEqual({ inboxPrn: PRN, path: '/good.md', content: 'text', expected: { kind: 'absent' } });
  });

  it('keeps the notice of a stale create when the user changes the path', () => {
    const fresh = memoryReducer(run({ type: 'opened', target: { kind: 'new' } }), { type: 'path-typed', path: '/n.md' });
    const edited = typed(fresh, 'my text');
    const saving = memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, content: 'my text' });
    const stale = memoryReducer(saving, wrote(saving.openNumber, file('THEIR TEXT', 'v9', '/n.md')));
    expect(stale).toMatchObject({ notice: 'changed-again', stale: true });
    const moved = memoryReducer(stale, { type: 'path-typed', path: '/m.md' });
    expect(moved).toMatchObject({ notice: 'changed-again', stale: true, path: '/m.md', draft: 'my text' });
    expect(saveRequest(moved, PRN, LIMIT)).toBeNull();
  });

  it('counts a stale draft as unsaved text, also when it equals the old base', () => {
    const saving = (() => {
      const edited = typed(loaded('old'), 'mine');
      return memoryReducer(edited, { type: 'sent', openNumber: edited.openNumber, content: 'mine' });
    })();
    const stale = memoryReducer(saving, wrote(saving.openNumber, file('THEIR TEXT', 'v9')));
    const back = typed(stale, 'old');
    expect(back.draft).toBe(back.base);
    expect(isDirty(back)).toBe(true);
    expect(isDirty(loaded('old'))).toBe(false);
  });
});
