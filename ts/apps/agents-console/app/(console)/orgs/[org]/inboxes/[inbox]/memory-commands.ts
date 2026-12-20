// SPDX-License-Identifier: Apache-2.0
//
// The commands behind the four memory actions (SMA-799 PR 3, Task 7). Each host call goes through
// callAgents, after a zod check: the input comes from the browser and can have any shape. A bad shape
// makes no host call and gives `forbidden`, as in a replay.
//
// CONTENT. The content goes to the host byte for byte: no trim, no normalization. Only a string that is
// not well-formed UTF-16 is refused here (`invalid`, rule null), because it cannot be encoded.
//
// PRIVACY. A result is fixed data. No path, content, version or host message is in a result or in a log
// line: callAgents logs the method and the reason only. An answer for an admin that holds a content is a
// leaky host: toMemoryFileView gives null for it and the action gives `forbidden`.
import 'server-only';
import { z } from 'zod';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors';
import type { OperatorServiceClient } from '@paigasus/sdk/agents';
import { callAgents } from '../../../../../../lib/agents';
import { toMemoryFileView, toMemoryListView } from '../../../../../../lib/operator-view';
import { canonicalInbox, resultUnknown } from './commands';
import type { MemoryDeleteResult, MemoryFailure, MemoryFileResult, MemoryLimitName, MemoryListResult, MemoryPutResult, MemoryRule } from './memory-state';

type Deps = { readonly operator: OperatorServiceClient };

const RULES: readonly MemoryRule[] = ['path-invalid', 'path-is-directory', 'path-under-file', 'content-nul'];
const LIMITS: readonly MemoryLimitName[] = ['file-bytes', 'store-bytes', 'store-files'];

/** A path longer than this cannot be a path of the host (256 bytes), so it makes no call. */
const MAX_PATH_CHARS = 1024;

const FORBIDDEN: MemoryFailure = { kind: 'forbidden' };
const INVALID_SHAPE: MemoryFailure = { kind: 'invalid', rule: null };

/** The host failure as fixed data. `rule` and `limit` pass only from the closed set. */
function failureOf(error: PaigasusError, write: boolean): MemoryFailure {
  if (error.presentation === 'relogin') return { kind: 'relogin' };
  switch (error.reason) {
    case ErrorReason.MEMORY_CONFLICT:
      return { kind: 'conflict' };
    case ErrorReason.AGENT_ARCHIVED:
      return { kind: 'archived' };
    case ErrorReason.NOT_FOUND:
      return { kind: 'not-found' };
    case ErrorReason.FORBIDDEN:
      return FORBIDDEN;
    case ErrorReason.INVALID_MEMORY_FILE: {
      const rule = RULES.find((value) => value === error.metadata['rule']) ?? null;
      return { kind: 'invalid', rule };
    }
    case ErrorReason.MEMORY_LIMIT_REACHED: {
      const limit = LIMITS.find((value) => value === error.metadata['limit']) ?? null;
      return { kind: 'limit', limit };
    }
    default:
      break;
  }
  if (error.transport.kind === 'grpc' && error.transport.codeName === 'NotFound') return { kind: 'not-found' };
  if (error.presentation === 'forbidden') return FORBIDDEN;
  // A read never gives `unknown-result`: nothing changed, so the page can only say that the host is unavailable.
  return { kind: write && resultUnknown(error) ? 'unknown-result' : 'unavailable', correlationId: error.correlationId };
}

const inboxField = z.unknown().transform((value, ctx) => {
  const inbox = canonicalInbox(value);
  if (inbox === null) {
    ctx.addIssue({ code: 'custom', message: 'inbox' });
    return z.NEVER;
  }
  return inbox;
});

const pathField = z.string();
const versionField = z.string().min(1);
const expectedField = z.discriminatedUnion('kind', [z.object({ kind: z.literal('absent') }), z.object({ kind: z.literal('version'), version: versionField })]);

const readInput = z.object({ inboxPrn: inboxField, path: pathField });
const putInput = z.object({ inboxPrn: inboxField, path: pathField, content: z.string(), expected: expectedField });
const deleteInput = z.object({ inboxPrn: inboxField, path: pathField, version: versionField });

/**
 * A string is well-formed when it holds no lone surrogate. With the `u` flag, a valid pair is one code
 * point, so `\p{Surrogate}` matches a lone one only. (`String.prototype.isWellFormed` is not in the
 * TypeScript lib of this app.)
 */
const wellFormed = (value: string): boolean => !/\p{Surrogate}/u.test(value);

/** A string that cannot be encoded as UTF-8, or that is too long for a path, makes no call. */
const pathRefused = (path: string): boolean => !wellFormed(path) || path.length > MAX_PATH_CHARS;

export async function listMemoryFiles(deps: Deps, inboxPrn: unknown): Promise<MemoryListResult> {
  const inbox = canonicalInbox(inboxPrn);
  if (inbox === null) return FORBIDDEN;
  const result = await callAgents('ListMemoryFiles', () => deps.operator.listMemoryFiles({ inboxPrn: inbox.prn }));
  if (!result.ok) return failureOf(result.error, false);
  return { kind: 'ok', list: toMemoryListView(result.value) };
}

export async function getMemoryFile(deps: Deps, inboxPrn: unknown, path: unknown): Promise<MemoryFileResult> {
  const parsed = readInput.safeParse({ inboxPrn, path });
  if (!parsed.success) return FORBIDDEN;
  if (pathRefused(parsed.data.path)) return INVALID_SHAPE;
  const result = await callAgents('GetMemoryFile', () => deps.operator.getMemoryFile({ inboxPrn: parsed.data.inboxPrn.prn, path: parsed.data.path }));
  if (!result.ok) return failureOf(result.error, false);
  const file = toMemoryFileView(result.value);
  // An answer with a content for a caller who may not read it: show nothing.
  if (file === null) return FORBIDDEN;
  return { kind: 'ok', file };
}

export async function putMemoryFile(deps: Deps, input: unknown): Promise<MemoryPutResult> {
  const parsed = putInput.safeParse(input);
  if (!parsed.success) return FORBIDDEN;
  const { path, content, expected } = parsed.data;
  if (pathRefused(path) || !wellFormed(content)) return INVALID_SHAPE;
  const inboxPrn = parsed.data.inboxPrn.prn;
  const put = await callAgents('PutMemoryFile', () =>
    deps.operator.putMemoryFile({
      inboxPrn,
      path,
      content,
      expected: expected.kind === 'absent' ? { case: 'mustNotExist', value: true } : { case: 'version', value: expected.version },
    }),
  );
  if (!put.ok) return failureOf(put.error, true);
  // The write is stored. The read gets the new version. A failed read is not a failed write.
  const read = await callAgents('GetMemoryFile', () => deps.operator.getMemoryFile({ inboxPrn, path }));
  if (!read.ok) return { kind: 'saved', file: null };
  const file = toMemoryFileView(read.value);
  return { kind: 'saved', file: file !== null && file.path === path ? file : null };
}

export async function deleteMemoryFile(deps: Deps, input: unknown): Promise<MemoryDeleteResult> {
  const parsed = deleteInput.safeParse(input);
  if (!parsed.success) return FORBIDDEN;
  if (pathRefused(parsed.data.path)) return INVALID_SHAPE;
  const { path, version } = parsed.data;
  const result = await callAgents('DeleteMemoryFile', () => deps.operator.deleteMemoryFile({ inboxPrn: parsed.data.inboxPrn.prn, path, version }));
  if (!result.ok) return failureOf(result.error, true);
  return { kind: 'deleted' };
}
