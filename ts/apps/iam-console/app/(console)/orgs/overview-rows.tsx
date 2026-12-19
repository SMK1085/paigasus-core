// SPDX-License-Identifier: Apache-2.0
//
// The overview rows of a node page (SMA-931 spec § 7.1). A SERVER component. A hidden row is not rendered.
// Each row has an inline SVG icon (SettingsListItem hides it from assistive technology).
import type { ReactElement } from 'react';
import { SettingsList, SettingsListItem } from '@paigasus/ui';
import type { OverviewData } from './[org]/load';

function Icon({ children }: { readonly children: ReactElement }): ReactElement {
  return (
    <svg data-testid="row-icon" viewBox="0 0 16 16" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
      {children}
    </svg>
  );
}

const GENERAL_ICON = (
  <Icon>
    <path d="M2 4h12M2 8h12M2 12h8" />
  </Icon>
);
const MEMBERS_ICON = (
  <Icon>
    <path d="M8 8a3 3 0 100-6 3 3 0 000 6zM2.5 14a5.5 5.5 0 0111 0" />
  </Icon>
);
const CHILDREN_ICON = (
  <Icon>
    <path d="M2.5 3.5h4v4h-4zM9.5 3.5h4v4h-4zM6 9.5h4v4H6z" />
  </Icon>
);

const TOOLS_ICON = (
  <Icon>
    <path d="M10 2.5a3 3 0 00-2.7 4.2L2.5 11.5l2 2 4.8-4.8A3 3 0 0013.5 6l-2 2-1.5-.5-.5-1.5z" />
  </Icon>
);

export function OverviewRows({
  label,
  base,
  data,
  childList,
}: {
  readonly label: string;
  readonly base: string;
  readonly data: OverviewData;
  readonly childList: { readonly title: 'Teams' | 'Projects'; readonly description: string } | null;
}): ReactElement {
  return (
    <SettingsList label={label}>
      {data.general ? <SettingsListItem href={`${base}/general`} title="General" description="Name, slug, archive" icon={GENERAL_ICON} /> : null}
      {data.members.shown ? <SettingsListItem href={`${base}/members`} title="Members" description="Manage members and roles" icon={MEMBERS_ICON} meta={data.members.count ?? undefined} /> : null}
      {childList === null || !data.children.shown ? null : (
        <SettingsListItem href={`${base}/${childList.title.toLowerCase()}`} title={childList.title} description={childList.description} icon={CHILDREN_ICON} meta={data.children.count ?? undefined} />
      )}
      {data.tools ? <SettingsListItem href={`${base}/tools`} title="Tools" description="Which tools API keys can call" icon={TOOLS_ICON} /> : null}
    </SettingsList>
  );
}
