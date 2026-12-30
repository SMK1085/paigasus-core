// SPDX-License-Identifier: Apache-2.0
//
// The operator messages of the agent host as a page shows them: small plain objects.
//
// WHY A VIEW AND NOT THE MESSAGE. A page passes only the fields that it shows, so a private field that
// the host sends by mistake does not reach a component, and so not the HTML or the RSC payload. The
// server removes the private fields for an admin (spec A2). This file removes them a second time: it
// reads the private fields only when the ACCESS value of the answer says that the caller may see them.
// It never decides by an empty string. An owner with an empty field gets an empty field. An admin gets
// the text "Only the owner can see this", and no value, whatever the host sent.
import 'server-only';
import {
  EventDeadReason,
  InboxAccess,
  InboxEventStatus,
  PendingApprovalHidden,
  TimerKind,
  TimerStatus,
  type InboxEventContent,
  type GetMemoryFileResponse,
  type InboxEventSummary,
  type ListMemoryFilesResponse,
  type ListTimersResponse,
  type OperatedInbox,
  type OperatorRun,
  type OperatorTimer,
  type PendingApproval,
} from '@paigasus/sdk/agents';
import { toApprovalView, type ApprovalViewData } from '@paigasus/console-core';
import { phaseOf } from '@paigasus/ui';
import { parseInboxPrn } from './inbox-prn';
import { cutText } from './text';
import { timeOf, zonedTimeOf, type ZonedTime } from './time';

/** What the caller may read of the private fields of an inbox. */
export type PrivateState = 'visible' | 'owner-only' | 'unknown';

/** `owner` is true only for the inbox owner. The host decides: the page uses it to choose what it offers. */
export type AccessView = { readonly label: string; readonly privateState: PrivateState; readonly owner: boolean };

export function accessOf(access: InboxAccess): AccessView {
  switch (access) {
    case InboxAccess.OWNER:
      return { label: 'Owner', privateState: 'visible', owner: true };
    case InboxAccess.ADMIN:
      return { label: 'Administrator', privateState: 'owner-only', owner: false };
    case InboxAccess.ADMIN_SERVICE_ACCOUNT:
      return { label: 'Administrator of a service account', privateState: 'visible', owner: false };
    default:
      return { label: 'Unknown', privateState: 'unknown', owner: false };
  }
}

/** The ISO text of whole seconds (lib/time.ts), or null. */
export type TimeView = string | null;

export type EventStatusName = 'pending' | 'done' | 'dead' | 'unknown';

export type EventSummaryView = {
  readonly eventId: string;
  readonly type: string;
  readonly source: string;
  readonly receivedAt: TimeView;
  readonly status: EventStatusName;
  readonly attempts: number;
  /** The reason of a dead event: `unknown` when the host gives none. `null` for an event that is not dead. */
  readonly deadReason: string | null;
  /**
   * The event died because the screen stopped it. This is the STORED reason of the host, never a text.
   * The console makes no claim on tools from it: the host gives an attempt back on a shutdown and on a
   * host fault, also after a tool ran, so the attempts do not prove that no tool ran.
   */
  readonly screened: boolean;
  readonly waitingOnApproval: boolean;
  readonly replayCount: number;
  readonly replayedAt: TimeView;
  /** The PRN of the principal that replayed the event, or `''`. */
  readonly replayedBy: string;
};

const STATUS_NAME: Readonly<Record<number, EventStatusName>> = {
  [InboxEventStatus.PENDING]: 'pending',
  [InboxEventStatus.DONE]: 'done',
  [InboxEventStatus.DEAD]: 'dead',
};

function deadReasonText(reason: EventDeadReason): string {
  switch (reason) {
    case EventDeadReason.MAX_ATTEMPTS:
      return 'Maximum attempts reached';
    case EventDeadReason.SCREENED:
      return 'Stopped by the screen';
    default:
      return 'unknown';
  }
}

