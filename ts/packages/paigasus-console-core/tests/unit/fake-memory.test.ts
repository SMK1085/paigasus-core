// SPDX-License-Identifier: Apache-2.0
//
// The memory fake follows the rules and the order of the host (`memory.rs`, `edit.rs`, `path.rs`, `caps.rs`).
import { Code, ConnectError } from '@connectrpc/connect';
import { describe, expect, it } from 'vitest';
import { createFakeMemory, isValidMemoryPath, type FakeMemoryExpected } from '../../testing/index';

type Answer = { code: Code; reason: string; message: string; metadata: Record<string, string> };

function answer(fn: () => unknown): Answer {
  try {
    fn();
  } catch (error) {
    const e = ConnectError.from(error);
    const info = (e.details[0] as unknown as { value: { reason: string; metadata: Record<string, string> } }).value;
    const metadata = Object.fromEntries(Object.entries(info.metadata).filter(([key]) => key !== 'retryable'));
    return { code: e.code, reason: info.reason, message: e.rawMessage, metadata };
  }
  throw new Error('no error');
}

const CREATE: FakeMemoryExpected = { case: 'mustNotExist', value: true };
const version = (value: string): FakeMemoryExpected => ({ case: 'version', value });

describe('isValidMemoryPath', () => {
  const segment = (n: number): string => `/${'a'.repeat(n)}`;
  it.each([
    ['/a', true],
    ['/notes/todo.md', true],
    ['/a_b-c.d', true],
    [segment(64), true],
    [segment(65), false],
    ['/a/b/c/d/e/f/g/h', true],
    ['/a/b/c/d/e/f/g/h/i', false],
    ['/', false],
    ['', false],
    ['a', false],
    ['/a/', false],
    ['//a', false],
    ['/a//b', false],
    ['/.', false],
    ['/..', false],
    ['/.hidden', false],
    ['/a/../b', false],
    ['/a b', false],
    ['/a<b>', false],
    [`/${'a/'.repeat(127)}a`, false],
  ])('%j is %s', (path, valid) => {
    expect(isValidMemoryPath(path)).toBe(valid);
  });
  it('counts bytes and not characters, for a path and for a segment', () => {
    expect(isValidMemoryPath(`/${'é'.repeat(32)}`)).toBe(false); // é is not in the character set anyway
    expect(isValidMemoryPath(`/${'a'.repeat(255)}`)).toBe(false); // the segment limit
    // 5 segments of 51 bytes with their slashes make 260 bytes: over the path limit, under the segment limit.
    expect(isValidMemoryPath(Array.from({ length: 5 }, () => `/${'a'.repeat(50)}`).join(''))).toBe(true);
    expect(isValidMemoryPath(Array.from({ length: 6 }, () => `/${'a'.repeat(50)}`).join(''))).toBe(false);
  });
});

