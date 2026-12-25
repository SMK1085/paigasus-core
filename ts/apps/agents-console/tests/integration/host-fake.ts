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
import {
  agentsError,
  createFakeMemory,
  createFakeTimers,
  InboxAccess,
  timerFor,
  TimerListFilter,
  type FakeAgentsHandlers,
  type FakeMemory,
  type FakeTimers,
  type FakeTimerSeed,
} from '@paigasus/console-core/testing';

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
  /** The timers, by inbox. The fake keeps them in its own copy (fake-timers.ts). */
  readonly timers?: readonly { readonly inboxPrn: string; readonly seed: FakeTimerSeed }[];
  /** The clock of the fake timers, in seconds. Default 1767225600n (2026-01-01). */
  readonly now?: bigint;
  /** The host sends the note and the failure text to every access, as a leaky host would. */
  readonly leakyTimers?: boolean;
  /** A run of the inbox is active now. Default false. */
  readonly runActive?: boolean;
  /** The limits that the host reports and enforces (fake-memory.ts). The defaults are those of the host. */
  readonly maxFileBytes?: number;
  readonly maxStoreBytes?: number;
  readonly maxStoreFiles?: number;
};

const SEES_PRIVATE: readonly number[] = [InboxAccess.OWNER, InboxAccess.ADMIN_SERVICE_ACCOUNT];

const attentionNeeded = (inbox: Row): boolean => Number(inbox['deadEvents'] ?? 0) > 0 || Number(inbox['openApprovals'] ?? 0) > 0;

/** The OperatorService reads and ListPendingApprovals, with the behaviour of the host. */
export function operatorHost(data: HostData): FakeAgentsHandlers {
  const inboxes = data.inboxes ?? [];
  const events = data.events ?? [];
  const runs = data.runs ?? [];
  const pending = data.pending ?? [];
  const inboxOf = (prn: string): Row => inboxes.find((inbox) => inbox['inboxPrn'] === prn) ?? forbidden();
  // The memory of each inbox, with the rules of the host (fake-memory.ts). A write of a test does not change `data`.
  const memories = new Map<string, FakeMemory>();
  const limits = { maxFileBytes: data.maxFileBytes, maxStoreBytes: data.maxStoreBytes, maxStoreFiles: data.maxStoreFiles };
  const memoryOf = (inboxPrn: string): FakeMemory => {
    let memory = memories.get(inboxPrn);
    if (memory === undefined) {
      const initial = (data.memory ?? []).filter((file) => file.inboxPrn === inboxPrn).map((file) => [file.path, file.content] as const);
      memory = createFakeMemory(initial, Object.fromEntries(Object.entries(limits).filter(([, value]) => value !== undefined)));
      memories.set(inboxPrn, memory);
    }
    return memory;
  };
  // The timers of each inbox, with the rules of the host (fake-timers.ts).
  const timerStores = new Map<string, FakeTimers>();
  const timersOf = (inboxPrn: string): FakeTimers => {
    let store = timerStores.get(inboxPrn);
    if (store === undefined) {
      store = createFakeTimers(
        (data.timers ?? []).filter((entry) => entry.inboxPrn === inboxPrn).map((entry) => entry.seed),
        data.now ?? 1767225600n,
      );
      timerStores.set(inboxPrn, store);
    }
    return store;
  };
  const leaky = data.leakyTimers ?? false;
  /** The order of the host for a timer change: access (any known access), then the archive. */
  const changeAccess = (inboxPrn: string): { timers: FakeTimers; access: InboxAccess } => {
    const inbox = inboxOf(inboxPrn);
    const access = Number(inbox['access']) as InboxAccess;
    if (access === InboxAccess.UNSPECIFIED) forbidden();
    if (inbox['agentArchived'] === true) throw agentsError(Code.FailedPrecondition, 'agent-archived');
    return { timers: timersOf(inboxPrn), access };
  };
  const runActive = data.runActive ?? false;
  /** The order of the host for a write: access, then the archive. The checks of the file are in fake-memory.ts. */
  const writeAccess = (inboxPrn: string): FakeMemory => {
    const inbox = inboxOf(inboxPrn);
    if (!SEES_PRIVATE.includes(Number(inbox['access']))) forbidden();
    if (inbox['agentArchived'] === true) throw agentsError(Code.FailedPrecondition, 'agent-archived');
    return memoryOf(inboxPrn);
  };
  return {
    listMemoryFiles: (req) => {
      const inbox = inboxOf(req.inboxPrn);
      const memory = memoryOf(req.inboxPrn);
      // The list never holds a content or a version, also for the owner.
      return { files: memory.list(), access: inbox['access'] as number, runActive, maxFileBytes: BigInt(memory.limits.maxFileBytes) };
    },
    getMemoryFile: (req) => {
      const inbox = inboxOf(req.inboxPrn);
      if (!SEES_PRIVATE.includes(Number(inbox['access']))) forbidden();
      const memory = memoryOf(req.inboxPrn);
      return { ...memory.get(req.path), access: inbox['access'] as number, runActive, maxFileBytes: BigInt(memory.limits.maxFileBytes) };
    },
    putMemoryFile: (req) => {
      writeAccess(req.inboxPrn).put(req.path, req.content, req.expected);
      return {};
    },
    deleteMemoryFile: (req) => {
      writeAccess(req.inboxPrn).delete(req.path, req.version);
      return {};
    },
    listTimers: (req) => {
      const inbox = inboxOf(req.inboxPrn);
      const access = Number(inbox['access']) as InboxAccess;
      const filter = req.filter === TimerListFilter.FAILED ? 'failed' : 'live';
      const page = pageOf(timersOf(req.inboxPrn).list(filter), 'timers', [req.inboxPrn, filter], req);
      return { timers: page.items.map((timer) => timerFor(timer, access, leaky)), nextPageToken: page.nextPageToken, access };
    },
    pauseTimer: (req) => {
      const { timers, access } = changeAccess(req.inboxPrn);
      return { timer: timerFor(timers.pause(req.timerId), access, leaky), access };
    },
    resumeTimer: (req) => {
      const { timers, access } = changeAccess(req.inboxPrn);
      return { timer: timerFor(timers.resume(req.timerId), access, leaky), access };
    },
    cancelTimer: (req) => {
      const { timers, access } = changeAccess(req.inboxPrn);
      return { timer: timerFor(timers.cancel(req.timerId), access, leaky), access };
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
