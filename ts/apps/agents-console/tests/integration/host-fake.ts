// SPDX-License-Identifier: Apache-2.0
//
// Handlers for the fake agent host that behave as the real host does (SMA-799, `lists.rs`, `cursor.rs`):
//   - A list filters on its request fields: `needsAttention`, `agentPrn`, `status`, `inboxPrn`.
//   - A page token is bound to the list, its ids and its filter. A token of another list, another id,
//     another filter or another spelling is `invalid-cursor`.
//   - An inbox that the data does not hold is `forbidden`, as the host answers it, so a caller cannot
//     probe for ids. An event of another inbox is NotFound.
// A test passes plain rows (the init shape of the proto messages) and gets handlers for `setHandlers`.
import { createHash } from 'node:crypto';
import { Code } from '@connectrpc/connect';
import { agentsError, InboxAccess, type FakeAgentsHandlers } from '@paigasus/console-core/testing';

type Row = Record<string, unknown>;

/** The page size when a request has none, and the largest page size, as `page_size_of` of the host. */
const DEFAULT_PAGE = 50;
const MAX_PAGE = 100;

const scopeOf = (list: string, parts: readonly string[]): string =>
  createHash('sha256')
    .update([list, ...parts].map((part) => `${part.length}:${part}`).join('|'))
    .digest('hex')
    .slice(0, 32);

/** One page of `rows`. The token is `v2.<scope>.<offset>`. Any other token is `invalid-cursor`. */
export function pageOf<T>(rows: readonly T[], list: string, scopeParts: readonly string[], req: { pageSize: number; pageToken: string }): { items: T[]; nextPageToken: string } {
  const scope = scopeOf(list, scopeParts);
  let offset = 0;
  if (req.pageToken !== '') {
    const match = /^v2\.([0-9a-f]{32})\.(0|[1-9][0-9]*)$/.exec(req.pageToken);
    if (match === null || match[1] !== scope) throw agentsError(Code.InvalidArgument, 'invalid-cursor');
    offset = Number(match[2]);
  }
  // The host refuses a page size over the maximum (`page_size_of`): it does not cap it.
  if (req.pageSize > MAX_PAGE) throw agentsError(Code.InvalidArgument, 'invalid-pagination');
  const size = req.pageSize === 0 ? DEFAULT_PAGE : req.pageSize;
  const items = rows.slice(offset, offset + size);
  const more = offset + size < rows.length;
  return { items, nextPageToken: more ? `v2.${scope}.${offset + size}` : '' };
}

/** The token that this fake writes for the page after `offset` rows of a list. A test uses it to build a token of another list. */
export function tokenOf(list: string, scopeParts: readonly string[], offset: number): string {
  return `v2.${scopeOf(list, scopeParts)}.${offset}`;
}

const forbidden = (): never => {
  throw agentsError(Code.PermissionDenied, 'forbidden');
};

export type HostData = {
  /** The inboxes of the caller, as OperatedInbox rows. */
  readonly inboxes?: readonly Row[];
  /** The events: the inbox PRN, the summary, and what GetInboxEvent adds. */
  readonly events?: readonly { readonly inboxPrn: string; readonly summary: Row; readonly content?: Row; readonly runs?: readonly Row[]; readonly access?: number }[];
  /** The runs of the inboxes. */
  readonly runs?: readonly Row[];
  /** The PendingApproval rows. */
  readonly pending?: readonly Row[];
  /** The memory files, by inbox. The fake keeps them in its own copy, so a write of a test does not change this list. */
  readonly memory?: readonly { readonly inboxPrn: string; readonly path: string; readonly content: string }[];
  /** A run of the inbox is active now. Default false. */
  readonly runActive?: boolean;
  /** The file size limit that the host reports and enforces, in UTF-8 bytes. Default 65 536. */
  readonly maxFileBytes?: number;
};

