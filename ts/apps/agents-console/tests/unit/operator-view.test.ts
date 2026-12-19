// SPDX-License-Identifier: Apache-2.0
//
// lib/operator-view.ts: the views read the private fields only for an ACCESS value that may see them.
import { describe, expect, it } from 'vitest';
import { ApprovalState, EventDeadReason, InboxAccess, InboxEventStatus, PendingApprovalHidden, type InboxEventContent, type OperatorRun, type PendingApproval } from '@paigasus/sdk/agents';
import { accessOf, toAttentionRow, toContentView, toEventSummary, toPendingView, toRunView } from '../../lib/operator-view';

const ORG = '0190a100-0000-7000-8000-00000000000a';
const INBOX = '0190a1e0-0000-7000-8000-0000000000b1';
const inboxPrn = `prn:pgs:agents::${ORG}:inbox/${INBOX}`;

const content = { subject: 'S', dataJson: 'D', dataTruncated: false, lastError: 'E' } as unknown as InboxEventContent;
const run = (access: InboxAccess, over: Record<string, unknown> = {}): OperatorRun =>
  ({ runId: 'r', inboxPrn, status: 's', report: '', errorClass: '', access, finalOutput: 'OUT', error: 'ERR', ...over }) as unknown as OperatorRun;
const pendingOf = (over: Record<string, unknown> = {}): PendingApproval =>
  ({
    approvalId: 'a',
    inboxPrn,
    agentName: 'n',
    access: InboxAccess.OWNER,
    hidden: PendingApprovalHidden.UNSPECIFIED,
    approval: { deferralId: 'd', tool: 'TOOL', prompt: 'PROMPT', displayArgs: 'ARGS', displayArgsTruncated: false, argsHash: 'h', state: ApprovalState.OPEN, agentName: 'n', inboxPrn },
    ...over,
  }) as unknown as PendingApproval;

describe('accessOf', () => {
  it.each([
    [InboxAccess.OWNER, 'Owner', 'visible', true],
    [InboxAccess.ADMIN, 'Administrator', 'owner-only', false],
    [InboxAccess.ADMIN_SERVICE_ACCOUNT, 'Administrator of a service account', 'visible', false],
    [InboxAccess.UNSPECIFIED, 'Unknown', 'unknown', false],
    [99 as InboxAccess, 'Unknown', 'unknown', false],
  ])('maps %s', (access, label, privateState, owner) => {
    // `owner` is true only for the owner. An administrator of a service account is no owner.
    expect(accessOf(access)).toEqual({ label, privateState, owner });
  });
});

describe('toContentView', () => {
  it('reads the content for the owner and for an admin of a service account', () => {
    expect(toContentView(accessOf(InboxAccess.OWNER), content)).toEqual({ subject: 'S', dataJson: 'D', dataTruncated: false, lastError: 'E' });
    expect(toContentView(accessOf(InboxAccess.ADMIN_SERVICE_ACCOUNT), content)).not.toBeNull();
  });
  it('gives null for an admin and for an unknown access, though the content is there', () => {
    expect(toContentView(accessOf(InboxAccess.ADMIN), content)).toBeNull();
    expect(toContentView(accessOf(InboxAccess.UNSPECIFIED), content)).toBeNull();
  });
  it('gives null when there is no content', () => {
    expect(toContentView(accessOf(InboxAccess.OWNER), undefined)).toBeNull();
  });
});

describe('toRunView', () => {
  it('reads the output and the error for the owner', () => {
    expect(toRunView(run(InboxAccess.OWNER))).toMatchObject({ privateState: 'visible', finalOutput: 'OUT', error: 'ERR' });
  });
  it('keeps an empty string of an owner, and gives null for an absent field', () => {
    expect(toRunView(run(InboxAccess.OWNER, { finalOutput: '', error: undefined }))).toMatchObject({ finalOutput: '', error: null });
  });
  it('gives null for an admin, though the host sent the fields', () => {
    expect(toRunView(run(InboxAccess.ADMIN))).toMatchObject({ privateState: 'owner-only', finalOutput: null, error: null });
  });
  it('shows no token count that the host did not send', () => {
    expect(toRunView(run(InboxAccess.OWNER, { inputTokens: 5n }))).toMatchObject({ inputTokens: '5', outputTokens: null });
  });
});

