// SPDX-License-Identifier: Apache-2.0
//
// The registration and the observed state of one external agent (SMA-1041). Each text of the agent is a
// React text child inside <bdi>, and no address is a link. The page has no Bind inbox: an inbox belongs to
// a hosted agent.
import type { ReactElement, ReactNode } from 'react';
import { DateTime, SectionCard } from '@paigasus/ui';
import type { EntryPathName } from '../(console)/orgs/[org]/agents/external/external-state';
import type { ExternalAgentView } from '../../lib/external-view';
import { ExternalFrameworkCard } from './external-agent-framework-card';
import { ExternalAgentFramework, ExternalAgentState, ExternalAgentStatus } from './external-agent-state';
import { externalCredentialResultText, externalReasonText } from './external-copy';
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

const LIST_CLASS = 'grid grid-cols-[max-content_1fr] gap-x-4 gap-y-2 text-sm';

export type ExternalAgentDetailsProps = {
  readonly agent: ExternalAgentView;
  readonly actions?: ReactElement | undefined;
  /** The card with the credential controls, between the two cards. */
  readonly credential?: ReactElement | undefined;
  /** The card that shows who can call the agent, below the credential. */
  readonly access?: ReactElement | undefined;
  /** The controls of the declared framework. */
  readonly frameworkControl?: ReactElement | undefined;
};

export function ExternalAgentDetails({ agent, actions, credential, access, frameworkControl }: ExternalAgentDetailsProps): ReactElement {
  const reason = externalReasonText(agent.reason);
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
          <Row label="Credential" testId="external-agent-credential-state">
            {agent.credentialSet ? 'Set' : 'Not set'}
          </Row>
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
            <DateTime value={agent.created} fallback={null} />
          </Row>
          <Row label="Updated">
            <DateTime value={agent.updated} fallback={null} />
          </Row>
          {agent.archivedAt === null ? null : (
            <Row label="Archived at">
              <DateTime value={agent.archivedAt} fallback={null} />
            </Row>
          )}
        </dl>
      </SectionCard>
      {credential}
      {access}
      <SectionCard title="Observed state" data-testid="external-agent-observed">
        <dl className={LIST_CLASS}>
          <Row label="Status" testId="external-agent-status">
            <ExternalAgentStatus status={agent.status} />
          </Row>
          {reason === null ? null : (
            <Row label="Cause" testId="external-agent-reason">
              {reason}
            </Row>
          )}
          <Row label="Last check">
            <DateTime value={agent.checked} />
          </Row>
          <Row label="Last success">
            <DateTime value={agent.lastSuccess} />
          </Row>
          <Row label="Credential result" testId="external-agent-credential-result">
            {externalCredentialResultText(agent.credentialResult, agent.credentialSet)}
            {agent.credentialChecked === null ? null : (
              <p className="text-muted-foreground">
                <DateTime value={agent.credentialChecked} />
              </p>
            )}
          </Row>
          {/* An older agent host has no framework value, so the page has no card for it. */}
          {agent.frameworkDetail === null ? (
            <Row label="Framework">
              <ExternalAgentFramework framework={null} />
            </Row>
          ) : null}
        </dl>
      </SectionCard>
      {agent.frameworkDetail === null ? null : <ExternalFrameworkCard framework={agent.frameworkDetail} archived={agent.archived} control={frameworkControl} />}
    </>
  );
}
