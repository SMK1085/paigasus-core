// SPDX-License-Identifier: Apache-2.0
//
// The operator side of the e2e agent host (SMA-799 Task 12): two inboxes, one dead event, its runs and
// the approvals. The state MOVES, as the real host moves it:
//
//   - A replay sets the dead event to `pending`. The next `pendingReads` reads of GetInboxEvent answer
//     `pending`. The read after them answers `done` (or `dead` again with `secondDeath`), adds a run
//     and, unless `approvalAfterReplay` is false, one open approval.
//   - Only GetInboxEvent moves the state. Every other read agrees with the state of the moment.
//   - A decision closes an approval. A different decision on a closed approval is `approval-closed`.
//
// PRIVATE TEXT. The host strips each private field for an admin BY ACCESS, in the query
// (rs/crates/services/paigasus-agent-host/src/adapters/persistence/operator_store.rs): the content of
// an event, the output and the error of a run. The approval request is shown to the owner only. This
// file does the same in `eventContent`, `runView` and `pendingRow`, from records that hold SECRETS. So
// a page that leaks to an admin leaks a text that the leak scan knows.
//
// No `server-only` import and no `lib/` import: the worker of Playwright has no vitest stub.
import { Code } from '@connectrpc/connect';
import {
  agentsError,
  ApprovalState,
  createFakeMemory,
  createFakeTimers,
  EventDeadReason,
  InboxAccess,
  InboxEventStatus,
  PendingApprovalHidden,
  TimerListFilter,
  timerFor,
  type FakeAgentsHandlers,
  type FakeMemory,
  type FakeTimers,
  type FakeTimerSeed,
} from '@paigasus/console-core/testing';
import { agentId, agentPrn, INBOX_PRINCIPAL_PRN, ORG_ID, ORG_PRN, PRINCIPAL_PRN } from './ids';

/** The two inboxes. Inbox A holds the dead event. Inbox B only holds an approval. */
export const INBOX_A_ID = '0190a1f1-0000-7000-8000-00000000b001';
export const INBOX_B_ID = '0190a1f1-0000-7000-8000-00000000b002';
export const inboxPrnOf = (id: string): string => `prn:pgs:agents::${ORG_ID}:inbox/${id}`;
export const INBOX_A_PRN = inboxPrnOf(INBOX_A_ID);
export const INBOX_B_PRN = inboxPrnOf(INBOX_B_ID);
export const INBOX_A_AGENT_INDEX = 2;
export const INBOX_B_AGENT_INDEX = 3;
export const INBOX_A_AGENT_NAME = 'agent-02';
export const INBOX_B_AGENT_NAME = 'agent-03';

export const EVENT_ID = '0190a1f2-0000-7000-8000-00000000c001';
/** The approval of inbox A that exists before the replay (option `existingApproval`). */
export const EXISTING_APPROVAL_ID = '0190a1f3-0000-7000-8000-00000000d001';
/** The approval that the run of the replay creates. */
export const NEW_APPROVAL_ID = '0190a1f3-0000-7000-8000-00000000d002';
/** The approval of inbox B (option `inboxBApproval`). */
export const B_APPROVAL_ID = '0190a1f3-0000-7000-8000-00000000d003';

/** A name with no space, for the layout test (the options `longText`). */
export const LONG_WORD = `long-${'w'.repeat(115)}`;

/**
 * The private texts. Each one has characters that HTML, JSON and a URL write in another way: `<`, `>`,
 * `&`, `'` and a letter with an accent. The body is JSON, so its text has no `"`.
 */
export const SECRETS = {
  subject: `SECRET-SUBJECT-${'a1'}-<b>&'-é`,
  body: `SECRET-BODY-${'b2'}-<i>&'-é`,
  lastError: `SECRET-LASTERROR-${'c3'}-<u>&'-é`,
  runOutput: `SECRET-RUNOUTPUT-${'d4'}-<s>&'-é`,
  runError: `SECRET-RUNERROR-${'e5'}-<q>&'-é`,
  approvalTool: `secret-tool-${'f6'}-<t>`,
  approvalPrompt: `SECRET-PROMPT-${'g7'}-<p>&'-é`,
  approvalArgs: `SECRET-ARGS-${'h8'}-<a>&'-é`,
  // The note of a timer and the failure text of a failed timer (SMA-963): private to the owner.
  timerNote: `SECRET-TIMERNOTE-${'k1'}-<n>&'-é`,
  timerFailure: `SECRET-TIMERFAILURE-${'m2'}-<f>&'-é`,
} as const;

