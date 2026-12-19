// SPDX-License-Identifier: Apache-2.0
//
// The commands behind the three actions (SMA-799 Task 11). Each one is ONE host call through
// callAgents, after a zod check. A result is fixed data and never holds a message of the agent host.
// The host decides on access: the console sends the caller's own token, and the host refuses what the
// caller may not do. No id or text of a content goes into a log line here.
import 'server-only';
import { z } from 'zod';
import { formFields, inboxPrn as buildInboxPrn, isUuid, organizationPrn, parseInboxPrn } from '@paigasus/console-core';
import { ApprovalDecisionKind, InboxEventStatus, PendingApprovalHidden, type ApprovalClient, type OperatorServiceClient } from '@paigasus/sdk/agents';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors';
import type { DecideState } from '@paigasus/ui';
import { toApprovalView } from '@paigasus/console-core';
import { callAgents } from '../../../../../../lib/agents';
import type { EventProgress, ReplayFailure, ReplayState } from './state';

/**
 * The deadline of a progress read, in milliseconds. Server Actions run one after the other, so a
 * read that hangs would block a decision of the same page. A read that is late is a failure.
 */
export const PROGRESS_TIMEOUT_MS = 4_000;

/** The most pending approvals that one count reads. */
const APPROVAL_PAGE = 100;

/** An inbox PRN in the canonical form, or null. The grammar is the kernel's: see lib/inbox-prn.ts. */
function canonicalInbox(value: unknown): { readonly prn: string; readonly orgId: string } | null {
  if (typeof value !== 'string') return null;
  const ref = parseInboxPrn(value);
  if (ref === null) return null;
  return { prn: buildInboxPrn(ref.orgId, ref.inboxId), orgId: ref.orgId };
}

const inboxField = z.unknown().transform((value, ctx) => {
  const inbox = canonicalInbox(value);
  if (inbox === null) {
    ctx.addIssue({ code: 'custom', message: 'inbox' });
    return z.NEVER;
  }
  return inbox;
});
const uuidField = z.string().refine((value) => isUuid(value));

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
  return 'unavailable';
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
  return { kind: 'failure', failure, correlationId: failure === 'unavailable' ? error.correlationId : null };
}

const STATUS_WORD = /^[a-z][a-z_-]{0,31}$/;

export async function eventProgress(deps: { readonly operator: OperatorServiceClient; readonly approval: ApprovalClient }, inboxPrnValue: string, eventIdValue: string): Promise<EventProgress> {
  const inbox = canonicalInbox(inboxPrnValue);
  if (inbox === null || typeof eventIdValue !== 'string' || !isUuid(eventIdValue)) return { kind: 'failure', relogin: false };
  const eventId = eventIdValue.toLowerCase();
  const read = await callAgents('GetInboxEvent', () => deps.operator.getInboxEvent({ inboxPrn: inbox.prn, eventId }, { timeoutMs: PROGRESS_TIMEOUT_MS }));
  if (!read.ok) return { kind: 'failure', relogin: read.error.presentation === 'relogin' };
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
  // The event is done. The count of open approvals of the inbox is a second read. Its failure is not a
  // failure of the progress: the page then shows no count.
  const list = await callAgents('ListPendingApprovals', () =>
    deps.approval.listPendingApprovals({ orgPrn: organizationPrn(inbox.orgId), inboxPrn: inbox.prn, pageSize: APPROVAL_PAGE }, { timeoutMs: PROGRESS_TIMEOUT_MS }),
  );
  const openApprovals = list.ok ? list.value.approvals.filter((row) => row.inboxPrn === inbox.prn).length : 0;
  return { kind: 'done', ...base, openApprovals };
}

const decideForm = z.object({
  inboxPrn: inboxField,
  approvalId: uuidField,
  decision: z.enum(['approve', 'deny']),
});

/** Is the row of `approvalId` hidden because this console is no approver client? One read of the open rows. */
async function approverClientMissing(approval: ApprovalClient, inbox: { readonly prn: string; readonly orgId: string }, approvalId: string): Promise<boolean> {
  const list = await callAgents('ListPendingApprovals', () => approval.listPendingApprovals({ orgPrn: organizationPrn(inbox.orgId), inboxPrn: inbox.prn, pageSize: APPROVAL_PAGE }));
  if (!list.ok) return false;
  const row = list.value.approvals.find((entry) => entry.approvalId.toLowerCase() === approvalId && entry.inboxPrn === inbox.prn);
  return row?.hidden === PendingApprovalHidden.APPROVER_CLIENT_REQUIRED;
}

export async function decideApproval(deps: { readonly approval: ApprovalClient }, form: FormData): Promise<DecideState> {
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
  if (error.reason === ErrorReason.APPROVAL_EXPIRED) return { kind: 'failure', failure: 'expired', correlationId: null };
  if (error.reason === ErrorReason.APPROVAL_NOT_FOUND) return { kind: 'failure', failure: 'closed', correlationId: null };
  if (error.presentation === 'relogin') return { kind: 'failure', failure: 'relogin', correlationId: null };
  if (error.reason === ErrorReason.APPROVAL_FORBIDDEN || error.reason === ErrorReason.FORBIDDEN || error.presentation === 'forbidden') {
    // The host answers `approval-forbidden` for a caller who is no owner AND for a console that is no
    // approver client. The open row tells which one it is.
    return { kind: 'failure', failure: (await approverClientMissing(deps.approval, inbox, approvalId)) ? 'approver-client-required' : 'forbidden', correlationId: null };
  }
  return { kind: 'failure', failure: 'unavailable', correlationId: error.correlationId };
}
