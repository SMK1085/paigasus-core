// SPDX-License-Identifier: Apache-2.0
//
// The access card of an external agent as the page mounts it (SMA-1073). SERVER component. A caller AWAITS it
// as a function, because SectionError is async. A view with no list is a card with one text.
import type { ReactElement } from 'react';
import { SectionCard } from '@paigasus/ui';
import type { AccessView } from '../(console)/orgs/[org]/agents/external/access/access-state';
import { AgentAccess, type AgentAccessProps } from './agent-access';
import { ACCESS_COPY } from './agent-access-copy';
import { SectionError } from './section-error';

export async function AgentAccessSection({ view, ...props }: Omit<AgentAccessProps, 'view'> & { readonly view: AccessView }): Promise<ReactElement> {
  if (view.kind === 'ok') return <AgentAccess key={props.agentPrn} view={view} {...props} />;
  return (
    <SectionCard title={ACCESS_COPY.title} data-testid="external-agent-access">
      {view.kind === 'error' ? await SectionError({ error: view.error }) : <p className="text-sm">{ACCESS_COPY[view.kind]}</p>}
    </SectionCard>
  );
}