export function toEventSummary(event: InboxEventSummary): EventSummaryView {
  const status = STATUS_NAME[event.status] ?? 'unknown';
  return {
    eventId: event.eventId,
    type: event.type,
    source: event.source,
    receivedAt: timeOf(event.receivedAt),
    status,
    attempts: event.attempts,
    deadReason: status === 'dead' ? deadReasonText(event.deadReason) : null,
    screened: status === 'dead' && event.deadReason === EventDeadReason.SCREENED,
    waitingOnApproval: event.waitingOnApproval,
    replayCount: event.replayCount,
    replayedAt: timeOf(event.replayedAt),
    replayedBy: event.replayedBy,
  };
}

export type EventContentView = {
  readonly subject: string;
  /** The body as the host sent it: JSON text, text that is not JSON, or a cut body. Plain text only. */
  readonly dataJson: string;
  readonly dataTruncated: boolean;
  readonly lastError: string;
};

/** The content of an event, or null when the caller may not read it. A missing content is null too. */
export function toContentView(access: AccessView, content: InboxEventContent | undefined): EventContentView | null {
  if (access.privateState !== 'visible' || content === undefined) return null;
  return { subject: content.subject, dataJson: content.dataJson, dataTruncated: content.dataTruncated, lastError: content.lastError };
}

/** The most runs that the host returns for one event (`EVENT_RUNS_MAX` of the host). */
export const EVENT_RUNS_MAX = 20;

export type RunView = {
  readonly runId: string;
  readonly status: string;
  readonly report: string;
  readonly errorClass: string;
  readonly startedAt: TimeView;
  readonly finishedAt: TimeView;
  readonly inputTokens: string | null;
  readonly outputTokens: string | null;
  readonly privateState: PrivateState;
  /** `null` when the field is not readable, and when the host has no value. */
  readonly finalOutput: string | null;
  readonly error: string | null;
  /** True when `finalOutput` was cut at `maxText` characters. */
  readonly outputCut: boolean;
  /** True when `error` was cut at `maxText` characters. */
  readonly errorCut: boolean;
};

/**
 * The view of one run. The host has no size limit for `final_output` and `error`, and a list holds up to 50
 * runs, so the loader of a list passes `maxText`. The loader of one event passes none and shows all.
 */
export function toRunView(run: OperatorRun, options: { readonly maxText?: number } = {}): RunView {
  const { privateState } = accessOf(run.access);
  const visible = privateState === 'visible';
  const max = options.maxText;
  const limit = (value: string | undefined): { text: string | null; cut: boolean } => {
    if (!visible || value === undefined) return { text: null, cut: false };
    if (max === undefined) return { text: value, cut: false };
    const result = cutText(value, max);
    return { text: result.text, cut: result.cut };
  };
  const output = limit(run.finalOutput);
  const error = limit(run.error);
  return {
    runId: run.runId,
    status: run.status,
    report: run.report,
    errorClass: run.errorClass,
    startedAt: timeOf(run.startedAt),
    finishedAt: timeOf(run.finishedAt),
    inputTokens: run.inputTokens === undefined ? null : String(run.inputTokens),
    outputTokens: run.outputTokens === undefined ? null : String(run.outputTokens),
    privateState,
    finalOutput: output.text,
    error: error.text,
    outputCut: output.cut,
    errorCut: error.cut,
  };
}

export type AttentionRow = {
  readonly inboxId: string;
  readonly agentName: string;
  readonly agentArchived: boolean;
  readonly principalPrn: string;
  readonly access: string;
  readonly deadEvents: string;
  readonly openApprovals: string;
};

/** A row of an inbox of another organization, or with a PRN that is not an inbox PRN, is dropped: null. */
export function toAttentionRow(orgId: string, inbox: OperatedInbox): AttentionRow | null {
  const ref = parseInboxPrn(inbox.inboxPrn);
  if (ref === null || ref.orgId.toLowerCase() !== orgId) return null;
  return {
    inboxId: ref.inboxId.toLowerCase(),
    agentName: inbox.agentName,
    agentArchived: inbox.agentArchived,
    principalPrn: inbox.principalPrn,
    access: accessOf(inbox.access).label,
    deadEvents: String(inbox.deadEvents),
    openApprovals: String(inbox.openApprovals),
  };
}

