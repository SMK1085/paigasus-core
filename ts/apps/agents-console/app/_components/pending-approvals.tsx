// SPDX-License-Identifier: Apache-2.0
//
// The approvals that wait for a decision. The owner with an approver client sees the request. Every
// other caller sees a fixed text that says why not. The tool, the prompt and the arguments are agent
// text: ApprovalDetails renders them as plain text. The owner with an approver client gets the two
// buttons of ApprovalDecision for an open request. The host decides: a decision of any other caller is
// refused there. A server component: it passes the Server Action to the client ApprovalDecision (SMA-976).
import type { ReactElement } from 'react';
import { ApprovalDetails, Link } from '@paigasus/ui';
import { decidePendingApprovalAction } from '../(console)/orgs/[org]/inboxes/[inbox]/actions';
import { inboxPath } from '../../lib/nav';
import type { ApprovalHidden, PendingApprovalView } from '../../lib/operator-view';
import { ApprovalDecision } from './approval-decision';
import { Time } from './event-table';
import { OWNER_ONLY_TEXT } from './private-field';
import { Untrusted } from './untrusted';

export const APPROVER_CLIENT_TEXT = 'This console is not an approver client of the agent host. Ask your administrator.';
export const APPROVALS_NOT_CONFIGURED = 'Approvals are not configured on this host';
export const APPROVAL_UNKNOWN_TEXT = 'The details of this request are not available.';

const HIDDEN_TEXT: Readonly<Record<ApprovalHidden, string>> = {
  'owner-only': OWNER_ONLY_TEXT,
  'approver-client-required': APPROVER_CLIENT_TEXT,
  unknown: APPROVAL_UNKNOWN_TEXT,
};

/** `headingLevel` is the level of the heading of each approval: 2 on a page of its own, 3 under a section heading. */
export function PendingApprovals({
  orgId,
  items,
  headingLevel,
  linkInbox,
  reloadHref,
}: {
  readonly orgId: string;
  readonly items: readonly PendingApprovalView[];
  readonly headingLevel: 2 | 3;
  readonly linkInbox: boolean;
  /** The link to this very page, with its page token: where Sign in again and Reload of a decision lead. */
  readonly reloadHref: string;
}): ReactElement {
  return (
    <ul className="flex flex-col gap-6" data-testid="pending-approvals">
      {items.map((item) => (
        <li key={item.approvalId} className="bg-card flex flex-col gap-2 rounded border p-4" data-testid="pending-approval">
          <p id={`pending-row-${item.approvalId}`} className="break-words text-sm" data-testid="pending-row">
            {linkInbox ? (
              <Link prefetch={false} href={inboxPath(orgId, item.inboxId)}>
                <Untrusted>{item.agentName}</Untrusted>
              </Link>
            ) : (
              <Untrusted>{item.agentName}</Untrusted>
            )}
            {' · '}
            <span data-testid="pending-created">
              Created <Time value={item.createdAt} />
            </span>
            {' · '}
            <span data-testid="pending-expires">
              Expires <Time value={item.expiresAt} />
            </span>
            {' · '}
            <span data-testid="pending-access">Your access: {item.accessLabel}</span>
          </p>
          {item.approval === null ? (
            <p data-testid="approval-hidden">{HIDDEN_TEXT[item.hidden ?? 'unknown']}</p>
          ) : (
            <>
              {/* A request that a form can decide shows no state: the page would keep "open" after the decision. */}
              <ApprovalDetails approval={item.approval} headingLevel={headingLevel} showState={!item.decidable} />
              {item.decidable ? (
                <ApprovalDecision
                  decideAction={decidePendingApprovalAction}
                  inboxPrn={item.inboxPrn}
                  approvalId={item.approvalId}
                  returnTo={reloadHref}
                  describedBy={`pending-row-${item.approvalId}`}
                />
              ) : null}
            </>
          )}
        </li>
      ))}
    </ul>
  );
}