describe('toEventSummary', () => {
  it('gives the reason "unknown" for a dead event with no reason, and none for another status', () => {
    expect(toEventSummary({ eventId: 'e', status: InboxEventStatus.DEAD, deadReason: EventDeadReason.UNSPECIFIED } as never).deadReason).toBe('unknown');
    expect(toEventSummary({ eventId: 'e', status: InboxEventStatus.PENDING, deadReason: EventDeadReason.SCREENED } as never).deadReason).toBeNull();
    expect(toEventSummary({ eventId: 'e', status: InboxEventStatus.DEAD, deadReason: EventDeadReason.SCREENED } as never).deadReason).toBe('Stopped by the screen');
  });
});

describe('toAttentionRow', () => {
  const base = { inboxPrn, agentName: 'n', principalPrn: 'p', access: InboxAccess.OWNER, deadEvents: 3n, openApprovals: 0n, agentArchived: false } as never;
  it('reads the inbox id, and the counts as text', () => {
    expect(toAttentionRow(ORG, base)).toMatchObject({ inboxId: INBOX, deadEvents: '3', openApprovals: '0', access: 'Owner' });
  });
  it('gives null for another organization and for a PRN that is not an inbox', () => {
    expect(toAttentionRow('0190a100-0000-7000-8000-00000000000b', base)).toBeNull();
    expect(toAttentionRow(ORG, { ...(base as object), inboxPrn: 'x' } as never)).toBeNull();
  });
});

describe('toPendingView', () => {
  it('reads the approval for the owner only', () => {
    const view = toPendingView(ORG, pendingOf());
    expect(view?.approval?.tool).toBe('TOOL');
    expect(view?.hidden).toBeNull();
  });
  it.each([InboxAccess.ADMIN, InboxAccess.ADMIN_SERVICE_ACCOUNT, InboxAccess.UNSPECIFIED])('reads no approval for access %s, though the host sent one', (access) => {
    expect(toPendingView(ORG, pendingOf({ access }))?.approval).toBeNull();
  });
  it('gives the owner text for an admin of either kind from the access, when the host gives no reason', () => {
    expect(toPendingView(ORG, pendingOf({ access: InboxAccess.ADMIN }))?.hidden).toBe('owner-only');
    expect(toPendingView(ORG, pendingOf({ access: InboxAccess.ADMIN_SERVICE_ACCOUNT }))?.hidden).toBe('owner-only');
    expect(toPendingView(ORG, pendingOf({ access: InboxAccess.UNSPECIFIED }))?.hidden).toBe('unknown');
  });
  it('follows the hidden value of the host', () => {
    expect(toPendingView(ORG, pendingOf({ access: InboxAccess.OWNER, approval: undefined, hidden: PendingApprovalHidden.APPROVER_CLIENT_REQUIRED }))?.hidden).toBe('approver-client-required');
    expect(toPendingView(ORG, pendingOf({ access: InboxAccess.OWNER, approval: undefined, hidden: PendingApprovalHidden.NOT_OWNER }))?.hidden).toBe('owner-only');
  });
  it('gives null for an inbox of another organization', () => {
    expect(toPendingView('0190a100-0000-7000-8000-00000000000b', pendingOf())).toBeNull();
  });
});

describe('toRunView: the cut of a long text', () => {
  it('cuts the output and the error at maxText, and says so', () => {
    const view = toRunView(run(InboxAccess.OWNER, { finalOutput: 'o'.repeat(30), error: 'e'.repeat(5) }), { maxText: 10 });
    expect(view.finalOutput).toBe('o'.repeat(10));
    expect(view.error).toBe('e'.repeat(5));
    expect(view.outputCut).toBe(true);
    expect(view.errorCut).toBe(false);
  });

  it('cuts nothing without maxText, and says nothing', () => {
    const view = toRunView(run(InboxAccess.OWNER, { finalOutput: 'o'.repeat(30) }));
    expect(view.finalOutput).toBe('o'.repeat(30));
    expect(view.outputCut).toBe(false);
    expect(view.errorCut).toBe(false);
  });

  it('has no text and no cut note for an admin', () => {
    const view = toRunView(run(InboxAccess.ADMIN, { finalOutput: 'o'.repeat(30) }), { maxText: 10 });
    expect(view.finalOutput).toBeNull();
    expect(view.outputCut).toBe(false);
    expect(view.errorCut).toBe(false);
  });

  it('says which field was cut: the error alone', () => {
    const view = toRunView(run(InboxAccess.OWNER, { finalOutput: 'o', error: 'e'.repeat(30) }), { maxText: 10 });
    expect(view.outputCut).toBe(false);
    expect(view.errorCut).toBe(true);
  });
});
