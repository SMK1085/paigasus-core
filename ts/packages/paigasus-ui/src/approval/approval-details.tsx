// SPDX-License-Identifier: Apache-2.0
//
// The facts of one approval request (SMA-795, SMA-799). It has no hooks and no 'use client'
// directive, so a server component can render it. The display args are written by the agent, so
// they render as plain text in a <pre>: React escapes them, and they are never a link.
import type { ReactElement } from 'react';
import { APPROVAL_COPY, type ApprovalView } from './state';

export type ApprovalDetailsProps = {
  readonly approval: ApprovalView;
  /** The level of the heading. The default is 1. A page that has its own h1 passes 2. */
  readonly headingLevel?: 1 | 2 | 3;
};

const HEADING = { 1: 'h1', 2: 'h2', 3: 'h3' } as const;

export function ApprovalDetails({ approval, headingLevel = 1 }: ApprovalDetailsProps): ReactElement {
  const Heading = HEADING[headingLevel];
  return (
    <section data-testid="approval-details">
      <Heading className="text-lg font-semibold">Approval request</Heading>
      <dl className="mt-4 space-y-2 text-sm">
        <div>
          <dt className="text-muted-foreground">Agent</dt>
          <dd data-testid="approval-agent">{approval.agentName}</dd>
        </div>
        <div>
          <dt className="text-muted-foreground">Tool</dt>
          <dd data-testid="approval-tool">
            <code>{approval.tool}</code>
          </dd>
        </div>
        <div>
          <dt className="text-muted-foreground">Prompt</dt>
          <dd data-testid="approval-prompt">{approval.prompt}</dd>
        </div>
        <div>
          <dt className="text-muted-foreground">{APPROVAL_COPY.argsLabel}</dt>
          <dd>
            <pre data-testid="approval-args" className="overflow-x-auto whitespace-pre-wrap break-words rounded border p-2">
              {approval.displayArgs}
            </pre>
            {approval.displayArgsTruncated ? <p data-testid="approval-args-cut">{APPROVAL_COPY.argsCut}</p> : null}
          </dd>
        </div>
        <div>
          <dt className="text-muted-foreground">Arguments hash</dt>
          <dd data-testid="approval-hash">
            <code className="break-all">{approval.argsHash}</code>
          </dd>
        </div>
        <div>
          <dt className="text-muted-foreground">Expires at</dt>
          <dd data-testid="approval-expires">{approval.expiresAt === '' ? APPROVAL_COPY.expiresUnknown : approval.expiresAt}</dd>
        </div>
        <div>
          <dt className="text-muted-foreground">State</dt>
          <dd data-testid="approval-state">{approval.state}</dd>
        </div>
      </dl>
    </section>
  );
}
