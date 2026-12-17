// SPDX-License-Identifier: Apache-2.0
//
// The facts of one approval request (SMA-795). A server component with no hooks. The display args
// are written by the agent, so they render as plain text in a <pre>: React escapes them, and they
// are never a link.
import type { ReactElement } from 'react';
import { COPY, type ApprovalView } from './state';

export function ApprovalDetails({ approval }: { readonly approval: ApprovalView }): ReactElement {
  return (
    <section data-testid="approval-details">
      <h1 className="text-lg font-semibold">Approval request</h1>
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
          <dt className="text-muted-foreground">{COPY.argsLabel}</dt>
          <dd>
            <pre data-testid="approval-args" className="overflow-x-auto whitespace-pre-wrap break-words rounded border p-2">
              {approval.displayArgs}
            </pre>
            {approval.displayArgsTruncated ? <p data-testid="approval-args-cut">{COPY.argsCut}</p> : null}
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
          <dd data-testid="approval-expires">{approval.expiresAt === '' ? COPY.expiresUnknown : approval.expiresAt}</dd>
        </div>
        <div>
          <dt className="text-muted-foreground">State</dt>
          <dd data-testid="approval-state">{approval.state}</dd>
        </div>
      </dl>
    </section>
  );
}