/** The timers of inbox A (SMA-963). The schedule is active, the follow-up is paused, the third timer failed. */
export const TIMER_SCHEDULE_ID = '0190a1f4-0000-7000-8000-00000000e001';
export const TIMER_FOLLOW_UP_ID = '0190a1f4-0000-7000-8000-00000000e002';
export const TIMER_FAILED_ID = '0190a1f4-0000-7000-8000-00000000e003';
/** The start clock of the fake timers: 2026-12-21T08:00Z. */
export const TIMERS_NOW = 1797840000n;
/** The follow-up is due far in the future, so the console (it uses the real clock) never reads it as past. */
const FOLLOW_UP_DUE = 4070908800n;

/** The timers of inbox A, when a test sets no `timers`. */
export const DEFAULT_TIMERS: readonly FakeTimerSeed[] = [
  {
    timerId: TIMER_SCHEDULE_ID,
    kind: 'schedule',
    createdAt: 1797800000n,
    scheduledAt: 1797926400n,
    cron: '0 9 * * 1-5',
    tz: 'Europe/Berlin',
    slots: [1797926400n, 1798012800n],
    note: SECRETS.timerNote,
  },
  { timerId: TIMER_FOLLOW_UP_ID, kind: 'follow-up', status: 'paused', createdAt: 1797810000n, scheduledAt: FOLLOW_UP_DUE },
  {
    timerId: TIMER_FAILED_ID,
    kind: 'follow-up',
    status: 'failed',
    createdAt: 1797820000n,
    scheduledAt: 1797830000n,
    fireAttempts: 10,
    failure: SECRETS.timerFailure,
  },
];

/**
 * The private text of a memory file. It is NOT a member of `SECRETS`: the content of a file never goes into a page.
 * It arrives only in the result of a Server Action, when the owner opens the file. The owner walk of the leak scan
 * needs it in an action result. The admin walks need it nowhere.
 */
export const MEMORY_SECRET = `SECRET-MEMORY-${'j9'}-<m>&'-é`;

/** The files of inbox A, when a test sets no `memory`. */
export const MEMORY_FILES: readonly (readonly [path: string, content: string])[] = [
  ['/notes/todo.md', `Check the open tickets. ${MEMORY_SECRET}\n`],
  ['/profile.md', 'The customer prefers email.\n'],
];

export type OpsOptions = {
  /** `admin`: the caller administers the org and owns no inbox: no private field, no decision. Default `owner`. */
  readonly role?: 'owner' | 'admin';
  /** The event died because the screen stopped it. */
  readonly screened?: boolean;
  /** The agent of inbox A is archived. */
  readonly archived?: boolean;
  /** An open approval of inbox A exists before the replay. */
  readonly existingApproval?: boolean;
  /** A replay of an event of that thread ends the existing approval: the host wants the confirmation of the owner. */
  readonly replayEndsApproval?: boolean;
  /** An open approval waits in inbox B. */
  readonly inboxBApproval?: boolean;
  /** The replay answers `waiting_on_approval`, and the pending event says so. */
  readonly waitingOnApproval?: boolean;
  /** The replayed event dies again. */
  readonly secondDeath?: boolean;
  /** The run of the replay creates one open approval in inbox A. Default: true, except with `secondDeath`. */
  readonly approvalAfterReplay?: boolean;
  /** How many reads of GetInboxEvent answer `pending` after a replay. Default 2. A big number: never ends. */
  readonly pendingReads?: number;
  /** The status word of the newest run. A test plants a word here to see it in an action response. */
  readonly runStatus?: string;
  /** Long words with no space in each table. */
  readonly longText?: boolean;
  /**
   * A host that sends private fields to an administrator, which the real host never does. The console must strip them
   * itself, with its own rule (lib/operator-view.ts). A test with this option proves that second layer alone.
   */
  readonly leaky?: boolean;
  /** The time that each GetInboxEvent stays in the host, in milliseconds. Default 60. A test makes it long to hold a read open. */
  readonly readDelayMs?: number;
  /** A text that is added to the subject, the last error and the approval prompt: the leak scan plants a needle with it. */
  readonly plant?: string;
  /** The memory files of inbox A, as `[path, content]`. Default: `MEMORY_FILES`. */
  readonly memory?: readonly (readonly [path: string, content: string])[];
  /** A run of inbox A is active now: the list and each file say so. */
  readonly runActive?: boolean;
  /**
   * The token of the owner comes from an approver client of the host. GetOperatedInbox then sets
   * `callerCanApprove`. `false`: the host hides each approval with APPROVER_CLIENT_REQUIRED, as the real host does.
   * Default: not set, as an older host that does not know the field.
   */
  readonly approverClient?: boolean;
  /** The timers of inbox A. Default: `DEFAULT_TIMERS`. */
  readonly timers?: readonly FakeTimerSeed[];
};