/** Why the content of an approval is not shown. */
export type ApprovalHidden = 'owner-only' | 'approver-client-required' | 'unknown';

export type PendingApprovalView = {
  readonly approvalId: string;
  readonly inboxId: string;
  /** The canonical PRN of the inbox: a hidden field of the decision form. */
  readonly inboxPrn: string;
  readonly agentName: string;
  readonly createdAt: TimeView;
  readonly expiresAt: TimeView;
  readonly accessLabel: string;
  /** The approval, only for the owner who has an approver client. */
  readonly approval: ApprovalViewData | null;
  /** Set when `approval` is null. */
  readonly hidden: ApprovalHidden | null;
  /** The approval is open now, so the page offers the two buttons. The host still decides on every decision. */
  readonly decidable: boolean;
};

/**
 * The view of one pending approval, or null when its inbox is not an inbox of `orgId`. The approval
 * content is read only for the access OWNER. The reason of a hidden approval comes from `hidden`; when
 * the host gives none, the ACCESS decides, so an admin never gets a guess from an empty value.
 */
export function toPendingView(orgId: string, pending: PendingApproval): PendingApprovalView | null {
  const ref = parseInboxPrn(pending.inboxPrn);
  if (ref === null || ref.orgId.toLowerCase() !== orgId) return null;
  const access = accessOf(pending.access);
  const approval = pending.access === InboxAccess.OWNER && pending.approval !== undefined ? toApprovalView(pending.approval) : null;
  let hidden: ApprovalHidden | null = null;
  if (approval === null) {
    if (pending.hidden === PendingApprovalHidden.NOT_OWNER) hidden = 'owner-only';
    else if (pending.hidden === PendingApprovalHidden.APPROVER_CLIENT_REQUIRED) hidden = 'approver-client-required';
    else hidden = access.privateState === 'owner-only' || pending.access === InboxAccess.ADMIN_SERVICE_ACCOUNT ? 'owner-only' : 'unknown';
  }
  return {
    approvalId: pending.approvalId,
    inboxId: ref.inboxId.toLowerCase(),
    inboxPrn: pending.inboxPrn,
    agentName: pending.agentName,
    createdAt: timeOf(pending.createdAt),
    expiresAt: timeOf(pending.expiresAt),
    accessLabel: access.label,
    approval,
    hidden,
    decidable: approval !== null && phaseOf(approval, Date.now()) === 'open',
  };
}

/** A uint64 of the host as a number. A value above 2^53 - 1 becomes `Number.MAX_SAFE_INTEGER`, never a wrong number. */
function safeNumber(value: bigint): number {
  return value > BigInt(Number.MAX_SAFE_INTEGER) ? Number.MAX_SAFE_INTEGER : Number(value);
}

export type MemoryListView = {
  readonly files: readonly { readonly path: string; readonly sizeBytes: number }[];
  /** The caller may read and change a file: the access allows private fields. Decided from the ACCESS, never from the files. */
  readonly canEdit: boolean;
  readonly runActive: boolean;
  readonly maxFileBytes: number;
};

/**
 * The view of the file list. The list holds a path and a size, which an admin may read. It never holds a
 * content or a version, so the view takes none, whatever the host sent. Strings and numbers only.
 */
export function toMemoryListView(message: ListMemoryFilesResponse): MemoryListView {
  return {
    files: message.files.map((file) => ({ path: file.path, sizeBytes: safeNumber(file.sizeBytes) })),
    canEdit: accessOf(message.access).privateState === 'visible',
    runActive: message.runActive,
    maxFileBytes: safeNumber(message.maxFileBytes),
  };
}

export type MemoryFileView = {
  readonly path: string;
  readonly content: string;
  readonly version: string;
  readonly runActive: boolean;
  readonly maxFileBytes: number;
};

/** The view of one file, or null unless the access permits private fields. A leaky host gets no content and no version through. */
export function toMemoryFileView(message: GetMemoryFileResponse): MemoryFileView | null {
  if (accessOf(message.access).privateState !== 'visible') return null;
  return { path: message.path, content: message.content, version: message.version, runActive: message.runActive, maxFileBytes: safeNumber(message.maxFileBytes) };
}

