// SPDX-License-Identifier: Apache-2.0
//
// The facts of one approval request (SMA-795, SMA-799). It has no hooks and no 'use client'
// directive, so a server component can render it. The display args are written by the agent, so
// they render as plain text in a <pre>: React escapes them, and they are never a link.
//
// The agent name, the tool, the prompt and the arguments are agent text. Each one has `unicode-bidi:
// isolate`, so a bidirectional control character in it cannot reorder the text around it. A long word
// breaks, and the prompt keeps its line breaks.
import type { ReactElement } from 'react';
import { DateTime } from '../components/date-time';
import { APPROVAL_COPY, type ApprovalView } from './state';

export type ApprovalDetailsProps = {
  readonly approval: ApprovalView;
  /** The level of the heading. The default is 1. A page that has its own h1 passes 2. */
  readonly headingLevel?: 1 | 2 | 3;
  /**
   * Show the State row. The default is true. A caller whose form can decide the request passes false:
   * the state is "open" at render time, and the page keeps it after the decision, when it is wrong.
   */
  readonly showState?: boolean;
};

/** An agent text is its own bidirectional run: a control character inside it does not reach the text around it. */
const ISOLATE = { unicodeBidi: 'isolate' } as const;

const HEADING = { 1: 'h1', 2: 'h2', 3: 'h3' } as const;

export function ApprovalDetails({ approval, headingLevel = 1, showState = true }: ApprovalDetailsProps): ReactElement {
  const Heading = HEADING[headingLevel];
  return (
    <section data-testid="approval-details">
      <Heading className="text-lg font-semibold">Approval request</Heading>
      <dl className="mt-4 space-y-2 text-sm">
        <div>
          <dt className="text-muted-foreground">Agent</dt>
          <dd className="break-words" style={ISOLATE} data-testid="approval-agent">
            {approval.agentName}
          </dd>
        </div>
        <div>
          <dt className="text-muted-foreground">Tool</dt>
          <dd className="break-words" style={ISOLATE} data-testid="approval-tool">
            <code>{approval.tool}</code>
          </dd>
        </div>
        <div>
          <dt className="text-muted-foreground">Prompt</dt>
          <dd className="whitespace-pre-wrap break-words" style={ISOLATE} data-testid="approval-prompt">
            {approval.prompt}
          </dd>
        </div>
        <div>
          <dt className="text-muted-foreground">{APPROVAL_COPY.argsLabel}</dt>
          <dd>
            <pre data-testid="approval-args" style={ISOLATE} className="overflow-x-auto whitespace-pre-wrap break-words rounded border p-2">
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
          <dd data-testid="approval-expires">
            <DateTime value={approval.expiresAt} fallback={APPROVAL_COPY.expiresUnknown} />
          </dd>
        </div>
        {showState ? (
          <div>
            <dt className="text-muted-foreground">State</dt>
            <dd data-testid="approval-state">{approval.state}</dd>
          </div>
        ) : null}
      </dl>
    </section>
  );
}