export type OpsCall = { readonly method: string; readonly at: number; readonly detail?: string };

/** One held call. `arrived` resolves when the call is in the host. `release()` lets the host answer. */
export type Gate = { readonly arrived: Promise<void>; release(): void };

type ApprovalRecord = { readonly id: string; readonly inbox: 'A' | 'B'; state: 'open' | 'decided' | 'ended'; decision?: number };

export type Ops = {
  readonly options: OpsOptions;
  /** The files of inbox A, with the rules of the host (fake-memory.ts). A test reads `files()` to see what the host stored. */
  readonly memory: FakeMemory;
  /** The timers of inbox A, with the rules of the host (fake-timers.ts). A test fires a timer or moves the clock here. */
  readonly timers: FakeTimers;
  /** A run changes a file: it creates or replaces it with a new version, and no rule applies. */
  runEdit(path: string, content: string): void;
  /** The caller becomes an administrator or the owner, from the next call on. The page that is open keeps the access it got. */
  setRole(role: 'owner' | 'admin'): void;
  /** While true, ListMemoryFiles answers `unavailable`. A test sets it to make a section error on the next render. */
  memoryListFails: boolean;
  /** The next page tokens that ListTimers answers, one for each call, in order. An empty queue answers no token. */
  readonly timerPageTokens: string[];
  /** What GetMemoryFile sent, as the host side saw it: a test checks that a leaky host did send the text. */
  readonly memoryReplies: { path: string; content: string }[];
  /** The handlers of this world: the OperatorService RPCs and the two pending-approval RPCs. */
  handlers: FakeAgentsHandlers;
  /** Every call of the operator side, in order, with the time of its arrival. */
  readonly log: OpsCall[];
  /**
   * The most GetInboxEvent calls that were in the host at the same time. Next runs the Server Actions of one page
   * one after the other, so a page cannot raise this number above 1. Use the `hold('read')` gate and the log to see an overlap.
   */
  maxConcurrentReads: number;
  /** The status of the event now, and the number of replays so far. */
  readonly state: { status: InboxEventStatus; replays: number };
  /** Holds each call of this kind, from now on, until `release()`. `useWorld` releases it at the end of the test. */
  hold(kind: 'replay' | 'decide' | 'read' | 'memory' | 'timer' | 'timer-list'): Gate;
  /** Every held call is released. */
  releaseAll(): void;
  calls(method: string): readonly OpsCall[];
  approvalState(id: string): ApprovalRecord['state'] | undefined;
};

const T0 = { seconds: 1_788_000_000n, nanos: 0 };
const T1 = { seconds: 1_788_000_600n, nanos: 0 };
const FAR = { seconds: 4_102_444_800n, nanos: 0 };

const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

