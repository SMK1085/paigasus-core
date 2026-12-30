// SPDX-License-Identifier: Apache-2.0
//
// The definition of one agent. The text of an agent (name, model, instructions, tools, egress
// domains) is an organization admin's input. It is a React text child here, so React escapes it.
// The instructions keep their line breaks with `whitespace-pre-wrap`, and a long word breaks with
// `break-words`. No other element holds agent text.
import type { ReactElement, ReactNode } from 'react';
import { Badge, DateTime, SectionCard } from '@paigasus/ui';
import { Compaction, PromptCache, type Agent, type ContextPolicy } from '@paigasus/sdk/agents';
import { timeOf } from '../../lib/time';
import { Untrusted } from './untrusted';

const DEFAULT = 'Default';

function promptCacheText(value: PromptCache | undefined): string {
  switch (value) {
    case undefined:
    case PromptCache.UNSPECIFIED:
      return DEFAULT;
    case PromptCache.OFF:
      return 'Off';
    case PromptCache.FIVE_MINUTES:
      return 'Five minutes';
    case PromptCache.ONE_HOUR:
      return 'One hour';
    default:
      return 'Unknown';
  }
}

function compactionText(value: Compaction | undefined): string {
  switch (value) {
    case undefined:
    case Compaction.UNSPECIFIED:
      return DEFAULT;
    case Compaction.SUMMARIZE:
      return 'Summarize';
    case Compaction.ROTATE:
      return 'Rotate';
    case Compaction.OFF:
      return 'Off';
    default:
      return 'Unknown';
  }
}

function numberText(value: number | undefined): string {
  return value === undefined ? DEFAULT : String(value);
}

function Time({ value }: { readonly value: { readonly seconds: bigint } | undefined }): ReactElement {
  return <DateTime value={timeOf(value)} fallback={null} />;
}

function Row({ label, testId, children }: { readonly label: string; readonly testId?: string; readonly children: ReactNode }): ReactElement {
  return (
    <>
      <dt className="font-medium">{label}</dt>
      <dd className="min-w-0 break-words" data-testid={testId}>
        {children}
      </dd>
    </>
  );
}

function List({ items, empty }: { readonly items: readonly string[]; readonly empty: string }): ReactElement {
  if (items.length === 0) return <span>{empty}</span>;
  return (
    <ul className="list-disc pl-5">
      {items.map((item, index) => (
        <li key={`${String(index)}:${item}`}>{item}</li>
      ))}
    </ul>
  );
}

export function AgentDefinition({ agent }: { readonly agent: Agent }): ReactElement {
  // `context` is unset in the message: every field then shows the default.
  const context: Partial<ContextPolicy> = agent.context ?? {};
  return (
    <SectionCard title="Definition" data-testid="agent-definition">
      <div className="flex flex-col gap-4">
        <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-2 text-sm">
          <Row label="Name">
            <Untrusted>{agent.name}</Untrusted>
            {agent.archiveTime === undefined ? null : (
              <>
                {' '}
                <Badge tone="muted">Archived</Badge>
              </>
            )}
          </Row>
          <Row label="Model">{agent.model}</Row>
          <Row label="Version">{String(agent.version)}</Row>
          <Row label="Created">
            <Time value={agent.createTime} />
          </Row>
          <Row label="Updated">
            <Time value={agent.updateTime} />
          </Row>
          {agent.archiveTime === undefined ? null : (
            <Row label="Archived at">
              <Time value={agent.archiveTime} />
            </Row>
          )}
          <Row label="Instructions" testId="agent-instructions">
            <div className="whitespace-pre-wrap break-words">{agent.instructions}</div>
          </Row>
          <Row label="Tools">
            <List items={agent.tools} empty="No tools" />
          </Row>
          <Row label="Egress domains">
            <List items={agent.egressDomains} empty="No domains" />
          </Row>
        </dl>
        <h3 className="text-base font-semibold">Context policy</h3>
        <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-2 text-sm" data-testid="agent-context">
          <Row label="Prompt cache">{promptCacheText(context.promptCache)}</Row>
          <Row label="Overhead budget (tokens)">{numberText(context.overheadBudgetTokens)}</Row>
          <Row label="Compaction">{compactionText(context.compaction)}</Row>
          <Row label="Compact at (tokens)">{numberText(context.compactAtTokens)}</Row>
          <Row label="Verbatim runs">{numberText(context.verbatimRuns)}</Row>
          <Row label="Summary maximum (tokens)">{numberText(context.summaryMaxTokens)}</Row>
        </dl>
      </div>
    </SectionCard>
  );
}
