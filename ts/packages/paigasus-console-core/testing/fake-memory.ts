// SPDX-License-Identifier: Apache-2.0
//
// The memory files of ONE inbox, with the rules of the real host (SMA-799 PR 3): `MemoryPath::parse`,
// `checked_put`, `checked_delete`, `MemoryCaps` and the apply of the store. The fake agent host of the
// app tests, the dev world and the e2e world share it, so the three cannot drift apart.
//
// WHAT IT KNOWS. The files, their versions, and the checks of a put and a delete in the order of the
// host: the expectation, the path, the NUL character, the file size, the directory rules (a create
// only), then the conflict, then the store totals. WHAT IT DOES NOT KNOW. Access and archive: the
// caller checks them first, as `write_scope` of the host does. The message texts are those of
// `adapters/http/agents/error.rs`. No path, content or version is in a message or in a metadata value.
//
// It imports NO `server-only` module, for the reason fake-agents.ts gives.
import { Code } from '@connectrpc/connect';
import { agentsError } from './fake-agents';

/** The limits of the host. The defaults are those of `MemoryCaps::default()`. */
export type FakeMemoryLimits = { readonly maxFileBytes: number; readonly maxStoreBytes: number; readonly maxStoreFiles: number };

export const DEFAULT_MEMORY_LIMITS: FakeMemoryLimits = { maxFileBytes: 65_536, maxStoreBytes: 1_048_576, maxStoreFiles: 512 };

/** What a put expects, in the init shape of the proto oneof. `{}` is a request with no expectation. */
export type FakeMemoryExpected = { readonly case?: 'mustNotExist' | 'version' | undefined; readonly value?: boolean | string | undefined };

export type FakeMemoryFile = { readonly path: string; readonly content: string; readonly version: string };

export type FakeMemory = {
  readonly limits: FakeMemoryLimits;
  /** The path and the UTF-8 size of each file, in byte order of the path. No content, no version. */
  list(): { path: string; sizeBytes: bigint }[];
  /** One file. A bad path is `path-invalid` before any lookup. A missing file is `not-found`. */
  get(path: string): FakeMemoryFile;
  /** The write of the operator. Throws the answer of the host. */
  put(path: string, content: string, expected: FakeMemoryExpected): void;
  /** The delete of the operator. Throws the answer of the host. */
  delete(path: string, version: string): void;
  /** A change as a RUN makes it: it creates or replaces a file, with a new version, and no rule applies. */
  edit(path: string, content: string): void;
  /** A removal as a run makes it. A missing file is ignored. */
  remove(path: string): void;
  /** The stored files, for a test. A copy: it does not change the store. */
  files(): readonly FakeMemoryFile[];
};

const MAX_PATH_BYTES = 256;
const MAX_SEGMENTS = 8;
const MAX_SEGMENT_BYTES = 64;

/** `MemoryPath::parse` of a FILE path: the root is not a file, so it is invalid too. */
export function isValidMemoryPath(path: string): boolean {
  if (Buffer.byteLength(path) > MAX_PATH_BYTES || !path.startsWith('/')) return false;
  const segments = path.slice(1).split('/');
  if (segments.length > MAX_SEGMENTS) return false;
  return segments.every((segment) => segment !== '' && !segment.startsWith('.') && Buffer.byteLength(segment) <= MAX_SEGMENT_BYTES && /^[A-Za-z0-9._-]+$/.test(segment));
}

const byteOrder = (a: string, b: string): number => Buffer.compare(Buffer.from(a), Buffer.from(b));

function invalidFile(rule: 'path-invalid' | 'path-is-directory' | 'path-under-file' | 'content-nul'): never {
  throw agentsError(Code.InvalidArgument, 'invalid-memory-file', 'the memory file breaks a rule', { rule });
}
function limitReached(limit: 'file-bytes' | 'store-bytes' | 'store-files'): never {
  throw agentsError(Code.FailedPrecondition, 'memory-limit-reached', 'a memory limit refuses the change', { limit });
}
const conflict = (): never => {
  throw agentsError(Code.Aborted, 'memory-conflict', 'the memory file changed or does not exist');
};
const invalidField = (field: 'expected' | 'version'): never => {
  throw agentsError(Code.InvalidArgument, 'invalid-agent-field', 'a field of the agent is not valid', { field });
};

export function createFakeMemory(initial: readonly (readonly [path: string, content: string])[] = [], limits: Partial<FakeMemoryLimits> = {}): FakeMemory {
  const all: FakeMemoryLimits = { ...DEFAULT_MEMORY_LIMITS, ...limits };
  const store = new Map<string, { content: string; version: string }>();
  let counter = 0;
  const nextVersion = (): string => `v${String(++counter)}`;
  for (const [path, content] of initial) store.set(path, { content, version: nextVersion() });
  const size = (content: string): number => Buffer.byteLength(content);
  const usage = (): { bytes: number; files: number } => ({ bytes: [...store.values()].reduce((sum, file) => sum + size(file.content), 0), files: store.size });

  return {
    limits: all,
    list: () => [...store.entries()].sort(([a], [b]) => byteOrder(a, b)).map(([path, file]) => ({ path, sizeBytes: BigInt(size(file.content)) })),
    get: (path) => {
      if (!isValidMemoryPath(path)) invalidFile('path-invalid');
      const file = store.get(path);
      if (file === undefined) throw agentsError(Code.NotFound, 'not-found', 'the resource does not exist');
      return { path, content: file.content, version: file.version };
    },
    put: (path, content, expected) => {
      // The order of the host: the expectation, the path, the NUL character, the file size, the directory rules.
      const create = expected.case === 'mustNotExist' && expected.value === true;
      if (!create && !(expected.case === 'version' && typeof expected.value === 'string' && expected.value !== '')) invalidField('expected');
      if (!isValidMemoryPath(path)) invalidFile('path-invalid');
      if (content.includes('\0')) invalidFile('content-nul');
      if (size(content) > all.maxFileBytes) limitReached('file-bytes');
      if (create) {
        if ([...store.keys()].some((other) => other.startsWith(`${path}/`))) invalidFile('path-is-directory');
        const parts = path.split('/');
        for (let i = 2; i < parts.length; i += 1) if (store.has(parts.slice(0, i).join('/'))) invalidFile('path-under-file');
      }
      // The apply: the conflict first, then the store totals. A total refuses only a change that makes it larger.
      const current = store.get(path);
      if (create ? current !== undefined : current?.version !== expected.value) conflict();
      const before = usage();
      const after = { bytes: before.bytes - (current === undefined ? 0 : size(current.content)) + size(content), files: before.files + (current === undefined ? 1 : 0) };
      if (after.bytes > all.maxStoreBytes && after.bytes > before.bytes) limitReached('store-bytes');
      if (after.files > all.maxStoreFiles && after.files > before.files) limitReached('store-files');
      store.set(path, { content, version: nextVersion() });
    },
    delete: (path, version) => {
      if (version === '') invalidField('version');
      if (!isValidMemoryPath(path)) invalidFile('path-invalid');
      if (store.get(path)?.version !== version) conflict();
      store.delete(path);
    },
    edit: (path, content) => {
      store.set(path, { content, version: nextVersion() });
    },
    remove: (path) => {
      store.delete(path);
    },
    files: () => [...store.entries()].sort(([a], [b]) => byteOrder(a, b)).map(([path, file]) => ({ path, content: file.content, version: file.version })),
  };
}