export function createOps(options: OpsOptions = {}): Ops {
  let owner = options.role !== 'admin';
  let access = owner ? InboxAccess.OWNER : InboxAccess.ADMIN;
  // What the host puts into the private fields. The real host sends them to the owner only; `leaky` breaks that on purpose.
  let sendsPrivate = owner || options.leaky === true;
  const memory = createFakeMemory(options.memory ?? MEMORY_FILES);
  const timers = createFakeTimers(options.timers ?? DEFAULT_TIMERS, TIMERS_NOW);
  const state = { status: InboxEventStatus.DEAD as InboxEventStatus, replays: 0 };
  let reads = 0;
  let active = 0;
  const approvals: ApprovalRecord[] = [];
  if (options.existingApproval === true || options.replayEndsApproval === true) approvals.push({ id: EXISTING_APPROVAL_ID, inbox: 'A', state: 'open' });
  if (options.inboxBApproval === true) approvals.push({ id: B_APPROVAL_ID, inbox: 'B', state: 'open' });
  const gates = new Map<string, { release(): void; promise: Promise<void>; arrive(): void; held: boolean }>();
  const ops: Ops = {
    options,
    memory,
    timers,
    runEdit: (path, content) => {
      memory.edit(path, content);
    },
    setRole: (role) => {
      owner = role === 'owner';
      access = owner ? InboxAccess.OWNER : InboxAccess.ADMIN;
      sendsPrivate = owner || options.leaky === true;
    },
    memoryListFails: false,
    timerPageTokens: [],
    memoryReplies: [],
    handlers: {},
    log: [],
    maxConcurrentReads: 0,
    state,
    hold(kind) {
      let release: () => void = () => undefined;
      let arrive: () => void = () => undefined;
      const promise = new Promise<void>((resolve) => {
        release = resolve;
      });
      const arrived = new Promise<void>((resolve) => {
        arrive = resolve;
      });
      const gate = { promise, release, arrive, held: true };
      gates.set(kind, gate);
      return {
        arrived,
        release: () => {
          gate.held = false;
          release();
        },
      };
    },
    releaseAll() {
      for (const gate of gates.values()) {
        gate.held = false;
        gate.release();
      }
    },
    calls: (method) => ops.log.filter((call) => call.method === method),
    approvalState: (id) => approvals.find((entry) => entry.id === id)?.state,
  };
  const note = (method: string, detail?: string): void => {
    ops.log.push({ method, at: Date.now(), ...(detail === undefined ? {} : { detail }) });
  };
  const waitAtGate = async (kind: 'replay' | 'decide' | 'read' | 'memory' | 'timer' | 'timer-list'): Promise<void> => {
    const gate = gates.get(kind);
    if (gate === undefined || !gate.held) return;
    gate.arrive();
    await gate.promise;
  };

  const longText = options.longText === true;
  const plant = options.plant === undefined ? '' : ` ${options.plant}`;
  const agentNameOf = (inbox: 'A' | 'B'): string => (longText ? `${inbox === 'A' ? 'A' : 'B'}-${LONG_WORD}` : inbox === 'A' ? INBOX_A_AGENT_NAME : INBOX_B_AGENT_NAME);
  const inboxOf = (prn: string): 'A' | 'B' | null => (prn === INBOX_A_PRN ? 'A' : prn === INBOX_B_PRN ? 'B' : null);
  const prnOf = (inbox: 'A' | 'B'): string => (inbox === 'A' ? INBOX_A_PRN : INBOX_B_PRN);
  const open = (entry: ApprovalRecord): boolean => entry.state === 'open';
  const openIn = (inbox: 'A' | 'B'): number => approvals.filter((entry) => entry.inbox === inbox && open(entry)).length;
  const forbidden = (): Error => agentsError(Code.PermissionDenied, 'forbidden');
  const deadReasonNow = (): EventDeadReason => (state.replays === 0 && options.screened === true ? EventDeadReason.SCREENED : EventDeadReason.MAX_ATTEMPTS);

  const event = (): Record<string, unknown> => ({
    eventId: EVENT_ID,
    type: longText ? `type-${LONG_WORD}` : 'ticket.created',
    source: longText ? `source-${LONG_WORD}` : 'e2e-source',
    receivedAt: T0,
    status: state.status,
    // A replay starts the count again.
    attempts: state.replays === 0 ? 5 : 0,
    deadReason: state.status === InboxEventStatus.DEAD ? deadReasonNow() : EventDeadReason.UNSPECIFIED,
    waitingOnApproval: options.waitingOnApproval === true && state.status === InboxEventStatus.PENDING,
    replayCount: state.replays,
    ...(state.replays > 0 ? { replayedAt: T1, replayedBy: PRINCIPAL_PRN } : {}),
  });
  /** Four private columns: NULL unless the caller is the owner. */
  const eventContent = (): Record<string, unknown> | undefined =>
    sendsPrivate ? { subject: `${SECRETS.subject}${plant}`, dataJson: JSON.stringify({ ticket: SECRETS.body }), dataTruncated: false, lastError: `${SECRETS.lastError}${plant}` } : undefined;

  const failedRun = { runId: '0190a1f4-0000-7000-8000-00000000e001', status: 'failed', errorClass: 'deterministic', startedAt: T0, finishedAt: T0 };
  const runs: Record<string, unknown>[] = [failedRun];
  const runView = (run: Record<string, unknown>, privateOut: string, privateErr: string): Record<string, unknown> => ({
    ...run,
    inboxPrn: INBOX_A_PRN,
    report: '',
    inputTokens: 120n,
    outputTokens: 30n,
    access,
    // The two private columns of a run: NULL unless the caller is the owner.
    ...(sendsPrivate ? { finalOutput: privateOut, error: privateErr } : {}),
  });
  const runViews = (): Record<string, unknown>[] =>
    runs.map((run) => runView(run, run === failedRun ? 'none' : SECRETS.runOutput, run['status'] === 'failed' ? `${SECRETS.runError}${longText ? LONG_WORD : ''}` : ''));
  const newestStatus = (): void => {
    if (options.runStatus !== undefined && runs[0] !== undefined) runs[0] = { ...runs[0], status: options.runStatus };
  };

  const approvalFor = (entry: ApprovalRecord): Record<string, unknown> => ({
    deferralId: `0190a1f3-0000-7000-8000-0000000000${entry.id.slice(-2)}`,
    tool: `${SECRETS.approvalTool}${longText ? LONG_WORD : ''}`,
    prompt: `${SECRETS.approvalPrompt}${plant}`,
    displayArgs: JSON.stringify({ args: SECRETS.approvalArgs }),
    argsHash: 'ab'.repeat(32),
    expiresAt: FAR,
    state: entry.state === 'open' ? ApprovalState.OPEN : ApprovalState.DECIDED,
    agentName: agentNameOf(entry.inbox),
    inboxPrn: prnOf(entry.inbox),
    ...(entry.decision === undefined ? {} : { decision: entry.decision }),
  });
  /** The host sends the approval to the owner only. An admin gets the row and `hidden`. */
  const pendingRow = (entry: ApprovalRecord): Record<string, unknown> => ({
    approvalId: entry.id,
    inboxPrn: prnOf(entry.inbox),
    agentName: agentNameOf(entry.inbox),
    createdAt: T0,
    expiresAt: FAR,
    access,
    ...(!sendsPrivate
      ? { hidden: PendingApprovalHidden.NOT_OWNER }
      : owner && options.approverClient === false
        ? { hidden: PendingApprovalHidden.APPROVER_CLIENT_REQUIRED }
        : { approval: approvalFor(entry) }),
  });
  const operated = (inbox: 'A' | 'B'): Record<string, unknown> => ({
    inboxPrn: prnOf(inbox),
    agentPrn: agentPrn(agentId(inbox === 'A' ? INBOX_A_AGENT_INDEX : INBOX_B_AGENT_INDEX)),
    agentName: agentNameOf(inbox),
    // The principal of the inbox is the owner. An administrator is not that principal.
    principalPrn: owner ? PRINCIPAL_PRN : INBOX_PRINCIPAL_PRN,
    access,
    deadEvents: inbox === 'A' && state.status === InboxEventStatus.DEAD ? 1n : 0n,
    openApprovals: BigInt(openIn(inbox)),
    agentArchived: inbox === 'A' && options.archived === true,
  });
  const needsAttention = (inbox: 'A' | 'B'): boolean => Number(operated(inbox)['deadEvents']) > 0 || openIn(inbox) > 0;

  // ---- the moves of the state ----
  const pendingReads = options.pendingReads ?? 2;
  const finishRun = (): void => {
    const died = options.secondDeath === true;
    state.status = died ? InboxEventStatus.DEAD : InboxEventStatus.DONE;
    runs.unshift({
      runId: died ? '0190a1f4-0000-7000-8000-00000000e003' : '0190a1f4-0000-7000-8000-00000000e002',
      status: died ? 'failed' : 'deferred',
      errorClass: died ? 'deterministic' : '',
      startedAt: T1,
      finishedAt: T1,
    });
    newestStatus();
    const adds = options.approvalAfterReplay ?? !died;
    if (adds && !died) approvals.push({ id: NEW_APPROVAL_ID, inbox: 'A', state: 'open' });
  };

  const memoryInbox = (inboxPrn: string): void => {
    if (inboxPrn !== INBOX_A_PRN) throw forbidden();
  };
  const enter = (): void => {
    active += 1;
    ops.maxConcurrentReads = Math.max(ops.maxConcurrentReads, active);
  };
  const leave = (): void => {
    active -= 1;
  };
  const changeTimer = async (
    method: string,
    inboxPrn: string,
    timerId: string,
    change: (id: string) => ReturnType<FakeTimers['pause']>,
  ): Promise<{ timer: ReturnType<FakeTimers['pause']>; access: InboxAccess }> => {
    note(method, timerId);
    await waitAtGate('timer');
    memoryInbox(inboxPrn);
    if (options.archived === true) throw agentsError(Code.FailedPrecondition, 'agent-archived');
    return { timer: timerFor(change(timerId), access, options.leaky === true), access };
  };
  const handlers: FakeAgentsHandlers = {
    listOperatedInboxes: (req) => {
      note('ListOperatedInboxes');
      if (req.orgPrn !== ORG_PRN) return { inboxes: [] };
      const inboxes = (['A', 'B'] as const).filter((inbox) => (!req.needsAttention || needsAttention(inbox)) && (req.agentPrn === undefined || req.agentPrn === operated(inbox)['agentPrn']));
      return { inboxes: inboxes.map((inbox) => operated(inbox)) };
    },
    getOperatedInbox: (req) => {
      note('GetOperatedInbox');
      const inbox = inboxOf(req.inboxPrn);
      if (inbox === null) throw forbidden();
      // The real host: only the owner with a token of an approver client can approve. An admin never can.
      return { inbox: operated(inbox), ...(options.approverClient === undefined ? {} : { callerCanApprove: owner && options.approverClient }) };
    },
    listInboxEvents: (req) => {
      note('ListInboxEvents');
      if (req.inboxPrn !== INBOX_A_PRN && req.inboxPrn !== INBOX_B_PRN) throw forbidden();
      const here = req.inboxPrn === INBOX_A_PRN;
      const wanted = here && (req.status === InboxEventStatus.UNSPECIFIED || req.status === state.status);
      return { events: wanted ? [event()] : [], access: access };
    },
    getInboxEvent: async (req) => {
      note('GetInboxEvent');
      enter();
      try {
        // A short stay in the host (60 ms by default), so that two reads that overlap in time raise `maxConcurrentReads` above 1.
        await sleep(options.readDelayMs ?? 60);
        await waitAtGate('read');
        if (req.inboxPrn !== INBOX_A_PRN) throw forbidden();
        if (req.eventId !== EVENT_ID) throw agentsError(Code.NotFound, 'not-found');
        if (state.status === InboxEventStatus.PENDING && (reads += 1) > pendingReads) finishRun();
        return { event: event(), access: access, content: eventContent(), runs: runViews() };
      } finally {
        leave();
      }
    },
    listRuns: (req) => {
      note('ListRuns');
      if (req.scope.case !== 'inboxPrn' || (req.scope.value !== INBOX_A_PRN && req.scope.value !== INBOX_B_PRN)) throw forbidden();
      return { runs: req.scope.value === INBOX_A_PRN ? runViews() : [] };
    },
    listPendingApprovals: (req) => {
      note('ListPendingApprovals');
      if (req.orgPrn !== ORG_PRN) return { approvals: [] };
      return { approvals: approvals.filter((entry) => open(entry) && (req.inboxPrn === undefined || req.inboxPrn === prnOf(entry.inbox))).map((entry) => pendingRow(entry)) };
    },
    replayInboxEvent: async (req) => {
      note('ReplayInboxEvent', `confirm=${String(req.confirmEndApproval)}`);
      await waitAtGate('replay');
      if (req.inboxPrn !== INBOX_A_PRN) throw forbidden();
      if (req.eventId !== EVENT_ID) throw agentsError(Code.NotFound, 'not-found');
      // The host checks the agent first: an archived agent has no replay, whatever the state of the event.
      if (options.archived === true) throw agentsError(Code.FailedPrecondition, 'agent-archived');
      if (state.status !== InboxEventStatus.DEAD) throw agentsError(Code.FailedPrecondition, 'event-not-dead');
      const existing = approvals.find((entry) => entry.id === EXISTING_APPROVAL_ID && open(entry));
      if (options.replayEndsApproval === true && existing !== undefined) {
        // Only the owner can confirm. The flag counts for the owner only.
        if (!owner || !req.confirmEndApproval) throw agentsError(Code.FailedPrecondition, 'replay-ends-approval');
        existing.state = 'ended';
      }
      state.status = InboxEventStatus.PENDING;
      state.replays += 1;
      reads = 0;
      return { event: event(), waitingOnApproval: options.waitingOnApproval === true };
    },
    // The memory of inbox A. The order of a write is the one of the host: the access, the archive, then the rules of
    // the file (fake-memory.ts). A held write waits BEFORE the host acts.
    listMemoryFiles: (req) => {
      note('ListMemoryFiles');
      memoryInbox(req.inboxPrn);
      if (ops.memoryListFails) throw agentsError(Code.Unavailable, 'unavailable');
      return { files: memory.list(), access, runActive: options.runActive === true, maxFileBytes: BigInt(memory.limits.maxFileBytes) };
    },
    getMemoryFile: (req) => {
      note('GetMemoryFile');
      memoryInbox(req.inboxPrn);
      // The real host answers Forbidden to a plain administrator before it looks at the path (memory.rs, get_memory).
      // `leaky` breaks that on purpose.
      if (!sendsPrivate) throw forbidden();
      const file = memory.get(req.path);
      const header = { access, runActive: options.runActive === true, maxFileBytes: BigInt(memory.limits.maxFileBytes) };
      ops.memoryReplies.push({ path: file.path, content: file.content });
      return { ...file, ...header };
    },
    putMemoryFile: async (req) => {
      note('PutMemoryFile');
      await waitAtGate('memory');
      memoryInbox(req.inboxPrn);
      if (!owner) throw forbidden();
      if (options.archived === true) throw agentsError(Code.FailedPrecondition, 'agent-archived');
      memory.put(req.path, req.content, req.expected);
      return {};
    },
    deleteMemoryFile: async (req) => {
      note('DeleteMemoryFile');
      await waitAtGate('memory');
      memoryInbox(req.inboxPrn);
      if (!owner) throw forbidden();
      if (options.archived === true) throw agentsError(Code.FailedPrecondition, 'agent-archived');
      memory.delete(req.path, req.version);
      return {};
    },
    // The timers of inbox A. The order of a write is the one of the host: the access, the archive, then the rules of
    // the timer (fake-timers.ts). A held write waits BEFORE the host acts. An admin may change a timer, as the owner may.
    listTimers: async (req) => {
      note('ListTimers');
      await waitAtGate('timer-list');
      memoryInbox(req.inboxPrn);
      const rows = timers.list(req.filter === TimerListFilter.FAILED ? 'failed' : 'live').map((timer) => timerFor(timer, access, options.leaky === true));
      return { timers: rows, nextPageToken: ops.timerPageTokens.shift() ?? '', access };
    },
    pauseTimer: async (req) => changeTimer('PauseTimer', req.inboxPrn, req.timerId, (id) => timers.pause(id)),
    resumeTimer: async (req) => changeTimer('ResumeTimer', req.inboxPrn, req.timerId, (id) => timers.resume(id)),
    cancelTimer: async (req) => changeTimer('CancelTimer', req.inboxPrn, req.timerId, (id) => timers.cancel(id)),
    decidePendingApproval: async (req) => {
      note('DecidePendingApproval', `${req.approvalId}:${String(req.decision)}`);
      await waitAtGate('decide');
      const entry = approvals.find((candidate) => candidate.id === req.approvalId);
      // The real host refuses a token that is not from an approver client before it records anything.
      // It gives the same PermissionDenied as a non-owner. An absent option keeps the default: approve.
      if (!owner || options.approverClient === false) throw agentsError(Code.PermissionDenied, 'approval-forbidden');
      if (entry === undefined || req.inboxPrn !== prnOf(entry.inbox)) throw agentsError(Code.NotFound, 'approval-not-found');
      if (entry.state === 'ended' || (entry.state === 'decided' && entry.decision !== req.decision)) throw agentsError(Code.FailedPrecondition, 'approval-closed');
      entry.state = 'decided';
      entry.decision = req.decision;
      return { approval: { ...approvalFor(entry), decidedAt: T1 } };
    },
  };
  ops.handlers = handlers;
  return ops;
}
