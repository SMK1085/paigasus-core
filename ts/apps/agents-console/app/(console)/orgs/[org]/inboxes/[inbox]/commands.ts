// SPDX-License-Identifier: Apache-2.0
//
// The commands behind the three actions (SMA-799 Task 11). Each host call goes through callAgents, after
// a zod check. A replay is one call. A progress read is one call, and one more when the event is done. A
// decision is one call, and one read more after `approval-forbidden`. A result is fixed data and never
// holds a message of the agent host. The host decides on access: the console sends the caller's own
// token, and the host refuses what the caller may not do. No id or text of a content goes into a log
// line here.
import 'server-only';
import { z } from 'zod';
import { approvalFailureOf, formFields, inboxPrn as buildInboxPrn, isUuid, parseInboxPrn, toApprovalView, type ApprovalFailure } from '@paigasus/console-core';
import { ApprovalDecisionKind, InboxAccess, InboxEventStatus, type ApprovalClient, type OperatorServiceClient } from '@paigasus/sdk/agents';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors';
import type { DecideState } from '@paigasus/ui';
import { callAgents } from '../../../../../../lib/agents';
import type { EventProgress, ReplayFailure, ReplayState } from './state';

/**
 * The deadline of a progress read, in milliseconds. A read that is late is a failure. The page asks
 * again only after an answer, so a hanging host holds one request, not a queue of them.
 */
export const PROGRESS_TIMEOUT_MS = 4_000;

/** An inbox PRN in the canonical form, or null. The grammar is the kernel's: see lib/inbox-prn.ts. */
export function canonicalInbox(value: unknown): { readonly prn: string; readonly orgId: string } | null {
  if (typeof value !== 'string') return null;
  const ref = parseInboxPrn(value);
  if (ref === null) return null;
  return { prn: buildInboxPrn(ref.orgId, ref.inboxId), orgId: ref.orgId };
}

export const inboxField = z.unknown().transform((value, ctx) => {
  const inbox = canonicalInbox(value);
  if (inbox === null) {
    ctx.addIssue({ code: 'custom', message: 'inbox' });
    return z.NEVER;
  }
  return inbox;
});
export const uuidField = z.string().refine((value) => isUuid(value));

/**
 * Nobody knows if the write happened. That is so when the answer was lost: the error has no reason of the
 * host, and it is no refusal that the console can read (a timeout, a transport error). It is also so for
 * `store-unavailable` and `internal` from a write: both can follow a COMMIT whose answer was lost
 * (approval_store.rs, operator_store.rs). `iam-unavailable` and `service-migrating` come before any write,
 * so they stay `unavailable`. `Unimplemented` is no unknown result: the host said that it does not serve
 * the call, so nothing happened.
 */
export function resultUnknown(error: PaigasusError): boolean {
  if (error.reason === ErrorReason.STORE_UNAVAILABLE || error.reason === ErrorReason.INTERNAL) return true;
  if (error.reason !== null) return false;
  if (error.presentation === 'relogin' || error.presentation === 'forbidden') return false;
  return !(error.transport.kind === 'grpc' && error.transport.codeName === 'Unimplemented');
}

const replayForm = z.object({
  inboxPrn: inboxField,
  eventId: uuidField,
  // Anything but the text `true` is false. The first dialog sends false.
  confirmEndApproval: z.unknown().transform((value) => value === 'true'),
});

function replayFailure(error: PaigasusError): ReplayFailure {
  if (error.presentation === 'relogin') return 'relogin';
  if (error.reason === ErrorReason.AGENT_ARCHIVED) return 'archived';
  if (error.reason === ErrorReason.NOT_FOUND || (error.transport.kind === 'grpc' && error.transport.codeName === 'NotFound')) return 'not-found';
  if (error.reason === ErrorReason.FORBIDDEN || error.presentation === 'forbidden') return 'forbidden';
  return resultUnknown(error) ? 'unknown-result' : 'unavailable';
}