const SEES_PRIVATE: readonly number[] = [InboxAccess.OWNER, InboxAccess.ADMIN_SERVICE_ACCOUNT];
/** The path rule of `MemoryPath::parse` of the host, in short: `/a/b.md`, at most 8 segments, no dot segment. */
const VALID_PATH = /^(\/[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}){1,8}$/;
const invalidFile = (rule: string): never => {
  throw agentsError(Code.InvalidArgument, 'invalid-memory-file', 'the memory file is not valid', { rule });
};

const attentionNeeded = (inbox: Row): boolean => Number(inbox['deadEvents'] ?? 0) > 0 || Number(inbox['openApprovals'] ?? 0) > 0;

/** The OperatorService reads and ListPendingApprovals, with the behaviour of the host. */
export function operatorHost(data: HostData): FakeAgentsHandlers {
  const inboxes = data.inboxes ?? [];
  const events = data.events ?? [];
  const runs = data.runs ?? [];
  const pending = data.pending ?? [];
  const inboxOf = (prn: string): Row => inboxes.find((inbox) => inbox['inboxPrn'] === prn) ?? forbidden();
  // The memory of the fake: `<inbox>\n<path>` to the file. A version is `v<n>` and changes on every write.
  const files = new Map<string, { content: string; version: string }>();
  let counter = 0;
  const keyOf = (inboxPrn: string, path: string): string => `${inboxPrn}\n${path}`;
  for (const file of data.memory ?? []) files.set(keyOf(file.inboxPrn, file.path), { content: file.content, version: `v${String(++counter)}` });
  const filesOf = (inboxPrn: string): [string, { content: string; version: string }][] =>
    [...files.entries()].filter(([key]) => key.startsWith(`${inboxPrn}\n`)).map(([key, file]): [string, typeof file] => [key.slice(inboxPrn.length + 1), file]);
  const maxFileBytes = BigInt(data.maxFileBytes ?? 65_536);
  /** The write checks of the host, in its order: access, archive, expectation, path and content, limit. */
  const writeAccess = (inboxPrn: string): void => {
    const inbox = inboxOf(inboxPrn);
    if (!SEES_PRIVATE.includes(Number(inbox['access']))) forbidden();
    if (inbox['agentArchived'] === true) throw agentsError(Code.FailedPrecondition, 'agent-archived');
  };
  const checkPath = (inboxPrn: string, path: string, creating: boolean): void => {
    if (!VALID_PATH.test(path) || path.split('/').some((segment) => segment === '.' || segment === '..')) invalidFile('path-invalid');
    if (!creating) return;
    // The directory rule applies to a create only (`checked_put`).
    if (filesOf(inboxPrn).some(([other]) => other.startsWith(`${path}/`))) invalidFile('path-is-directory');
    const parts = path.split('/');
    for (let i = 2; i < parts.length; i += 1) if (files.has(keyOf(inboxPrn, parts.slice(0, i).join('/')))) invalidFile('path-under-file');
  };
  return {
    listMemoryFiles: (req) => {
      const inbox = inboxOf(req.inboxPrn);
      const sorted = filesOf(req.inboxPrn).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
      // The list never holds a content or a version, also for the owner.
      return {
        files: sorted.map(([path, file]) => ({ path, sizeBytes: BigInt(Buffer.byteLength(file.content)) })),
        access: inbox['access'] as number,
        runActive: data.runActive ?? false,
        maxFileBytes,
      };
    },
    getMemoryFile: (req) => {
      const inbox = inboxOf(req.inboxPrn);
      if (!SEES_PRIVATE.includes(Number(inbox['access']))) forbidden();
      const file = files.get(keyOf(req.inboxPrn, req.path));
      if (file === undefined) throw agentsError(Code.NotFound, 'not-found');
      return { path: req.path, content: file.content, version: file.version, access: inbox['access'] as number, runActive: data.runActive ?? false, maxFileBytes };
    },
    putMemoryFile: (req) => {
      writeAccess(req.inboxPrn);
      const expected = req.expected;
      if (expected.case === undefined || (expected.case === 'mustNotExist' && !expected.value) || (expected.case === 'version' && expected.value === '')) {
        throw agentsError(Code.InvalidArgument, 'invalid-agent-field', 'a field is not valid', { field: 'expected' });
      }
      const key = keyOf(req.inboxPrn, req.path);
      checkPath(req.inboxPrn, req.path, expected.case === 'mustNotExist');
      if (req.content.includes('\0')) invalidFile('content-nul');
      if (BigInt(Buffer.byteLength(req.content)) > maxFileBytes) throw agentsError(Code.FailedPrecondition, 'memory-limit-reached', 'a limit is reached', { limit: 'file-bytes' });
      const current = files.get(key);
      if (expected.case === 'mustNotExist' ? current !== undefined : current?.version !== expected.value) throw agentsError(Code.Aborted, 'memory-conflict');
      files.set(key, { content: req.content, version: `v${String(++counter)}` });
      return {};
    },
    deleteMemoryFile: (req) => {
      writeAccess(req.inboxPrn);
      if (req.version === '') throw agentsError(Code.InvalidArgument, 'invalid-agent-field', 'a field is not valid', { field: 'version' });
      checkPath(req.inboxPrn, req.path, false);
      const key = keyOf(req.inboxPrn, req.path);
      if (files.get(key)?.version !== req.version) throw agentsError(Code.Aborted, 'memory-conflict');
      files.delete(key);
      return {};
    },
    listOperatedInboxes: (req) => {
      const agentPrn = req.agentPrn ?? '';
      const rows = inboxes.filter((inbox) => (!req.needsAttention || attentionNeeded(inbox)) && (agentPrn === '' || inbox['agentPrn'] === agentPrn));
      const page = pageOf(rows, 'inboxes', [req.orgPrn, agentPrn, req.needsAttention ? 'attention' : 'all'], req);
      return { inboxes: page.items, nextPageToken: page.nextPageToken };
    },
    getOperatedInbox: (req) => ({ inbox: inboxOf(req.inboxPrn) }),
    listInboxEvents: (req) => {
      const inbox = inboxOf(req.inboxPrn);
      const rows = events.filter((event) => event.inboxPrn === req.inboxPrn && (Number(req.status) === 0 || Number(event.summary['status']) === Number(req.status))).map((event) => event.summary);
      const page = pageOf(rows, 'events', [req.inboxPrn, String(req.status)], req);
      return { events: page.items, nextPageToken: page.nextPageToken, access: inbox['access'] as number };
    },
    getInboxEvent: (req) => {
      const inbox = inboxOf(req.inboxPrn);
      const found = events.find((event) => event.inboxPrn === req.inboxPrn && event.summary['eventId'] === req.eventId);
      if (found === undefined) throw agentsError(Code.NotFound, 'not-found');
      return { event: found.summary, access: inbox['access'] as number, content: found.content, runs: found.runs?.slice(0, 20) ?? [] };
    },
    listRuns: (req) => {
      const scope = req.scope;
      if (scope.case === 'inboxPrn') inboxOf(scope.value);
      const key = scope.case === undefined ? '' : scope.value;
      const rows = runs.filter((entry) => (scope.case === 'inboxPrn' ? entry['inboxPrn'] === key : inboxes.some((inbox) => inbox['agentPrn'] === key && inbox['inboxPrn'] === entry['inboxPrn'])));
      const page = pageOf(rows, scope.case === 'agentPrn' ? 'runs-agent' : 'runs-inbox', [key], req);
      return { runs: page.items, nextPageToken: page.nextPageToken };
    },
    listPendingApprovals: (req) => {
      const inboxPrn = req.inboxPrn ?? '';
      const rows = pending.filter((entry) => inboxPrn === '' || entry['inboxPrn'] === inboxPrn);
      const page = pageOf(rows, 'approvals', [req.orgPrn, inboxPrn], req);
      return { approvals: page.items, nextPageToken: page.nextPageToken };
    },
  };
}
