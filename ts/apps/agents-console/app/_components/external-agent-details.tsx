// SPDX-License-Identifier: Apache-2.0
//
// The registration and the observed state of one external agent (SMA-1041). Each text of the agent is a
// React text child inside <bdi>, and no address is a link. The page has no Bind inbox: an inbox belongs to
// a hosted agent.
import type { ReactElement, ReactNode } from 'react';
import { SectionCard } from '@paigasus/ui';
import type { EntryPathName } from '../(console)/orgs/[org]/agents/external/external-state';
import type { ExternalAgentView } from '../../lib/external-view';
import { ExternalAgentState, UNKNOWN_FRAMEWORK } from './external-agent-table';
import { Untrusted } from './untrusted';

const ENTRY_PATH_TEXT: Readonly<Record<EntryPathName, string>> = { interactive: 'Interactive', 'agent-call': 'Call of a different agent', inbox: 'Inbox' };

function Row({ label, testId, children }: { readonly label: string; readonly testId?: string; readonly children: ReactNode }): ReactElement {
  return (
    <>
      <dt className="font-medium">{label}</dt>
      <dd className="min-w-0 wrap-anywhere" data-testid={testId}>
        {children}
      </dd>
    </>
  );
}

function Time({ value }: { readonly value: { readonly iso: string; readonly text: string } | null }): ReactElement | null {
  return value === null ? null : <time dateTime={value.iso}>{value.text}</time>;
}

const LIST_CLASS = 'grid grid-cols-[max-content_1fr] gap-x-4 gap-y-2 text-sm';

export function ExternalAgentDetails({ agent, actions }: { readonly agent: ExternalAgentView; readonly actions?: ReactElement | undefined }): ReactElement {
  return (
    <>
      <SectionCard title="Registration" data-testid="external-agent-registration" actions={actions}>
        <dl className={LIST_CLASS}>
          <Row label="Label">
            <Untrusted>{agent.label}</Untrusted>
          </Row>
          <Row label="State" testId="external-agent-state">
            <ExternalAgentState agent={agent} />
          </Row>
          <Row label="Description">{agent.description === '' ? 'None' : <Untrusted>{agent.description}</Untrusted>}</Row>
          <Row label="Protocol">{agent.protocol}</Row>
          <Row label="URL" testId="external-agent-url">
            {agent.address === null ? (
              <>
                {agent.origin === null ? 'Unknown' : <Untrusted>{agent.origin}</Untrusted>}
                <p className="text-muted-foreground">Only a user who can manage external agents sees the full URL.</p>
              </>
            ) : (
              <Untrusted>{agent.address.url}</Untrusted>
            )}
          </Row>
          {agent.address === null ? null : <Row label="Health path">{agent.address.healthPath === '' ? 'None' : <Untrusted>{agent.address.healthPath}</Untrusted>}</Row>}
          <Row label="Gateway route" testId="external-agent-route">
            <code>
              <Untrusted>{agent.gatewayRoute}</Untrusted>
            </code>
          </Row>
          <Row label="Entry paths" testId="external-agent-entry-paths">
            {agent.entryPaths.length === 0 ? 'None. The gateway permits no call.' : agent.entryPaths.map((name) => ENTRY_PATH_TEXT[name]).join(', ')}
          </Row>
          <Row label="System messages">{agent.allowSystemMessages ? 'Permitted' : 'Not permitted'}</Row>
          <Row label="Version">{agent.version}</Row>
          <Row label="Created">
            <Time value={agent.created} />
          </Row>
          <Row label="Updated">
            <Time value={agent.updated} />
          </Row>
          {agent.archivedAt === null ? null : (
            <Row label="Archived at">
              <Time value={agent.archivedAt} />
            </Row>
          )}
        </dl>
      </SectionCard>
      <SectionCard title="Observed state" data-testid="external-agent-observed">
        <dl className={LIST_CLASS}>
          <Row label="Health">{agent.health}</Row>
          {agent.checked === null ? null : (
            <Row label="Last check">
              <Time value={agent.checked} />
            </Row>
          )}
          <Row label="Framework">{UNKNOWN_FRAMEWORK}</Row>
        </dl>
      </SectionCard>
    </>
  );
}