export async function replayEvent(deps: { readonly operator: OperatorServiceClient }, form: FormData): Promise<ReplayState> {
  const parsed = replayForm.safeParse(formFields(form, ['inboxPrn', 'eventId', 'confirmEndApproval']));
  // A bad shape never reaches the host. The browser can change a hidden field.
  if (!parsed.success) return { kind: 'failure', failure: 'forbidden', correlationId: null };
  const { inboxPrn, eventId, confirmEndApproval } = parsed.data;
  const result = await callAgents('ReplayInboxEvent', () => deps.operator.replayInboxEvent({ inboxPrn: inboxPrn.prn, eventId: eventId.toLowerCase(), confirmEndApproval }));
  if (result.ok) return { kind: 'replayed', waitingOnApproval: result.value.waitingOnApproval };
  const { error } = result;
  if (error.reason === ErrorReason.EVENT_NOT_DEAD) return { kind: 'not-dead' };
  if (error.reason === ErrorReason.REPLAY_ENDS_APPROVAL) {
    // The first submit asks the owner. The second submit already has the flag, so a refusal is final.
    return confirmEndApproval ? { kind: 'failure', failure: 'ends-approval', correlationId: null } : { kind: 'confirm-end-approval' };
  }
  const failure = replayFailure(error);
  return { kind: 'failure', failure, correlationId: failure === 'unavailable' || failure === 'unknown-result' ? error.correlationId : null };
}

/** The gRPC codes of a read that may pass on the next try. Every other code, also one with no reason, is final. */
const TRANSIENT_CODES: readonly string[] = ['Unavailable', 'DeadlineExceeded', 'ResourceExhausted'];

/** A read that the host could not finish may pass on the next try. A refusal or a missing event will not. */
function transientRead(error: PaigasusError): boolean {
  if (error.presentation === 'relogin' || error.presentation === 'forbidden') return false;
  if (error.reason === ErrorReason.STORE_UNAVAILABLE) return true;
  return error.transport.kind === 'grpc' && TRANSIENT_CODES.includes(error.transport.codeName);
}

const STATUS_WORD = /^[a-z][a-z_-]{0,31}$/;

export async function eventProgress(deps: { readonly operator: OperatorServiceClient; readonly timeoutMs?: number }, inboxPrnValue: string, eventIdValue: string): Promise<EventProgress> {
  const inbox = canonicalInbox(inboxPrnValue);
  if (inbox === null || typeof eventIdValue !== 'string' || !isUuid(eventIdValue)) return { kind: 'failure', relogin: false };
  const eventId = eventIdValue.toLowerCase();
  const timeoutMs = deps.timeoutMs ?? PROGRESS_TIMEOUT_MS;
  const read = await callAgents('GetInboxEvent', () => deps.operator.getInboxEvent({ inboxPrn: inbox.prn, eventId }, { timeoutMs }));
  if (!read.ok) {
    const relogin = read.error.presentation === 'relogin';
    const retry = !relogin && transientRead(read.error);
    return retry ? { kind: 'failure', relogin, retry } : { kind: 'failure', relogin };
  }
  const event = read.value.event;
  if (event === undefined || event.eventId.toLowerCase() !== eventId) return { kind: 'failure', relogin: false };
  const newest = read.value.runs
    .filter((run) => run.inboxPrn === inbox.prn)
    .reduce<(typeof read.value.runs)[number] | null>((best, run) => {
      const at = run.startedAt?.seconds ?? 0n;
      return best === null || at > (best.startedAt?.seconds ?? 0n) ? run : best;
    }, null);
  const runStatus = newest !== null && STATUS_WORD.test(newest.status) ? newest.status : null;
  const base = { waitingOnApproval: event.waitingOnApproval, runStatus };
  if (event.status === InboxEventStatus.DEAD) return { kind: 'dead', ...base, openApprovals: 0 };
  if (event.status !== InboxEventStatus.DONE) return { kind: 'pending', ...base, openApprovals: 0 };
  // The event is done. The exact count of open approvals is the one of the inbox, from GetOperatedInbox.
  // A failure of this read is not a failure of the progress: the count is then not known (`null`).
  const inboxRead = await callAgents('GetOperatedInbox', () => deps.operator.getOperatedInbox({ inboxPrn: inbox.prn }, { timeoutMs }));
  const counted = inboxRead.ok ? inboxRead.value.inbox : undefined;
  const openApprovals = counted === undefined ? null : Number(counted.openApprovals);
  return { kind: 'done', ...base, openApprovals };
}