describe('createFakeMemory', () => {
  it('lists in byte order, with sizes in UTF-8 bytes and no content', () => {
    const memory = createFakeMemory([
      ['/b', 'x'],
      ['/a/z', 'héllo'],
      ['/B', ''],
    ]);
    expect(memory.list()).toEqual([
      { path: '/B', sizeBytes: 0n },
      { path: '/a/z', sizeBytes: 6n },
      { path: '/b', sizeBytes: 1n },
    ]);
  });

  it('checks the path before the lookup in get, and gives not-found for a missing file', () => {
    const memory = createFakeMemory();
    expect(answer(() => memory.get('bad'))).toMatchObject({ code: Code.InvalidArgument, reason: 'invalid-memory-file', metadata: { rule: 'path-invalid' } });
    expect(answer(() => memory.get('/missing'))).toMatchObject({ code: Code.NotFound, reason: 'not-found', message: 'the resource does not exist' });
  });

  it('creates, updates with the version, and gives a new version for each write', () => {
    const memory = createFakeMemory();
    memory.put('/a', 'one', CREATE);
    const first = memory.get('/a');
    memory.put('/a', 'two', version(first.version));
    const second = memory.get('/a');
    expect(second.content).toBe('two');
    expect(second.version).not.toBe(first.version);
    expect(memory.files()).toEqual([{ path: '/a', content: 'two', version: second.version }]);
  });

  it('keeps the exact bytes of a content', () => {
    const memory = createFakeMemory();
    const text = '\n\r\na é\u{1F600}\n';
    memory.put('/a', text, CREATE);
    expect(memory.get('/a').content).toBe(text);
  });

  it('refuses a put with no valid expectation before the path', () => {
    const memory = createFakeMemory();
    for (const expected of [{}, { case: 'mustNotExist', value: false }, { case: 'version', value: '' }] as FakeMemoryExpected[]) {
      expect(answer(() => memory.put('bad', 'x', expected))).toMatchObject({ code: Code.InvalidArgument, reason: 'invalid-agent-field', metadata: { field: 'expected' } });
    }
  });

  it('checks in the order: path, NUL, file size, directory, conflict, store totals', () => {
    const memory = createFakeMemory([['/d/f', 'x']], { maxFileBytes: 4, maxStoreBytes: 6, maxStoreFiles: 2 });
    const rule = (path: string, content: string, expected: FakeMemoryExpected) => answer(() => memory.put(path, content, expected));
    expect(rule('bad', 'a\0bcdef', CREATE).metadata).toEqual({ rule: 'path-invalid' });
    expect(rule('/a', 'a\0bcdef', CREATE).metadata).toEqual({ rule: 'content-nul' });
    expect(rule('/a', 'abcde', CREATE)).toMatchObject({ reason: 'memory-limit-reached', metadata: { limit: 'file-bytes' } });
    // The file size comes before the directory rule and before the conflict.
    expect(rule('/d', 'abcde', CREATE).reason).toBe('memory-limit-reached');
    expect(rule('/d', 'x', CREATE).metadata).toEqual({ rule: 'path-is-directory' });
    expect(rule('/d/f/g', 'x', CREATE).metadata).toEqual({ rule: 'path-under-file' });
    // The directory rules come before the conflict, and apply to a create only.
    expect(rule('/d/f', 'x', CREATE)).toMatchObject({ reason: 'memory-conflict' });
    expect(rule('/d', 'x', version('v1')).reason).toBe('memory-conflict');
    // Store totals after the conflict: 1 byte now, 6 allowed, 2 files allowed.
    memory.put('/e', 'abcd', CREATE);
    expect(rule('/f', 'x', CREATE)).toMatchObject({ reason: 'memory-limit-reached', metadata: { limit: 'store-files' } });
    expect(rule('/f', 'x', CREATE).reason).toBe('memory-limit-reached');
  });

  it('refuses a store total only for a change that makes it larger', () => {
    const memory = createFakeMemory([['/a', 'abcd']], { maxStoreBytes: 6, maxFileBytes: 10 });
    expect(answer(() => memory.put('/b', 'abc', CREATE))).toMatchObject({ metadata: { limit: 'store-bytes' } });
    memory.put('/b', 'ab', CREATE);
    memory.edit('/a', 'abcdefgh'); // a run puts the store over the limit
    const a = memory.get('/a');
    memory.put('/a', 'abcd', version(a.version)); // smaller: allowed
    expect(answer(() => memory.put('/a', 'abcdef', version(memory.get('/a').version)))).toMatchObject({ metadata: { limit: 'store-bytes' } });
  });

  it('gives the texts of the host and no path, content or version in an answer', () => {
    const memory = createFakeMemory([['/secret/path.md', 'SECRET']]);
    const answers = [
      answer(() => memory.put('/secret/path.md', 'x', CREATE)),
      answer(() => memory.delete('/secret/path.md', 'stale')),
      answer(() => memory.put('/secret', 'x', CREATE)),
      answer(() => memory.put('/secret/path.md/x', 'x', CREATE)),
      answer(() => memory.delete('/secret/path.md', '')),
    ];
    expect(answers.map((a) => a.reason)).toEqual(['memory-conflict', 'memory-conflict', 'invalid-memory-file', 'invalid-memory-file', 'invalid-agent-field']);
    expect(answers[0]?.message).toBe('the memory file changed or does not exist');
    expect(answers[2]?.message).toBe('the memory file breaks a rule');
    expect(JSON.stringify(answers)).not.toMatch(/secret|SECRET|stale/);
  });

  it('deletes with the current version, and conflicts on a stale version or a missing file', () => {
    const memory = createFakeMemory([['/a', 'x']]);
    const old = memory.get('/a').version;
    memory.edit('/a', 'y');
    expect(answer(() => memory.delete('/a', old)).reason).toBe('memory-conflict');
    expect(answer(() => memory.delete('/nope', 'v1')).reason).toBe('memory-conflict');
    expect(answer(() => memory.delete('bad', 'v1')).metadata).toEqual({ rule: 'path-invalid' });
    memory.delete('/a', memory.get('/a').version);
    expect(memory.files()).toEqual([]);
  });

  it('lets a run edit and remove a file with no rule, and a test read the files', () => {
    const memory = createFakeMemory([['/a', 'one']]);
    const before = memory.get('/a').version;
    memory.edit('/a', 'two');
    memory.edit('/new', 'n');
    expect(memory.get('/a').version).not.toBe(before);
    expect(memory.files().map((f) => [f.path, f.content])).toEqual([
      ['/a', 'two'],
      ['/new', 'n'],
    ]);
    memory.remove('/new');
    memory.remove('/gone');
    expect(memory.list().map((f) => f.path)).toEqual(['/a']);
    // The copy does not change the store.
    (memory.files() as unknown as { path: string }[]).pop();
    expect(memory.files()).toHaveLength(1);
  });

  it('has the limits of the host by default, and takes a partial override', () => {
    expect(createFakeMemory().limits).toEqual({ maxFileBytes: 65_536, maxStoreBytes: 1_048_576, maxStoreFiles: 512 });
    expect(createFakeMemory([], { maxFileBytes: 7 }).limits).toEqual({ maxFileBytes: 7, maxStoreBytes: 1_048_576, maxStoreFiles: 512 });
  });
});