export type TimerStatusName = 'active' | 'paused' | 'done' | 'cancelled' | 'failed' | 'unknown';
export type TimerKindName = 'follow-up' | 'schedule' | 'unknown';

export type TimerView = {
  readonly timerId: string;
  readonly kind: TimerKindName;
  readonly status: TimerStatusName;
  readonly cron: string | null;
  readonly tz: string | null;
  readonly createdAt: ZonedTime | null;
  readonly scheduledAt: ZonedTime | null;
  readonly nextFireAt: ZonedTime | null;
  readonly lastFiredAt: ZonedTime | null;
  readonly fireCount: number;
  readonly fireAttempts: number;
  /** A schedule whose zone Intl refused: every time text is UTC. */
  readonly zoneFallback: boolean;
  /** active and next_fire_at after scheduled_at. */
  readonly backOff: boolean;
  /** scheduled_at is at or before `nowMs`. */
  readonly duePast: boolean;
  readonly privateState: PrivateState;
  /** null unless privateState is 'visible'. */
  readonly note: string | null;
  readonly failure: string | null;
};

export type TimerListView = { readonly timers: readonly TimerView[]; readonly access: AccessView };

const TIMER_STATUS: Readonly<Record<number, TimerStatusName>> = {
  [TimerStatus.ACTIVE]: 'active',
  [TimerStatus.PAUSED]: 'paused',
  [TimerStatus.DONE]: 'done',
  [TimerStatus.CANCELLED]: 'cancelled',
  [TimerStatus.FAILED]: 'failed',
};

const TIMER_KIND: Readonly<Record<number, TimerKindName>> = {
  [TimerKind.FOLLOW_UP]: 'follow-up',
  [TimerKind.SCHEDULE]: 'schedule',
};

/**
 * The view of one timer. Every time text is made here, so a client renders strings only. A schedule uses
 * its own zone; a follow-up uses UTC. The note and the failure text are read only for an access that sees
 * private fields, whatever the host sent.
 */
export function toTimerView(timer: OperatorTimer, access: InboxAccess, nowMs: number = Date.now()): TimerView {
  const { privateState } = accessOf(access);
  const visible = privateState === 'visible';
  const kind = TIMER_KIND[timer.kind] ?? 'unknown';
  const status = TIMER_STATUS[timer.status] ?? 'unknown';
  const tz = kind === 'schedule' ? (timer.tz ?? null) : null;
  const createdAt = zonedTimeOf(timer.createdAt, tz);
  const scheduledAt = zonedTimeOf(timer.scheduledAt, tz);
  const nextFireAt = zonedTimeOf(timer.nextFireAt, tz);
  const lastFiredAt = zonedTimeOf(timer.lastFiredAt, tz);
  const scheduledSeconds = timer.scheduledAt?.seconds;
  const nextSeconds = timer.nextFireAt?.seconds;
  return {
    timerId: timer.timerId,
    kind,
    status,
    cron: kind === 'schedule' ? (timer.cron ?? null) : null,
    tz,
    createdAt,
    scheduledAt,
    nextFireAt,
    lastFiredAt,
    fireCount: safeNumber(timer.fireCount),
    fireAttempts: timer.fireAttempts,
    zoneFallback: [createdAt, scheduledAt, nextFireAt, lastFiredAt].some((time) => time?.zone === 'utc-fallback'),
    backOff: status === 'active' && scheduledSeconds !== undefined && nextSeconds !== undefined && nextSeconds > scheduledSeconds,
    duePast: scheduledAt !== null && scheduledSeconds !== undefined && Number(scheduledSeconds) * 1000 <= nowMs,
    privateState,
    note: visible ? (timer.note ?? null) : null,
    failure: visible ? (timer.failure ?? null) : null,
  };
}

export function toTimerListView(message: ListTimersResponse, nowMs: number = Date.now()): TimerListView {
  return { timers: message.timers.map((timer) => toTimerView(timer, message.access, nowMs)), access: accessOf(message.access) };
}