const decideForm = z.object({
  inboxPrn: inboxField,
  approvalId: uuidField,
  decision: z.enum(['approve', 'deny']),
});

type DecideFailure = Extract<DecideState, { kind: 'failure' }>;

/**
 * The refusal `approval-forbidden`. The host gives it to a caller who is no owner AND to an owner whose
 * token is no approver client (spec § 5.3). The ACCESS of the inbox tells which one it is, and the
 * inbox read is not an open-row read, so it works also when the row is closed now. An owner is told
 * about the approver client, never that only the owner can decide.
 */
async function forbiddenFailure(deps: { readonly operator: OperatorServiceClient }, inbox: { readonly prn: string }): Promise<DecideFailure> {
  const read = await callAgents('GetOperatedInbox', () => deps.operator.getOperatedInbox({ inboxPrn: inbox.prn }));
  if (read.ok) return { kind: 'failure', failure: read.value.inbox?.access === InboxAccess.OWNER ? 'approver-client-required' : 'forbidden', correlationId: null };
  if (read.error.presentation === 'relogin') return { kind: 'failure', failure: 'relogin', correlationId: null };
  if (read.error.reason === ErrorReason.FORBIDDEN || read.error.presentation === 'forbidden') return { kind: 'failure', failure: 'forbidden', correlationId: null };
  return { kind: 'failure', failure: 'unavailable', correlationId: read.error.correlationId };
}

function failureOf(error: PaigasusError): DecideFailure {
  const failure: ApprovalFailure = approvalFailureOf(error);
  // A lost answer: the decision may be stored, so the page must not say that nothing happened.
  if (failure === 'unavailable' && resultUnknown(error)) return { kind: 'failure', failure: 'unknown-result', correlationId: error.correlationId };
  return { kind: 'failure', failure, correlationId: failure === 'unavailable' ? error.correlationId : null };
}

export async function decideApproval(deps: { readonly operator: OperatorServiceClient; readonly approval: ApprovalClient }, form: FormData): Promise<DecideState> {
  const fields = formFields(form, ['inboxPrn', 'approvalId', 'decision']);
  const parsed = decideForm.safeParse(fields);
  if (!parsed.success) {
    // A bad inbox PRN or approval id is an invalid link. Any other bad field is a bad choice.
    const shapeOk = canonicalInbox(fields['inboxPrn']) !== null && typeof fields['approvalId'] === 'string' && isUuid(fields['approvalId']);
    return { kind: 'failure', failure: shapeOk ? 'invalid-input' : 'invalid-link', correlationId: null };
  }
  const { inboxPrn: inbox, decision } = parsed.data;
  const approvalId = parsed.data.approvalId.toLowerCase();
  const kind = decision === 'approve' ? ApprovalDecisionKind.APPROVE : ApprovalDecisionKind.DENY;
  const result = await callAgents('DecidePendingApproval', () => deps.approval.decidePendingApproval({ inboxPrn: inbox.prn, approvalId, decision: kind }));
  if (result.ok) {
    const row = result.value.approval;
    if (row === undefined) return { kind: 'failure', failure: 'unavailable', correlationId: null };
    const view = toApprovalView(row);
    // A 200 whose decision is not the one sent is not a record of this decision.
    if (view.decision !== decision) return { kind: 'failure', failure: 'unavailable', correlationId: null };
    // After `decided` and `executing` the row can be `resolved`, and the run may be over: show the stored
    // decision and make no claim about the run.
    if (view.state !== 'decided' && view.state !== 'executing') return { kind: 'closed', approval: view };
    return { kind: 'recorded', approval: view };
  }
  const { error } = result;
  // The by-id path has no token, and ListPendingApprovals lists open rows only. A closed row cannot be
  // read again here, so the page shows the neutral text and makes no claim on the tool.
  if (error.reason === ErrorReason.APPROVAL_CLOSED) return { kind: 'closed', approval: null };
  // On the queue path a row that is gone is a closed row, not an invalid link (there is no link).
  if (error.reason === ErrorReason.APPROVAL_NOT_FOUND) return { kind: 'failure', failure: 'closed', correlationId: null };
  if (error.reason === ErrorReason.APPROVAL_FORBIDDEN) return await forbiddenFailure(deps, inbox);
  return failureOf(error);
}
