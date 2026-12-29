// SPDX-License-Identifier: Apache-2.0
//
// The shared Tools page of a team or a project (SMA-917). A SERVER component helper: the team and the
// project route each load their own node and the view, then call it. A denied view is a plain line, not
// the 403 page: the page itself was allowed, only this read was not.
//
// The panel `key` is the stable subject, never the revision. An accepted write gives a new revision, and a
// revision key would mount a new panel and drop "Tools saved.".
import type { ReactElement } from 'react';
import { ConsolePage, TOOLS_COPY } from '@paigasus/app-shell';
import type { ToolGrantView } from '@paigasus/console-core';
import { SectionError } from '../../../_components/section-error';
import { inheritToolGrantAction, saveToolGrantAction } from './actions';
import { ToolGrantPanel } from './tool-grant-panel';

export type ToolsPageProps = {
  readonly view: ToolGrantView;
  readonly noun: 'team' | 'project';
  /** The name of the team or the project. */
  readonly name: string;
  readonly breadcrumbs: readonly { readonly label: string; readonly href?: string }[];
  readonly header: ReactElement;
  readonly tabs: ReactElement;
};

function renderBody({ view, noun, name }: Pick<ToolsPageProps, 'view' | 'noun' | 'name'>): ReactElement {
  switch (view.kind) {
    case 'denied':
      return <p>{TOOLS_COPY.denied}</p>;
    case 'disabled':
      return <p>{TOOLS_COPY.disabled}</p>;
    case 'error':
      // This view is not in a card: the heading is one level below the h1 of the page.
      return <SectionError headingLevel={2} error={view.error} />;
    case 'ok':
      return (
        <ToolGrantPanel
          key={view.subject.kind === 'node' ? view.subject.prn : view.subject.id}
          view={view}
          noun={noun}
          subjectName={name}
          actions={{ save: saveToolGrantAction, inherit: inheritToolGrantAction }}
        />
      );
  }
}

export function ToolsPage({ view, noun, name, breadcrumbs, header, tabs }: ToolsPageProps): ReactElement {
  return (
    <ConsolePage crumbs={breadcrumbs} header={header} tabs={tabs}>
      {renderBody({ view, noun, name })}
    </ConsolePage>
  );
}
